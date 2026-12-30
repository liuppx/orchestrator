//! The server lock is independent of HUB_ID, the install directory and the SQLite journal.
//! Keep the journal lock too, so an old client sharing that file cannot run concurrently.
use super::*;

#[cfg(target_os = "linux")]
pub(super) fn acquire() -> A<std::os::unix::net::UnixDatagram> {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixDatagram},
    };
    // The kernel releases the name on process exit. No filesystem, TCP port or listener loop.
    let addr = SocketAddr::from_abstract_name(b"yeying.orchestrator.machine-hub")?;
    UnixDatagram::bind_addr(&addr).map_err(|err| {
        anyhow::anyhow!("cannot acquire Machine Hub host lock (one Hub per server): {err}")
    })
}

#[cfg(not(target_os = "linux"))]
pub(super) fn acquire() -> A<fs::File> {
    use nix::libc::{O_NOFOLLOW, O_NONBLOCK};
    // macOS has no abstract Unix addresses. Use the shared sticky directory, not $TMPDIR.
    // Never truncate, unlink or write through a pre-existing path.
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .mode(0o600)
        .open("/tmp/com.yeying.orchestrator.machine-hub.lock")?;
    let meta = lock.metadata()?;
    ensure!(
        meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == nix::unistd::Uid::effective().as_raw()
            && meta.mode() & 0o077 == 0,
        "unsafe Machine Hub host lock"
    );
    lock.try_lock().map_err(|err| {
        anyhow::anyhow!("cannot acquire Machine Hub host lock (one Hub per server): {err}")
    })?;
    Ok(lock)
}
