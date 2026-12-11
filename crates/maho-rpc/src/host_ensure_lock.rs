//! The ensure lock of one endpoint (senpi `rpc/host-ensure-lock.ts`): the one lock every operation that
//! changes WHO serves a socket takes first (`ensureHost`, `handoffHost`, `host gc`). It is keyed by the
//! socket's transport address rather than by any agent directory, and on POSIX by the canonical spelling
//! of that address, so two installations or two spellings of one socket exclude each other.
use crate::host_endpoint_names::canonical_endpoint_path;
use crate::ownership_safe_lock::{
    LockError, LockRetries, OwnershipSafeLock, acquire_ownership_safe_lock,
};
use crate::socket_transport::resolve_socket_transport_address;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Each SQLite busy wait stays short: it blocks the loop, so a same-process holder could never finish.
const LOCK_BUSY_WAIT_MS: u64 = 100;

/// This OS user's id: the lock directory is one per user. Windows has no uid here and keeps `0`.
fn current_uid() -> u32 {
    #[cfg(unix)]
    {
        rustix::process::getuid().as_raw()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// The directory every endpoint lock lives in: one per OS user (senpi#6738). A single shared directory in the shared
/// temp dir was created by whichever user started an engine first, and every other user of the computer could then
/// not start one (EACCES).
fn host_lock_directory(base: &Path, uid: u32) -> PathBuf {
    base.join(format!("senpi-rpc-host-locks-{uid}"))
}

/// The endpoint lock every ensure of `socket` serializes on, without its `.lock` suffix. The root is per user; the
/// socket name inside it is unchanged, so existing single-user installs keep their lock files' names.
pub fn host_ensure_lock_target(socket: &str, platform: &str) -> PathBuf {
    host_lock_directory(&std::env::temp_dir(), current_uid())
        .join(create_socket_lock_name(socket, platform))
}

pub async fn acquire_host_ensure_lock(
    socket: &str,
    wait_ms: u64,
    platform: &str,
) -> Result<OwnershipSafeLock, LockError> {
    let target = host_ensure_lock_target(socket, platform);
    prepare_host_lock_directory_in(&std::env::temp_dir())?;
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&target)?;
    let mut lock_path = target.into_os_string();
    lock_path.push(".lock");
    acquire_ownership_safe_lock(&PathBuf::from(lock_path), host_ensure_lock_options(wait_ms)).await
}

/// The refusal of a lock directory that is not a private directory of this user (senpi#7872).
pub const HOST_LOCK_DIR_UNSAFE: &str = "host_lock_dir_unsafe";

#[cfg(unix)]
fn lock_dir_unsafe(directory: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!(
            "{HOST_LOCK_DIR_UNSAFE}: {} is not a private directory of this user",
            directory.display()
        ),
    )
}

/// Creates this user's lock directory under `base` 0700, or proves an existing one is a real directory of this user:
/// opened without following a symlink and checked through that handle, so nothing planted at the predictable name is
/// ever used or changed (senpi#7872). A loose mode is tightened through the same handle. Anything else is refused with
/// [`HOST_LOCK_DIR_UNSAFE`] instead of an unexplained start failure.
fn prepare_host_lock_directory_in(base: &Path) -> std::io::Result<PathBuf> {
    let directory = host_lock_directory(base, current_uid());
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)?;
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(&directory)
            .map_err(|_| lock_dir_unsafe(&directory))?;
        let metadata = handle.metadata()?;
        if !metadata.is_dir() || metadata.uid() != current_uid() {
            return Err(lock_dir_unsafe(&directory));
        }
        if metadata.mode() & 0o077 != 0 {
            handle.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(&directory)?;
    Ok(directory)
}

pub fn host_ensure_lock_options(wait_ms: u64) -> LockRetries {
    LockRetries {
        retries: wait_ms.div_ceil(LOCK_BUSY_WAIT_MS) as u32,
        min_timeout: Duration::from_millis(20),
        max_timeout: Duration::from_millis(LOCK_BUSY_WAIT_MS),
    }
}

fn create_socket_lock_name(socket: &str, platform: &str) -> String {
    hex::encode(Sha256::digest(
        socket_lock_address(socket, platform).as_bytes(),
    ))[..32]
        .to_owned()
}

/// One address per PHYSICAL socket: the canonical endpoint path on POSIX; named pipes and abstract
/// sockets have no directory to resolve.
fn socket_lock_address(socket: &str, platform: &str) -> String {
    if platform == "win32" || socket.starts_with('\0') {
        return resolve_socket_transport_address(socket, platform, None)
            .unwrap_or_else(|_| socket.to_owned());
    }
    canonical_endpoint_path(socket, platform)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_spellings_of_one_socket_share_one_lock() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plain = dir.path().join("h.sock").to_string_lossy().into_owned();
        let dotted = format!("{}/./h.sock", dir.path().display());
        assert_eq!(
            host_ensure_lock_target(&plain, "linux"),
            host_ensure_lock_target(&dotted, "linux")
        );
        let name = host_ensure_lock_target(&plain, "linux");
        assert_eq!(name.file_name().map(|name| name.len()), Some(32));
    }

    #[test]
    fn retries_cover_the_wait_in_busy_slices() {
        let options = host_ensure_lock_options(2_050);
        assert_eq!(options.retries, 21);
        assert_eq!(options.max_timeout, Duration::from_millis(100));
    }

    // senpi#6738: each OS user gets its own lock root, `senpi-rpc-host-locks-<uid>`.
    #[test]
    fn the_lock_root_is_per_user() {
        let target = host_ensure_lock_target("/tmp/x.sock", "linux");
        let root = target.parent().expect("lock root");
        assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
        assert_eq!(
            root.file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            Some(format!("senpi-rpc-host-locks-{}", current_uid()))
        );
        assert_ne!(
            host_lock_directory(Path::new("/t"), 1000),
            host_lock_directory(Path::new("/t"), 1001)
        );
    }

    // senpi#7872: the lock directory is a 0700 directory of this user, tightened when it was left loose.
    #[cfg(unix)]
    #[test]
    fn the_lock_directory_is_private_and_a_loose_one_is_tightened() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let base = tempfile::tempdir().expect("tempdir");
        let directory = host_lock_directory(base.path(), current_uid());
        std::fs::create_dir(&directory).expect("mkdir");
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o777))
            .expect("loosen");

        assert_eq!(
            prepare_host_lock_directory_in(base.path()).expect("prepared"),
            directory
        );

        let metadata = std::fs::metadata(&directory).expect("stat");
        assert_eq!(metadata.mode() & 0o777, 0o700);
        assert_eq!(metadata.uid(), current_uid());
        // A directory that did not exist is created private.
        let fresh = tempfile::tempdir().expect("tempdir");
        let created = prepare_host_lock_directory_in(fresh.path()).expect("created");
        assert_eq!(
            std::fs::metadata(created).expect("stat").mode() & 0o777,
            0o700
        );
    }

    // senpi#7872: a symlink planted at the lock directory's name is refused, and nothing is written through it.
    #[cfg(unix)]
    #[test]
    fn a_symlink_planted_at_the_lock_directory_is_refused() {
        let base = tempfile::tempdir().expect("tempdir");
        let elsewhere = base.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("mkdir");
        let directory = host_lock_directory(base.path(), current_uid());
        std::os::unix::fs::symlink(&elsewhere, &directory).expect("symlink");

        let refused = prepare_host_lock_directory_in(base.path()).expect_err("refused");

        assert!(refused.to_string().starts_with(HOST_LOCK_DIR_UNSAFE));
        assert!(
            std::fs::symlink_metadata(&directory)
                .expect("lstat")
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_dir(&elsewhere).expect("list").count(), 0);
    }

    #[tokio::test]
    async fn the_lock_is_acquired_and_released() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir
            .path()
            .join("lock-test.sock")
            .to_string_lossy()
            .into_owned();
        let mut lock = acquire_host_ensure_lock(&socket, 200, "linux")
            .await
            .expect("lock");
        lock.release().expect("release");
    }
}
