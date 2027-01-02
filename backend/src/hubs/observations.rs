//! Shared freshness and revision rules for the operator view, issuance and delivery.
use super::*;

pub(super) fn recent(at: &V, now: DateTime<Utc>, seconds: i64) -> bool {
    date(at)
        .is_ok_and(|t| t >= now - Duration::seconds(seconds) && t <= now + Duration::seconds(30))
}

pub(super) fn inventory_fresh(a: &App, hub: &V, now: DateTime<Utc>) -> bool {
    let ttl = max_age(a);
    recent(&hub["inventory_received_at"], now, ttl)
        && recent(&hub["inventory_json"]["captured_at"], now, ttl)
}

fn max_age(a: &App) -> i64 {
    a.num("HUB_INVENTORY_MAX_AGE_SECONDS", 90).clamp(10, 3600)
}

pub(super) fn observed(a: &App, item: &V, now: DateTime<Utc>) -> bool {
    recent(&item["observed_at"], now, max_age(a))
}

use protocol::target_revision as revision;
pub(super) fn allowed(item: &V, op: &str) -> bool {
    if item.get("cron_observation").is_some() || text(&item["instance_id"]).starts_with("cron.") {
        return false;
    }
    match text(&item["management"]) {
        "candidate" => op == "adopt_service",
        "managed" => {
            op == "unmanage_service"
                || (matches!(op, "start_instance" | "stop_instance" | "restart_instance")
                    && list(&item["permitted_actions"]).iter().any(|v| v == op))
        }
        _ => {
            !matches!(op, "adopt_service" | "unmanage_service")
                && !text(&item["instance_id"]).starts_with("discovered.")
        }
    }
}

pub(super) fn matches_target(a: &App, hub: &V, command: &V) -> bool {
    let now = Utc::now();
    online(a, hub)
        && inventory_fresh(a, hub, now)
        && list(&hub["metadata_json"]["adapters"]).iter().any(|ad| {
            ad["runtime_type"] == OPS && list(&ad["capabilities"]).contains(&command["operation"])
        })
        && list(&hub["inventory_json"]["instances"])
            .iter()
            .any(|item| {
                item["instance_id"] == command["target_instance_id"]
                    && item["runtime_type"] == OPS
                    && allowed(item, text(&command["operation"]))
                    && observed(a, item, now)
                    && command["target_revision"] == revision(item)
                    && list(&item["capabilities"]).contains(&command["operation"])
            })
}

fn usage(total: &V, available: &V) -> Option<f64> {
    let total = total
        .as_u64()
        .filter(|n| (1..=9_007_199_254_740_991).contains(n))?;
    let free = available.as_u64().filter(|n| *n <= total)?;
    Some(100.0 * (total - free) as f64 / total as f64)
}

// Heartbeat resources are an extensible v1 map. Only project supported, bounded counters.
pub(super) fn metrics(raw: &V) -> V {
    let cpu = raw["cpu_percent"]
        .as_f64()
        .filter(|n| (0.0..=100.0).contains(n));
    let mut result = json!({
        "sampled_at": date(&raw["sampled_at"]).ok(),
        "cpu_percent": cpu,
        "load_1m": raw["load_1m"].as_f64().filter(|n| (0.0..=1_000_000.0).contains(n)),
        "uptime_seconds": raw["uptime_seconds"].as_u64().filter(|n| *n <= 10_000_000_000)
    });
    for name in ["memory", "disk"] {
        let total = format!("{name}_total_bytes");
        let available = format!("{name}_available_bytes");
        let percent = usage(&raw[&total], &raw[&available]);
        result[format!("{name}_percent")] = json!(percent);
        for key in [total, available] {
            result[&key] = if percent.is_some() {
                raw[&key].clone()
            } else {
                V::Null
            };
        }
    }
    result
}

const RESOURCE_MAX_AGE_SECONDS: i64 = 90;

pub(super) async fn sample(c: &mut PgConnection, hub: &str, raw: &V) -> Result<()> {
    if !recent(&raw["sampled_at"], Utc::now(), RESOURCE_MAX_AGE_SECONDS) {
        return Ok(());
    }
    let values = metrics(raw);
    q("INSERT INTO machine_resource_samples AS s
          (hub_id, minute, sampled_at, cpu_percent, memory_percent, disk_percent)
       VALUES ($1, date_trunc('minute', $2::timestamptz), $2, $3, $4, $5)
       ON CONFLICT (hub_id, minute) DO UPDATE
       SET sampled_at=excluded.sampled_at, cpu_percent=excluded.cpu_percent,
           memory_percent=excluded.memory_percent, disk_percent=excluded.disk_percent
       WHERE s.sampled_at < excluded.sampled_at")
    .bind(hub)
    .bind(date(&values["sampled_at"])?)
    .bind(values["cpu_percent"].as_f64())
    .bind(values["memory_percent"].as_f64())
    .bind(values["disk_percent"].as_f64())
    .execute(&mut *c)
    .await?;
    q("DELETE FROM machine_resource_samples WHERE hub_id=$1
        AND minute < date_trunc('minute', now()) - interval '59 minutes'")
    .bind(hub)
    .execute(c)
    .await?;
    Ok(())
}

pub(super) async fn history(pg: &PgPool, h: &str) -> Result<Response> {
    let points: Vec<V> = scalar(
        "SELECT to_jsonb(s) - 'hub_id' - 'minute' FROM machine_resource_samples s
         WHERE hub_id=$1 AND minute BETWEEN date_trunc('minute', now()) - interval '59 minutes'
             AND date_trunc('minute', now()) ORDER BY minute",
    )
    .bind(h)
    .fetch_all(pg)
    .await?;
    Ok(response(json!(points)))
}

pub(super) fn machine(a: &App, row: &V, can_manage_adoption: bool, operator: bool) -> V {
    let meta = &row["metadata_json"];
    let adapter = list(&meta["adapters"])
        .iter()
        .find(|x| x["runtime_type"] == OPS);
    let connected = online(a, row);
    let status = if connected {
        "online"
    } else if row["last_seen_at"].is_null() {
        "pending"
    } else {
        "offline"
    };
    let now = Utc::now();
    let fresh = inventory_fresh(a, row, now);
    let workloads: Vec<_> = list(&row["inventory_json"]["instances"])
        .iter()
        .filter(|x| {
            x["runtime_type"] == OPS && matches!(text(&x["workload_type"]), "service" | "task")
        })
        .map(|i| {
            let mut w = select(
                i,
                "instance_id workload_type display_name runtime_version deploy_version
                port observed_state observed_at probe schedule task_revision cron_observation service_source service_unit management permitted_actions uptime_seconds",
            );
            if let Some(observation) = w.get_mut("cron_observation") {
                let mut summary = json!({});
                if let Some(report) = observation.get("report") {
                    summary["report"] = select(report,"status updated_at exit_code duration_seconds blocked_count unresolved_count diagnosis");
                }
                *observation = summary;
            }
            if w["display_name"].is_null() {
                w["display_name"] = w["instance_id"].clone();
            }
            w["target_revision"] = json!(revision(i));
            w["stale"] = json!(!connected || !fresh || !observed(a, i, now));
            if i["workload_type"] == "task" {
                w["next_run_at"] = json!(if w["stale"] == false && i["observed_state"] == "running" {
                    protocol::next_task_slot(&i["schedule"], &i["schedule_enabled_at"], now)
                } else {
                    None
                });
            }
            w["capabilities"] = V::Array(
                list(&i["capabilities"])
                    .iter()
                    .filter(|op| {
                        adapter.is_some_and(|ad| list(&ad["capabilities"]).contains(op))
                            && allowed(i, text(op))
                            && if matches!(text(op), "adopt_service" | "unmanage_service") {
                                can_manage_adoption
                            } else {
                                operator
                            }
                            && matches!(
                                text(op),
                                "adopt_service"
                                    | "unmanage_service"
                                    | "start_instance"
                                    | "stop_instance"
                                    | "restart_instance"
                                    | "inspect_instance"
                                    | "diagnose_instance"
                                    | "get_instance_logs"
                                    | "deploy_instance"
                                    | "run_instance_once"
                            )
                    })
                    .cloned()
                    .collect(),
            );
            w
        })
        .collect();
    let issues: Vec<_> = list(&row["inventory_json"]["discovery_issues"])
        .iter()
        .map(|issue| select(issue, "service_id reason"))
        .collect();
    let resources = metrics(&meta["resources"]);
    json!({
        "id": row["id"], "display_name": names::display(row), "can_rename":operator, "can_manage_alerts":operator, "can_manage_system_tasks":operator, "status": status, "last_seen_at": row["last_seen_at"],
        "profile": profiles::visible(row, operator), "profile_revision":row["profile_revision"],
        "can_edit_profile":operator, "can_publish_tasks":operator,
        "hostname": meta["hostname"], "operating_system": meta["operating_system"],
        "architecture": meta["architecture"], "hub_version": meta["hub_version"],
        "protocol_version": meta["protocol_version"],
        "cpu_count": meta["resources"]["cpu_count"].as_u64().filter(|n| (1..=1_000_000).contains(n)),
        "resources": resources,
        "resources_stale": !connected || !recent(&resources["sampled_at"], now, RESOURCE_MAX_AGE_SECONDS),
        "inventory_revision": row["inventory_revision"],
        "inventory_captured_at": row["inventory_json"]["captured_at"],
        "inventory_stale": !connected || !fresh,
        "operations_enabled": adapter.is_some(), "workloads": workloads,
        "discovery_issues": issues
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn external_cron_never_allows_commands() {
        for item in [
            json!({"instance_id":"cron.daily"}),
            json!({"cron_observation":{}, "management":"candidate"}),
        ] {
            for operation in [
                "run_instance_once",
                "start_instance",
                "adopt_service",
                "stop_instance",
            ] {
                assert!(!allowed(&item, operation));
            }
        }
    }

    #[test]
    fn revision_tracks_the_target_and_ignores_refreshes() {
        let mut sample = json!({"observed_at":Utc::now(),"runtime_version":"v1","capabilities":["stop_instance"]});
        let original = revision(&sample);
        sample["observed_at"] = json!(Utc::now() + Duration::seconds(8));
        assert_eq!(revision(&sample), original);
        for k in [
            "observed_state",
            "deploy_version",
            "runtime_version",
            "capabilities",
            "instance_id",
        ] {
            let mut changed = sample.clone();
            changed[k] = json!("changed");
            assert_ne!(revision(&changed), original);
        }
    }
    #[test]
    fn reject_stale_and_future_clock_values() {
        let now = Utc::now();
        for (delta, expected) in [
            (-91, false),
            (-90, true),
            (0, true),
            (30, true),
            (31, false),
        ] {
            assert_eq!(
                recent(&json!(now + Duration::seconds(delta)), now, 90),
                expected
            );
        }
        assert!(!recent(&V::Null, now, 90));
    }
    #[test]
    fn metrics_hide_unrecognized_or_invalid_values() {
        let raw = json!({"cpu_percent":101,"disk_total_bytes":3,"disk_available_bytes":4,
            "memory_total_bytes":1024,"memory_available_bytes":256,"other":"private"});
        let v = metrics(&raw);
        assert_eq!(v["memory_percent"], 75.0);
        assert!(!v.to_string().contains("private"));
        for key in [
            "sampled_at",
            "cpu_percent",
            "disk_total_bytes",
            "disk_available_bytes",
            "disk_percent",
        ] {
            assert!(v[key].is_null());
        }
    }
}
