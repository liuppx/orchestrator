//! Single definition of command validation and the operator confirmation revision.
use crate::{Error, Result, config::Settings, digest, select, text};
use serde_json::{Value as V, json};
use std::{collections::HashMap, sync::LazyLock};

pub const OPS: &str = "yeying-operations";

fn check(ok: bool, status: u16, msg: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(Error(status, msg)) }
}

pub fn schema(name: &str, v: &V) -> Result<()> {
    static CONTRACT: LazyLock<HashMap<String, jsonschema::Validator>> = LazyLock::new(|| {
        let doc: V =
            serde_json::from_str(include_str!("../../../docs/protocols/hub-v1.schema.json"))
                .unwrap();
        [
            "HubOpenClawCreatePayloadV1",
            "HubCliTaskCreatePayloadV1",
            "HubCommandV1",
            "HubCommandEventV1",
            "HubScheduledRunEventV1",
            "HubCommandIssueRequestV1",
            "HubInstanceScheduleV1",
            "HubTaskDefinitionV1",
            "HubServiceLogsPayloadV1",
            "HubServiceDiagnosePayloadV1",
            "HubServiceLogsResultV1",
            "HubServiceDiagnoseResultV1",
        ]
        .into_iter()
        .map(|name| {
            let root = json!({"$defs":doc["$defs"],"$ref":format!("#/$defs/{name}")});
            (
                name.to_string(),
                jsonschema::options()
                    .should_validate_formats(true)
                    .build(&root)
                    .unwrap(),
            )
        })
        .collect()
    });
    check(
        CONTRACT[name].is_valid(v),
        422,
        "Hub protocol validation failed",
    )
}
pub fn schedule(v: &V) -> Result<()> {
    schema("HubInstanceScheduleV1", v)?;
    if let Some(z) = v["timezone"].as_str() {
        check(z.parse::<chrono_tz::Tz>().is_ok(), 422, "invalid timezone")?;
    }
    let expr = text(&v["expr"]);
    check(
        if v["kind"] == "interval" {
            v["seconds"].is_number() && v["expr"].is_null()
        } else {
            expr.split_whitespace().count() == 5
                && expr.parse::<croner::Cron>().is_ok()
                && v["seconds"].is_null()
        },
        422,
        "invalid schedule",
    )
}
/// The console and Hub both enforce these rules before accepting a publication.
pub fn task_definition(value: &V) -> Result<()> {
    schema("HubTaskDefinitionV1", value)?;
    let name = text(&value["name"]);
    check(
        !name.trim().is_empty() && !name.contains(char::is_control),
        422,
        "任务名称无效",
    )?;
    let plan = &value["schedule"];
    if !plan.is_null() {
        schedule(plan)?;
        check(
            if plan["kind"] == "cron" {
                plan["timezone"].is_string()
                    && next_task_slot(plan, &V::Null, chrono::Utc::now()).is_some()
            } else {
                plan["seconds"].is_u64() && plan["timezone"].is_null()
            },
            422,
            "请检查 Cron 表达式和时区，固定间隔无需时区",
        )?;
    }
    Ok(())
}

/// Project the next nominal slot. Never use the time of a manual run as the
/// interval anchor. This estimate does not advance the Hub's scheduler.
pub fn next_task_slot(
    schedule: &V,
    enabled_at: &V,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<chrono::DateTime<chrono::Utc>> {
    match text(&schedule["kind"]) {
        "cron" => {
            let tz = schedule["timezone"]
                .as_str()
                .unwrap_or("UTC")
                .parse::<chrono_tz::Tz>()
                .ok()?;
            text(&schedule["expr"])
                .parse::<croner::Cron>()
                .ok()?
                .find_next_occurrence(&now.with_timezone(&tz), false)
                .ok()
                .map(|slot| slot.to_utc())
        }
        "interval" => {
            let step = schedule["seconds"]
                .as_i64()
                .filter(|s| (60..=31536000).contains(s))?;
            let since = crate::date(enabled_at).ok()?;
            if since > now {
                return None;
            }
            let slots = (now - since).num_seconds() / step + 1;
            since.checked_add_signed(chrono::Duration::seconds(slots * step))
        }
        _ => None,
    }
}

pub fn validate_create(rt: &str, p: &V) -> Result<()> {
    let cli = matches!(rt, "codex" | "claude-code");
    schema(
        if cli {
            "HubCliTaskCreatePayloadV1"
        } else {
            "HubOpenClawCreatePayloadV1"
        },
        p,
    )?;
    let scheduled = p["deployment_mode"] == "scheduled";
    check(
        scheduled == p["schedule"].is_object(),
        422,
        "invalid deployment mode",
    )?;
    if scheduled {
        schedule(&p["schedule"])?;
    }
    if cli {
        check(
            scheduled
                && p[if rt == "codex" {
                    "claude_permission_mode"
                } else {
                    "codex_sandbox"
                }]
                .is_null(),
            422,
            "invalid CLI policy",
        )
    } else {
        let ding = p["kind"] == "dingtalk";
        check(
            rt == "openclaw"
                && ding == !text(&p["dingtalk_client_id"]).is_empty()
                && ding == !text(&p["dingtalk_client_secret_envelope"]).is_empty(),
            422,
            "invalid message channel",
        )
    }
}
pub fn model_allowed(a: &Settings, model: &str) -> Result<()> {
    let allowed = a
        .value("HUB_MODEL_ALLOWLIST")
        .unwrap_or("gpt-5.3-codex,gpt-5.1-mini")
        .trim();
    check(
        allowed.is_empty() || allowed.split(',').any(|s| s.trim() == model),
        400,
        "model not in allowlist",
    )
}
pub fn validate_command(b: &V) -> Result<()> {
    let op = text(&b["operation"]);
    let rt = text(&b["runtime_type"]);
    let create = &b["create_payload"];
    let payload = &b["operation_payload"];
    let expected = match op {
        "get_instance_logs" => {
            if rt == OPS {
                "service_logs"
            } else {
                "get_logs"
            }
        }
        "update_instance_model" => "update_model",
        "diagnose_instance" => {
            if rt == OPS {
                "service_diagnose"
            } else {
                "diagnose"
            }
        }
        "run_instance_once" => "run_once",
        "cancel_run" => "cancel_run",
        _ => "",
    };
    check(
        (op == "create_instance") == create.is_object()
            && (expected.is_empty() == payload.is_null())
            && text(&payload["kind"]) == expected,
        422,
        "invalid command payload",
    )?;
    check(
        (!matches!(op, "deploy_instance" | "adopt_service" | "unmanage_service") || rt == OPS)
            && (!matches!(op, "update_instance_model" | "pair_whatsapp") || rt == "openclaw")
            && (!matches!(op, "get_instance_logs" | "diagnose_instance")
                || matches!(rt, OPS | "openclaw")),
        422,
        "incompatible operation",
    )?;
    if create.is_object() {
        validate_create(rt, create)?;
    }
    Ok(())
}
// A new poll increments inventory_revision even if the target is unchanged.
// Bind confirmation to the workload itself. Never include a capture timestamp.
pub fn target_revision(item: &V) -> String {
    digest(
        select(
            item,
            "instance_id runtime_type workload_type display_name runtime_version
            deploy_version port observed_state probe capabilities schedule service_source service_unit
            management permitted_actions service_fingerprint service_generation task_revision",
        )
        .to_string(),
    )
}

#[cfg(test)]
mod schedule_tests {
    use super::*;

    #[test]
    fn estimates_respect_timezones_interval_phase_and_exact_boundaries() {
        let now = "2027-01-02T01:00:00Z".parse().unwrap();
        let cron = json!({"kind":"cron","expr":"0 9 * * *","timezone":"Asia/Shanghai"});
        assert_eq!(
            next_task_slot(&cron, &V::Null, now),
            Some(now + chrono::Duration::days(1))
        );
        let interval = json!({"kind":"interval","seconds":300});
        let anchor = json!(now - chrono::Duration::seconds(601));
        assert_eq!(
            next_task_slot(&interval, &anchor, now),
            Some(now + chrono::Duration::seconds(299))
        );
        assert_eq!(next_task_slot(&interval, &V::Null, now), None);
        assert_eq!(
            next_task_slot(&interval, &json!(now + chrono::Duration::seconds(1)), now),
            None
        );
        assert_eq!(next_task_slot(&V::Null, &V::Null, now), None);
    }
}
