//! Execute approved subprocesses with a restricted environment and process group.
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::{env, process::Stdio, time::Duration as Wait};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};
pub fn clean(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .envs(
            env::vars()
                .filter(|(k, _)| matches!(k.as_str(), "HOME" | "USER" | "LANG" | "TZ" | "PATH")),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    cmd
}
struct Group(Option<Pid>);
impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = killpg(pid, Signal::SIGKILL);
        }
    }
}
#[derive(Debug, thiserror::Error)]
#[error("process deadline exceeded")]
pub struct DeadlineExceeded;

pub async fn process(mut cmd: Command, secs: u64) -> anyhow::Result<i32> {
    let mut child = cmd.process_group(0).kill_on_drop(true).spawn()?;
    let mut guard = Group(child.id().map(|pid| Pid::from_raw(pid as i32)));
    let status = match timeout(Wait::from_secs(secs), child.wait()).await {
        Ok(status) => status?,
        Err(_) => {
            if let Some(pid) = guard.0 {
                let _ = killpg(pid, Signal::SIGTERM);
            }
            sleep(Wait::from_millis(300)).await;
            anyhow::bail!(DeadlineExceeded)
        }
    };
    guard.0 = None;
    Ok(status.code().unwrap_or(255))
}
