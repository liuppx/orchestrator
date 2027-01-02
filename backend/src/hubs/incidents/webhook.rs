//! Local transactional outbox. Never hold database locks across HTTP.
use super::*;
const URL: &str = "HUB_MACHINE_ALERT_WEBHOOK_URL";
const TOKEN: &str = "HUB_MACHINE_ALERT_WEBHOOK_TOKEN";

pub(crate) fn validate(vars: &HashMap<String, String>) -> anyhow::Result<()> {
    if let Some(url) = vars.get(URL).filter(|s| !s.is_empty()) {
        anyhow::ensure!(
            secure_url(url) && !url.contains('#'),
            "invalid {URL}: use HTTPS or loopback HTTP without user information or fragments"
        );
    }
    if let Some(token) = vars.get(TOKEN).filter(|s| !s.is_empty()) {
        anyhow::ensure!(
            token.bytes().all(|b| b.is_ascii_graphic()),
            "invalid {TOKEN}"
        );
    }
    Ok(())
}
pub(super) fn configured(a: &App) -> bool {
    !a.get(URL, "").is_empty()
}

pub(super) async fn cancel(c: &mut PgConnection, incident: &str) -> Result<()> {
    q("UPDATE machine_alert_deliveries SET status='cancelled' WHERE incident_id=$1 AND status='pending'")
        .bind(incident).execute(c).await?;
    Ok(())
}

async fn enqueue(a: &App, c: &mut PgConnection, item: &V, event: &str) -> Result<()> {
    let incident = text(&item["id"]);
    let event_id = id();
    let payload = json!({
        "event_id":event_id,"event":event,"incident_id":incident,"hub_id":item["hub_id"],
        "created_at":Utc::now(),"opened_at":item["opened_at"],"occurrences":item["occurrences"],
        "alert":select(&item["alert"],"code severity title target_kind target_id observed_at value threshold"),
        "console_url":enrollment::backend(a).map(|url|format!("{url}/machines?incident={incident}"))
    });
    q(
        "INSERT INTO machine_alert_deliveries(incident_id,event_id,destination,payload,status)
        VALUES($1,$2,$3,$4,'pending') ON CONFLICT(incident_id) DO UPDATE SET
        event_id=excluded.event_id,destination=excluded.destination,payload=excluded.payload,
        status='pending',attempts=0,available_at=now()",
    )
    .bind(incident)
    .bind(event_id)
    .bind(digest(a.get(URL, "")))
    .bind(payload)
    .execute(c)
    .await?;
    Ok(())
}

pub(super) async fn recovery(a: &App, c: &mut PgConnection, item: &V) -> Result<()> {
    // Do not send an orphan recovery to a new destination or during silence.
    if configured(a)
        && item["notified_destination"] == digest(a.get(URL, ""))
        && !date(&item["silenced_until"]).is_ok_and(|t| t > Utc::now())
    {
        enqueue(a, c, item, "resolved").await?;
    }
    Ok(())
}

pub(super) async fn schedule(a: &App, c: &mut PgConnection) -> Result<()> {
    if !configured(a) {
        q("UPDATE machine_alert_deliveries SET status='cancelled' WHERE status='pending'")
            .execute(&mut *c)
            .await?;
        return Ok(());
    }
    let destination = digest(a.get(URL, ""));
    q("UPDATE machine_alert_deliveries SET status='cancelled' WHERE status='pending' AND destination<>$1")
        .bind(&destination).execute(&mut *c).await?;
    let items:Vec<V> = scalar(
        "UPDATE machine_alert_incidents i SET next_notification_at=now()+interval '1 hour'
         WHERE resolved_at IS NULL AND NOT unverified AND acknowledged_at IS NULL
           AND (silenced_until IS NULL OR silenced_until<=now()) AND next_notification_at<=now()
           AND NOT EXISTS (SELECT FROM machine_alert_deliveries d WHERE d.incident_id=i.id AND d.status='pending')
         RETURNING to_jsonb(i)")
        .fetch_all(&mut *c).await?;
    for item in items {
        let event = if item["notified_destination"] == destination {
            "reminder"
        } else {
            "opened"
        };
        enqueue(a, c, &item, event).await?;
    }
    Ok(())
}

pub async fn deliver_alert(a: &App) -> anyhow::Result<bool> {
    if !configured(a) {
        return Ok(false);
    }
    let pg = a.pg()?;
    let destination = digest(a.get(URL, ""));
    // A crashed sender relinquishes the claim after 30s. The event ID and
    // body are stable across attempts so a receiver can deduplicate them.
    let claimed:Option<(String,String,V,i32)> = sqlx::query_as(
        "UPDATE machine_alert_deliveries SET attempts=attempts+1,available_at=now()+interval '30 seconds'
        WHERE incident_id=(SELECT incident_id FROM machine_alert_deliveries
        WHERE status='pending' AND available_at<=now() AND destination=$1
        ORDER BY available_at,incident_id FOR UPDATE SKIP LOCKED LIMIT 1)
        RETURNING incident_id,event_id,payload,attempts")
        .bind(&destination).fetch_optional(pg).await?;
    let Some((incident, event_id, payload, attempt)) = claimed else {
        return Ok(false);
    };
    let mut req = a
        .http
        .post(a.get(URL, ""))
        .timeout(Wait::from_secs(5))
        .header("Idempotency-Key", &event_id)
        .json(&payload);
    if !a.get(TOKEN, "").is_empty() {
        req = req.bearer_auth(a.get(TOKEN, ""));
    }
    let sent = req.send().await.is_ok_and(|r| r.status().is_success());
    let mut tx = pg.begin().await?;
    // Lock in the same order as the evaluator and console actions.
    q("SELECT id FROM machine_alert_incidents WHERE id=$1 FOR UPDATE")
        .bind(&incident)
        .execute(&mut *tx)
        .await?;
    let status = if sent {
        "sent"
    } else if attempt >= 5 {
        "failed"
    } else {
        "pending"
    };
    let delay = 10 * 3_i32.pow((attempt - 1).min(3) as u32);
    let updated = q(
        "UPDATE machine_alert_deliveries SET status=$2,available_at=now()+make_interval(secs=>$3)
        WHERE event_id=$1 AND status='pending' AND attempts=$4",
    )
    .bind(&event_id)
    .bind(status)
    .bind(delay as f64)
    .bind(attempt)
    .execute(&mut *tx)
    .await?;
    if sent && updated.rows_affected() == 1 && payload["event"] != "resolved" {
        q("UPDATE machine_alert_incidents SET notified_destination=$2 WHERE id=$1")
            .bind(&incident)
            .bind(destination)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    if status == "failed" {
        eprintln!("Machine alert notification exhausted retries for event {event_id}");
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validate_webhook_config_without_echoing_credentials() {
        for url in [
            "http://example.org/secret",
            "https://user:secret@example.org/",
            "https://example.org/#secret",
        ] {
            let err = validate(&HashMap::from([(URL.into(), url.into())])).unwrap_err();
            assert!(!err.to_string().contains("secret"));
        }
        for url in ["", "http://127.0.0.1:4567", "https://example.org/alerts"] {
            validate(&HashMap::from([(URL.into(), url.into())])).unwrap();
        }
        assert!(validate(&HashMap::from([(TOKEN.into(), "bad\nvalue".into())])).is_err());
    }
}
