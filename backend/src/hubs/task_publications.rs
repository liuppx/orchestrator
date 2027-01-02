//! Versioned desired tasks. Only the Hub owns script paths and enables schedules.
use super::*;

fn template<'a>(inventory: &'a V, id: &str) -> Option<&'a V> {
    list(&inventory["task_templates"])
        .iter()
        .find(|t| t["id"] == id)
}

async fn latest(c: &mut PgConnection, ids: &[&str]) -> Result<Vec<(String, V)>> {
    Ok(sqlx::query_as(
        "SELECT DISTINCT ON (hub_id,template_id) hub_id,definition
         FROM machine_task_publications WHERE hub_id=ANY($1)
         ORDER BY hub_id,template_id,revision DESC",
    )
    .bind(ids)
    .fetch_all(c)
    .await?)
}

pub(super) async fn desired(c: &mut PgConnection, hub: &V) -> Result<Vec<V>> {
    let inventory = &hub["inventory_json"];
    if list(&inventory["task_templates"]).is_empty() {
        return Ok(vec![]);
    }
    Ok(latest(c, &[text(&hub["id"])])
        .await?
        .into_iter()
        .filter_map(|(_, definition)| {
            let t = template(inventory, text(&definition["template_id"]))?;
            (t["fingerprint"] == definition["fingerprint"]).then_some(definition)
        })
        .collect())
}

pub(super) async fn attach(c: &mut PgConnection, views: &mut [V], rows: &[V]) -> Result<()> {
    let ids = views
        .iter()
        .filter(|m| m["can_publish_tasks"] == true)
        .map(|m| text(&m["id"]))
        .collect::<Vec<_>>();
    let mut by_hub: HashMap<String, Vec<V>> = HashMap::new();
    for (hub, definition) in latest(c, &ids).await? {
        by_hub.entry(hub).or_default().push(definition);
    }
    for (view, row) in views.iter_mut().zip(rows) {
        if view["can_publish_tasks"] != true {
            continue;
        }
        let inventory = &row["inventory_json"];
        view["task_templates"] = json!(list(&inventory["task_templates"]));
        let mut definitions = by_hub.remove(text(&view["id"])).unwrap_or_default();
        for d in &mut definitions {
            let id = text(&d["template_id"]);
            let key = format!("published.{id}");
            let item = view["workloads"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|w| w["instance_id"] == key);
            let authorized =
                template(inventory, id).is_some_and(|t| t["fingerprint"] == d["fingerprint"]);
            let applied = item
                .as_ref()
                .is_some_and(|w| w["task_revision"] == d["revision"]);
            if (!authorized || !applied)
                && let Some(w) = item
            {
                w["capabilities"] = json!([]);
            }
            d["status"] = json!(if !authorized {
                "authorization_changed"
            } else if applied {
                "applied"
            } else {
                "pending"
            });
        }
        view["task_publications"] = V::Array(definitions);
    }
    Ok(())
}

async fn current(c: &mut PgConnection, hub: &str, id: &str) -> Result<Option<V>> {
    Ok(scalar(
        "SELECT definition FROM machine_task_publications
        WHERE hub_id=$1 AND template_id=$2 ORDER BY revision DESC LIMIT 1",
    )
    .bind(hub)
    .bind(id)
    .fetch_optional(c)
    .await?)
}

// Called while the same machine row is locked as in publish().
pub(super) async fn confirm(c: &mut PgConnection, hub: &V, item: &V) -> Result<()> {
    let Some(id) = text(&item["instance_id"]).strip_prefix("published.") else {
        return Ok(());
    };
    let d = current(c, text(&hub["id"]), id).await?;
    check(
        d.is_some_and(|d| {
            d["revision"] == item["task_revision"]
                && template(&hub["inventory_json"], id)
                    .is_some_and(|t| t["fingerprint"] == d["fingerprint"])
        }),
        409,
        "任务版本或授权已变化，请等待 Hub 同步",
    )
}

pub(super) async fn publish(
    a: &App,
    hub: &str,
    id: &str,
    wallet: &str,
    body: &V,
) -> Result<Response> {
    let mut tx = a.pg()?.begin().await?;
    let row: V = scalar("SELECT to_jsonb(h) FROM machine_hubs h WHERE id=$1 FOR UPDATE")
        .bind(hub)
        .fetch_one(&mut *tx)
        .await?;
    let now = Utc::now();
    check(
        online(a, &row)
            && observations::inventory_fresh(a, &row, now)
            && list(&row["metadata_json"]["adapters"])
                .iter()
                .any(|ad| ad["runtime_type"] == OPS),
        409,
        "机器离线或运维清单过期",
    )?;
    let inventory = &row["inventory_json"];
    let t = template(inventory, id)
        .filter(|t| t["fingerprint"] == body["fingerprint"])
        .ok_or_else(|| err(409, "脚本授权已变化，请刷新后重新确认"))?;
    check(
        int(&body["timeout_seconds"])? <= int(&t["timeout_seconds"])?,
        422,
        "超时超过本机授权上限",
    )?;
    let prior = current(&mut tx, hub, id).await?;
    let expected = int(&body["expected_revision"])?;
    check(
        prior
            .as_ref()
            .map_or(expected == 0, |d| d["revision"] == expected),
        409,
        "任务已被修改，请刷新后重试",
    )?;
    let key = format!("published.{id}");
    let workload = list(&inventory["instances"])
        .iter()
        .find(|i| i["instance_id"] == key);
    if let Some(w) = workload {
        check(
            w["task_revision"] == expected
                && observations::observed(a, w, now)
                && w["observed_state"] == "stopped",
            409,
            "请先暂停计划并等待 Hub 确认",
        )?;
    } else if let Some(old) = prior {
        check(
            old["fingerprint"] != t["fingerprint"],
            409,
            "请等待 Hub 应用上一版本",
        )?;
    }
    // A successful start may be recorded just before the Hub sends the updated inventory.
    let busy: bool = scalar(
        "SELECT EXISTS(SELECT 1 FROM machine_hub_commands
        WHERE hub_id=$1 AND target_instance_id=$2 AND
        ((status IN ('running','pending') AND expires_at>now()) OR updated_at>$3))",
    )
    .bind(hub)
    .bind(&key)
    .bind(date(&row["inventory_received_at"])?)
    .fetch_one(&mut *tx)
    .await?;
    check(!busy, 409, "任务操作尚未完成，请等待 Hub 更新清单")?;
    let revision = expected
        .checked_add(1)
        .ok_or_else(|| err(409, "revision overflow"))?;
    let mut d = select(body, "fingerprint timeout_seconds schedule");
    d["name"] = json!(text(&body["name"]).trim());
    d["template_id"] = json!(id);
    d["revision"] = json!(revision);
    protocol::task_definition(&d)?;
    q(
        "INSERT INTO machine_task_publications(hub_id,template_id,revision,definition)
        VALUES($1,$2,$3,$4)",
    )
    .bind(hub)
    .bind(id)
    .bind(revision)
    .bind(&d)
    .execute(&mut *tx)
    .await?;
    audit(
        &mut tx,
        wallet,
        "machine.task.publish",
        &format!("hub/{hub}/task/{id}"),
        json!({"revision":revision,"fingerprint":d["fingerprint"]}),
    )
    .await?;
    tx.commit().await?;
    Ok(response(d))
}
