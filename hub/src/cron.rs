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
                    .is_none_or(|report| report.path.is_absolute()),
            "invalid or duplicate cron rule"
        );
    }
    Ok(rules)
}

// Open before checking metadata. Bound every read, including concurrent appends.
fn read(path: &Path, limit: u64, tail: bool) -> Option<(String, DateTime<Utc>)> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.mode() & 0o022 != 0
        || !(meta.uid() == 0 || meta.uid() == nix::unistd::Uid::effective().as_raw())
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
        let (raw, updated) = match self.format {
            Format::StatusJson => read(&self.path, 256 * 1024, false)?,
            Format::ExitLog => read(&self.path, 8192, true)?,
        };
        let mut result = json!({"updated_at":updated});
        let status = match self.format {
            Format::StatusJson => {
                let data: V = serde_json::from_str(&raw).ok()?;
                match text(&data["status"]) {
                    "pass" | "ok" | "success" | "succeeded" => "succeeded",
                    "fail" | "error" | "failed" => "failed",
                    "needs-attention" => "needs_attention",
                    "running" => "running",
                    "skipped" => "skipped",
                    _ => return None,
                }
            }
            Format::ExitLog => {
                // Only a completed final line can identify the current outcome.
                if !raw.ends_with('\n') {
                    return None;
                }
                let code = raw
                    .lines()
                    .last()?
                    .split_whitespace()
                    .last()?
                    .strip_prefix("exit=")?
                    .parse::<u8>()
                    .ok()?;
                result["exit_code"] = json!(code);
                if code == 0 { "succeeded" } else { "failed" }
            }
        };
        result["status"] = json!(status);
        Some(result)
    }
}

impl Rule {
    fn schedule(&self, root: &Path) -> Option<V> {
        let (file, _) = read(&root.join(&self.file), 16384, false)?;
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
            item["cron_observation"]["report"] = report;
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
}
