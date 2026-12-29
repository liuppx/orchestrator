use super::*;
#[derive(Parser)]
struct Options {
    #[arg(long)]
    database_url: Option<String>,
    #[arg(long)]
    worker_id: Option<String>,
    #[arg(long)]
    once: bool,
    #[arg(long)]
    retry_failed: bool,
    #[arg(long, default_value_t = 5)]
    interval_seconds: u64,
    #[arg(long, default_value_t = 20)]
    limit: i64,
}
async fn deliver(a: &App, e: &V) -> A<String> {
    let url = a.get("YEYING_WAREHOUSE_URL", "").trim_end_matches('/');
    let prefix = a
        .get(
            "YEYING_WAREHOUSE_ARCHIVE_PREFIX",
            "/services/orchestrator/events",
        )
        .trim_end_matches('/');
    let path = match e["object_path"].as_str() {
        Some(s) if !s.starts_with("/services/orchestrator/events/") => s.to_owned(),
        Some(s) => format!("{prefix}/{}", s.rsplit('/').next().unwrap()),
        None => format!("{prefix}/{}.json", text(&e["id"])),
    };
    ensure!(
        path.starts_with('/') && !path.contains(".."),
        "invalid path"
    );
    let body = e["payload"].to_string();
    let hash = digest(&body);
    ensure!(
        body.len() <= 5242880 && (e["checksum"].is_null() || e["checksum"] == hash),
        "invalid archive"
    );
    let data = json!({
        "name": "warehouse.object.put",
        "arguments": {"path":path,"content":body,"encoding":"utf-8","contentType":"application/json; charset=utf-8","checksumSha256":hash,"overwrite":false}
    });
    let reply = a
        .http
        .post(format!("{url}/api/v1/public/tools/warehouse/call"))
        .bearer_auth(a.get("YEYING_WAREHOUSE_TOOL_TOKEN", ""))
        .header("X-Request-ID", text(&e["id"]))
        .timeout(Wait::from_secs(
            a.num("YEYING_WAREHOUSE_REQUEST_TIMEOUT_SECONDS", 10)
                .clamp(1, 55) as u64,
        ))
        .json(&data)
        .send()
        .await?
        .error_for_status()?
        .json::<V>()
        .await?;
    ensure!(
        reply["name"] == "warehouse.object.put"
            && reply["result"]["path"] == path
            && reply["result"]["checksumSha256"] == hash,
        "archive mismatch"
    );
    for v in [&reply, &reply["data"], &reply["result"]] {
        for m in [v, &v["metadata"]] {
            for k in ["etag", "ETag", "eTag"] {
                if let Some(s) = m[k].as_str().filter(|s| !s.is_empty()) {
                    return Ok(s.chars().take(255).collect());
                }
            }
        }
    }
    anyhow::bail!("missing ETag")
}
pub async fn outbox(mut a: App) -> A<()> {
    let args = Options::parse();
    db::override_url(&mut a, args.database_url)?;
    let pg = a.pg()?;
    let worker = args.worker_id.unwrap_or_else(id);
    let limit = args.limit.clamp(1, 500);
    if args.retry_failed {
        let n = q(
            "UPDATE outbox_events SET status= 'pending', next_attempt_at=now(), attempts=0,
             last_error=NULL WHERE id IN (SELECT id
             FROM outbox_events WHERE status= 'failed'
             ORDER BY created_at LIMIT $1 FOR UPDATE SKIP LOCKED)",
        )
        .bind(limit)
        .execute(pg)
        .await?
        .rows_affected();
        println!("requeued={n}");
        return Ok(());
    }
    ensure!(
        secure_origin(a.get("YEYING_WAREHOUSE_URL", ""))
            && !a.get("YEYING_WAREHOUSE_TOOL_TOKEN", "").is_empty(),
        "configure Warehouse URL and token"
    );
    loop {
        let mut sent = 0;
        let mut claimed = 0;
        for _ in 0..limit {
            let row: Option<V> = scalar(
                "UPDATE outbox_events e SET status= 'leased', attempts=attempts+1,
                 lease_owner=$1, lease_expires_at=now()+interval '60 seconds'
                 WHERE id=(SELECT id FROM outbox_events
                 WHERE (status= 'pending' OR status= 'leased' AND lease_expires_at<=now()) AND
                 (next_attempt_at IS NULL OR next_attempt_at<=now())
                 ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED)
                 RETURNING to_jsonb(e)",
            )
            .bind(&worker)
            .fetch_optional(pg)
            .await?;
            let Some(e) = row else { break };
            claimed += 1;
            let res = tokio::select! {_=shutdown()=>return Ok(()),r=deliver(&a,&e)=>r};
            let n = e["attempts"].as_i64().unwrap();
            let status = match &res {
                Ok(_) => "delivered",
                Err(x)
                    if n < 8
                        && x.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                            e.is_timeout()
                                || e.is_connect()
                                || e.status().is_some_and(|s| s.is_server_error() || s == 429)
                        }) =>
                {
                    "pending"
                }
                _ => "failed",
            };
            let rows = q(
                "UPDATE outbox_events SET status=$4::text, lease_owner=NULL, lease_expires_at=NULL,
                 remote_etag=$5, last_error=CASE WHEN $4<> 'delivered' THEN
                 'Warehouse delivery failed' END, delivered_at=CASE WHEN $4= 'delivered' THEN
                 now() END, next_attempt_at=CASE WHEN $4= 'pending' THEN
                 now()+make_interval(secs=>$6::int) END
                 WHERE id=$1 AND lease_owner=$2 AND attempts=$3 AND status= 'leased' AND
                 lease_expires_at>now()",
            )
            .bind(text(&e["id"]))
            .bind(&worker)
            .bind(n as i32)
            .bind(status)
            .bind(res.ok())
            .bind(2_i32.pow(n.min(8) as u32))
            .execute(pg)
            .await?
            .rows_affected();
            if status == "delivered" {
                sent += rows
            }
        }
        println!("{}", json!({"claimed":claimed,"delivered":sent}));
        if args.once {
            return Ok(());
        }
        tokio::select! {_=shutdown()=>return Ok(()),_=sleep(Wait::from_secs(args.interval_seconds.max(1)))=>{}}
    }
}
