//! Opt-in schedule inventory. Never give discovered jobs to the Hub executor.
use super::*;
use std::collections::{BTreeSet, HashSet};
use tokio::io::AsyncReadExt;

const LIMIT: usize = 128;

#[derive(Default)]
pub(super) struct Scanner {
    sources: BTreeSet<String>,
    explicit: HashSet<String>,
    timezone: Option<String>,
    cache: Option<(tokio::time::Instant, V)>,
}

impl Scanner {
    pub fn load(a: &Settings) -> A<Self> {
        let mut sources = BTreeSet::new();
        for source in a
            .get("HUB_TASK_DISCOVERY", "")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            ensure!(
                matches!(source, "cron" | "user_cron" | "systemd")
                    && sources.insert(source.to_owned()),
                "invalid or duplicate HUB_TASK_DISCOVERY source"
            );
        }
        let timezone = match a.get("HUB_TASK_CRON_TIMEZONE", "") {
            "" => None,
            tz => {
                ensure!(
                    tz.parse::<chrono_tz::Tz>().is_ok(),
                    "invalid HUB_TASK_CRON_TIMEZONE"
                );
                Some(tz.to_owned())
            }
        };
        let explicit = list(&a.map("HUB_CRON_RULES"))
            .iter()
            .map(|r| text(&r["file"]).to_owned())
            .collect();
        Ok(Self {
            sources,
            explicit,
            timezone,
            cache: None,
        })
    }

    pub async fn snapshot(&mut self) -> Option<V> {
        if self.sources.is_empty() {
            return None;
        }
        if let Some((at, value)) = &self.cache
            && at.elapsed() < Wait::from_secs(30)
        {
            return Some(value.clone());
        }
        let mut sources = vec![];
        let sampled_at = Utc::now();
        for source in &self.sources {
            let mut items = Vec::new();
            let complete = match source.as_str() {
                "cron" => self.files(Path::new("/etc"), &mut items),
                "user_cron" => output("/usr/bin/crontab", &["-l"]).await.is_some_and(|s| {
                    parse_cron(
                        "user_cron",
                        "crontab",
                        &s,
                        self.timezone.as_deref(),
                        &mut items,
                    )
                }),
                _ => output(
                    "/usr/bin/systemctl",
                    &[
                        "--system",
                        "--no-ask-password",
                        "--no-pager",
                        "--all",
                        "--output=json",
                        "list-timers",
                    ],
                )
                .await
                .is_some_and(|s| timers(&s, &mut items)),
            };
            sources.push(json!({"source":source,"complete":complete,"items":items}));
        }
        let scan = json!({"sampled_at":sampled_at,"sources":sources});
        self.cache = Some((tokio::time::Instant::now(), scan.clone()));
        Some(scan)
    }

    fn files(&self, etc: &Path, items: &mut Vec<V>) -> bool {
        let mut complete = true;
        let mut files = Vec::new();
        let main = etc.join("crontab");
        match main.try_exists() {
            Ok(true) => files.push(("crontab".to_string(), main)),
            Ok(false) => (),
            Err(_) => complete = false,
        }
        let dir = etc.join("cron.d");
        if dir.symlink_metadata().is_ok_and(|m| {
            m.is_dir()
                && m.mode() & 0o022 == 0
                && (m.uid() == 0 || m.uid() == nix::unistd::Uid::effective().as_raw())
        }) && let Ok(entries) = fs::read_dir(&dir)
        {
            for (n, entry) in entries.enumerate() {
                if n >= 512 {
                    complete = false;
                    break;
                }
                let Ok(entry) = entry else {
                    complete = false;
                    continue;
                };
                let name = entry.file_name();
                let Some(file) = name.to_str() else {
                    continue;
                };
                if !file
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                    || self.explicit.contains(file)
                {
                    continue;
                }
                if file.len() > 64 {
                    complete = false;
                    continue;
                }
                files.push((format!("cron.d.{file}"), entry.path()));
            }
        } else {
            complete = false;
        }
        files.sort();
        for (name, path) in files {
            if items.len() >= LIMIT {
                return false;
            }
            let Some((raw, _)) = cron::read(&path, 65536, false, None) else {
                complete = false;
                continue;
            };
            complete &= parse_cron("cron", &name, &raw, self.timezone.as_deref(), items);
        }
        complete
    }
}

// Fixed local programs, no shell, a hard output ceiling and a wall-clock deadline.
async fn output(program: &str, args: &[&str]) -> Option<String> {
    timeout(Wait::from_secs(2), async {
        let mut child = clean(program)
            .args(args)
            .env("LC_ALL", "C")
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut buf = Vec::new();
        child
            .stdout
            .take()?
            .take(262145)
            .read_to_end(&mut buf)
            .await
            .ok()?;
        if buf.len() > 262144 || !child.wait().await.ok()?.success() {
            return None;
        }
        String::from_utf8(buf).ok()
    })
    .await
    .ok()
    .flatten()
}

fn parse_cron(source: &str, name: &str, raw: &str, zone: Option<&str>, items: &mut Vec<V>) -> bool {
    if !raw.is_empty() && !raw.ends_with('\n') {
        return false;
    }
    let mut timezone = zone;
    let mut complete = true;
    let mut copies = HashMap::new();
    for (n, line) in raw.lines().enumerate() {
        let line = line.trim();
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
            if key.trim() == "CRON_TZ" {
                let tz = value.trim().trim_matches(['\'', '"']);
                timezone = tz.parse::<chrono_tz::Tz>().ok().map(|_| tz);
                complete &= timezone.is_some();
            }
            continue;
        }
        let mut fields = line.split_whitespace();
        let expression = if line.starts_with('@') {
            let keyword = fields.next().unwrap();
            if !matches!(
                keyword,
                "@reboot"
                    | "@yearly"
                    | "@annually"
                    | "@monthly"
                    | "@weekly"
                    | "@daily"
                    | "@midnight"
                    | "@hourly"
            ) {
                complete = false;
                continue;
            }
            keyword.to_string()
        } else {
            let expr = fields.by_ref().take(5).collect::<Vec<_>>().join(" ");
            if !valid_cron(&expr) {
                complete = false;
                continue;
            }
            expr
        };
        if (source == "cron" && fields.next().is_none()) || fields.next().is_none() {
            complete = false;
            continue;
        }
        if items.len() >= LIMIT {
            return false;
        }
        // Include the job locally in the identity to avoid transferring consent to
        // a replacement on the same line. Only the digest leaves the machine.
        let occurrence = copies.entry(line).or_insert(0);
        *occurrence += 1;
        let key = digest(json!([source, name, timezone, line, occurrence]).to_string());
        let mut job = json!({"id":format!("sys.{key}"),"name":format!("{name}:{}",n+1),"expression":expression});
        if let Some(tz) = timezone {
            job["timezone"] = json!(tz);
        }
        items.push(job);
    }
    complete
}

fn valid_cron(expr: &str) -> bool {
    expr.len() <= 128
        && expr.split_whitespace().count() == 5
        && expr
            .bytes()
            .all(|b| b.is_ascii_digit() || b"*,/- ".contains(&b))
        && expr.parse::<croner::Cron>().is_ok()
}

fn timers(raw: &str, items: &mut Vec<V>) -> bool {
    let Ok(V::Array(rows)) = serde_json::from_str(raw) else {
        return false;
    };
    let mut seen = HashSet::new();
    let mut complete = true;
    for row in rows {
        let name = text(&row["unit"]);
        if !name.ends_with(".timer")
            || name.len() > 128
            || name.len() <= 6
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.@:-".contains(&b))
            || !seen.insert(name.to_owned())
        {
            complete = false;
            continue;
        }
        if items.len() >= LIMIT {
            return false;
        }
        let mut item = json!({"id":format!("sys.{}",digest(name)),"name":name});
        for (field, key) in [("next", "next_at"), ("last", "last_at")] {
            if let Some(n) = row[field]
                .as_i64()
                .filter(|n| *n >= 946684800000000 && *n < 4102444800000000)
                && let Some(at) = DateTime::from_timestamp_micros(n)
            {
                item[key] = json!(at);
            }
        }
        items.push(item);
    }
    complete
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cron_preserves_duplicates_but_keeps_environment_user_and_commands_local() {
        let line = "0 3 * * * privateuser /private/task --password=secret\n";
        let raw =
            format!("KEY=secret\nCRON_TZ=Asia/Shanghai\n{line}{line}@daily root echo secret\n");
        let mut jobs = vec![];
        assert!(parse_cron("cron", "crontab", &raw, None, &mut jobs));
        assert_eq!(jobs.len(), 3);
        assert_ne!(jobs[0]["id"], jobs[1]["id"]);
        assert_eq!(jobs[0]["timezone"], "Asia/Shanghai");
        assert_eq!(jobs[2]["expression"], "@daily");
        let serialized = json!(jobs).to_string();
        assert!(!serialized.contains("secret") && !serialized.contains("private"));
        let mut updated = vec![];
        assert!(parse_cron(
            "cron",
            "crontab",
            &format!("# comment\n{raw}"),
            None,
            &mut updated
        ));
        assert_eq!(updated[0]["id"], jobs[0]["id"]);
        let mut user = vec![];
        assert!(parse_cron(
            "user_cron",
            "crontab",
            "*/5 * * * * privatecommand\n",
            None,
            &mut user
        ));
        assert!(user[0]["timezone"].is_null());
        assert!(!parse_cron(
            "cron",
            "crontab",
            "0 1 * * * root\n",
            None,
            &mut user
        ));
        assert!(!parse_cron(
            "user_cron",
            "crontab",
            "@daily x\n".repeat(129).as_str(),
            None,
            &mut user
        ));
        assert_eq!(user.len(), LIMIT);
    }

    #[test]
    fn trusted_files_only_and_no_double_registration() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let cron = dir.path().join("cron.d");
        fs::create_dir(&cron).unwrap();
        let scanner = Scanner::load(
            &Settings::new(
                HashMap::from([
                    ("HUB_TASK_DISCOVERY".into(), "cron".into()),
                    ("HUB_CRON_RULES".into(), r#"[{"file":"explicit"}]"#.into()),
                ]),
                dir.path().to_owned(),
            )
            .unwrap(),
        )
        .unwrap();
        for file in ["explicit", "test", "test.bak"] {
            write_private(&cron.join(file), b"0 1 * * * root echo private\n").unwrap();
        }
        let mut items = vec![];
        assert!(scanner.files(dir.path(), &mut items));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["name"], "cron.d.test:1");
        symlink(cron.join("test"), cron.join("link")).unwrap();
        fs::set_permissions(cron.join("test"), fs::Permissions::from_mode(0o666)).unwrap();
        items.clear();
        assert!(!scanner.files(dir.path(), &mut items));
        assert!(items.is_empty());
    }

    #[test]
    fn timers_only_project_safe_identifiers_and_known_microsecond_timestamps() {
        let mut jobs = vec![];
        assert!(timers(
            r#"[{"unit":"nightly.timer","next":1800000000000000,"last":0,"activates":"private.service","description":"private"}]"#,
            &mut jobs
        ));
        assert!(jobs[0]["next_at"].is_string() && jobs[0]["last_at"].is_null());
        assert!(!json!(jobs).to_string().contains("private"));
        assert!(!timers(r#"[{"unit":"bad path.timer"}]"#, &mut jobs));
        assert!(!timers("not json", &mut jobs));
        assert_eq!(jobs.len(), 1);
    }
}
