//! Only local templates grant execution authority. The server supplies scheduling data.
use super::*;
use std::io::{Read, Seek, Write};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Template {
    pub id: String,
    name: String,
    script: PathBuf,
    #[serde(default = "timeout")]
    timeout_seconds: u64,
    #[serde(skip)]
    fingerprint: String,
}

impl Template {
    fn snapshot(&self) -> A<(String, Vec<u8>)> {
        const LIMIT: u64 = 1024 * 1024;
        ensure!(
            approved(&self.script) && self.script.parent().unwrap().metadata()?.mode() & 0o022 == 0,
            "unsafe task template script"
        );
        let file = fs::File::open(&self.script)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.mode() & 0o022 == 0 && meta.len() <= LIMIT,
            "invalid task template script"
        );
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(
            !bytes.is_empty() && bytes.len() <= LIMIT as usize,
            "invalid script size"
        );
        let hash = digest(serde_json::to_vec(&(self, digest(&bytes)))?);
        Ok((hash, bytes))
    }
    pub(super) fn verified(&self) -> A<Vec<u8>> {
        let (hash, bytes) = self.snapshot()?;
        ensure!(hash == self.fingerprint, "task script changed");
        Ok(bytes)
    }
    pub(super) fn load(
        mut self,
        names: &mut std::collections::HashSet<String>,
        scripts: &mut std::collections::HashSet<(u64, u64)>,
    ) -> A<Self> {
        ensure!(
            valid_key(&self.id)
                && names.insert(self.id.clone())
                && (1..=900).contains(&self.timeout_seconds)
                && (1..=128).contains(&self.name.trim().chars().count())
                && !self.name.contains(char::is_control)
                && self.name.chars().count() <= 128,
            "invalid task template"
        );
        let meta = self.script.metadata()?;
        ensure!(
            scripts.insert((meta.dev(), meta.ino())),
            "duplicate task template script"
        );
        self.fingerprint = self.snapshot()?.0;
        Ok(self)
    }
    async fn run(&self, secs: u64) -> A<i32> {
        // Execute the exact bytes we verified. Never reopen a mutable script path in Bash.
        let mut input = tempfile::tempfile()?;
        input.write_all(&self.verified()?)?;
        input.rewind()?;
        let mut cmd = clean("/bin/bash");
        cmd.arg("-s")
            .stdin(input)
            .current_dir(self.script.parent().unwrap());
        process(cmd, secs.min(self.timeout_seconds)).await
    }
}

impl Operations {
    pub fn advertised(&self) -> Vec<V> {
        self.templates.values().filter(|t| t.verified().is_ok()).map(|t| json!({
            "id":t.id,"name":t.name,"timeout_seconds":t.timeout_seconds,"fingerprint":t.fingerprint
        })).collect()
    }
    fn published(&self, d: &V) -> A<Task> {
        protocol::task_definition(d)?;
        let id = text(&d["template_id"]);
        let t = self
            .templates
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("unknown task template"))?;
        let timeout_seconds = d["timeout_seconds"]
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("invalid timeout"))?;
        ensure!(
            t.fingerprint == d["fingerprint"] && timeout_seconds <= t.timeout_seconds,
            "task template authorization changed"
        );
        t.verified()?;
        Ok(Task {
            id: id.to_owned(),
            name: text(&d["name"]).to_owned(),
            timeout_seconds,
            script: t.script.clone(),
            schedule: serde_json::from_value(d["schedule"].clone())?,
            revision: Some(
                d["revision"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("invalid revision"))?,
            ),
        })
    }
    pub fn reconcile(&mut self, definitions: &[V]) -> A<()> {
        self.items.retain(|key, _| !key.starts_with("published."));
        ensure!(definitions.len() <= 128, "too many published tasks");
        for d in definitions {
            if let Ok(task) = self.published(d) {
                self.items
                    .insert(format!("published.{}", task.id), Entry::Task(task));
            }
        }
        // Revoke enablement on removal or authorization change, including across restarts.
        if self.markers.is_dir() {
            for entry in fs::read_dir(&self.markers)? {
                let path = entry?.path();
                if let Some(name) = path.file_name().and_then(|s| s.to_str())
                    && let Some((key, revision)) = name.rsplit_once('.')
                    && key.strip_prefix("published.").is_some_and(valid_key)
                    && revision.parse::<u64>().is_ok()
                    && self.marker(key) != path
                {
                    fs::remove_file(path)?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn marker(&self, key: &str) -> PathBuf {
        if let Some(Entry::Task(task)) = self.items.get(key)
            && let Some(revision) = task.revision
        {
            return self.markers.join(format!("{key}.{revision}"));
        }
        self.markers.join(key)
    }
    pub(super) async fn run_script(&self, t: &Task, secs: u64) -> A<i32> {
        if t.revision.is_some() {
            self.templates[&t.id].run(secs).await
        } else {
            script(&t.script, &[], t.script.parent().unwrap(), secs).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn template_permissions_revision_and_script_are_enforced_locally() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        let script = root.join("runner.sh");
        let manifest = root.join("manifest.toml");
        let db = root.join("state.db");
        write_private(&script, b"echo run >> completed\n").unwrap();
        let template = format!(
            "[[task_templates]]\nid='check'\nname='Check'\nscript='{}'\ntimeout_seconds=5\n",
            script.display()
        );
        let load = |cfg: &str| {
            write_private(&manifest, cfg.as_bytes()).unwrap();
            Operations::load(&manifest, &db)
        };
        for other in [
            template.clone(),
            template.replace("id='check'", "id='other'"),
            template
                .replace("task_templates", "tasks")
                .replace("id='check'", "id='other'"),
        ] {
            assert!(load(&format!("{template}{other}")).is_err());
        }
        assert!(load(&format!("{template}args=['ignored']")).is_err());
        let mut ops = load(&template).unwrap();
        let definition = json!({"template_id":"check","name":"Scheduled","revision":1,"fingerprint":ops.advertised()[0]["fingerprint"],
            "timeout_seconds":5,"schedule":{"kind":"interval","seconds":60}});
        for (field, value) in [
            ("timeout_seconds", json!(6)),
            ("script", json!("other.sh")),
            ("fingerprint", json!("a".repeat(64))),
            ("template_id", json!("unknown")),
            ("schedule", json!({"kind":"interval","seconds":2})),
        ] {
            let mut invalid = definition.clone();
            invalid[field] = value;
            ops.reconcile(&[invalid]).unwrap();
            assert!(ops.items().is_empty());
        }
        ops.reconcile(std::slice::from_ref(&definition)).unwrap();
        let command = |op: &str| json!({"target_instance_id":"published.check","operation":op});
        assert_eq!(
            ops.execute(&command("start_instance")).await.unwrap()["phase"],
            "succeeded"
        );
        let mut v2 = definition.clone();
        v2["revision"] = json!(2);
        ops.reconcile(&[v2]).unwrap();
        assert_eq!(ops.items()[0]["observed_state"], "stopped");
        assert!(!ops.markers.join("published.check.1").exists());
        write_private(&script, b"echo changed >> completed\n").unwrap();
        assert_eq!(
            ops.execute(&command("run_instance_once")).await.unwrap()["error_code"],
            "NOT_ALLOWED"
        );
        assert!(!root.join("completed").exists());
        assert!(ops.advertised().is_empty());
        ops.reconcile(&[definition]).unwrap();
        assert!(ops.items().is_empty());
    }
}
