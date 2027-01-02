use super::*;
use protocol::OPS;
mod publications;
use publications::Template;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const SERVICE_LOG_MAX_BYTES: usize = 16 * 1024;
const SERVICE_LOG_MAX_LINES: u64 = 200;
const SERVICE_LOG_MAX_LINE_BYTES: usize = 2048;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(default)]
    services: Vec<Service>,
    #[serde(default)]
    tasks: Vec<Task>,
    #[serde(default)]
    task_templates: Vec<Template>,
}
fn timeout() -> u64 {
    300
}
fn is_false(value: &bool) -> bool {
    !value
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    id: String,
    name: String,
    #[serde(default = "timeout")]
    timeout_seconds: u64,
    directory: PathBuf,
    port: Option<u16>,
    // An omitted probe must preserve existing manifest hashes and schedule IDs.
    #[serde(skip_serializing_if = "Option::is_none")]
    health_path: Option<String>,
    #[serde(default)]
    actions: Vec<String>,
    #[serde(default)]
    health_check: bool,
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    diagnose: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    log_unit: Option<String>,
    deploy_script: Option<PathBuf>,
    deploy_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gateway_release: Option<GatewayRelease>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GatewayRelease {
    manifest: PathBuf,
    manifest_sha256: String,
    gateway_env: PathBuf,
}
impl GatewayRelease {
    async fn deploy(&self, service: &Service, from: &str) -> A<i32> {
        let binary = env::current_exe()?.with_file_name("orchestrator-release");
        ensure!(approved(&binary), "missing or writable release tool");
        let mut cmd = clean(binary.to_str().unwrap());
        cmd.args(["--module", "router", "--from", from, "--version"])
            .arg(service.deploy_version.as_ref().unwrap())
            .arg("--root")
            .arg(service.directory.parent().unwrap())
            .arg("--manifest")
            .arg(&self.manifest)
            .arg("--manifest-sha256")
            .arg(&self.manifest_sha256)
            .arg("--gateway-env")
            .arg(&self.gateway_env);
        process(cmd, service.timeout_seconds).await
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    id: String,
    name: String,
    #[serde(default = "timeout")]
    timeout_seconds: u64,
    script: PathBuf,
    schedule: Option<Schedule>,
    #[serde(skip)]
    revision: Option<u64>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Schedule {
    kind: String,
    expr: Option<String>,
    seconds: Option<u64>,
    timezone: Option<String>,
}

enum Entry {
    Service(Service),
    Task(Task),
}
pub(super) struct Operations {
    items: BTreeMap<String, Entry>,
    templates: BTreeMap<String, Template>,
    markers: PathBuf,
    local: reqwest::Client,
    journalctl: PathBuf,
}
fn valid_key(key: &str) -> bool {
    key.len() <= 48
        && key.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && key
            .bytes()
            .all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || b"_-".contains(&x))
}
fn approved(p: &Path) -> bool {
    p.is_absolute()
        && p.metadata()
            .is_ok_and(|m| m.is_file() && m.mode() & 0o022 == 0)
}
pub(super) fn version(path: &Path) -> Option<String> {
    let name = path.canonicalize().ok()?;
    let ver = name.file_name()?.to_str()?.rsplit_once("-service-")?.1;
    valid_version(ver).then(|| ver.to_owned())
}
fn valid_version(s: &str) -> bool {
    s.starts_with('v')
        && s.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
        && s.len() <= 128
        && s.bytes()
            .all(|x| x.is_ascii_alphanumeric() || b".+_-".contains(&x))
}
pub(super) fn valid_health_path(path: &str) -> bool {
    path.len() <= 128
        && path.starts_with('/')
        && !path.contains("//")
        && !path.split('/').any(|s| s == "." || s == "..")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
}
fn valid_service_unit(unit: &str) -> bool {
    unit.len() <= 128
        && unit.ends_with(".service")
        && unit
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._@-".contains(&b))
}
fn sensitive_log_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "authorization",
        "proxy-authorization",
        "cookie",
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "api-key",
        "apikey",
        "client_key",
        "private_key",
        "private key",
        "credential",
        "access_key",
        "refresh_token",
        "bearer ",
        "basic ",
        "ghp_",
        "github_pat_",
        "sk_live_",
        "sk-",
        "xoxb-",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
        || (lower.contains("-----begin") && lower.contains("private key"))
        || (line.contains("://") && line.contains('@'))
}
fn safe_service_logs(raw: &[u8], truncated: bool) -> (String, bool, usize) {
    let source = String::from_utf8_lossy(raw);
    let mut output = String::with_capacity(raw.len().min(SERVICE_LOG_MAX_BYTES));
    let mut was_truncated = truncated;
    let mut count = 0;
    for line in source.lines() {
        if count >= SERVICE_LOG_MAX_LINES as usize {
            was_truncated = true;
            break;
        }
        let safe = if line.len() > SERVICE_LOG_MAX_LINE_BYTES {
            "[oversized log line redacted]"
        } else if sensitive_log_line(line) {
            "[sensitive log line redacted]"
        } else {
            line
        };
        let extra = safe.len() + usize::from(!output.is_empty());
        if output.len() + extra > SERVICE_LOG_MAX_BYTES {
            was_truncated = true;
            break;
        }
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(safe);
        count += 1;
    }
    (output, was_truncated, count)
}
pub(super) async fn http_ready(local: &reqwest::Client, port: u16, path: &str) -> bool {
    local
        .get(format!("http://127.0.0.1:{port}{path}"))
        .send()
        .await
        .is_ok_and(|response| response.status().is_success())
}
fn state(s: &Service) -> &'static str {
    if !s.directory.is_dir() {
        "not_installed"
    } else if s.directory.join(".first-install-pending").exists() {
        "degraded"
    } else if let Some(p) = s.port {
        if reachable(p) { "running" } else { "stopped" }
    } else {
        "unknown"
    }
}
pub(super) fn probe_client() -> A<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Wait::from_secs(1))
        .build()?)
}
impl Operations {
    pub fn contains(&self, id: &str, root: Option<&Path>) -> bool {
        self.templates.contains_key(id)
            || self.items.values().any(|entry| match entry {
                Entry::Service(s) => {
                    s.id == id
                        || root.is_some_and(|r| {
                            let link = r.join(id);
                            s.directory == link
                                || link.canonicalize().is_ok_and(|dir| {
                                    s.directory.canonicalize().is_ok_and(|p| p == dir)
                                })
                        })
                }
                Entry::Task(t) => t.id == id,
            })
    }
    pub fn load(path: &Path, db: &Path) -> A<Self> {
        ensure!(
            approved(path) && path.parent().unwrap().metadata()?.mode() & 0o022 == 0,
            "unsafe manifest or parent directory"
        );
        let cfg: Manifest = toml::from_str(&fs::read_to_string(path)?)?;
        ensure!(
            cfg.tasks.len() + cfg.task_templates.len() <= 128 && cfg.services.len() <= 128,
            "too many workloads"
        );
        let mut items = BTreeMap::new();
        let mut scripts = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        let digest_pattern = regex::Regex::new("^[a-f0-9]{64}$")?;
        let version_pattern = regex::Regex::new(r"^v[0-9]+\.[0-9]+\.[0-9]+-[a-f0-9]{7}$")?;
        for item in cfg
            .services
            .into_iter()
            .map(Entry::Service)
            .chain(cfg.tasks.into_iter().map(Entry::Task))
        {
            let (key, name, secs, body) = match &item {
                Entry::Service(s) => {
                    ensure!(
                        s.directory.is_absolute() && s.port != Some(0),
                        "invalid service path or port"
                    );
                    if let Some(path) = &s.health_path {
                        ensure!(
                            s.port.is_some() && valid_health_path(path),
                            "health_path requires a local port and an absolute HTTP path"
                        );
                    }
                    for (i, x) in s.actions.iter().enumerate() {
                        ensure!(
                            matches!(x.as_str(), "start" | "stop" | "restart")
                                && !s.actions[..i].contains(x),
                            "invalid action"
                        )
                    }
                    ensure!(
                        s.log_unit.as_deref().is_none_or(valid_service_unit),
                        "invalid service journal unit"
                    );
                    ensure!(
                        !s.diagnose || s.port.is_some() || s.log_unit.is_some(),
                        "diagnostics require a configured port or journal unit"
                    );
                    if let Some(g) = &s.gateway_release {
                        ensure!(
                            s.id == "router"
                                && s.directory.file_name() == Some("router".as_ref())
                                && s.directory.is_symlink()
                                && s.directory.is_dir()
                                && s.actions.is_empty()
                                && s.health_check
                                && s.deploy_script.is_none()
                                && approved(&g.manifest)
                                && g.gateway_env.is_absolute()
                                && digest_pattern.is_match(&g.manifest_sha256)
                                && version_pattern
                                    .is_match(s.deploy_version.as_deref().unwrap_or("")),
                            "invalid Router Gateway release policy"
                        );
                        private(&g.gateway_env)?;
                    } else if let Some(p) = &s.deploy_script {
                        ensure!(
                            approved(p)
                                && s.health_check
                                && s.deploy_version.as_deref().is_some_and(valid_version),
                            "deployment requires safe script, version and health check"
                        )
                    } else {
                        ensure!(
                            s.directory.is_dir() && s.deploy_version.is_none(),
                            "service directory missing"
                        )
                    }
                    for (name, enabled) in [
                        ("starter.sh", !s.actions.is_empty()),
                        ("health-check.sh", s.health_check),
                    ] {
                        let p = s.directory.join("scripts").join(name);
                        ensure!(
                            !enabled || approved(&p) || !p.exists() && s.deploy_script.is_some(),
                            "missing or writable service script"
                        )
                    }
                    (&s.id, &s.name, s.timeout_seconds, serde_json::to_vec(s)?)
                }
                Entry::Task(t) => {
                    ensure!(approved(&t.script), "invalid task script");
                    let meta = t.script.metadata()?;
                    scripts.insert((meta.dev(), meta.ino()));
                    if let Some(x) = &t.schedule {
                        protocol::schedule(&json!(x))?
                    }
                    (&t.id, &t.name, t.timeout_seconds, serde_json::to_vec(t)?)
                }
            };
            ensure!(
                names.insert(key.clone()) && valid_key(key),
                "invalid or duplicate workload"
            );
            ensure!(
                (1..=900).contains(&secs) && (1..=128).contains(&name.chars().count()),
                "invalid name or timeout"
            );
            items.insert(format!("ops.{key}.{}", &digest(body)[..16]), item);
        }
        let mut templates = BTreeMap::new();
        for template in cfg.task_templates {
            let t = template.load(&mut names, &mut scripts)?;
            templates.insert(t.id.clone(), t);
        }
        Ok(Self {
            templates,
            local: probe_client()?,
            items,
            journalctl: PathBuf::from("/usr/bin/journalctl"),
            markers: db.with_file_name(format!(
                "{}.schedules",
                db.file_name().unwrap().to_string_lossy()
            )),
        })
    }
    pub fn enabled(&self, key: &str) -> Option<DateTime<Utc>> {
        fs::read_to_string(self.marker(key))
            .ok()?
            .trim()
            .parse()
            .ok()
    }
    fn describe(&self, key: &str, item: &Entry) -> V {
        let mut v = json!({"instance_id":key,"runtime_type":OPS,"observed_at":Utc::now()});
        let mut caps = vec![];
        match item {
            Entry::Service(s) => {
                let ver = version(&s.directory);
                v["display_name"] = json!(s.name);
                v["workload_type"] = json!("service");
                v["deployment_mode"] = json!("service");
                v["port"] = json!(s.port);
                v["probe"] = json!(if s.health_path.is_some() {
                    "http"
                } else if s.port.is_some() {
                    "tcp"
                } else {
                    "none"
                });
                v["runtime_version"] = json!(ver);
                v["deploy_version"] = json!(s.deploy_version);
                v["observed_state"] = json!(state(s));
                if approved(&s.directory.join("scripts/starter.sh")) {
                    caps.extend(s.actions.iter().map(|a| format!("{a}_instance")))
                }
                if s.health_check && approved(&s.directory.join("scripts/health-check.sh")) {
                    caps.push("inspect_instance".into());
                    if (s.deploy_script.as_deref().is_some_and(approved)
                        || (s.gateway_release.is_some() && ver.is_some()))
                        && ver != s.deploy_version
                    {
                        caps.push("deploy_instance".into())
                    }
                }
                if s.diagnose {
                    caps.push("diagnose_instance".into())
                }
                if s.log_unit.is_some() && approved(&self.journalctl) {
                    caps.push("get_instance_logs".into())
                }
            }
            Entry::Task(t) => {
                let enabled = self.enabled(key).is_some();
                if let Some(revision) = t.revision {
                    v["task_revision"] = json!(revision);
                }
                let valid = if t.revision.is_some() {
                    self.templates[&t.id].verified().is_ok()
                } else {
                    approved(&t.script)
                };
                v["display_name"] = json!(t.name);
                v["workload_type"] = json!("task");
                if valid {
                    caps.push("run_instance_once".into())
                }
                if t.schedule.is_some() {
                    v["deployment_mode"] = json!("scheduled");
                    v["schedule"] = json!(t.schedule);
                    if enabled {
                        caps.push("stop_instance".into())
                    } else if valid {
                        caps.push("start_instance".into())
                    }
                }
                v["observed_state"] = json!(if !valid {
                    "not_installed"
                } else if enabled {
                    "running"
                } else {
                    "stopped"
                });
            }
        }
        v["capabilities"] = json!(caps);
        v
    }
    pub fn items(&self) -> Vec<V> {
        self.items
            .iter()
            .map(|(k, v)| self.describe(k, v))
            .collect()
    }
    // Inventory probes are read-only and independent of command-triggered health scripts.
    // Limit concurrency even when a whole machine is unhealthy.
    pub async fn probe(&self, items: &mut [V]) -> A<()> {
        for batch in items.chunks_mut(16) {
            let mut probes = tokio::task::JoinSet::new();
            for (index, item) in batch.iter().enumerate() {
                if item["runtime_type"] != OPS
                    || item["probe"] != "http"
                    || item["observed_state"] != "running"
                {
                    continue;
                }
                if let Some(Entry::Service(service)) = self.items.get(text(&item["instance_id"]))
                    && let (Some(port), Some(path)) = (service.port, service.health_path.clone())
                {
                    let local = self.local.clone();
                    probes.spawn(async move {
                        (index, http_ready(&local, port, &path).await, Utc::now())
                    });
                }
            }
            while let Some(result) = probes.join_next().await {
                let (index, ready, at) = result?;
                batch[index]["observed_at"] = json!(at);
                if !ready {
                    batch[index]["observed_state"] = json!("degraded");
                }
            }
        }
        Ok(())
    }
    pub async fn execute(&self, c: &V) -> A<V> {
        let key = text(&c["target_instance_id"]);
        let op = text(&c["operation"]);
        let Some(item) = self.items.get(key) else {
            return Ok(failed("NOT_ALLOWED"));
        };
        let mut current = self.describe(key, item);
        if !list(&current["capabilities"]).contains(&c["operation"]) {
            return Ok(failed("NOT_ALLOWED"));
        }
        if let Some(revision) = c["target_revision"].as_str() {
            self.probe(std::slice::from_mut(&mut current)).await?;
            if protocol::target_revision(&current) != revision {
                return Ok(
                    json!({"phase":"rejected","error_code":"STALE_TARGET","observed_state":"unknown"}),
                );
            }
        }
        match item {
            Entry::Task(t) => {
                let marker = self.marker(key);
                if op == "run_instance_once" {
                    let start = Utc::now();
                    let result = self
                        .run_script(
                            t,
                            t.timeout_seconds.min(
                                c["operation_payload"]["timeout_seconds"]
                                    .as_u64()
                                    .unwrap_or(900),
                            ),
                        )
                        .await;
                    let code = match result {
                        Ok(code) => code,
                        Err(e) if e.is::<orchestrator_shared::process::DeadlineExceeded>() => {
                            return Ok(failed("TASK_TIMEOUT"));
                        }
                        Err(e) => return Err(e),
                    };
                    return Ok(run_result(
                        c,
                        start,
                        code,
                        text(&self.describe(key, item)["observed_state"]),
                    ));
                } else if op == "start_instance" {
                    write_private(&marker, Utc::now().to_rfc3339().as_bytes())?
                } else {
                    fs::remove_file(marker)?
                }
            }
            Entry::Service(s) => {
                if op == "get_instance_logs" {
                    return Ok(self.service_logs(s, c).await);
                }
                if op == "diagnose_instance" {
                    return Ok(self.diagnose_service(s).await);
                }
                let dir = &s.directory;
                if op == "deploy_instance" {
                    if let Some(g) = &s.gateway_release {
                        let from = text(&current["runtime_version"]);
                        match g.deploy(s, from).await? {
                            0 => (),
                            20 => return Ok(failed("DEPLOY_ROLLED_BACK")),
                            21 => return Ok(failed("DEPLOY_RECOVERY_FAILED")),
                            _ => return Ok(failed("DEPLOY_FAILED")),
                        }
                    } else {
                        let file = s.deploy_script.as_ref().unwrap();
                        if script(
                            file,
                            &[s.deploy_version.as_deref().unwrap()],
                            file.parent().unwrap(),
                            s.timeout_seconds,
                        )
                        .await?
                            != 0
                        {
                            return Ok(failed("DEPLOY_FAILED"));
                        }
                    }
                    if !dir.is_dir() || dir.join(".first-install-pending").exists() {
                        return Ok(failed("INSTALL_INCOMPLETE"));
                    }
                    if version(dir) != s.deploy_version {
                        return Ok(failed("DEPLOY_VERSION_MISMATCH"));
                    }
                } else if op != "inspect_instance"
                    && script(
                        &dir.join("scripts/starter.sh"),
                        &[op.trim_end_matches("_instance")],
                        dir,
                        s.timeout_seconds,
                    )
                    .await?
                        != 0
                {
                    return Ok(failed("STARTER_FAILED"));
                }
                if s.health_check && op != "stop_instance" {
                    let file = dir.join("scripts/health-check.sh");
                    ensure!(approved(&file), "unapproved health check");
                    let mut cmd = clean("/bin/bash");
                    cmd.arg(file).args(["--level", "all"]).current_dir(dir);
                    if s.gateway_release.is_some() {
                        cmd.env("ROUTER_MODE", "gateway");
                    }
                    if process(cmd, 60).await? != 0 {
                        return Ok(failed("HEALTH_CHECK_FAILED"));
                    }
                }
                if s.port.is_some()
                    && state(s)
                        != if op == "stop_instance" {
                            "stopped"
                        } else {
                            "running"
                        }
                {
                    return Ok(failed("PORT_STATE_MISMATCH"));
                }
                if op != "stop_instance"
                    && let (Some(port), Some(path)) = (s.port, &s.health_path)
                    && !http_ready(&self.local, port, path).await
                {
                    return Ok(failed("HTTP_HEALTH_FAILED"));
                }
            }
        }
        Ok(success(text(&self.describe(key, item)["observed_state"])))
    }

    async fn service_logs(&self, service: &Service, command: &V) -> V {
        let Some(unit) = service.log_unit.as_deref() else {
            return failed("NOT_ALLOWED");
        };
        if !approved(&self.journalctl) || !valid_service_unit(unit) {
            return failed("JOURNAL_UNAVAILABLE");
        }
        let lines = command["operation_payload"]["lines"]
            .as_u64()
            .unwrap_or(120)
            .clamp(1, SERVICE_LOG_MAX_LINES);
        let mut child = match Command::new(&self.journalctl)
            .args(["--quiet", "--no-pager", "--boot", "--output=cat"])
            .arg(format!("--unit={unit}"))
            .arg(format!("--lines={lines}"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(_) => return failed("JOURNAL_UNAVAILABLE"),
        };
        let Some(mut stdout) = child.stdout.take() else {
            return failed("JOURNAL_UNAVAILABLE");
        };
        let read = async {
            let mut raw = Vec::with_capacity(SERVICE_LOG_MAX_BYTES + 1);
            let mut chunk = [0_u8; 4096];
            loop {
                let count = match tokio::io::AsyncReadExt::read(&mut stdout, &mut chunk).await {
                    Ok(count) => count,
                    Err(_) => anyhow::bail!("journal read failed"),
                };
                if count == 0 {
                    return Ok::<_, anyhow::Error>((raw, false));
                }
                let remaining = SERVICE_LOG_MAX_BYTES + 1 - raw.len();
                raw.extend_from_slice(&chunk[..count.min(remaining)]);
                if raw.len() > SERVICE_LOG_MAX_BYTES {
                    return Ok((raw, true));
                }
            }
        };
        let (raw, truncated) = match tokio::time::timeout(Wait::from_secs(8), read).await {
            Ok(Ok(result)) => result,
            _ => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return failed("JOURNAL_READ_TIMEOUT");
            }
        };
        if truncated {
            let _ = child.kill().await;
        }
        let status = match tokio::time::timeout(Wait::from_secs(1), child.wait()).await {
            Ok(Ok(status)) => status,
            _ => return failed("JOURNAL_READ_TIMEOUT"),
        };
        if !status.success() && !truncated {
            return failed("JOURNAL_READ_FAILED");
        }
        let (logs, truncated, line_count) = safe_service_logs(&raw, truncated);
        let mut result = success(state(service));
        result["result"] = json!({
            "kind":"service_logs",
            "source":"systemd_journal",
            "unit":unit,
            "lines":logs,
            "line_count":line_count,
            "truncated":truncated
        });
        result
    }

    async fn diagnose_service(&self, service: &Service) -> V {
        let mut observed = state(service);
        let health = if let Some(port) = service.port {
            if let Some(path) = service.health_path.as_deref() {
                http_ready(&self.local, port, path).await
            } else {
                reachable(port)
            }
        } else {
            false
        };
        let diagnosis = if observed == "not_installed" {
            "SERVICE_NOT_INSTALLED"
        } else if observed == "stopped" {
            "SERVICE_STOPPED"
        } else if service.port.is_some() && !health {
            observed = "degraded";
            "SERVICE_UNHEALTHY"
        } else if service.port.is_some() && health && observed == "running" {
            "SERVICE_HEALTHY"
        } else {
            "SERVICE_STATE_UNKNOWN"
        };
        let health_status = if service.port.is_none() || observed == "not_installed" {
            "unknown"
        } else if health {
            "healthy"
        } else {
            "unhealthy"
        };
        let mut result = success(observed);
        result["result"] = json!({
            "kind":"service_diagnosis",
            "observed_state":observed,
            "health_status":health_status,
            "diagnosis_code":diagnosis,
            "port":service.port,
            "http_path":service.health_path,
            "journal_unit":service.log_unit,
            "observed_at":Utc::now()
        });
        result
    }
}
pub(super) async fn script(path: &Path, args: &[&str], cwd: &Path, secs: u64) -> A<i32> {
    ensure!(approved(path), "unapproved script");
    let mut cmd = clean("/bin/bash");
    cmd.arg(path).args(args).current_dir(cwd);
    process(cmd, secs).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, response::Redirect, routing::get};
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn http_probe_is_local_read_only_and_blocks_changed_targets() {
        for invalid in [
            "//example.org",
            "http://example.org",
            "/a/../b",
            "/a?key=1",
            "/a#x",
        ] {
            assert!(!valid_health_path(invalid));
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new()
            .route("/ready", get(|| async { "private" }))
            .route("/redirect", get(|| async { Redirect::temporary("/ready") }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        let path = root.join("ops.toml");
        let script = root.join("scripts/starter.sh");
        write_private(&script, b"echo changed > marker").unwrap();
        let cfg = format!(
            "[[services]]\nid='api'\nname='API'\ndirectory='{}'\nport={port}\nhealth_path='/redirect'\nactions=['restart']",
            root.display()
        );
        write_private(&path, cfg.as_bytes()).unwrap();
        let ops = Operations::load(&path, &root.join("state.db")).unwrap();
        let mut items = ops.items();
        assert_eq!(items[0]["observed_state"], "running");
        let command = json!({"target_instance_id":items[0]["instance_id"],"operation":"restart_instance",
            "target_revision":protocol::target_revision(&items[0])});
        ops.probe(&mut items).await.unwrap();
        assert_eq!(items[0]["observed_state"], "degraded");
        assert!(!items[0].to_string().contains("redirect"));
        assert_eq!(
            ops.execute(&command).await.unwrap()["error_code"],
            "STALE_TARGET"
        );
        assert!(!root.join("marker").exists());
    }

    #[test]
    fn service_unit_and_log_redaction_are_bounded() {
        assert!(valid_service_unit("tester-control.service"));
        assert!(!valid_service_unit("--lines=200.service"));
        assert!(!valid_service_unit("../tester.service"));
        assert!(!valid_service_unit("tester.service;id"));
        let (logs, truncated, count) = safe_service_logs(
            b"health check failed\nAuthorization: Bearer do-not-show\npassword=do-not-show\nready\n",
            false,
        );
        assert!(logs.contains("health check failed"));
        assert!(logs.contains("[sensitive log line redacted]"));
        assert!(!logs.contains("do-not-show"));
        assert_eq!(count, 4);
        assert!(!truncated);
        let (logs, truncated, count) = safe_service_logs(&b"line\n".repeat(201), false);
        assert!(truncated);
        assert_eq!(count, 200);
        assert_eq!(logs.lines().count(), 200);
        let long = vec![b'x'; SERVICE_LOG_MAX_BYTES + 1];
        let (logs, truncated, _) = safe_service_logs(&long, true);
        assert!(truncated);
        assert!(logs.len() <= SERVICE_LOG_MAX_BYTES);
        assert!(!logs.contains(&"x".repeat(128)));
    }

    #[tokio::test]
    async fn service_logs_use_only_the_configured_unit_and_report_empty_logs() {
        let temp = tempfile::tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let service = temp.path().join("tester");
        fs::create_dir(&service).unwrap();
        let mock = temp.path().join("journalctl");
        let args_file = temp.path().join("args");
        write_private(
            &mock,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                args_file.display()
            )
            .as_bytes(),
        )
        .unwrap();
        fs::set_permissions(&mock, fs::Permissions::from_mode(0o700)).unwrap();
        let manifest = temp.path().join("operations.toml");
        write_private(
            &manifest,
            format!(
                "[[services]]\nid='tester'\nname='Tester'\ndirectory='{}'\nport=18082\nhealth_path='/healthz'\ndiagnose=true\nlog_unit='tester-control.service'",
                service.display()
            )
            .as_bytes(),
        )
        .unwrap();
        let mut ops = Operations::load(&manifest, &temp.path().join("state.db")).unwrap();
        ops.journalctl = mock;
        let item = &ops.items()[0];
        assert!(list(&item["capabilities"]).contains(&json!("get_instance_logs")));
        let command = json!({
            "target_instance_id":item["instance_id"],
            "operation":"get_instance_logs",
            "operation_payload":{"kind":"service_logs","lines":80}
        });
        let result = ops.execute(&command).await.unwrap();
        assert_eq!(result["phase"], "succeeded");
        assert_eq!(result["result"]["kind"], "service_logs");
        assert_eq!(result["result"]["lines"], "");
        assert_eq!(result["result"]["line_count"], 0);
        let args = fs::read_to_string(args_file).unwrap();
        assert!(args.contains("--unit=tester-control.service"));
        assert!(args.contains("--lines=80"));
        assert!(!args.contains("/etc/"));
    }

    #[tokio::test]
    async fn service_restart_is_exposed_only_when_explicitly_allowed() {
        let temp = tempfile::tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let service = temp.path().join("tester");
        fs::create_dir(&service).unwrap();
        let starter = service.join("scripts/starter.sh");
        write_private(&starter, b"printf '%s\\n' \"$1\" >> actions\n").unwrap();
        let manifest = temp.path().join("operations.toml");
        write_private(
            &manifest,
            format!(
                "[[services]]\nid='tester'\nname='Tester'\ndirectory='{}'\nactions=['restart']",
                service.display()
            )
            .as_bytes(),
        )
        .unwrap();
        let ops = Operations::load(&manifest, &temp.path().join("state.db")).unwrap();
        let item = ops.items().remove(0);
        assert_eq!(item["capabilities"], json!(["restart_instance"]));
        let command = json!({
            "target_instance_id":item["instance_id"],
            "operation":"restart_instance",
            "target_revision":item["target_revision"]
        });
        assert_eq!(ops.execute(&command).await.unwrap()["phase"], "succeeded");
        assert_eq!(
            fs::read_to_string(service.join("actions")).unwrap(),
            "restart\n"
        );
    }
}
