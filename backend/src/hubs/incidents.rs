//! Monitor independently of browser activity. Each (Hub, condition, target)
//! has at most one unresolved episode. Lost observations never prove recovery.
use super::*;
use std::time::Duration as Wait;
mod webhook;
pub use webhook::deliver_alert;
pub(crate) use webhook::validate;

pub fn start_alert_monitor(a: App) {
    tokio::spawn(async move {
        let mut initialized = false;
        loop {
            if evaluate_alerts(&a).await.is_err() {
                eprintln!("Machine alert evaluation failed");
            } else if !initialized && webhook::configured(&a) {
                initialized = true;
                let sender = a.clone();
                tokio::spawn(async move {
                    loop {
                        match deliver_alert(&sender).await {
                            Ok(true) => continue,
                            Ok(false) => (),
                            Err(_) => eprintln!("Machine alert delivery queue unavailable"),
                        }
                        tokio::time::sleep(Wait::from_secs(2)).await;
                    }
                });
            }
            tokio::time::sleep(Wait::from_secs(15)).await;
        }
    });
}

// Only close when the source actually reports a known outcome. In particular,
// a running task, a missing metric and a disappeared service are inconclusive.
fn recovered(view: &V, alert: &V) -> bool {
    if view["status"] != "online" {
        return false;
    }
    match text(&alert["code"]) {
        "machine_offline" => true,
        "resource_sample_stale" => view["resources_stale"] == false,
        "cpu_high" | "disk_high" | "memory_high" => {
            let metric = text(&alert["code"]).replace("_high", "_percent");
            view["resources_stale"] == false && view["resources"][metric].is_number()
        }
        _ if view["inventory_stale"] != false => false,
        "inventory_stale" => true,
        "system_task_missing" => list(&view["system_tasks"])
            .iter()
            .any(|job| job["id"] == alert["target_id"] && job["status"] == "present"),
        "service_discovery_issue" => list(&view["workloads"]).iter().any(|w| {
            w["instance_id"] == format!("discovered.{}", text(&alert["target_id"]))
                && w["stale"] == false
        }),
        code => list(&view["workloads"]).iter().any(|w| {
            if w["instance_id"] != alert["target_id"]
                || w["stale"] != false
                || w["workload_type"] != alert["target_kind"]
            {
                return false;
            }
            match code {
                "service_unhealthy" => w["observed_state"] == "running",
                "hub_task_failed" => w["latest_run"]["status"] == "succeeded",
                "scheduled_task_failed" | "scheduled_task_attention" => {
                    w["cron_observation"]["report"]["status"] == "succeeded"
                }
                _ => false,
            }
        }),
    }
}

pub async fn evaluate_alerts(a: &App) -> anyhow::Result<()> {
    let mut tx = a.pg()?.begin().await?;
    let locked: bool =
        scalar("SELECT pg_try_advisory_xact_lock(725454129,hashtext(current_schema()))")
            .fetch_one(&mut *tx)
            .await?;
    if !locked {
        return Ok(());
    }
    let rows: Vec<V> =
        scalar("SELECT to_jsonb(h) FROM machine_hubs h WHERE last_seen_at IS NOT NULL")
            .fetch_all(&mut *tx)
            .await?;
    let mut views: Vec<_> = rows
        .iter()
        .map(|h| observations::machine(a, h, false, false))
        .collect();
    task_runs::attach(&mut tx, &mut views).await?;
    system_tasks::attach(&mut tx, &mut views, &rows).await?;
    let open: Vec<V> = scalar(
        "SELECT to_jsonb(i) FROM machine_alert_incidents i WHERE resolved_at IS NULL FOR UPDATE",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut existing = HashMap::new();
    for item in &open {
        existing.insert(
            (text(&item["hub_id"]), text(&item["alert_key"]).to_owned()),
            item,
        );
    }
    let mut by_hub = HashMap::new();
    for view in &views {
        let hub = text(&view["id"]);
        by_hub.insert(hub, view);
        for alert in alerts::current(a, view) {
            let key = text(&alert["id"]);
            if let Some(item) = existing.remove(&(hub, key.to_owned())) {
                let changed = item["alert"]["observed_at"] != alert["observed_at"];
                let escalated =
                    alert["severity"] == "critical" && item["alert"]["severity"] != "critical";
                if item["alert"] != alert || item["unverified"] == true {
                    q(
                        "UPDATE machine_alert_incidents SET alert=$2, unverified=false,
                        last_seen_at=CASE WHEN $3 THEN now() ELSE last_seen_at END,
                        occurrences=occurrences+$3::boolean::int,
                        revision=revision+(unverified OR $4)::int,
                        acknowledged_at=CASE WHEN $4 THEN NULL ELSE acknowledged_at END,
                        next_notification_at=CASE WHEN $4 THEN now() ELSE next_notification_at END
                        WHERE id=$1",
                    )
                    .bind(text(&item["id"]))
                    .bind(&alert)
                    .bind(changed)
                    .bind(escalated)
                    .execute(&mut *tx)
                    .await?;
                    if escalated {
                        webhook::cancel(&mut tx, text(&item["id"])).await?;
                    }
                }
            } else {
                q("INSERT INTO machine_alert_incidents(id,hub_id,alert_key,alert) VALUES($1,$2,$3,$4)")
                    .bind(id()).bind(hub).bind(key).bind(&alert).execute(&mut *tx).await?;
            }
        }
    }
    for ((hub, _), item) in existing {
        let ended = item["alert"]["code"] == "system_task_missing"
            && by_hub.get(hub).is_some_and(|view| {
                !list(&view["system_tasks"])
                    .iter()
                    .any(|job| job["id"] == item["alert"]["target_id"] && job["managed"] == true)
            });
        let resolved = ended
            || by_hub
                .get(hub)
                .is_some_and(|v| recovered(v, &item["alert"]));
        if resolved || item["unverified"] == false {
            let incident = text(&item["id"]);
            q(
                "UPDATE machine_alert_incidents SET unverified=NOT $2, monitoring_ended=$3, revision=revision+1,
                resolved_at=CASE WHEN $2 THEN now() END WHERE id=$1",
            )
            .bind(incident)
            .bind(resolved)
            .bind(ended)
            .execute(&mut *tx)
            .await?;
            webhook::cancel(&mut tx, incident).await?;
            if resolved && !ended {
                webhook::recovery(a, &mut tx, item).await?;
            }
        }
    }
    webhook::schedule(a, &mut tx).await?;
    q("DELETE FROM machine_alert_incidents WHERE resolved_at < now()-interval '90 days'")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn history(r: &Request, wallet: &str) -> Result<Response> {
    let a = &r.app;
    let mut ids = managed(a, wallet).await?;
    ids.extend(a.adopters(wallet));
    ids.sort();
    ids.dedup();
    let linked = r.query.get("incident_id");
    check(
        linked.is_none_or(|id| Uuid::parse_str(id).is_ok()),
        422,
        "invalid incident ID",
    )?;
    let rows: Vec<V> = scalar(
        "WITH visible AS (
            SELECT id FROM machine_alert_incidents WHERE hub_id=ANY($1) AND resolved_at IS NULL
            UNION SELECT recent.id FROM unnest($1::text[]) hubs(hub)
                CROSS JOIN LATERAL (SELECT id FROM machine_alert_incidents WHERE hub_id=hubs.hub
                    AND resolved_at IS NOT NULL ORDER BY resolved_at DESC,id LIMIT 30) recent
            UNION SELECT id FROM machine_alert_incidents WHERE hub_id=ANY($1) AND id=$2
        )
        SELECT jsonb_build_object('id',i.id,'hub_id',i.hub_id,'alert',i.alert,
            'opened_at',i.opened_at,'last_seen_at',i.last_seen_at,'occurrences',i.occurrences,
            'acknowledged_at',i.acknowledged_at,'silenced_until',i.silenced_until,
            'silenced',coalesce(i.silenced_until > now(),false),'revision',i.revision,
            'unverified',i.unverified,'resolved_at',i.resolved_at,'monitoring_ended',i.monitoring_ended,
            'delivery_status',d.status,'delivery_event',d.payload->>'event')
        FROM visible v JOIN machine_alert_incidents i ON i.id=v.id
        LEFT JOIN machine_alert_deliveries d ON d.incident_id=i.id
        ORDER BY i.resolved_at DESC NULLS FIRST,i.opened_at DESC,i.id",
    )
    .bind(ids)
    .bind(linked)
    .fetch_all(a.pg()?)
    .await?;
    Ok(response(
        json!({"items":rows,"webhook_enabled":webhook::configured(a)}),
    ))
}

pub(super) async fn action(
    pg: &PgPool,
    hub: &str,
    incident: &str,
    wallet: &str,
    body: &V,
) -> Result<Response> {
    let op = text(&body["action"]);
    let revision = int(&body["expected_revision"])?;
    let hours = if op == "silence" {
        int(&body["hours"])?
    } else {
        0
    };
    let mut tx = pg.begin().await?;
    let item: V = scalar(
        "SELECT to_jsonb(i) || jsonb_build_object('muted',coalesce(silenced_until>now(),false))
        FROM machine_alert_incidents i WHERE hub_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(hub)
    .bind(incident)
    .fetch_one(&mut *tx)
    .await?;
    let valid = match op {
        "acknowledge" => item["acknowledged_at"].is_null(),
        "silence" => item["muted"] == false,
        "unsilence" => item["muted"] == true,
        _ => false,
    };
    check(
        valid && item["revision"] == revision && item["resolved_at"].is_null(),
        409,
        "告警已更新，请刷新后重试",
    )?;
    q("UPDATE machine_alert_incidents SET revision=revision+1,
        acknowledged_at=CASE WHEN $2='acknowledge' THEN now() ELSE acknowledged_at END,
        silenced_until=CASE WHEN $2='silence' THEN now()+make_interval(hours=>$3)
                             WHEN $2='unsilence' THEN NULL ELSE silenced_until END,
        next_notification_at=CASE WHEN $2='unsilence' THEN now() ELSE next_notification_at END
        WHERE id=$1")
    .bind(incident)
    .bind(op)
    .bind(hours)
    .execute(&mut *tx)
    .await?;
    webhook::cancel(&mut tx, incident).await?;
    audit(
        &mut tx,
        wallet,
        &format!("machine.alert.{op}"),
        &format!("hub/{hub}/alert/{incident}"),
        body.clone(),
    )
    .await?;
    tx.commit().await?;
    Ok(response(json!({"id":incident,"revision":revision+1})))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_known_healthy_outcomes_resolve_alarms_absent_from_current_view() {
        let mut view = json!({"status":"online","inventory_stale":false,"resources_stale":false,
            "resources":{"cpu_percent":null},"workloads":[
            {"workload_type":"task","instance_id":"daily","stale":false,"latest_run":{"status":"running"}},
            {"workload_type":"service","instance_id":"api","stale":false,"observed_state":"stopped"}
        ]});
        let task = json!({"target_id":"daily","target_kind":"task","code":"hub_task_failed"});
        let service = json!({"target_id":"api","target_kind":"service","code":"service_unhealthy"});
        let cpu = json!({"code":"cpu_high"});
        for alert in [&task, &service, &cpu] {
            assert!(!recovered(&view, alert));
        }
        view["workloads"][0]["latest_run"]["status"] = json!("succeeded");
        view["workloads"][1]["observed_state"] = json!("running");
        view["resources"]["cpu_percent"] = json!(20);
        for alert in [&task, &service, &cpu] {
            assert!(recovered(&view, alert));
        }
        view["inventory_stale"] = json!(true);
        view["resources_stale"] = json!(true);
        for alert in [&task, &service, &cpu] {
            assert!(!recovered(&view, alert));
        }
    }
}
