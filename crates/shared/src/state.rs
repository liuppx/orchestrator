//! Private JSON files and versioned local secret references.
use crate::{Error, Result, digest, id};
use serde_json::Value as V;
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path};

pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.tmp", id()));
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(tmp, path)
}

pub fn read(p: &Path, default: V) -> Result<V> {
    match fs::read(p) {
        Ok(b) => serde_json::from_slice(&b).map_err(|_| Error(503, "invalid state")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default),
        Err(_) => Err(Error(503, "state unavailable")),
    }
}
pub fn save(p: &Path, v: &V) -> Result<()> {
    write_private(p, v.to_string().as_bytes()).map_err(|_| Error(503, "cannot persist state"))
}

pub fn secret_name(key: &str, value: &str) -> String {
    digest(format!("{key}:{}", digest(value)))
}
pub fn store_secret(root: &Path, key: &str, value: &str) -> anyhow::Result<String> {
    let name = secret_name(key, value);
    write_private(&root.join(&name), value.as_bytes())?;
    Ok(format!("local-secret://dingtalk-client-secret/{name}"))
}
