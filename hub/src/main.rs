//! Pull-only Machine Hub. A command is recorded before it may affect the host.
use anyhow::{Result as A, ensure};
use chrono::{DateTime, Duration, Utc};
use clap::Parser;
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use orchestrator_shared::{
    config::{Service, Settings, load_config},
    date, digest, id, list,
    process::{clean, process},
    protocol, secure_origin, select, shutdown, state,
    state::write_private,
    text, valid_id,
};
use reqwest::Method;
use serde_json::{Value as V, json};
use sqlx::{Connection, Row, SqliteConnection as Conn};
use sqlx::{query as q, query_scalar as scalar};
use std::{
    collections::HashMap,
    env, fs,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};
use std::{os::unix::fs::MetadataExt, process::Stdio, time::Duration as Wait};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};
mod client;
mod commands;
mod cron;
mod discovery;
mod enrollment;
mod journal;
mod operations;
mod resources;
mod rotation;
mod runtimes;
mod singleton;
mod system_tasks;

use commands::{failed, run_result, success, uncertain};
use journal::{flush, meta, record, run_event, set};

#[derive(Parser)]
struct Args {
    #[arg(long, exclusive = true)]
    service_paths: bool,
    #[arg(long, exclusive = true)]
    check_release: bool,
    #[arg(long)]
    check: bool,
    #[arg(long)]
    once: bool,
    #[arg(long)]
    operations: Option<PathBuf>,
    #[arg(long)]
    simulate: bool,
    #[arg(long)]
    openclaw: bool,
    #[arg(long)]
    codex: bool,
    #[arg(long)]
    claude_code: bool,
    #[arg(long, exclusive = true)]
    migrate_openclaw_state: bool,
    /// Exchange a one-time code from stdin. Never supply the code as a CLI argument.
    #[arg(long, exclusive = true)]
    enroll: bool,
}
impl Args {
    fn configure(&mut self, app: &Settings) -> A<()> {
        if self.enroll || self.migrate_openclaw_state || self.simulate {
            ensure!(
                !self.simulate
                    || !(self.openclaw
                        || self.codex
                        || self.claude_code
                        || self.operations.is_some()),
                "simulation cannot be combined with production adapters"
            );
            return Ok(());
        }
        if self.operations.is_none() && !app.get("HUB_OPERATIONS_FILE", "").is_empty() {
            let path = PathBuf::from(app.get("HUB_OPERATIONS_FILE", ""));
            ensure!(path.is_absolute(), "HUB_OPERATIONS_FILE must be absolute");
            self.operations = Some(path);
        }
        for name in app
            .get("HUB_RUNTIME_ADAPTERS", "")
            .split(',')
            .map(str::trim)
        {
            match name {
                "" => (),
                "openclaw" => self.openclaw = true,
                "codex" => self.codex = true,
                "claude-code" => self.claude_code = true,
                _ => anyhow::bail!("unknown adapter in HUB_RUNTIME_ADAPTERS"),
            }
        }
        Ok(())
    }
}
struct Client {
    a: Settings,
    base: String,
    dir: PathBuf,
    db: PathBuf,
    credential: PathBuf,
    rotation_retry: Option<tokio::time::Instant>,
    ops: Option<operations::Operations>,
    discovery: Option<Arc<discovery::Discovery>>,
    adapters: Vec<V>,
    task_scanner: system_tasks::Scanner,
    sampler: std::sync::Mutex<resources::Sampler>,
}
fn private(path: &Path) -> A<()> {
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_file() && m.mode() & 0o077 == 0,
        "expected a private regular file (0600)"
    );
    Ok(())
}
fn reachable(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Wait::from_millis(250))
        .is_ok()
}

#[tokio::main]
async fn main() -> A<()> {
    let mut args = Args::parse();
    let (vars, root) = load_config(args.check_release.then_some(Service::Hub))?;
    let a = Settings::new(vars, root)?;
    args.check |= args.check_release;
    let hub = a.get("HUB_ID", "").to_owned();
    ensure!(valid_id(&hub), "HUB_ID is required");
    let dir = a
        .path("HUB_RUNTIME_DIR", "runtime")
        .join("hub-client")
        .join(&hub);
    if args.service_paths {
        println!("{}", dir.display());
        return Ok(());
    }
    args.configure(&a)?;
    let _server_lock = if args.check {
        None
    } else {
        Some(singleton::acquire()?)
    };
    let db = a.path(
        "HUB_CLIENT_STATE_DB",
        dir.join("state.sqlite3").to_str().unwrap(),
    );
    let credential = a.path(
        "HUB_CREDENTIAL_FILE",
        dir.join("credential").to_str().unwrap(),
    );
    let url = a.get("HUB_BACKEND_URL", "").trim_end_matches('/');
    let base = format!("{url}/api/v1/internal/hubs/{hub}");
    let ops = args
        .operations
        .as_deref()
        .map(|p| operations::Operations::load(p, &db))
        .transpose()?;
    let discovery = if args.simulate
        || args.enroll
        || args.migrate_openclaw_state
        || (a.get("HUB_DISCOVERY_ROOT", "").is_empty()
            && a.get("HUB_DISCOVERY_RULES", "").is_empty()
            && a.get("HUB_CRON_RULES", "").is_empty())
    {
        None
    } else {
        let source = discovery::Discovery::load(&a, ops.as_ref())?;
        source.enabled().then(|| Arc::new(source))
    };
    let mut client = Client {
        task_scanner: if args.simulate {
            system_tasks::Scanner::default()
        } else {
            system_tasks::Scanner::load(&a)?
        },
        discovery,
        a,
        base,
        dir,
        db,
        credential,
        rotation_retry: None,
        ops,
        adapters: vec![],
        sampler: Default::default(),
    };
    if args.migrate_openclaw_state {
        return client.migrate().await;
    }
    ensure!(
        secure_origin(&client.base),
        "use HTTPS or local loopback for HUB_BACKEND_URL"
    );
    ensure!(
        client.db.file_name() != Some(":memory:".as_ref()),
        "persistent database required"
    );
    if args.enroll {
        return client.enroll(&hub).await;
    }
    client.token()?;
    if client.db.exists() {
        private(&client.db)?
    }
    client.configure(&args).await?;
    if args.check {
        let adapters = client
            .adapters
            .iter()
            .map(|ad| text(&ad["runtime_type"]))
            .collect::<Vec<_>>();
        if !args.check_release
            && let Some(discovery) = &client.discovery
        {
            for item in discovery.cron_items() {
                println!("{item}");
            }
        }
        if !args.check_release
            && let Some(scan) = client.task_scanner.snapshot().await
        {
            println!("{scan}");
        }
        if !args.check_release
            && let Some(ops) = &client.ops
        {
            for template in ops.advertised() {
                println!("{template}");
            }
        }
        println!("Hub preflight passed: hub={hub} credential=readable adapters={adapters:?}");
        return Ok(());
    }
    let (_lock, mut db) = journal::open(&client.db, &hub).await?;
    if let Err(error) = journal::purge_expired_service_logs(&mut db).await {
        eprintln!("Failed to purge expired service log results: {error}");
    }
    loop {
        let res = tokio::select! {_=shutdown()=>break,r=client.cycle(&mut db)=>r};
        if let Err(error) = journal::purge_expired_service_logs(&mut db).await {
            eprintln!("Failed to purge expired service log results: {error}");
        }
        if args.once {
            return res;
        }
        if let Err(e) = res {
            eprintln!("Hub synchronization failed: {e}, retaining journal")
        }
        tokio::select! {_=shutdown()=>break,_=sleep(Wait::from_secs(5))=>{}}
    }
    Ok(())
}

#[cfg(test)]
mod tests;
