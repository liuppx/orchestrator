use super::*;
use sqlx::PgConnection;

pub(super) fn scrub(v: &V) -> V {
    match v {
        V::Object(m) => V::Object(
            m.iter()
                .filter(|(k, _)| {
                    let field = k.to_ascii_lowercase().replace(['_', '-'], "");
                    ![
                        "secret",
                        "token",
                        "password",
                        "privatekey",
                        "signature",
                        "authorization",
                        "credential",
                        "apikey",
                    ]
                    .iter()
                    .any(|word| field.contains(word))
                })
                .map(|(k, x)| (k.clone(), scrub(x)))
                .collect(),
        ),
        V::Array(a) => V::Array(a.iter().take(100).map(scrub).collect()),
        V::String(s) => json!(s.chars().take(4096).collect::<String>()),
        _ => v.clone(),
    }
}
async fn archive(c: &mut PgConnection, kind: &str, data: &V) -> Result<()> {
    let key = format!("outbox-{}", Uuid::new_v4().simple());
    q(
        "INSERT INTO outbox_events(id, event_type, object_path, checksum, payload,
         status, attempts, next_attempt_at, created_at) VALUES($1, $2, $3, $4, $5,
         'pending', 0, now(), now())",
    )
    .bind(&key)
    .bind(kind)
    .bind(format!("/services/orchestrator/events/{key}.json"))
    .bind(digest(data.to_string()))
    .bind(data)
    .execute(c)
    .await?;
    Ok(())
}
async fn event(
    c: &mut PgConnection,
    t: &V,
    kind: &str,
    metadata: V,
    request: Option<&str>,
) -> Result<()> {
    let eid = id();
    let tid = text(&t["id"]);
    q(
        "INSERT INTO task_events(id, task_id, event_type, metadata_json, request_id,
         created_at) VALUES($1, $2, $3, $4, $5, now())",
    )
    .bind(&eid)
    .bind(tid)
    .bind(kind)
    .bind(&metadata)
    .bind(request)
    .execute(&mut *c)
    .await?;
    let mut v = select(
        t,
        "owner_id instance_id action status app_id agent_id version updated_at",
    );
    v["metadata"] = metadata;
    v["task_id"] = json!(tid);
    v["event_id"] = json!(eid);
    v["request_id"] = json!(request);
    archive(c, &format!("task.{kind}"), &v).await
}
fn task_view(t: &V) -> V {
    select(
        t,
        "id owner_id action status app_id agent_id version instance_id created_at updated_at attempts next_attempt_at result_code payload",
    )
}
fn task_data(owner: &str, action: &str, b: &V) -> Result<V> {
    let app = b["app_id"]
        .as_str()
        .or(b["agent_id"].as_str())
        .unwrap_or("")
        .trim();
    check(
        !app.is_empty() && app.len() <= 255,
        400,
        "app_id is required",
    )?;
    let now = Utc::now();
    Ok(json!({
        "id": format!("agent-task-{}",Uuid::new_v4().simple()),
        "owner_id": owner,
        "instance_id": owner,
        "agent_id": b["agent_id"].as_str().unwrap_or(app),
        "app_id": app,
        "status": "pending",
        "action": action,
        "version": b["version"].as_str().unwrap_or("latest"),
        "created_at": now,
        "updated_at": now,
        "attempts": 0,
        "payload": scrub(b)
    }))
}
fn local(a: &App, owner: &str, p: &[&str], b: &V) -> Result<Response> {
    let path = a.runtime().join("project-agents/state.json");
    let _lock = db::lock(&path)?;
    let mut data = db::read(&path, json!({"installed":{},"tasks":[],"hooks":[]}))?;
    let result = match p {
        ["installed"] => json!(
            data["installed"]
                .as_object()
                .into_iter()
                .flat_map(|map| map.values())
                .filter(|x| x["owner_id"].as_str().unwrap_or("project") == owner)
                .collect::<Vec<_>>()
        ),
        ["tasks", tid] => {
            let t = list(&data["tasks"])
                .iter()
                .find(|t| t["id"] == *tid && t["owner_id"].as_str().unwrap_or("project") == owner)
                .ok_or_else(|| err(404, "task not found"))?;
            json!({"task":t})
        }
        ["hooks", action] => {
            let e = json!({"id":id(),"action":action,"instance_id":owner,"payload":scrub(b),"created_at":Utc::now()});
            data["hooks"]
                .as_array_mut()
                .ok_or_else(|| err(503, "invalid state"))?
                .push(e.clone());
            json!({"event":e})
        }
        [action] => {
            let t = task_data(owner, action, b)?;
            let app = text(&t["app_id"]);
            let k = if owner == "project" {
                app.into()
            } else {
                format!("{owner}:{app}")
            };
            let mut v = select(&t, "owner_id app_id agent_id version status updated_at");
            v["task_id"] = t["id"].clone();
            v["runtime"] = json!("agent");
            if *action == "uninstall" {
                v["status"] = json!("uninstalling")
            }
            data["installed"][k] = v;
            data["tasks"]
                .as_array_mut()
                .ok_or_else(|| err(503, "invalid state"))?
                .push(t.clone());
            json!({"task":t})
        }
        _ => return Err(err(503, "worker requires PostgreSQL")),
    };
    if !matches!(p, ["installed"] | ["tasks", _]) {
        db::save(&path, &data)?
    }
    Ok(ok(result))
}
pub(super) async fn handle(r: &Request, p: &[&str]) -> Result<Response> {
    let worker = matches!(p, ["tasks", "claim"] | ["tasks", _, _]);
    r.token(if worker {
        "HUB_WORKER_TOKEN"
    } else {
        "HUB_INTERNAL_TOKEN"
    })?;
    let a = &r.app;
    let b = &r.body;
    let p = match p {
        ["project", "agents"] => &["installed"][..],
        ["project", "agents", x] => std::slice::from_ref(x),
        ["project", rest @ ..] => rest,
        _ => p,
    };
    let owner = match r.header("x-yeying-instance") {
        "" if matches!(p, ["install" | "upgrade" | "uninstall"] | ["hooks", _]) => b["instance_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("project"),
        "" => "project",
        x => x,
    };
    check(owner.len() <= 255, 400, "invalid owner")?;
    if a.pool.is_none() && !worker {
        return local(a, owner, p, b);
    }
    let mut tx = a.pg()?.begin().await?;
    let request = Some(r.header("x-request-id")).filter(|s| valid_id(s));
    let data = if worker {
        let wid = r.header("x-worker-id");
        check(valid_id(wid), 400, "invalid worker id")?;
        let lease = b["lease_seconds"].as_i64().unwrap_or(60).clamp(5, 3600) as i32;
        if p == ["tasks", "claim"] {
            let rows: Vec<V> = scalar(
                "WITH picked AS (SELECT id FROM lifecycle_tasks
                 WHERE (next_attempt_at IS NULL OR next_attempt_at<=now()) AND (status='pending'
                 OR (status='running' AND (lease_expires_at IS NULL OR
                 lease_expires_at<=now())))
                 ORDER BY created_at LIMIT $1 FOR UPDATE SKIP LOCKED) UPDATE lifecycle_tasks t
                 SET status='running', attempts=attempts+1, lease_owner=$2,
                 lease_expires_at=now()+make_interval(secs=>$3::int), next_attempt_at=NULL,
                 updated_at=now() WHERE id IN (SELECT id
                 FROM picked) RETURNING to_jsonb(t)",
            )
            .bind(b["limit"].as_i64().unwrap_or(1).clamp(1, 100))
            .bind(wid)
            .bind(lease)
            .fetch_all(&mut *tx)
            .await?;
            for t in &rows {
                event(&mut tx, t, "claimed", json!({"worker_id":wid}), request).await?
            }
            json!({"tasks":rows.iter().map(task_view).collect::<Vec<_>>()})
        } else {
            let attempt = r
                .header("x-worker-attempt")
                .parse::<i32>()
                .map_err(|_| err(400, "missing attempt"))?;
            let tid = p[1];
            let state = match p[2] {
                "heartbeat" => "running",
                "release" => "pending",
                _ => match text(&b["outcome"]) {
                    "success" | "succeeded" | "done" | "completed" | "healthy" => "succeeded",
                    "failure" | "failed" | "error" => "failed",
                    _ => return Err(err(400, "invalid outcome")),
                },
            };
            let code = b["result_code"].as_str().map(|x| {
                if x.len() <= 64
                    && x.bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
                {
                    x
                } else {
                    "UNCLASSIFIED"
                }
            });
            let delay = b["retry_delay_seconds"]
                .as_i64()
                .unwrap_or(0)
                .clamp(0, 86400) as i32;
            let t: V = scalar(
                "UPDATE lifecycle_tasks t SET status=$4::text, lease_owner=CASE WHEN $4= 'running'
                 THEN lease_owner END, lease_expires_at=CASE WHEN $4= 'running' THEN
                 now()+make_interval(secs=>$5::int) END, next_attempt_at=CASE WHEN $4= 'pending'
                 THEN now()+make_interval(secs=>$6::int) END, result_code=$7, updated_at=now()
                 WHERE id=$1 AND status= 'running' AND lease_owner=$2 AND attempts=$3 AND
                 lease_expires_at>now() RETURNING to_jsonb(t)",
            )
            .bind(tid)
            .bind(wid)
            .bind(attempt)
            .bind(state)
            .bind(lease)
            .bind(delay)
            .bind(code)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| err(409, "task lease lost"))?;
            let mut metadata = select(
                &b["metadata"],
                "health duration_ms node_id release_digest artifact_digest runtime version rollback_succeeded rollback_version",
            );
            metadata
                .as_object_mut()
                .unwrap()
                .retain(|_, v| !v.is_object() && !v.is_array());
            metadata["worker_id"] = json!(wid);
            metadata["result_code"] = json!(code);
            if state != "running" {
                event(
                    &mut tx,
                    &t,
                    if state == "pending" {
                        "released"
                    } else {
                        state
                    },
                    scrub(&metadata),
                    request,
                )
                .await?;
            }
            if matches!(state, "succeeded" | "failed") {
                if state == "succeeded" && t["action"] == "uninstall" {
                    q("DELETE FROM installed_agents WHERE task_id=$1")
                        .bind(tid)
                        .execute(&mut *tx)
                        .await?;
                } else {
                    let rollback = metadata["rollback_succeeded"] == true
                        && matches!(text(&t["action"]), "upgrade" | "uninstall");
                    q(
                        "UPDATE installed_agents SET status=$2, version=coalesce($3, version),
                         updated_at=now() WHERE task_id=$1",
                    )
                    .bind(tid)
                    .bind(if state == "succeeded" || rollback {
                        "installed"
                    } else {
                        "failed"
                    })
                    .bind(if state == "succeeded" {
                        t["version"].as_str()
                    } else if rollback {
                        metadata["rollback_version"].as_str()
                    } else {
                        None
                    })
                    .execute(&mut *tx)
                    .await?;
                }
            }
            json!({"task":task_view(&t)})
        }
    } else {
        match p {
            ["installed"] => {
                let rows: Vec<V> = scalar(
                    "SELECT to_jsonb(i) FROM installed_agents i
                     WHERE owner_id=$1 ORDER BY updated_at DESC",
                )
                .bind(owner)
                .fetch_all(&mut *tx)
                .await?;
                json!(rows)
            }
            ["tasks", tid] => {
                let t: V =
                    scalar("SELECT to_jsonb(t) FROM lifecycle_tasks t WHERE id=$1 AND owner_id=$2")
                        .bind(tid)
                        .bind(owner)
                        .fetch_one(&mut *tx)
                        .await?;
                json!({"task":task_view(&t)})
            }
            ["hooks", action] => {
                let e: V = scalar(
                    "INSERT INTO hook_events AS h(id, action, instance_id, payload, created_at)
                     VALUES($1, $2, $3, $4, now())
                     RETURNING to_jsonb(h)",
                )
                .bind(id())
                .bind(action)
                .bind(owner)
                .bind(scrub(b))
                .fetch_one(&mut *tx)
                .await?;
                archive(&mut tx, "project.hook", &e).await?;
                json!({"event":e})
            }
            [action] => match enqueue(&mut tx, owner, action, b, request).await {
                Ok(t) => json!({"task":task_view(&t)}),
                Err(Error(400, msg)) => {
                    return Ok(response(json!({"code":400,"message":msg,"data":{}})));
                }
                Err(e) => return Err(e),
            },
            _ => return Err(err(404, "route")),
        }
    };
    tx.commit().await?;
    Ok(ok(data))
}
async fn enqueue(
    c: &mut PgConnection,
    owner: &str,
    action: &str,
    b: &V,
    req: Option<&str>,
) -> Result<V> {
    let t = task_data(owner, action, b)?;
    let app = text(&t["app_id"]);
    let key = b["idempotency_key"].as_str().filter(|x| !x.is_empty());
    q("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(owner)
        .execute(&mut *c)
        .await?;
    if let Some(k) = key {
        let existing: Option<V> = scalar(
            "SELECT to_jsonb(t) FROM lifecycle_tasks t
             WHERE owner_id=$1 AND idempotency_key=$2",
        )
        .bind(owner)
        .bind(k)
        .fetch_optional(&mut *c)
        .await?;
        if let Some(prev) = existing {
            check(
                prev["action"] == action && prev["payload"] == t["payload"],
                400,
                "conflicting idempotency key",
            )?;
            return Ok(prev);
        }
    }
    let current: Option<String> = scalar(
        "SELECT status FROM installed_agents
         WHERE owner_id=$1 AND app_id=$2 FOR UPDATE",
    )
    .bind(owner)
    .bind(app)
    .fetch_optional(&mut *c)
    .await?;
    check(
        !matches!(
            current.as_deref(),
            Some("pending" | "upgrading" | "uninstalling")
        ),
        400,
        "lifecycle task already in progress",
    )?;
    let tid = text(&t["id"]);
    let version = text(&t["version"]);
    let agent = text(&t["agent_id"]);
    q(
        "INSERT INTO lifecycle_tasks(id, owner_id, instance_id, action, status, app_id,
         agent_id, version, idempotency_key, payload, attempts, created_at, updated_at)
         VALUES($1, $2, $2, $3, 'pending', $4, $5, $6, $7, $8, 0, now(), now())",
    )
    .bind(tid)
    .bind(owner)
    .bind(action)
    .bind(app)
    .bind(agent)
    .bind(version)
    .bind(key)
    .bind(&t["payload"])
    .execute(&mut *c)
    .await?;
    if action == "uninstall" {
        q(
            "UPDATE installed_agents SET status= 'uninstalling', task_id=$3,
             updated_at=now() WHERE owner_id=$1 AND app_id=$2",
        )
        .bind(owner)
        .bind(app)
        .bind(tid)
        .execute(&mut *c)
        .await?;
    } else {
        q(
            "INSERT INTO installed_agents AS i(owner_id, app_id, agent_id, version, status,
             runtime, task_id, updated_at) VALUES($1, $2, $3, $4, 'pending', 'agent', $5,
             now()) ON CONFLICT(owner_id, app_id) DO UPDATE
             SET agent_id=$3, version=CASE WHEN $6 THEN i.version ELSE $4 END, status=CASE
             WHEN $6 THEN 'upgrading' ELSE 'pending' END, task_id=$5, updated_at=now()",
        )
        .bind(owner)
        .bind(app)
        .bind(agent)
        .bind(version)
        .bind(tid)
        .bind(action == "upgrade")
        .execute(&mut *c)
        .await?;
    }
    event(c, &t, "created", json!({}), req).await?;
    Ok(t)
}
