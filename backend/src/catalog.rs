use super::*;
use std::collections::BTreeMap;
pub(super) fn schema(name: &str, v: &V) -> Result<()> {
    static CONTRACT: LazyLock<HashMap<String, jsonschema::Validator>> = LazyLock::new(|| {
        let doc: V =
            serde_json::from_str(include_str!("../../docs/protocols/hub-v1.schema.json")).unwrap();
        [
            "HubOpenClawCreatePayloadV1",
            "HubCliTaskCreatePayloadV1",
            "HubCommandV1",
            "HubCommandEventV1",
            "HubScheduledRunEventV1",
            "HubCommandIssueRequestV1",
            "HubInstanceScheduleV1",
        ]
        .into_iter()
        .map(|name| {
            let root = json!({"$defs":doc["$defs"],"$ref":format!("#/$defs/{name}")});
            (
                name.to_string(),
                jsonschema::options()
                    .should_validate_formats(true)
                    .build(&root)
                    .unwrap(),
            )
        })
        .collect()
    });
    check(
        CONTRACT[name].is_valid(v),
        422,
        "Hub protocol validation failed",
    )
}
pub(super) fn schedule(v: &V) -> Result<()> {
    schema("HubInstanceScheduleV1", v)?;
    if let Some(z) = v["timezone"].as_str() {
        check(z.parse::<chrono_tz::Tz>().is_ok(), 422, "invalid timezone")?;
    }
    let expr = text(&v["expr"]);
    check(
        if v["kind"] == "interval" {
            v["seconds"].is_number() && v["expr"].is_null()
        } else {
            expr.split_whitespace().count() == 5
                && expr.parse::<croner::Cron>().is_ok()
                && v["seconds"].is_null()
        },
        422,
        "invalid schedule",
    )
}
pub(super) fn validate_create(rt: &str, p: &V) -> Result<()> {
    let cli = matches!(rt, "codex" | "claude-code");
    schema(
        if cli {
            "HubCliTaskCreatePayloadV1"
        } else {
            "HubOpenClawCreatePayloadV1"
        },
        p,
    )?;
    let scheduled = p["deployment_mode"] == "scheduled";
    check(
        scheduled == p["schedule"].is_object(),
        422,
        "invalid deployment mode",
    )?;
    if scheduled {
        schedule(&p["schedule"])?;
    }
    if cli {
        check(
            scheduled
                && p[if rt == "codex" {
                    "claude_permission_mode"
                } else {
                    "codex_sandbox"
                }]
                .is_null(),
            422,
            "invalid CLI policy",
        )
    } else {
        let ding = p["kind"] == "dingtalk";
        check(
            rt == "openclaw"
                && ding == !text(&p["dingtalk_client_id"]).is_empty()
                && ding == !text(&p["dingtalk_client_secret_envelope"]).is_empty(),
            422,
            "invalid message channel",
        )
    }
}
async fn directory(a: &App) -> Result<Vec<V>> {
    if a.pool.is_none() {
        return Ok(Vec::new());
    }
    Ok(
        scalar("SELECT to_jsonb(h)-'inventory_json' FROM machine_hubs h ORDER BY id")
            .fetch_all(a.pg()?)
            .await?,
    )
}
async fn placement(a: &App, rt: &str, target: &V) -> Result<String> {
    let mut choices = vec![];
    for hub in directory(a).await? {
        if !target.is_null() && target != &hub["id"] {
            continue;
        }
        if !hubs::online(a, &hub) {
            check(target.is_null(), 503, "Hub offline")?;
            continue;
        }
        if list(&hub["metadata_json"]["adapters"]).iter().any(|v| {
            v["runtime_type"] == rt && list(&v["capabilities"]).contains(&json!("create_instance"))
        }) {
            choices.push(text(&hub["id"]).to_owned())
        }
    }
    match choices.len() {
        1 => Ok(choices.remove(0)),
        0 if target.is_null() => Err(err(503, "no online Hub for this runtime")),
        _ => Err(err(409, "choose an online Hub with this adapter")),
    }
}
async fn providers(a: &App) -> Result<V> {
    let mut entries: BTreeMap<String, (Vec<V>, Vec<V>)> = BTreeMap::new();
    entries.entry("openclaw".into()).or_default();
    for row in directory(a).await?.iter().filter(|x| hubs::online(a, x)) {
        for ad in list(&row["metadata_json"]["adapters"]) {
            let rt = text(&ad["runtime_type"]);
            if rt == hubs::OPS {
                continue;
            }
            let (caps, hosts) = entries.entry(rt.to_string()).or_default();
            if list(&ad["capabilities"]).len() > caps.len() {
                *caps = list(&ad["capabilities"]).to_vec();
            }
            hosts.push(row["id"].clone());
        }
    }
    let mut items: Vec<_> = entries
        .into_iter()
        .map(|(rt, (caps, hosts))| {
            let name = match rt.as_str() {
                "openclaw" => "OpenClaw",
                "codex" => "Codex CLI",
                "claude-code" => "Claude Code CLI",
                _ => &rt,
            };
            let availability = if hosts.is_empty() {
                "not-configured"
            } else if caps.is_empty() {
                "not-installed"
            } else {
                "configured"
            };
            json!({
                "id": rt,
                "name": name,
                "category": "agent-runtime",
                "management_mode": "machine-hub",
                "availability": availability,
                "capabilities": caps,
                "hub_ids": hosts
            })
        })
        .collect();
    items.sort_by_key(|v| v["id"] != "openclaw");
    Ok(json!({"items":items}))
}
fn short(s: &str) -> String {
    if s.len() > 12 && s.is_ascii() {
        format!("{}...{}", &s[..6], &s[s.len() - 4..])
    } else {
        s.to_owned()
    }
}
pub(super) async fn rows(a: &App, wallet: Option<&str>, instance: Option<&str>) -> Result<Vec<V>> {
    Ok(scalar(
        "SELECT to_jsonb(i)||jsonb_build_object('hub_status', h.status,
         'hub_last_seen_at', h.last_seen_at, 'latest_command_status', c.status,
         'latest_command_operation', c.operation, 'latest_command_updated_at',
         c.updated_at, 'latest_run_state', r.state, 'latest_run_at', r.scheduled_for)
         FROM agent_instances i LEFT JOIN machine_hubs h
         ON i.node_id=h.id LEFT JOIN LATERAL (SELECT status, operation, updated_at
         FROM machine_hub_commands WHERE hub_id=i.node_id AND target_instance_id=i.id
         ORDER BY created_at DESC LIMIT 1) c
         ON true LEFT JOIN LATERAL (SELECT state, scheduled_for
         FROM scheduled_runs WHERE instance_id=i.id
         ORDER BY scheduled_for DESC
         LIMIT 1) r ON true WHERE ($1::text IS NULL OR lower(i.owner_id)=lower($1)) AND
         ($2::text IS NULL OR i.id=$2)
         ORDER BY i.created_at DESC",
    )
    .bind(wallet)
    .bind(instance)
    .fetch_all(a.pg()?)
    .await?)
}
pub(super) fn view(row: &V, legacy: bool) -> V {
    let mut v = select(
        row,
        "id name created_at updated_at last_error desired_state deployment_mode",
    );
    let cfg = &row["config_json"];
    v["schedule"] = row["schedule_json"].clone();
    v["model"] = json!(text(&cfg["model"]));
    v["owner_wallet"] = json!(short(text(&row["owner_id"])));
    if legacy {
        let root = text(&row["workspace_ref"]).trim_end_matches("/workspace");
        v["profile"] = json!(format!("hub-{}", text(&row["id"])));
        v["root_dir"] = json!(root);
        v["logs_dir"] = json!(format!("{root}/logs"));
        v["status"] = row["observed_state"].clone();
        v["dingtalk_client_id"] = cfg["dingtalk_client_id"].clone();
        for k in ["kind", "port", "pid"] {
            v[k] = row[k].clone();
        }
        return v;
    }
    for k in [
        "runtime_type",
        "observed_state",
        "hub_last_seen_at",
        "latest_command_status",
        "latest_command_operation",
        "latest_command_updated_at",
        "latest_run_state",
        "latest_run_at",
    ] {
        v[k] = row[k].clone()
    }
    v["hub_status"] = json!(row["hub_status"].as_str().unwrap_or("unknown"));
    v["schedule_executed"] = json!(!row["latest_run_at"].is_null());
    v["workload_type"] = row["kind"].clone();
    v["process_id"] = row["pid"].clone();
    v["hub_id"] = row["node_id"].clone();
    v["endpoint"] = json!(
        row["port"]
            .as_i64()
            .map(|p| format!("http://127.0.0.1:{p}"))
            .unwrap_or_default()
    );
    let mut caps = vec!["start", "stop"];
    if row["runtime_type"] == "openclaw" {
        caps.extend(["logs", "diagnose"]);
        if row["kind"] == "whatsapp" {
            caps.push("channel-pairing")
        }
    }
    if row["deployment_mode"] == "scheduled" {
        caps.push("run-once")
    }
    v["capabilities"] = json!(caps);
    if row["kind"] == "cli_task" {
        v["task"] = json!({
            "prompt": cfg["prompt"],
            "policy": cfg["codex_sandbox"].as_str().or(cfg["claude_permission_mode"].as_str()),
            "model_credential_configured": cfg["model_credential_configured"]==true,
            "run_timeout_seconds": cfg["run_timeout_seconds"].as_i64().unwrap_or(900)
        });
    }
    v
}
async fn send(a: &App, h: &str, mut command: V, actor: &str, owner: Option<&str>) -> Result<V> {
    let key = id();
    command["idempotency_key"] = json!(key);
    command["trace_id"] = json!(key);
    command["expires_at"] = json!(Utc::now() + Duration::minutes(2));
    let receipt = hubs::issue(a, h, &command, actor, owner, None).await?;
    for _ in 0..300 {
        let row: V = scalar(
            "SELECT jsonb_build_object( 'status', status, 'result', result_json-> 'result' )
             FROM machine_hub_commands WHERE id=$1 AND hub_id=$2",
        )
        .bind(text(&receipt["command_id"]))
        .bind(h)
        .fetch_one(a.pg()?)
        .await?;
        match text(&row["status"]) {
            "succeeded" => return Ok(row["result"].clone()),
            "running" | "pending" => {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await
            }
            _ => return Err(err(502, "Hub command failed")),
        }
    }
    Err(err(504, "Hub command timeout"))
}
async fn create(r: &Request, owner: &str, internal: bool, legacy: bool) -> Result<V> {
    let a = &r.app;
    let b = &r.body;
    let rt = if legacy {
        "openclaw"
    } else {
        b["runtime_type"].as_str().unwrap_or("openclaw")
    };
    let instance = if internal {
        text(&b["instance_id"]).to_owned()
    } else {
        format!("{rt}-{}", Uuid::new_v4().simple())
    };
    check(
        valid_id(&instance) && !owner.is_empty() && owner.len() <= 255,
        422,
        "invalid instance",
    )?;
    if internal && let Some(row) = rows(a, None, Some(&instance)).await?.first() {
        check(
            row["owner_id"] == owner && row["runtime_type"] == rt,
            409,
            "instance conflict",
        )?;
        check(
            row["latest_command_status"] == "succeeded",
            409,
            "instance creation not confirmed",
        )?;
        return Ok(json!({"instance":view(row,false),"created":false}));
    }
    let mut p = if internal {
        b["create_payload"].clone()
    } else {
        select(
            b,
            "name kind model template dingtalk_client_id deployment_mode schedule",
        )
    };
    check(
        p.is_object() && matches!(rt, "openclaw" | "codex" | "claude-code"),
        422,
        "invalid runtime definition",
    )?;
    if !internal {
        if p["deployment_mode"].is_null() {
            p["deployment_mode"] = json!("service")
        }
        if rt == "openclaw" {
            check(b["task"].is_null(), 422, "unexpected task")?;
            if p["model"].is_null() {
                p["model"] = json!(a.get("HUB_DEFAULT_MODEL", "gpt-5.3-codex"));
            }
        } else {
            check(
                b["task"].is_object() && b["dingtalk_client_secret"].is_null(),
                422,
                "CLI definition required",
            )?;
            for k in [
                "prompt",
                "codex_sandbox",
                "claude_permission_mode",
                "run_timeout_seconds",
            ] {
                if !b["task"][k].is_null() {
                    p[k] = b["task"][k].clone();
                }
            }
        }
    }
    if rt == "openclaw" {
        if p["model"].is_null() {
            p["model"] = json!(a.get("HUB_DEFAULT_MODEL", "gpt-5.3-codex"));
        }
        model_allowed(a, text(&p["model"]))?;
    }
    if let Some(s) = p.get("schedule").filter(|s| !s.is_null()) {
        schedule(s)?
    }
    check(
        (p["deployment_mode"] == "scheduled") == p["schedule"].is_object(),
        422,
        "invalid schedule",
    )?;
    let h = placement(a, rt, &b["target_hub_id"]).await?;
    if !internal {
        for (secret, field) in [
            (
                &b["dingtalk_client_secret"],
                "dingtalk_client_secret_envelope",
            ),
            (&b["task"]["model_api_key"], "model_api_key_envelope"),
        ] {
            if let Some(s) = secret.as_str().filter(|s| !s.is_empty()) {
                let key = fernet::Fernet::new(text(&a.map("HUB_COMMAND_ENCRYPTION_KEYS")[&h]))
                    .ok_or_else(|| err(503, "missing Hub encryption key"))?;
                p[field] = json!(key.encrypt(s.as_bytes()));
            }
        }
    }
    validate_create(rt, &p)?;
    let command = json!({"operation":"create_instance","runtime_type":rt,"target_instance_id":instance,"create_payload":p});
    send(
        a,
        &h,
        command,
        if internal { "worker" } else { owner },
        Some(owner),
    )
    .await?;
    let row = rows(a, Some(owner), Some(&instance))
        .await?
        .pop()
        .ok_or_else(|| err(502, "missing catalog entry"))?;
    let v = view(&row, legacy);
    Ok(if internal {
        json!({"instance":v,"created":true,"hub_id":h})
    } else {
        v
    })
}
pub(super) async fn internal(r: &Request, p: &[&str]) -> Result<Response> {
    if let ["instances", instance, "delete"] = p {
        let Some(row) = rows(&r.app, None, Some(instance)).await?.pop() else {
            return Ok(ok(json!({"deleted":false,"reason":"INSTANCE_NOT_FOUND"})));
        };
        send(
            &r.app,
            text(&row["node_id"]),
            json!({
                "operation": "delete_instance",
                "runtime_type": row["runtime_type"],
                "target_instance_id": instance
            }),
            "worker",
            None,
        )
        .await?;
        return Ok(ok(json!({"deleted":true})));
    }
    Ok(ok(create(r, text(&r.body["owner_id"]), true, false).await?))
}
pub(super) async fn handle(r: &Request, p: &[&str], w: &str) -> Result<Response> {
    let a = &r.app;
    let legacy = p[0] == "agent";
    if p == ["runtime", "providers"] {
        return Ok(response(providers(a).await?));
    }
    if p == ["runtime", "hubs"] {
        let mut items = vec![];
        let managed = hubs::managed(a, w).await?;
        let counts: Vec<(String, i64)> = sqlx::query_as(
            "SELECT node_id, count(*) FROM agent_instances
            WHERE lower(owner_id)=lower($1)
            GROUP BY node_id",
        )
        .bind(w)
        .fetch_all(a.pg()?)
        .await?;
        for h in directory(a).await? {
            let n = counts
                .iter()
                .find(|(k, _)| k == &h["id"])
                .map_or(0, |t| t.1);
            if n == 0 && !managed.iter().any(|k| k == &h["id"]) {
                continue;
            }
            let types: Vec<_> = list(&h["metadata_json"]["adapters"])
                .iter()
                .map(|v| &v["runtime_type"])
                .collect();
            items.push(json!({
                "id": h["id"],
                "status": if h["status"]=="online"&&!hubs::online(a,&h){"offline"}else{text(&h["status"])},
                "last_seen_at": h["last_seen_at"],
                "instance_count": n,
                "adapter_count": types.len(),
                "runtime_types": types
            }));
        }
        return Ok(response(hubs::summary(items)));
    }
    if p.len() == 2 {
        if r.method == Method::POST {
            return Ok(response(create(r, w, false, legacy).await?));
        }
        let items: Vec<_> = rows(a, Some(w), None)
            .await?
            .iter()
            .filter(|x| !legacy || x["runtime_type"] == "openclaw")
            .map(|x| view(x, legacy))
            .collect();
        let count = |states: &[&str]| {
            items
                .iter()
                .filter(|x| states.contains(&text(&x["observed_state"])))
                .count()
        };
        return Ok(response(if legacy {
            json!({"items":items,"defaultModel":a.get("HUB_DEFAULT_MODEL","gpt-5.3-codex")})
        } else {
            json!({
                "total": items.len(),
                "items": items,
                "running": count(&["running"]),
                "stopped": count(&["created","stopped"]),
                "attention": count(&["unknown","error"])
            })
        }));
    }
    let instance = p[2];
    let getrow = || async {
        rows(a, Some(w), Some(instance))
            .await?
            .pop()
            .filter(|x| !legacy || x["runtime_type"] == "openclaw")
            .ok_or_else(|| err(404, "instance not found"))
    };
    let row = getrow().await?;
    if p.len() == 3 && r.method == Method::GET {
        return Ok(response(view(&row, true)));
    }
    let action = if r.method == Method::DELETE {
        "delete"
    } else {
        p.last().copied().unwrap()
    };
    if p.len() == 5 {
        check(
            matches!(action, "run" | "start" | "stop"),
            404,
            "unknown action",
        )?;
    }
    if action == "model" {
        model_allowed(a, text(&r.body["model"]))?
    }
    let (op, payload) = match action {
        "runs" => {
            let runs: Vec<V> = scalar(
                "SELECT to_jsonb(t)- 'owner_id' - 'created_at' - 'updated_at'
                 FROM scheduled_runs t WHERE instance_id=$1
                 ORDER BY scheduled_for DESC
                 LIMIT $2",
            )
            .bind(instance)
            .bind(r.param("limit", 50, 1, 200)?)
            .fetch_all(a.pg()?)
            .await?;
            return Ok(response(json!({"items":runs,"total":runs.len()})));
        }
        "start" => ("start_instance", V::Null),
        "stop" => ("stop_instance", V::Null),
        "run" => {
            check(
                row["deployment_mode"] == "scheduled",
                409,
                "requires scheduled instance",
            )?;
            ("run_instance_once", hubs::run_payload())
        }
        "delete" => ("delete_instance", V::Null),
        "pair-whatsapp" => ("pair_whatsapp", V::Null),
        "model" => (
            "update_instance_model",
            json!({"kind":"update_model","model":r.body["model"]}),
        ),
        "logs" => (
            "get_instance_logs",
            json!({"kind":"get_logs","lines":r.param("lines",120,1,1000)?}),
        ),
        "diagnose" => (
            "diagnose_instance",
            json!({"kind":"diagnose","auto_recover":r.query.get("auto_recover").is_some_and(|v|v=="true"||v=="1")}),
        ),
        _ => return Err(err(404, "unknown action")),
    };
    let cmd = json!({"operation":op,"target_instance_id":instance,"runtime_type":row["runtime_type"],"operation_payload":payload});
    let mut result = send(a, text(&row["node_id"]), cmd, w, None).await?;
    if action == "diagnose" || action == "logs" {
        let schema = if action == "logs" {
            "BotInstanceLogsResponse"
        } else {
            "BotInstanceDiagnoseResponse"
        };
        for k in list(&API["components"]["schemas"][schema]["required"]) {
            if result.get(text(k)).is_none() {
                result[text(k)] = V::Null
            }
        }
    }
    Ok(response(match action {
        "delete" => json!({"message":"deleted","id":instance,"archived":{}}),
        "model" => view(&getrow().await?, true),
        "logs" | "diagnose" | "pair-whatsapp" => {
            if let Some(m) = result.as_object_mut() {
                m.remove("kind");
                if let Some(k) = m.remove("workload_type") {
                    m.insert("kind".into(), k);
                }
            }
            result
        }
        _ => {
            json!({"message":"completed by Machine Hub","instance":view(&getrow().await?,legacy),"run_id":payload["run_id"]})
        }
    }))
}

pub(super) fn model_allowed(a: &App, model: &str) -> Result<()> {
    let allowed = a
        .vars
        .get("HUB_MODEL_ALLOWLIST")
        .map(String::as_str)
        .unwrap_or("gpt-5.3-codex,gpt-5.1-mini")
        .trim();
    check(
        allowed.is_empty() || allowed.split(',').any(|s| s.trim() == model),
        400,
        "model not in allowlist",
    )
}
