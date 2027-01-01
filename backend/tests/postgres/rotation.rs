//! Real Hub handoff and PostgreSQL serialization, isolated from deployment credentials.
use super::*;

const PREPARE: &str = "internal/hubs/ops/credential-rotations";
const CONFIRM: &str = "internal/hubs/ops/credential-rotations:confirm";
const CLAIM: &str = "internal/hubs/ops/commands:claim";

async fn enable(lab: &mut Lab) -> String {
    let cid: String = scalar("SELECT id FROM machine_hub_credentials WHERE hub_id='ops'")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    let app = App::new(
        HashMap::from([
            ("HUB_DATABASE_URL".into(), lab.url.clone()),
            ("HUB_ADMIN_TOKEN".into(), "test-admin".into()),
            (
                "HUB_CREDENTIAL_AUTO_ROTATION".into(),
                json!({"ops":cid}).to_string(),
            ),
        ]),
        lab.root.path().to_owned(),
    )
    .unwrap();
    lab.base = serve(router(app)).await;
    cid
}

async fn due(lab: &Lab) {
    q("UPDATE machine_hub_credentials SET expires_at=now()+interval '13 days' WHERE hub_id='ops'")
        .execute(&lab.pg)
        .await
        .unwrap();
}

fn post(lab: &Lab, path: &str, token: &str) -> RequestBuilder {
    lab.post(path, json!({})).bearer_auth(token)
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn only_selected_credential_can_prepare_and_revocation_cancels_confirmation() {
    let mut lab = Lab::setup().await;
    lab.enroll("ops").await;
    let old = fs::read_to_string(lab.root.path().join("ops")).unwrap();
    request(post(&lab, PREPARE, &old), 403).await;
    let cid = enable(&mut lab).await;
    request(post(&lab, PREPARE, &old), 409).await;
    request(post(&lab, CONFIRM, &old), 401).await;
    request(post(&lab, PREPARE, "test-admin"), 401).await;
    let other = request(
        post(&lab, "internal/hubs/ops/credentials", "test-admin"),
        200,
    )
    .await;
    due(&lab).await;
    request(post(&lab, PREPARE, other["token"].as_str().unwrap()), 403).await;
    request(
        lab.post(PREPARE, json!({"expires_in_seconds":800}))
            .bearer_auth(&old),
        422,
    )
    .await;
    let start = || post(&lab, PREPARE, &old).send();
    let (a, b) = tokio::join!(start(), start());
    let (mut a, mut b) = (a.unwrap(), b.unwrap());
    if a.status() == 409 {
        std::mem::swap(&mut a, &mut b);
    }
    assert_eq!(a.status(), 200);
    assert_eq!(b.status(), 409);
    let staged = a.json::<V>().await.unwrap();
    let candidate = staged["token"].as_str().unwrap();
    request(post(&lab, CLAIM, candidate), 401).await;
    request(post(&lab, CLAIM, &old), 200).await;
    request(
        post(
            &lab,
            "internal/hubs/other/credential-rotations:confirm",
            candidate,
        ),
        401,
    )
    .await;
    request(
        post(
            &lab,
            &format!("internal/hubs/ops/credentials/{cid}/revoke"),
            "test-admin",
        ),
        200,
    )
    .await;
    request(post(&lab, CONFIRM, candidate), 401).await;
    request(post(&lab, PREPARE, &old), 401).await;
    request(post(&lab, CLAIM, other["token"].as_str().unwrap()), 200).await;
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn hub_renews_once_and_never_publishes_the_candidate() {
    let mut lab = Lab::setup().await;
    lab.enroll("ops").await;
    let cid = enable(&mut lab).await;
    let path = lab.root.path().join("ops");
    let old = fs::read_to_string(&path).unwrap();
    lab.cycle("ops", &["--simulate"]).await;
    assert!(fs::read_to_string(&path).unwrap() == old);
    due(&lab).await;
    lab.cycle("ops", &["--simulate"]).await;
    let new = fs::read_to_string(&path).unwrap();
    assert!(old != new && new.len() == 64);
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    request(post(&lab, CLAIM, &old), 401).await;
    request(post(&lab, CLAIM, &new), 200).await;
    lab.cycle("ops", &["--simulate"]).await;
    assert!(fs::read_to_string(&path).unwrap() == new);
    let items = request(
        lab.get("internal/hubs/ops/credentials")
            .bearer_auth("test-admin"),
        200,
    )
    .await;
    assert_eq!(items["items"].as_array().unwrap().len(), 1);
    let cred = &items["items"][0];
    assert_eq!(cred["credential_id"], cid);
    assert!(cred["rotated_at"].is_string() && cred["pending_until"].is_null());
    assert!(
        cred["expires_at"]
            .as_str()
            .unwrap()
            .parse::<chrono::DateTime<Utc>>()
            .unwrap()
            > Utc::now() + Duration::days(89)
    );
    let rows: Vec<String> = scalar("SELECT row_to_json(e)::text FROM audit_events e UNION ALL SELECT row_to_json(h)::text FROM machine_hubs h UNION ALL SELECT row_to_json(c)::text FROM machine_hub_credentials c")
        .fetch_all(&lab.pg).await.unwrap();
    let visible = format!("{}{}", items, rows.concat());
    assert!(!visible.contains(&new) && !visible.contains(&old));
    assert_eq!(visible.matches("hub.credential.rotate").count(), 1);
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn recovers_after_lost_prepare_or_confirmation_and_rejects_expired_tokens() {
    let mut lab = Lab::setup().await;
    lab.enroll("ops").await;
    enable(&mut lab).await;
    due(&lab).await;
    let path = lab.root.path().join("ops");
    let old = fs::read_to_string(&path).unwrap();
    let lost = request(post(&lab, PREPARE, &old), 200).await;
    q("UPDATE machine_hub_credentials SET pending_until=now()-interval '1 second'")
        .execute(&lab.pg)
        .await
        .unwrap();
    request(post(&lab, CONFIRM, lost["token"].as_str().unwrap()), 401).await;
    let stage = request(post(&lab, PREPARE, &old), 200).await;
    let candidate = stage["token"].as_str().unwrap();
    let key = orchestrator_shared::digest(format!("ops\n{old}"));
    let pending = path.with_file_name(format!(".rotation-{key}"));
    orchestrator_shared::state::write_private(&pending, candidate.as_bytes()).unwrap();
    // Crash after server commit, before the Hub gets the response or renames the file.
    let confirmed = request(post(&lab, CONFIRM, candidate), 200).await;
    request(post(&lab, CLAIM, &old), 401).await;
    lab.cycle("ops", &["--simulate"]).await;
    assert!(!pending.exists() && fs::read_to_string(&path).unwrap() == candidate);
    assert_eq!(
        confirmed,
        request(post(&lab, CONFIRM, candidate), 200).await
    );
    q("UPDATE machine_hub_credentials SET expires_at=now()-interval '1 second'")
        .execute(&lab.pg)
        .await
        .unwrap();
    request(post(&lab, PREPARE, candidate), 401).await;
    request(post(&lab, CONFIRM, candidate), 401).await;
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn untrusted_rotation_directory_keeps_current_heartbeat() {
    let mut lab = Lab::setup().await;
    lab.enroll("ops").await;
    enable(&mut lab).await;
    due(&lab).await;
    let root = lab.root.path();
    let path = root.join("ops");
    let old = fs::read_to_string(&path).unwrap();
    let mode = root.metadata().unwrap().permissions();
    fs::set_permissions(root, fs::Permissions::from_mode(0o770)).unwrap();
    lab.cycle("ops", &["--simulate"]).await;
    fs::set_permissions(root, mode).unwrap();
    assert!(fs::read_to_string(&path).unwrap() == old);
    let untouched: bool = scalar("SELECT pending_digest IS NULL AND rotated_at IS NULL AND last_used_at IS NOT NULL FROM machine_hub_credentials")
        .fetch_one(&lab.pg).await.unwrap();
    assert!(untouched);
    lab.cycle("ops", &["--simulate"]).await;
    assert!(fs::read_to_string(&path).unwrap() != old);
    lab.cleanup().await;
}
