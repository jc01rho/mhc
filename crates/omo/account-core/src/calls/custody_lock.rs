//! omo `packages/account-core/src/calls/custody-lock.ts`: the custody log's own lock.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::process_scope::{NamedProcess, ProcessState, process_scope, process_state};

pub const HOLDERLESS_BREAK_AGE_MS: i64 = 5_000;
pub const FOREIGN_SCOPE_BREAK_AGE_MS: i64 = 60_000;
const RETRY_MS: u64 = 5;
const ACQUISITION_KEY: &str = "acquisition";

/// One wait: a patience after the holder last changed, and a hard cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockWait {
    pub patience_ms: i64,
    pub cap_ms: i64,
}

pub const DEFAULT_WAIT: LockWait = LockWait {
    patience_ms: 2_000,
    cap_ms: 6_000,
};
/// One attempt, no waiting: for a step that may be skipped while another call holds the lock.
pub const NO_WAIT: LockWait = LockWait {
    patience_ms: 0,
    cap_ms: 0,
};

/// The clock and pause a lock wait spends, injected so a test drives the queue instead of sleeping.
pub trait LockClock {
    fn now_ms(&self) -> i64;
    fn pause(&self, millis: u64);
}

pub struct SystemClock;

impl LockClock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or_default()
    }

    fn pause(&self, millis: u64) {
        std::thread::sleep(std::time::Duration::from_millis(millis));
    }
}

/// A version-4 UUID in its canonical text form, the id both records and lock holders carry.
pub fn random_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

pub fn custody_lock_path(log_path: &Path) -> PathBuf {
    with_suffix(log_path, ".lock")
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut text = path.as_os_str().to_owned();
    text.push(suffix);
    PathBuf::from(text)
}

fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn modified_ms(path: &Path) -> Option<i64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let elapsed = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
}

/// The named process a holder record describes, `None` when it names none.
pub fn holder_of(text: &str) -> Option<NamedProcess> {
    let value: Value = serde_json::from_str(text).ok()?;
    NamedProcess::from_fields(&value, "start", "scope")
}

fn acquisition_of(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    value.get(ACQUISITION_KEY)?.as_str().map(str::to_owned)
}

fn breakable(path: &Path, text: Option<&str>, clock: &dyn LockClock) -> bool {
    let Some(text) = text else {
        return false;
    };
    let holder = holder_of(text);
    if let Some(holder) = &holder {
        match process_state(holder, process_scope().as_deref()) {
            ProcessState::Gone => return true,
            ProcessState::Alive => return false,
            ProcessState::Elsewhere | ProcessState::Unknown => {}
        }
    }
    let break_age = if holder.is_none() {
        HOLDERLESS_BREAK_AGE_MS
    } else {
        FOREIGN_SCOPE_BREAK_AGE_MS
    };
    modified_ms(path).is_some_and(|modified| clock.now_ms() - modified > break_age)
}

fn stage(path: &Path, acquisition: &str) -> std::io::Result<PathBuf> {
    let staged = with_suffix(path, &format!(".{acquisition}.taking"));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&staged)?;
    let holder = json!({
        "pid": std::process::id(),
        "start": process_start_text(),
        "scope": process_scope(),
        ACQUISITION_KEY: acquisition,
    });
    file.write_all(holder.to_string().as_bytes())?;
    Ok(staged)
}

fn process_start_text() -> Option<String> {
    super::process_scope::process_start(std::process::id())
}

/// Takes the lock file atomically, answering the acquisition it wrote or `None` when it is held.
fn take(path: &Path) -> std::io::Result<Option<String>> {
    let acquisition = random_id()?;
    let staged = stage(path, &acquisition)?;
    let linked = fs::hard_link(&staged, path);
    let _ = fs::remove_file(&staged);
    match linked {
        Ok(()) => Ok(Some(acquisition)),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(None),
        Err(error) => Err(error),
    }
}

/// Removes the lock file only when it still carries this acquisition, so a release never
/// deletes the claim of the waiter that took the lock next.
fn release_own(path: &Path, acquisition: &str) {
    if read_text(path)
        .as_deref()
        .and_then(acquisition_of)
        .is_some_and(|owner| owner == acquisition)
    {
        let _ = fs::remove_file(path);
    }
}

/// A holder that could not take the break lock removes a stale one by renaming it aside first: a
/// live breaker's file is put back with a link, which never replaces a claim created meanwhile.
fn clear_stale_break(break_path: &Path, clock: &dyn LockClock) -> std::io::Result<()> {
    let Ok(tomb) = random_id() else {
        return Ok(());
    };
    let tomb = with_suffix(break_path, &format!(".{tomb}.tomb"));
    match fs::rename(break_path, &tomb) {
        Ok(()) => {}
        Err(error) if matches!(error.kind(), ErrorKind::NotFound) => return Ok(()),
        Err(error) => return Err(error),
    }
    let text = read_text(&tomb);
    if !breakable(&tomb, text.as_deref(), clock) {
        let _ = fs::hard_link(&tomb, break_path);
    }
    let _ = fs::remove_file(&tomb);
    Ok(())
}

fn break_if_breakable(
    lock_path: &Path,
    seen: &str,
    clock: &dyn LockClock,
) -> std::io::Result<bool> {
    if !breakable(lock_path, Some(seen), clock) {
        return Ok(false);
    }
    let break_path = with_suffix(lock_path, ".break");
    let Some(acquisition) = take(&break_path)? else {
        clear_stale_break(&break_path, clock)?;
        return Ok(false);
    };
    let outcome = (|| -> std::io::Result<bool> {
        let current = read_text(lock_path);
        if !breakable(lock_path, current.as_deref(), clock) {
            return Ok(false);
        }
        match fs::remove_file(lock_path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
            Err(error) => Err(error),
        }
    })();
    release_own(&break_path, &acquisition);
    outcome
}

struct Held {
    path: PathBuf,
    acquisition: String,
}

impl Drop for Held {
    fn drop(&mut self) {
        release_own(&self.path, &self.acquisition);
    }
}

/// Runs `action` holding the log's lock, or answers `None` when `wait` ran out first.
pub fn with_custody_lock<T>(
    log_path: &Path,
    action: impl FnOnce() -> T,
    wait: LockWait,
) -> std::io::Result<Option<T>> {
    with_custody_lock_at(log_path, action, wait, &SystemClock)
}

/// As `with_custody_lock`, with the clock and pause the wait spends supplied by the caller.
pub fn with_custody_lock_at<T>(
    log_path: &Path,
    action: impl FnOnce() -> T,
    wait: LockWait,
    clock: &dyn LockClock,
) -> std::io::Result<Option<T>> {
    let lock_path = custody_lock_path(log_path);
    let started = clock.now_ms();
    let mut holder: Option<String> = None;
    let mut changed = started;
    loop {
        let mut seen = read_text(&lock_path);
        let mut moved = false;
        if seen.is_none() {
            if let Some(acquisition) = take(&lock_path)? {
                let _held = Held {
                    path: lock_path,
                    acquisition,
                };
                return Ok(Some(action()));
            }
            seen = match fs::read_to_string(&lock_path) {
                Ok(text) => Some(text),
                Err(error) => {
                    moved = error.kind() == ErrorKind::NotFound;
                    None
                }
            };
        }
        if let Some(seen) = &seen
            && break_if_breakable(&lock_path, seen, clock)?
        {
            continue;
        }
        let now = clock.now_ms();
        if moved || seen != holder {
            holder = seen;
            changed = now;
        }
        if now - changed >= wait.patience_ms || now - started >= wait.cap_ms {
            return Ok(None);
        }
        clock.pause(RETRY_MS);
    }
}
