//! Machine tasks have no agent_instances row. Read their scheduled_run events,
//! keeping command submission, schedule status and actual execution separate.
use super::*;

fn managed_task(item: &V) -> bool {
    item["workload_type"] == "task"
        && item.get("cron_observation").is_none()
        && !text(&item["instance_id"]).starts_with("cron.")
}

fn summary(event: &V) -> V {
    let mut run = select(
        event,
        "run_id trigger scheduled_for started_at finished_at exit_code error_code",
    );
    run["status"] = event["state"].clone();
    run["updated_at"] = event["occurred_at"].clone();
    if let (Ok(start), Ok(end)) = (date(&event["started_at"]), date(&event["finished_at"]))
        && end >= start
    {
        run["duration_seconds"] = json!((end - start).num_milliseconds() as f64 / 1000.0);
    }
    run
}

// One indexed lookup per visible task in a single database round trip. Do not
// infer task results from the last 30 commands shared by the entire machine.
pub(super) async fn attach(pg: &mut PgConnection, machines: &mut [V]) -> Result<()> {
    let mut hubs = Vec::new();
    let mut ids = Vec::new();
    let mut positions = Vec::new();
    for (m, machine) in machines.iter().enumerate() {
        for (w, item) in list(&machine["workloads"]).iter().enumerate() {
            if managed_task(item) {
                hubs.push(text(&machine["id"]).to_owned());
                ids.push(text(&item["instance_id"]).to_owned());
                positions.push((m, w));
            }
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let rows: Vec<Option<V>> = scalar(
        "SELECT (SELECT payload FROM machine_hub_events
                  WHERE hub_id=t.hub AND payload->>'instance_id'=t.instance
                  AND event_type='scheduled_run' AND payload->>'runtime_type'='yeying-operations'
                  ORDER BY sequence DESC LIMIT 1)
         FROM unnest($1::text[], $2::text[]) WITH ORDINALITY AS t(hub, instance, n) ORDER BY t.n",
    )
    .bind(hubs)
    .bind(ids)
    .fetch_all(pg)
    .await?;
    for ((m, w), event) in positions.into_iter().zip(rows) {
        if let Some(event) = event {
            machines[m]["workloads"][w]["latest_run"] = summary(&event);
        }
    }
    Ok(())
}

pub(super) async fn history(pg: &PgPool, hub: &str, instance: &str) -> Result<Response> {
    check(valid_id(instance), 422, "invalid task instance")?;
    let items: Option<V> =
        scalar("SELECT inventory_json->'instances' FROM machine_hubs WHERE id=$1")
            .bind(hub)
            .fetch_optional(pg)
            .await?
            .flatten();
    check(
        items.as_ref().is_some_and(|v| {
            list(v).iter().any(|item| {
                item["instance_id"] == instance && item["runtime_type"] == OPS && managed_task(item)
            })
        }),
        404,
        "任务不存在或未授权",
    )?;
    let events: Vec<V> = scalar(
        "SELECT payload FROM (
            SELECT DISTINCT ON (payload->>'run_id') payload, sequence
            FROM machine_hub_events
            WHERE hub_id=$1 AND payload->>'instance_id'=$2
              AND event_type='scheduled_run' AND payload->>'runtime_type'='yeying-operations'
            ORDER BY payload->>'run_id', sequence DESC
         ) runs ORDER BY sequence DESC LIMIT 30",
    )
    .bind(hub)
    .bind(instance)
    .fetch_all(pg)
    .await?;
    Ok(response(V::Array(events.iter().map(summary).collect())))
}
