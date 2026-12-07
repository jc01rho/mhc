//! omo packages/account-core/src/keychain-helper/pin.ts: the copy of the helper this process runs.
//!
//! The trusted-application entry macOS stores can name the helper path. A per-process random copy
//! never matches the entry written by the previous process, so an unlocked keychain then refuses
//! access. The path is the helper's bytes, under the user temp dir, and it is not removed on exit:
//! the next process executes that same path.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use sha2::{Digest, Sha256};

use super::signature::SignatureVerdict;

const DIR_PREFIX: &str = "omo-keychain-";
const STABLE_DIR: &str = "omo-keychain-stable";
const DIGEST_CHARS: usize = 32;

/// `process.kill(pid, 0)`: a failure other than ESRCH keeps the owner.
#[cfg(unix)]
#[allow(unsafe_code)]
fn is_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: kill with signal 0 only probes for process existence; it sends nothing.
    let probing = unsafe { libc::kill(pid, 0) };
    if probing == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// Without a process probe the safe answer is "still running".
#[cfg(not(unix))]
fn is_alive(_pid: u32) -> bool {
    true
}

/// The owner pid of a pin directory name, for `^omo-keychain-(\d+)-`.
fn owned_dir_owner(entry: &str) -> Option<u32> {
    let rest = entry.strip_prefix(DIR_PREFIX)?;
    let (digits, tail) = rest.split_once('-')?;
    if tail.is_empty() || digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Removes the pin directories of processes that are gone (a crash skips the exit cleanup). A live
/// owner's is kept.
pub fn sweep_dead_pin_dirs(root: &Path) -> Vec<String> {
    let mut removed = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return removed;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(owner) = owned_dir_owner(&name) else {
            continue;
        };
        if owner == std::process::id() || is_alive(owner) {
            continue;
        }
        if std::fs::remove_dir_all(entry.path()).is_err() {
            continue;
        }
        removed.push(name);
    }
    removed
}

fn source_digest(source: &Path) -> std::io::Result<String> {
    let hex = Sha256::digest(std::fs::read(source)?)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(hex[..DIGEST_CHARS].to_string())
}

fn default_pin_dir() -> std::io::Result<PathBuf> {
    let root = std::env::temp_dir();
    sweep_dead_pin_dirs(&root);
    let dir = root.join(STABLE_DIR);
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

/// The answer of a pin: the verified copy, or why there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinResult {
    Pinned { path: PathBuf },
    Invalid,
    Unavailable { reason: String },
}

impl PinResult {
    fn unavailable(reason: impl std::fmt::Display) -> Self {
        Self::Unavailable {
            reason: reason.to_string(),
        }
    }
}

/// `fileVerdict`: "absent" for a missing or non-file path, the verdict for a file.
fn file_verdict<F>(path: &Path, verify: &F) -> SignatureVerdict
where
    F: Fn(&Path) -> SignatureVerdict,
{
    match std::fs::metadata(path) {
        Ok(info) if info.is_file() => verify(path),
        _ => SignatureVerdict::Missing,
    }
}

fn is_verified_copy<F>(path: &Path, verify: &F) -> bool
where
    F: Fn(&Path) -> SignatureVerdict,
{
    file_verdict(path, verify) == SignatureVerdict::Valid
}

fn pinned() -> &'static Mutex<HashMap<String, PinResult>> {
    static PINNED: OnceLock<Mutex<HashMap<String, PinResult>>> = OnceLock::new();
    PINNED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_pinned() -> std::sync::MutexGuard<'static, HashMap<String, PinResult>> {
    pinned()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `${source}\0${dev}\0${ino}\0${size}\0${mtimeMs}\0${ctimeMs}`.
fn source_identity(source: &Path) -> std::io::Result<String> {
    let info = std::fs::metadata(source)?;
    #[cfg(unix)]
    let (dev, ino, mtime, ctime) = {
        use std::os::unix::fs::MetadataExt as _;
        (
            info.dev(),
            info.ino(),
            format!("{}.{:09}", info.mtime(), info.mtime_nsec()),
            format!("{}.{:09}", info.ctime(), info.ctime_nsec()),
        )
    };
    #[cfg(not(unix))]
    let (dev, ino, mtime, ctime) = (0_u64, 0_u64, String::new(), String::new());
    Ok(format!(
        "{}\0{dev}\0{ino}\0{}\0{mtime}\0{ctime}",
        source.display(),
        info.len()
    ))
}

fn write_copy(temporary: &Path, source: &Path) -> std::io::Result<()> {
    let bytes = std::fs::read(source)?;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)?;
    out.write_all(&bytes)?;
    out.sync_all()?;
    drop(out);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(temporary, std::fs::Permissions::from_mode(0o500))?;
    }
    Ok(())
}

fn copy_and_verify<F>(source: &Path, verify: &F, dir: &Path) -> PinResult
where
    F: Fn(&Path) -> SignatureVerdict,
{
    let name = source.file_name().map_or_else(
        || "omo-keychain".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let digest = match source_digest(source) {
        Ok(digest) => digest,
        Err(error) => return PinResult::unavailable(error),
    };
    let target = dir.join(format!("{digest}-{name}"));
    if is_verified_copy(&target, verify) {
        return PinResult::Pinned { path: target };
    }
    let temporary = dir.join(format!("{digest}-{name}.{}.partial", std::process::id()));
    if let Err(error) = write_copy(&temporary, source) {
        let _ = std::fs::remove_file(&temporary);
        if is_verified_copy(&target, verify) {
            return PinResult::Pinned { path: target };
        }
        return PinResult::unavailable(error);
    }
    if verify(&temporary) != SignatureVerdict::Valid {
        let _ = std::fs::remove_file(&temporary);
        return PinResult::Invalid;
    }
    let published = std::fs::remove_file(&target)
        .or_else(|error| match error.kind() {
            std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        })
        .and_then(|()| std::fs::rename(&temporary, &target));
    if let Err(error) = published {
        let _ = std::fs::remove_file(&temporary);
        if is_verified_copy(&target, verify) {
            return PinResult::Pinned { path: target };
        }
        return PinResult::unavailable(error);
    }
    PinResult::Pinned { path: target }
}

/// Copies a located helper to a path determined by its bytes, makes the copy read-only, and verifies
/// the copy. One copy is kept per source file identity; a source that changes gets a fresh copy.
pub fn pin_verified_copy<F>(source: &Path, verify: &F, dir: Option<&Path>) -> PinResult
where
    F: Fn(&Path) -> SignatureVerdict,
{
    let resolved = match dir.map_or_else(default_pin_dir, |dir| Ok(dir.to_path_buf())) {
        Ok(resolved) => resolved,
        Err(error) => return PinResult::unavailable(error),
    };
    let identity = match source_identity(source) {
        Ok(identity) => format!("{}\0{identity}", resolved.display()),
        Err(error) => return PinResult::unavailable(error),
    };
    let known = lock_pinned().get(&identity).cloned();
    if let Some(result) = known {
        let PinResult::Pinned { path } = &result else {
            return result;
        };
        if is_verified_copy(path, verify) {
            return result;
        }
        lock_pinned().remove(&identity);
        let _ = std::fs::remove_file(path);
    }
    let created = copy_and_verify(source, verify, &resolved);
    if matches!(created, PinResult::Pinned { .. }) {
        lock_pinned().insert(identity, created.clone());
    }
    created
}
