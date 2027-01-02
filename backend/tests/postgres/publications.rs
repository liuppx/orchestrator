use super::*;

fn publish(lab: &Lab, cookie: &str, body: &V) -> RequestBuilder {
    lab.http
        .put(format!(
            "{}/api/v1/public/machines/ops/task-publications/nightly",
            lab.base
        ))
        .header("cookie", cookie)
        .json(body)
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn round_trip_publications() {
    let lab = Lab::setup().await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let root = lab.root.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("approved.sh");
    let manifest = root.join("manifest.toml");
    let output = root.join("completed");
    fs::write(&script, "echo run >> completed\nexit 7\n").unwrap();
    fs::write(
        &manifest,
        format!(
            "[[task_templates]]\nid='nightly'\nname='Nightly'\ntimeout_seconds=30\nscript='{}'\n",
            script.display()
        ),
    )
    .unwrap();
    let args = ["--operations", manifest.to_str().unwrap()];
    let view = || lab.get("public/machines").header("cookie", &cookie);
    lab.cycle("ops", &args).await;
    let initial = request(view(), 200).await;
    assert!(!initial.to_string().contains("approved.sh"));
    let hash = &initial[0]["task_templates"][0]["fingerprint"];
    assert!(hash.is_string(), "{initial}");
    let check = lab
        .command(hub_binary())
        .env("HUB_ID", "ops")
        .env("HUB_BACKEND_URL", &lab.base)
        .env("HUB_CREDENTIAL_FILE", root.join("ops"))
        .args(args)
        .arg("--check")
        .output()
        .await
        .unwrap();
    assert!(check.status.success());
    let summary = String::from_utf8(check.stdout).unwrap();
    assert!(summary.contains(hash.as_str().unwrap()));
    assert!(!summary.contains("approved.sh"));
    assert!(!output.exists());
    let mut body = json!({"expected_revision":0,"fingerprint":hash,"name":"每日检查","timeout_seconds":20,
            "schedule":{"kind":"interval","seconds":60}});
    for (field, bad, status) in [
        ("name", json!("  "), 422),
        ("script", json!("unapproved"), 422),
        ("timeout_seconds", json!(31), 422),
        (
            "schedule",
            json!({"kind":"cron","expr":"invalid","timezone":"Asia/Shanghai"}),
            422,
        ),
        (
            "schedule",
            json!({"kind":"cron","expr":"0 9 * * *","timezone":"Nowhere"}),
            422,
        ),
        ("schedule", json!({"kind":"interval","seconds":59}), 422),
        ("fingerprint", json!("a".repeat(64)), 409),
        ("expected_revision", json!(1), 409),
    ] {
        let mut invalid = body.clone();
        invalid[field] = bad;
        request(publish(&lab, &cookie, &invalid), status).await;
    }
    let save = || publish(&lab, &cookie, &body).send();
    let (a, b) = tokio::join!(save(), save());
    let mut codes = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    codes.sort();
    assert_eq!(codes, [200, 409]);
    assert_eq!(
        request(view(), 200).await[0]["task_publications"][0]["status"],
        "pending"
    );
    body["expected_revision"] = json!(1);
    request(publish(&lab, &cookie, &body), 409).await;
    lab.cycle("ops", &args).await;
    lab.cycle("ops", &args).await;
    let applied = request(view(), 200).await;
    let item = &applied[0]["workloads"][0];
    let key = "published.nightly";
    assert_eq!(applied[0]["task_publications"][0]["status"], "applied");
    assert_eq!(item["instance_id"], key);
    assert_eq!(item["task_revision"], 1);
    assert_eq!(item["observed_state"], "stopped");
    assert!(!output.exists());
    let command = |op: &str, w: &V| {
        lab.post("public/machines/ops/commands",
        json!({"operation":op,"target_instance_id":key,"request_id":Uuid::new_v4(),"target_revision":w["target_revision"]}))
        .header("cookie",&cookie)
    };
    request(command("run_instance_once", item), 202).await;
    request(publish(&lab, &cookie, &body), 409).await;
    lab.cycle("ops", &args).await;
    assert_eq!(fs::read_to_string(&output).unwrap(), "run\n");
    let failed = request(view(), 200).await;
    assert!(has_alert(&failed[0], "hub_task_failed", key));
    assert_eq!(failed[0]["workloads"][0]["latest_run"]["trigger"], "manual");
    request(command("start_instance", item), 202).await;
    lab.cycle("ops", &args).await;
    let active = request(view(), 200).await;
    assert_eq!(active[0]["workloads"][0]["observed_state"], "running");
    request(publish(&lab, &cookie, &body), 409).await;
    let marker = root.join("runtime/hub-client/ops/state.sqlite3.schedules/published.nightly.1");
    assert!(marker.is_file());
    fs::write(&marker, (Utc::now() - Duration::seconds(65)).to_rfc3339()).unwrap();
    lab.cycle("ops", &args).await;
    assert_eq!(fs::read_to_string(&output).unwrap(), "run\nrun\n");
    request(command("stop_instance", &active[0]["workloads"][0]), 202).await;
    lab.cycle("ops", &args).await;
    body["timeout_seconds"] = json!(18);
    assert_eq!(
        request(publish(&lab, &cookie, &body), 200).await["revision"],
        2
    );
    request(command("start_instance", item), 409).await;
    assert_eq!(
        request(view(), 200).await[0]["workloads"][0]["capabilities"],
        json!([])
    );
    lab.cycle("ops", &args).await;
    request(command("start_instance", item), 409).await;
    let changed = request(view(), 200).await;
    assert_eq!(changed[0]["workloads"][0]["observed_state"], "stopped");
    assert_eq!(
        changed[0]["workloads"][0]["latest_run"]["trigger"],
        "schedule"
    );
    body["expected_revision"] = json!(2);
    body["schedule"] = json!({"kind":"cron","expr":"0 9 * * *","timezone":"Asia/Shanghai"});
    request(publish(&lab, &cookie, &body), 200).await;
    lab.cycle("ops", &args).await;
    let cron = request(view(), 200).await;
    assert_eq!(
        cron[0]["workloads"][0]["schedule"]["timezone"],
        "Asia/Shanghai"
    );
    request(command("start_instance", &cron[0]["workloads"][0]), 202).await;
    lab.cycle("ops", &args).await;
    fs::write(&script, "sleep 4\necho changed >> completed\n").unwrap();
    lab.cycle("ops", &args).await;
    let removed = request(view(), 200).await;
    assert_eq!(removed[0]["workloads"], json!([]));
    assert_eq!(
        removed[0]["task_publications"][0]["status"],
        "authorization_changed"
    );
    body["expected_revision"] = json!(3);
    body["schedule"] = V::Null;
    body["timeout_seconds"] = json!(1);
    request(publish(&lab, &cookie, &body), 409).await;
    body["fingerprint"] = removed[0]["task_templates"][0]["fingerprint"].clone();
    request(publish(&lab, &cookie, &body), 200).await;
    lab.cycle("ops", &args).await;
    let manual = request(view(), 200).await;
    request(
        command("run_instance_once", &manual[0]["workloads"][0]),
        202,
    )
    .await;
    lab.cycle("ops", &args).await;
    let timed_out = request(view(), 200).await;
    assert_eq!(
        timed_out[0]["workloads"][0]["latest_run"]["error_code"],
        "TASK_TIMEOUT"
    );
    assert!(has_alert(&timed_out[0], "hub_task_failed", key));
    assert_eq!(
        manual[0]["workloads"][0]["capabilities"],
        json!(["run_instance_once"])
    );
    assert_eq!(fs::read_to_string(&output).unwrap(), "run\nrun\n");
    assert_eq!(
        scalar::<_, i64>("SELECT count(*) FROM machine_task_publications")
            .fetch_one(&lab.pg)
            .await
            .unwrap(),
        4
    );
    q("UPDATE machine_hubs SET inventory_received_at=now()-interval '5 minutes'")
        .execute(&lab.pg)
        .await
        .unwrap();
    body["expected_revision"] = json!(4);
    request(publish(&lab, &cookie, &body), 409).await;
    lab.cleanup().await
}

#[tokio::test]
#[ignore = "isolated PostgreSQL"]
async fn service_adoption_grants_no_publication_rights() {
    let lab = Lab::with_service_adopter(false, "other", Some(WALLET)).await;
    let cookie = lab.login().await;
    lab.enroll("ops").await;
    let data = request(lab.get("public/machines").header("cookie", &cookie), 200).await;
    assert_eq!(data[0]["can_publish_tasks"], false);
    assert!(data[0].get("task_templates").is_none());
    assert!(data[0].get("task_publications").is_none());
    request(publish(&lab,&cookie,&json!({"name":"Check","schedule":null,"expected_revision":0,"timeout_seconds":10,"fingerprint":"a".repeat(64)})),403).await;
    lab.cleanup().await
}
