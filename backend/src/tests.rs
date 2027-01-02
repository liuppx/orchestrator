use super::*;
use axum::{
    body::{Body, to_bytes},
    http::Request as HttpRequest,
};
use sha3::Keccak256;
use tower::ServiceExt;
fn app(dir: &Path) -> App {
    App::new(
        HashMap::from([
            ("HUB_INTERNAL_TOKEN".into(), "project".into()),
            ("HUB_SESSION_SECRET".into(), "local-test".into()),
        ]),
        dir.to_owned(),
    )
    .unwrap()
}
async fn call(
    api: &Router,
    method: &str,
    path: &str,
    body: V,
    header: &str,
    expect: u16,
) -> (HeaderMap, V) {
    let mut req = HttpRequest::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header("host", "localhost");
    if header.starts_with("hub_session=") {
        req = req.header("cookie", header)
    } else {
        req = req.header("authorization", header)
    }
    let res = api
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let (parts, body) = res.into_parts();
    let body: V = serde_json::from_slice(&to_bytes(body, 1048576).await.unwrap()).unwrap();
    assert_eq!(parts.status, expect, "{path}: {body}");
    (parts.headers, body)
}
async fn wallet(api: &Router) -> String {
    let key = k256::ecdsa::SigningKey::from_slice(&[7; 32]).unwrap();
    let address = hex::encode(
        &Keccak256::digest(&key.verifying_key().to_encoded_point(false).as_bytes()[1..])[12..],
    );
    let (_, mut b) = call(
        api,
        "POST",
        "public/auth/wallet/challenge",
        json!({"wallet_id":address}),
        "",
        200,
    )
    .await;
    let msg = text(&b["challenge"]);
    let hash =
        Keccak256::new_with_prefix(format!("\x19Ethereum Signed Message:\n{}{msg}", msg.len()));
    let (sig, rec) = key.sign_digest_recoverable(hash).unwrap();
    b["signature"] = json!(format!(
        "0x{}{:02x}",
        hex::encode(sig.to_bytes()),
        rec.to_byte() + 27
    ));
    let mut wrong = b.clone();
    wrong["challenge"] = json!("wrong");
    call(api, "POST", "public/auth/wallet/verify", wrong, "", 401).await;
    let (h, _) = call(api, "POST", "public/auth/wallet/verify", b.clone(), "", 200).await;
    call(api, "POST", "public/auth/wallet/verify", b, "", 401).await;
    h["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}
#[tokio::test]
async fn wallet_authentication_and_logout() {
    let temp = tempfile::tempdir().unwrap();
    let api = router(app(temp.path()));
    let cookie = wallet(&api).await;
    let (_, v) = call(&api, "GET", "public/auth/me", json!({}), &cookie, 200).await;
    assert_eq!(v["auth_type"], "wallet_plugin");
    call(
        &api,
        "GET",
        "public/auth/me",
        json!({}),
        &format!("{cookie}="),
        401,
    )
    .await;
    let (headers, _) = call(&api, "POST", "public/auth/logout", json!({}), &cookie, 200).await;
    assert!(
        headers["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
}
#[tokio::test]
async fn workspace_and_alias() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("agents/custom/trader");
    let api = router(app(temp.path()));
    fs::create_dir_all(root.join("config")).unwrap();
    fs::write(
        root.join("config/trader.env.template"),
        "IFIND_ACCESS_TOKEN=private\n",
    )
    .unwrap();
    fs::write(
        root.join("config/strategies.yaml.template"),
        "strategies: []\n",
    )
    .unwrap();
    let auth = wallet(&api).await;
    for route in ["public/agents", "public/robots"] {
        let (_, v) = call(&api, "GET", route, json!({}), &auth, 200).await;
        assert_eq!(v["items"][0]["available"], true)
    }
    let action = "public/agents/trader/actions/init-config";
    call(&api, "POST", action, json!({}), &auth, 200).await;
    let body =
        json!({"broker":"paper","strategy":{"id":"first","symbol":"ABC","strategy":"watch"}});
    call(&api, "PUT", "public/agents/trader/config", body, &auth, 200).await;
    call(&api, "POST", action, json!({}), &auth, 200).await;
    let path = root.join("runtime/state.json");
    db::save(
        &path,
        &json!({"order_ledgers":{"today":{"orders":{"first|ABC|buy":{"guard_active":true}}}}}),
    )
    .unwrap();
    call(
        &api,
        "POST",
        "public/agents/trader/actions/unlock-order",
        json!({
            "trading_day": "today",
            "strategy_id": "first",
            "symbol": "ABC",
            "side": "buy",
            "reason": "manual review"
        }),
        &auth,
        200,
    )
    .await;
    let (_, v) = call(
        &api,
        "GET",
        "public/agents/trader/summary",
        json!({}),
        &auth,
        200,
    )
    .await;
    assert_eq!(v["strategy_count"], 1);
    assert_eq!(v["order_ledger_entries"][0]["guard_active"], false);
    assert!(!v.to_string().contains("private"));
}
#[tokio::test]
async fn public_endpoints_and_authorization() {
    let tmp = tempfile::tempdir().unwrap();
    let api = router(app(tmp.path()));
    for path in ["health", "ready", "version"] {
        let (_, v) = call(&api, "GET", &format!("public/{path}"), json!({}), "", 200).await;
        if path == "version" {
            assert_eq!(v["runtime"], "rust")
        } else {
            assert_eq!(v["ok"], true)
        }
    }
    for path in [
        "machines",
        "runtime/providers",
        "runtime/instances",
        "agents",
        "agent/types",
        "auth/me",
        "machine/enrollments",
    ] {
        call(&api, "GET", &format!("public/{path}"), json!({}), "", 401).await;
    }
    call(
        &api,
        "POST",
        "public/auth/identity/login/session",
        json!({}),
        "",
        503,
    )
    .await;
    call(
        &api,
        "GET",
        "internal/installed",
        json!({}),
        "Bearer wrong",
        401,
    )
    .await;
    call(
        &api,
        "POST",
        "internal/tasks/claim",
        json!({}),
        "Bearer project",
        503,
    )
    .await;
}
#[tokio::test]
async fn local_project_state_redacts_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    let api = router(app(tmp.path()));
    let header = "Bearer project";
    let (_, v) = call(
        &api,
        "POST",
        "internal/install",
        json!({
            "app_id": "demo",
            "version": "2.0.0",
            "nested": [{"api_key":"sensitive","secret":"sensitive","token":"sensitive"}]
        }),
        header,
        200,
    )
    .await;
    assert_eq!(v["code"], 200);
    let id = text(&v["data"]["task"]["id"]);
    let (_, v) = call(
        &api,
        "GET",
        &format!("internal/tasks/{id}"),
        json!({}),
        header,
        200,
    )
    .await;
    assert!(!v.to_string().contains("sensitive"));
    let (_, v) = call(
        &api,
        "GET",
        "internal/project/agents",
        json!({}),
        header,
        200,
    )
    .await;
    assert_eq!(v["data"][0]["app_id"], "demo");
}
#[test]
fn protocol_validate_payloads() {
    let schedule = json!({"kind":"interval","seconds":60});
    let mut cmd = json!({
        "runtime_type": "codex",
        "operation": "create_instance",
        "create_payload": {"name":"daily","prompt":"test","kind":"cli_task","deployment_mode":"scheduled","schedule":schedule}
    });
    protocol::validate_command(&cmd).unwrap();
    for (k, val) in [
        ("codex_sandbox", json!("unsafe")),
        ("raw_command", json!("not supported")),
        ("claude_permission_mode", json!("plan")),
        ("deployment_mode", json!("service")),
    ] {
        let mut invalid = cmd.clone();
        invalid["create_payload"][k] = val;
        assert!(protocol::validate_command(&invalid).is_err())
    }
    cmd["operation"] = json!("start_instance");
    assert!(protocol::validate_command(&cmd).is_err());
    assert!(
        protocol::validate_command(&json!({"operation":"deploy_instance","runtime_type":"codex"}))
            .is_err()
    );
    assert!(
        protocol::validate_create(
            "openclaw",
            &json!({"name":"demo","kind":"dingtalk","dingtalk_client_id":"app"})
        )
        .is_err()
    );
    protocol::validate_command(&json!({
        "runtime_type": protocol::OPS,
        "operation": "get_instance_logs",
        "operation_payload": {"kind":"service_logs","lines":120}
    }))
    .unwrap();
    protocol::validate_command(&json!({
        "runtime_type": protocol::OPS,
        "operation": "diagnose_instance",
        "operation_payload": {"kind":"service_diagnose","auto_recover":false}
    }))
    .unwrap();
    assert!(
        protocol::schema(
            "HubServiceLogsPayloadV1",
            &json!({"kind":"service_logs","lines":201})
        )
        .is_err()
    );
    assert!(
        protocol::validate_command(&json!({
            "runtime_type": "codex",
            "operation": "diagnose_instance",
            "operation_payload": {"kind":"service_diagnose","auto_recover":false}
        }))
        .is_err()
    );
}
#[test]
fn schedule_validation() {
    for bad in [
        json!({"kind":"interval","seconds":59}),
        json!({"kind":"cron","expr":"* * * * * *"}),
        json!({"kind":"cron","expr":"* * * * *","timezone":"invalid"}),
        json!({"kind":"interval","seconds":3600,"expr":"0 * * * *"}),
    ] {
        assert!(protocol::schedule(&bad).is_err(), "{bad}")
    }
    protocol::schedule(&json!({"kind":"cron","expr":"0 * * * *","timezone":"Asia/Shanghai"}))
        .unwrap()
}
#[test]
fn endpoints_reject_remote_http_and_credentials() {
    for bad in [
        "http://remote.test",
        "https://name:secret@remote.test",
        "file:///tmp/file",
        "http://localhost.remote.test",
        "https://node.example/?query=1",
        "https://node.example/#fragment",
    ] {
        assert!(!secure_origin(bad))
    }
    assert!(secure_origin("https://node.example"));
    assert!(secure_url("https://node.example/login?requestId=1"));
    assert!(secure_origin("http://127.0.0.1:3900"))
}
#[test]
fn identifiers_and_operator_defaults() {
    for id in ["", ".", "..", "a/b", " a", "é"] {
        assert!(!valid_id(id))
    }
    let a = App::new(
        HashMap::from([(
            "HUB_MACHINE_OPERATORS".into(),
            r#"{"test":["wallet"]}"#.into(),
        )]),
        PathBuf::new(),
    )
    .unwrap();
    assert!(a.operators("wallet").is_empty());
    assert!(protocol::model_allowed(&a, "unlisted").is_err())
}

#[test]
fn machine_alert_thresholds_are_bounded_percentages() {
    for key in [
        "HUB_MACHINE_ALERT_CPU_PERCENT",
        "HUB_MACHINE_ALERT_MEMORY_PERCENT",
        "HUB_MACHINE_ALERT_DISK_PERCENT",
    ] {
        for value in ["1", "90", "100"] {
            assert!(
                App::new(
                    HashMap::from([(key.to_owned(), value.to_owned())]),
                    PathBuf::new()
                )
                .is_ok(),
                "{key}={value}"
            );
        }
        for value in ["0", "101", "-1", "90.5", "invalid"] {
            assert!(
                App::new(
                    HashMap::from([(key.to_owned(), value.to_owned())]),
                    PathBuf::new()
                )
                .is_err(),
                "{key}={value}"
            );
        }
    }
}

#[test]
fn http_and_machine_contracts_are_consistent() {
    let protocol: V =
        serde_json::from_str(include_str!("../../docs/protocols/hub-v1.schema.json")).unwrap();
    for (k, v) in protocol["$defs"].as_object().unwrap() {
        if let Some(schema) = API["components"]["schemas"].get(k) {
            let normalized = schema
                .to_string()
                .replace("#/components/schemas/", "#/$defs/");
            let copy: V = serde_json::from_str(&normalized).unwrap();
            assert_eq!(v["required"], copy["required"], "{k}");
            assert_eq!(v["enum"], copy["enum"], "{k}");
            assert_eq!(
                v["properties"]
                    .as_object()
                    .map(|m| m.keys().collect::<Vec<_>>()),
                copy["properties"]
                    .as_object()
                    .map(|m| m.keys().collect::<Vec<_>>()),
                "{k}"
            );
        }
    }
    assert!(!VALIDATORS.is_empty())
}

#[tokio::test]
async fn api_errors_have_stable_codes_and_matching_request_ids() {
    let api = router(app(Path::new("")));
    for (method, path, status, code) in [
        ("GET", "public/auth/me", 401, "UNAUTHORIZED"),
        ("GET", "public/notfound", 404, "NOT_FOUND"),
        ("GET", "public/machine-enrollments", 404, "NOT_FOUND"),
        ("POST", "public/machine-enrollments", 404, "NOT_FOUND"),
        (
            "POST",
            "public/machine-enrollments/abc/revoke",
            404,
            "NOT_FOUND",
        ),
        (
            "GET",
            "internal/hubs/test/commands",
            405,
            "METHOD_NOT_ALLOWED",
        ),
        (
            "POST",
            "public/machine/enrollments/abc:unknown",
            404,
            "NOT_FOUND",
        ),
        ("POST", "public/ready", 405, "METHOD_NOT_ALLOWED"),
        (
            "POST",
            "public/machine/enrollments",
            422,
            "INVALID_ARGUMENT",
        ),
        (
            "POST",
            "public/machine/enrollments/abc:revoke",
            401,
            "UNAUTHORIZED",
        ),
    ] {
        let (headers, body) = call(&api, method, path, json!({}), "", status).await;
        assert_eq!(body["code"], 1);
        assert_eq!(body["error_code"], code);
        assert_eq!(headers["x-request-id"], text(&body["request_id"]));
        assert!(Uuid::parse_str(text(&body["request_id"])).is_ok());
        assert_eq!(body["detail"], body["message"]);
        assert_eq!(headers["cache-control"], "no-store");
    }
}

#[test]
fn openapi_documents_access_and_error_contracts() {
    for (path, entry) in API["paths"].as_object().unwrap() {
        let internal = path.starts_with("/api/v1/internal/");
        assert!(
            internal || path.starts_with("/api/v1/public/") || path.starts_with("/api/v1/admin/")
        );
        for op in entry.as_object().unwrap().values() {
            assert!(op["security"].is_array(), "{path}");
            if internal {
                assert!(!list(&op["security"]).is_empty(), "{path}");
            }
            assert_eq!(
                op["responses"]["default"]["$ref"],
                "#/components/responses/ApiError"
            );
        }
    }
    assert!(
        API["paths"]["/api/v1/internal/hubs/{hub_id}/commands"]
            .get("get")
            .is_none()
    );
    for (path, entry) in API["paths"].as_object().unwrap() {
        assert!(!path.contains("machine-enrollments"), "{path}");
        for operation in entry.as_object().unwrap().values() {
            assert_ne!(operation["deprecated"], true, "{path}");
        }
    }
}
