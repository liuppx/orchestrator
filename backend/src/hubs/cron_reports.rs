//! Keep the last 30 distinct reports per machine and cron file. The caller
//! holds the hub row lock. A retried inventory never appends a second run.
use super::*;

pub(super) async fn record(c: &mut PgConnection, hub: &str, item: &V) -> Result<()> {
    let observation = &item["cron_observation"];
    let instance = text(&item["instance_id"]);
    let mut changed = false;
    for report in observation
        .get("report")
        .into_iter()
        .chain(list(&observation["previous"]))
    {
        let updated = date(&report["updated_at"])?;
        if updated > Utc::now() + Duration::seconds(30) {
            continue;
        }
        let key = report["run_key"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| digest(updated.to_rfc3339()));
        let public = select(
            report,
            "status updated_at exit_code duration_seconds blocked_count unresolved_count diagnosis",
        );
        changed |= q("INSERT INTO machine_cron_reports AS r
            (hub_id, instance_id, report_key, updated_at, report) VALUES ($1,$2,$3,$4,$5)
            ON CONFLICT (hub_id,instance_id,report_key) DO UPDATE
            SET report=excluded.report, updated_at=excluded.updated_at
            WHERE excluded.updated_at >= r.updated_at AND r.report IS DISTINCT FROM excluded.report
              AND (r.report->>'status'='running' OR excluded.report->>'status'<>'running')
              AND NOT (excluded.updated_at=r.updated_at
                       AND coalesce(r.report->>'diagnosis','')='upstream_fetch_failed'
                       AND coalesce(excluded.report->>'diagnosis','')='nonzero_exit')")
        .bind(hub)
        .bind(instance)
        .bind(key)
        .bind(updated)
        .bind(public)
        .execute(&mut *c)
        .await?
        .rows_affected()
            > 0;
    }
    if changed {
        q("DELETE FROM machine_cron_reports WHERE hub_id=$1 AND instance_id=$2
            AND report_key IN (SELECT report_key FROM machine_cron_reports
            WHERE hub_id=$1 AND instance_id=$2 ORDER BY updated_at DESC, report_key DESC OFFSET 30)")
            .bind(hub).bind(instance).execute(c).await?;
    }
    Ok(())
}

pub(super) async fn history(pg: &PgPool, hub: &str, instance: &str) -> Result<Response> {
    check(
        instance.strip_prefix("cron.").is_some_and(|file| {
            (1..=64).contains(&file.len())
                && file
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        }),
        422,
        "invalid cron instance",
    )?;
    let reports: Vec<V> = scalar(
        "SELECT report FROM machine_cron_reports
        WHERE hub_id=$1 AND instance_id=$2 ORDER BY updated_at DESC, report_key DESC LIMIT 30",
    )
    .bind(hub)
    .bind(instance)
    .fetch_all(pg)
    .await?;
    Ok(response(json!(reports)))
}
