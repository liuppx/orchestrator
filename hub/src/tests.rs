use super::{commands::latest, *};
use std::os::unix::fs::PermissionsExt;
#[test]
fn latest_only_after_anchor() {
    let start: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
    let s = json!({"kind":"interval","seconds":60});
    assert_eq!(latest(&s, start, start + Duration::seconds(59)), None);
    assert_eq!(
        latest(&s, start, start + Duration::seconds(659)),
        Some(start + Duration::minutes(10))
    );
    let s = json!({"kind":"cron","expr":"0 9 * * *","timezone":"Asia/Shanghai"});
    assert_eq!(
        latest(&s, start, start + Duration::hours(1)),
        Some(start + Duration::hours(1))
    );
}
#[test]
fn manifests_reject_unapproved_or_writable_scripts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("script.sh");
    let manifest = root.join("ops.toml");
    let db = root.join("state.db");
    write_private(&script, b"exit 0").unwrap();
    let entry = format!(
        "[[tasks]]\nid='check'\nname='Check'\nscript='{}'\n",
        script.display()
    );
    for (config, valid) in [
        (entry.clone(), true),
        (format!("{entry}args=['bad']"), false),
        (format!("{entry}{entry}"), false),
        (entry.replace("check", "../check"), false),
        (
            format!("{entry}schedule={{kind='interval',seconds=30}}"),
            false,
        ),
    ] {
        write_private(&manifest, config.as_bytes()).unwrap();
        assert_eq!(operations::Operations::load(&manifest, &db).is_ok(), valid)
    }
    write_private(&manifest, entry.as_bytes()).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(operations::Operations::load(&manifest, &db).is_err());
    assert!(!db.exists());
}
#[tokio::test]
async fn service_and_task_operations() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("task.sh");
    let path = root.join("ops.toml");
    let db = root.join("state.db");
    write_private(&script, b"exit 0").unwrap();
    write_private(&root.join("scripts/starter.sh"), b"echo $1 >> actions").unwrap();
    write_private(&root.join("scripts/health-check.sh"), b"exit 0").unwrap();
    let config = format!(
        "[[services]]\nid='server'\nname='Server'\ndirectory='{}'\nactions=['start','stop']\nhealth_check=true\n[[tasks]]\nid='check'\nname='Check'\nscript='{}'\nschedule={{kind='interval',seconds=60}}",
        root.display(),
        script.display()
    );
    write_private(&path, config.as_bytes()).unwrap();
    let ops = operations::Operations::load(&path, &db).unwrap();
    for item in ops.items() {
        let key = text(&item["instance_id"]);
        assert!(!item.to_string().contains(root.to_str().unwrap()));
        let cmd = |op: &str| json!({"operation":op,"target_instance_id":key});
        assert_ne!(
            ops.execute(&cmd("delete_instance")).await.unwrap()["phase"],
            "succeeded"
        );
        assert_eq!(
            ops.execute(&cmd("start_instance")).await.unwrap()["phase"],
            "succeeded"
        );
        if item["workload_type"] == "task" {
            assert!(
                operations::Operations::load(&path, &db)
                    .unwrap()
                    .enabled(key)
                    .is_some()
            )
        }
        assert_eq!(
            ops.execute(&cmd("stop_instance")).await.unwrap()["phase"],
            "succeeded"
        );
        assert!(ops.enabled(key).is_none())
    }
    assert_eq!(
        fs::read_to_string(root.join("actions")).unwrap(),
        "start\nstop\n"
    )
}
#[tokio::test]
async fn journal_binds_hub_and_recovers_running_as_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("state.sqlite3");
    let (lock, mut db) = journal::open(&path, "hub").await.unwrap();
    assert!(journal::open(&path, "hub").await.is_err());
    q(
        "INSERT INTO hub_client_runs VALUES(?, 'sample', 'codex', ?, 'schedule',
         'running', NULL, '{}', ?, ?)",
    )
    .bind(id())
    .bind(Utc::now())
    .bind(Utc::now())
    .bind(Utc::now())
    .execute(&mut db)
    .await
    .unwrap();
    db.close().await.unwrap();
    drop(lock);
    assert!(journal::open(&path, "other").await.is_err());
    let (_lock, mut db) = journal::open(&path, "hub").await.unwrap();
    assert_eq!(
        scalar::<_, String>("SELECT state FROM hub_client_runs")
            .fetch_one(&mut db)
            .await
            .unwrap(),
        "unknown"
    );
    assert_eq!(meta(&mut db, "next_sequence").await.unwrap(), "2")
}
