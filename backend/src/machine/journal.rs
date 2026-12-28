use super::*;

pub(super) struct JournalLock(fs::File);

impl Drop for JournalLock {
    fn drop(&mut self) {
        // Do not wait for the last inherited descriptor to close after a fork.
        let _ = self.0.unlock();
    }
}

pub(super) async fn open(path: &Path, hub: &str) -> A<(JournalLock, Conn)> {
    fs::create_dir_all(path.parent().unwrap())?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(format!("{}.lock", path.display()))?;
    lock.try_lock()?;
    let lock = JournalLock(lock);
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    private(path)?;
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .synchronous(sqlx::sqlite::SqliteSynchronous::Full);
    let mut db = Conn::connect_with(&opts).await?;
    sqlx::raw_sql(include_str!("../../sql/hub_client.sql"))
        .execute(&mut db)
        .await?;
    let old = meta(&mut db, "hub_id").await?;
    ensure!(
        old.is_empty() || old == hub,
        "journal belongs to another Hub"
    );
    set(&mut db, "hub_id", hub).await?;
    let interrupted: Vec<String> =
        scalar("SELECT run_id FROM hub_client_runs WHERE state IN ('queued','running')")
            .fetch_all(&mut db)
            .await?;
    for rid in interrupted {
        run_event(&mut db, &rid, "unknown", &uncertain()).await?;
    }
    Ok((lock, db))
}
pub async fn meta(db: &mut Conn, key: &str) -> A<String> {
    Ok(scalar("SELECT value FROM hub_client_meta WHERE key=?")
        .bind(key)
        .fetch_optional(db)
        .await?
        .unwrap_or_default())
}
pub async fn set(db: &mut Conn, key: &str, value: &str) -> A<()> {
    q("INSERT OR REPLACE INTO hub_client_meta(key,value) VALUES(?,?)")
        .bind(key)
        .bind(value)
        .execute(db)
        .await?;
    Ok(())
}
async fn enqueue(db: &mut Conn, mut event: V) -> A<()> {
    let seq = meta(db, "next_sequence").await?.parse::<i64>()?;
    event["sequence"] = json!(seq);
    event["event_id"] = json!(id());
    event["occurred_at"] = json!(Utc::now());
    catalog::schema(
        if event["type"] == "command" {
            "HubCommandEventV1"
        } else {
            "HubScheduledRunEventV1"
        },
        &event,
    )?;
    q("INSERT INTO hub_client_events VALUES(?,?,?)")
        .bind(seq)
        .bind(event.to_string())
        .bind(Utc::now())
        .execute(&mut *db)
        .await?;
    set(db, "next_sequence", &(seq + 1).to_string()).await
}
pub async fn record(db: &mut Conn, c: &V, result: V) -> A<()> {
    let mut tx = db.begin().await?;
    q("INSERT OR REPLACE INTO hub_client_commands VALUES(?,?,?,?,?,?)")
        .bind(text(&c["command_id"]))
        .bind(c.to_string())
        .bind(c["attempt"].as_i64())
        .bind(text(&result["phase"]))
        .bind(result.to_string())
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?;
    let mut e = select(
        &result,
        "phase observed_state progress_percent result error_code",
    );
    e["type"] = json!("command");
    for k in ["command_id", "attempt", "desired_revision"] {
        e[k] = c[k].clone()
    }
    enqueue(&mut tx, e).await?;
    tx.commit().await?;
    Ok(())
}
pub async fn run_event(db: &mut Conn, rid: &str, state: &str, result: &V) -> A<()> {
    let mut tx = db.begin().await?;
    let row = q(
        "UPDATE hub_client_runs SET state=?, result_json=?, updated_at=?
         WHERE run_id=? RETURNING *",
    )
    .bind(state)
    .bind(result.to_string())
    .bind(Utc::now())
    .bind(rid)
    .fetch_one(&mut *tx)
    .await?;
    let mut e = json!({
        "type": "scheduled_run",
        "run_id": rid,
        "state": state,
        "started_at": row.get::<String,
        _>("created_at"),
        "exit_code": result["result"]["exit_code"],
        "log_ref": result["result"]["log_ref"],
        "error_code": result["error_code"]
    });
    for k in [
        "instance_id",
        "runtime_type",
        "command_id",
        "trigger",
        "scheduled_for",
    ] {
        e[k] = json!(row.get::<Option<String>, _>(k))
    }
    if state != "running" {
        e["finished_at"] = json!(Utc::now())
    }
    enqueue(&mut tx, e).await?;
    tx.commit().await?;
    Ok(())
}
pub async fn flush(client: &Client, db: &mut Conn) -> A<()> {
    loop {
        let cursor = meta(db, "acked_sequence").await?.parse::<i64>()?;
        let batch: Vec<String> = scalar(
            "SELECT payload_json FROM hub_client_events
             WHERE sequence>? ORDER BY sequence
             LIMIT 50",
        )
        .bind(cursor)
        .fetch_all(&mut *db)
        .await?;
        if batch.is_empty() {
            return Ok(());
        }
        let events = batch
            .iter()
            .map(|s| serde_json::from_str::<V>(s))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let res = client
            .request(
                Method::POST,
                "events",
                json!({"protocol_version":"1.0","after_sequence":cursor,"events":events}),
            )
            .await?;
        let ack = cursor + events.len() as i64;
        ensure!(
            res["accepted_through_sequence"] == ack,
            "incorrect event acknowledgement"
        );
        let mut tx = db.begin().await?;
        q("DELETE FROM hub_client_events WHERE sequence<=?")
            .bind(ack)
            .execute(&mut *tx)
            .await?;
        set(&mut tx, "acked_sequence", &ack.to_string()).await?;
        tx.commit().await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn restart_fences_interrupted_runs_and_preserves_unsent_events() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("client.sqlite3");
        let rid = id();
        {
            let (_guard, mut db) = open(&file, "machine-a").await.unwrap();
            assert!(open(&file, "machine-a").await.is_err());
            let now = Utc::now().to_rfc3339();
            q(
                "INSERT INTO hub_client_runs VALUES(?, 'job', 'yeying-operations', ?, 'schedule',
                 'running', NULL, '{}', ?, ?)",
            )
            .bind(&rid)
            .bind(&now)
            .bind(&now)
            .bind(&now)
            .execute(&mut db)
            .await
            .unwrap();
            run_event(&mut db, &rid, "running", &V::Null).await.unwrap();
            db.close().await.unwrap();
        }
        let error = open(&file, "machine-b").await.err().unwrap();
        assert_eq!(error.to_string(), "journal belongs to another Hub");
        for _ in 0..2 {
            let (_guard, mut db) = open(&file, "machine-a").await.unwrap();
            let events: Vec<String> = scalar(
                "SELECT json_extract(payload_json, '$.state' )
                 FROM hub_client_events ORDER BY sequence",
            )
            .fetch_all(&mut db)
            .await
            .unwrap();
            assert_eq!(events, ["running", "unknown"]);
            assert_eq!(meta(&mut db, "acked_sequence").await.unwrap(), "0");
            assert_eq!(meta(&mut db, "next_sequence").await.unwrap(), "3");
            db.close().await.unwrap();
        }
    }
}
