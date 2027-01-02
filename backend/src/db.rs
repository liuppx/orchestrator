use super::*;
const STEPS: &[(&str, &str)] = &[
    ("0001_initial", include_str!("../sql/0001_initial.sql")),
    (
        "0002_task_leases",
        include_str!("../sql/0002_task_leases.sql"),
    ),
    (
        "0003_installed_owner",
        include_str!("../sql/0003_installed_owner.sql"),
    ),
    (
        "0004_owner_mirrors",
        include_str!("../sql/0004_owner_mirrors.sql"),
    ),
    (
        "0005_task_retry_schedule",
        include_str!("../sql/0005_task_retry_schedule.sql"),
    ),
    (
        "0006_identity_login_sessions",
        include_str!("../sql/0006_identity_login_sessions.sql"),
    ),
    (
        "0007_machine_hub_protocol",
        include_str!("../sql/0007_machine_hub_protocol.sql"),
    ),
    (
        "0008_hub_runtime_create",
        include_str!("../sql/0008_hub_runtime_create.sql"),
    ),
    (
        "0009_identity_session_username",
        include_str!("../sql/0009_identity_session_username.sql"),
    ),
    (
        "0010_instance_deployment_mode",
        include_str!("../sql/0010_instance_deployment_mode.sql"),
    ),
    (
        "0011_machine_observations",
        include_str!("../sql/0011_machine_observations.sql"),
    ),
    (
        "0012_machine_enrollment",
        include_str!("../sql/0012_machine_enrollment.sql"),
    ),
    (
        "0013_cron_reports",
        include_str!("../sql/0013_cron_reports.sql"),
    ),
    (
        "0014_machine_names",
        include_str!("../sql/0014_machine_names.sql"),
    ),
    (
        "0015_machine_profiles",
        include_str!("../sql/0015_machine_profiles.sql"),
    ),
    (
        "0016_hub_credential_rotation",
        include_str!("../sql/0016_hub_credential_rotation.sql"),
    ),
    (
        "0017_machine_task_runs",
        include_str!("../sql/0017_machine_task_runs.sql"),
    ),
    (
        "0018_machine_alerts",
        include_str!("../sql/0018_machine_alerts.sql"),
    ),
    (
        "0019_system_tasks",
        include_str!("../sql/0019_system_tasks.sql"),
    ),
    (
        "0020_machine_task_publications",
        include_str!("../sql/0020_machine_task_publications.sql"),
    ),
];
pub async fn migrate(app: &App) -> anyhow::Result<()> {
    let mut tx = app.pg()?.begin().await?;
    q("SELECT pg_advisory_xact_lock(763194454128)")
        .execute(&mut *tx)
        .await?;
    let exists: bool = scalar("SELECT to_regclass('alembic_version') IS NOT NULL")
        .fetch_one(&mut *tx)
        .await?;
    let skip = if exists {
        let rows: Vec<String> = scalar("SELECT version_num FROM alembic_version")
            .fetch_all(&mut *tx)
            .await?;
        anyhow::ensure!(rows.len() == 1, "invalid migration history");
        STEPS
            .iter()
            .position(|(id, _)| *id == rows[0])
            .ok_or_else(|| anyhow::anyhow!("unrecognized migration history"))?
            + 1
    } else {
        0
    };
    for (version, sql) in &STEPS[skip..] {
        sqlx::raw_sql(sql).execute(&mut *tx).await?;
        eprintln!("Applied {version}");
    }
    hubs::profiles::seed(&mut tx, &app.map("HUB_MACHINE_INITIAL_PROFILES")).await?;
    hubs::names::seed(&mut tx, &app.map("HUB_MACHINE_INITIAL_NAMES")).await?;
    tx.commit().await?;
    Ok(())
}
/// Remove explicitly requested service log bodies after the short display window.
/// Command records and their status remain available for audit.
pub async fn purge_service_log_results(app: &App) -> anyhow::Result<()> {
    let Some(pool) = &app.pool else {
        return Ok(());
    };
    let mut tx = pool.begin().await?;
    q("UPDATE machine_hub_events AS e
         SET payload=jsonb_set(e.payload, '{result}', 'null'::jsonb, true)
         FROM machine_hub_commands AS c
         WHERE e.hub_id=c.hub_id AND e.payload->>'command_id'=c.id
           AND c.operation='get_instance_logs'
           AND c.updated_at < now()-interval '24 hours'
           AND e.payload ? 'result'
           AND e.payload->'result' IS DISTINCT FROM 'null'::jsonb")
    .execute(&mut *tx)
    .await?;
    q("UPDATE machine_hub_commands
         SET result_json=jsonb_set(result_json, '{result}', 'null'::jsonb, true)
         WHERE operation='get_instance_logs'
           AND updated_at < now()-interval '24 hours'
           AND result_json ? 'result'
           AND result_json->'result' IS DISTINCT FROM 'null'::jsonb")
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}
pub(super) async fn ready(a: &App) -> Result<V> {
    if let Some(pool) = &a.pool {
        let version: String = scalar("SELECT version_num FROM alembic_version")
            .fetch_one(pool)
            .await
            .map_err(|_| err(503, "database unavailable or schema not migrated"))?;
        check(
            version == STEPS.last().unwrap().0,
            503,
            "schema not migrated",
        )?;
        Ok(json!({"ok":true,"storage":"database","schema_version":version}))
    } else {
        Ok(json!({"ok":true,"storage":"json"}))
    }
}
pub(super) fn lock(path: &Path) -> Result<fs::File> {
    let f = || -> std::io::Result<_> {
        fs::create_dir_all(path.parent().unwrap())?;
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path.with_extension("lock"))?;
        file.lock()?;
        Ok(file)
    };
    f().map_err(|_| err(503, "state lock unavailable"))
}
pub(super) use orchestrator_shared::state::{read, save};

#[derive(clap::Parser)]
struct Init {
    #[arg(long)]
    database_url: Option<String>,
}
#[derive(clap::Parser)]
struct Import {
    source: PathBuf,
    #[arg(long)]
    database_url: Option<String>,
    #[arg(long)]
    runtime_dir: Option<PathBuf>,
    #[arg(long)]
    instances_root: Option<PathBuf>,
}
pub(crate) fn override_url(a: &mut App, url: Option<String>) -> anyhow::Result<()> {
    if let Some(s) = url {
        a.pool = Some(PgPool::connect_lazy(&s.replacen(
            "postgresql+psycopg:",
            "postgresql:",
            1,
        ))?)
    }
    Ok(())
}
pub async fn init(mut a: App) -> anyhow::Result<()> {
    use clap::Parser;
    override_url(&mut a, Init::parse().database_url)?;
    migrate(&a).await
}
pub async fn import(mut a: App) -> anyhow::Result<()> {
    use clap::Parser;
    let args = Import::parse();
    override_url(&mut a, args.database_url)?;
    let dir = args
        .runtime_dir
        .unwrap_or_else(|| args.source.parent().unwrap().to_owned());
    let root = args
        .instances_root
        .unwrap_or_else(|| a.path("HUB_INSTANCES_ROOT", "runtime/instances"));
    let state = read(&args.source, V::Null)?;
    let project = read(&dir.join("project-agents/state.json"), json!({}))?;
    let challenges = read(&dir.join("auth/consumed_challenges.json"), json!({}))?;
    let items = state["instances"]
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("expected an instances map"))?;
    migrate(&a).await?;
    let mut tx = a.pg()?.begin().await?;
    let c = &mut *tx;
    q(
        "LOCK TABLE agent_instances, lifecycle_tasks, installed_agents, hook_events,
         consumed_challenges IN EXCLUSIVE MODE",
    )
    .execute(&mut *c)
    .await?;
    let occupied: bool = scalar(
        "SELECT EXISTS(SELECT 1 FROM agent_instances
         UNION ALL SELECT 1 FROM lifecycle_tasks
         UNION ALL SELECT 1 FROM installed_agents
         UNION ALL SELECT 1 FROM hook_events
         UNION ALL SELECT 1 FROM consumed_challenges)",
    )
    .fetch_one(&mut *c)
    .await?;
    anyhow::ensure!(!occupied, "import requires an empty control plane");
    let node = a.get("HUB_NODE_ID", "local");
    q(
        "INSERT INTO runtime_nodes(id, node_key, status, capacity, version, created_at,
         updated_at) VALUES($1, $1, 'offline', '{}', 1, now(), now())
         ON CONFLICT DO NOTHING",
    )
    .bind(node)
    .execute(&mut *c)
    .await?;
    let when = |v: &V| date(v).unwrap_or_else(|_| Utc::now());
    for (k, v) in items {
        anyhow::ensure!(valid_id(k) && v.is_object(), "invalid instance");
        let mut cfg = select(
            v,
            "model template profile root_dir logs_dir dingtalk_client_id dingtalk_client_secret_ref",
        );
        let secrets = a.path(
            "HUB_SECRET_STORE_DIR",
            dir.join("secrets").to_str().unwrap(),
        );
        if let Some(s) = v["dingtalk_client_secret"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            cfg["dingtalk_client_secret_ref"] =
                json!(orchestrator_shared::state::store_secret(&secrets, k, s)?)
        }
        let profile = format!("hub-{k}");
        let workspace = root.join(k).join("workspace");
        q(
            "INSERT INTO agent_instances(id, owner_id, node_id, runtime_type, profile_ref,
             workspace_ref, kind, name, port, desired_state, observed_state, revision,
             config_json, created_at, updated_at, deployment_mode, schedule_json) VALUES($1,
             $2, $3, 'openclaw', $4, $5, $6, $7, $8, $9, $10, 1, $11, $12, $13, $14, $15)",
        )
        .bind(k)
        .bind(v["owner_wallet"].as_str().unwrap_or("legacy"))
        .bind(node)
        .bind(v["profile"].as_str().unwrap_or(&profile))
        .bind(workspace.to_string_lossy().as_ref())
        .bind(v["kind"].as_str().unwrap_or("whatsapp"))
        .bind(v["name"].as_str().unwrap_or(k))
        .bind(v["port"].as_i64().map(i32::try_from).transpose()?)
        .bind(v["desired_state"].as_str().unwrap_or("stopped"))
        .bind(v["status"].as_str().unwrap_or("unknown"))
        .bind(&cfg)
        .bind(when(&v["created_at"]))
        .bind(when(&v["updated_at"]))
        .bind(v["deployment_mode"].as_str().unwrap_or("service"))
        .bind(v.get("schedule"))
        .execute(&mut *c)
        .await?;
        let refs = if cfg["dingtalk_client_secret_ref"].is_string() {
            json!({"dingtalk_client_secret":cfg["dingtalk_client_secret_ref"]})
        } else {
            json!({})
        };
        q("INSERT INTO instance_configs VALUES($1,1,$2,$3,now())")
            .bind(k)
            .bind(&cfg)
            .bind(refs)
            .execute(&mut *c)
            .await?;
    }
    let mut owners = HashMap::new();
    for t in list(&project["tasks"]) {
        let tid = text(&t["id"]);
        let owner = t["instance_id"].as_str().unwrap_or("project");
        owners.insert(tid, owner);
        let app = t["app_id"].as_str().unwrap_or(text(&t["agent_id"]));
        q(
            "INSERT INTO lifecycle_tasks(id, owner_id, instance_id, action, status, app_id,
             agent_id, version, payload, attempts, created_at, updated_at, idempotency_key)
             VALUES($1, $2, $2, $3, $4, $5, $6, $7, $8, 0, $9, $10, $11)",
        )
        .bind(tid)
        .bind(owner)
        .bind(text(&t["action"]))
        .bind(text(&t["status"]))
        .bind(app)
        .bind(t["agent_id"].as_str().unwrap_or(app))
        .bind(t["version"].as_str().unwrap_or("latest"))
        .bind(tasks::scrub(&t["payload"]))
        .bind(when(&t["created_at"]))
        .bind(when(&t["updated_at"]))
        .bind(t["idempotency_key"].as_str())
        .execute(&mut *c)
        .await?;
    }
    for (k, v) in project["installed"].as_object().into_iter().flatten() {
        let owner = v["owner_id"]
            .as_str()
            .or_else(|| owners.get(text(&v["task_id"])).copied())
            .unwrap_or("project");
        q(
            "INSERT INTO installed_agents(owner_id, app_id, agent_id, version, status,
             runtime, task_id, updated_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(owner)
        .bind(v["app_id"].as_str().unwrap_or(k))
        .bind(v["agent_id"].as_str().unwrap_or(k))
        .bind(v["version"].as_str().unwrap_or("latest"))
        .bind(text(&v["status"]))
        .bind(v["runtime"].as_str().unwrap_or("agent"))
        .bind(v["task_id"].as_str())
        .bind(when(&v["updated_at"]))
        .execute(&mut *c)
        .await?;
    }
    for v in list(&project["hooks"]) {
        q(
            "INSERT INTO hook_events(id, action, instance_id, payload, created_at) VALUES($1,
             $2, $3, $4, $5)",
        )
        .bind(v["id"].as_str().unwrap_or(&id()))
        .bind(text(&v["action"]))
        .bind(v["instance_id"].as_str().unwrap_or("project"))
        .bind(tasks::scrub(&v["payload"]))
        .bind(when(&v["created_at"]))
        .execute(&mut *c)
        .await?;
    }
    let mut count = 0;
    for (k, v) in challenges.as_object().into_iter().flatten() {
        if let Ok(end) = date(v)
            && end > Utc::now()
        {
            q("INSERT INTO consumed_challenges VALUES($1,$2,now())")
                .bind(k)
                .bind(end)
                .execute(&mut *c)
                .await?;
            count += 1
        }
    }
    tx.commit().await?;
    println!(
        "{}",
        json!({
            "instances": items.len(),
            "project_tasks": owners.len(),
            "project_hooks": list(&project["hooks"]).len(),
            "project_installed": project["installed"].as_object().map_or(0,|v|v.len()),
            "consumed_challenges": count
        })
    );
    Ok(())
}
