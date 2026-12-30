//! Verify exact Node releases before writing files or selecting an execution target.
use super::*;
use ed25519_dalek::{Signature, VerifyingKey, pkcs8::DecodePublicKey};
use regex::Regex;
use std::collections::HashSet;
pub(super) const SOURCES: &str = "APP_URL DB_HOST DB_PORT DB_DATABASE DB_USERNAME DB_PASSWORD DB_PREFIX REDIS_HOST REDIS_PORT REDIS_PASSWORD SEARCH_HOST SEARCH_PORT S3_ENDPOINT S3_BUCKET S3_PREFIX S3_ACCESS_KEY_ID S3_SECRET_ACCESS_KEY";
fn fields(v: &V, allowed: &str) -> bool {
    v.is_object() && &select(v, allowed) == v
}
fn has(names: &str, k: &str) -> bool {
    names.split_whitespace().any(|s| s == k)
}
pub(super) fn app_id(s: &str) -> bool {
    Regex::new("^[a-z][a-z0-9-]{1,63}$").unwrap().is_match(s)
}
pub(super) fn version(s: &str) -> bool {
    Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$")
        .unwrap()
        .is_match(s)
}
pub(super) fn checksum(v: &V) -> A<String> {
    let mut fields: Vec<_> = v
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("INVALID_CHECKSUMS"))?
        .iter()
        .collect();
    fields.sort_by(|(x, _), (y, _)| x.encode_utf16().cmp(y.encode_utf16()));
    let canon = fields
        .iter()
        .map(|(k, v)| format!("{}:{v}", json!(k)))
        .collect::<Vec<_>>()
        .join(",");
    Ok(format!("sha256:{}", digest(format!("{{{canon}}}"))))
}
fn agent(r: &V, name: &str) -> A<V> {
    ensure!(
        fields(
            r,
            "api_version kind app_id version runtime_type deployment_mode schedule task openclaw model"
        ),
        "INVALID_AGENT_RUNTIME"
    );
    let rt = text(&r["runtime_type"]);
    let mut p = json!({
        "name": name.chars().take(128).collect::<String>(),
        "model": r["model"],
        "deployment_mode": r["deployment_mode"].as_str().unwrap_or("scheduled"),
        "schedule": r["schedule"]
    });
    if rt == "openclaw" {
        ensure!(
            r["task"].is_null()
                && fields(&r["openclaw"], "kind template")
                && r["openclaw"]["kind"] == "whatsapp",
            "INVALID_AGENT_CHANNEL"
        );
        p["kind"] = json!("whatsapp");
        p["template"] = r["openclaw"]["template"].clone()
    } else {
        ensure!(
            matches!(rt, "codex" | "claude-code")
                && r["openclaw"].is_null()
                && fields(
                    &r["task"],
                    "prompt codex_sandbox claude_permission_mode run_timeout_seconds"
                ),
            "INVALID_AGENT_TASK"
        );
        p["kind"] = json!("cli_task");
        p.as_object_mut()
            .unwrap()
            .extend(r["task"].as_object().unwrap().clone());
    }
    protocol::validate_create(rt, &p)?;
    Ok(p)
}
fn compose(r: &V, source: &str) -> A<V> {
    ensure!(
        r["kind"] == "Runtime"
            && fields(
                r,
                "api_version kind app_id version image service healthcheck dependencies environment"
            ),
        "INVALID_RUNTIME"
    );
    let svc = &r["service"];
    let name = text(&svc["name"]);
    let host = svc["host_port"].as_u64().unwrap_or_default();
    let port = svc["container_port"].as_u64().unwrap_or_default();
    ensure!(
        fields(svc, "name host_port container_port route_prefix")
            && Regex::new("^[a-z][a-z0-9-]{0,63}$")?.is_match(name)
            && (1024..=65535).contains(&host)
            && (1..=65535).contains(&port)
            && svc["route_prefix"] == format!("/apps/{}/", text(&r["app_id"])),
        "INVALID_SERVICE"
    );
    ensure!(
        Regex::new(r"^[a-zA-Z0-9._/:-]+@sha256:[a-f0-9]{64}$")?.is_match(text(&r["image"])),
        "UNPINNED_IMAGE"
    );
    let h = &r["healthcheck"];
    let path = text(&h["path"]);
    ensure!(
        fields(h, "protocol path timeout_seconds success_codes")
            && matches!(text(&h["protocol"]), "http" | "https")
            && path.starts_with('/')
            && path.len() <= 1024
            && path
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'#' && b != b'\\')
            && h["timeout_seconds"]
                .as_u64()
                .is_some_and(|n| (1..=300).contains(&n)),
        "INVALID_HEALTHCHECK"
    );
    if let Some(c) = h.get("success_codes") {
        ensure!(
            !list(c).is_empty()
                && list(c)
                    .iter()
                    .all(|x| x.as_u64().is_some_and(|n| (100..=599).contains(&n))),
            "INVALID_HEALTHCHECK"
        )
    }
    let mut names = HashSet::new();
    let pattern = Regex::new("^[A-Z][A-Z0-9_]{0,63}$")?;
    for k in ["environment", "dependencies"] {
        ensure!(r.get(k).is_none_or(V::is_array), "INVALID_RUNTIME")
    }
    for e in list(&r["environment"]) {
        ensure!(
            fields(e, "name from_env required")
                && e["required"].is_boolean()
                && has(SOURCES, text(&e["from_env"]))
                && names.insert(text(&e["name"]))
                && pattern.is_match(text(&e["name"])),
            "INVALID_ENVIRONMENT"
        )
    }
    for d in list(&r["dependencies"]) {
        ensure!(
            fields(d, "capability required")
                && d["required"].is_boolean()
                && has(
                    "project-api mysql redis manticore object-storage",
                    text(&d["capability"])
                ),
            "INVALID_DEPENDENCY"
        )
    }
    ensure!(
        source.len() <= 65536 && !source.contains(['&', '*', '!', '%']),
        "INVALID_COMPOSE"
    );
    let doc: V = serde_yaml::from_str(source)?;
    let services = &doc["services"];
    let item = &services[name];
    let ports = json!([format!("127.0.0.1:{host}:{port}")]);
    ensure!(
        fields(&doc, "services version")
            && services.as_object().is_some_and(|m| m.len() == 1)
            && fields(item, "image env_file ports restart")
            && item["image"] == r["image"]
            && item["ports"] == ports,
        "INVALID_COMPOSE"
    );
    ensure!(
        item.get("env_file")
            .is_none_or(|e| e == "runtime.env"
                || e.is_array() && list(e).iter().all(|v| v == "runtime.env"))
            && item.get("restart").is_none_or(|v| matches!(
                text(v),
                "no" | "always" | "on-failure" | "unless-stopped"
            )),
        "INVALID_COMPOSE"
    );
    // Generate a closed set of fields. Never execute publisher-supplied YAML.
    Ok(json!({
        "services": {
            (name): {
                "image": r["image"],
                "env_file": ["runtime.env"],
                "ports": ports,
                "read_only": true,
                "cap_drop": ["ALL"],
                "security_opt": ["no-new-privileges:true"],
                "pids_limit": 256,
                "mem_limit": "512m",
                "cpus": 1.0,
                "tmpfs": ["/tmp"],
                "restart": "unless-stopped"
            }
        }
    }))
}
impl Worker {
    pub(super) fn verify(&self, data: &V, app: &str, ver: &str, expected: Option<&str>) -> A<V> {
        ensure!(
            app_id(app) && version(ver) && data["version"] == ver && data["app_id"] == app,
            "RELEASE_IDENTITY_MISMATCH"
        );
        let files = data["files"]
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("INVALID_RELEASE_FILES"))?;
        let json_file = |k: &str| serde_json::from_str::<V>(text(&data["files"][k]));
        let sums = json_file("checksums.json")?;
        ensure!(
            files.len() <= 256 && sums.as_object().is_some_and(|m| m.len() + 2 == files.len()),
            "INVALID_CHECKSUMS"
        );
        for (k, v) in files {
            ensure!(
                v.is_string()
                    && text(v).len() <= 1048576
                    && !k.contains(['\\', '\0'])
                    && !k.split('/').any(|s| matches!(
                        s,
                        "" | "."
                            | ".env"
                            | ".."
                            | "release.json"
                            | "runtime.compose.yaml"
                            | "runtime.compose.yaml.tmp"
                            | "runtime.env"
                    )),
                "INVALID_RELEASE_FILE"
            );
            if !matches!(k.as_str(), "signature.json" | "checksums.json") {
                ensure!(sums[k] == digest(text(v)), "CHECKSUM_MISMATCH")
            }
        }
        let hash = checksum(&sums)?;
        ensure!(
            data["release_digest"] == hash && expected.is_none_or(|s| s == hash),
            "RELEASE_DIGEST_MISMATCH"
        );
        let sig = json_file("signature.json")?;
        ensure!(
            sig["algorithm"] == "ed25519" && sig["signed_digest"] == hash,
            "INVALID_SIGNATURE"
        );
        let keys = self.a.map("NODE_TRUSTED_PUBLISHER_KEYS");
        let key = VerifyingKey::from_public_key_pem(text(&keys[text(&sig["key_id"])]))?;
        key.verify_strict(
            hash.as_bytes(),
            &Signature::from_slice(
                &base64::engine::general_purpose::STANDARD.decode(text(&sig["value"]))?,
            )?,
        )?;
        let app_doc = json_file("application.json")?;
        let m = &app_doc["metadata"];
        let spec = &app_doc["spec"];
        ensure!(
            app_doc["api_version"] == "yeying.app/v1"
                && app_doc["kind"] == "Application"
                && m["id"] == app
                && m["name"].is_object()
                && m["description"].is_object()
                && !text(&m["license"]).trim().is_empty()
                && spec["version"] == ver
                && spec["host"]["project"].is_string()
                && spec["host"]["protocol"].is_string()
                && spec["entries"].is_array()
                && json_file("config.schema.json")?.is_object()
                && json_file("permissions.json")?.is_object(),
            "INVALID_APPLICATION_MANIFEST"
        );
        let r = json_file("runtime.json")?;
        ensure!(
            r["api_version"] == "yeying.app/v1" && r["app_id"] == app && r["version"] == ver,
            "INVALID_RUNTIME"
        );
        let mut out = json!({"runtime":r});
        if r["kind"] == "AgentRuntime" {
            ensure!(!files.contains_key("compose.yaml"), "AMBIGUOUS_RELEASE");
            let names = &m["name"];
            let name = names["en-US"]
                .as_str()
                .or_else(|| names.as_object()?.values().find_map(V::as_str))
                .unwrap_or(app);
            out["create_payload"] = agent(&r, name)?;
        } else {
            out["compose"] = compose(&r, text(&data["files"]["compose.yaml"]))?
        }
        Ok(out)
    }
    pub(super) async fn fetch(&self, app: &str, ver: &str) -> A<V> {
        ensure!(
            app_id(app) && version(ver),
            "EXACT_RELEASE_VERSION_REQUIRED"
        );
        let limit = self
            .a
            .num("NODE_MAX_RELEASE_BYTES", 4194304)
            .clamp(1024, 33554432) as usize;
        let base = self.a.get("NODE_REGISTRY_URL", "").trim_end_matches('/');
        let mut resp = self
            .a
            .http
            .get(format!("{base}/api/v1/runtime/releases/{app}/{ver}"))
            .timeout(Wait::from_secs(
                self.a.num("NODE_REQUEST_TIMEOUT_SECONDS", 15).clamp(1, 300) as u64,
            ))
            .bearer_auth(self.a.get("NODE_RUNTIME_TOKEN", ""))
            .header(
                "X-YeYing-Instance",
                self.a.get("NODE_RUNTIME_INSTANCE_ID", ""),
            )
            .header(
                "X-YeYing-Agent",
                self.a.get("NODE_RUNTIME_AGENT_ID", "orchestrator"),
            )
            .send()
            .await?
            .error_for_status()?;
        let mut raw = vec![];
        while let Some(chunk) = resp.chunk().await? {
            ensure!(raw.len() + chunk.len() <= limit, "RELEASE_TOO_LARGE");
            raw.extend_from_slice(&chunk)
        }
        let mut body: V = serde_json::from_slice(&raw)?;
        ensure!(body["code"] == 200, "INVALID_NODE_RESPONSE");
        Ok(body["data"].take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{
        Signer, SigningKey,
        pkcs8::{EncodePublicKey, spki::der::pem::LineEnding},
    };
    fn signed() -> (Worker, V) {
        let key = SigningKey::from_bytes(&[5; 32]);
        let pem = key
            .verifying_key()
            .to_public_key_pem(LineEnding::LF)
            .unwrap();
        let a = App::new(
            HashMap::from([(
                "NODE_TRUSTED_PUBLISHER_KEYS".into(),
                json!({"publisher":pem}).to_string(),
            )]),
            PathBuf::new(),
        )
        .unwrap();
        let w = Worker {
            a,
            id: "worker".into(),
            lease: 60,
        };
        let r = json!({
            "api_version": "yeying.app/v1",
            "kind": "AgentRuntime",
            "runtime_type": "codex",
            "version": "1.2.3",
            "app_id": "demo",
            "schedule": {"kind":"interval","seconds":60},
            "task": {"prompt":"check"}
        });
        let app = json!({
            "api_version": "yeying.app/v1",
            "kind": "Application",
            "metadata": {"id":"demo","license":"MIT","name":{"en-US":"Demo"},"description":{}},
            "spec": {"version":"1.2.3","host":{"project":"test","protocol":"v1"},"entries":[]}
        });
        let mut files = json!({
            "application.json":app.to_string(),
            "runtime.json":r.to_string(),
            "config.schema.json":"{}",
            "permissions.json":"{}"
        });
        let mut sums = json!({});
        for (k, v) in files.as_object().unwrap() {
            sums[k] = json!(digest(text(v)))
        }
        let hash = checksum(&sums).unwrap();
        files["checksums.json"] = json!(sums.to_string());
        files["signature.json"]=json!(json!({
            "algorithm": "ed25519",
            "key_id": "publisher",
            "signed_digest": hash,
            "value": base64::engine::general_purpose::STANDARD.encode(key.sign(hash.as_bytes()).to_bytes())
        }).to_string());
        (
            w,
            json!({"app_id":"demo","version":"1.2.3","release_digest":hash,"files":files}),
        )
    }
    #[test]
    fn signed_release_and_exact_digest() {
        let (w, data) = signed();
        let result = w.verify(&data, "demo", "1.2.3", None).unwrap();
        assert_eq!(result["create_payload"]["kind"], "cli_task");
        for (app, v, hash) in [
            ("demo", "latest", None),
            ("other", "1.2.3", None),
            ("demo", "1.2.3", Some("wrong")),
        ] {
            assert!(w.verify(&data, app, v, hash).is_err())
        }
    }
    #[test]
    fn reject_inconsistent_release_files() {
        let (w, data) = signed();
        for k in [
            "signature.json",
            "permissions.json",
            "../other",
            "runtime.env",
            "runtime.json",
            "checksums.json",
        ] {
            let mut copy = data.clone();
            copy["files"][k] = json!("modified");
            assert!(w.verify(&copy, "demo", "1.2.3", None).is_err())
        }
    }
    #[test]
    fn strict_runtime_contract() {
        let base = json!({
            "runtime_type": "claude-code",
            "task": {"prompt":"check"},
            "deployment_mode": "scheduled",
            "schedule": {"kind":"interval","seconds":60}
        });
        assert!(agent(&base, "test").is_ok());
        for field in ["model_api_key", "command", "codex_sandbox", "env"] {
            let mut r = base.clone();
            r["task"][field] = json!("anything");
            assert!(agent(&r, "test").is_err())
        }
    }
    #[test]
    fn restricted_compose() {
        let image = format!("demo@sha256:{}", "a".repeat(64));
        let r = json!({
            "kind": "Runtime",
            "app_id": "demo",
            "image": image,
            "service": {"name":"app","host_port":8081,"container_port":80,"route_prefix":"/apps/demo/"},
            "healthcheck": {"protocol":"http","path":"/","timeout_seconds":60}
        });
        let source =
            format!("services:\n  app:\n    image: {image}\n    ports: ['127.0.0.1:8081:80']\n");
        let result = compose(&r, &source).unwrap();
        let service = &result["services"]["app"];
        assert_eq!(service["env_file"], json!(["runtime.env"]));
        assert_eq!(service["read_only"], true);
        assert_eq!(service["cap_drop"], json!(["ALL"]));
        assert_eq!(service["security_opt"], json!(["no-new-privileges:true"]));
        assert_eq!(service["pids_limit"], 256);
        assert_eq!(service["mem_limit"], "512m");
        assert_eq!(service["cpus"], 1.0);
        assert_eq!(service["tmpfs"], json!(["/tmp"]));
        for bad in [
            "    volumes: []",
            "    privileged: true",
            "    network_mode: host",
            "    env_file: secret",
            "    command: tool",
            "    image: duplicate",
        ] {
            assert!(compose(&r, &format!("{source}{bad}")).is_err())
        }
        assert!(compose(&r, &source.replace("127.0.0.1", "0.0.0.0")).is_err());
    }
}
