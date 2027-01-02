//! Observe explicitly named system cron files. Never send commands, paths,
//! environment, arbitrary report fields or log text to the Backend.
use super::*;
use serde::Deserialize;
use std::io::{Read, Seek, SeekFrom};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rule {
    file: String,
    name: String,
    timezone: String,
    report: Option<Report>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    path: PathBuf,
    format: Format,
    receipt: Option<Receipt>,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Format {
    StatusJson,
    ExitLog,
}

pub(super) fn load(value: &str) -> A<Vec<Rule>> {
    let rules: Vec<Rule> = serde_json::from_str(value)?;
    ensure!(rules.len() <= 32, "too many cron rules");
    for (index, r) in rules.iter().enumerate() {
        ensure!(
            (1..=64).contains(&r.file.len())
                && r.file
                    .bytes()
                    .all(|x| x.is_ascii_alphanumeric() || b"_-".contains(&x))
                && !rules[..index]
                    .iter()
                    .any(|existing| existing.file == r.file)
                && r.timezone.parse::<chrono_tz::Tz>().is_ok()
                && !r.name.trim().is_empty()
                && r.name.chars().count() <= 128
                && !r.name.chars().any(char::is_control)
                && r.report
                    .as_ref()
                    .is_none_or(|report| report.path.is_absolute()
                        && report
                            .receipt
                            .as_ref()
                            .is_none_or(|r| matches!(report.format, Format::ExitLog)
                                && r.path.is_absolute())),
            "invalid or duplicate cron rule"
        );
    }
    Ok(rules)
}

// Open before checking metadata. Bound every read, including concurrent appends.
pub(super) fn read(
    path: &Path,
    limit: u64,
    tail: bool,
    owner: Option<u32>,
) -> Option<(String, DateTime<Utc>)> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.mode() & 0o022 != 0
        || !owner.map_or_else(
            || meta.uid() == 0 || meta.uid() == nix::unistd::Uid::effective().as_raw(),
            |uid| meta.uid() == uid,
        )
    {
        return None;
    }
    if meta.len() > limit {
        if !tail {
            return None;
        }
        file.seek(SeekFrom::End(-(limit as i64))).ok()?;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    let start = if meta.len() > limit {
        bytes.iter().position(|b| *b == b'\n')? + 1
    } else {
        0
    };
    Some((
        String::from_utf8(bytes[start..].to_vec()).ok()?,
        meta.modified().ok()?.into(),
    ))
}

impl Report {
    fn observe(&self) -> Option<V> {
        match self.format {
            Format::StatusJson => {
                let (raw, updated) = read(&self.path, 256 * 1024, false, None)?;
                let data: V = serde_json::from_str(&raw).ok()?;
                let status = match text(&data["status"]) {
                    "pass" | "ok" | "success" | "succeeded" => "succeeded",
                    "fail" | "error" | "failed" => "failed",
                    "needs-attention" => "needs_attention",
                    "running" => "running",
                    "skipped" => "skipped",
                    _ => return None,
                };
                let mut result = json!({"updated_at":updated,"status":status});
                if let Some(run) = data["run_id"]
                    .as_str()
                    .or_else(|| data["run"].as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    result["run_key"] = json!(digest(run));
                }
                if let Some(seconds) = data["duration_seconds"]
                    .as_f64()
                    .filter(|v| (0.0..=31536000.0).contains(v))
                {
                    result["duration_seconds"] = json!(seconds);
                }
                if let Some(items) = data["items"].as_array() {
                    let blocked = items.iter().filter(|x| x["status"] == "blocked").count();
                    let unresolved = items
                        .iter()
                        .filter(|x| x["result"]["classification"] == "unresolved")
                        .count();
                    result["blocked_count"] = json!(blocked.min(65535));
                    result["unresolved_count"] = json!(unresolved.min(65535));
                    if unresolved > 0 {
                        result["diagnosis"] = json!("unresolved");
                    } else if blocked > 0 {
                        result["diagnosis"] = json!("verification_blocked");
                    }
                }
                Some(json!({"report":result}))
            }
            Format::ExitLog => {
                let (raw, updated) = read(&self.path, 8192, true, None)?;
                if !raw.ends_with('\n') {
                    return None;
                }
                let mut reports = Vec::new();
                let mut start = None;
                let mut structured = false;
                for line in raw.lines() {
                    let mut fields = line.split_whitespace();
                    let Some(at) = fields
                        .next()
                        .and_then(|s| DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%z").ok())
                    else {
                        continue;
                    };
                    let action = fields.next();
                    if fields.next() != Some("action=run") {
                        continue;
                    }
                    structured = true;
                    let at = at.with_timezone(&Utc);
                    match action {
                        Some("start") => start = Some(at),
                        Some("finish") => {
                            let code = exit_code(line)?;
                            let mut result = exit_result(at, code);
                            if let Some(began) = start.take() {
                                let seconds = (at - began).num_seconds();
                                if (0..=31536000).contains(&seconds) {
                                    result["duration_seconds"] = json!(seconds);
                                }
                            }
                            reports.push(result)
                        }
                        _ => {}
                    }
                }
                // For plain logs only the complete final line is authoritative.
                if !structured {
                    return Some(
                        json!({"report":exit_result(updated,exit_code(raw.lines().last()?)?)}),
                    );
                }
                let mut result = json!({});
                if start.is_none() {
                    let mut latest = reports.pop()?;
                    if let Some(receipt) = &self.receipt {
                        receipt.annotate(&mut latest);
                    }
                    result["report"] = latest;
                }
                if !reports.is_empty() {
                    result["previous"] =
                        json!(reports.into_iter().rev().take(7).collect::<Vec<_>>());
                }
                Some(result)
            }
        }
    }
}

fn exit_code(line: &str) -> Option<u8> {
    line.split_whitespace()
        .last()?
        .strip_prefix("exit=")?
        .parse()
        .ok()
}

fn exit_result(at: DateTime<Utc>, code: u8) -> V {
    let mut result =
        json!({"updated_at":at,"exit_code":code,"status":if code==0 {"succeeded"}else{"failed"}});
    if code != 0 {
        result["diagnosis"] = json!("nonzero_exit");
    }
    result
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    path: PathBuf,
    uid: u32,
}
impl Receipt {
    // Only join a trusted local receipt with the corresponding completed run.
    fn annotate(&self, result: &mut V) {
        if result["status"] != "failed" {
            return;
        }
        let Some((raw, _)) = read(&self.path, 65536, false, Some(self.uid)) else {
            return;
        };
        let Ok(receipt) = serde_json::from_str::<V>(&raw) else {
            return;
        };
        if receipt["outcome"] == "failed"
            && receipt["dry_run"] == false
            && let (Ok(at), Ok(finished)) =
                (date(&result["updated_at"]), date(&receipt["finished_at"]))
            && at == finished
            && receipt["error"] == "Could not fetch upstream/main after three attempts"
        {
            result["diagnosis"] = json!("upstream_fetch_failed");
        }
    }
}

impl Rule {
    fn schedule(&self, root: &Path) -> Option<V> {
        let (file, _) = read(&root.join(&self.file), 16384, false, None)?;
        if !file.ends_with('\n') {
            return None;
        }
        let mut schedule = None;
        for line in file.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = line.split_once('=')
                && !key.trim().is_empty()
                && key
                    .trim()
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                if key.trim() == "CRON_TZ"
                    && value.trim().trim_matches(['\'', '"']) != self.timezone
                {
                    return None;
                }
                continue;
            }
            let mut words = line.split_whitespace();
            let expr = words.by_ref().take(5).collect::<Vec<_>>().join(" ");
            if schedule.is_some()
                || words.next().is_none()
                || words.next().is_none()
                || !expr
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b"*,-/ ".contains(&b))
            {
                return None;
            }
            let value = json!({"kind":"cron","expr":expr,"timezone":self.timezone});
            protocol::schedule(&value).ok()?;
            schedule = Some(value);
        }
        schedule
    }

    pub(super) fn observe(&self, root: &Path) -> V {
        let mut item = json!({
            "runtime_type":protocol::OPS, "instance_id":format!("cron.{}",self.file),
            "display_name":self.name, "workload_type":"task", "observed_at":Utc::now(),
            "observed_state":"unknown", "capabilities":[], "cron_observation":{}
        });
        if let Some(schedule) = self.schedule(root) {
            item["deployment_mode"] = json!("scheduled");
            item["schedule"] = schedule;
            item["observed_state"] = json!("running");
        }
        if let Some(report) = self.report.as_ref().and_then(Report::observe) {
            item["cron_observation"] = report;
        }
        item
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn rule(root: &Path, format: &str) -> Rule {
        load(
            &json!([{"file":"daily","name":"Daily","timezone":"Asia/Shanghai",
            "report":{"format":format,"path":root.join("report")}}])
            .to_string(),
        )
        .unwrap()
        .remove(0)
    }

    #[test]
    fn only_explicit_single_job_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let job = rule(root, "status_json");
        let path = root.join("daily");
        for file in ["../private", "a/b", "name.ext", ""] {
            assert!(
                load(&json!([{"file":file,"name":"daily","timezone":"UTC"}]).to_string()).is_err()
            );
        }
        let entry = "0 3 * * * root /private/do-task.sh --private-flag\n";
        for raw in [
            "# paused\n".to_string(),
            entry.repeat(2),
            format!("CRON_TZ=UTC\n{entry}"),
            "broken\n".into(),
        ] {
            write_private(&path, raw.as_bytes()).unwrap();
            assert!(job.observe(root)["schedule"].is_null());
        }
        write_private(
            &path,
            format!("MAILTO=\"\"\nCRON_TZ=Asia/Shanghai\n{entry}").as_bytes(),
        )
        .unwrap();
        write_private(
            &root.join("report"),
            br#"{"status":"needs-attention","notes":"private"}"#,
        )
        .unwrap();
        let item = job.observe(root);
        assert_eq!(item["schedule"]["expr"], "0 3 * * *");
        assert_eq!(item["capabilities"], json!([]));
        assert_eq!(
            item["cron_observation"]["report"]["status"],
            "needs_attention"
        );
        assert!(!item.to_string().contains("private"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(job.observe(root)["schedule"].is_null());
    }

    #[test]
    fn report_reads_are_bounded_and_never_reuse_previous_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("report");
        let job = rule(root, "exit_log");
        write_private(&path, b"start\nend exit=1\n").unwrap();
        assert_eq!(
            job.observe(root)["cron_observation"]["report"]["exit_code"],
            1
        );
        for value in ["exit=0\nstart\n", "exit=1", "exit=256\n", "exit=oops\n"] {
            write_private(&path, value.as_bytes()).unwrap();
            assert!(job.observe(root)["cron_observation"]["report"].is_null());
        }
        write_private(&path, &vec![b'x'; 262145]).unwrap();
        assert!(rule(root, "status_json").observe(root)["cron_observation"]["report"].is_null());
        fs::remove_file(&path).unwrap();
        write_private(&root.join("other"), b"exit=0\n").unwrap();
        symlink(root.join("other"), path).unwrap();
        assert!(job.observe(root)["cron_observation"]["report"].is_null());
    }
    #[test]
    fn structured_runs_pair_times_and_classify_only_matching_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut job = rule(root, "exit_log");
        let log=b"2026-12-29T23:01:00+0800 finish action=run exit=0\n2026-12-30T23:00:01+0800 start action=run build=private\n2026-12-30T23:03:11+0800 finish action=run exit=1\n";
        write_private(&root.join("report"), log).unwrap();
        let receipt = root.join("receipt.json");
        job.report.as_mut().unwrap().receipt = Some(Receipt {
            path: receipt.clone(),
            uid: nix::unistd::Uid::effective().as_raw(),
        });
        for (ts, diagnosis) in [
            ("2026-12-30T15:03:11Z", "upstream_fetch_failed"),
            ("2026-12-29T15:03:11Z", "nonzero_exit"),
        ] {
            write_private(&receipt,json!({"outcome":"failed","dry_run":false,"finished_at":ts,"error":"Could not fetch upstream/main after three attempts"}).to_string().as_bytes()).unwrap();
            let item = job.observe(root);
            let obs = &item["cron_observation"];
            assert_eq!(obs["report"]["diagnosis"], diagnosis);
            assert_eq!(obs["report"]["duration_seconds"], 190);
            assert_eq!(obs["previous"][0]["status"], "succeeded");
            assert!(!item.to_string().contains("private"));
            assert!(!item.to_string().contains("upstream/main"));
        }
    }
}
