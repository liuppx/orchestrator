//! Derive current alerts from the same filtered, freshness-checked view the operator sees.
use super::*;

const METRICS: [(&str, &str, &str, &str); 3] = [
    (
        "cpu_percent",
        "HUB_MACHINE_ALERT_CPU_PERCENT",
        "cpu_high",
        "CPU",
    ),
    (
        "memory_percent",
        "HUB_MACHINE_ALERT_MEMORY_PERCENT",
        "memory_high",
        "内存",
    ),
    (
        "disk_percent",
        "HUB_MACHINE_ALERT_DISK_PERCENT",
        "disk_high",
        "根分区",
    ),
];

pub(crate) fn validate_thresholds(vars: &HashMap<String, String>) -> anyhow::Result<()> {
    for (_, key, _, _) in METRICS {
        if let Some(value) = vars.get(key).filter(|value| !value.is_empty()) {
            anyhow::ensure!(
                value.parse::<u8>().is_ok_and(|n| (1..=100).contains(&n)),
                "invalid {key}: expected an integer from 1 to 100"
            );
        }
    }
    Ok(())
}

struct Target<'a> {
    kind: &'a str,
    id: &'a str,
    name: &'a str,
}

impl Target<'_> {
    fn alert(&self, code: &str, severity: &str, title: &str, detail: &str, at: &V) -> V {
        json!({
            "id": format!("{code}:{}", self.id),
            "code": code, "severity": severity,
            "target_kind": self.kind, "target_id": self.id, "target_name": self.name,
            "title": title, "detail": detail, "observed_at": at
        })
    }
}

pub(super) fn current(a: &App, view: &V) -> Vec<V> {
    let machine = Target {
        kind: "machine",
        id: text(&view["id"]),
        name: text(&view["display_name"]),
    };
    match text(&view["status"]) {
        "online" => {}
        "offline" => {
            return vec![machine.alert(
                "machine_offline",
                "critical",
                "机器离线",
                "未收到新的 Hub 心跳，请检查 Hub 进程和网络连接。",
                &view["last_seen_at"],
            )];
        }
        // Enrollment may still be waiting for the first heartbeat.
        _ => return vec![],
    }

    let mut alerts = Vec::new();
    let resources = &view["resources"];
    let sampled = &resources["sampled_at"];
    if view["resources_stale"] == true {
        alerts.push(machine.alert(
            "resource_sample_stale",
            "warning",
            "资源采样未更新",
            "未收到有效的资源采样，请检查 Hub 采集和机器时钟。",
            sampled,
        ));
    } else {
        for (key, env, code, label) in METRICS {
            let threshold = a.num(env, 90);
            if let Some(value) = resources[key].as_f64().filter(|n| *n >= threshold as f64) {
                let mut alert = machine.alert(
                    code,
                    "warning",
                    &format!("{label} 使用率偏高"),
                    &format!("使用率 {value:.1}%，告警阈值 {threshold}%。"),
                    sampled,
                );
                alert["value"] = resources[key].clone();
                alert["threshold"] = json!(threshold);
                alerts.push(alert);
            }
        }
    }

    let captured = &view["inventory_captured_at"];
    if view["inventory_stale"] == true {
        alerts.push(machine.alert(
            "inventory_stale",
            "warning",
            "服务清单未更新",
            "未收到有效的服务清单，请检查 Hub 同步和机器时钟。",
            captured,
        ));
        return alerts;
    }
    for item in list(&view["workloads"]) {
        if item["stale"] != false {
            continue;
        }
        let target = Target {
            kind: text(&item["workload_type"]),
            id: text(&item["instance_id"]),
            name: text(&item["display_name"]),
        };
        match target.kind {
            "service" => {
                let (severity, title, detail) = match text(&item["observed_state"]) {
                    "error" => (
                        "critical",
                        "服务运行异常",
                        "服务启动或运行失败，请检查服务状态和日志。",
                    ),
                    "degraded" => (
                        "warning",
                        "服务降级",
                        "服务未通过就绪检查，请核对探测结果。",
                    ),
                    _ => continue,
                };
                alerts.push(target.alert(
                    "service_unhealthy",
                    severity,
                    title,
                    detail,
                    &item["observed_at"],
                ));
            }
            "task" => {
                let run = &item["latest_run"];
                if run["status"] == "failed" {
                    alerts.push(target.alert(
                        "hub_task_failed",
                        "warning",
                        "Hub 任务执行失败",
                        "请查看最近一次执行的触发方式、错误码和退出码。",
                        &run["updated_at"],
                    ));
                    continue;
                }
                let report = &item["cron_observation"]["report"];
                let (code, title) = match text(&report["status"]) {
                    "failed" => ("scheduled_task_failed", "定时任务失败"),
                    "needs_attention" => ("scheduled_task_attention", "定时任务需关注"),
                    _ => continue,
                };
                alerts.push(target.alert(
                    code,
                    "warning",
                    title,
                    "请核对最近一次 cron 报告和执行历史。",
                    &report["updated_at"],
                ));
            }
            _ => {}
        }
    }
    for job in list(&view["system_tasks"]) {
        if job["managed"] == true && job["status"] == "missing" {
            let target = Target {
                kind: "system_task",
                id: text(&job["id"]),
                name: text(&job["name"]),
            };
            alerts.push(target.alert(
                "system_task_missing",
                "warning",
                "已纳管计划缺失",
                "完整扫描未发现该计划，请核对是否删除、修改或迁移。",
                &view["task_discovery"]["sampled_at"],
            ));
        }
    }
    for issue in list(&view["discovery_issues"]) {
        let id = text(&issue["service_id"]);
        let target = Target {
            kind: "discovery",
            id,
            name: id,
        };
        alerts.push(target.alert(
            "service_discovery_issue",
            "warning",
            "服务发现异常",
            text(&issue["reason"]),
            captured,
        ));
    }
    alerts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> V {
        let now = Utc::now();
        json!({
            "id":"hub-a", "display_name":"prod-api-01", "status":"online", "last_seen_at": now,
            "metadata_json":{"resources":{"sampled_at":now,"cpu_percent":89.9}},
            "inventory_received_at":now, "inventory_json":{"captured_at":now, "instances":[]}
        })
    }

    fn alerts(app: &App, row: &V) -> V {
        let view = observations::machine(app, row, false, false);
        let alerts = V::Array(current(app, &view));
        let contract =
            jsonschema::validator_for(&API["components"]["schemas"]["MachineAlert"]).unwrap();
        for alert in list(&alerts) {
            contract.validate(alert).unwrap();
        }
        alerts
    }

    #[test]
    fn resources_use_fresh_samples_and_inclusive_thresholds() {
        let app = App::new(
            HashMap::from([
                ("HUB_MACHINE_ALERT_MEMORY_PERCENT".into(), "80".into()),
                ("HUB_MACHINE_ALERT_DISK_PERCENT".into(), "100".into()),
            ]),
            PathBuf::new(),
        )
        .unwrap();
        let mut hub = row();
        assert_eq!(alerts(&app, &hub), json!([]));
        hub["metadata_json"]["resources"] = json!({
            "sampled_at":Utc::now(), "cpu_percent":90.0,
            "memory_total_bytes":1000, "memory_available_bytes":199,
            "disk_total_bytes":100, "disk_available_bytes":0
        });
        let result = alerts(&app, &hub);
        assert_eq!(list(&result).len(), 3);
        assert_eq!(result[0]["code"], "cpu_high");
        assert_eq!(result[0]["target_name"], "prod-api-01");
        assert_eq!(result[0]["target_id"], "hub-a");
        assert_eq!(result[0]["threshold"], 90);
        assert_eq!(result[1]["code"], "memory_high");
        assert_eq!(result[1]["value"], 80.1);
        assert_eq!(result[1]["threshold"], 80);
        assert_eq!(result[2]["code"], "disk_high");
        assert_ne!(result[0]["id"], result[2]["id"]);
    }

    #[test]
    fn heartbeat_inventory_and_sample_age_are_independent() {
        let app = App::new(
            HashMap::from([("HUB_INVENTORY_MAX_AGE_SECONDS".into(), "300".into())]),
            PathBuf::new(),
        )
        .unwrap();
        let mut hub = row();
        let old = Utc::now() - Duration::minutes(2);
        hub["inventory_json"]["captured_at"] = json!(old);
        hub["metadata_json"]["resources"]["cpu_percent"] = json!(100);
        for at in [
            json!(old),
            V::Null,
            json!(Utc::now() + Duration::minutes(1)),
        ] {
            hub["metadata_json"]["resources"]["sampled_at"] = at;
            let result = alerts(&app, &hub);
            assert_eq!(list(&result).len(), 1);
            assert_eq!(result[0]["code"], "resource_sample_stale");
        }
        hub["last_seen_at"] = json!(old);
        let result = alerts(&app, &hub);
        assert_eq!(list(&result).len(), 1);
        assert_eq!(result[0]["code"], "machine_offline");
        assert_eq!(result[0]["severity"], "critical");
        hub["last_seen_at"] = V::Null;
        assert_eq!(alerts(&app, &hub), json!([]));
    }

    #[test]
    fn stale_inventory_or_workloads_never_raise_current_service_or_task_alerts() {
        let app = App::new(HashMap::new(), PathBuf::new()).unwrap();
        let mut hub = row();
        let now = Utc::now();
        let old = now - Duration::minutes(2);
        hub["inventory_json"] = json!({
            "captured_at": now,
            "instances":[
                {"runtime_type":OPS,"instance_id":"api","workload_type":"service","observed_at":now,"observed_state":"error"},
                {"runtime_type":OPS,"instance_id":"db","workload_type":"service","observed_at":now,"observed_state":"degraded"},
                {"runtime_type":OPS,"instance_id":"cron.daily","workload_type":"task","observed_at":now,"observed_state":"error",
                    "cron_observation":{"report":{"status":"failed","updated_at":old}}},
                {"runtime_type":OPS,"instance_id":"off","workload_type":"service","observed_at":now,"observed_state":"stopped"}
            ],
            "discovery_issues":[{"service_id":"router","reason":"unit_unavailable"}]
        });
        let result = alerts(&app, &hub);
        assert_eq!(list(&result).len(), 4);
        assert_eq!(result[0]["severity"], "critical");
        assert_eq!(result[0]["target_name"], "api");
        assert_eq!(result[1]["severity"], "warning");
        assert_eq!(result[2]["code"], "scheduled_task_failed");
        assert_eq!(result[2]["observed_at"], json!(old));
        assert_eq!(result[3]["code"], "service_discovery_issue");

        for item in hub["inventory_json"]["instances"].as_array_mut().unwrap() {
            item["observed_at"] = json!(old);
        }
        let result = alerts(&app, &hub);
        assert_eq!(list(&result).len(), 1);
        assert_eq!(result[0]["target_id"], "router");
        hub["inventory_received_at"] = json!(old);
        hub["metadata_json"]["resources"]["cpu_percent"] = json!(99);
        let result = alerts(&app, &hub);
        assert_eq!(list(&result).len(), 2);
        assert_eq!(result[0]["code"], "cpu_high");
        assert_eq!(result[1]["code"], "inventory_stale");
    }
}
