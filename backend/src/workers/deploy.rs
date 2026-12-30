use super::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
fn directory(path: &Path) -> A<()> {
    fs::create_dir_all(path)?;
    ensure!(!path.is_symlink(), "INVALID_DIRECTORY");
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
fn success(v: V) -> V {
    json!({"outcome":"succeeded","result_code":"OK","metadata":v})
}
fn restore(path: &Path, files: &mut V, base: &Path) -> A<()> {
    for entry in fs::read_dir(path)? {
        let f = entry?.path();
        ensure!(!f.is_symlink(), "INVALID_DIRECTORY");
        if f.is_dir() {
            restore(&f, files, base)?
        } else if !matches!(
            f.file_name().unwrap().to_str(),
            Some(
                "release.json"
                    | "runtime.env"
                    | "runtime.compose.yaml"
                    | "runtime.compose.yaml.tmp"
            )
        ) {
            files[f.strip_prefix(base)?.to_str().unwrap()] = json!(fs::read_to_string(&f)?)
        }
    }
    Ok(())
}
impl Worker {
    fn previous(&self, root: &Path, app: &str, current: &V) -> A<(PathBuf, V)> {
        let name = text(&current["release_dir"]);
        ensure!(valid_id(name), "INVALID_RELEASE_DIR");
        let dir = root.join(name);
        ensure!(!dir.is_symlink(), "INVALID_DIRECTORY");
        let bundle = self.verify_directory(&dir, app, current)?;
        Ok((dir, bundle))
    }
    fn verify_directory(&self, dir: &Path, app: &str, current: &V) -> A<V> {
        let mut data = db::read(&dir.join("release.json"), V::Null)?;
        ensure!(data.is_object(), "INVALID_RELEASE_STORAGE");
        data["files"] = json!({});
        restore(dir, &mut data["files"], dir)?;
        self.verify(
            &data,
            app,
            text(&current["version"]),
            current["release_digest"].as_str(),
        )
    }
    fn configure(&self, dir: &Path, owner: &str, bundle: &V) -> A<()> {
        let r = &bundle["runtime"];
        let app = text(&r["app_id"]);
        let cfg = self
            .a
            .path("HUB_APPLICATION_CONFIG_DIR", "runtime/app-config");
        let f = cfg.join(owner).join(format!("{app}.json"));
        let mut values = json!({});
        if f.exists() {
            ensure!(
                !f.is_symlink()
                    && f.canonicalize()?.starts_with(cfg.canonicalize()?)
                    && f.metadata()?.mode() & 0o077 == 0,
                "INVALID_APPLICATION_CONFIG"
            );
            values = db::read(&f, V::Null)?;
            ensure!(
                values.is_object()
                    && select(&values, release::SOURCES) == values
                    && values.get("APP_URL").is_none(),
                "INVALID_APPLICATION_CONFIG"
            )
        }
        let local = format!("http://127.0.0.1:{}", r["service"]["host_port"]);
        values["APP_URL"] = json!(format!(
            "{}{}",
            self.a
                .get("HUB_APPLICATION_PUBLIC_BASE_URL", &local)
                .trim_end_matches('/'),
            text(&r["service"]["route_prefix"])
        ));
        let mut lines = String::new();
        for e in list(&r["environment"]) {
            if let Some(s) = values[text(&e["from_env"])].as_str() {
                ensure!(
                    !s.contains(['\n', '\r', '\0']) && s.len() <= 4096,
                    "INVALID_CONFIGURATION"
                );
                lines.push_str(&format!(
                    "{}='{}'\n",
                    text(&e["name"]),
                    s.replace('\\', "\\\\").replace('\'', "\\'")
                ));
            } else {
                ensure!(e["required"] == false, "MISSING_CONFIGURATION")
            }
        }
        write_private(&dir.join("runtime.env"), lines.as_bytes())?;
        db::save(&dir.join("runtime.compose.yaml"), &bundle["compose"])?;
        Ok(())
    }
    async fn compose(&self, dir: &Path, project: &str, up: bool, bundle: &V) -> A<()> {
        let mut cmd = orchestrator_shared::process::clean("docker");
        cmd.current_dir(dir).args([
            "compose",
            "--env-file",
            "/dev/null",
            "--project-name",
            project,
            "--file",
            "runtime.compose.yaml",
        ]);
        if up {
            cmd.args(["up", "--detach"]);
        } else {
            cmd.args(["down", "--remove-orphans"]);
        }
        ensure!(
            orchestrator_shared::process::process(cmd, 300).await? == 0,
            "COMPOSE_FAILED"
        );
        if !up {
            return Ok(());
        }
        let r = &bundle["runtime"];
        let h = &r["healthcheck"];
        let url = format!(
            "{}://127.0.0.1:{}{}",
            text(&h["protocol"]),
            r["service"]["host_port"],
            text(&h["path"])
        );
        let end =
            tokio::time::Instant::now() + Wait::from_secs(h["timeout_seconds"].as_u64().unwrap());
        while tokio::time::Instant::now() < end {
            if let Ok(res) = self
                .a
                .http
                .get(&url)
                .timeout(Wait::from_secs(3))
                .send()
                .await
            {
                let code = res.status().as_u16();
                if h["success_codes"].is_null() && code == 200
                    || list(&h["success_codes"]).contains(&json!(code))
                {
                    return Ok(());
                }
            }
            sleep(Wait::from_millis(500)).await;
        }
        anyhow::bail!("HEALTH_CHECK_FAILED")
    }
    async fn remove_instance(&self, key: &str) -> A<()> {
        ensure!(valid_id(key), "INVALID_INSTANCE_ID");
        self.post(&format!("runtime/instances/{key}/delete"), json!({}), None)
            .await?;
        Ok(())
    }
    pub(super) async fn deploy(&self, t: &V) -> A<V> {
        let owner = text(&t["owner_id"]);
        let app = text(&t["app_id"]);
        let ver = text(&t["version"]);
        let owner_key = &digest(owner)[..24];
        ensure!(release::app_id(app) && !owner.is_empty(), "INVALID_APP_ID");
        let base = self.a.path("HUB_APPLICATIONS_DIR", "runtime/applications");
        let root = base.join(owner_key).join(app);
        for path in [&base, &base.join(owner_key), &root] {
            directory(path)?
        }
        let state = root.join("current.json");
        ensure!(!state.is_symlink(), "INVALID_CURRENT_STATE");
        let old = db::read(&state, json!({}))?;
        let project = format!("orch-{}", &digest(format!("{owner}:{app}"))[..24]);
        let previous = old["instance_id"].as_str();
        let installed = old["version"].is_string();
        if t["action"] == "uninstall" {
            if let Some(key) = previous {
                self.remove_instance(key).await?
            } else if installed {
                let (dir, bundle) = self.previous(&root, app, &old)?;
                self.configure(&dir, owner_key, &bundle)?;
                self.compose(&dir, &project, false, &bundle).await?;
                for f in fs::read_dir(&root)? {
                    let p = f?.path();
                    if !p.is_symlink() && p.join("runtime.env").is_file() {
                        fs::remove_file(p.join("runtime.env"))?
                    }
                }
            }
            db::save(&state, &json!({}))?;
            return Ok(success(json!({"version":ver})));
        }
        ensure!(
            matches!(text(&t["action"]), "install" | "upgrade"),
            "INVALID_ACTION"
        );
        let data = self.fetch(app, ver).await?;
        let bundle = self.verify(&data, app, ver, t["payload"]["release_digest"].as_str())?;
        let r = &bundle["runtime"];
        let agent = r["kind"] == "AgentRuntime";
        ensure!(
            !installed || previous.is_some() == agent,
            "RELEASE_KIND_CHANGED"
        );
        let hash = text(&data["release_digest"]);
        let name = format!("{ver}-{}", &hash[7..]);
        let dir = root.join(&name);
        let mut current = select(&data, "app_id version release_digest");
        current["release_dir"] = json!(name);
        current["updated_at"] = json!(Utc::now().timestamp());
        if !dir.exists() {
            let tmp = tempfile::Builder::new()
                .prefix(".stage-")
                .tempdir_in(&root)?;
            for (k, v) in data["files"].as_object().unwrap() {
                write_private(&tmp.path().join(k), text(v).as_bytes())?
            }
            db::save(&tmp.path().join("release.json"), &current)?;
            self.verify_directory(tmp.path(), app, &current)?;
            fs::rename(tmp.path(), &dir)?;
        } else {
            self.previous(&root, app, &current)?;
        }
        if agent {
            let rt = text(&r["runtime_type"]);
            let key = format!("{rt}-{app}-{}", &owner_key[..12]);
            if let Some(old_key) = previous
                && old["release_digest"] != hash
            {
                self.remove_instance(old_key).await?;
                db::save(&state, &json!({}))?
            }
            self.post("runtime/instances",json!({
                "owner_id": owner,
                "runtime_type": rt,
                "instance_id": key,
                "create_payload": bundle["create_payload"],
                "target_hub_id": self.a.value("HUB_WORKER_TARGET_HUB_ID").filter(|s|!s.is_empty())
            }),None).await?;
            current["instance_id"] = json!(key);
            current["runtime"] = json!(rt);
        } else {
            let port = r["service"]["host_port"].as_u64().unwrap() as u16;
            ensure!(
                old["host_port"] == port
                    || std::net::TcpListener::bind(("127.0.0.1", port)).is_ok(),
                "HOST_PORT_OCCUPIED"
            );
            self.configure(&dir, owner_key, &bundle)?;
            if self.compose(&dir, &project, true, &bundle).await.is_err() {
                let _ = self.compose(&dir, &project, false, &bundle).await;
                let restored = if let Ok((path, b)) = self.previous(&root, app, &old) {
                    self.configure(&path, owner_key, &b).is_ok()
                        && self.compose(&path, &project, true, &b).await.is_ok()
                } else {
                    false
                };
                return Ok(json!({
                    "outcome": "failed",
                    "result_code": "DEPLOYMENT_FAILED",
                    "metadata": {"rollback_succeeded":restored,"rollback_version":old["version"]}
                }));
            }
            current["runtime"] = json!("compose");
            current["host_port"] = json!(port);
        }
        db::save(&state, &current)?;
        current["health"] = json!(true);
        Ok(success(current))
    }
}
