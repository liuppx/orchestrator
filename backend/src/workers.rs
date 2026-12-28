use super::*;
use anyhow::{Result as A, ensure};
use clap::Parser;
use std::time::Duration as Wait;
use tokio::time::sleep;
mod delivery;
mod deploy;
mod release;
pub use delivery::outbox;

struct Worker {
    a: App,
    id: String,
    lease: i64,
}
#[derive(Parser)]
struct Options {
    #[arg(long)]
    once: bool,
}
impl Worker {
    async fn post(&self, route: &str, body: V, attempt: Option<i64>) -> A<V> {
        let url = self
            .a
            .get("HUB_WORKER_API_URL", "http://127.0.0.1:3900")
            .trim_end_matches('/');
        let mut req = self
            .a
            .http
            .post(format!("{url}/api/v1/internal/{route}"))
            .timeout(Wait::from_secs(90))
            .header("X-Worker-ID", &self.id)
            .bearer_auth(self.a.get("HUB_WORKER_TOKEN", ""))
            .json(&body);
        if let Some(n) = attempt {
            req = req.header("X-Worker-Attempt", n)
        }
        let mut data = req.send().await?.error_for_status()?.json::<V>().await?;
        ensure!(data["code"] == 200, "control plane rejected request");
        Ok(data["data"].take())
    }
    async fn once(&self) -> A<bool> {
        let data = self
            .post(
                "tasks/claim",
                json!({"lease_seconds":self.lease,"limit":1}),
                None,
            )
            .await?;
        let Some(task) = list(&data["tasks"]).first() else {
            return Ok(false);
        };
        let tid = text(&task["id"]);
        ensure!(valid_id(tid), "invalid task");
        let attempt = task["attempts"].as_i64();
        let route = format!("tasks/{tid}");
        let job = self.deploy(task);
        let maintain = async {
            let heartbeat = format!("{route}/heartbeat");
            let period = Wait::from_secs((self.lease / 3) as u64);
            loop {
                sleep(period).await;
                let renew = self.post(&heartbeat, json!({"lease_seconds": self.lease}), attempt);
                tokio::time::timeout(period, renew).await??;
            }
        };
        let result = tokio::select! {
            result = job => result,
            err = maintain => return err,
        };
        let (action, body) = match result {
            Ok(v) => ("result", v),
            Err(e) => {
                let retryable = e.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                    e.is_connect()
                        || e.is_timeout()
                        || e.status().is_some_and(|s| s.is_server_error() || s == 429)
                });
                if retryable
                    && attempt.unwrap_or_default() < self.a.num("HUB_WORKER_MAX_ATTEMPTS", 5)
                {
                    (
                        "release",
                        json!({
                            "reason": "TEMPORARILY_UNAVAILABLE",
                            "retry_delay_seconds": 2_i64.pow(attempt.unwrap_or(1).clamp(1,8) as u32)
                        }),
                    )
                } else {
                    let message = e.to_string();
                    let code = if message.len() <= 64
                        && message.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                    {
                        &message
                    } else {
                        "EXECUTION_FAILED"
                    };
                    (
                        "result",
                        json!({"outcome":"failed","result_code":code,"metadata":{}}),
                    )
                }
            }
        };
        self.post(&format!("{route}/{action}"), body, attempt)
            .await?;
        Ok(true)
    }
}
pub async fn runtime(a: App) -> A<()> {
    let args = Options::parse();
    ensure!(
        a.get("HUB_RUNTIME_EXECUTOR_ENABLED", "false") == "true",
        "HUB_RUNTIME_EXECUTOR_ENABLED must be true"
    );
    for key in [
        "HUB_WORKER_TOKEN",
        "NODE_RUNTIME_TOKEN",
        "NODE_RUNTIME_INSTANCE_ID",
    ] {
        ensure!(!a.get(key, "").is_empty(), "missing {key}")
    }
    ensure!(
        a.get("HUB_WORKER_TOKEN", "") != a.get("NODE_RUNTIME_TOKEN", ""),
        "use distinct worker and registry tokens"
    );
    ensure!(
        secure_origin(a.get("HUB_WORKER_API_URL", "http://127.0.0.1:3900"))
            && secure_origin(a.get("NODE_REGISTRY_URL", "")),
        "use HTTPS or loopback URLs"
    );
    ensure!(
        a.map("NODE_TRUSTED_PUBLISHER_KEYS")
            .as_object()
            .is_some_and(|m| !m.is_empty()),
        "missing publisher keys"
    );
    let w = Worker {
        id: a.get("HUB_WORKER_ID", &id()).to_owned(),
        lease: a.num("HUB_WORKER_LEASE_SECONDS", 300).clamp(30, 3600),
        a,
    };
    loop {
        let result = tokio::select! {_=shutdown()=>break,r=w.once()=>r};
        if args.once {
            println!("{}", json!({"claimed":i32::from(result?)}));
            break;
        }
        if !matches!(result, Ok(true)) {
            if result.is_err() {
                eprintln!("control plane unavailable, retrying")
            }
            tokio::select! {_=shutdown()=>break,_=sleep(Wait::from_secs(5))=>{}}
        }
    }
    Ok(())
}
