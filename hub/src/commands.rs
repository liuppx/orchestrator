//! Command execution, lease renewal and local scheduled runs.
use super::*;

pub(super) fn success(s: &str) -> V {
    json!({"phase":"succeeded","observed_state":s,"progress_percent":100})
}
pub(super) fn failed(s: &str) -> V {
    json!({"phase":"failed","observed_state":"error","error_code":s})
}
pub(super) fn uncertain() -> V {
    json!({"phase":"unknown","error_code":"EXECUTION_UNCERTAIN","observed_state":"unknown"})
}
pub(super) fn run_result(c: &V, start: DateTime<Utc>, code: i32, state: &str) -> V {
    let mut v = if code == 0 {
        success(state)
    } else {
        failed("TASK_FAILED")
    };
    v["result"] = json!({
        "kind": "instance_run",
        "run_id": c["operation_payload"]["run_id"],
        "state": v["phase"],
        "exit_code": code,
        "started_at": start,
        "finished_at": Utc::now()
    });
    v
}
pub(super) fn latest(s: &V, anchor: DateTime<Utc>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if anchor >= now {
        return None;
    }
    let slot = if s["kind"] == "interval" {
        let step = s["seconds"].as_i64().filter(|n| *n >= 60)?;
        anchor + Duration::seconds((now - anchor).num_seconds() / step * step)
    } else {
        let tz = s["timezone"]
            .as_str()
            .unwrap_or("UTC")
            .parse::<chrono_tz::Tz>()
            .ok()?;
        text(&s["expr"])
            .parse::<croner::Cron>()
            .ok()?
            .find_previous_occurrence(&now.with_timezone(&tz), true)
            .ok()?
            .to_utc()
    };
    (slot > anchor).then_some(slot)
}

impl Client {
    async fn renew(&self, c: &V) -> A<()> {
        let path = format!("commands/{}/lease", text(&c["command_id"]));
        let result = self
            .request(Method::POST, &path, json!({"attempt":c["attempt"]}))
            .await?;
        ensure!(
            result["command_id"] == c["command_id"]
                && result["attempt"] == c["attempt"]
                && date(&result["lease_expires_at"])? > Utc::now(),
            "invalid lease"
        );
        Ok(())
    }
    async fn execute(&self, db: &mut Conn, c: &V) -> A<V> {
        let rt = text(&c["runtime_type"]);
        let op = text(&c["operation"]);
        if !self
            .adapters
            .iter()
            .any(|v| v["runtime_type"] == rt && list(&v["capabilities"]).contains(&c["operation"]))
        {
            return Ok(failed("NOT_ALLOWED"));
        }
        if rt == protocol::OPS {
            if discovery::is_target(c) {
                return match &self.discovery {
                    Some(source) => source.execute(db, c).await,
                    None => Ok(failed("NOT_ALLOWED")),
                };
            }
            return self.operations()?.execute(c).await;
        }
        if rt == "simulated" {
            ensure!(c["target_instance_id"] == "simulated-1", "unknown instance");
            let path = self.dir.join("simulated.json");
            let mut state = state::read(&path, json!("stopped"))?;
            match op {
                "stop_instance" => state = json!("stopped"),
                "start_instance" | "restart_instance" => state = json!("running"),
                "run_instance_once" => return Ok(run_result(c, Utc::now(), 0, text(&state))),
                _ => {}
            }
            state::save(&path, &state)?;
            return Ok(success(text(&state)));
        }
        self.runtime_command(c).await
    }
    async fn guarded(&self, db: &mut Conn, c: &V) -> V {
        let future = self.execute(db, c);
        tokio::pin!(future);
        let manual = c["command_id"].is_string();
        let end = if manual {
            (date(&c["expires_at"]).unwrap_or_else(|_| Utc::now()) - Utc::now())
                .to_std()
                .unwrap_or_default()
        } else {
            Wait::from_secs(86400)
        };
        // Continue polling the subprocess and its deadline while the control
        // plane is slow. Heartbeat delivery must not extend a command lease.
        let maintain = async {
            loop {
                sleep(Wait::from_secs(15)).await;
                if manual && self.renew(c).await.is_err() {
                    return;
                }
                if matches!(
                    timeout(Wait::from_secs(5), self.heartbeat()).await,
                    Ok(Ok(()))
                ) {
                    self.mark_ready();
                }
            }
        };
        tokio::select! {
            biased;
            _ = sleep(end) => uncertain(),
            _ = maintain => uncertain(),
            result = &mut future => result.unwrap_or_else(|_| uncertain()),
        }
    }
    pub(super) async fn command(&self, db: &mut Conn, c: &V) -> A<()> {
        protocol::schema("HubCommandV1", c)?;
        protocol::validate_command(c)?;
        self.renew(c).await?;
        if let Some(row) = q("SELECT * FROM hub_client_commands WHERE command_id=?")
            .bind(text(&c["command_id"]))
            .fetch_optional(&mut *db)
            .await?
        {
            let old: V = serde_json::from_str(row.get("payload_json"))?;
            ensure!(
                [
                    "target_instance_id",
                    "operation",
                    "desired_revision",
                    "runtime_type"
                ]
                .iter()
                .all(|k| old[k] == c[k]),
                "command conflict"
            );
            let status: &str = row.get("status");
            if status != "accepted" {
                let mut v: V = serde_json::from_str(row.get("result_json"))?;
                if status == "running" {
                    v = uncertain()
                } else {
                    v["phase"] = json!(status)
                }
                return record(db, c, v).await;
            }
        }
        if c["operation"] != "create_instance"
            && !discovery::is_target(c)
            && !self.items()?.iter().any(|item| {
                item["instance_id"] == c["target_instance_id"]
                    && item["runtime_type"] == c["runtime_type"]
                    && list(&item["capabilities"]).contains(&c["operation"])
            })
        {
            return record(
                db,
                c,
                json!({"phase":"rejected","error_code":"NOT_ALLOWED","observed_state":"unknown"}),
            )
            .await;
        }
        record(db, c, json!({"phase":"accepted"})).await?;
        flush(self, db).await?;
        self.renew(c).await?;
        record(db, c, json!({"phase":"running"})).await?;
        let outcome = if c["operation"] == "run_instance_once" {
            self.run_task(db, c).await?
        } else {
            self.guarded(db, c).await
        };
        record(db, c, outcome).await
    }
    async fn run_task(&self, db: &mut Conn, c: &V) -> A<V> {
        let p = &c["operation_payload"];
        let rid = text(&p["run_id"]);
        let key = text(&c["target_instance_id"]);
        let time = date(&p["scheduled_for"])?;
        let now = Utc::now();
        let n = q(
            "INSERT OR IGNORE INTO hub_client_runs(run_id, instance_id, runtime_type,
             scheduled_for, trigger, state, command_id, result_json, created_at, updated_at)
             VALUES(?, ?, ?, ?, ?, 'running', ?, '{}', ?, ?)",
        )
        .bind(rid)
        .bind(key)
        .bind(text(&c["runtime_type"]))
        .bind(time.to_rfc3339_opts(chrono::SecondsFormat::Micros, false))
        .bind(text(&p["trigger"]))
        .bind(c["command_id"].as_str())
        .bind(now)
        .bind(now)
        .execute(&mut *db)
        .await?;
        if n.rows_affected() == 0 {
            return Ok(uncertain());
        }
        run_event(db, rid, "running", &V::Null).await?;
        let result = self.guarded(db, c).await;
        let state = match text(&result["phase"]) {
            "rejected" => "failed",
            phase => phase,
        };
        run_event(db, rid, state, &result).await?;
        Ok(result)
    }
    pub(super) async fn schedules(&self, db: &mut Conn) -> A<()> {
        for item in self.items()? {
            if item["deployment_mode"] != "scheduled"
                || !list(&item["capabilities"]).contains(&json!("run_instance_once"))
            {
                continue;
            }
            let key = text(&item["instance_id"]);
            let rt = text(&item["runtime_type"]);
            let since = if rt == protocol::OPS {
                self.operations()?.enabled(key)
            } else {
                self.enabled(rt, key)?
            };
            let Some(since) = since else { continue };
            let last: Option<String> = scalar(
                "SELECT max(scheduled_for) FROM hub_client_runs
                 WHERE instance_id=? AND trigger= 'schedule'",
            )
            .bind(key)
            .fetch_one(&mut *db)
            .await?;
            let anchor = last
                .and_then(|s| s.parse().ok())
                .unwrap_or(since)
                .max(since);
            if let Some(slot) = latest(&item["schedule"], anchor, Utc::now()) {
                let c = json!({
                    "target_instance_id": key,
                    "runtime_type": rt,
                    "operation": "run_instance_once",
                    "operation_payload": {"kind":"run_once","run_id":id(),"trigger":"schedule","scheduled_for":slot,"timeout_seconds":86400}
                });
                self.run_task(db, &c).await?;
            }
        }
        Ok(())
    }
}
