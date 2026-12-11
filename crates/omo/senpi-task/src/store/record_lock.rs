use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use super::private_directory::ensure_private_directory;
use super::types::StoreError;

const LOCK_RETRY_MIN: Duration = Duration::from_millis(1);
const LOCK_RETRY: Duration = Duration::from_millis(10);
// A normal record writer can spend 1,270 ms retrying a Windows rename (omo#11269). Its waiter
// must allow that bounded operation to finish before treating the holder as stalled. Inside the
// lock a holder does at most one retried rename (1,270 ms) plus one unretried temp-file cleanup
// and an unretried event append (record_store.rs `write_atomic_at`, `transition`), so a healthy
// holder stays well under this bound.
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_millis(3_000);
// Any lock older than this was left by a crashed holder. File age is the staleness authority
// because a pid probe can false-alive after pid reuse; the pid+timestamp body is diagnostic only.
const LOCK_STALE: Duration = Duration::from_millis(5_000);

/// Runs `operation` while holding the `<record>.lock` sibling file.
pub fn with_task_record_lock<T>(
    record_path: &Path,
    operation: impl FnOnce() -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    with_task_record_lock_options(record_path, operation, LOCK_WAIT_TIMEOUT)
}

pub fn with_task_record_lock_options<T>(
    record_path: &Path,
    operation: impl FnOnce() -> Result<T, StoreError>,
    holder_wait: Duration,
) -> Result<T, StoreError> {
    if let Some(parent) = record_path.parent() {
        ensure_private_directory(parent)?;
    }
    let lock_path = lock_path_for(record_path);
    acquire_lock(&lock_path, holder_wait)?;
    let result = operation();
    remove_if_present(&lock_path)?;
    result
}

fn lock_path_for(record_path: &Path) -> PathBuf {
    let mut name = record_path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

fn acquire_lock(lock_path: &Path, holder_wait: Duration) -> Result<(), StoreError> {
    let started = Instant::now();
    let mut retry = LOCK_RETRY_MIN;
    loop {
        match retry_windows_sharing(|| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(lock_path)
        }) {
            Ok(mut file) => {
                let now_ms = crate::state::system_now_ms();
                writeln!(file, "{}\n{now_ms}", std::process::id())?;
                return Ok(());
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists
                    || is_occupied_windows_lock(&error, lock_path) =>
            {
                if is_stale_lock(lock_path) {
                    remove_if_present(lock_path)?;
                    continue;
                }
                if started.elapsed() >= holder_wait {
                    return Err(StoreError::LockTimeout(lock_path.to_path_buf()));
                }
                std::thread::sleep(retry);
                retry = (retry * 2).min(LOCK_RETRY);
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn is_occupied_windows_lock(error: &std::io::Error, lock_path: &Path) -> bool {
    if !cfg!(windows) || !is_windows_sharing_error(error) {
        return false;
    }
    // A released lock can remain delete-pending while a metadata/scanner handle closes.
    // CREATE_NEW then reports access denied rather than AlreadyExists. As in upstream
    // publishLock/lockNameOccupied, retry only when the name is still occupied; an actual
    // permission failure on an absent name must propagate.
    match std::fs::metadata(lock_path) {
        Ok(_) => true,
        Err(error) => is_windows_sharing_error(&error),
    }
}

pub(crate) fn is_windows_sharing_error(error: &std::io::Error) -> bool {
    cfg!(windows)
        && (error.kind() == std::io::ErrorKind::PermissionDenied
            || matches!(error.raw_os_error(), Some(32 | 33)))
}

// Pinned record-write.ts retries Windows EPERM/EBUSY/EACCES with exponential backoff
// (1,270 ms total, omo#11269). Retry the syscall, not its caller: a committed write must
// never be replayed, and a persistent permission error must retain its original IO error.
pub(crate) const WINDOWS_RENAME_DELAYS_MS: &[u64] = &[10, 20, 40, 80, 160, 320, 640];

pub(crate) fn retry_windows_sharing<T>(
    mut operation: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    with_windows_retry(&mut operation)
}

/// Bounded exponential retry for a Windows sharing refusal (EPERM/EBUSY/EACCES): every refusal
/// waits out its full delay before the next try, so the delays total 1,270 ms over eight tries,
/// like practical writers and graceful-fs, and an ordinary reader/indexer hold clears instead of
/// expiring in 40 ms. Any other platform or error fails at once. The operation is retried, never
/// its caller, so a committed write is never replayed.
pub(crate) fn with_windows_retry<T>(
    operation: &mut impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    retry_with_delays(operation, is_windows_sharing_error, &mut std::thread::sleep)
}

/// [`with_windows_retry`] with the refusal classifier and the delay injected, so the schedule
/// is testable on every platform without sleeping.
fn retry_with_delays<T>(
    operation: &mut impl FnMut() -> std::io::Result<T>,
    is_transient: impl Fn(&std::io::Error) -> bool,
    sleep: &mut impl FnMut(Duration),
) -> std::io::Result<T> {
    for delay in WINDOWS_RENAME_DELAYS_MS {
        match operation() {
            Err(error) if is_transient(&error) => sleep(Duration::from_millis(*delay)),
            result => return result,
        }
    }
    operation()
}

fn is_stale_lock(lock_path: &Path) -> bool {
    match std::fs::metadata(lock_path).and_then(|metadata| metadata.modified()) {
        Ok(modified) => SystemTime::now()
            .duration_since(modified)
            .is_ok_and(|age| age > LOCK_STALE),
        // A lock that vanished between the create attempt and this stat was released.
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

pub(crate) fn remove_if_present(path: &Path) -> Result<(), StoreError> {
    match retry_windows_sharing(|| std::fs::remove_file(path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_persistent_sharing_refusal_waits_out_every_delay_before_the_final_try() {
        let mut attempts = 0;
        let mut slept = Vec::new();
        let result: std::io::Result<()> = retry_with_delays(
            &mut || {
                attempts += 1;
                Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
            },
            |_| true,
            &mut |delay| slept.push(delay),
        );
        assert!(result.is_err());
        assert_eq!(attempts, WINDOWS_RENAME_DELAYS_MS.len() + 1);
        assert_eq!(slept.iter().map(Duration::as_millis).sum::<u128>(), 1_270);
        assert_eq!(slept.last(), Some(&Duration::from_millis(640)));
    }

    #[test]
    fn a_refusal_that_clears_stops_retrying_and_other_errors_fail_at_once() {
        let mut attempts = 0;
        let mut slept = Vec::new();
        let result = retry_with_delays(
            &mut || {
                attempts += 1;
                if attempts < 3 {
                    Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
                } else {
                    Ok(attempts)
                }
            },
            |_| true,
            &mut |delay| slept.push(delay),
        );
        assert_eq!(result.expect("cleared"), 3);
        assert_eq!(
            slept,
            vec![Duration::from_millis(10), Duration::from_millis(20)]
        );

        let mut tries = 0;
        let refused: std::io::Result<()> = retry_with_delays(
            &mut || {
                tries += 1;
                Err(std::io::Error::from(std::io::ErrorKind::NotFound))
            },
            |_| false,
            &mut |_| panic!("a non-transient error never sleeps"),
        );
        assert!(refused.is_err());
        assert_eq!(tries, 1);
    }
}
