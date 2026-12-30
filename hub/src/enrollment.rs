use super::*;
use std::io::{IsTerminal, Read, Write};

impl Client {
    pub(super) async fn enroll(&self, hub: &str) -> A<()> {
        // The host lock is acquired before consuming the code. Never replace an installation.
        ensure!(
            [&self.db, &self.credential].iter().all(|path| path
                .symlink_metadata()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)),
            "existing Hub state or credential, use the existing service or rotate its credential"
        );
        let parent = self
            .credential
            .parent()
            .ok_or_else(|| anyhow::anyhow!("credential directory required"))?;
        fs::create_dir_all(parent)?;
        let metadata = parent.symlink_metadata()?;
        ensure!(
            metadata.is_dir()
                && metadata.mode() & 0o022 == 0
                && metadata.uid() == nix::unistd::Uid::effective().as_raw(),
            "use a private credential directory owned by the Hub user"
        );
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        let input = std::io::stdin();
        ensure!(
            !input.is_terminal(),
            "use scripts/install_machine_hub.sh to enter the code privately"
        );
        let mut raw = String::new();
        input.lock().take(128).read_to_string(&mut raw)?;
        let code = raw.trim();
        ensure!(
            code.len() == 43
                && code
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
            "invalid enrollment code format"
        );
        let res = self
            .a
            .http
            .post(format!("{}/enroll", self.base))
            .bearer_auth(code)
            .json(&json!({}))
            .send()
            .await?;
        ensure!(
            res.status().is_success(),
            "enrollment failed ({}), verify the machine ID and code status",
            res.status()
        );
        let body: V = res.json().await?;
        let token = text(&body["token"]);
        ensure!(
            body["hub_id"] == hub
                && token.len() == 64
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                && date(&body["expires_at"]).is_ok(),
            "invalid enrollment response"
        );
        file.write_all(token.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&self.credential)?;
        fs::File::open(parent)?.sync_all()?;
        println!(
            "Enrolled Hub {hub}. Credential expires at {}",
            text(&body["expires_at"])
        );
        Ok(())
    }
}
