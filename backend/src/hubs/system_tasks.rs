//! Read-only watches on external schedules. Never convert these into executable workloads.
use super::*;
use std::collections::HashSet;

pub(super) fn validate(scan: &V) -> Result<()> {
    distinct(&scan["sources"], "source")?;
    let mut ids = HashSet::new();
    for group in list(&scan["sources"]) {
        let timer = group["source"] == "systemd";
        for job in list(&group["items"]) {
            check(
                ids.insert(text(&job["id"])),
                422,
                "duplicate discovered task",
            )?;
            if timer {
                check(
                    text(&job["name"]).ends_with(".timer")
                        && job["expression"].is_null()
                        && job["timezone"].is_null(),
                    422,
                    "invalid systemd timer",
                )?;
            } else {
                let expr = text(&job["expression"]);
                check(
                    job["last_at"].is_null() && job["next_at"].is_null(),
                    422,
                    "invalid cron discovery",
                )?;
                protocol::schedule(
                    &json!({"kind":"cron","expr":if expr.starts_with('@'){"0 0 * * *"}else{expr},
                    "timezone":job["timezone"].as_str().unwrap_or("UTC")}),
                )?;
            }
        }
    }
    Ok(())
}

fn jobs(scan: &V) -> impl Iterator<Item = V> + '_ {
    list(&scan["sources"]).iter().flat_map(|group| {
        list(&group["items"]).iter().map(move |job| {
            let mut job = job.clone();
            job["source"] = group["source"].clone();
            job
        })
    })
}

fn revision(job: &V) -> String {
    digest(select(job, "id source name expression timezone").to_string())
}

fn fresh(view: &V, scan: &V) -> bool {
    view["inventory_stale"] == false && observations::recent(&scan["sampled_at"], Utc::now(), 90)
}

pub(super) async fn attach(c: &mut PgConnection, views: &mut [V], rows: &[V]) -> Result<()> {
    let ids = views.iter().map(|v| text(&v["id"])).collect::<Vec<_>>();
    let watches: Vec<(String, String, String, V)> = sqlx::query_as(
        "SELECT hub_id,task_id,revision,summary FROM machine_system_tasks WHERE hub_id=ANY($1) ORDER BY hub_id,task_id")
        .bind(ids).fetch_all(c).await?;
    let mut by_hub: HashMap<String, std::collections::BTreeMap<String, (String, V)>> =
        HashMap::new();
    for (hub, key, version, summary) in watches {
        by_hub
            .entry(hub)
            .or_default()
            .insert(key, (version, summary));
    }
    for (view, row) in views.iter_mut().zip(rows) {
        let scan = &row["inventory_json"]["system_task_scan"];
        let current = fresh(view, scan);
        let mut pending = by_hub.remove(text(&view["id"])).unwrap_or_default();
        let mut items = Vec::new();
        for mut job in jobs(scan) {
            let watch = pending.remove(text(&job["id"]));
            job["managed"] = json!(watch.is_some());
            job["revision"] = json!(watch.map(|(ver, _)| ver).unwrap_or_else(|| revision(&job)));
            job["status"] = json!(if current { "present" } else { "unknown" });
            if current && job["timezone"].is_string() && !text(&job["expression"]).starts_with('@')
            {
                let schedule =
                    json!({"kind":"cron","expr":job["expression"],"timezone":job["timezone"]});
                if let Some(next) = protocol::next_task_slot(&schedule, &V::Null, Utc::now()) {
                    job["next_at"] = json!(next);
                }
            }
            items.push(job);
        }
        for (_, (version, mut job)) in pending {
            let complete = current
                && list(&scan["sources"])
                    .iter()
                    .any(|s| s["source"] == job["source"] && s["complete"] == true);
            job["revision"] = json!(version);
            job["managed"] = json!(true);
            job["status"] = json!(if complete { "missing" } else { "unknown" });
            items.push(job);
        }
        view["system_tasks"] = V::Array(items);
        view["task_discovery"] = json!({"sampled_at":scan["sampled_at"],"fresh":current,
            "sources":list(&scan["sources"]).iter().map(|s|select(s,"source complete")).collect::<Vec<_>>()});
    }
    Ok(())
}

pub(super) async fn change(
    a: &App,
    hub: &str,
    key: &str,
    wallet: &str,
    body: &V,
) -> Result<Response> {
    let mut tx = a.pg()?.begin().await?;
    let row: V = scalar("SELECT to_jsonb(h) FROM machine_hubs h WHERE id=$1 FOR UPDATE")
        .bind(hub)
        .fetch_one(&mut *tx)
        .await?;
    let scan = &row["inventory_json"]["system_task_scan"];
    check(
        online(a, &row) && observations::inventory_fresh(a, &row, Utc::now()),
        409,
        "机器离线或清单过期",
    )?;
    let action = text(&body["action"]);
    let expected = text(&body["expected_revision"]);
    let managed = action == "adopt";
    if managed {
        check(
            observations::recent(&scan["sampled_at"], Utc::now(), 90),
            409,
            "请等待新的任务发现结果",
        )?;
        let job = jobs(scan)
            .find(|j| j["id"] == key && revision(j) == expected)
            .ok_or_else(|| err(409, "任务已发生变化，请刷新后重新确认"))?;
        let summary = select(&job, "id source name expression timezone");
        q("INSERT INTO machine_system_tasks(hub_id,task_id,revision,summary) VALUES($1,$2,$3,$4)")
            .bind(hub)
            .bind(key)
            .bind(id())
            .bind(summary)
            .execute(&mut *tx)
            .await?;
    } else {
        let n =
            q("DELETE FROM machine_system_tasks WHERE hub_id=$1 AND task_id=$2 AND revision=$3")
                .bind(hub)
                .bind(key)
                .bind(expected)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        check(n == 1, 409, "纳管状态已变化，请刷新后重试")?;
    }
    audit(
        &mut tx,
        wallet,
        &format!("machine.system_task.{action}"),
        &format!("hub/{hub}/task/{key}"),
        json!({"expected_revision":expected}),
    )
    .await?;
    tx.commit().await?;
    Ok(response(json!({"id":key,"managed":managed})))
}
