use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::LockError;
use super::record::{make_record, mark_released, observe, publish, stale};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reclaim {
    Removed,
    Absent,
    Changed,
    Busy,
}

fn guard_path(path: &Path, record: &str) -> PathBuf {
    let digest = format!("{:x}", Sha256::digest(record.as_bytes()));
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".reclaim-{}", &digest[..16]));
    PathBuf::from(name)
}

struct GuardFile {
    path: PathBuf,
    record: String,
    active: bool,
}

impl GuardFile {
    fn release(&mut self) -> Result<(), LockError> {
        self.active = false;
        mark_released(&self.record)?;
        match observe(&self.path)? {
            Some(current) if current.content == self.record => fs::remove_file(&self.path)?,
            None => {}
            Some(_) => return Err(LockError::LeaseLost),
        }
        Ok(())
    }
}

impl Drop for GuardFile {
    fn drop(&mut self) {
        if self.active
            && let Err(error) = self.release()
        {
            eprintln!("credential lock reclaim guard cleanup failed: {error}");
        }
    }
}

/// Runs `action` while holding the guard named after `expected`, the guard every reclaimer of
/// that record takes, so a compare followed by an unlink or rename sees one file. `None` means
/// another holder has the guard.
pub(super) fn with_guard<T>(
    path: &Path,
    expected: &str,
    action: impl FnOnce() -> Result<T, LockError>,
) -> Result<Option<T>, LockError> {
    with_guard_depth(path, expected, 0, action)
}

fn with_guard_depth<T>(
    path: &Path,
    expected: &str,
    depth: u8,
    action: impl FnOnce() -> Result<T, LockError>,
) -> Result<Option<T>, LockError> {
    if depth >= 16 {
        return Err(io::Error::other("credential lock reclaim guard depth exceeded").into());
    }
    let guard = guard_path(path, expected);
    let guard_record = make_record("lock-reclaim", std::process::id())?;
    if !publish(&guard, &guard_record)? {
        if let Some(observed) = observe(&guard)?
            && stale(&observed)?
        {
            reclaim_depth(&guard, &observed.content, depth + 1)?;
        }
        return Ok(None);
    }
    let mut guard = GuardFile {
        path: guard,
        record: guard_record,
        active: true,
    };
    let result = action();
    let cleanup = guard.release();
    match (result, cleanup) {
        (Ok(value), Ok(())) => Ok(Some(value)),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(operation), Err(cleanup)) => Err(LockError::Combined {
            operation: Box::new(operation),
            cleanup: Box::new(cleanup),
        }),
    }
}

/// Removes the lock only if it still holds exactly `expected` and that record is stale.
pub(super) fn reclaim(path: &Path, expected: &str) -> Result<Reclaim, LockError> {
    reclaim_depth(path, expected, 0)
}

fn reclaim_depth(path: &Path, expected: &str, depth: u8) -> Result<Reclaim, LockError> {
    let outcome = with_guard_depth(path, expected, depth, || {
        let Some(current) = observe(path)? else {
            return Ok(Reclaim::Absent);
        };
        if current.content != expected || !stale(&current)? {
            return Ok(Reclaim::Changed);
        }
        match fs::remove_file(path) {
            Ok(()) => Ok(Reclaim::Removed),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Reclaim::Absent),
            Err(error) => Err(error.into()),
        }
    })?;
    Ok(outcome.unwrap_or(Reclaim::Busy))
}

pub(super) fn reap(path: &Path) -> Result<Reclaim, LockError> {
    match observe(path)? {
        None => Ok(Reclaim::Absent),
        Some(record) if stale(&record)? => reclaim(path, &record.content),
        Some(_) => Ok(Reclaim::Changed),
    }
}
