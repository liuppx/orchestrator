//! Complete the durable handoff before discarding a working machine credential.
use super::*;
use std::io::Write;

fn valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

impl Client {
    // A manual replacement must not resume a rotation belonging to an earlier token.
    fn pending_path(&self, current: &str) -> PathBuf {
        let key = digest(format!("{}\n{current}", self.a.get("HUB_ID", "")));
        self.credential.with_file_name(format!(".rotation-{key}"))
    }

    fn credential_directory(&self) -> A<&Path> {
        let dir = self
            .credential
            .parent()
            .ok_or_else(|| anyhow::anyhow!("missing credential directory"))?;
        let meta = dir.symlink_metadata()?;
        let uid = nix::unistd::Uid::effective().as_raw();
        ensure!(
            meta.is_dir()
                && meta.mode() & 0o022 == 0
                && meta.uid() == uid
                && self.credential.symlink_metadata()?.uid() == uid,
            "unsafe rotation directory or credential owner"
        );
        Ok(dir)
    }

    pub(super) async fn prepare_rotation(&self) -> A<()> {
        let current = self.token()?;
        let dir = self.credential_directory()?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        let reply = self
            .authenticated_request(Method::POST, "credential-rotations", json!({}), &current)
            .await?;
        let candidate = text(&reply["token"]);
        ensure!(
            reply["hub_id"] == self.a.get("HUB_ID", "")
                && valid_token(candidate)
                && current != candidate
                && date(&reply["pending_until"]).is_ok(),
            "invalid rotation response"
        );
        file.write_all(candidate.as_bytes())?;
        file.as_file().sync_all()?;
        // The server issues a fresh token only after any previous pending token expired.
        ensure!(self.token()? == current, "credential was replaced");
        let pending = self.pending_path(&current);
        file.persist(&pending)?;
        self.confirm_rotation(&current, &pending).await
    }

    pub(super) async fn resume_rotation(&self) -> A<()> {
        let current = self.token()?;
        let pending = self.pending_path(&current);
        if pending.try_exists()? {
            self.confirm_rotation(&current, &pending).await?;
        }
        Ok(())
    }

    async fn confirm_rotation(&self, current: &str, pending: &Path) -> A<()> {
        let dir = self.credential_directory()?;
        private(pending)?;
        ensure!(
            pending.symlink_metadata()?.uid() == nix::unistd::Uid::effective().as_raw(),
            "unsafe pending credential owner"
        );
        let candidate = fs::read_to_string(pending)?;
        ensure!(
            valid_token(&candidate) && self.token()? == current,
            "invalid pending credential"
        );
        // Also require durable storage on retries after an earlier fsync failure.
        fs::File::open(dir)?.sync_all()?;
        let reply = self
            .authenticated_request(
                Method::POST,
                "credential-rotations:confirm",
                json!({}),
                &candidate,
            )
            .await?;
        ensure!(
            reply["hub_id"] == self.a.get("HUB_ID", "") && date(&reply["expires_at"]).is_ok(),
            "invalid rotation confirmation"
        );
        ensure!(
            self.token()? == current && fs::read_to_string(pending)? == candidate,
            "credential was replaced"
        );
        fs::rename(pending, &self.credential)?;
        fs::File::open(dir)?.sync_all()?;
        println!(
            "Hub credential rotated, expires at {}",
            date(&reply["expires_at"])?
        );
        Ok(())
    }
}
