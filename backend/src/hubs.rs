use super::*;
pub(crate) mod alerts;
mod cron_reports;
pub(super) mod enrollment;
pub(crate) mod incidents;
pub(crate) mod names;
mod observations;
pub(crate) mod profiles;
mod rotation;
mod system_tasks;
mod task_publications;
mod task_runs;
pub(super) use enrollment::managed;
use protocol::{OPS, target_revision, validate_command};
use sqlx::PgConnection;

pub(super) fn online(a: &App, v: &V) -> bool {
    v["status"] == "online"
        && date(&v["last_seen_at"]).is_ok_and(|d| {
            d >= Utc::now()
                - Duration::seconds(
                    a.num("HUB_RUNTIME_NODE_OFFLINE_AFTER_SECONDS", 90)
                        .clamp(1, 3600),
                )
        })
}
pub(super) fn summary(items: Vec<V>) -> V {
    let count = |s: &str| items.iter().filter(|x| x["status"] == s).count();
    json!({
        "items": items,
        "total": items.len(),
        "online": count("online"),
        "offline": count("offline"),
        "unknown": items.len()-count("online")-count("offline")
    })
}
pub(super) async fn nodes(r: &Request, p: &[&str]) -> Result<Response> {
    let a = &r.app;
    let rows: Vec<V> = if let [node, "heartbeat"] = p {
        check(valid_id(node), 404, "invalid node")?;
        let m = a.map("HUB_RUNTIME_NODE_TOKENS");
        let v = &m[*node];
        let tokens = if v.is_string() {
            std::slice::from_ref(v)
        } else {
            list(v)
        };
        check(
            tokens.len() <= 3 && tokens.iter().all(|t| text(t).len() >= 32),
            503,
            "invalid node configuration",
        )?;
        check(
            tokens.iter().any(|t| constant(text(t), r.bearer())),
            401,
            "invalid node credentials",
        )?;
        let row = scalar(
            "INSERT INTO runtime_nodes AS n (id, node_key, status, last_seen_at, capacity,
             version, created_at, updated_at)
             VALUES ($1, $1, 'online', now(), $2, 1, now(), now())
             ON CONFLICT(id) DO UPDATE SET last_seen_at=now(), status= 'online', capacity=$2,
             version=n.version+1, updated_at=now()
             RETURNING to_jsonb(n)",
        )
        .bind(node)
        .bind(&r.body)
        .fetch_one(a.pg()?)
        .await?;
        vec![row]
    } else {
        r.token("HUB_ADMIN_TOKEN")?;
        scalar("SELECT to_jsonb(n) FROM runtime_nodes n ORDER BY id")
            .fetch_all(a.pg()?)
            .await?
    };
    let items: Vec<_> = rows
        .iter()
        .map(|n| {
            let status = if n["last_seen_at"].is_null() {
                "unknown"
            } else if online(a, n) {
                "online"
            } else {
                "offline"
            };
            let mut v = json!({
                "providers": [],
                "resources": {},
                "labels": {},
                "agent_version": null,
                "id": n["id"],
                "last_seen_at": n["last_seen_at"],
                "status": status
            });
            for k in ["providers", "resources", "labels", "agent_version"] {
                if let Some(x) = n["capacity"].get(k) {
                    v[k] = x.clone()
                }
            }
            v
        })
        .collect();
    Ok(ok(if p.is_empty() {
        summary(items)
    } else {
        json!({"node":items[0]})
    }))
}
async fn audit(
    c: &mut PgConnection,
    actor: &str,
    action: &str,
    resource: &str,
    data: V,
) -> Result<()> {
    q(
        "INSERT INTO audit_events(id, actor, action, resource, outcome, metadata_json,
         created_at) VALUES($1, $2, $3, $4, 'succeeded', $5, now())",
    )
    .bind(id())
    .bind(actor)
    .bind(action)
    .bind(resource)
    .bind(data)
    .execute(c)
    .await?;
    Ok(())
}
async fn issue_credential(c: &mut PgConnection, h: &str, actor: &str, seconds: i64) -> Result<V> {
    let n: i64 = scalar(
        "SELECT count(*) FROM machine_hub_credentials
                 WHERE hub_id=$1 AND status= 'active' AND expires_at>now()",
    )
    .bind(h)
    .fetch_one(&mut *c)
    .await?;
    check(n < 3, 409, "maximum three active credentials")?;
    let cid = id();
    let token = random(48);
    let expires = Utc::now() + Duration::seconds(seconds);
    q(
        "INSERT INTO machine_hub_credentials(id, hub_id, token_digest, status,
                 expires_at, created_at) VALUES($1, $2, $3, 'active', $4, now())",
    )
    .bind(&cid)
    .bind(h)
    .bind(digest(&token))
    .bind(expires)
    .execute(&mut *c)
    .await?;
    audit(
        c,
        actor,
        "hub.credential.issue",
        &format!("hub/{h}/credentials/{cid}"),
        json!({"expires_at":expires}),
    )
    .await?;
    Ok(json!({"hub_id":h,"credential_id":cid,"token":token,"expires_at":expires}))
}

pub(super) async fn handle(r: &Request, h: &str, p: &[&str]) -> Result<Response> {
    check(valid_id(h), 404, "Hub not found")?;
    if p == ["enroll"] {
        return enrollment::claim(r, h).await;
    }
    if matches!(p, ["credential-rotations" | "credential-rotations:confirm"]) {
        return rotation::handle(r, h, p == ["credential-rotations:confirm"]).await;
    }
    let admin = matches!(p, ["credentials", ..] | ["commands", _])
        || p == ["commands"] && r.method == Method::POST;
    if admin {
        r.token("HUB_ADMIN_TOKEN")?;
    }
    let a = &r.app;
    let pg = a.pg()?;
    let b = &r.body;
    let rotation_due = !admin && rotation::authenticate(r, h).await?;
    if p == ["commands"] && admin {
        return issue(a, h, b, "hub-admin-token", None, None)
            .await
            .map(accepted);
    }
    let mut tx = pg.begin().await?;
    let c = &mut *tx;
    if p == ["credentials"] && r.method == Method::POST {
        q(
            "INSERT INTO machine_hubs(id, status, protocol_version, metadata_json,
             inventory_revision, inventory_json, created_at, updated_at) VALUES($1,
             'pending', '1.0', '{}', 0, '{}', now(), now())
             ON CONFLICT DO NOTHING",
        )
        .bind(h)
        .execute(&mut *c)
        .await?;
    }
    let hub: V = scalar("SELECT to_jsonb(h) FROM machine_hubs h WHERE id=$1 FOR UPDATE")
        .bind(h)
        .fetch_one(&mut *c)
        .await?;
    let now = Utc::now();
    let result = match p {
        ["credentials"] if r.method == Method::POST => {
            let seconds = b["expires_in_seconds"]
                .as_i64()
                .unwrap_or(7776000)
                .clamp(300, 31536000);
            issue_credential(c, h, "hub-admin-token", seconds).await?
        }
        ["credentials"] => {
            let items: Vec<V> = scalar(
                "SELECT to_jsonb(t) FROM (SELECT id AS credential_id, CASE WHEN status= 'active'
                 AND expires_at<=now() THEN 'expired' ELSE status END AS status, created_at,
                 expires_at, last_used_at, revoked_at, rotated_at, pending_until
                 FROM machine_hub_credentials
                 WHERE hub_id=$1 ORDER BY created_at DESC) t",
            )
            .bind(h)
            .fetch_all(&mut *c)
            .await?;
            json!({"items":items})
        }
        ["credentials", cid, "revoke"] => {
            check(
                q("UPDATE machine_hub_credentials
                     SET status= 'revoked', revoked_at=coalesce(revoked_at, now()),
                         pending_digest=NULL, pending_until=NULL
                     WHERE hub_id=$1 AND id=$2")
                .bind(h)
                .bind(cid)
                .execute(&mut *c)
                .await?
                .rows_affected()
                    == 1,
                404,
                "unknown credential",
            )?;
            audit(
                c,
                "hub-admin-token",
                "hub.credential.revoke",
                &format!("hub/{h}/credentials/{cid}"),
                json!({}),
            )
            .await?;
            json!({"credential_id":cid,"status":"revoked"})
        }
        ["heartbeat"] => {
            distinct(&b["adapters"], "runtime_type")?;
            for ad in list(&b["adapters"]) {
                distinct(&ad["capabilities"], "")?;
            }
            if b["resources"]["sampled_at"] != hub["metadata_json"]["resources"]["sampled_at"] {
                observations::sample(c, h, &b["resources"]).await?;
            }
            q(
                "UPDATE machine_hubs SET metadata_json=$2, status= 'online', updated_at=now(),
                 last_seen_at=now() WHERE id=$1",
            )
            .bind(h)
            .bind(b)
            .execute(&mut *c)
            .await?;
            json!({
                "protocol_version":"1.0","server_time":now,
                "heartbeat_interval_seconds":30,"command_poll_interval_seconds":5,
                "supports_cron_observation":true,"supports_cron_history":true,
                "supports_discovery_issues":true,"supports_interval_anchor":true,"supports_system_tasks":true,
                "supports_task_templates":true,"task_definitions":task_publications::desired(c,&hub).await?,
                "credential_rotation_due":rotation_due
            })
        }
        ["inventory"] => {
            if let Some(scan) = b.get("system_task_scan") {
                system_tasks::validate(scan)?;
            }
            distinct(&b["task_templates"], "id")?;
            distinct(&b["instances"], "instance_id")?;
            distinct(&b["discovery_issues"], "service_id")?;
            for issue in list(&b["discovery_issues"]) {
                let id = format!("discovered.{}", text(&issue["service_id"]));
                check(
                    !list(&b["instances"]).iter().any(|i| i["instance_id"] == id),
                    422,
                    "conflicting discovery status",
                )?;
            }
            for item in list(&b["instances"]) {
                distinct(&item["capabilities"], "")?;
                let published = item["runtime_type"] == OPS
                    && text(&item["instance_id"]).starts_with("published.");
                check(
                    published == item.get("task_revision").is_some()
                        && (!published || item["workload_type"] == "task"),
                    422,
                    "invalid published task",
                )?;
                if let Some(anchor) = item.get("schedule_enabled_at") {
                    check(
                        item["runtime_type"] == OPS
                            && item["workload_type"] == "task"
                            && item["schedule"]["kind"] == "interval"
                            && item["observed_state"] == "running"
                            && item.get("cron_observation").is_none()
                            && date(anchor).is_ok(),
                        422,
                        "invalid interval anchor",
                    )?;
                }
                if item.get("cron_observation").is_some() {
                    check(
                        item["runtime_type"] == OPS
                            && item["workload_type"] == "task"
                            && text(&item["instance_id"]).starts_with("cron.")
                            && list(&item["capabilities"]).is_empty()
                            && item["management"].is_null()
                            && (item["schedule"].is_null() || item["schedule"]["kind"] == "cron"),
                        422,
                        "external cron must be read-only",
                    )?;
                }
                if !item["schedule"].is_null() {
                    protocol::schedule(&item["schedule"])?;
                }
                check(
                    match text(&item["deployment_mode"]) {
                        "service" => item["schedule"].is_null(),
                        "scheduled" => item["schedule"].is_object(),
                        _ => true,
                    },
                    422,
                    "invalid deployment schedule",
                )?;
            }
            let rev = int(&b["revision"])?;
            check(
                rev > int(&hub["inventory_revision"])? || b == &hub["inventory_json"],
                409,
                "stale or conflicting inventory",
            )?;
            // Avoid refreshing timestamps or overwriting later runtime events on replay.
            if rev == int(&hub["inventory_revision"])? {
                tx.commit().await?;
                return Ok(response(
                    json!({"protocol_version":"1.0","accepted_revision":rev,"accepted_at":now}),
                ));
            }
            q(
                "UPDATE machine_hubs SET inventory_json=$2, inventory_revision=$3,
                 updated_at=now(), inventory_received_at=now()
                 WHERE id=$1",
            )
            .bind(h)
            .bind(b)
            .bind(rev)
            .execute(&mut *c)
            .await?;
            for i in list(&b["instances"]) {
                if let Some(obs) = i.get("cron_observation") {
                    let unchanged = list(&hub["inventory_json"]["instances"]).iter().any(|old| {
                        old["instance_id"] == i["instance_id"] && old["cron_observation"] == *obs
                    });
                    if !unchanged {
                        cron_reports::record(c, h, i).await?;
                    }
                }
                q(
                    "UPDATE agent_instances SET name=coalesce($4::jsonb->> 'display_name', name),
                     kind=coalesce($4::jsonb->> 'workload_type', kind), port=coalesce(($4::jsonb->>
                     'port' )::int, port), pid=($4::jsonb->> 'process_id' )::int,
                     observed_state=$4::jsonb->> 'observed_state',
                     deployment_mode=coalesce($4::jsonb->> 'deployment_mode', deployment_mode),
                     schedule_json=CASE WHEN $4::jsonb->> 'deployment_mode' IS NOT NULL THEN
                     ($4::jsonb-> 'schedule' )::json ELSE schedule_json END, config_json=config_json
                     || jsonb_strip_nulls(jsonb_build_object( 'model', $4::jsonb->> 'model' )),
                     updated_at=now() WHERE id=$1 AND node_id=$2 AND runtime_type=$3",
                )
                .bind(text(&i["instance_id"]))
                .bind(h)
                .bind(text(&i["runtime_type"]))
                .bind(i)
                .execute(&mut *c)
                .await?;
            }
            json!({"protocol_version":"1.0","accepted_revision":rev,"accepted_at":now})
        }
        ["commands", cid] => {
            let row: V =
                scalar("SELECT to_jsonb(t) FROM machine_hub_commands t WHERE id=$1 AND hub_id=$2")
                    .bind(cid)
                    .bind(h)
                    .fetch_one(&mut *c)
                    .await?;
            let mut v = select(&row, "status attempt trace_id updated_at");
            v["command_id"] = json!(cid);
            v["event"] = select(
                &row["result_json"],
                "sequence occurred_at phase progress_percent observed_state error_code",
            );
            v
        }
        ["commands:claim"] => {
            q("UPDATE machine_hub_commands
                 SET status=CASE WHEN runtime_type='yeying-operations' AND status='running'
                       THEN 'unknown' ELSE 'expired' END, lease_expires_at=NULL, updated_at=now()
                 WHERE hub_id=$1 AND status IN ( 'running', 'pending' ) AND (expires_at<=now()
                 OR (runtime_type='yeying-operations' AND status='running' AND lease_expires_at<=now())
                 OR (runtime_type= 'yeying-operations' AND status= 'pending' AND
                 issued_at<now()-interval '60 seconds' ))")
            .bind(h)
            .execute(&mut *c)
            .await?;
            let claimed: Vec<V> = scalar(
                "WITH candidates AS ( SELECT DISTINCT
                 ON (target_instance_id) id, created_at
                 FROM machine_hub_commands t
                 WHERE hub_id=$1 AND status IN ('running', 'pending') AND expires_at>now() AND
                 NOT EXISTS (SELECT 1 FROM machine_hub_commands x
                 WHERE x.hub_id=$1 AND x.target_instance_id=t.target_instance_id AND
                 x.lease_expires_at>now()) ORDER BY target_instance_id, created_at, id ), chosen
                 AS (SELECT id FROM candidates
                 ORDER BY created_at LIMIT $2) UPDATE machine_hub_commands t
                 SET attempt=attempt+1, status='running', lease_expires_at=now()+interval
                 '60 seconds', updated_at=now()
                 WHERE id IN (SELECT id FROM chosen)
                 RETURNING jsonb_build_object('command_id', id, 'target_instance_id',
                 target_instance_id, 'operation', operation, 'runtime_type', runtime_type,
                 'target_revision', target_revision, 'attempt', attempt, 'trace_id', trace_id,
                 'issued_at', issued_at, 'expires_at',
                 expires_at, 'desired_revision', desired_revision, 'create_payload', CASE WHEN
                 operation='create_instance' THEN payload_json END, 'operation_payload', CASE
                 WHEN operation<>'create_instance' THEN payload_json END)",
            )
            .bind(h)
            .bind(r.param("limit", 10, 1, 50)?)
            .fetch_all(&mut *c)
            .await?;
            let mut commands = Vec::new();
            let supports_revision = list(&hub["metadata_json"]["adapters"]).iter().any(|ad| {
                ad["runtime_type"] == OPS && matches!(text(&ad["adapter_version"]), "1.1" | "1.2")
            });
            for mut command in claimed {
                if command["runtime_type"] == OPS
                    && !observations::matches_target(a, &hub, &command)
                {
                    q(
                        "UPDATE machine_hub_commands SET status='rejected', lease_expires_at=NULL,
                       updated_at=now(), result_json=jsonb_build_object('error_code','STALE_TARGET')
                       WHERE id=$1",
                    )
                    .bind(text(&command["command_id"]))
                    .execute(&mut *c)
                    .await?;
                    continue;
                }
                if command["runtime_type"] != OPS || !supports_revision {
                    command.as_object_mut().unwrap().remove("target_revision");
                }
                commands.push(command);
            }
            json!({"protocol_version":"1.0","server_time":now,"commands":commands})
        }
        ["commands", cid, "lease"] => {
            let end: DateTime<Utc> = scalar(
                "UPDATE machine_hub_commands
                 SET lease_expires_at=now()+interval '60 seconds', updated_at=now()
                 WHERE hub_id=$1 AND id=$2 AND status= 'running' AND attempt=$3 AND
                 expires_at>now() AND lease_expires_at>now()
                 RETURNING lease_expires_at",
            )
            .bind(h)
            .bind(cid)
            .bind(int(&b["attempt"])?)
            .fetch_optional(&mut *c)
            .await?
            .ok_or_else(|| err(409, "lease expired"))?;
            json!({"protocol_version":"1.0","attempt":b["attempt"],"server_time":now,"command_id":cid,"lease_expires_at":end})
        }
        ["events"] => events(c, h, b).await?,
        _ => return Err(err(404, "route")),
    };
    tx.commit().await?;
    Ok(response(result))
}
fn int(v: &V) -> Result<i32> {
    v.as_i64()
        .and_then(|n| n.try_into().ok())
        .ok_or_else(|| err(422, "invalid integer"))
}
fn distinct(v: &V, k: &str) -> Result<()> {
    let mut keys = std::collections::HashSet::new();
    for x in list(v) {
        check(
            keys.insert(text(if k.is_empty() { x } else { &x[k] })),
            422,
            "duplicate identifier",
        )?;
    }
    Ok(())
}
fn accepted(v: V) -> Response {
    (StatusCode::ACCEPTED, Json(v)).into_response()
}
fn receipt(row: &V) -> V {
    json!({
        "protocol_version": "1.0",
        "command_id": row["id"],
        "issued_at": row["issued_at"],
        "expires_at": row["expires_at"],
        "status": row["status"]
    })
}
pub(super) async fn issue(
    a: &App,
    h: &str,
    b: &V,
    actor: &str,
    owner: Option<&str>,
    confirmation: Option<&str>,
) -> Result<V> {
    let pg = a.pg()?;
    let mut tx = pg.begin().await?;
    let hub: V = scalar("SELECT to_jsonb(h) FROM machine_hubs h WHERE id=$1 FOR UPDATE")
        .bind(h)
        .fetch_one(&mut *tx)
        .await?;
    let instance = text(&b["target_instance_id"]);
    let rt = text(&b["runtime_type"]);
    let op = text(&b["operation"]);
    let key = text(&b["idempotency_key"]);
    let trace = text(&b["trace_id"]);
    validate_command(b)?;
    if matches!(op, "adopt_service" | "unmanage_service") {
        check(
            confirmation.is_some() && enrollment::can_manage_service_adoption(a, actor, h),
            403,
            "当前钱包无权确认该机器的服务纳管变更",
        )?;
    }
    let payload = if op == "create_instance" {
        &b["create_payload"]
    } else {
        &b["operation_payload"]
    };
    let end = date(&b["expires_at"])?;
    check(
        end > Utc::now() && end <= Utc::now() + Duration::days(1),
        409,
        "invalid expiry",
    )?;
    let existing: Option<V> = scalar(
        "SELECT to_jsonb(t) FROM machine_hub_commands t
         WHERE hub_id=$1 AND idempotency_key=$2",
    )
    .bind(h)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(row) = existing {
        check(
            row["runtime_type"] == rt
                && row["target_instance_id"] == instance
                && row["operation"] == op
                && (if let Some(expected) = confirmation {
                    row["target_revision"] == expected
                } else {
                    row["trace_id"] == trace
                        && row["desired_revision"] == b["desired_revision"]
                        && row["payload_json"] == *payload
                        && date(&row["expires_at"])?.timestamp_micros() == end.timestamp_micros()
                }),
            409,
            "conflicting command",
        )?;
        return Ok(receipt(&row));
    }
    check(online(a, &hub), 409, "Hub offline")?;
    if rt == OPS {
        let busy: bool = scalar(
            "SELECT EXISTS(SELECT 1 FROM machine_hub_commands
             WHERE hub_id=$1 AND runtime_type=$2 AND expires_at>now() AND status IN (
             'running', 'pending' ))",
        )
        .bind(h)
        .bind(rt)
        .fetch_one(&mut *tx)
        .await?;
        check(!busy, 409, "机器已有操作正在执行")?;
    }
    check(
        list(&hub["metadata_json"]["adapters"])
            .iter()
            .any(|x| x["runtime_type"] == rt && list(&x["capabilities"]).contains(&json!(op))),
        409,
        "unsupported adapter operation",
    )?;
    let item = list(&hub["inventory_json"]["instances"])
        .iter()
        .find(|i| i["instance_id"] == instance);
    let target = if rt == OPS {
        let item = item.ok_or_else(|| err(409, "目标已移除，请刷新清单"))?;
        let now = Utc::now();
        check(
            observations::inventory_fresh(a, &hub, now) && observations::observed(a, item, now),
            409,
            "清单或观测已过期，请等待 Hub 重新上报",
        )?;
        check(
            observations::allowed(item, op),
            409,
            "当前服务尚未纳管或未开放此操作",
        )?;
        task_publications::confirm(&mut tx, &hub, item).await?;
        let revision = target_revision(item);
        check(
            confirmation.is_none_or(|expected| expected == revision),
            409,
            "服务或任务状态已变化，请刷新并重新确认",
        )?;
        Some(revision)
    } else {
        None
    };
    let last: i32 = scalar(
        "SELECT coalesce(max(desired_revision), 0)
         FROM machine_hub_commands WHERE hub_id=$1 AND target_instance_id=$2",
    )
    .bind(h)
    .bind(instance)
    .fetch_one(&mut *tx)
    .await?;
    let rev = if b["desired_revision"].is_null() {
        last.checked_add(1)
            .ok_or_else(|| err(409, "revision overflow"))?
    } else {
        int(&b["desired_revision"])?
    };
    let mut wire = b.clone();
    wire["desired_revision"] = json!(rev);
    protocol::schema("HubCommandIssueRequestV1", &wire)?;
    if op == "create_instance" {
        let owner = owner.ok_or_else(|| err(409, "owner required"))?;
        check(item.is_none(), 409, "instance exists")?;
        q(
            "INSERT INTO runtime_nodes(id, node_key, status, capacity, version, created_at,
             updated_at) VALUES($1, $1, 'online', '{}', 1, now(), now())
             ON CONFLICT DO NOTHING",
        )
        .bind(h)
        .execute(&mut *tx)
        .await?;
        let mut cfg = select(
            payload,
            "model template prompt codex_sandbox claude_permission_mode run_timeout_seconds dingtalk_client_id",
        );
        cfg["model_credential_configured"] = json!(!payload["model_api_key_envelope"].is_null());
        q(
            "INSERT INTO agent_instances(id, owner_id, node_id, runtime_type, profile_ref,
             workspace_ref, kind, name, desired_state, observed_state, deployment_mode,
             schedule_json, revision, config_json, created_at, updated_at) VALUES($1, $2, $3,
             $4, $5, $6, $7, $8, 'stopped', 'unknown', $9, $10, $11, $12, now(), now())",
        )
        .bind(instance)
        .bind(owner)
        .bind(h)
        .bind(rt)
        .bind(format!("{rt}-profile://{instance}"))
        .bind(format!("hub://{h}/instances/{instance}/workspace"))
        .bind(text(&payload["kind"]))
        .bind(text(&payload["name"]))
        .bind(payload["deployment_mode"].as_str().unwrap_or("service"))
        .bind(payload.get("schedule"))
        .bind(rev)
        .bind(cfg)
        .execute(&mut *tx)
        .await?;
    } else {
        check(
            item.is_some_and(|i| {
                i["runtime_type"] == rt && list(&i["capabilities"]).contains(&json!(op))
            }),
            409,
            "instance or capability unavailable",
        )?;
    }
    if matches!(op, "start_instance" | "stop_instance" | "restart_instance") {
        let prev: i32 = scalar(
            "SELECT coalesce(max(desired_revision), 0)
             FROM machine_hub_commands WHERE hub_id=$1 AND target_instance_id=$2 AND
             operation IN ( 'start_instance', 'stop_instance', 'restart_instance' )",
        )
        .bind(h)
        .bind(instance)
        .fetch_one(&mut *tx)
        .await?;
        check(rev > prev, 409, "stale revision")?;
        q("UPDATE machine_hub_commands
             SET status= 'superseded', updated_at=now()
             WHERE hub_id=$1 AND target_instance_id=$2 AND desired_revision<$3 AND operation
             IN ( 'start_instance', 'stop_instance', 'restart_instance' ) AND status IN (
             'pending', 'running' )")
        .bind(h)
        .bind(instance)
        .bind(rev)
        .execute(&mut *tx)
        .await?;
        q(
            "UPDATE agent_instances SET desired_state=$4, revision=$5, updated_at=now()
             WHERE id=$1 AND node_id=$2 AND runtime_type=$3",
        )
        .bind(instance)
        .bind(h)
        .bind(rt)
        .bind(if op == "stop_instance" {
            "stopped"
        } else {
            "running"
        })
        .bind(rev)
        .execute(&mut *tx)
        .await?;
    }
    let cid = id();
    let row: V = scalar(
        "INSERT INTO machine_hub_commands AS t(id, hub_id, target_instance_id,
         runtime_type, operation, idempotency_key, desired_revision, attempt, trace_id,
         issued_at, expires_at, status, payload_json, result_json, created_at,
         updated_at, target_revision) VALUES($1, $2, $3, $4, $5, $6, $7, 0, $8, now(), $9, 'pending', $10,
         '{}', now(), now(), $11) RETURNING to_jsonb(t)",
    )
    .bind(&cid)
    .bind(h)
    .bind(instance)
    .bind(rt)
    .bind(op)
    .bind(key)
    .bind(rev)
    .bind(trace)
    .bind(end)
    .bind(payload)
    .bind(&target)
    .fetch_one(&mut *tx)
    .await?;
    audit(
        &mut tx,
        actor,
        "hub.command.issue",
        &format!("hub/{h}/commands/{cid}"),
        json!({"operation":op,"instance_id":instance,"trace_id":trace,"target_revision":target}),
    )
    .await?;
    tx.commit().await?;
    Ok(receipt(&row))
}
async fn events(c: &mut PgConnection, h: &str, b: &V) -> Result<V> {
    let mut cursor: i32 =
        scalar("SELECT coalesce(max(sequence),0) FROM machine_hub_events WHERE hub_id=$1")
            .bind(h)
            .fetch_one(&mut *c)
            .await?;
    let mut seq = int(&b["after_sequence"])?;
    check(seq <= cursor, 409, "event cursor ahead")?;
    distinct(&b["events"], "event_id")?;
    for e in list(&b["events"]) {
        seq = seq
            .checked_add(1)
            .ok_or_else(|| err(409, "event overflow"))?;
        check(seq == int(&e["sequence"])?, 422, "event sequence gap")?;
        if seq <= cursor {
            let old: V =
                scalar("SELECT payload FROM machine_hub_events WHERE hub_id=$1 AND sequence=$2")
                    .bind(h)
                    .bind(seq)
                    .fetch_one(&mut *c)
                    .await?;
            check(&old == e, 409, "event conflict")?;
            continue;
        }
        cursor = seq;
        let kind = text(&e["type"]);
        q(
            "INSERT INTO machine_hub_events(id, hub_id, event_id, sequence, event_type,
             payload, occurred_at, received_at) VALUES($1, $2, $3, $4, $5, $6, $7, now())",
        )
        .bind(id())
        .bind(h)
        .bind(text(&e["event_id"]))
        .bind(seq)
        .bind(kind)
        .bind(e)
        .bind(date(&e["occurred_at"])?)
        .execute(&mut *c)
        .await?;
        if kind == "runtime_state" {
            q(
                "UPDATE agent_instances SET observed_state=$4, updated_at=now()
                 WHERE node_id=$1 AND id=$2 AND runtime_type=$3 AND ($5::int IS NULL OR
                 revision=$5)",
            )
            .bind(h)
            .bind(text(&e["instance_id"]))
            .bind(text(&e["runtime_type"]))
            .bind(text(&e["observed_state"]))
            .bind(int(&e["desired_revision"]).ok())
            .execute(&mut *c)
            .await?;
        }
        if kind == "scheduled_run" {
            let started = !e["started_at"].is_null();
            let finished = !e["finished_at"].is_null();
            check(
                match text(&e["state"]) {
                    "queued" => !started && !finished && e["exit_code"].is_null(),
                    "running" => !finished,
                    _ => !started || finished,
                },
                422,
                "invalid scheduled run timeline",
            )?;
            check(
                e["trigger"] != "manual" || !e["command_id"].is_null(),
                422,
                "missing command id",
            )?;
            if e["trigger"] == "manual" {
                let matches: bool = scalar(
                    "SELECT EXISTS (SELECT 1 FROM machine_hub_commands
                     WHERE hub_id=$1 AND id=$2 AND runtime_type=$3 AND target_instance_id=$4 AND
                     operation= 'run_instance_once' AND payload_json->> 'run_id' =$5)",
                )
                .bind(h)
                .bind(text(&e["command_id"]))
                .bind(text(&e["runtime_type"]))
                .bind(text(&e["instance_id"]))
                .bind(text(&e["run_id"]))
                .fetch_one(&mut *c)
                .await?;
                check(matches, 409, "run does not match command")?;
            }
            q(
                "INSERT INTO scheduled_runs(id, instance_id, owner_id, trigger, scheduled_for,
                 started_at, finished_at, state, exit_code, log_ref, command_id, created_at,
                 updated_at) SELECT $1, id, owner_id, $2, $3, $4, $5, $6, $7, $8, $9, now(),
                 now() FROM agent_instances
                 WHERE id=$10 AND node_id=$11 AND runtime_type=$12
                 ON CONFLICT(instance_id, scheduled_for) DO UPDATE
                 SET state=excluded.state, started_at=coalesce(excluded.started_at,
                 scheduled_runs.started_at), finished_at=excluded.finished_at,
                 exit_code=excluded.exit_code, log_ref=excluded.log_ref, updated_at=now()
                 WHERE scheduled_runs.id=excluded.id AND scheduled_runs.state IN ('queued',
                 'running') AND excluded.state<>'queued'",
            )
            .bind(text(&e["run_id"]))
            .bind(text(&e["trigger"]))
            .bind(date(&e["scheduled_for"])?)
            .bind(date(&e["started_at"]).ok())
            .bind(date(&e["finished_at"]).ok())
            .bind(text(&e["state"]))
            .bind(int(&e["exit_code"]).ok())
            .bind(e["log_ref"].as_str())
            .bind(e["command_id"].as_str())
            .bind(text(&e["instance_id"]))
            .bind(h)
            .bind(text(&e["runtime_type"]))
            .execute(&mut *c)
            .await?;
        }
        if kind != "command" {
            continue;
        }
        let cid = text(&e["command_id"]);
        let phase = text(&e["phase"]);
        let command: V = scalar(
            "SELECT to_jsonb(t) FROM machine_hub_commands t
             WHERE id=$1 AND hub_id=$2 FOR UPDATE",
        )
        .bind(cid)
        .bind(h)
        .fetch_optional(&mut *c)
        .await?
        .ok_or_else(|| err(409, "unknown command"))?;
        check(
            command["desired_revision"] == e["desired_revision"],
            409,
            "revision mismatch",
        )?;
        let op = text(&command["operation"]);
        let target = text(&command["target_instance_id"]);
        let result = &e["result"];
        if result["kind"] == "instance_run" {
            check(
                date(&result["started_at"])? <= date(&result["finished_at"])?
                    && (result["state"] != "succeeded"
                        || result["exit_code"].is_null()
                        || result["exit_code"] == 0),
                422,
                "invalid execution result",
            )?;
        }
        if result["kind"] == "service_logs" {
            check(
                text(&result["lines"]).len() <= 16 * 1024,
                422,
                "log payload too large",
            )?;
        }
        if result["kind"] == "instance_logs" {
            let size: usize = ["gateway_log", "pair_log", "pair_qr_ascii", "events_log"]
                .iter()
                .map(|k| text(&result[k]).len())
                .sum();
            check(size <= 65536, 422, "log payload too large")?;
        }
        let service = command["runtime_type"] == OPS;
        let expected = match op {
            "delete_instance" => "instance_deleted",
            "get_instance_logs" if service => "service_logs",
            "get_instance_logs" => "instance_logs",
            "update_instance_model" => "model_updated",
            "pair_whatsapp" => "whatsapp_pair_started",
            "diagnose_instance" if service => "service_diagnosis",
            "diagnose_instance" => "instance_diagnosis",
            "run_instance_once" => "instance_run",
            "cancel_run" => "run_cancelled",
            _ => "",
        };
        // A Hub can expire queued log text before reconnecting. Keep the event sequence valid.
        if !result.is_null() || (phase == "succeeded" && expected != "service_logs") {
            check(
                text(&result["kind"]) == expected
                    && ["id", "instance_id"]
                        .iter()
                        .all(|k| result[*k].is_null() || result[*k] == target),
                409,
                "incorrect command result",
            )?;
        }
        if matches!(op, "run_instance_once" | "cancel_run") && !result.is_null() {
            check(
                command["payload_json"]["run_id"] == result["run_id"],
                409,
                "incorrect run id",
            )?;
        }
        let done = !matches!(phase, "accepted" | "running");
        if command["attempt"] != e["attempt"] {
            continue;
        }
        if command["status"] == "superseded" && done {
            q("UPDATE machine_hub_commands SET lease_expires_at=NULL WHERE id=$1")
                .bind(cid)
                .execute(&mut *c)
                .await?;
            continue;
        }
        let n = q("UPDATE machine_hub_commands
             SET status=$2, result_json=$3, updated_at=now(), lease_expires_at=CASE WHEN $4
             THEN NULL ELSE now()+interval '60 seconds' END
             WHERE id=$1 AND status= 'running' AND lease_expires_at>now() AND
             expires_at>now()")
        .bind(cid)
        .bind(if done { phase } else { "running" })
        .bind(e)
        .bind(done)
        .execute(&mut *c)
        .await?
        .rows_affected();
        if n == 0 || !done {
            continue;
        }
        let rt = text(&command["runtime_type"]);
        if phase == "succeeded" && op == "delete_instance" {
            q("DELETE FROM agent_instances WHERE id=$1 AND node_id=$2 AND runtime_type=$3")
                .bind(target)
                .bind(h)
                .bind(rt)
                .execute(&mut *c)
                .await?;
        } else {
            let patch = if phase == "succeeded" && op == "update_instance_model" {
                select(result, "model")
            } else {
                json!({})
            };
            q(
                "UPDATE agent_instances SET observed_state=coalesce($4, observed_state),
                 last_error=$5, config_json=config_json||$6::jsonb, updated_at=now()
                 WHERE id=$1 AND node_id=$2 AND runtime_type=$3",
            )
            .bind(target)
            .bind(h)
            .bind(rt)
            .bind(e["observed_state"].as_str().or(match phase {
                "failed" => Some("error"),
                "unknown" => Some("unknown"),
                _ => None,
            }))
            .bind(e["error_code"].as_str())
            .bind(patch)
            .execute(&mut *c)
            .await?;
        }
    }
    Ok(
        json!({"protocol_version":"1.0","accepted_through_sequence":cursor,"accepted_at":Utc::now()}),
    )
}
pub(super) async fn machines(r: &Request, p: &[&str], wallet: &str) -> Result<Response> {
    let a = &r.app;
    let pg = a.pg()?;
    let operators = managed(a, wallet).await?;
    let adopters = a.adopters(wallet);
    if p.len() == 1 {
        let mut ids = operators.clone();
        ids.extend(adopters.iter().cloned());
        ids.sort();
        ids.dedup();
        let rows: Vec<V> =
            scalar("SELECT to_jsonb(h) FROM machine_hubs h WHERE id=ANY($1) ORDER BY id")
                .bind(ids)
                .fetch_all(pg)
                .await?;
        let mut items: Vec<V> = rows
            .iter()
            .map(|row| {
                observations::machine(
                    a,
                    row,
                    enrollment::can_manage_service_adoption(a, wallet, text(&row["id"])),
                    operators.iter().any(|id| id == text(&row["id"])),
                )
            })
            .collect();
        let mut conn = pg.acquire().await?;
        task_runs::attach(&mut conn, &mut items).await?;
        system_tasks::attach(&mut conn, &mut items, &rows).await?;
        task_publications::attach(&mut conn, &mut items, &rows).await?;
        for machine in &mut items {
            machine["alerts"] = V::Array(alerts::current(a, machine));
        }
        return Ok(response(V::Array(items)));
    }
    let h = p[1];
    let can_manage_adoption = enrollment::can_manage_service_adoption(a, wallet, h);
    let has_machine_access = operators.iter().any(|x| x == h);
    let is_adopter = adopters.iter().any(|x| x == h);
    if let ["machines", _, "alerts", incident, "actions"] = p {
        check(has_machine_access || is_adopter, 404, "机器不存在或未授权")?;
        check(has_machine_access, 403, "仅机器操作员可以处理告警")?;
        return incidents::action(pg, h, incident, wallet, &r.body).await;
    }
    if let ["machines", _, "task-publications", template] = p {
        check(has_machine_access || is_adopter, 404, "机器不存在或未授权")?;
        check(has_machine_access, 403, "仅机器操作员可以发布任务")?;
        return task_publications::publish(a, h, template, wallet, &r.body).await;
    }
    if let ["machines", _, "system-tasks", task] = p {
        check(has_machine_access || is_adopter, 404, "机器不存在或未授权")?;
        check(has_machine_access, 403, "仅机器操作员可以纳管系统任务")?;
        return system_tasks::change(a, h, task, wallet, &r.body).await;
    }
    if p[2] == "profile" {
        check(has_machine_access || is_adopter, 404, "机器不存在或未授权")?;
        check(has_machine_access, 403, "仅机器操作员可以编辑机器属性")?;
        return profiles::update(pg, h, wallet, &r.body).await;
    }
    if p[2] == "name" {
        check(has_machine_access || is_adopter, 404, "机器不存在或未授权")?;
        check(has_machine_access, 403, "仅机器操作员可以重命名")?;
        return names::rename(pg, h, wallet, &r.body).await;
    }
    if p[2] == "task-runs" {
        check(has_machine_access || is_adopter, 404, "机器不存在或未授权")?;
        let instance = r
            .query
            .get("instance_id")
            .map(String::as_str)
            .unwrap_or_default();
        return task_runs::history(pg, h, instance).await;
    }
    if p[2] == "cron-reports" {
        check(has_machine_access || is_adopter, 404, "机器不存在或未授权")?;
        let instance = r
            .query
            .get("instance_id")
            .map(String::as_str)
            .unwrap_or_default();
        return cron_reports::history(pg, h, instance).await;
    }
    if p[2] == "resources" {
        check(has_machine_access || is_adopter, 404, "机器不存在或未授权")?;
        return observations::history(pg, h).await;
    }
    if p[2] == "activity" {
        check(has_machine_access || is_adopter, 404, "机器不存在或未授权")?;
        let rows: Vec<V> = scalar(
            "WITH runs AS (
                SELECT DISTINCT ON (payload->>'run_id') payload
                FROM machine_hub_events
                WHERE hub_id=$1 AND event_type='scheduled_run'
                    AND payload->>'runtime_type'=$2 AND payload->>'trigger'='schedule'
                ORDER BY payload->>'run_id', sequence DESC
             )
             SELECT to_jsonb(t) FROM (
                SELECT id, target_instance_id AS instance_id, operation,
                    CASE WHEN status='running' AND (expires_at<=now() OR lease_expires_at<=now())
                         THEN 'unknown' WHEN (status='pending' AND expires_at<=now())
                         OR (status='pending' AND issued_at<now()-interval '60 seconds')
                         THEN 'expired' ELSE status END AS status,
                    issued_at AS at, result_json->>'error_code' AS error_code,
                    result_json->'result'->'exit_code' AS exit_code
                FROM machine_hub_commands WHERE hub_id=$1 AND runtime_type=$2
                UNION ALL
                SELECT payload->>'run_id', payload->>'instance_id', 'schedule',
                    payload->>'state',
                    coalesce(payload->>'started_at', payload->>'scheduled_for')::timestamptz,
                    payload->>'error_code', payload->'exit_code'
                FROM runs ORDER BY at DESC LIMIT 30
             ) t",
        )
        .bind(h)
        .bind(OPS)
        .fetch_all(pg)
        .await?;
        return Ok(response(json!(rows)));
    }
    if p[2] == "commands" && p.len() == 4 {
        check(has_machine_access, 404, "机器不存在或未授权")?;
        let command_id = p[3];
        check(
            Uuid::parse_str(command_id).is_ok(),
            404,
            "命令不存在或未授权",
        )?;
        let row: Option<V> = scalar(
            "SELECT jsonb_build_object(
                'command_id', id,
                'instance_id', target_instance_id,
                'operation', operation,
                'status', CASE
                    WHEN status='running' AND (expires_at<=now() OR lease_expires_at<=now()) THEN 'unknown'
                    WHEN status='pending' AND (expires_at<=now() OR issued_at<now()-interval '60 seconds') THEN 'expired'
                    ELSE status END,
                'result', CASE
                    WHEN status='succeeded'
                      AND (operation<>'get_instance_logs' OR updated_at>=now()-interval '24 hours')
                    THEN result_json->'result'
                    ELSE NULL END,
                'error_code', result_json->>'error_code',
                'updated_at', updated_at)
             FROM machine_hub_commands
             WHERE id=$1 AND hub_id=$2 AND runtime_type=$3 AND operation IN (
                'get_instance_logs', 'diagnose_instance', 'inspect_instance',
                'restart_instance', 'start_instance', 'stop_instance')",
        )
        .bind(command_id)
        .bind(h)
        .bind(OPS)
        .fetch_optional(pg)
        .await?;
        return row
            .map(response)
            .ok_or_else(|| err(404, "命令不存在或未授权"));
    }
    if p[2] == "commands" {
        check(p.len() == 3, 404, "未知操作")?;
    }
    let b = &r.body;
    let op = text(&b["operation"]);
    if matches!(op, "adopt_service" | "unmanage_service") {
        check(
            can_manage_adoption && (has_machine_access || is_adopter),
            403,
            "当前钱包无权确认该机器的服务纳管变更",
        )?;
    } else {
        check(has_machine_access, 404, "机器不存在或未授权")?;
    }
    let uuid = text(&b["request_id"]);
    let mut req = json!({
        "target_instance_id": b["target_instance_id"],
        "operation": b["operation"],
        "runtime_type": OPS,
        "trace_id": format!("machine-{uuid}"),
        "idempotency_key": format!("ops:{}:{uuid}",wallet.to_lowercase()),
        "expires_at": Utc::now()+Duration::minutes(20)
    });
    if b["operation"] == "run_instance_once" {
        req["operation_payload"] = run_payload();
    } else if b["operation"] == "get_instance_logs" {
        req["operation_payload"] = json!({"kind":"service_logs","lines":120});
    } else if b["operation"] == "diagnose_instance" {
        req["operation_payload"] = json!({"kind":"service_diagnose","auto_recover":false});
    }
    issue(a, h, &req, wallet, None, Some(text(&b["target_revision"])))
        .await
        .map(accepted)
}
pub(super) fn run_payload() -> V {
    json!({"kind":"run_once","run_id":id(),"trigger":"manual","scheduled_for":Utc::now(),"timeout_seconds":900})
}
