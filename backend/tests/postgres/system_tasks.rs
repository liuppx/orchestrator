use super::*;

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn discover_adopt_alarm_and_release_without_host_commands() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let token = fs::read_to_string(lab.root.path().join("ops")).unwrap();
    let features=request(lab.post("internal/hubs/ops/heartbeat",json!({
        "protocol_version":"1.0","hub_version":"v1","hostname":"test","operating_system":"linux","architecture":"x86_64","adapters":[]
    })).bearer_auth(&token),200).await;
    assert_eq!(features["supports_system_tasks"], true);
    let inventory = |rev, items: V, complete, at| {
        lab.http.put(format!("{}/api/v1/internal/hubs/ops/inventory",lab.base))
        .bearer_auth(&token).json(&json!({"protocol_version":"1.0","revision":rev,"captured_at":Utc::now(),"instances":[],
        "system_task_scan":{"sampled_at":at,"sources":[{"source":"cron","complete":complete,"items":items},
            {"source":"systemd","complete":true,"items":[{"id":format!("sys.{}","c".repeat(64)),"name":"daily.timer","next_at":Utc::now()}]}]}}))
    };
    let key = format!("sys.{}", "a".repeat(64));
    let job = json!({"id":key,"name":"cron.d.daily:3","expression":"0 1 * * *","timezone":"Asia/Shanghai"});
    let mut bad = job.clone();
    bad["command"] = json!("private");
    request(inventory(1, json!([bad]), true, Utc::now()), 422).await;
    request(inventory(1, json!([job, job]), true, Utc::now()), 422).await;
    request(inventory(1, json!([job]), true, Utc::now()), 200).await;
    let view = || lab.get("public/machines").header("cookie", &cookie);
    let first = request(view(), 200).await;
    let task = &first[0]["system_tasks"][0];
    assert_eq!(task["managed"], false);
    assert!(task["next_at"].is_string());
    assert_eq!(first[0]["system_tasks"][1]["source"], "systemd");
    assert_eq!(first[0]["workloads"], json!([]));
    let change = |hub: &str, action: &str, rev: &V| {
        lab.http
            .put(format!(
                "{}/api/v1/public/machines/{hub}/system-tasks/{key}",
                lab.base
            ))
            .json(&json!({"action":action,"expected_revision":rev}))
    };
    let revision = &task["revision"];
    request(change("ops", "adopt", revision), 401).await;
    request(
        change("other", "adopt", revision).header("cookie", &cookie),
        404,
    )
    .await;
    let op = |action: &str, rev: &V| change("ops", action, rev).header("cookie", &cookie);
    request(op("execute", revision), 422).await;
    request(op("adopt", &json!("f".repeat(64))), 409).await;
    request(op("adopt", revision), 200).await;
    request(op("adopt", revision), 409).await;
    let second = request(view(), 200).await;
    let managed = &second[0]["system_tasks"][0];
    assert_eq!(managed["managed"], true);
    request(inventory(2, json!([]), false, Utc::now()), 200).await;
    let partial = request(view(), 200).await;
    assert_eq!(partial[0]["system_tasks"][1]["status"], "unknown");
    assert!(!has_alert(&partial[0], "system_task_missing", &key));
    request(inventory(3, json!([]), true, Utc::now()), 200).await;
    let missing = request(view(), 200).await;
    assert_eq!(missing[0]["system_tasks"][1]["status"], "missing");
    assert!(has_alert(&missing[0], "system_task_missing", &key));
    orchestrator::evaluate_alerts(&lab.app).await.unwrap();
    request(inventory(4, json!([job]), true, Utc::now()), 200).await;
    orchestrator::evaluate_alerts(&lab.app).await.unwrap();
    let recovered:bool=scalar("SELECT resolved_at IS NOT NULL FROM machine_alert_incidents WHERE alert->>'code'='system_task_missing'").fetch_one(&lab.pg).await.unwrap();
    assert!(recovered);
    request(op("unmanage", revision), 409).await;
    request(inventory(5, json!([]), true, Utc::now()), 200).await;
    orchestrator::evaluate_alerts(&lab.app).await.unwrap();
    request(op("unmanage", &managed["revision"]), 200).await;
    orchestrator::evaluate_alerts(&lab.app).await.unwrap();
    let closed:bool=scalar("SELECT EXISTS (SELECT FROM machine_alert_incidents WHERE monitoring_ended AND resolved_at IS NOT NULL AND alert->>'code'='system_task_missing')").fetch_one(&lab.pg).await.unwrap();
    assert!(closed);
    request(inventory(6, json!([job]), true, Utc::now()), 200).await;
    assert_eq!(
        request(view(), 200).await[0]["system_tasks"][0]["managed"],
        false
    );
    request(
        inventory(7, json!([job]), true, Utc::now() - Duration::minutes(3)),
        200,
    )
    .await;
    request(op("adopt", revision), 409).await;
    let host_commands: i64 = scalar("SELECT count(*) FROM machine_hub_commands")
        .fetch_one(&lab.pg)
        .await
        .unwrap();
    let audit: i64 =
        scalar("SELECT count(*) FROM audit_events WHERE action LIKE 'machine.system_task.%'")
            .fetch_one(&lab.pg)
            .await
            .unwrap();
    assert_eq!((host_commands, audit), (0, 2));
    lab.cleanup().await;
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn service_adoption_does_not_grant_task_management() {
    let lab = Lab::with_service_adopter(
        false,
        "0x1111111111111111111111111111111111111111",
        Some(WALLET),
    )
    .await;
    lab.enroll("ops").await;
    let cookie = lab.login().await;
    let url = format!(
        "{}/api/v1/public/machines/ops/system-tasks/sys.{}",
        lab.base,
        "f".repeat(64)
    );
    request(
        lab.http
            .put(url)
            .header("cookie", &cookie)
            .json(&json!({"action":"adopt","expected_revision":"a".repeat(64)})),
        403,
    )
    .await;
    lab.cleanup().await;
}
