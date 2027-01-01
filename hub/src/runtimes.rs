use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::LazyLock;
fn capabilities(rt: &str) -> Vec<&'static str> {
    let mut caps = vec!["inspect_instance", "start_instance", "stop_instance"];
    if rt == protocol::OPS || rt == "simulated" {
        caps.push("restart_instance");
        if rt == protocol::OPS {
            caps.extend(["deploy_instance", "get_instance_logs", "diagnose_instance"])
        }
    } else {
        caps.extend(["create_instance", "delete_instance", "cancel_run"]);
        if rt == "openclaw" {
            caps.extend([
                "get_instance_logs",
                "update_instance_model",
                "diagnose_instance",
                "pair_whatsapp",
            ])
        }
    }
    caps.push("run_instance_once");
    caps
}
fn file(p: &Path) -> A<fs::File> {
    Ok(fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(p)?)
}
fn profile_dir(key: &str) -> A<PathBuf> {
    Ok(PathBuf::from(env::var("HOME")?).join(format!(".openclaw-hub-{key}")))
}
fn active(row: &V) -> Option<i32> {
    let pid = i32::try_from(row["pid"].as_i64()?)
        .ok()
        .filter(|p| *p > 1)?;
    let out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()
        .ok()?;
    let cmd = String::from_utf8_lossy(&out.stdout);
    let args: Vec<_> = cmd.split_whitespace().collect();
    if args
        .iter()
        .any(|arg| Path::new(arg).file_stem().is_some_and(|s| s == "openclaw"))
        && args
            .windows(2)
            .any(|pair| pair == ["--profile", text(&row["profile"])])
        && args.windows(2).any(|pair| pair == ["gateway", "run"])
    {
        return Some(pid);
    }
    // OpenClaw can replace its process title. A reachable port alone does not
    // prove that this PID still belongs to the gateway after a restart.
    let port = u16::try_from(row["port"].as_u64()?).ok()?;
    (cmd.contains("openclaw-gateway") && owns_listener(pid, port)).then_some(pid)
}
fn owns_listener(pid: i32, port: u16) -> bool {
    std::process::Command::new("lsof")
        .args([
            "-nP",
            "-a",
            "-p",
            &pid.to_string(),
            &format!("-iTCP:{port}"),
            "-sTCP:LISTEN",
            "-t",
        ])
        .output()
        .is_ok_and(|out| {
            out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == pid.to_string()
        })
}
fn observed(row: &V) -> &'static str {
    if row["deployment_mode"] == "scheduled" {
        match text(&row["status"]) {
            "completed" => "completed",
            "error" => "error",
            _ => "stopped",
        }
    } else if active(row).is_some() {
        "running"
    } else {
        "stopped"
    }
}
fn stop(row: &V) -> A<()> {
    if let Some(pid) = active(row) {
        nix::sys::signal::kill(Pid::from_raw(pid), Signal::SIGTERM)?
    } else if let Some(port) = row["port"].as_u64().and_then(|n| u16::try_from(n).ok()) {
        ensure!(!reachable(port), "cannot verify gateway ownership");
    }
    Ok(())
}
use state::{secret_name, store_secret};
fn read_secret(root: &Path, key: &str, reference: &V) -> A<String> {
    let name = text(reference)
        .strip_prefix("local-secret://dingtalk-client-secret/")
        .ok_or_else(|| anyhow::anyhow!("missing secret reference"))?;
    ensure!(
        name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid reference"
    );
    let path = root.join(name);
    private(&path)?;
    let secret = fs::read_to_string(path)?;
    ensure!(
        name == digest(key) || name == secret_name(key, &secret),
        "secret does not match instance or version"
    );
    Ok(secret)
}
impl Client {
    fn local(&self, k: &str, name: &str) -> PathBuf {
        if self.a.get(k, "").is_empty() {
            self.dir.join(name)
        } else {
            self.a.path(k, "")
        }
    }
    fn state(&self, rt: &str) -> PathBuf {
        if rt == "openclaw" {
            self.local("HUB_OPENCLAW_STATE_FILE", "openclaw-state.json")
        } else {
            self.dir.join(format!("{rt}-state.json"))
        }
    }
    fn secrets(&self) -> PathBuf {
        self.local("HUB_OPENCLAW_SECRET_STORE_DIR", "openclaw-secrets")
    }
    fn root(&self, rt: &str, key: &str) -> PathBuf {
        if rt == "openclaw" {
            self.a.path(
                "HUB_OPENCLAW_INSTANCES_ROOT",
                self.a.get("HUB_INSTANCES_ROOT", "runtime/instances"),
            )
        } else {
            self.dir.join(format!("{rt}-instances"))
        }
        .join(key)
    }
    fn registry(&self, rt: &str) -> A<V> {
        let path = self.state(rt);
        if path.exists() {
            private(&path)?
        }
        let data = state::read(&path, json!({"instances":{}}))?;
        ensure!(data["instances"].is_object(), "invalid instance catalog");
        Ok(data)
    }
    pub(super) async fn migrate(&self) -> A<()> {
        let path = self.state("openclaw");
        ensure!(!path.exists(), "local catalog exists");
        let mut data = json!({"instances":{}});
        // Only the one-time legacy import opens a PostgreSQL connection.
        let url = self.a.get("HUB_DATABASE_URL", "");
        ensure!(!url.is_empty(), "HUB_DATABASE_URL required for migration");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Wait::from_secs(5))
            .connect_lazy(&url.replacen("postgresql+psycopg:", "postgresql:", 1))?;
        let items: Vec<V> = scalar(
            "SELECT to_jsonb(i) FROM agent_instances i
             WHERE runtime_type= 'openclaw' AND node_id=$1",
        )
        .bind(self.a.get("HUB_ID", ""))
        .fetch_all(&pool)
        .await?;
        let old = self.a.path(
            "HUB_SECRET_STORE_DIR",
            self.a.runtime().join("secrets").to_str().unwrap(),
        );
        for item in items {
            let key = text(&item["id"]);
            ensure!(valid_id(key), "invalid ID");
            let mut row = item["config_json"].clone();
            for k in [
                "id",
                "name",
                "kind",
                "port",
                "pid",
                "desired_state",
                "created_at",
                "updated_at",
                "deployment_mode",
            ] {
                row[k] = item[k].clone()
            }
            row["schedule"] = item["schedule_json"].clone();
            row["profile"] = json!(format!("hub-{key}"));
            row["root_dir"] = json!(self.root("openclaw", key));
            row["logs_dir"] = json!(self.root("openclaw", key).join("logs"));
            if !row["dingtalk_client_secret_ref"].is_null() {
                let secret = read_secret(&old, key, &row["dingtalk_client_secret_ref"])?;
                row["dingtalk_client_secret_ref"] =
                    json!(store_secret(&self.secrets(), key, &secret)?)
            }
            data["instances"][key] = row;
        }
        state::save(&path, &data)?;
        println!(
            "copied {} OpenClaw records",
            data["instances"].as_object().unwrap().len()
        );
        Ok(())
    }
    fn binary(&self, rt: &str) -> &str {
        match rt {
            "codex" => self.a.get("HUB_CODEX_BIN", "codex"),
            "claude-code" => self.a.get("HUB_CLAUDE_CODE_BIN", "claude"),
            _ => "openclaw",
        }
    }
    pub(super) async fn configure(&mut self, args: &Args) -> A<()> {
        for (enabled, rt) in [
            (args.simulate, "simulated"),
            (
                self.ops.is_some() || self.discovery.is_some(),
                protocol::OPS,
            ),
            (args.openclaw, "openclaw"),
            (args.codex, "codex"),
            (args.claude_code, "claude-code"),
        ] {
            if !enabled {
                continue;
            }
            if !matches!(rt, "simulated" | protocol::OPS) {
                self.registry(rt)?;
                if rt != "openclaw" {
                    let mut cmd = clean(self.binary(rt));
                    cmd.arg("--version");
                    ensure!(process(cmd, 15).await? == 0, "CLI version check failed")
                }
            }
            let mut caps = capabilities(rt);
            let version = if rt == protocol::OPS && self.discovery.is_some() {
                caps.extend(["adopt_service", "unmanage_service"]);
                "1.2"
            } else if rt == protocol::OPS {
                "1.1"
            } else {
                "1.0"
            };
            self.adapters
                .push(json!({"runtime_type":rt,"adapter_version":version,"capabilities":caps}));
        }
        Ok(())
    }
    pub(super) fn discover(&self, rt: &str) -> A<Vec<V>> {
        let data = self.registry(rt)?;
        let mut items = vec![];
        for (key, r) in data["instances"].as_object().unwrap() {
            ensure!(valid_id(key), "invalid instance ID");
            let scheduled = r["deployment_mode"] == "scheduled";
            let mut caps = capabilities(rt);
            caps.retain(|op| match *op {
                "create_instance" => false,
                "pair_whatsapp" => r["kind"] == "whatsapp",
                "run_instance_once" | "cancel_run" => scheduled,
                _ => true,
            });
            items.push(json!({
                "instance_id": key,
                "runtime_type": rt,
                "display_name": r["name"],
                "model": r["model"],
                "workload_type": r["kind"].as_str().unwrap_or("cli_task"),
                "observed_at": Utc::now(),
                "observed_state": observed(r),
                "port": r["port"],
                "process_id": active(r),
                "deployment_mode": r["deployment_mode"].as_str().unwrap_or("service"),
                "schedule": r["schedule"],
                "capabilities": caps
            }));
        }
        Ok(items)
    }
    pub(super) fn enabled(&self, rt: &str, key: &str) -> A<Option<DateTime<Utc>>> {
        let r = &self.registry(rt)?["instances"][key];
        Ok(if r["desired_state"] == "running" {
            date(&r["enabled_since"])
                .or_else(|_| date(&r["updated_at"]))
                .ok()
        } else {
            None
        })
    }
    fn decrypt(&self, envelope: &V) -> A<String> {
        let val = fernet::Fernet::new(self.a.get("HUB_COMMAND_ENCRYPTION_KEY", ""))
            .and_then(|f| f.decrypt(text(envelope)).ok())
            .and_then(|b| String::from_utf8(b).ok())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("secret unavailable"))?;
        Ok(val)
    }
    fn create(&self, rt: &str, key: &str, p: &V, instances: &V) -> A<V> {
        let root = self.root(rt, key);
        let mut r = select(
            p,
            "name kind model prompt schedule deployment_mode run_timeout_seconds dingtalk_client_id",
        );
        r["id"] = json!(key);
        r["root_dir"] = json!(root);
        r["workspace_dir"] = json!(root.join("workspace"));
        r["logs_dir"] = json!(root.join("logs"));
        r["created_at"] = json!(Utc::now());
        r["desired_state"] = json!("stopped");
        r["status"] = json!("created");
        for name in ["logs/runs", "workspace", "config", "state", "meta"] {
            fs::create_dir_all(root.join(name))?
        }
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        if rt == "openclaw" {
            let model = p["model"]
                .as_str()
                .unwrap_or(self.a.get("HUB_DEFAULT_MODEL", "gpt-5.3-codex"));
            protocol::model_allowed(&self.a, model)?;
            r["model"] = json!(model);
            let port = (self.a.num("HUB_INSTANCE_PORT_START", 18800).max(1)
                ..=self.a.num("HUB_INSTANCE_PORT_END", 18999).min(65535))
                .find(|port| {
                    !instances
                        .as_object()
                        .unwrap()
                        .values()
                        .any(|x| x["port"] == *port)
                        && std::net::TcpListener::bind(("127.0.0.1", *port as u16)).is_ok()
                })
                .ok_or_else(|| anyhow::anyhow!("port unavailable"))?;
            r["port"] = json!(port);
            r["profile"] = json!(format!("hub-{key}"));
            if p["kind"] == "dingtalk" {
                r["dingtalk_client_secret_ref"] = json!(store_secret(
                    &self.secrets(),
                    key,
                    &self.decrypt(&p["dingtalk_client_secret_envelope"])?
                )?)
            }
            let template = if p["template"] == "ecommerce-toy"
                || p["kind"] == "whatsapp" && p["template"] != "generic"
            {
                include_str!("../templates/ecommerce-toy.json")
            } else {
                include_str!("../templates/generic.json")
            };
            for (name, body) in serde_json::from_str::<HashMap<String, String>>(template)? {
                write_private(&root.join("workspace").join(name), body.as_bytes())?
            }
        } else {
            r["policy"] = json!(if rt == "codex" {
                p["codex_sandbox"].as_str().unwrap_or("read-only")
            } else {
                p["claude_permission_mode"].as_str().unwrap_or("plan")
            });
            if !p["model_api_key_envelope"].is_null() {
                write_private(
                    &root.join("secrets/model_api_key"),
                    self.decrypt(&p["model_api_key_envelope"])?.as_bytes(),
                )?
            }
        }
        Ok(r)
    }
    fn profile(&self, key: &str, row: &V) -> A<()> {
        let path = profile_dir(key)?.join("openclaw.json");
        let mut cfg = state::read(&path, json!({}))?;
        let mut router = json!({
            "baseUrl": self.a.get("ROUTER_BASE_URL","https://test-router.yeying.pub/v1"),
            "auth": "api-key",
            "api": "openai-responses",
            "models": [{"id":row["model"],"name":row["model"]}]
        });
        if let Some(k) = self.a.value("ROUTER_API_KEY").filter(|k| !k.is_empty()) {
            router["apiKey"] = json!(k)
        }
        cfg["models"]["providers"]["router"] = router;
        cfg["agents"]["defaults"]["model"]["primary"] =
            json!(format!("router/{}", text(&row["model"])));
        cfg["agents"]["defaults"]["workspace"] =
            json!(self.root("openclaw", key).join("workspace"));
        cfg["gateway"]["mode"] = json!("local");
        cfg["gateway"]["port"] = row["port"].clone();
        let kind = text(&row["kind"]);
        ensure!(matches!(kind, "whatsapp" | "dingtalk"), "unknown channel");
        cfg["plugins"]["entries"][kind]["enabled"] = json!(true);
        cfg["channels"][kind] =
            json!({"enabled":true,"allowFrom":["*"],"dmPolicy":"open","groupPolicy":"open"});
        if kind == "dingtalk" {
            cfg["channels"][kind]["clientId"] = row["dingtalk_client_id"].clone();
            cfg["channels"][kind]["clientSecret"] = json!(read_secret(
                &self.secrets(),
                key,
                &row["dingtalk_client_secret_ref"]
            )?)
        } else {
            cfg["channels"][kind]["groups"] = json!({"*":{"requireMention":false}});
            cfg["messages"]["groupChat"]["mentionPatterns"] = json!([".*"])
        }
        state::save(&path, &cfg)?;
        Ok(())
    }
    fn spawn(&self, key: &str, r: &V, pair: bool) -> A<u32> {
        self.profile(key, r)?;
        let mut prefix = self.a.get("HUB_OPENCLAW_PREFIX", "").split_whitespace();
        let mut cmd = if let Some(bin) = prefix.next() {
            let mut c = clean(bin);
            c.args(prefix).arg("openclaw");
            c
        } else {
            clean("openclaw")
        };
        cmd.args(["--profile", text(&r["profile"])]);
        if pair {
            cmd.args(["channels", "login", "--channel", "whatsapp", "--verbose"]);
        } else {
            cmd.args([
                "gateway",
                "run",
                "--allow-unconfigured",
                "--port",
                &r["port"].to_string(),
            ]);
        }
        let log = file(&self.root("openclaw", key).join(if pair {
            "logs/pair.log"
        } else {
            "logs/gateway.log"
        }))?;
        let mut child = cmd.stdout(log.try_clone()?).stderr(log).spawn()?;
        let pid = child.id().unwrap();
        let seconds = self
            .a
            .num("HUB_OPENCLAW_COMMAND_TIMEOUT_SECONDS", 300)
            .clamp(1, 3600) as u64;
        tokio::spawn(async move {
            if pair
                && timeout(Wait::from_secs(seconds), child.wait())
                    .await
                    .is_err()
            {
                let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGTERM);
                sleep(Wait::from_secs(3)).await;
                let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
            }
            let _ = child.wait().await;
        });
        Ok(pid)
    }
    async fn cli(&self, c: &V, row: &V, root: &Path) -> A<V> {
        let rt = text(&c["runtime_type"]);
        let codex = rt == "codex";
        let p = &c["operation_payload"];
        let start = Utc::now();
        let work = root.join("workspace");
        let name = format!("logs/runs/{}.log", text(&p["run_id"]));
        let log = root.join(&name);
        let mut cmd = clean(self.binary(rt));
        cmd.current_dir(&work);
        let secret = root.join("secrets/model_api_key");
        let key = if secret.exists() {
            private(&secret)?;
            fs::read_to_string(secret)?
        } else {
            String::new()
        };
        let policy = text(&row["policy"]);
        if codex {
            ensure!(
                matches!(policy, "read-only" | "workspace-write"),
                "invalid policy"
            );
            let home = root.join("codex-home");
            fs::create_dir_all(&home)?;
            cmd.env("CODEX_HOME", &home);
            if !key.is_empty() {
                state::save(&home.join("auth.json"), &json!({"OPENAI_API_KEY":key}))?;
                cmd.env("OPENAI_API_KEY", &key);
            } else if let Ok(value) = env::var("OPENAI_API_KEY") {
                cmd.env("OPENAI_API_KEY", value);
            } else {
                let auth = PathBuf::from(env::var("CODEX_HOME").unwrap_or_else(|_| {
                    format!("{}/.codex", env::var("HOME").unwrap_or_default())
                }))
                .join("auth.json");
                if auth.exists() {
                    write_private(&home.join("auth.json"), &fs::read(auth)?)?
                }
            }
            cmd.args(["exec", "--json", "-o"])
                .arg(&log)
                .args([
                    "--skip-git-repo-check",
                    "--ephemeral",
                    "--color",
                    "never",
                    "-C",
                ])
                .arg(&work)
                .args(["-s", policy]);
        } else {
            ensure!(
                matches!(policy, "plan" | "acceptEdits" | "dontAsk"),
                "invalid policy"
            );
            if !key.is_empty() {
                cmd.env("ANTHROPIC_API_KEY", &key);
            } else if let Ok(value) = env::var("ANTHROPIC_API_KEY") {
                cmd.env("ANTHROPIC_API_KEY", value);
            }
            cmd.args([
                "--print",
                "--output-format",
                "json",
                "--permission-mode",
                policy,
                "--no-session-persistence",
            ])
            .stdout(file(&log)?);
        }
        if let Some(model) = row["model"].as_str().filter(|s| !s.is_empty()) {
            cmd.arg(if codex { "-m" } else { "--model" }).arg(model);
        }
        cmd.arg(if codex { "--" } else { "-p" })
            .arg(text(&row["prompt"]));
        let mut code = process(
            cmd,
            row["run_timeout_seconds"]
                .as_u64()
                .unwrap_or(900)
                .min(p["timeout_seconds"].as_u64().unwrap_or(900)),
        )
        .await?;
        let mut result = fs::read_to_string(&log).unwrap_or_default();
        if !codex && serde_json::from_str::<V>(&result).is_ok_and(|v| v["is_error"] == true) {
            code = 1
        }
        for s in [
            &key,
            &env::var("OPENAI_API_KEY").unwrap_or_default(),
            &env::var("ANTHROPIC_API_KEY").unwrap_or_default(),
        ] {
            if !s.is_empty() {
                result = result.replace(s, "[redacted]")
            }
        }
        write_private(&log, result.as_bytes())?;
        let mut v = run_result(c, start, code, "completed");
        v["result"]["log_ref"] = json!(name);
        Ok(v)
    }
    pub(super) async fn runtime_command(&self, c: &V) -> A<V> {
        let rt = text(&c["runtime_type"]);
        let op = text(&c["operation"]);
        let key = text(&c["target_instance_id"]);
        ensure!(valid_id(key), "invalid instance");
        let root = self.root(rt, key);
        let path = self.state(rt);
        let mut data = self.registry(rt)?;
        let instances = &mut data["instances"];
        if op == "create_instance" && instances.get(key).is_none() {
            instances[key] = self.create(rt, key, &c["create_payload"], instances)?;
        }
        let Some(r) = instances.get_mut(key) else {
            return Ok(failed("INSTANCE_NOT_FOUND"));
        };
        let scheduled = r["deployment_mode"] == "scheduled";
        let p = &c["operation_payload"];
        let mut result = V::Null;
        match op {
            "create_instance" | "inspect_instance" => {}
            "start_instance" | "stop_instance" => {
                let start = op == "start_instance";
                if scheduled {
                    if start && r["desired_state"] != "running" {
                        r["enabled_since"] = json!(Utc::now())
                    }
                } else if !start {
                    stop(r)?;
                    r["pid"] = V::Null
                } else if active(r).is_none() {
                    r["pid"] = json!(self.spawn(key, r, false)?);
                    r["desired_state"] = json!("running");
                    state::save(&path, &data)?;
                    return Ok(success("starting"));
                }
                r["desired_state"] = json!(if start { "running" } else { "stopped" });
            }
            "delete_instance" => {
                stop(r)?;
                let archive = root.with_file_name(format!("{}.archived-{}", key, id()));
                if root.exists() {
                    fs::rename(&root, archive)?
                }
                if rt == "openclaw" {
                    let profile = profile_dir(key)?;
                    if profile.exists() {
                        fs::rename(
                            &profile,
                            profile.with_extension(format!("archived-{}", id())),
                        )?
                    }
                }
                instances.as_object_mut().unwrap().remove(key);
                state::save(&path, &data)?;
                return Ok(json!({
                    "phase": "succeeded",
                    "observed_state": "stopped",
                    "result": {"kind":"instance_deleted","instance_id":key,"archived":{}}
                }));
            }
            "run_instance_once" if scheduled => {
                let v = if rt == "openclaw" {
                    let port = r["port"].as_u64().unwrap_or(0);
                    let started = Utc::now();
                    let summary = format!(
                        "diagnose: status={} gateway_reachable={}",
                        observed(r),
                        reachable(port as u16)
                    );
                    let log = format!("logs/runs/{}.log", text(&p["run_id"]));
                    write_private(&root.join(&log), summary.as_bytes())?;
                    let mut v = run_result(c, started, 0, "completed");
                    v["result"]["log_ref"] = json!(log);
                    v["result"]["summary"] = json!(summary);
                    v
                } else {
                    self.cli(c, r, &root).await?
                };
                r["status"] = json!(if v["phase"] == "succeeded" {
                    "completed"
                } else {
                    "error"
                });
                r["last_run"] = v["result"].clone();
                state::save(&path, &data)?;
                return Ok(v);
            }
            "cancel_run" => {
                result = json!({
                    "kind": "run_cancelled",
                    "run_id": p["run_id"],
                    "state": if r["last_run"]["run_id"]==p["run_id"]{"already_finished"}else{"unknown"}
                })
            }
            "update_instance_model" => {
                protocol::model_allowed(&self.a, text(&p["model"]))?;
                r["model"] = p["model"].clone();
                self.profile(key, r)?;
                result = json!({"kind":"model_updated","model":r["model"]})
            }
            "pair_whatsapp" if r["kind"] == "whatsapp" => {
                let pid = self.spawn(key, r, true)?;
                result = json!({
                    "kind": "whatsapp_pair_started",
                    "id": key,
                    "pair_pid": pid,
                    "pair_log": "logs/pair.log",
                    "message": "WhatsApp pairing started"
                })
            }
            "get_instance_logs" | "diagnose_instance" => {
                let tail = |name: &str| -> String {
                    let raw = read_tail(&root.join("logs").join(name));
                    let mut s = raw
                        .lines()
                        .rev()
                        .take(p["lines"].as_u64().unwrap_or(120) as usize)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect::<Vec<_>>()
                        .join("\n");
                    for k in [
                        self.a.get("ROUTER_API_KEY", "").to_owned(),
                        text(&r["dingtalk_client_id"]).to_owned(),
                        read_secret(&self.secrets(), key, &r["dingtalk_client_secret_ref"])
                            .unwrap_or_default(),
                    ] {
                        if !k.is_empty() {
                            s = s.replace(&k, "[redacted]")
                        }
                    }
                    safe_log(&s.replace(root.to_string_lossy().as_ref(), "<instance>"))
                };
                let pair = tail("pair.log");
                let gateway = tail("gateway.log");
                let qr = pair
                    .lines()
                    .filter(|l| l.contains(['█', '▄', '▀']))
                    .collect::<Vec<_>>()
                    .join("\n");
                let (status, hint) = pair_status(&pair);
                if op == "get_instance_logs" {
                    result = json!({
                        "kind": "instance_logs",
                        "id": key,
                        "events_log": tail("events.jsonl"),
                        "events_log_path": "logs/events.jsonl",
                        "gateway_log": gateway,
                        "gateway_log_path": "logs/gateway.log",
                        "pair_log": pair,
                        "pair_log_path": "logs/pair.log",
                        "pair_qr_ascii": truncate(&qr,8192),
                        "pair_status": status,
                        "pair_hint": hint
                    })
                } else {
                    let port = r["port"].as_u64().unwrap_or(0);
                    let up = reachable(port as u16);
                    let recover =
                        p["auto_recover"] == true && !up && !scheduled && active(r).is_none();
                    if recover {
                        r["pid"] = json!(self.spawn(key, r, false)?)
                    }
                    result = json!({
                        "kind": "instance_diagnosis",
                        "id": key,
                        "profile": r["profile"],
                        "workload_type": r["kind"],
                        "port": port,
                        "pid": r["pid"],
                        "gateway_target": format!("127.0.0.1:{port}"),
                        "gateway_reachable": up,
                        "transport_established": up,
                        "auto_recover_triggered": recover,
                        "router_api_key_present": !self.a.get("ROUTER_API_KEY","").is_empty(),
                        "no_api_key_error_seen": gateway.contains("No API key"),
                        "status": observed(r),
                        "pair_status": status,
                        "pair_hint": hint,
                        "evidence": []
                    });
                }
            }
            _ => return Ok(failed("NOT_ALLOWED")),
        }
        r["updated_at"] = json!(Utc::now());
        let mut v = success(observed(r));
        v["result"] = result;
        state::save(&path, &data)?;
        Ok(v)
    }
}

fn read_tail(file: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = fs::File::open(file) else {
        return String::new();
    };
    let mut buf = vec![];
    if let Ok(n) = f.metadata().map(|m| m.len()) {
        let _ = f.seek(SeekFrom::Start(n.saturating_sub(131072)));
    }
    let _ = f.take(131072).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}
fn truncate(s: &str, limit: usize) -> &str {
    let mut pos = s.len().saturating_sub(limit);
    while !s.is_char_boundary(pos) {
        pos += 1
    }
    &s[pos..]
}
fn safe_log(raw: &str) -> String {
    static SECRET: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)(authorization\s*[:=]\s*bearer\s+|(?:client[_-]?secret|api[_-]?key|access[_-]?token|password)["']?\s*[:=]\s*["']?)[^\s,;"']+"#).unwrap()
    });
    static ANSI: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;?]*[a-zA-Z]").unwrap());
    let s = ANSI.replace_all(raw, "");
    truncate(&SECRET.replace_all(&s, "${1}[REDACTED]"), 16 * 1024).to_string()
}
fn pair_status(s: &str) -> (&'static str, &'static str) {
    [
        ("Linked! Credentials saved", "linked", "WhatsApp 设备已登录"),
        ("Linked after restart", "linked", "WhatsApp 设备已登录"),
        ("status=408", "qr_timeout", "二维码已过期，请重新配对"),
        ("Channel login failed", "failed", "请检查网络后重新配对"),
        ("Waiting for WhatsApp connection", "waiting", "正在等待连接"),
        (
            "Scan this QR in WhatsApp",
            "qr_ready",
            "请用 WhatsApp 的已关联设备扫描二维码",
        ),
    ]
    .into_iter()
    .filter_map(|(pattern, status, hint)| s.rfind(pattern).map(|i| (i, status, hint)))
    .max_by_key(|x| x.0)
    .map(|(_, s, h)| (s, h))
    .unwrap_or(("idle", "点击配对生成二维码"))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secrets_are_bound_to_instance_and_version() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let reference = json!(store_secret(root, "first", "example").unwrap());
        assert_eq!(read_secret(root, "first", &reference).unwrap(), "example");
        assert!(read_secret(root, "second", &reference).is_err());
        write_private(&root.join(secret_name("first", "example")), b"changed").unwrap();
        assert!(read_secret(root, "first", &reference).is_err());
    }
    #[test]
    fn unrelated_listener_is_never_stopped() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let row = json!({"pid":std::process::id(),"port":port,"profile":"hub-foreign"});
        assert!(active(&row).is_none());
        assert!(stop(&row).is_err());
    }
    #[test]
    fn redacts_and_bounds_utf8() {
        let s = safe_log(
            "Authorization: Bearer secret-text\napi_key=secret-text\n{\"clientSecret\":\"secret-text\"}",
        );
        assert!(!s.contains("secret-text"));
        assert!(safe_log(&"请".repeat(9000)).len() <= 16384)
    }
    #[test]
    fn newest_pair_status_wins() {
        assert_eq!(
            pair_status("Scan this QR in WhatsApp\nLinked! Credentials saved").0,
            "linked"
        );
        assert_eq!(
            pair_status("Linked! Credentials saved\nstatus=408").0,
            "qr_timeout"
        )
    }
}
