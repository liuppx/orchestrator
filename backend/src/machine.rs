//! Pull-only Machine Hub. A command is recorded before it may affect the host.
use super::*;
use anyhow::{Result as A, ensure};
use clap::Parser;
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use sqlx::{Connection, Row, SqliteConnection as Conn};
use std::{os::unix::fs::MetadataExt, process::Stdio, time::Duration as Wait};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};
mod discovery;
mod enrollment;
mod journal;
mod operations;
mod resources;
pub(crate) mod runtimes;
mod singleton;
use journal::{flush, meta, record, run_event, set};
#[derive(Parser)]
struct Args {
    #[arg(long, exclusive = true)]
    service_paths: bool,
    #[arg(long, exclusive = true)]
    check_release: bool,
    #[arg(long)]
    check: bool,
    #[arg(long)]
    once: bool,
    #[arg(long)]
    operations: Option<PathBuf>,
    #[arg(long)]
    simulate: bool,
    #[arg(long)]
    openclaw: bool,
    #[arg(long)]
    codex: bool,
    #[arg(long)]
    claude_code: bool,
    #[arg(long, exclusive = true)]
    migrate_openclaw_state: bool,
    /// Exchange a one-time code from stdin. Never supply the code as a CLI argument.
    #[arg(long, exclusive = true)]
    enroll: bool,
}
impl Args {
    fn configure(&mut self, app: &App) -> A<()> {
        if self.enroll || self.migrate_openclaw_state || self.simulate {
            ensure!(
                !self.simulate
                    || !(self.openclaw
                        || self.codex
                        || self.claude_code
                        || self.operations.is_some()),
                "simulation cannot be combined with production adapters"
            );
            return Ok(());
        }
        if self.operations.is_none() && !app.get("HUB_OPERATIONS_FILE", "").is_empty() {
            let path = PathBuf::from(app.get("HUB_OPERATIONS_FILE", ""));
            ensure!(path.is_absolute(), "HUB_OPERATIONS_FILE must be absolute");
            self.operations = Some(path);
        }
        for name in app
            .get("HUB_RUNTIME_ADAPTERS", "")
            .split(',')
            .map(str::trim)
        {
            match name {
                "" => (),
                "openclaw" => self.openclaw = true,
                "codex" => self.codex = true,
                "claude-code" => self.claude_code = true,
                _ => anyhow::bail!("unknown adapter in HUB_RUNTIME_ADAPTERS"),
            }
        }
        Ok(())
    }
}
struct Client {
    a: App,
    base: String,
    dir: PathBuf,
    db: PathBuf,
    credential: PathBuf,
    ops: Option<operations::Operations>,
    discovery: Option<Arc<discovery::Discovery>>,
    adapters: Vec<V>,
    sampler: std::sync::Mutex<resources::Sampler>,
}
fn private(path: &Path) -> A<()> {
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_file() && m.mode() & 0o077 == 0,
        "expected a private regular file (0600)"
    );
    Ok(())
}
fn reachable(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Wait::from_millis(250))
        .is_ok()
}
pub(crate) fn clean(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .envs(
            env::vars()
                .filter(|(k, _)| matches!(k.as_str(), "HOME" | "USER" | "LANG" | "TZ" | "PATH")),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    cmd
}
struct Group(Option<Pid>);
impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = killpg(pid, Signal::SIGKILL);
        }
    }
}
pub(crate) async fn process(mut cmd: Command, secs: u64) -> A<i32> {
    let mut child = cmd.process_group(0).kill_on_drop(true).spawn()?;
    let mut guard = Group(child.id().map(|pid| Pid::from_raw(pid as i32)));
    let status = match timeout(Wait::from_secs(secs), child.wait()).await {
        Ok(status) => status?,
        Err(_) => {
            if let Some(pid) = guard.0 {
                let _ = killpg(pid, Signal::SIGTERM);
            }
            sleep(Wait::from_millis(300)).await;
            anyhow::bail!("process deadline exceeded")
        }
    };
    guard.0 = None;
    Ok(status.code().unwrap_or(255))
}
fn success(s: &str) -> V {
    json!({"phase":"succeeded","observed_state":s,"progress_percent":100})
}
fn failed(s: &str) -> V {
    json!({"phase":"failed","observed_state":"error","error_code":s})
}
fn uncertain() -> V {
    json!({"phase":"unknown","error_code":"EXECUTION_UNCERTAIN","observed_state":"unknown"})
}
fn run_result(c: &V, start: DateTime<Utc>, code: i32, state: &str) -> V {
    let mut v = if code == 0 {
        success(state)
    } else {
        failed("TASK_FAILED")
    };
    v["result"] = json!({
        "kind": "instance_run",
        "run_id": c["operation_payload"]["run_id"],
        "state": v["phase"],
        "exit_code": code,
        "started_at": start,
        "finished_at": Utc::now()
    });
    v
}
fn latest(s: &V, anchor: DateTime<Utc>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if anchor >= now {
        return None;
    }
    let slot = if s["kind"] == "interval" {
        let step = s["seconds"].as_i64().filter(|n| *n >= 60)?;
        anchor + Duration::seconds((now - anchor).num_seconds() / step * step)
    } else {
        let tz = s["timezone"]
            .as_str()
            .unwrap_or("UTC")
            .parse::<chrono_tz::Tz>()
            .ok()?;
        text(&s["expr"])
            .parse::<croner::Cron>()
            .ok()?
            .find_previous_occurrence(&now.with_timezone(&tz), true)
            .ok()?
            .to_utc()
    };
    (slot > anchor).then_some(slot)
}
impl Client {
    fn token(&self) -> A<String> {
        private(&self.credential)?;
        let token = fs::read_to_string(&self.credential)?.trim().to_owned();
        ensure!(
            token.len() >= 32 && !token.contains(['\n', '\r']),
            "invalid credential"
        );
        Ok(token)
    }
    async fn request(&self, method: Method, path: &str, body: V) -> A<V> {
        let mut req = self
            .a
            .http
            .request(method, format!("{}/{path}", self.base))
            .timeout(Wait::from_secs(
                self.a
                    .num("HUB_CLIENT_REQUEST_TIMEOUT_SECONDS", 15)
                    .clamp(1, 25) as u64,
            ))
            .bearer_auth(self.token()?);
        if !body.is_null() {
            req = req.json(&body)
        }
        let resp = req.send().await?.error_for_status()?.json::<V>().await?;
        ensure!(
            resp["protocol_version"] == "1.0",
            "invalid protocol version"
        );
        Ok(resp)
    }
    async fn heartbeat(&self) -> A<()> {
        let host = sysinfo::System::host_name()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "local".into());
        let resources = self
            .sampler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot();
        self.request(
            Method::POST,
            "heartbeat",
            json!({
                "protocol_version": "1.0",
                "hostname": host,
                "operating_system": env::consts::OS,
                "architecture": env::consts::ARCH,
                "resources": resources,
                "hub_version": option_env!("ORCHESTRATOR_HUB_VERSION")
                    .unwrap_or_else(|| self.a.get("HUB_CLIENT_VERSION",env!("CARGO_PKG_VERSION"))),
                "adapters": self.adapters
            }),
        )
        .await?;
        Ok(())
    }
    fn operations(&self) -> A<&operations::Operations> {
        self.ops
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("operations adapter disabled"))
    }
    fn items(&self) -> A<Vec<V>> {
        let mut items = vec![];
        for ad in &self.adapters {
            let rt = text(&ad["runtime_type"]);
            if rt == hubs::OPS {
                if let Some(ops) = &self.ops {
                    items.extend(ops.items());
                }
            } else if rt == "simulated" {
                items.push(json!({
                    "runtime_type": rt,
                    "instance_id": "simulated-1",
                    "display_name": "Simulated Runtime",
                    "observed_state": db::read(&self.dir.join("simulated.json"),json!("stopped"))?,
                    "observed_at": Utc::now(),
                    "capabilities": ad["capabilities"]
                }));
            } else {
                items.extend(self.discover(rt)?);
            }
        }
        Ok(items)
    }
    async fn inventory(&self, db: &mut Conn) -> A<()> {
        let rev = meta(db, "inventory_revision").await?.parse::<i32>()? + 1;
        let mut items = self.items()?;
        if let Some(ops) = &self.ops {
            ops.probe(&mut items).await?;
        }
        if let Some(source) = &self.discovery {
            source.inventory(db, &mut items).await?;
        }
        let body = json!({"protocol_version":"1.0","revision":rev,"captured_at":Utc::now(),"instances":items});
        set(db, "inventory_revision", &rev.to_string()).await?;
        let ack = self.request(Method::PUT, "inventory", body).await?;
        ensure!(ack["accepted_revision"] == rev, "incorrect inventory ack");
        Ok(())
    }
    async fn renew(&self, c: &V) -> A<()> {
        let path = format!("commands/{}/lease", text(&c["command_id"]));
        let result = self
            .request(Method::POST, &path, json!({"attempt":c["attempt"]}))
            .await?;
        ensure!(
            result["command_id"] == c["command_id"]
                && result["attempt"] == c["attempt"]
                && date(&result["lease_expires_at"])? > Utc::now(),
            "invalid lease"
        );
        Ok(())
    }
    async fn execute(&self, db: &mut Conn, c: &V) -> A<V> {
        let rt = text(&c["runtime_type"]);
        let op = text(&c["operation"]);
        if !self
            .adapters
            .iter()
            .any(|v| v["runtime_type"] == rt && list(&v["capabilities"]).contains(&c["operation"]))
        {
            return Ok(failed("NOT_ALLOWED"));
        }
        if rt == hubs::OPS {
            if discovery::is_target(c) {
                return match &self.discovery {
                    Some(source) => source.execute(db, c).await,
                    None => Ok(failed("NOT_ALLOWED")),
                };
            }
            return self.operations()?.execute(c).await;
        }
        if rt == "simulated" {
            ensure!(c["target_instance_id"] == "simulated-1", "unknown instance");
            let path = self.dir.join("simulated.json");
            let mut state = db::read(&path, json!("stopped"))?;
            match op {
                "stop_instance" => state = json!("stopped"),
                "start_instance" | "restart_instance" => state = json!("running"),
                "run_instance_once" => return Ok(run_result(c, Utc::now(), 0, text(&state))),
                _ => {}
            }
            db::save(&path, &state)?;
            return Ok(success(text(&state)));
        }
        self.runtime_command(c).await
    }
    async fn guarded(&self, db: &mut Conn, c: &V) -> V {
        let future = self.execute(db, c);
        tokio::pin!(future);
        let manual = c["command_id"].is_string();
        let end = if manual {
            (date(&c["expires_at"]).unwrap_or_else(|_| Utc::now()) - Utc::now())
                .to_std()
                .unwrap_or_default()
        } else {
            Wait::from_secs(86400)
        };
        // Continue polling the subprocess and its deadline while the control
        // plane is slow. Heartbeat delivery must not extend a command lease.
        let maintain = async {
            loop {
                sleep(Wait::from_secs(15)).await;
                if manual && self.renew(c).await.is_err() {
                    return;
                }
                if matches!(
                    timeout(Wait::from_secs(5), self.heartbeat()).await,
                    Ok(Ok(()))
                ) {
                    self.mark_ready();
                }
            }
        };
        tokio::select! {
            biased;
            _ = sleep(end) => uncertain(),
            _ = maintain => uncertain(),
            result = &mut future => result.unwrap_or_else(|_| uncertain()),
        }
    }
    async fn command(&self, db: &mut Conn, c: &V) -> A<()> {
        catalog::schema("HubCommandV1", c)?;
        hubs::validate_command(c)?;
        self.renew(c).await?;
        if let Some(row) = q("SELECT * FROM hub_client_commands WHERE command_id=?")
            .bind(text(&c["command_id"]))
            .fetch_optional(&mut *db)
            .await?
        {
            let old: V = serde_json::from_str(row.get("payload_json"))?;
            ensure!(
                [
                    "target_instance_id",
                    "operation",
                    "desired_revision",
                    "runtime_type"
                ]
                .iter()
                .all(|k| old[k] == c[k]),
                "command conflict"
            );
            let status: &str = row.get("status");
            if status != "accepted" {
                let mut v: V = serde_json::from_str(row.get("result_json"))?;
                if status == "running" {
                    v = uncertain()
                } else {
                    v["phase"] = json!(status)
                }
                return record(db, c, v).await;
            }
        }
        if c["operation"] != "create_instance"
            && !discovery::is_target(c)
            && !self.items()?.iter().any(|item| {
                item["instance_id"] == c["target_instance_id"]
                    && item["runtime_type"] == c["runtime_type"]
                    && list(&item["capabilities"]).contains(&c["operation"])
            })
        {
            return record(
                db,
                c,
                json!({"phase":"rejected","error_code":"NOT_ALLOWED","observed_state":"unknown"}),
            )
            .await;
        }
        record(db, c, json!({"phase":"accepted"})).await?;
        flush(self, db).await?;
        self.renew(c).await?;
        record(db, c, json!({"phase":"running"})).await?;
        let outcome = if c["operation"] == "run_instance_once" {
            self.run_task(db, c).await?
        } else {
            self.guarded(db, c).await
        };
        record(db, c, outcome).await
    }
    async fn run_task(&self, db: &mut Conn, c: &V) -> A<V> {
        let p = &c["operation_payload"];
        let rid = text(&p["run_id"]);
        let key = text(&c["target_instance_id"]);
        let time = date(&p["scheduled_for"])?;
        let now = Utc::now();
        let n = q(
            "INSERT OR IGNORE INTO hub_client_runs(run_id, instance_id, runtime_type,
             scheduled_for, trigger, state, command_id, result_json, created_at, updated_at)
             VALUES(?, ?, ?, ?, ?, 'running', ?, '{}', ?, ?)",
        )
        .bind(rid)
        .bind(key)
        .bind(text(&c["runtime_type"]))
        .bind(time.to_rfc3339_opts(chrono::SecondsFormat::Micros, false))
        .bind(text(&p["trigger"]))
        .bind(c["command_id"].as_str())
        .bind(now)
        .bind(now)
        .execute(&mut *db)
        .await?;
        if n.rows_affected() == 0 {
            return Ok(uncertain());
        }
        run_event(db, rid, "running", &V::Null).await?;
        let result = self.guarded(db, c).await;
        let state = match text(&result["phase"]) {
            "rejected" => "failed",
            phase => phase,
        };
        run_event(db, rid, state, &result).await?;
        Ok(result)
    }
    async fn schedules(&self, db: &mut Conn) -> A<()> {
        for item in self.items()? {
            if item["deployment_mode"] != "scheduled"
                || !list(&item["capabilities"]).contains(&json!("run_instance_once"))
            {
                continue;
            }
            let key = text(&item["instance_id"]);
            let rt = text(&item["runtime_type"]);
            let since = if rt == hubs::OPS {
                self.operations()?.enabled(key)
            } else {
                self.enabled(rt, key)?
            };
            let Some(since) = since else { continue };
            let last: Option<String> = scalar(
                "SELECT max(scheduled_for) FROM hub_client_runs
                 WHERE instance_id=? AND trigger= 'schedule'",
            )
            .bind(key)
            .fetch_one(&mut *db)
            .await?;
            let anchor = last
                .and_then(|s| s.parse().ok())
                .unwrap_or(since)
                .max(since);
            if let Some(slot) = latest(&item["schedule"], anchor, Utc::now()) {
                let c = json!({
                    "target_instance_id": key,
                    "runtime_type": rt,
                    "operation": "run_instance_once",
                    "operation_payload": {"kind":"run_once","run_id":id(),"trigger":"schedule","scheduled_for":slot,"timeout_seconds":86400}
                });
                self.run_task(db, &c).await?;
            }
        }
        Ok(())
    }
    fn mark_ready(&self) {
        let marker = format!("{} {}\n", std::process::id(), Utc::now().timestamp());
        if let Err(e) = write_private(&self.dir.join("ready"), marker.as_bytes()) {
            eprintln!("Failed to record Hub readiness: {e}");
        }
    }
    async fn cycle(&self, db: &mut Conn) -> A<()> {
        self.heartbeat().await?;
        flush(self, db).await?;
        self.inventory(db).await?;
        let res = self
            .request(Method::GET, "commands?limit=1", V::Null)
            .await?;
        self.mark_ready();
        for c in list(&res["commands"]) {
            self.command(db, c).await?;
            flush(self, db).await?;
            self.inventory(db).await?;
        }
        self.schedules(db).await?;
        flush(self, db).await?;
        println!(
            "hub={} inventory_revision={} commands={} pending_events=0",
            self.a.get("HUB_ID", ""),
            meta(db, "inventory_revision").await?,
            list(&res["commands"]).len()
        );
        Ok(())
    }
}
pub async fn run(mut a: App) -> A<()> {
    let mut args = Args::parse();
    if args.check_release {
        a = App::check_release(true)?;
        args.check = true;
    }
    let hub = a.get("HUB_ID", "").to_owned();
    ensure!(valid_id(&hub), "HUB_ID is required");
    let dir = a
        .path("HUB_RUNTIME_DIR", "runtime")
        .join("hub-client")
        .join(&hub);
    if args.service_paths {
        println!("{}", dir.display());
        return Ok(());
    }
    args.configure(&a)?;
    let _server_lock = if args.check {
        None
    } else {
        Some(singleton::acquire()?)
    };
    let db = a.path(
        "HUB_CLIENT_STATE_DB",
        dir.join("state.sqlite3").to_str().unwrap(),
    );
    let credential = a.path(
        "HUB_CREDENTIAL_FILE",
        dir.join("credential").to_str().unwrap(),
    );
    let url = a.get("HUB_BACKEND_URL", "").trim_end_matches('/');
    let base = format!("{url}/api/v1/internal/hubs/{hub}");
    let ops = args
        .operations
        .as_deref()
        .map(|p| operations::Operations::load(p, &db))
        .transpose()?;
    let discovery = if args.simulate
        || args.enroll
        || args.migrate_openclaw_state
        || (a.get("HUB_DISCOVERY_ROOT", "").is_empty()
            && a.get("HUB_DISCOVERY_RULES", "").is_empty())
    {
        None
    } else {
        let source = discovery::Discovery::load(&a, ops.as_ref())?;
        source.enabled().then(|| Arc::new(source))
    };
    let mut client = Client {
        discovery,
        a,
        base,
        dir,
        db,
        credential,
        ops,
        adapters: vec![],
        sampler: Default::default(),
    };
    if args.migrate_openclaw_state {
        return client.migrate().await;
    }
    ensure!(
        secure_origin(&client.base),
        "use HTTPS or local loopback for HUB_BACKEND_URL"
    );
    ensure!(
        client.db.file_name() != Some(":memory:".as_ref()),
        "persistent database required"
    );
    if args.enroll {
        return client.enroll(&hub).await;
    }
    client.token()?;
    if client.db.exists() {
        private(&client.db)?
    }
    client.configure(&args).await?;
    if args.check {
        let adapters = client
            .adapters
            .iter()
            .map(|ad| text(&ad["runtime_type"]))
            .collect::<Vec<_>>();
        println!("Hub preflight passed: hub={hub} credential=readable adapters={adapters:?}");
        return Ok(());
    }
    let (_lock, mut db) = journal::open(&client.db, &hub).await?;
    loop {
        let res = tokio::select! {_=shutdown()=>break,r=client.cycle(&mut db)=>r};
        if args.once {
            return res;
        }
        if let Err(e) = res {
            eprintln!("Hub synchronization failed: {e}, retaining journal")
        }
        tokio::select! {_=shutdown()=>break,_=sleep(Wait::from_secs(5))=>{}}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn latest_only_after_anchor() {
        let start: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
        let s = json!({"kind":"interval","seconds":60});
        assert_eq!(latest(&s, start, start + Duration::seconds(59)), None);
        assert_eq!(
            latest(&s, start, start + Duration::seconds(659)),
            Some(start + Duration::minutes(10))
        );
        let s = json!({"kind":"cron","expr":"0 9 * * *","timezone":"Asia/Shanghai"});
        assert_eq!(
            latest(&s, start, start + Duration::hours(1)),
            Some(start + Duration::hours(1))
        );
    }
    #[test]
    fn manifests_reject_unapproved_or_writable_scripts() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        let script = root.join("script.sh");
        let manifest = root.join("ops.toml");
        let db = root.join("state.db");
        write_private(&script, b"exit 0").unwrap();
        let entry = format!(
            "[[tasks]]\nid='check'\nname='Check'\nscript='{}'\n",
            script.display()
        );
        for (config, valid) in [
            (entry.clone(), true),
            (format!("{entry}args=['bad']"), false),
            (format!("{entry}{entry}"), false),
            (entry.replace("check", "../check"), false),
            (
                format!("{entry}schedule={{kind='interval',seconds=30}}"),
                false,
            ),
        ] {
            write_private(&manifest, config.as_bytes()).unwrap();
            assert_eq!(operations::Operations::load(&manifest, &db).is_ok(), valid)
        }
        write_private(&manifest, entry.as_bytes()).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(operations::Operations::load(&manifest, &db).is_err());
        assert!(!db.exists());
    }
    #[tokio::test]
    async fn service_and_task_operations() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        let script = root.join("task.sh");
        let path = root.join("ops.toml");
        let db = root.join("state.db");
        write_private(&script, b"exit 0").unwrap();
        write_private(&root.join("scripts/starter.sh"), b"echo $1 >> actions").unwrap();
        write_private(&root.join("scripts/health-check.sh"), b"exit 0").unwrap();
        let config = format!(
            "[[services]]\nid='server'\nname='Server'\ndirectory='{}'\nactions=['start','stop']\nhealth_check=true\n[[tasks]]\nid='check'\nname='Check'\nscript='{}'\nschedule={{kind='interval',seconds=60}}",
            root.display(),
            script.display()
        );
        write_private(&path, config.as_bytes()).unwrap();
        let ops = operations::Operations::load(&path, &db).unwrap();
        for item in ops.items() {
            let key = text(&item["instance_id"]);
            assert!(!item.to_string().contains(root.to_str().unwrap()));
            let cmd = |op: &str| json!({"operation":op,"target_instance_id":key});
            assert_ne!(
                ops.execute(&cmd("delete_instance")).await.unwrap()["phase"],
                "succeeded"
            );
            assert_eq!(
                ops.execute(&cmd("start_instance")).await.unwrap()["phase"],
                "succeeded"
            );
            if item["workload_type"] == "task" {
                assert!(
                    operations::Operations::load(&path, &db)
                        .unwrap()
                        .enabled(key)
                        .is_some()
                )
            }
            assert_eq!(
                ops.execute(&cmd("stop_instance")).await.unwrap()["phase"],
                "succeeded"
            );
            assert!(ops.enabled(key).is_none())
        }
        assert_eq!(
            fs::read_to_string(root.join("actions")).unwrap(),
            "start\nstop\n"
        )
    }
    #[tokio::test]
    async fn journal_binds_hub_and_recovers_running_as_unknown() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.sqlite3");
        let (lock, mut db) = journal::open(&path, "hub").await.unwrap();
        assert!(journal::open(&path, "hub").await.is_err());
        q(
            "INSERT INTO hub_client_runs VALUES(?, 'sample', 'codex', ?, 'schedule',
             'running', NULL, '{}', ?, ?)",
        )
        .bind(id())
        .bind(Utc::now())
        .bind(Utc::now())
        .bind(Utc::now())
        .execute(&mut db)
        .await
        .unwrap();
        db.close().await.unwrap();
        drop(lock);
        assert!(journal::open(&path, "other").await.is_err());
        let (_lock, mut db) = journal::open(&path, "hub").await.unwrap();
        assert_eq!(
            scalar::<_, String>("SELECT state FROM hub_client_runs")
                .fetch_one(&mut db)
                .await
                .unwrap(),
            "unknown"
        );
        assert_eq!(meta(&mut db, "next_sequence").await.unwrap(), "2")
    }
}
