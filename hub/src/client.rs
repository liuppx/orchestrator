//! Backend transport, heartbeat, inventory and synchronization loop.
use super::*;

pub(super) struct ServerFeatures {
    definitions: Option<Vec<V>>,
    cron: CronSupport,
    discovery_issues: bool,
    interval_anchor: bool,
    system_tasks: bool,
    rotation_due: bool,
}

#[derive(Clone, Copy)]
enum CronSupport {
    None,
    Latest,
    History,
}

impl Client {
    pub(super) fn token(&self) -> A<String> {
        private(&self.credential)?;
        let token = fs::read_to_string(&self.credential)?.trim().to_owned();
        ensure!(
            token.len() >= 32 && !token.contains(['\n', '\r']),
            "invalid credential"
        );
        Ok(token)
    }
    pub(super) async fn request(&self, method: Method, path: &str, body: V) -> A<V> {
        self.authenticated_request(method, path, body, &self.token()?)
            .await
    }
    pub(super) async fn authenticated_request(
        &self,
        method: Method,
        path: &str,
        body: V,
        token: &str,
    ) -> A<V> {
        let mut req = self
            .a
            .http
            .request(method, format!("{}/{path}", self.base))
            .timeout(Wait::from_secs(
                self.a
                    .num("HUB_CLIENT_REQUEST_TIMEOUT_SECONDS", 15)
                    .clamp(1, 25) as u64,
            ))
            .bearer_auth(token);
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
    pub(super) async fn heartbeat(&self) -> A<ServerFeatures> {
        let host = sysinfo::System::host_name()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "local".into());
        let resources = self
            .sampler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot();
        let reply = self.request(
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
        let cron = if reply["supports_cron_history"] == true {
            CronSupport::History
        } else if reply["supports_cron_observation"] == true {
            CronSupport::Latest
        } else {
            CronSupport::None
        };
        Ok(ServerFeatures {
            cron,
            definitions: (reply["supports_task_templates"] == true)
                .then(|| list(&reply["task_definitions"]).to_vec()),
            system_tasks: reply["supports_system_tasks"] == true,
            rotation_due: reply["credential_rotation_due"] == true,
            discovery_issues: reply["supports_discovery_issues"] == true,
            interval_anchor: reply["supports_interval_anchor"] == true,
        })
    }
    pub(super) fn operations(&self) -> A<&operations::Operations> {
        self.ops
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("operations adapter disabled"))
    }
    pub(super) fn items(&self) -> A<Vec<V>> {
        let mut items = vec![];
        for ad in &self.adapters {
            let rt = text(&ad["runtime_type"]);
            if rt == protocol::OPS {
                if let Some(ops) = &self.ops {
                    items.extend(ops.items());
                }
            } else if rt == "simulated" {
                items.push(json!({
                    "runtime_type": rt,
                    "instance_id": "simulated-1",
                    "display_name": "Simulated Runtime",
                    "observed_state": state::read(&self.dir.join("simulated.json"),json!("stopped"))?,
                    "observed_at": Utc::now(),
                    "capabilities": ad["capabilities"]
                }));
            } else {
                items.extend(self.discover(rt)?);
            }
        }
        Ok(items)
    }
    async fn inventory(&mut self, db: &mut Conn, features: &ServerFeatures) -> A<()> {
        let rev = meta(db, "inventory_revision").await?.parse::<i32>()? + 1;
        let mut items = self.items()?;
        if let Some(ops) = &self.ops {
            ops.probe(&mut items).await?;
            if features.interval_anchor {
                for item in &mut items {
                    if item["runtime_type"] == protocol::OPS
                        && item["workload_type"] == "task"
                        && item["schedule"]["kind"] == "interval"
                        && item["observed_state"] == "running"
                        && let Some(since) = ops.enabled(text(&item["instance_id"]))
                    {
                        item["schedule_enabled_at"] = json!(since);
                    }
                }
            }
        }
        let mut issues = Vec::new();
        if let Some(source) = &self.discovery {
            issues = source.inventory(db, &mut items).await?;
            // External schedules are inventory-only. Never expose them to self.schedules().
            if !matches!(features.cron, CronSupport::None) {
                items.extend(source.cron_items().map(|mut item| {
                    if matches!(features.cron, CronSupport::Latest) {
                        let obs = &mut item["cron_observation"];
                        if let Some(report) = obs.get_mut("report") {
                            *report = select(report, "status updated_at exit_code");
                        }
                        obs.as_object_mut().unwrap().remove("previous");
                    }
                    item
                }));
            }
        }
        let mut body = json!({"protocol_version":"1.0","revision":rev,"captured_at":Utc::now(),"instances":items});
        if features.definitions.is_some()
            && let Some(ops) = &self.ops
        {
            body["task_templates"] = V::Array(ops.advertised());
        }
        if features.system_tasks
            && let Some(scan) = self.task_scanner.snapshot().await
        {
            body["system_task_scan"] = scan;
        }
        if features.discovery_issues && !issues.is_empty() {
            body["discovery_issues"] = V::Array(issues);
        }
        set(db, "inventory_revision", &rev.to_string()).await?;
        let ack = self.request(Method::PUT, "inventory", body).await?;
        ensure!(ack["accepted_revision"] == rev, "incorrect inventory ack");
        Ok(())
    }
    pub(super) fn mark_ready(&self) {
        let marker = format!("{} {}\n", std::process::id(), Utc::now().timestamp());
        if let Err(e) = write_private(&self.dir.join("ready"), marker.as_bytes()) {
            eprintln!("Failed to record Hub readiness: {e}");
        }
    }
    async fn claim(&self) -> A<V> {
        self.request(Method::POST, "commands:claim?limit=1", json!({}))
            .await
    }
    pub(super) async fn cycle(&mut self, db: &mut Conn) -> A<()> {
        // Retry staged confirmations before authenticating. Back off on a broken
        // rotation route without delaying normal work with a still-valid token.
        let retry = self
            .rotation_retry
            .is_none_or(|when| tokio::time::Instant::now() >= when);
        if retry {
            self.rotation_retry = None;
            if let Err(error) = self.resume_rotation().await {
                eprintln!("Hub credential confirmation deferred: {error}");
                self.rotation_retry = Some(tokio::time::Instant::now() + Wait::from_secs(30));
            }
        }
        let features = self.heartbeat().await?;
        if let Some(ops) = self.ops.as_mut() {
            ops.reconcile(features.definitions.as_deref().unwrap_or_default())?;
        }
        if retry && features.rotation_due {
            match self.prepare_rotation().await {
                Ok(()) => self.rotation_retry = None,
                Err(error) => {
                    eprintln!("Hub credential rotation deferred: {error}");
                    self.rotation_retry = Some(tokio::time::Instant::now() + Wait::from_secs(30));
                }
            }
        }
        flush(self, db).await?;
        self.inventory(db, &features).await?;
        let res = self.claim().await?;
        self.mark_ready();
        for c in list(&res["commands"]) {
            self.command(db, c).await?;
            flush(self, db).await?;
            self.inventory(db, &features).await?;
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
