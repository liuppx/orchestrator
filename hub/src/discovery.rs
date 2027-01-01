//! Discover only known release links and exact, locally configured systemd units.
//! No user-supplied command, path or unit is accepted from the control plane.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

const PREFIX: &str = "discovered.";
const COMPONENTS: [&str; 4] = ["router", "node", "knowledge", "warehouse"];

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    unit: Option<String>,
    scope: Option<String>,
    port: Option<u16>,
    health_path: Option<String>,
    #[serde(default)]
    actions: Vec<String>,
}

pub(super) struct Discovery {
    rules: BTreeMap<String, Rule>,
    explicit: HashSet<String>,
    cron: Vec<cron::Rule>,
    root: Option<PathBuf>,
    local: reqwest::Client,
    #[cfg(test)]
    systemctl: Option<PathBuf>,
}

// The protocol carries fixed reasons only. Local paths and command output stay on this host.
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Failure {
    LinkUnavailable,
    InvalidRelease,
    ReleaseUntrusted,
    ScriptsUntrusted,
    LauncherUntrusted,
    InstallPending,
    UnitUnavailable,
}

struct Target {
    item: V,
    directory: Option<PathBuf>,
}

fn trusted(path: &Path, directory: bool) -> bool {
    path.symlink_metadata().is_ok_and(|m| {
        (if directory {
            m.is_dir()
        } else {
            m.is_file() && m.len() <= 1024 * 1024
        }) && m.mode() & 0o022 == 0
            && (m.uid() == 0 || m.uid() == nix::unistd::Uid::effective().as_raw())
    })
}

fn valid_unit(unit: &str) -> bool {
    unit.len() <= 128
        && unit != "orchestrator-machine-hub.service"
        && unit.strip_suffix(".service").is_some_and(|base| {
            base.as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                && !base.contains("..")
                && base
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
}

pub(super) fn is_target(command: &V) -> bool {
    command["runtime_type"] == protocol::OPS
        && text(&command["target_instance_id"]).starts_with(PREFIX)
}

impl Discovery {
    pub fn load(a: &Settings, ops: Option<&operations::Operations>) -> A<Self> {
        let root = match a.get("HUB_DISCOVERY_ROOT", "") {
            "" => None,
            dir => {
                let path = Path::new(dir);
                ensure!(
                    path.is_absolute() && trusted(path, true),
                    "unsafe HUB_DISCOVERY_ROOT"
                );
                Some(path.canonicalize()?)
            }
        };
        let rules: Vec<Rule> = serde_json::from_str(a.get("HUB_DISCOVERY_RULES", "[]"))?;
        ensure!(rules.len() <= 32, "too many discovery rules");
        let mut units = HashSet::new();
        let mut map = BTreeMap::new();
        for rule in rules {
            let id = &rule.id;
            ensure!(
                id.len() <= 48
                    && id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                    && id.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || b"_-".contains(&b)),
                "invalid discovery id"
            );
            ensure!(
                rule.port != Some(0)
                    && rule
                        .health_path
                        .as_ref()
                        .is_none_or(|p| rule.port.is_some() && operations::valid_health_path(p)),
                "invalid discovery probe"
            );
            for (i, act) in rule.actions.iter().enumerate() {
                ensure!(
                    matches!(act.as_str(), "start" | "stop" | "restart")
                        && !rule.actions[..i].contains(act),
                    "invalid discovery action"
                );
            }
            if let Some(unit) = &rule.unit {
                let scope = rule.scope.as_deref().unwrap_or("system");
                ensure!(
                    valid_unit(unit)
                        && matches!(scope, "user" | "system")
                        && units.insert((scope.to_owned(), unit.clone())),
                    "invalid or duplicate systemd unit"
                );
            } else {
                ensure!(
                    root.is_some() && rule.scope.is_none(),
                    "release discovery requires HUB_DISCOVERY_ROOT"
                );
            }
            ensure!(
                !ops.is_some_and(|ops| ops.contains(id, root.as_deref())),
                "discovery conflicts with manifest"
            );
            ensure!(
                map.insert(format!("{PREFIX}{id}"), rule).is_none(),
                "duplicate discovery id"
            );
        }
        let explicit = map.keys().cloned().collect();
        if let Some(dir) = &root {
            for id in COMPONENTS {
                if !ops.is_some_and(|ops| ops.contains(id, Some(dir))) {
                    map.entry(format!("{PREFIX}{id}")).or_insert_with(|| Rule {
                        id: id.into(),
                        ..Rule::default()
                    });
                }
            }
        }
        Ok(Self {
            rules: map,
            explicit,
            cron: cron::load(a.get("HUB_CRON_RULES", "[]"))?,
            root,
            local: operations::probe_client()?,
            #[cfg(test)]
            systemctl: None,
        })
    }

    pub fn enabled(&self) -> bool {
        !self.rules.is_empty() || !self.cron.is_empty()
    }

    pub fn cron_items(&self) -> impl Iterator<Item = V> + '_ {
        self.cron
            .iter()
            .map(|job| job.observe(Path::new("/etc/cron.d")))
    }

    // Pin the active release and its approved launcher. A symlink must never escape the root.
    fn release(&self, id: &str) -> Result<(PathBuf, String, String), Failure> {
        let root = self.root.as_ref().ok_or(Failure::LinkUnavailable)?;
        if !trusted(root, true) {
            return Err(Failure::ReleaseUntrusted);
        }
        let link = root.join(id);
        if !link.is_symlink() {
            return Err(Failure::LinkUnavailable);
        }
        let dir = link.canonicalize().map_err(|_| Failure::LinkUnavailable)?;
        let ver = operations::version(&dir).ok_or(Failure::InvalidRelease)?;
        if dir != root.join(format!("{id}-service-{ver}")) {
            return Err(Failure::InvalidRelease);
        }
        if !trusted(&dir, true) {
            return Err(Failure::ReleaseUntrusted);
        }
        if dir
            .join(".first-install-pending")
            .try_exists()
            .unwrap_or(true)
        {
            return Err(Failure::InstallPending);
        }
        let scripts = dir.join("scripts");
        if !trusted(&scripts, true) {
            return Err(Failure::ScriptsUntrusted);
        }
        let starter = scripts.join("starter.sh");
        if !trusted(&starter, false) {
            return Err(Failure::LauncherUntrusted);
        }
        let identity = digest(fs::read(starter).map_err(|_| Failure::LauncherUntrusted)?);
        Ok((dir, ver, identity))
    }

    fn ctl(&self, rule: &Rule, action: &str) -> Command {
        let program = Path::new("/usr/bin/systemctl");
        #[cfg(test)]
        let program = self.systemctl.as_deref().unwrap_or(program);
        let mut cmd = clean(program.to_str().unwrap());
        if rule.scope.as_deref() == Some("user") {
            cmd.arg("--user").env(
                "XDG_RUNTIME_DIR",
                format!("/run/user/{}", nix::unistd::Uid::effective()),
            );
        } else {
            cmd.arg("--system");
        }
        cmd.args(["--no-ask-password", "--no-pager", action]);
        if action == "show" {
            cmd.arg("--property=Id,LoadState,ActiveState,ActiveEnterTimestampMonotonic,NeedDaemonReload,InvocationID");
        }
        cmd.arg("--").arg(rule.unit.as_ref().unwrap());
        cmd
    }

    async fn unit_state(&self, rule: &Rule, item: &mut V) -> Option<&'static str> {
        let unit = rule.unit.as_ref()?;
        let output = timeout(
            Wait::from_secs(2),
            self.ctl(rule, "show")
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        if !output.status.success() || output.stdout.len() > 4096 {
            return None;
        }
        let props: HashMap<_, _> = std::str::from_utf8(&output.stdout)
            .ok()?
            .lines()
            .filter_map(|s| s.split_once('='))
            .collect();
        if props.get("Id") != Some(&unit.as_str())
            || props.get("LoadState") != Some(&"loaded")
            || props.get("NeedDaemonReload") != Some(&"no")
        {
            return None;
        }
        item["service_source"] = json!(if rule.scope.as_deref() == Some("user") {
            "systemd-user"
        } else {
            "systemd-system"
        });
        item["service_unit"] = json!(unit);
        let state = match *props.get("ActiveState")? {
            "active" => "running",
            "inactive" => "stopped",
            "failed" => "error",
            "activating" => "starting",
            _ => "busy",
        };
        if state == "running" {
            if let Some(us) = props
                .get("ActiveEnterTimestampMonotonic")
                .and_then(|t| t.parse::<u64>().ok())
                .filter(|v| *v > 0)
            {
                let now = nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).ok()?;
                item["uptime_seconds"] =
                    json!((now.tv_sec() as u64).saturating_sub(us / 1_000_000));
            }
            if let Some(invocation) = props.get("InvocationID") {
                item["service_generation"] = json!(digest(invocation));
            }
        }
        Some(state)
    }

    async fn observe(&self, key: &str, rule: &Rule, approved: &str) -> Result<Target, Failure> {
        let mut item = json!({"runtime_type":protocol::OPS,"instance_id":key,"workload_type":"service",
            "deployment_mode":"service","display_name":rule.id,"port":rule.port,
            "probe":if rule.health_path.is_some(){"http"}else if rule.port.is_some(){"tcp"}else{"none"}});
        let (directory, mut state, identity) = if rule.unit.is_some() {
            let state = self
                .unit_state(rule, &mut item)
                .await
                .ok_or(Failure::UnitUnavailable)?;
            (None, state, String::new())
        } else {
            let (dir, version, hash) = self.release(&rule.id)?;
            item["service_source"] = json!("release");
            item["runtime_version"] = json!(version);
            (Some(dir), "unknown", hash)
        };
        if let Some(port) = rule.port
            && (directory.is_some() || state == "running")
        {
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            let up = timeout(Wait::from_millis(250), tokio::net::TcpStream::connect(addr))
                .await
                .is_ok_and(|v| v.is_ok());
            state = if !up {
                if directory.is_some() {
                    "stopped"
                } else {
                    "degraded"
                }
            } else if let Some(path) = &rule.health_path
                && !operations::http_ready(&self.local, port, path).await
            {
                "degraded"
            } else {
                "running"
            };
        }
        let fingerprint = digest(
            serde_json::to_vec(&(rule, &directory, identity))
                .map_err(|_| Failure::InvalidRelease)?,
        );
        let managed = approved == fingerprint;
        let allowed: Vec<_> = rule
            .actions
            .iter()
            .map(|a| format!("{a}_instance"))
            .collect();
        let mut caps = vec![];
        if managed {
            if !matches!(state, "busy" | "starting") {
                caps.extend(allowed.clone());
            }
            caps.push("unmanage_service".to_owned());
        } else {
            caps.push("adopt_service".to_owned());
        }
        item["service_fingerprint"] = json!(fingerprint);
        item["management"] = json!(if managed { "managed" } else { "candidate" });
        item["permitted_actions"] = json!(allowed);
        item["observed_state"] = json!(state);
        item["observed_at"] = json!(Utc::now());
        item["capabilities"] = json!(caps);
        Ok(Target { item, directory })
    }

    pub async fn inventory(self: &Arc<Self>, db: &mut Conn, items: &mut Vec<V>) -> A<Vec<V>> {
        let mut issues = Vec::new();
        let approved: HashMap<String, String> = sqlx::query_as::<_, (String, String)>(
            "SELECT key,value FROM hub_client_meta WHERE key LIKE 'discovered.%'",
        )
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .collect();
        let entries: Vec<_> = self.rules.iter().collect();
        for chunk in entries.chunks(8) {
            let mut jobs = tokio::task::JoinSet::new();
            for &(key, rule) in chunk {
                let approved = approved.get(key).cloned().unwrap_or_default();
                let rule = rule.clone();
                let key = key.clone();
                let discovery = Arc::clone(self);
                jobs.spawn(async move {
                    let result = discovery.observe(&key, &rule, &approved).await;
                    (key, result)
                });
            }
            let mut found = Vec::new();
            while let Some(job) = jobs.join_next().await {
                let (key, result) = job?;
                match result {
                    Err(reason) => {
                        // Missing optional components are normal on most hosts.
                        if self.explicit.contains(&key) {
                            issues
                                .push(json!({"service_id": self.rules[&key].id, "reason":reason}));
                        }
                    }
                    Ok(target) => {
                        // A changed rule or release invalidates prior consent, even if rolled back.
                        if target.item["management"] == "candidate"
                            && approved.get(&key).is_some_and(|old| !old.is_empty())
                        {
                            set(db, &key, "").await?;
                        }
                        found.push(target.item);
                    }
                }
            }
            found.sort_by(|a, b| text(&a["instance_id"]).cmp(text(&b["instance_id"])));
            items.extend(found);
        }
        issues.sort_by(|a, b| text(&a["service_id"]).cmp(text(&b["service_id"])));
        Ok(issues)
    }

    pub async fn execute(&self, db: &mut Conn, c: &V) -> A<V> {
        let key = text(&c["target_instance_id"]);
        let op = text(&c["operation"]);
        let Some(rule) = self.rules.get(key) else {
            return Ok(failed("NOT_ALLOWED"));
        };
        let approval = meta(db, key).await?;
        let stale =
            || json!({"phase":"rejected","error_code":"STALE_TARGET","observed_state":"unknown"});
        let Ok(target) = self.observe(key, rule, &approval).await else {
            return Ok(stale());
        };
        let item = &target.item;
        if c["target_revision"] != protocol::target_revision(item)
            || !list(&item["capabilities"]).contains(&c["operation"])
        {
            return Ok(stale());
        }
        if matches!(op, "adopt_service" | "unmanage_service") {
            let value = if op == "adopt_service" {
                text(&item["service_fingerprint"])
            } else {
                ""
            };
            set(db, key, value).await?;
            return Ok(success(text(&item["observed_state"])));
        }
        let action = match op {
            "start_instance" => "start",
            "stop_instance" => "stop",
            "restart_instance" => "restart",
            _ => return Ok(failed("NOT_ALLOWED")),
        };
        let code = if let Some(dir) = &target.directory {
            operations::script(&dir.join("scripts/starter.sh"), &[action], dir, 300).await?
        } else {
            process(self.ctl(rule, action), 120).await?
        };
        if code != 0 {
            return Ok(failed(if target.directory.is_some() {
                "STARTER_FAILED"
            } else {
                "SYSTEMD_FAILED"
            }));
        }
        let Ok(after) = self.observe(key, rule, &approval).await else {
            return Ok(uncertain());
        };
        if after.item["service_fingerprint"] != approval {
            return Ok(uncertain());
        }
        let state = text(&after.item["observed_state"]);
        if state != "unknown"
            && state
                != if action == "stop" {
                    "stopped"
                } else {
                    "running"
                }
        {
            return Ok(failed("SERVICE_STATE_MISMATCH"));
        }
        Ok(success(state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn app(root: &Path, rules: V) -> Settings {
        Settings::new(
            HashMap::from([
                (
                    "HUB_DISCOVERY_ROOT".into(),
                    root.to_string_lossy().to_string(),
                ),
                ("HUB_DISCOVERY_RULES".into(), rules.to_string()),
            ]),
            root.into(),
        )
        .unwrap()
    }

    #[test]
    fn only_named_safe_targets_and_actions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        for name in [
            "*.service",
            "foo@.service",
            "--all.service",
            "foo.timer",
            "../a.service",
            "orchestrator-machine-hub.service",
        ] {
            assert!(Discovery::load(&app(root, json!([{"id":"job","unit":name}])), None).is_err());
        }
        for rules in [
            json!([{"id":"db","actions":["enable"]}]),
            json!([{"id":"db","unit":"ok.service"},{"id":"db2","unit":"ok.service"}]),
            json!([{"id":"db","health_path":"/ready"}]),
            json!([{"id":"other","scope":"system"}]),
            json!([{"id":"db","command":"status"}]),
        ] {
            assert!(Discovery::load(&app(root, rules), None).is_err());
        }
        let source = Discovery::load(&app(root, json!([])), None).unwrap();
        let dir = root.join("router-service-v1");
        write_private(&dir.join("scripts/starter.sh"), b"exit 0").unwrap();
        symlink(&dir, root.join("router")).unwrap();
        assert!(source.release("router").is_ok());
        symlink(&dir, root.join("node")).unwrap();
        assert_eq!(source.release("node"), Err(Failure::InvalidRelease));
        let manifest = root.join("ops.toml");
        write_private(
            &manifest,
            format!(
                "[[services]]\nid='gateway'\nname='API'\ndirectory='{}'",
                dir.display()
            )
            .as_bytes(),
        )
        .unwrap();
        let ops = operations::Operations::load(&manifest, &root.join("state")).unwrap();
        assert!(
            !Discovery::load(&app(root, json!([])), Some(&ops))
                .unwrap()
                .rules
                .contains_key("discovered.router")
        );
        fs::set_permissions(
            dir.join("scripts/starter.sh"),
            fs::Permissions::from_mode(0o666),
        )
        .unwrap();
        assert_eq!(source.release("router"), Err(Failure::LauncherUntrusted));
    }

    #[tokio::test]
    async fn systemd_pins_unit_scope_generation_and_rechecks_final_state() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        let mut source=Discovery::load(&app(root,json!([{"id":"api","unit":"gateway.service","scope":"user","actions":["start","stop"]}])),None).unwrap();
        let ctl = root.join("systemctl");
        write_private(
            &ctl,
            br#"#!/bin/sh
cd "$(dirname "$0")" || exit 3
test "$1 $2 $3" = "--user --no-ask-password --no-pager" || exit 4
case $4 in
 show) test "$6 $7" = "-- gateway.service" || exit 5
       echo Id=gateway.service
       echo LoadState=loaded
       echo NeedDaemonReload=no
       if [ -e running ]; then
         echo ActiveState=active
         echo ActiveEnterTimestampMonotonic=1000000
         echo InvocationID="$(cat running)"
       else echo ActiveState=inactive; fi ;;
 start) test "$5 $6" = "-- gateway.service" || exit 6; echo one > running ;;
 stop) rm running ;;
 *) exit 7 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&ctl, fs::Permissions::from_mode(0o700)).unwrap();
        source.systemctl = Some(ctl);
        let source = Arc::new(source);
        let (_guard, mut db) = journal::open(&root.join("state"), "one").await.unwrap();
        let command = |item: &V, op: &str| json!({"target_instance_id":item["instance_id"],"operation":op,"target_revision":protocol::target_revision(item)});
        let mut items = vec![];
        source.inventory(&mut db, &mut items).await.unwrap();
        let item = &items[0];
        assert_eq!(item["observed_state"], "stopped");
        assert_eq!(item["service_source"], "systemd-user");
        assert_eq!(
            source
                .execute(&mut db, &command(item, "start_instance"))
                .await
                .unwrap()["phase"],
            "rejected"
        );
        assert_eq!(
            source
                .execute(&mut db, &command(item, "adopt_service"))
                .await
                .unwrap()["phase"],
            "succeeded"
        );
        assert!(!root.join("running").exists());
        items.clear();
        source.inventory(&mut db, &mut items).await.unwrap();
        assert_eq!(
            source
                .execute(&mut db, &command(&items[0], "start_instance"))
                .await
                .unwrap()["phase"],
            "succeeded"
        );
        items.clear();
        source.inventory(&mut db, &mut items).await.unwrap();
        assert!(items[0]["uptime_seconds"].is_number());
        let stop = command(&items[0], "stop_instance");
        fs::write(root.join("running"), "two").unwrap();
        assert_eq!(
            source.execute(&mut db, &stop).await.unwrap()["error_code"],
            "STALE_TARGET"
        );
        assert!(root.join("running").exists());
        items.clear();
        source.inventory(&mut db, &mut items).await.unwrap();
        assert_eq!(
            source
                .execute(&mut db, &command(&items[0], "stop_instance"))
                .await
                .unwrap()["phase"],
            "succeeded"
        );
        assert!(!root.join("running").exists());
    }
}
