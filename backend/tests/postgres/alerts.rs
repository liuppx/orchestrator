//! Exercise the actual HTTP API, isolated database and a local Webhook receiver.
use super::*;

async fn alert_sample(lab: &Lab, hub: &str, cpu: f64) {
    let now = Utc::now();
    let meta = json!({"resources":{"sampled_at":now,"cpu_percent":cpu},"hostname":"private-host"});
    q(
        "UPDATE machine_hubs SET metadata_json=$2,status='online',last_seen_at=now(),
        inventory_json=$3,inventory_received_at=now() WHERE id=$1",
    )
    .bind(hub)
    .bind(meta)
    .bind(json!({"captured_at":now,"instances":[]}))
    .execute(&lab.pg)
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn alert_lifecycle_is_scoped_and_stale_data_never_proves_recovery() {
    use orchestrator::evaluate_alerts;
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    for hub in ["ops", "hidden"] {
        lab.enroll(hub).await;
        alert_sample(&lab, hub, 95.).await;
    }
    let path = "public/machine/alerts";
    request(lab.get(path), 401).await;
    let history = || lab.get(path).header("cookie", &cookie);
    let (first, second) = tokio::join!(evaluate_alerts(&lab.app), evaluate_alerts(&lab.app));
    first.unwrap();
    second.unwrap();
    evaluate_alerts(&lab.app).await.unwrap();
    let result = request(history(), 200).await;
    assert_eq!(result["webhook_enabled"], false);
    assert_eq!(result["items"].as_array().unwrap().len(), 1);
    let item = &result["items"][0];
    assert_eq!(item["alert"]["code"], "cpu_high");
    assert_eq!(item["occurrences"], 1);
    let id = item["id"].as_str().unwrap();
    let url = format!("public/machines/ops/alerts/{id}/actions");
    let post = |body| lab.post(&url, body).header("cookie", &cookie);
    let ack = json!({"action":"acknowledge","expected_revision":1});
    request(lab.post(&url, ack.clone()), 401).await;
    request(
        lab.post(&url.replace("/ops/", "/hidden/"), ack.clone())
            .header("cookie", &cookie),
        404,
    )
    .await;
    request(
        post(json!({"action":"silence","expected_revision":1,"hours":3})),
        422,
    )
    .await;
    request(post(ack.clone()), 200).await;
    request(post(ack), 409).await;
    request(
        post(json!({"action":"silence","expected_revision":2,"hours":4})),
        200,
    )
    .await;
    alert_sample(&lab, "ops", 99.).await;
    evaluate_alerts(&lab.app).await.unwrap();
    let result = request(history(), 200).await;
    let item = &result["items"][0];
    assert_eq!(item["occurrences"], 2);
    assert_eq!(item["silenced"], true);
    assert!(item["acknowledged_at"].is_string());
    request(
        post(json!({"action":"unsilence","expected_revision":3})),
        200,
    )
    .await;
    let audited: i64 =
        scalar("SELECT count(*) FROM audit_events WHERE action LIKE 'machine.alert.%'")
            .fetch_one(&lab.pg)
            .await
            .unwrap();
    assert_eq!(audited, 3);
    q("UPDATE machine_hubs SET last_seen_at=now()-interval '5 minutes' WHERE id='ops'")
        .execute(&lab.pg)
        .await
        .unwrap();
    evaluate_alerts(&lab.app).await.unwrap();
    let result = request(history(), 200).await;
    let old = result["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id)
        .unwrap();
    assert_eq!(old["unverified"], true);
    assert!(old["resolved_at"].is_null());
    alert_sample(&lab, "ops", 50.).await;
    evaluate_alerts(&lab.app).await.unwrap();
    let result = request(history(), 200).await;
    assert!(
        result["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["resolved_at"].is_string())
    );
    request(
        post(json!({"action":"silence","expected_revision":6,"hours":1})),
        409,
    )
    .await;
    alert_sample(&lab, "ops", 99.).await;
    evaluate_alerts(&lab.app).await.unwrap();
    let result = request(history(), 200).await;
    assert_ne!(result["items"][0]["id"], id);
    assert!(result["items"][0]["acknowledged_at"].is_null());
    assert!(!orchestrator::deliver_alert(&lab.app).await.unwrap());
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn alert_adopter_can_read_but_not_acknowledge() {
    let lab = Lab::with_service_adopter(
        false,
        "0x1111111111111111111111111111111111111111",
        Some(WALLET),
    )
    .await;
    lab.enroll("ops").await;
    let cookie = lab.login().await;
    alert_sample(&lab, "ops", 99.).await;
    orchestrator::evaluate_alerts(&lab.app).await.unwrap();
    let result = request(
        lab.get("public/machine/alerts").header("cookie", &cookie),
        200,
    )
    .await;
    let id = result["items"][0]["id"].as_str().unwrap();
    request(
        lab.post(
            &format!("public/machines/ops/alerts/{id}/actions"),
            json!({"action":"acknowledge","expected_revision":1}),
        )
        .header("cookie", &cookie),
        403,
    )
    .await;
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn alert_webhook_retries_same_event_suppresses_muted_and_reports_recovery() {
    use axum::http::{HeaderMap, StatusCode};
    use orchestrator::{deliver_alert, evaluate_alerts};
    let lab = Lab::setup().await;
    lab.enroll("ops").await;
    let cookie = lab.login().await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(10);
    let url = serve(Router::new().route(
        "/events",
        post(move |headers: HeaderMap, Json(body): Json<V>| {
            let tx = tx.clone();
            async move {
                assert_eq!(headers["Authorization"], "Bearer local-test");
                assert_eq!(
                    headers["idempotency-key"],
                    body["event_id"].as_str().unwrap()
                );
                let first = tx.capacity() == 10 && body["event"] == "opened";
                tx.send(body).await.unwrap();
                if first {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::NO_CONTENT
                }
            }
        }),
    ))
    .await;
    let monitor = App::new(
        HashMap::from([
            ("HUB_DATABASE_URL".into(), lab.url.clone()),
            (
                "HUB_MACHINE_ALERT_WEBHOOK_URL".into(),
                format!("{url}/events"),
            ),
            (
                "HUB_MACHINE_ALERT_WEBHOOK_TOKEN".into(),
                "local-test".into(),
            ),
            (
                "HUB_PUBLIC_BASE_URL".into(),
                "https://console.example.org".into(),
            ),
        ]),
        lab.root.path().to_owned(),
    )
    .unwrap();
    alert_sample(&lab, "ops", 99.).await;
    evaluate_alerts(&monitor).await.unwrap();
    let (a, b) = tokio::join!(deliver_alert(&monitor), deliver_alert(&monitor));
    assert_ne!(a.unwrap(), b.unwrap());
    assert!(!deliver_alert(&monitor).await.unwrap());
    q("UPDATE machine_alert_deliveries SET available_at=now()")
        .execute(&lab.pg)
        .await
        .unwrap();
    assert!(deliver_alert(&monitor).await.unwrap());
    let opened = rx.try_recv().unwrap();
    assert_eq!(opened, rx.try_recv().unwrap());
    assert_eq!(opened["event"], "opened");
    assert!(!opened.to_string().contains("private-host"));
    assert!(!opened.to_string().contains("local-test"));
    let id = opened["incident_id"].as_str().unwrap();
    assert_eq!(
        opened["console_url"],
        format!("https://console.example.org/machines?incident={id}")
    );
    let action = |body| {
        lab.post(&format!("public/machines/ops/alerts/{id}/actions"), body)
            .header("cookie", &cookie)
    };
    q("UPDATE machine_alert_incidents SET next_notification_at=now()")
        .execute(&lab.pg)
        .await
        .unwrap();
    evaluate_alerts(&monitor).await.unwrap();
    request(
        action(json!({"action":"silence","hours":1,"expected_revision":1})),
        200,
    )
    .await;
    assert!(!deliver_alert(&monitor).await.unwrap());
    q("UPDATE machine_alert_incidents SET next_notification_at=now()")
        .execute(&lab.pg)
        .await
        .unwrap();
    evaluate_alerts(&monitor).await.unwrap();
    assert!(!deliver_alert(&monitor).await.unwrap());
    q("UPDATE machine_alert_incidents SET silenced_until=now()-interval '1 second'")
        .execute(&lab.pg)
        .await
        .unwrap();
    evaluate_alerts(&monitor).await.unwrap();
    assert!(deliver_alert(&monitor).await.unwrap());
    assert_eq!(rx.try_recv().unwrap()["event"], "reminder");
    request(
        action(json!({"action":"acknowledge","expected_revision":2})),
        200,
    )
    .await;
    q("UPDATE machine_alert_incidents SET next_notification_at=now()")
        .execute(&lab.pg)
        .await
        .unwrap();
    evaluate_alerts(&monitor).await.unwrap();
    assert!(!deliver_alert(&monitor).await.unwrap());
    alert_sample(&lab, "ops", 20.).await;
    evaluate_alerts(&monitor).await.unwrap();
    assert!(deliver_alert(&monitor).await.unwrap());
    assert_eq!(rx.try_recv().unwrap()["event"], "resolved");
    assert!(!deliver_alert(&monitor).await.unwrap());
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn alert_history_retention_links_and_current_permission() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    let mut ids = vec![];
    for hub in ["ops", "hidden"] {
        lab.enroll(hub).await;
        alert_sample(&lab, hub, 99.).await;
        orchestrator::evaluate_alerts(&lab.app).await.unwrap();
        let id: String = scalar(
            "SELECT id FROM machine_alert_incidents WHERE hub_id=$1 AND resolved_at IS NULL",
        )
        .bind(hub)
        .fetch_one(&lab.pg)
        .await
        .unwrap();
        ids.push(id);
    }
    let list = || lab.get("public/machine/alerts").header("cookie", &cookie);
    let history = |id: &str| list().query(&[("incident_id", id)]);
    request(history("bad"), 422).await;
    assert_eq!(
        request(history(&ids[1]), 200).await["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    q("UPDATE machine_alert_incidents SET resolved_at=now()-interval '2 days' WHERE hub_id='ops'")
        .execute(&lab.pg)
        .await
        .unwrap();
    for n in 1..=31 {
        q(
            "INSERT INTO machine_alert_incidents(id,hub_id,alert_key,alert,resolved_at)
            SELECT $1,hub_id,alert_key,alert,now()-make_interval(mins=>$2)
            FROM machine_alert_incidents WHERE id=$3",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(n)
        .bind(&ids[0])
        .execute(&lab.pg)
        .await
        .unwrap();
    }
    let recent = request(list(), 200).await;
    assert_eq!(recent["items"].as_array().unwrap().len(), 30);
    assert!(!recent.to_string().contains(&ids[0]));
    let linked = request(history(&ids[0]), 200).await;
    assert_eq!(linked["items"].as_array().unwrap().len(), 31);
    assert_eq!(linked["items"][30]["id"], ids[0]);
    q("UPDATE machine_alert_incidents SET resolved_at=now()-interval '91 days' WHERE id=$1")
        .bind(&ids[0])
        .execute(&lab.pg)
        .await
        .unwrap();
    orchestrator::evaluate_alerts(&lab.app).await.unwrap();
    assert!(
        !request(history(&ids[0]), 200)
            .await
            .to_string()
            .contains(&ids[0])
    );
    lab.cleanup().await;
}
