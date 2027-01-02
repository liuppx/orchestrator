//! Opt-in PostgreSQL tests. Only touch a fresh, randomly named schema.
use axum::{Json, Router, routing::post};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use chrono::{Duration, Utc};
use ed25519_dalek::{Signer, SigningKey};
use orchestrator::{App, db, router};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgPool, query as q, query_scalar as scalar};
use std::{collections::HashMap, env, fs, os::unix::fs::PermissionsExt, path::Path};
use tokio::{net::TcpListener, process::Command};
use uuid::Uuid;

// The production binary enforces one Hub per host, including --once.
static HUB_PROCESS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// Cargo exposes CARGO_BIN_EXE only for binaries in this package. Resolve the
// sibling package once, and only for tests which actually run a Hub process.
fn hub_binary() -> &'static str {
    static BINARY: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let build = std::process::Command::new(env!("CARGO"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "build",
                "--locked",
                "-p",
                "orchestrator-machine-hub",
                "--message-format=json-render-diagnostics",
            ])
            .stderr(std::process::Stdio::inherit())
            .output()
            .expect("build Hub");
        assert!(build.status.success(), "Hub build failed");
        String::from_utf8(build.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<V>(line).ok())
            .find(|artifact| {
                artifact["target"]["name"] == "orchestrator-machine-hub"
                    && artifact["executable"].is_string()
            })
            .expect("Hub executable")["executable"]
            .as_str()
            .unwrap()
            .to_owned()
    });
    &BINARY
}

const WALLET: &str = "0x1234567890123456789012345678901234567890";
const DID: &str = "did:yeying:wid_12345678901234567890123456789012";
const SCOPE: [&str; 4] = [
    "identity.basic",
    "identity.wallet",
    "identity.username",
    "identity.email",
];
async fn request(req: RequestBuilder, expected: u16) -> V {
    let res = req.send().await.unwrap();
    let status = res.status();
    let raw = res.text().await.unwrap();
    assert_eq!(status, expected, "{raw}");
    serde_json::from_str(&raw).unwrap_or_default()
}
async fn serve(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}
struct Lab {
    url: String,
    base: String,
    pg: PgPool,
    app: App,
    schema: String,
    root: tempfile::TempDir,
    http: Client,
}
impl Lab {
    async fn setup() -> Self {
        Self::with_enrollment(false).await
    }
    async fn with_enrollment(enabled: bool) -> Self {
        Self::with_service_adopter(enabled, WALLET, None).await
    }
    async fn with_service_adopter(
        enabled: bool,
        operator_wallet: &str,
        adopter_wallet: Option<&str>,
    ) -> Self {
        let mut dsn = reqwest::Url::parse(
            &env::var("ORCHESTRATOR_TEST_DATABASE_URL")
                .expect("provide ORCHESTRATOR_TEST_DATABASE_URL"),
        )
        .unwrap();
        let schema = format!("test_{}", Uuid::new_v4().simple());
        let public = PgPool::connect(dsn.as_str()).await.unwrap();
        q(&format!("CREATE SCHEMA {schema}"))
            .execute(&public)
            .await
            .unwrap();
        dsn.query_pairs_mut()
            .append_pair("options[search_path]", &schema);
        let pg = PgPool::connect(dsn.as_str()).await.unwrap();
        assert_eq!(
            scalar::<_, String>("select current_schema()")
                .fetch_one(&pg)
                .await
                .unwrap(),
            schema
        );
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("backend")).unwrap();
        let node = identity_server(root.path()).await;
        let mut vars = HashMap::from([
            ("HUB_SESSION_SECRET".into(), "test-session".into()),
            ("HUB_DATABASE_URL".into(), dsn.to_string()),
            ("HUB_ADMIN_TOKEN".into(), "test-admin".into()),
            ("HUB_INTERNAL_TOKEN".into(), "test-project".into()),
            ("HUB_WORKER_TOKEN".into(), "test-worker".into()),
            (
                "HUB_MACHINE_OPERATORS".into(),
                json!({"ops":[operator_wallet]}).to_string(),
            ),
            ("IDENTITY_NODE_URL".into(), node),
            ("IDENTITY_APP_ID".into(), "local-test".into()),
            (
                "IDENTITY_TRUST_DIR".into(),
                root.path().display().to_string(),
            ),
        ]);
        if enabled {
            vars.insert("HUB_ENROLLMENT_ADMINS".into(), json!([WALLET]).to_string());
            vars.insert(
                "HUB_PUBLIC_BASE_URL".into(),
                "https://control.example.org/".into(),
            );
            vars.insert(
                "HUB_MACHINE_OPERATORS".into(),
                json!({"ops":[operator_wallet],"reserved":[]}).to_string(),
            );
        }
        if let Some(wallet) = adopter_wallet {
            vars.insert(
                "HUB_MACHINE_ADOPTERS".into(),
                json!({"ops":[wallet]}).to_string(),
            );
        }
        let app = App::new(vars, root.path().to_owned()).unwrap();
        db::migrate(&app).await.unwrap();
        db::migrate(&app).await.unwrap();
        let base = serve(router(app.clone())).await;
        Self {
            url: dsn.to_string(),
            base,
            pg,
            app,
            schema,
            root,
            http: Client::new(),
        }
    }
    async fn cleanup(self) {
        q(&format!("DROP SCHEMA {} CASCADE", self.schema))
            .execute(&self.pg)
            .await
            .unwrap();
    }
    fn get(&self, p: &str) -> RequestBuilder {
        self.http.get(format!("{}/api/v1/{p}", self.base))
    }
    fn post(&self, p: &str, v: V) -> RequestBuilder {
        self.http.post(format!("{}/api/v1/{p}", self.base)).json(&v)
    }
    fn worker(&self, p: &str, v: V) -> RequestBuilder {
        self.post(&format!("internal/tasks/{p}"), v)
            .bearer_auth("test-worker")
            .header("x-worker-id", "worker")
    }
    async fn login(&self) -> String {
        let session = request(
            self.post("public/auth/identity/login/session?avatar=0", json!({})),
            200,
        )
        .await;
        let data = &session["data"];
        let key = SigningKey::from_bytes(&[33; 32]);
        let mut doc = json!({
            "version": 1,
            "id": DID,
            "controllers": [{"controllerId":"key","status":"active","purposes":["manage","authentication"],"publicKey":B64.encode(key.verifying_key().to_bytes())}]
        });
        let sign = |v: &V, kind: &str, purpose: &str| {
            json!({
                "type": kind,
                "purpose": purpose,
                "verificationMethod": format!("{DID}#key"),
                "proofValue": B64.encode(key.sign(v.to_string().as_bytes()).to_bytes())
            })
        };
        doc["proof"] = sign(&doc, "YeyingIdentityDocumentProofV1", "manage");
        let tokens = credentials()
            .iter()
            .map(|v| v["credential"].clone())
            .collect::<Vec<_>>();
        let mut presentation = json!({
            "version": 1,
            "holder": DID,
            "audience": data["audience"],
            "nonce": data["nonce"],
            "issuedAt": Utc::now(),
            "expiresAt": Utc::now()+Duration::minutes(1),
            "scopes": SCOPE,
            "identityDocument": doc,
            "walletProof": {"address":WALLET,"chainKey":"eip155:1"},
            "credentials": tokens
        });
        presentation["proof"] = sign(
            &presentation,
            "YeyingIdentityPresentationProofV1",
            "authentication",
        );
        let body = json!({"session_id":data["session_id"],"presentation":presentation});
        let verify = || self.post("public/auth/identity/login/verify", body.clone());
        let res = verify().send().await.unwrap().error_for_status().unwrap();
        let cookie = res.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        assert_eq!(res.json::<V>().await.unwrap()["data"]["username"], "alice");
        request(verify(), 401).await;
        cookie
    }
    async fn enroll(&self, hub: &str) {
        let body = request(
            self.post(&format!("internal/hubs/{hub}/credentials"), json!({}))
                .bearer_auth("test-admin"),
            200,
        )
        .await;
        let file = self.root.path().join(hub);
        fs::write(&file, body["token"].as_str().unwrap()).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap()
    }
    fn command(&self, exe: &str) -> Command {
        let mut cmd = Command::new(exe);
        cmd.env_clear()
            .env("PATH", env::var("PATH").unwrap())
            .env("HOME", self.root.path())
            .current_dir(self.root.path());
        cmd
    }
    async fn cycle(&self, hub: &str, args: &[&str]) {
        let _guard = HUB_PROCESS.lock().await;
        let root = self.root.path();
        let res = self
            .command(hub_binary())
            .env("HUB_BACKEND_URL", &self.base)
            .env("HUB_ID", hub)
            .env("HUB_CREDENTIAL_FILE", root.join(hub))
            .env("HUB_CODEX_BIN", root.join("mock-cli"))
            .env("HUB_CLAUDE_CODE_BIN", root.join("mock-cli"))
            .args(args)
            .arg("--once")
            .output()
            .await
            .unwrap();
        assert!(
            res.status.success(),
            "{}",
            String::from_utf8_lossy(&res.stderr)
        )
    }
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn expired_service_log_results_are_purged_from_commands_and_events() {
    let lab = Lab::setup().await;
    lab.enroll("ops").await;
    let cookie = lab.login().await;
    let command_id = Uuid::new_v4();
    let event_id = Uuid::new_v4();
    let expired = Utc::now() - Duration::hours(25);
    let result = json!({
        "kind":"service_logs","source":"systemd_journal","unit":"tester-control.service",
        "lines":"sensitive sample","line_count":1,"truncated":false
    });
    q("INSERT INTO machine_hub_commands
         (id, hub_id, target_instance_id, runtime_type, operation, idempotency_key,
          desired_revision, attempt, trace_id, issued_at, expires_at, status,
          result_json, created_at, updated_at)
       VALUES ($1, 'ops', 'tester', $2, 'get_instance_logs', $3, 1, 1, $4,
          $5, $5, 'succeeded', $6, $5, $5)")
    .bind(command_id.to_string())
    .bind("yeying-operations")
    .bind(format!("test:{}", command_id.simple()))
    .bind(format!("test:{}", command_id.simple()))
    .bind(expired)
    .bind(json!({"phase":"succeeded","result":result}))
    .execute(&lab.pg)
    .await
    .unwrap();
    q("INSERT INTO machine_hub_events
         (id, hub_id, event_id, sequence, event_type, payload, occurred_at, received_at)
       VALUES ($1, 'ops', $2, 1, 'command', $3, $4, $4)")
    .bind(Uuid::new_v4().to_string())
    .bind(event_id.to_string())
    .bind(json!({"command_id":command_id.to_string(),"result":result}))
    .bind(expired)
    .execute(&lab.pg)
    .await
    .unwrap();
    let detail = request(
        lab.get(&format!("public/machines/ops/commands/{command_id}"))
            .header("cookie", &cookie),
        200,
    )
    .await;
    assert!(detail["result"].is_null());
    db::purge_service_log_results(&lab.app).await.unwrap();
    let command: V = scalar("SELECT result_json FROM machine_hub_commands WHERE id=$1")
        .bind(command_id.to_string())
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    let event: V = scalar("SELECT payload FROM machine_hub_events WHERE event_id=$1")
        .bind(event_id.to_string())
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    assert!(command["result"].is_null());
    assert!(event["result"].is_null());
    lab.cleanup().await;
}
fn credentials() -> Vec<V> {
    let signing = SigningKey::from_bytes(&[7; 32]);
    [("WalletAccountCredential",json!({
        "address": WALLET,
        "chainKey": "eip155:1"
    })),("UsernameCredential",json!({"username":"alice"})),("EmailCredential",json!({"email":"alice@example.test"}))].into_iter().map(|(name,mut subject)|{
 subject["id"]=json!(DID);let head=B64.encode(br#"{"alg":"EdDSA","kid":"test"}"#);let payload=B64.encode(json!({"iss":"issuer","sub":DID,"jti":name,"exp":Utc::now().timestamp()+300,"vc":{"type":["VerifiableCredential",name],"credentialSubject":subject}}).to_string());
 let msg=format!("{head}.{payload}");json!({"credential":format!("{msg}.{}",B64.encode(signing.sign(msg.as_bytes()).to_bytes()))})
 }).collect()
}
async fn identity_server(root: &Path) -> String {
    let issuer = SigningKey::from_bytes(&[7; 32]);
    let meta = json!({"issuer":"issuer"}).to_string();
    let keys=json!({"keys":[{"kid":"test","kty":"OKP","crv":"Ed25519","x":B64.encode(issuer.verifying_key().to_bytes())}]}).to_string();
    let manifest = json!({
        "issuer": "issuer",
        "metadataSha256": hex::encode(Sha256::digest(&meta)),
        "jwksSha256": hex::encode(Sha256::digest(&keys))
    });
    for (k, v) in [
        ("issuer-metadata.json", meta),
        ("jwks.json", keys),
        ("manifest.json", manifest.to_string()),
    ] {
        fs::write(root.join(k), v).unwrap()
    }
    let cache = std::sync::Arc::new(std::sync::Mutex::new(V::Null));
    let saved = cache.clone();
    serve(Router::new().route("/api/v1/public/identity/authorize/request",post(move|Json(body):Json<V>|async move{
 *cache.lock().unwrap()=body.clone();Json(json!({
     "code": 0,
     "data": {"requestId":Uuid::new_v4().to_string(),"verifyUrl":format!("/verify/{}",body["state"].as_str().unwrap())}
 }))
 })).route("/api/v1/public/identity/authorize/exchange",post(move|Json(body):Json<V>|async move{
 let req=saved.lock().unwrap();assert_eq!(body["code"],"approved");assert_eq!(B64.encode(Sha256::digest(body["codeVerifier"].as_str().unwrap())),req["codeChallenge"]);
 Json(json!({"code":0,"data":{"state":req["state"],"did":DID,"walletAddress":WALLET,"scopes":SCOPE,"credentials":credentials()}}))
 }))).await
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn wallet_and_passport() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    let v = request(lab.get("public/auth/me").header("cookie", cookie), 200).await;
    assert_eq!(v["username"], "alice");
    assert_eq!(v["auth_method"], "wallet_identity");
    for cancel in [true, false] {
        let data = request(lab.post("public/auth/passport/sessions", json!({})), 200).await;
        let sid = data["session_id"].as_str().unwrap();
        let state = data["verify_url"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap();
        let route = format!("public/auth/passport/sessions/{sid}");
        let callback = format!("public/auth/passport/callback?state={state}&code=approved");
        assert_eq!(request(lab.get(&route), 200).await["status"], "pending");
        if cancel {
            request(lab.http.delete(format!("{}/api/v1/{route}", lab.base)), 200).await;
            request(lab.get(&callback), 410).await;
            continue;
        }
        request(lab.get(&callback), 200).await;
        request(lab.get(&callback), 410).await;
        let v = request(lab.get(&route), 200).await;
        assert_eq!(v["status"], "completed");
        assert_eq!(v["username"], "alice");
        assert_eq!(v["auth_method"], "passport");
    }
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn tasks_and_outbox() {
    let lab = Lab::setup().await;
    let body = json!({"app_id":"example","version":"1.2.3","idempotency_key":"unique","secret":"sensitive"});
    let install = || {
        lab.post("internal/project/agents/install", body.clone())
            .bearer_auth("test-project")
    };
    let task = request(install(), 200).await["data"]["task"].clone();
    assert!(!task.to_string().contains("sensitive"));
    assert_eq!(
        request(install(), 200).await["data"]["task"]["id"],
        task["id"]
    );
    let tid = task["id"].as_str().unwrap();
    request(
        lab.get(&format!("internal/tasks/{tid}"))
            .bearer_auth("test-project")
            .header("x-yeying-instance", "another"),
        404,
    )
    .await;
    let claim = || lab.worker("claim", json!({"limit":1,"lease_seconds":30}));
    let (a, b) = tokio::join!(request(claim(), 200), request(claim(), 200));
    assert_eq!(
        a["data"]["tasks"].as_array().unwrap().len() + b["data"]["tasks"].as_array().unwrap().len(),
        1
    );
    let transition = |p: &str, n: i32, body: V| {
        lab.worker(&format!("{tid}/{p}"), body)
            .header("x-worker-attempt", n)
    };
    request(transition("heartbeat", 1, json!({})), 200).await;
    request(transition("release", 1, json!({"reason":"retry"})), 200).await;
    assert_eq!(
        request(claim(), 200).await["data"]["tasks"][0]["attempts"],
        2
    );
    request(transition("result", 1, json!({"outcome":"success"})), 409).await;
    request(
        transition(
            "result",
            2,
            json!({"outcome":"succeeded","result_code":"OK"}),
        ),
        200,
    )
    .await;
    assert_eq!(
        request(
            lab.get("internal/installed").bearer_auth("test-project"),
            200
        )
        .await["data"][0]["status"],
        "installed"
    );
    let url = serve(Router::new().route(
        "/api/v1/public/tools/warehouse/call",
        post(|Json(body): Json<V>| async move {
            let mut a = body["arguments"].clone();
            assert_eq!(a["overwrite"], false);
            a["etag"] = json!("confirmed");
            Json(json!({"name":body["name"],"result":a}))
        }),
    ))
    .await;
    let status = lab
        .command(env!("CARGO_BIN_EXE_orchestrator-outbox-worker"))
        .env("HUB_DATABASE_URL", &lab.url)
        .env("YEYING_WAREHOUSE_URL", url)
        .env("YEYING_WAREHOUSE_TOOL_TOKEN", "example")
        .arg("--once")
        .status()
        .await
        .unwrap();
    assert!(status.success());
    assert_eq!(
        scalar::<_, i64>(
            "SELECT count(*) FROM outbox_events
        WHERE remote_etag= 'confirmed' AND status= 'delivered'"
        )
        .fetch_one(&lab.pg)
        .await
        .unwrap(),
        5
    );
    lab.cleanup().await
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn machine_task() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let root = lab.root.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let path = root.join("manifest.toml");
    let script = root.join("task.sh");
    fs::write(&script, "echo run >> completed\nexit 7\n").unwrap();
    fs::write(&path,format!("[[tasks]]\nid='nightly'\nname='Nightly'\nscript='{}'\nschedule={{kind='interval',seconds=60}}",script.display())).unwrap();
    let args = ["--operations", path.to_str().unwrap()];
    lab.cycle("ops", &args).await;
    let machines = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    let key = &machines[0]["workloads"][0]["instance_id"];
    let instance = key.as_str().unwrap();
    let runs = |hub: &str, id: &str| {
        lab.get(&format!("public/machines/{hub}/task-runs"))
            .query(&[("instance_id", id)])
            .header("cookie", &cookie)
    };
    assert!(machines[0]["workloads"][0]["next_run_at"].is_null());
    assert_eq!(request(runs("ops", instance), 200).await, json!([]));
    request(runs("other", instance), 404).await;
    request(runs("ops", "unknown"), 404).await;
    request(runs("ops", ""), 422).await;
    let body = json!({"operation":"run_instance_once","target_instance_id":key,"request_id":Uuid::new_v4().to_string(),
        "target_revision": machines[0]["workloads"][0]["target_revision"]});
    let run = || {
        lab.post("public/machines/ops/commands", body.clone())
            .header("cookie", &cookie)
    };
    request(
        lab.get("public/machines/other/activity")
            .header("cookie", &cookie),
        404,
    )
    .await;
    let receipt = request(run(), 202).await;
    assert_eq!(
        request(run(), 202).await["command_id"],
        receipt["command_id"]
    );
    lab.cycle("ops", &args).await;
    lab.cycle("ops", &args).await;
    let history = request(
        lab.get("public/machines/ops/activity")
            .header("cookie", &cookie),
        200,
    )
    .await;
    assert_eq!(history[0]["status"], "failed");
    assert_eq!(history[0]["exit_code"], 7);
    let view = || lab.get("public/machines").header("cookie", &cookie);
    let data = request(view(), 200).await;
    let latest = &data[0]["workloads"][0]["latest_run"];
    assert_eq!(latest["trigger"], "manual");
    assert_eq!(latest["status"], "failed");
    assert_eq!(latest["exit_code"], 7);
    assert_eq!(latest["error_code"], "TASK_FAILED");
    assert!(latest["duration_seconds"].is_number());
    assert!(latest.get("log_ref").is_none());
    assert!(has_alert(&data[0], "hub_task_failed", instance));
    assert_eq!(request(runs("ops", instance), 200).await, json!([latest]));
    assert_eq!(fs::read_to_string(root.join("completed")).unwrap(), "run\n");

    // An operator command must not start after the machine has been offline.
    let mut stale = body.clone();
    stale["request_id"] = json!(Uuid::new_v4());
    let stale = request(
        lab.post("public/machines/ops/commands", stale)
            .header("cookie", &cookie),
        202,
    )
    .await;
    let cid = stale["command_id"].as_str().unwrap();
    sqlx::query(
        "UPDATE machine_hub_commands SET issued_at=now()-interval '61 seconds'
            WHERE id=$1",
    )
    .bind(cid)
    .execute(&lab.pg)
    .await
    .unwrap();
    lab.cycle("ops", &args).await;
    let status: String = scalar("SELECT status FROM machine_hub_commands WHERE id=$1")
        .bind(cid)
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    assert_eq!(status, "expired");
    assert_eq!(fs::read_to_string(root.join("completed")).unwrap(), "run\n");
    let command = json!({"operation":"start_instance","target_instance_id":key,
        "request_id":Uuid::new_v4(),"target_revision": machines[0]["workloads"][0]["target_revision"]});
    request(
        lab.post("public/machines/ops/commands", command)
            .header("cookie", &cookie),
        202,
    )
    .await;
    lab.cycle("ops", &args).await;
    let active = request(view(), 200).await;
    let item = &active[0]["workloads"][0];
    assert_eq!(item["observed_state"], "running");
    assert!(item["next_run_at"].is_string());
    assert_eq!(&item["latest_run"], latest);

    // Advance the on-disk schedule anchor, without sleeping or executing on a real host.
    fs::write(
        root.join("runtime/hub-client/ops/state.sqlite3.schedules")
            .join(instance),
        (Utc::now() - Duration::seconds(70)).to_rfc3339(),
    )
    .unwrap();
    fs::write(&script, "exit 0\n").unwrap();
    lab.cycle("ops", &args).await;
    let recovered = request(view(), 200).await;
    let runs = request(runs("ops", instance), 200).await;
    assert_eq!(runs.as_array().unwrap().len(), 2);
    assert_eq!(runs[0]["trigger"], "schedule");
    assert_eq!(runs[0]["status"], "succeeded");
    assert_eq!(recovered[0]["workloads"][0]["latest_run"], runs[0]);
    assert!(!has_alert(&recovered[0], "hub_task_failed", instance));
    lab.cleanup().await
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn runtime_actions() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("runner").await;
    let mock = lab.root.path().join("mock-cli");
    fs::write(&mock,"#!/bin/sh\ncase $1 in --version) exit 0;; exec) test \"$2\" = --json && echo done > \"$4\";; --print) echo '{\"is_error\":false}';; *) exit 1;; esac\n").unwrap();
    fs::set_permissions(mock, fs::Permissions::from_mode(0o700)).unwrap();
    let root = lab.root.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let manifest = root.join("mixed.toml");
    fs::write(
        &manifest,
        format!(
            "[[services]]\nid='api'\nname='API'\ndirectory='{}'",
            root.display()
        ),
    )
    .unwrap();
    let args = [
        "--operations",
        manifest.to_str().unwrap(),
        "--codex",
        "--claude-code",
        "--openclaw",
    ];
    let cycle = || lab.cycle("runner", &args);
    cycle().await;
    for rt in ["codex", "claude-code", "openclaw"] {
        let mut body = json!({
            "runtime_type": rt,
            "name": "sample",
            "kind": "cli_task",
            "deployment_mode": "scheduled",
            "schedule": {"kind":"interval","seconds":60},
            "task": {"prompt":"test"}
        });
        if rt == "openclaw" {
            body = json!({"runtime_type":"openclaw","name":"Messaging","kind":"whatsapp"})
        }
        let create = lab
            .post("public/runtime/instances", body)
            .header("cookie", &cookie);
        let poll = || async {
            for _ in 0..80 {
                if scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM machine_hub_commands WHERE status='pending')",
                )
                .fetch_one(&lab.pg)
                .await
                .unwrap()
                {
                    cycle().await;
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(40)).await
            }
            panic!("no command queued")
        };
        let (v, _) = tokio::join!(request(create, 200), poll());
        let key = v["id"].as_str().unwrap();
        if rt != "openclaw" {
            let run = lab
                .post(
                    &format!("public/runtime/instances/{key}/actions/run"),
                    json!({}),
                )
                .header("cookie", &cookie);
            let (v, _) = tokio::join!(request(run, 200), poll());
            assert!(v["run_id"].is_string());
            let history = request(
                lab.get(&format!("public/runtime/instances/{key}/runs"))
                    .header("cookie", &cookie),
                200,
            )
            .await;
            assert_eq!(history["items"][0]["state"], "succeeded")
        } else {
            let logs = lab
                .get(&format!("public/runtime/instances/{key}/logs"))
                .header("cookie", &cookie);
            let (v, _) = tokio::join!(request(logs, 200), poll());
            assert_eq!(v["id"], key)
        }
    }
    lab.cleanup().await
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn import_legacy_state_is_atomic_and_private() {
    let lab = Lab::setup().await;
    let dir = lab.root.path();
    let file = dir.join("state.json");
    let run = || {
        let mut cmd = lab.command(env!("CARGO_BIN_EXE_orchestrator-import-runtime-json"));
        cmd.env("HUB_DATABASE_URL", &lab.url).arg(&file);
        cmd
    };
    let instance = json!({
        "kind": "dingtalk",
        "port": 18800,
        "name": "test",
        "owner_wallet": WALLET,
        "dingtalk_client_secret": "sample-local-value"
    });
    fs::write(
        &file,
        json!({"instances":{"a":instance,"b":instance}}).to_string(),
    )
    .unwrap();
    assert!(!run().output().await.unwrap().status.success());
    let count = || scalar::<_, i64>("SELECT count(*) FROM agent_instances").fetch_one(&lab.pg);
    assert_eq!(count().await.unwrap(), 0);
    fs::write(&file, json!({"instances":{"a":instance}}).to_string()).unwrap();
    fs::create_dir(dir.join("project-agents")).unwrap();
    fs::write(dir.join("project-agents/state.json"),json!({
        "installed": {"a":{"task_id":"id"}},
        "tasks": [{"id":"id","instance_id":"tenant","action":"install","app_id":"a","status":"pending","payload":{"token":"sensitive"}}],
        "hooks": [{"action":"install"}]
    }).to_string()).unwrap();
    let output = run().output().await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(count().await.unwrap(), 1);
    assert!(!run().output().await.unwrap().status.success());
    let cfg = scalar::<_, V>("SELECT config_json FROM agent_instances")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    assert!(!cfg.to_string().contains("sample-local-value"));
    assert!(cfg["dingtalk_client_secret_ref"].is_string());
    assert_eq!(
        scalar::<_, String>("SELECT owner_id FROM installed_agents")
            .fetch_one(&lab.pg)
            .await
            .unwrap(),
        "tenant"
    );
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn hub_rotation_fences_late_results_and_replays() {
    let lab = Lab::setup().await;
    lab.enroll("sim").await;
    lab.cycle("sim", &["--simulate"]).await;
    let token = fs::read_to_string(lab.root.path().join("sim")).unwrap();
    let base = "internal/hubs/sim";
    let issue = |revision: i32, op: &str| {
        lab.post(
            &format!("{base}/commands"),
            json!({
                "target_instance_id": "simulated-1",
                "runtime_type": "simulated",
                "operation": op,
                "trace_id": "test",
                "desired_revision": revision,
                "expires_at": Utc::now()+Duration::minutes(5),
                "idempotency_key": Uuid::new_v4().to_string()
            }),
        )
        .bearer_auth("test-admin")
    };
    request(issue(1, "start_instance"), 202).await;
    let claim = || {
        lab.post(&format!("{base}/commands:claim"), json!({}))
            .bearer_auth(&token)
    };
    request(
        lab.post(&format!("{base}/commands:claim"), json!({}))
            .bearer_auth("test-admin"),
        401,
    )
    .await;
    request(
        lab.post(&format!("{base}/commands:claim?limit=0"), json!({}))
            .bearer_auth(&token),
        422,
    )
    .await;
    let c = request(claim(), 200).await["commands"][0].clone();
    let cid = c["command_id"].as_str().unwrap();
    request(issue(2, "stop_instance"), 202).await;
    request(
        lab.post(
            &format!("{base}/commands/{cid}/lease"),
            json!({"attempt":1}),
        )
        .bearer_auth(&token),
        409,
    )
    .await;
    assert_eq!(request(claim(), 200).await["commands"], json!([]));
    let batch = json!({
        "protocol_version": "1.0",
        "after_sequence": 0,
        "events": [{"type":"command","event_id":Uuid::new_v4().to_string(),"sequence":1,"occurred_at":Utc::now(),"command_id":cid,"attempt":1,"desired_revision":1,"phase":"succeeded","observed_state":"running"}]
    });
    let send = |b: V| lab.post(&format!("{base}/events"), b).bearer_auth(&token);
    request(send(batch.clone()), 200).await;
    request(send(batch.clone()), 200).await;
    let mut other = batch;
    other["events"][0]["phase"] = json!("failed");
    request(send(other), 409).await;
    assert_eq!(
        request(
            lab.get(&format!("{base}/commands/{cid}"))
                .bearer_auth("test-admin"),
            200
        )
        .await["status"],
        "superseded"
    );
    assert_eq!(
        request(claim(), 200).await["commands"][0]["operation"],
        "stop_instance"
    );
    let creds = request(
        lab.get(&format!("{base}/credentials"))
            .bearer_auth("test-admin"),
        200,
    )
    .await;
    assert!(!creds.to_string().contains(&token));
    let id = creds["items"][0]["credential_id"].as_str().unwrap();
    request(
        lab.post(&format!("{base}/credentials/{id}/revoke"), json!({}))
            .bearer_auth("test-admin"),
        200,
    )
    .await;
    request(claim(), 401).await;
    lab.cleanup().await
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn one_hub_per_server_even_with_different_ids_and_databases() {
    let lab = Lab::setup().await;
    lab.enroll("ops").await;
    lab.enroll("second").await;
    let _guard = HUB_PROCESS.lock().await;
    let root = lab.root.path();
    let client = |id: &str| {
        let mut cmd = lab.command(hub_binary());
        cmd.env("HUB_ID", id)
            .env("HUB_BACKEND_URL", &lab.base)
            .env("HUB_CREDENTIAL_FILE", root.join(id))
            .env("HUB_CLIENT_STATE_DB", root.join(format!("{id}.sqlite3")))
            .kill_on_drop(true);
        cmd
    };
    let mut first = client("ops").spawn().unwrap();
    for _ in 0..100 {
        if scalar::<_, i32>("SELECT inventory_revision FROM machine_hubs WHERE id='ops'")
            .fetch_one(&lab.pg)
            .await
            .unwrap()
            > 0
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    let host: V = scalar("SELECT to_jsonb(h) FROM machine_hubs h WHERE id='ops'")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    assert_eq!(host["metadata_json"]["adapters"], json!([]));
    assert_eq!(host["inventory_json"]["instances"], json!([]));
    assert!(host["metadata_json"]["resources"]["sampled_at"].is_string());
    assert!(
        client("second")
            .arg("--check")
            .output()
            .await
            .unwrap()
            .status
            .success()
    );
    let duplicate = client("second").arg("--once").output().await.unwrap();
    assert!(!duplicate.status.success());
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("one Hub per server"));
    assert!(!root.join("second.sqlite3").exists());
    first.kill().await.unwrap();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let manifest = root.join("empty.toml");
    fs::write(&manifest, "").unwrap();
    let restart = client("ops")
        .env("HUB_OPERATIONS_FILE", &manifest)
        .env("HUB_RUNTIME_ADAPTERS", "openclaw")
        .arg("--once")
        .output()
        .await
        .unwrap();
    assert!(
        restart.status.success(),
        "{}",
        String::from_utf8_lossy(&restart.stderr)
    );
    let rev: i32 = scalar("SELECT inventory_revision FROM machine_hubs WHERE id='ops'")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    assert!(i64::from(rev) > host["inventory_revision"].as_i64().unwrap());
    let adapters: V = scalar("SELECT metadata_json->'adapters' FROM machine_hubs WHERE id='ops'")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    assert_eq!(adapters[0]["runtime_type"], "yeying-operations");
    assert_eq!(adapters[1]["runtime_type"], "openclaw");
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn machine_samples_health_freshness_and_command_fencing() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let root = lab.root.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = root.join("api-service-v2");
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(dir.join("scripts/starter.sh"), "echo $1 >> actions").unwrap();
    let server =
        serve(Router::new().route("/ready", axum::routing::get(|| async { "not forwarded" })))
            .await;
    let port = server.rsplit_once(':').unwrap().1;
    let manifest = root.join("manifest.toml");
    fs::write(&manifest, format!("[[services]]\nid='api'\nname='API'\ndirectory='{}'\nport={port}\nhealth_path='/ready'\nactions=['restart']",dir.display())).unwrap();
    let args = ["--operations", manifest.to_str().unwrap(), "--openclaw"];
    lab.cycle("ops", &args).await;
    let machines = || lab.get("public/machines").header("cookie", &cookie);
    let data = request(machines(), 200).await;
    let machine = &data[0];
    assert!(machine["alerts"].is_array());
    let item = &machine["workloads"][0];
    assert_eq!(machine["status"], "online");
    assert_eq!(machine["inventory_stale"], false);
    assert_eq!(machine["resources_stale"], false);
    assert_eq!(machine["inventory_revision"], 1);
    assert_eq!(item["stale"], false);
    assert_eq!(item["probe"], "http");
    assert_eq!(item["observed_state"], "running");
    assert_eq!(item["runtime_version"], "v2");
    assert!(!machine.to_string().contains("not forwarded"));
    assert!(!machine.to_string().contains(root.to_str().unwrap()));
    let types = request(
        lab.get("public/runtime/hubs").header("cookie", &cookie),
        200,
    )
    .await;
    assert_eq!(
        types["items"][0]["runtime_types"],
        json!(["yeying-operations", "openclaw"])
    );
    let history = || {
        lab.get("public/machines/ops/resources")
            .header("cookie", &cookie)
    };
    request(
        lab.get("public/machines/other/resources")
            .header("cookie", &cookie),
        404,
    )
    .await;
    let points = request(history(), 200).await;
    assert_eq!(points.as_array().unwrap().len(), 1);
    assert!(points[0]["cpu_percent"].is_null());
    let command = |revision: &V| {
        lab.post(
            "public/machines/ops/commands",
            json!({
                "operation":"restart_instance","target_instance_id":item["instance_id"],
                "target_revision":revision,"request_id":Uuid::new_v4()
            }),
        )
        .header("cookie", &cookie)
    };
    let revision = &item["target_revision"];
    request(command(&V::Null), 422).await;
    request(command(&json!("0".repeat(64))), 409).await;
    let token = fs::read_to_string(root.join("ops")).unwrap();
    let inventory: V = scalar("SELECT inventory_json FROM machine_hubs WHERE id='ops'")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    let put = |snapshot: V| {
        lab.http
            .put(format!("{}/api/v1/internal/hubs/ops/inventory", lab.base))
            .json(&snapshot)
            .bearer_auth(&token)
    };
    q("UPDATE machine_hubs SET inventory_received_at=now()-interval '2 minutes'")
        .execute(&lab.pg)
        .await
        .unwrap();
    request(put(inventory.clone()), 200).await;
    let expired = request(machines(), 200).await;
    assert_eq!(expired[0]["inventory_stale"], true);
    assert_eq!(expired[0]["status"], "online");
    assert!(has_alert(&expired[0], "inventory_stale", "ops"));
    request(command(revision), 409).await;
    let mut next = inventory.clone();
    next["revision"] = json!(2);
    next["instances"][0]["observed_at"] = json!(Utc::now() - Duration::minutes(2));
    request(put(next), 200).await;
    let stale = request(machines(), 200).await;
    assert_eq!(stale[0]["inventory_stale"], false);
    assert!(!has_alert(&stale[0], "inventory_stale", "ops"));
    assert_eq!(stale[0]["workloads"][0]["stale"], true);
    request(command(revision), 409).await;
    q("UPDATE machine_hubs SET last_seen_at=now()-interval '2 minutes'")
        .execute(&lab.pg)
        .await
        .unwrap();
    let mut next = inventory;
    next["revision"] = json!(3);
    request(put(next), 200).await;
    let offline = request(machines(), 200).await;
    assert_eq!(offline[0]["status"], "offline");
    assert_eq!(offline[0]["alerts"].as_array().unwrap().len(), 1);
    assert_eq!(offline[0]["alerts"][0]["code"], "machine_offline");
    assert_eq!(offline[0]["alerts"][0]["target_name"], "ops");
    request(command(revision), 409).await;
    // Resume with the same SQLite sequence as the accepted inventory.
    let mut db = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(root.join("runtime/hub-client/ops/state.sqlite3")),
    )
    .await
    .unwrap();
    q("UPDATE hub_client_meta SET value='3' WHERE key='inventory_revision'")
        .execute(&mut db)
        .await
        .unwrap();
    drop(db);
    lab.cycle("ops", &args).await;
    let receipt = request(command(revision), 202).await;
    fs::write(dir.join(".first-install-pending"), "").unwrap();
    lab.cycle("ops", &args).await;
    let activity = || {
        lab.get("public/machines/ops/activity")
            .header("cookie", &cookie)
    };
    let events = request(activity(), 200).await;
    assert_eq!(events[0]["id"], receipt["command_id"]);
    assert_eq!(events[0]["status"], "rejected");
    assert_eq!(events[0]["error_code"], "STALE_TARGET");
    assert!(!dir.join("actions").exists());
    fs::remove_file(dir.join(".first-install-pending")).unwrap();
    lab.cycle("ops", &args).await;
    request(command(revision), 202).await;
    lab.cycle("ops", &args).await;
    assert_eq!(
        fs::read_to_string(dir.join("actions")).unwrap(),
        "restart\n"
    );
    assert_eq!(request(activity(), 200).await[0]["status"], "succeeded");
    let command_id = request(activity(), 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let detail = || {
        lab.get(&format!("public/machines/ops/commands/{command_id}"))
            .header("cookie", &cookie)
    };
    let result = request(detail(), 200).await;
    assert_eq!(result["operation"], "restart_instance");
    assert_eq!(result["status"], "succeeded");
    assert_eq!(result["result"], V::Null);
    request(
        lab.get(&format!("public/machines/other/commands/{command_id}"))
            .header("cookie", &cookie),
        404,
    )
    .await;

    request(command(revision), 202).await;
    let claim = || {
        lab.post("internal/hubs/ops/commands:claim", json!({}))
            .bearer_auth(&token)
    };
    let claimed = request(claim(), 200).await;
    assert_eq!(claimed["commands"][0]["target_revision"], *revision);
    q("UPDATE machine_hub_commands SET lease_expires_at=now()-interval '1 second' WHERE status='running'")
        .execute(&lab.pg).await.unwrap();
    assert_eq!(request(activity(), 200).await[0]["status"], "unknown");
    assert_eq!(request(claim(), 200).await["commands"], json!([]));
    assert_eq!(request(activity(), 200).await[0]["status"], "unknown");
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn enrollment_requires_separate_authority_and_protects_existing_hubs() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    let route = "public/machine/enrollments";
    let status = request(lab.get(route).header("cookie", &cookie), 200).await;
    assert_eq!(status["allowed"], false);
    request(
        lab.post(route, json!({"hub_id":"ops"}))
            .header("cookie", &cookie),
        403,
    )
    .await;
    request(lab.post(route, json!({"hub_id":"ops"})), 401).await;
    lab.cleanup().await;
    let lab = Lab::with_enrollment(true).await;
    let cookie = lab.login().await;
    let issue = |h: &str| {
        lab.post(route, json!({"hub_id":h}))
            .header("cookie", &cookie)
    };
    let revoke = |invite: &V| {
        lab.post(
            &format!(
                "{route}/{}:revoke",
                invite["enrollment_id"].as_str().unwrap()
            ),
            json!({}),
        )
        .header("cookie", &cookie)
    };
    let claim = |h: &str, i: &V| {
        lab.post(&format!("internal/hubs/{h}/enroll"), json!({}))
            .bearer_auth(i["code"].as_str().unwrap())
    };
    lab.enroll("ops").await;
    request(issue("ops"), 409).await;
    request(issue("reserved"), 403).await;
    request(issue("bad/id"), 422).await;
    request(issue("new-01").header("sec-fetch-site", "cross-site"), 403).await;
    let invite = request(issue("new-01"), 200).await;
    assert_eq!(invite["backend_url"], "https://control.example.org");
    let code = invite["code"].as_str().unwrap();
    request(issue("new-01"), 409).await;
    let status = request(lab.get(route).header("cookie", &cookie), 200).await;
    assert_eq!(status["pending"][0]["hub_id"], "new-01");
    assert!(!status.to_string().contains(code));
    let data: String = scalar("SELECT to_jsonb(e)::text FROM machine_hub_enrollments e")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    assert!(!data.contains(code));
    request(claim("other", &invite), 401).await;
    request(revoke(&invite), 200).await;
    request(claim("new-01", &invite), 401).await;
    let next = request(issue("new-01"), 200).await;
    request(revoke(&invite), 409).await;
    q("UPDATE machine_hub_enrollments SET expires_at=now()-interval '1 minute'")
        .execute(&lab.pg)
        .await
        .unwrap();
    request(claim("new-01", &next), 401).await;
    let last = request(issue("new-01"), 200).await;
    let (left, right) = tokio::join!(claim("new-01", &last).send(), claim("new-01", &last).send());
    let mut statuses = [
        left.unwrap().status().as_u16(),
        right.unwrap().status().as_u16(),
    ];
    statuses.sort();
    assert_eq!(statuses, [200, 401]);
    request(claim("new-01", &last), 401).await;
    request(revoke(&last), 409).await;
    request(issue("new-01"), 409).await;
    let n: i64 = scalar("SELECT count(*) FROM machine_hub_credentials WHERE hub_id='new-01'")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    assert_eq!(n, 1);
    let logs: Vec<String> = scalar("SELECT to_jsonb(a)::text FROM audit_events a")
        .fetch_all(&lab.pg)
        .await
        .unwrap();
    assert!(logs.iter().any(|s| s.contains("hub.enrollment.claim")));
    assert!(logs.iter().any(|s| s.contains("hub.enrollment.revoke")));
    for i in [&invite, &next, &last] {
        assert!(!logs.iter().any(|s| s.contains(i["code"].as_str().unwrap())));
    }
    lab.cleanup().await
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn enrolled_hub_stores_private_credential_and_reports_first_heartbeat() {
    use tokio::io::AsyncWriteExt;
    let lab = Lab::with_enrollment(true).await;
    let cookie = lab.login().await;
    let _guard = HUB_PROCESS.lock().await;
    let invite = request(
        lab.post("public/machine/enrollments", json!({"hub_id":"node-02"}))
            .header("cookie", &cookie),
        200,
    )
    .await;
    let code = invite["code"].as_str().unwrap();
    let hub = || {
        let mut cmd = lab.command(hub_binary());
        cmd.env("HUB_ID", "node-02")
            .env("HUB_BACKEND_URL", &lab.base);
        cmd
    };
    let mut child = hub()
        .arg("--enroll")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(code.as_bytes()).await.unwrap();
    drop(input);
    let result = child.wait_with_output().await.unwrap();
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.status.success(), "{output}");
    let path = lab
        .root
        .path()
        .join("runtime/hub-client/node-02/credential");
    let credential = fs::read_to_string(&path).unwrap();
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!output.contains(&credential) && !output.contains(code));
    assert!(
        !hub()
            .arg("--enroll")
            .output()
            .await
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), credential);
    let machines = || lab.get("public/machines").header("cookie", &cookie);
    assert_eq!(request(machines(), 200).await[0]["status"], "pending");
    let run = hub().arg("--once").output().await.unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let data = request(machines(), 200).await;
    assert_eq!(data[0]["id"], "node-02");
    assert_eq!(data[0]["status"], "online");
    assert_eq!(data[0]["inventory_revision"], 1);
    let status = request(
        lab.get("public/machine/enrollments")
            .header("cookie", &cookie),
        200,
    )
    .await;
    assert_eq!(status["pending"], json!([]));
    request(
        lab.get("public/machines/node-02/resources")
            .header("cookie", &cookie),
        200,
    )
    .await;
    lab.cleanup().await
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn machine_profiles_are_versioned_and_survive_heartbeat_and_startup() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let initial = App::new(
        HashMap::from([
            ("HUB_DATABASE_URL".into(), lab.url.clone()),
            (
                "HUB_MACHINE_INITIAL_PROFILES".into(),
                json!({"ops":{"group":"运维","tags":["web"],"private_ip":"10.0.0.5"}}).to_string(),
            ),
        ]),
        lab.root.path().into(),
    )
    .unwrap();
    db::migrate(&initial).await.unwrap();
    let list = || lab.get("public/machines").header("cookie", &cookie);
    let view = request(list(), 200).await;
    assert_eq!(view[0]["profile"]["group"], "运维");
    assert_eq!(view[0]["profile_revision"], 1);
    assert_eq!(view[0]["can_edit_profile"], true);
    let put = |hub: &str, rev: i32, profile: V| {
        lab.http
            .put(format!("{}/api/v1/public/machines/{hub}/profile", lab.base))
            .header("cookie", &cookie)
            .json(&json!({"expected_revision":rev,"profile":profile}))
    };
    request(put("other", 0, json!({})), 404).await;
    for bad in [
        json!({"tags":["Web","web"]}),
        json!({"tags":[""]}),
        json!({"unknown":"field"}),
        json!({"private_ip":"8.8.8.8"}),
        json!({"public_ip":"127.0.0.1"}),
        json!({"public_ip":"10.10.0.8"}),
        json!({"public_ip":"hostname:443"}),
        json!({"group":" "}),
        json!({"tags":vec!["tag";17]}),
    ] {
        request(put("ops", 1, bad), 422).await;
    }
    let new = json!({"environment":"prod","group":"网关","region":"华南","provider":"示例云",
        "public_ip":"8.8.8.8","private_ip":"10.0.0.8","tags":["router","http"]});
    let updated = request(put("ops", 1, new.clone()), 200).await;
    assert_eq!(updated["profile_revision"], 2);
    request(put("ops", 1, json!({})), 409).await;
    assert_eq!(request(put("ops", 2, new.clone()), 200).await, updated);
    lab.cycle("ops", &[]).await;
    db::migrate(&initial).await.unwrap();
    let machine = &request(list(), 200).await[0];
    assert_eq!(machine["id"], "ops");
    assert_eq!(machine["profile"], new);
    assert_eq!(machine["profile_revision"], 2);
    assert_eq!(machine["status"], "online");
    let runtime = request(
        lab.get("public/runtime/hubs").header("cookie", &cookie),
        200,
    )
    .await;
    assert!(!runtime.to_string().contains("10.0.0.8"));
    request(put("ops", 2, json!({})), 200).await;
    db::migrate(&initial).await.unwrap();
    let cleared = &request(list(), 200).await[0];
    assert_eq!(cleared["profile"], json!({}));
    assert_eq!(cleared["profile_revision"], 3);
    let audit: Vec<V> =
        scalar("SELECT metadata_json FROM audit_events WHERE action='machine.profile.update'")
            .fetch_all(&lab.pg)
            .await
            .unwrap();
    assert_eq!(audit.len(), 3);
    assert!(!json!(audit).to_string().contains("10.0.0."));
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn adopter_cannot_edit_machine_profile_or_read_addresses() {
    let lab = Lab::with_service_adopter(false, "other", Some(WALLET)).await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    q("UPDATE machine_hubs SET profile_json=$1 WHERE id='ops'")
        .bind(json!({"group":"api","private_ip":"10.1.2.3","public_ip":"8.8.8.8"}))
        .execute(&lab.pg)
        .await
        .unwrap();
    let view = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    assert_eq!(view[0]["profile"], json!({"group":"api"}));
    assert_eq!(view[0]["can_edit_profile"], false);
    request(
        lab.http
            .put(format!("{}/api/v1/public/machines/ops/profile", lab.base))
            .header("cookie", &cookie)
            .json(&json!({"expected_revision":0,"profile":{}})),
        403,
    )
    .await;
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn machine_rename_preserves_identity_across_startup_and_heartbeat() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    lab.enroll("other").await;
    let initial = App::new(
        HashMap::from([
            ("HUB_DATABASE_URL".into(), lab.url.clone()),
            (
                "HUB_MACHINE_INITIAL_NAMES".into(),
                json!({"ops":"prod-router-01","other":"prod-router-02"}).to_string(),
            ),
        ]),
        lab.root.path().into(),
    )
    .unwrap();
    db::migrate(&initial).await.unwrap();
    let list = || lab.get("public/machines").header("cookie", &cookie);
    let machines = request(list(), 200).await;
    assert_eq!(machines[0]["display_name"], "prod-router-01");
    assert_eq!(machines[0]["can_rename"], true);
    let rename = |hub: &str, old: &str, new: &str| {
        lab.http
            .put(format!("{}/api/v1/public/machines/{hub}/name", lab.base))
            .header("cookie", &cookie)
            .json(&json!({"expected_name":old,"display_name":new}))
    };
    request(rename("other", "prod-router-02", "prod-router-03"), 404).await;
    for bad in [
        "prod-router-00",
        "Admin",
        "bad name",
        "prod-x-1",
        "prod-X-02",
    ] {
        request(rename("ops", "prod-router-01", bad), 422).await;
    }
    request(rename("ops", "prod-router-01", "prod-router-02"), 409).await;
    request(rename("ops", "prod-router-01", "prod-control-01"), 200).await;
    request(rename("ops", "prod-router-01", "prod-control-02"), 409).await;
    request(rename("ops", "prod-control-01", "prod-control-01"), 200).await;
    db::migrate(&initial).await.unwrap();
    lab.cycle("ops", &[]).await;
    for name in ["machines", "runtime/hubs"] {
        let data = request(
            lab.get(&format!("public/{name}")).header("cookie", &cookie),
            200,
        )
        .await;
        let hub = if name == "machines" {
            &data[0]
        } else {
            &data["items"][0]
        };
        assert_eq!(hub["display_name"], "prod-control-01");
        assert_eq!(hub["id"], "ops");
        assert_eq!(hub["status"], "online");
    }
    let changes: Vec<V> =
        scalar("SELECT metadata_json FROM audit_events WHERE action='machine.rename' AND actor=$1")
            .bind(WALLET)
            .fetch_all(&lab.pg)
            .await
            .unwrap();
    assert_eq!(
        changes,
        vec![json!({"previous":"prod-router-01","display_name":"prod-control-01"})]
    );
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn machine_rename_rejects_adopter_without_operator_rights() {
    let lab = Lab::with_service_adopter(false, "other", Some(WALLET)).await;
    lab.enroll("ops").await;
    let cookie = lab.login().await;
    let view = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    assert_eq!(view[0]["can_rename"], false);
    assert_eq!(view[0]["display_name"], "ops");
    request(
        lab.http
            .put(format!("{}/api/v1/public/machines/ops/name", lab.base))
            .header("cookie", &cookie)
            .json(&json!({"expected_name":"ops","display_name":"prod-app-01"})),
        403,
    )
    .await;
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn service_logs_are_accepted_only_for_machine_commands_and_bounded() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let token = fs::read_to_string(lab.root.path().join("ops")).unwrap();
    let post = |path: &str, body: V| {
        lab.post(&format!("internal/hubs/ops/{path}"), body)
            .bearer_auth(&token)
    };
    let caps = json!(["get_instance_logs"]);
    request(post("heartbeat", json!({
        "protocol_version":"1.0","hub_version":"v1","hostname":"test","operating_system":"linux","architecture":"x86_64",
        "adapters":[{"runtime_type":"yeying-operations","adapter_version":"1.1","capabilities":caps}]
    })),200).await;
    let put = |issues: V| {
        lab.http
            .put(format!("{}/api/v1/internal/hubs/ops/inventory", lab.base))
            .bearer_auth(&token)
            .json(&json!({
                "protocol_version":"1.0","revision":1,"captured_at":Utc::now(),"discovery_issues":issues,
                "instances":[{"runtime_type":"yeying-operations","workload_type":"service","instance_id":"api",
                    "observed_state":"running","observed_at":Utc::now(),"capabilities":caps}]
            }))
    };
    let issue = json!({"service_id":"project","reason":"scripts_untrusted"});
    for invalid in [
        json!([issue, issue]),
        json!([{"service_id":"project","reason":"unstructured text"}]),
        json!([{"service_id":"project","reason":"scripts_untrusted","path":"/private"}]),
        json!(
            (0..33)
                .map(|n| json!({"service_id":format!("svc{n}"),"reason":"unit_unavailable"}))
                .collect::<Vec<_>>()
        ),
    ] {
        request(put(invalid), 422).await;
    }
    request(put(json!([])), 200).await;
    let view = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    let item = &view[0]["workloads"][0];
    assert_eq!(item["capabilities"], caps);
    let receipt = request(lab.post("public/machines/ops/commands",json!({
        "operation":"get_instance_logs","target_instance_id":"api","request_id":Uuid::new_v4(),
        "target_revision":item["target_revision"]
    })).header("cookie",&cookie),202).await;
    let id = receipt["command_id"].as_str().unwrap();
    let claim = request(post("commands:claim", json!({})), 200).await;
    assert_eq!(
        claim["commands"][0]["operation_payload"]["kind"],
        "service_logs"
    );
    let event = |lines: &str| {
        post(
            "events",
            json!({
                "protocol_version":"1.0","after_sequence":0,
                "events":[{"type":"command","sequence":1,"event_id":Uuid::new_v4(),"occurred_at":Utc::now(),
                    "command_id":id,"attempt":1,"desired_revision":1,"phase":"succeeded",
                    "result":{"kind":"service_logs","source":"systemd_journal","unit":"api.service",
                        "lines":lines,"line_count":1,"truncated":false}}]
            }),
        )
    };
    request(event(&"a".repeat(16385)), 422).await;
    request(event(&"字".repeat(6000)), 422).await;
    request(event("ready"), 200).await;
    let detail = || {
        lab.get(&format!("public/machines/ops/commands/{id}"))
            .header("cookie", &cookie)
    };
    assert_eq!(request(detail(), 200).await["result"]["lines"], "ready");
    q("UPDATE machine_hub_commands SET runtime_type='openclaw' WHERE id=$1")
        .bind(id)
        .execute(&lab.pg)
        .await
        .unwrap();
    request(detail(), 404).await;
    lab.cleanup().await;
}

fn has_alert(machine: &V, code: &str, target: &str) -> bool {
    machine["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|alert| alert["code"] == code && alert["target_id"] == target)
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn service_inventory_reports_blocked_rules_and_recovers_without_running_scripts() {
    let lab = Lab::with_service_adopter(false, WALLET, Some(WALLET)).await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let root = lab.root.path();
    let deploy = root.join("deploy");
    let release = deploy.join("project-service-v1.0");
    let scripts = release.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("starter.sh"), "touch ran").unwrap();
    fs::set_permissions(&scripts, fs::Permissions::from_mode(0o775)).unwrap();
    std::os::unix::fs::symlink(&release, deploy.join("project")).unwrap();
    fs::write(
        root.join("backend/.env"),
        format!(
            "HUB_DISCOVERY_ROOT={}\nHUB_DISCOVERY_RULES='[{{\"id\":\"project\"}}]'\n",
            deploy.display()
        ),
    )
    .unwrap();
    let list = || lab.get("public/machines").header("cookie", &cookie);
    lab.cycle("ops", &[]).await;
    let blocked = request(list(), 200).await;
    assert_eq!(blocked[0]["workloads"], json!([]));
    assert!(has_alert(&blocked[0], "service_discovery_issue", "project"));
    assert_eq!(
        blocked[0]["discovery_issues"],
        json!([{"service_id":"project","reason":"scripts_untrusted"}])
    );
    assert!(!blocked.to_string().contains(root.to_str().unwrap()));
    let command = |revision: V| {
        lab.post(
            "public/machines/ops/commands",
            json!({
                "target_instance_id":"discovered.project", "operation":"adopt_service",
                "request_id":Uuid::new_v4(), "target_revision":revision
            }),
        )
        .header("cookie", &cookie)
    };
    request(command(json!("0".repeat(64))), 409).await;
    fs::set_permissions(&scripts, fs::Permissions::from_mode(0o755)).unwrap();
    lab.cycle("ops", &[]).await;
    let view = request(list(), 200).await;
    assert_eq!(view[0]["discovery_issues"], json!([]));
    assert!(!has_alert(&view[0], "service_discovery_issue", "project"));
    let candidate = &view[0]["workloads"][0];
    assert_eq!(candidate["management"], "candidate");
    request(command(candidate["target_revision"].clone()), 202).await;
    lab.cycle("ops", &[]).await;
    let managed = request(list(), 200).await;
    assert_eq!(managed[0]["workloads"][0]["management"], "managed");
    assert_eq!(
        managed[0]["workloads"][0]["capabilities"],
        json!(["unmanage_service"])
    );
    assert!(!release.join("ran").exists());
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn service_diagnosis_round_trip_uses_the_operations_adapter() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let root = lab.root.path();
    let dir = root.join("api-service-v2");
    fs::create_dir(&dir).unwrap();
    let server = serve(Router::new().route("/ready", axum::routing::get(|| async { "ok" }))).await;
    let port = server.rsplit_once(':').unwrap().1;
    let manifest = root.join("manifest.toml");
    fs::write(&manifest, format!("[[services]]\nid='api'\nname='API'\ndirectory='{}'\nport={port}\nhealth_path='/ready'\ndiagnose=true",dir.display())).unwrap();
    let args = ["--operations", manifest.to_str().unwrap()];
    lab.cycle("ops", &args).await;
    let view = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    let item = &view[0]["workloads"][0];
    assert_eq!(item["capabilities"], json!(["diagnose_instance"]));
    let receipt = request(
        lab.post(
            "public/machines/ops/commands",
            json!({
                "target_instance_id":item["instance_id"],"operation":"diagnose_instance",
                "request_id":Uuid::new_v4(),"target_revision":item["target_revision"]
            }),
        )
        .header("cookie", &cookie),
        202,
    )
    .await;
    lab.cycle("ops", &args).await;
    let id = receipt["command_id"].as_str().unwrap();
    let result = request(
        lab.get(&format!("public/machines/ops/commands/{id}"))
            .header("cookie", &cookie),
        200,
    )
    .await;
    assert_eq!(result["status"], "succeeded");
    assert_eq!(result["result"]["diagnosis_code"], "SERVICE_HEALTHY");
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn discovery_requires_consent_persists_and_rechecks_release() {
    let lab = Lab::with_enrollment(true).await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let root = lab.root.path();
    let deploy = root.join("deploy");
    let release = deploy.join("router-service-v1.4");
    fs::create_dir_all(release.join("scripts")).unwrap();
    let script = release.join("scripts/starter.sh");
    fs::write(&script, "echo $1 >> evidence").unwrap();
    std::os::unix::fs::symlink("router-service-v1.4", deploy.join("router")).unwrap();
    fs::write(root.join("backend/.env"),format!("HUB_DISCOVERY_ROOT={}\nHUB_DISCOVERY_RULES='[{{\"id\":\"router\",\"actions\":[\"restart\"]}}]'\n",deploy.display())).unwrap();
    let cycle = || lab.cycle("ops", &[]);
    let list = || lab.get("public/machines").header("cookie", &cookie);
    let command = |item: &V, action: &str| {
        lab.post(
            "public/machines/ops/commands",
            json!({"target_instance_id":item["instance_id"],"operation":action,
        "request_id":Uuid::new_v4(),"target_revision":item["target_revision"]}),
        )
        .header("cookie", &cookie)
    };
    cycle().await;
    let view = request(list(), 200).await;
    let candidate = &view[0]["workloads"][0];
    assert_eq!(candidate["management"], "candidate");
    assert_eq!(candidate["runtime_version"], "v1.4");
    assert_eq!(candidate["capabilities"], json!(["adopt_service"]));
    assert_eq!(candidate["permitted_actions"], json!(["restart_instance"]));
    assert!(!view.to_string().contains("starter.sh"));
    assert!(!view.to_string().contains("fingerprint"));
    request(command(candidate, "restart_instance"), 409).await;
    request(command(candidate, "adopt_service"), 202).await;
    cycle().await;
    cycle().await;
    let view = request(list(), 200).await;
    let managed = &view[0]["workloads"][0];
    assert_eq!(managed["management"], "managed");
    assert_eq!(
        managed["capabilities"],
        json!(["restart_instance", "unmanage_service"])
    );
    request(command(candidate, "adopt_service"), 409).await;
    request(command(managed, "stop_instance"), 409).await;
    assert!(!release.join("evidence").exists());
    request(command(managed, "restart_instance"), 202).await;
    cycle().await;
    assert_eq!(
        fs::read_to_string(release.join("evidence")).unwrap(),
        "restart\n"
    );
    request(command(managed, "unmanage_service"), 202).await;
    cycle().await;
    let view = request(list(), 200).await;
    let pending = &view[0]["workloads"][0];
    assert_eq!(pending["management"], "candidate");
    request(command(pending, "adopt_service"), 202).await;
    cycle().await;
    request(command(managed, "restart_instance"), 202).await;
    fs::write(&script, "echo changed >> evidence").unwrap();
    cycle().await;
    let view = request(list(), 200).await;
    assert_eq!(view[0]["workloads"][0]["management"], "candidate");
    assert_ne!(
        view[0]["workloads"][0]["target_revision"],
        candidate["target_revision"]
    );
    assert_eq!(
        fs::read_to_string(release.join("evidence")).unwrap(),
        "restart\n"
    );
    fs::write(&script, "echo $1 >> evidence").unwrap();
    cycle().await;
    assert_eq!(
        request(list(), 200).await[0]["workloads"][0]["management"],
        "candidate"
    );
    let events = request(
        lab.get("public/machines/ops/activity")
            .header("cookie", &cookie),
        200,
    )
    .await;
    assert_eq!(events[0]["error_code"], "STALE_TARGET");
    assert!(
        events
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["operation"] == "unmanage_service" && e["status"] == "succeeded")
    );
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn machine_adopter_can_adopt_without_enrollment_or_operation_permissions() {
    const OPERATOR: &str = "0x9999999999999999999999999999999999999999";
    let lab = Lab::with_service_adopter(false, OPERATOR, Some(WALLET)).await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let root = lab.root.path();
    let dir = root.join("deploy");
    fs::create_dir_all(dir.join("node-service-v1/scripts")).unwrap();
    fs::write(dir.join("node-service-v1/scripts/starter.sh"), "exit 0").unwrap();
    std::os::unix::fs::symlink("node-service-v1", dir.join("node")).unwrap();
    fs::write(
        root.join("backend/.env"),
        format!(
            "HUB_DISCOVERY_ROOT={}\nHUB_DISCOVERY_RULES='[{{\"id\":\"node\",\"actions\":[\"restart\"]}}]'\n",
            dir.display()
        ),
    )
    .unwrap();
    lab.cycle("ops", &[]).await;
    let view = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    assert_eq!(
        view.as_array().unwrap().len(),
        1,
        "machine adopters can view the delegated machine"
    );
    let cand = &view[0]["workloads"][0];
    assert_eq!(cand["management"], "candidate");
    assert_eq!(cand["capabilities"], json!(["adopt_service"]));
    assert_eq!(cand["permitted_actions"], json!(["restart_instance"]));
    let adopt = || {
        lab.post(
            "public/machines/ops/commands",
            json!({"operation":"adopt_service","request_id":Uuid::new_v4(),
        "target_instance_id":cand["instance_id"],"target_revision":cand["target_revision"]}),
        )
        .header("cookie", &cookie)
    };
    request(adopt(), 202).await;
    lab.cycle("ops", &[]).await;
    lab.cycle("ops", &[]).await;
    let managed = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    assert_eq!(managed[0]["workloads"][0]["management"], "managed");
    assert_eq!(
        managed[0]["workloads"][0]["capabilities"],
        json!(["unmanage_service"]),
        "adoption permission does not grant service operation permission"
    );
    let action = lab
        .post(
            "public/machines/ops/commands",
            json!({"operation":"restart_instance","request_id":Uuid::new_v4(),
        "target_instance_id":managed[0]["workloads"][0]["instance_id"],
        "target_revision":managed[0]["workloads"][0]["target_revision"]}),
        )
        .header("cookie", &cookie);
    request(action, 404).await;
    let unmanage = lab
        .post(
            "public/machines/ops/commands",
            json!({"operation":"unmanage_service","request_id":Uuid::new_v4(),
        "target_instance_id":managed[0]["workloads"][0]["instance_id"],
        "target_revision":managed[0]["workloads"][0]["target_revision"]}),
        )
        .header("cookie", &cookie);
    request(unmanage, 202).await;
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn machine_operator_without_adopter_permission_cannot_adopt() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let root = lab.root.path();
    let dir = root.join("deploy");
    fs::create_dir_all(dir.join("node-service-v1/scripts")).unwrap();
    fs::write(dir.join("node-service-v1/scripts/starter.sh"), "exit 0").unwrap();
    std::os::unix::fs::symlink("node-service-v1", dir.join("node")).unwrap();
    fs::write(
        root.join("backend/.env"),
        format!("HUB_DISCOVERY_ROOT={}\n", dir.display()),
    )
    .unwrap();
    lab.cycle("ops", &[]).await;
    let view = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    let candidate = &view[0]["workloads"][0];
    assert_eq!(candidate["capabilities"], json!([]));
    request(
        lab.post(
            "public/machines/ops/commands",
            json!({"operation":"adopt_service","request_id":Uuid::new_v4(),
        "target_instance_id":candidate["instance_id"],"target_revision":candidate["target_revision"]}),
        )
        .header("cookie", &cookie),
        403,
    )
    .await;
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn cron_observation_survives_missing_schedule_and_never_sends_report_content() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let root = lab.root.path();
    let report = root.join("maintenance.json");
    fs::write(
        &report,
        r#"{"status":"needs-attention","run":"daily-1","duration_seconds":3.25,"items":[{"status":"blocked","result":{"classification":"unresolved"}}],"messages":["private-detail"]}"#,
    )
    .unwrap();
    fs::set_permissions(&report, fs::Permissions::from_mode(0o600)).unwrap();
    let rules = json!([{"file":format!("fixture-{}",Uuid::new_v4()),"name":"Maintenance","timezone":"Asia/Shanghai",
        "report":{"path":report,"format":"status_json"}}]);
    fs::write(
        root.join("backend/.env"),
        format!("HUB_CRON_RULES='{}'\n", rules),
    )
    .unwrap();
    lab.cycle("ops", &[]).await;
    let data = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    let item = &data[0]["workloads"][0];
    assert_eq!(item["workload_type"], "task");
    assert_eq!(item["observed_state"], "unknown");
    assert_eq!(item["capabilities"], json!([]));
    assert_eq!(
        item["cron_observation"]["report"]["status"],
        "needs_attention"
    );
    let inventory: V = scalar("SELECT inventory_json FROM machine_hubs WHERE id='ops'")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    assert!(!inventory.to_string().contains("private-detail"));
    assert!(!inventory.to_string().contains("maintenance.json"));
    let instance = item["instance_id"].as_str().unwrap();
    assert!(has_alert(&data[0], "scheduled_task_attention", instance));
    request(
        lab.get("public/machines/ops/task-runs")
            .query(&[("instance_id", instance)])
            .header("cookie", &cookie),
        404,
    )
    .await;
    assert!(!data[0]["alerts"].to_string().contains("private-detail"));
    let history = |hub: &str| {
        lab.get(&format!(
            "public/machines/{hub}/cron-reports?instance_id={instance}"
        ))
        .header("cookie", &cookie)
    };
    request(history("not-authorized"), 404).await;
    let reports = request(history("ops"), 200).await;
    assert_eq!(reports[0]["duration_seconds"], 3.25);
    assert_eq!(reports[0]["blocked_count"], 1);
    assert_eq!(reports[0]["diagnosis"], "unresolved");
    assert!(reports[0].get("run_key").is_none());
    assert!(item["cron_observation"]["report"].get("run_key").is_none());
    lab.cycle("ops", &[]).await;
    assert_eq!(
        request(history("ops"), 200).await.as_array().unwrap().len(),
        1
    );
    fs::write(&report, r#"{"status":"success","run":"daily-1"}"#).unwrap();
    lab.cycle("ops", &[]).await;
    let reports = request(history("ops"), 200).await;
    assert_eq!(reports.as_array().unwrap().len(), 1);
    assert_eq!(reports[0]["status"], "succeeded");

    let recovered = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    assert!(!has_alert(
        &recovered[0],
        "scheduled_task_attention",
        instance
    ));

    let token = fs::read_to_string(root.join("ops")).unwrap();
    let mut snapshot = inventory;
    let now = Utc::now();
    for batch in 0..4 {
        let mut values: Vec<_> = (0..8)
            .map(|index| {
                let n = batch * 8 + index;
                json!({"status":"failed","exit_code":n,"updated_at":now-Duration::minutes(32-n)})
            })
            .collect();
        snapshot["revision"] = json!(4 + batch);
        snapshot["instances"][0]["cron_observation"] =
            json!({"report":values.pop().unwrap(),"previous":values});
        let put = || {
            lab.http
                .put(format!("{}/api/v1/internal/hubs/ops/inventory", lab.base))
                .json(&snapshot)
                .bearer_auth(&token)
        };
        request(put(), 200).await;
        request(put(), 200).await;
    }
    let reports = request(history("ops"), 200).await;
    assert_eq!(reports.as_array().unwrap().len(), 30);
    assert_eq!(reports[0]["status"], "succeeded");
    assert_eq!(reports[1]["exit_code"], 31);
    assert_eq!(reports[29]["exit_code"], 3);
    let failed = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    assert!(has_alert(&failed[0], "scheduled_task_failed", instance));
    let count: i64 = scalar("SELECT count(*) FROM machine_cron_reports WHERE hub_id='ops'")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    assert_eq!(count, 30);
    lab.cleanup().await;
}

#[path = "postgres/rotation.rs"]
mod rotation;

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn admin_accepts_read_only_service_payloads_and_rejects_untrusted_options() {
    let lab = Lab::setup().await;
    lab.enroll("ops").await;
    let base = "internal/hubs/ops";
    let token = fs::read_to_string(lab.root.path().join("ops")).unwrap();
    let caps = json!(["diagnose_instance", "get_instance_logs"]);
    request(lab.post(&format!("{base}/heartbeat"), json!({
        "protocol_version":"1.0","hub_version":"v1","hostname":"test","operating_system":"linux","architecture":"x86_64",
        "adapters":[{"runtime_type":"yeying-operations","adapter_version":"1.1","capabilities":caps}]
    })).bearer_auth(&token),200).await;
    request(lab.http.put(format!("{}/api/v1/{base}/inventory",lab.base)).bearer_auth(&token)
        .json(&json!({"protocol_version":"1.0","revision":1,"captured_at":Utc::now(),
            "instances":[{"instance_id":"tester","workload_type":"service","runtime_type":"yeying-operations",
            "observed_state":"running","observed_at":Utc::now(),"capabilities":caps}]})),200).await;
    let issue = |operation: &str, payload: V, revision: i32| {
        lab.post(&format!("{base}/commands"), json!({
            "target_instance_id":"tester","runtime_type":"yeying-operations","operation":operation,
            "operation_payload":payload,"idempotency_key":Uuid::new_v4(),"desired_revision":revision,
            "trace_id":"tester-readiness","expires_at":Utc::now()+Duration::minutes(2)
        })).bearer_auth("test-admin")
    };
    for (op, payload) in [
        (
            "get_instance_logs",
            json!({"kind":"service_logs","lines":201}),
        ),
        (
            "get_instance_logs",
            json!({"kind":"service_logs","unit":"unapproved.service"}),
        ),
        (
            "diagnose_instance",
            json!({"kind":"service_diagnose","auto_recover":true}),
        ),
        (
            "diagnose_instance",
            json!({"kind":"service_logs","lines":5}),
        ),
    ] {
        request(issue(op, payload, 1), 422).await;
    }
    for (rev, op, payload, result) in [
        (
            1,
            "diagnose_instance",
            json!({"kind":"service_diagnose","auto_recover":false}),
            json!({"kind":"service_diagnosis","observed_state":"running","health_status":"healthy",
         "diagnosis_code":"SERVICE_HEALTHY","port":18082,"http_path":"/healthz",
         "journal_unit":"tester-control.service","observed_at":Utc::now()}),
        ),
        (
            2,
            "get_instance_logs",
            json!({"kind":"service_logs","lines":5}),
            json!({"kind":"service_logs","source":"systemd_journal","unit":"tester-control.service",
         "lines":"","line_count":0,"truncated":false}),
        ),
    ] {
        let receipt = request(issue(op, payload.clone(), rev), 202).await;
        let claim = request(
            lab.post(&format!("{base}/commands:claim"), json!({}))
                .bearer_auth(&token),
            200,
        )
        .await;
        assert_eq!(claim["commands"][0]["operation_payload"], payload);
        request(lab.post(&format!("{base}/events"),json!({"protocol_version":"1.0","after_sequence":rev-1,
            "events":[{"type":"command","sequence":rev,"event_id":Uuid::new_v4(),"occurred_at":Utc::now(),
            "command_id":receipt["command_id"],"attempt":1,"desired_revision":rev,"phase":"succeeded",
            "result":result}]})).bearer_auth(&token),200).await;
    }
    lab.cleanup().await
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn task_history_is_scoped_bounded_and_independent_of_machine_activity() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    let now = Utc::now();
    for hub in ["ops", "hidden"] {
        lab.enroll(hub).await;
        let inventory = json!({
            "captured_at":now,
            "instances":(["daily", "other"]).map(|id| json!({
                "instance_id":id, "display_name":"Check", "runtime_type":"yeying-operations",
                "observed_at":now, "observed_state":"running", "workload_type":"task",
                "schedule":{"kind":"cron","expr":"0 1 * * *","timezone":"Asia/Shanghai"}
            }))
        });
        q("UPDATE machine_hubs SET status='online',inventory_json=$1,inventory_received_at=now(),last_seen_at=now() WHERE id=$2")
            .bind(inventory).bind(hub).execute(&lab.pg).await.unwrap();
        for seq in 1..=34 {
            let instance = if seq == 34 { "other" } else { "daily" };
            let runtime = if seq == 33 {
                "openclaw"
            } else {
                "yeying-operations"
            };
            let code = if hub == "ops" { seq } else { 99 };
            let payload = json!({"instance_id":instance,"run_id":Uuid::new_v4(),"trigger":"schedule",
                "runtime_type":runtime,"occurred_at":now,"scheduled_for":now,"state":"failed","exit_code":code,
                "log_ref":"logs/runs/private"});
            q("INSERT INTO machine_hub_events(id,hub_id,event_id,sequence,event_type,payload,occurred_at,received_at)
                VALUES ($1,$2,$3,$4,'scheduled_run',$5,now(),now())")
                .bind(Uuid::new_v4().to_string()).bind(hub).bind(Uuid::new_v4().to_string())
                .bind(seq).bind(payload).execute(&lab.pg).await.unwrap();
        }
    }
    let url = "public/machines/ops/task-runs?instance_id=daily";
    request(lab.get(url), 401).await;
    request(
        lab.get("public/machines/hidden/task-runs?instance_id=daily")
            .header("cookie", &cookie),
        404,
    )
    .await;
    let events = request(lab.get(url).header("cookie", &cookie), 200).await;
    assert_eq!(events.as_array().unwrap().len(), 30);
    assert_eq!(events[0]["exit_code"], 32);
    assert_eq!(events[29]["exit_code"], 3);
    assert!(!events.to_string().contains("private"));
    let list = || lab.get("public/machines").header("cookie", &cookie);
    let machines = request(list(), 200).await;
    assert_eq!(machines.as_array().unwrap().len(), 1);
    let tasks = &machines[0]["workloads"];
    assert_eq!(tasks[0]["latest_run"], events[0]);
    assert_eq!(tasks[1]["latest_run"]["exit_code"], 34);
    assert!(tasks[0]["next_run_at"].is_string());
    q("UPDATE machine_hubs SET inventory_received_at=now()-interval '5 minutes' WHERE id='ops'")
        .execute(&lab.pg)
        .await
        .unwrap();
    let stale = request(list(), 200).await;
    assert!(stale[0]["workloads"][0]["next_run_at"].is_null());
    assert_eq!(stale[0]["workloads"][0]["latest_run"], events[0]);
    assert!(!has_alert(&stale[0], "hub_task_failed", "daily"));
    lab.cleanup().await;
}

#[path = "postgres/alerts.rs"]
mod alerts;

#[path = "postgres/publications.rs"]
mod publications;
#[path = "postgres/system_tasks.rs"]
mod system_tasks;
