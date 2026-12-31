//! Upgrade one existing script-managed service from a locally mirrored release.
//! Trust comes from an independently approved manifest digest, never the mirror.
use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use flate2::read::GzDecoder;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read, Seek, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink},
    path::{Component, Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

#[derive(Parser)]
struct Release {
    #[arg(long, value_parser=["orchestrator", "orchestrator-hub", "router"])]
    module: String,
    #[arg(long, default_value = "/opt/deploy")]
    root: PathBuf,
    /// Expected active version, including v prefix and seven-character commit.
    #[arg(long, required_unless_present = "unpack", conflicts_with = "unpack")]
    from: Option<String>,
    /// First installation only. Verify and extract without running any hooks.
    #[arg(long)]
    unpack: bool,
    #[arg(long)]
    version: String,
    #[arg(long)]
    manifest: PathBuf,
    #[arg(long)]
    manifest_sha256: String,
    /// Private dotenv file for the Router Gateway pilot only.
    #[arg(long)]
    gateway_env: Option<PathBuf>,
}

fn regular(path: &Path) -> Result<fs::File> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected a regular file"
    );
    Ok(fs::File::open(path)?)
}

fn service_unit(module: &str) -> String {
    if module == "orchestrator-hub" {
        "orchestrator-hub".to_owned()
    } else {
        format!("{module}-service")
    }
}

fn package_root(module: &str, version: &str) -> String {
    if module == "orchestrator-hub" {
        format!("{module}-{version}")
    } else {
        format!("{module}-service-{version}")
    }
}

fn extract(reader: impl Read, name: &str, stage: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(reader));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        ensure!(
            path.starts_with(name) && path.components().all(|c| matches!(c, Component::Normal(_))),
            "invalid archive path"
        );
        let kind = entry.header().entry_type();
        ensure!(
            kind.is_dir() || kind.is_file(),
            "links and special files are forbidden"
        );
        let dest = stage.join(path);
        if kind.is_dir() {
            fs::create_dir_all(dest)?;
        } else {
            fs::create_dir_all(dest.parent().unwrap())?;
            let mode = if entry.header().mode()? & 0o111 != 0 {
                0o700
            } else {
                0o600
            };
            let mut f = fs::File::create_new(dest)?;
            io::copy(&mut entry, &mut f)?;
            f.set_permissions(fs::Permissions::from_mode(mode))?;
        }
    }
    let root = stage.join(name);
    for script in ["starter", "health-check", "test", "upgrade"] {
        ensure!(
            root.join(format!("scripts/{script}.sh")).is_file(),
            "missing {script}.sh"
        );
    }
    for file in [
        ".env",
        "backend/.env",
        "config.yaml",
        "config.gateway.yaml",
        ".first-install-pending",
    ] {
        ensure!(!root.join(file).exists(), "unexpected state in package");
    }
    Ok(())
}

impl Release {
    fn stage(&self, name: &str, stage: &Path) -> Result<()> {
        let mut bytes = vec![];
        let mut manifest = regular(&self.manifest)?;
        ensure!(
            manifest.metadata()?.len() <= 1024 * 1024,
            "manifest too large"
        );
        manifest.read_to_end(&mut bytes)?;
        ensure!(
            hex::encode(Sha256::digest(&bytes)) == self.manifest_sha256,
            "manifest digest mismatch"
        );
        let m: Value = serde_json::from_slice(&bytes)?;
        let repo = if self.module == "router" {
            "router"
        } else {
            "orchestrator"
        };
        let commit = m["source_commit"].as_str().unwrap_or_default();
        ensure!(
            m["schema_version"] == 1
                && m["repository"] == repo
                && regex::Regex::new("^[0-9a-f]{40}$")?.is_match(commit),
            "wrong release source"
        );
        let unit = service_unit(&self.module);
        let mut artifacts = m["artifacts"]
            .as_array()
            .context("missing artifacts")?
            .iter()
            .filter(|v| v["unit_id"] == unit);
        let a = artifacts
            .next()
            .context("service is missing from manifest")?;
        let package = format!("{name}.tar.gz");
        let version = a["version"].as_str().context("invalid artifact version")?;
        ensure!(
            artifacts.next().is_none()
                && a["type"] == "service"
                && self.version == format!("v{version}-{}", &commit[..7])
                && a["package_root"] == name
                && a["package"] == package
                && a["service_target"]["module"] == self.module
                && a["service_target"]["path"] == format!("/opt/deploy/{}", self.module),
            "ambiguous or mismatched release"
        );
        let mut file = regular(&self.manifest.with_file_name(package))?;
        // Hash and unpack the same private snapshot, even if the mirror is replaced.
        let mut snapshot = tempfile::tempfile_in(stage)?;
        io::copy(&mut file, &mut snapshot)?;
        snapshot.rewind()?;
        let mut hash = Sha256::new();
        io::copy(&mut snapshot, &mut hash)?;
        ensure!(
            a["sha256"] == hex::encode(hash.finalize()),
            "package digest mismatch"
        );
        snapshot.rewind()?;
        extract(snapshot, name, stage)?;
        if self.module == "orchestrator" || self.module == "orchestrator-hub" {
            let root = stage.join(name);
            let service_binary = if self.module == "orchestrator" {
                "bin/orchestrator"
            } else {
                "bin/orchestrator-machine-hub"
            };
            ensure!(
                root.join(".env.template").is_file()
                    && root.join("bin/orchestrator-release").is_file()
                    && root.join(service_binary).is_file()
                    && !root.join("backend").exists(),
                "Orchestrator service package must use the flat package layout"
            );
            if self.module == "orchestrator-hub" {
                ensure!(
                    root.join("operations.toml.template").is_file(),
                    "Machine Hub package is missing operations.toml.template"
                );
            }
        }
        Ok(())
    }

    fn apply(&self, history: &mut fs::File) -> Result<u8> {
        let pattern = regex::Regex::new(r"^v[0-9]+\.[0-9]+\.[0-9]+-[0-9a-f]{7}$")?;
        ensure!(pattern.is_match(&self.version), "expected vX.Y.Z-abcdef0");
        let link = self.root.join(&self.module);
        let name = package_root(&self.module, &self.version);
        let target = self.root.join(&name);
        ensure!(
            !target.try_exists()? && !target.is_symlink(),
            "target already exists"
        );
        let stage = tempfile::tempdir_in(&self.root)?;
        if self.unpack {
            ensure!(
                !link.try_exists()? && !link.is_symlink(),
                "already installed"
            );
            self.stage(&name, stage.path())?;
            fs::rename(stage.path().join(&name), &target)?;
            self.record(history, "unpacked")?;
            return Ok(0);
        }
        let from = self.from.as_ref().context("missing current version")?;
        ensure!(
            pattern.is_match(from) && self.version != *from,
            "invalid or unchanged current version"
        );
        let current_name = package_root(&self.module, from);
        // Hub releases before the flat package layout used the
        // `orchestrator-hub-service-*` root. Accept that active release once so
        // the first flat-package upgrade can carry its configuration forward.
        let current = if self.root.join(&current_name).exists() {
            self.root.join(&current_name)
        } else if self.module == "orchestrator-hub" {
            self.root.join(format!("orchestrator-hub-service-{from}"))
        } else {
            self.root.join(&current_name)
        };
        ensure!(
            link.is_symlink()
                && link.canonicalize()? == current
                && !current.join(".first-install-pending").exists(),
            "active release changed or incomplete"
        );
        let service = Service::new(self, &current)?;
        self.stage(&name, stage.path())?;
        service.health(&current)?;
        let next = stage.path().join("next");
        symlink(&name, &next)?;
        let hook = |phase| {
            service.script(
                &target,
                "upgrade",
                &[phase, current.to_str().unwrap(), target.to_str().unwrap()],
            )
        };
        fs::rename(stage.path().join(&name), &target)?;
        let mut stopped = false;
        let mut started = false;
        let change = (|| -> Result<()> {
            hook("prepare")?;
            ensure!(link.canonicalize()? == current, "active release changed");
            self.record(history, "stopping")?;
            service.script(&current, "starter", &["stop"])?;
            stopped = true;
            hook("copy-config")?;
            hook("post-copy")?;
            started = true;
            service.start_and_check(&target)?;
            hook("finalize")?;
            ensure!(link.canonicalize()? == current, "active release changed");
            fs::rename(next, &link)?;
            Ok(())
        })();
        if let Err(error) = change {
            eprintln!("Release failed: {error:#}");
            if stopped {
                let recover = (|| -> Result<()> {
                    if started {
                        service.script(&target, "starter", &["stop"])?;
                    }
                    ensure!(link.canonicalize()? == current, "active release changed");
                    service.start_and_check(&current)
                })();
                if let Err(e) = recover {
                    eprintln!("Recovery failed, manual intervention required: {e:#}");
                    self.record(history, "recovery_failed")?;
                    return Ok(21);
                }
            }
            // Keep failure evidence out of Deployer's version directory scan.
            fs::rename(
                &target,
                self.root
                    .join(format!(".failed-{}-{}", name, uuid::Uuid::new_v4())),
            )?;
            self.record(history, if stopped { "rolled_back" } else { "aborted" })?;
            return Ok(if stopped { 20 } else { 1 });
        }
        self.record(history, "activated")?;
        Ok(0)
    }

    fn record(&self, file: &mut fs::File, status: &str) -> Result<()> {
        writeln!(
            file,
            "{}",
            json!({"at":chrono::Utc::now(),"module":self.module,
            "from":self.from,"version":self.version,"manifest_sha256":self.manifest_sha256,"status":status})
        )?;
        file.sync_data()?;
        eprintln!(
            "{} {} -> {} {status}",
            self.module,
            self.from.as_deref().unwrap_or("initial"),
            self.version
        );
        Ok(())
    }

    fn run(mut self) -> Result<u8> {
        self.root = self.root.canonicalize()?;
        ensure!(
            self.root.to_str().is_some() && self.root.metadata()?.mode() & 0o022 == 0,
            "use a trusted deployment directory"
        );
        let path = self.root.join(format!(".{}.releases.jsonl", self.module));
        let mut history = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(path)?;
        history
            .try_lock()
            .context("another release is in progress")?;
        let result = self.apply(&mut history);
        if result.is_err() {
            self.record(&mut history, "failed")?;
        }
        result
    }
}

struct Service {
    gateway: Vec<(String, String)>,
}
impl Service {
    fn new(args: &Release, current: &Path) -> Result<Self> {
        let mut gateway = vec![];
        if args.module == "router" {
            ensure!(
                current.join("config.gateway.yaml").is_file()
                    && !current.join("config.yaml").exists(),
                "only Router Gateway is supported"
            );
            let path = args
                .gateway_env
                .as_ref()
                .context("require --gateway-env for Router")?;
            let file = regular(path)?;
            ensure!(
                file.metadata()?.mode() & 0o077 == 0,
                "use a private gateway env file"
            );
            for item in dotenvy::from_read_iter(file) {
                let (key, value) = item.map_err(|_| anyhow::anyhow!("invalid gateway env"))?;
                ensure!(
                    matches!(
                        key.as_str(),
                        "ROUTER_GATEWAY_SHARED_TOKEN"
                            | "ROUTER_GATEWAY_UPSTREAM_API_KEY"
                            | "ROUTER_GATEWAY_OPENAI_API_KEY"
                            | "ROUTER_GATEWAY_GEMINI_API_KEY"
                    ),
                    "unexpected gateway setting"
                );
                gateway.push((key, value));
            }
            ensure!(
                gateway
                    .iter()
                    .any(|(k, v)| k == "ROUTER_GATEWAY_SHARED_TOKEN" && v.len() >= 32)
                    && gateway
                        .iter()
                        .any(|(k, v)| k.ends_with("_API_KEY") && !v.is_empty()),
                "incomplete gateway env"
            );
        } else if args.gateway_env.is_some() {
            bail!("unexpected gateway configuration");
        }
        Ok(Self { gateway })
    }
    fn script(&self, dir: &Path, name: &str, args: &[&str]) -> Result<()> {
        let mut cmd = Command::new("bash");
        cmd.current_dir(dir)
            .stdin(Stdio::null())
            .env_clear()
            .envs(
                env::vars().filter(|(k, _)| {
                    matches!(k.as_str(), "PATH" | "USER" | "HOME" | "LANG" | "TZ")
                }),
            )
            .arg(format!("scripts/{name}.sh"))
            .args(args);
        if !self.gateway.is_empty() {
            cmd.env("ROUTER_MODE", "gateway");
            if name == "starter" && args == ["start"] {
                cmd.envs(self.gateway.iter().map(|(k, v)| (k, v)));
            }
        }
        ensure!(cmd.status()?.success(), "{name} {} failed", args[0]);
        Ok(())
    }
    fn health(&self, dir: &Path) -> Result<()> {
        self.script(dir, "health-check", &["--level", "all"])
    }
    fn start_and_check(&self, dir: &Path) -> Result<()> {
        self.script(dir, "starter", &["start"])?;
        self.health(dir)?;
        self.script(dir, "test", &["--suite", "smoke"])
    }
}

fn main() -> Result<ExitCode> {
    nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o077));
    Ok(ExitCode::from(Release::parse().run()?))
}
