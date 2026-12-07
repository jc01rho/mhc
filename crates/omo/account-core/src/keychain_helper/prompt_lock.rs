//! omo packages/account-core/src/keychain-helper/prompt-lock.ts: R4 (design 3.6), the machine-wide
//! prompt lock around `approve`, taken with zero wait.
//!
//! `None` means another process is already showing the one dialog, so this caller must not open a
//! second. A pending `approve` keeps holding it; a holder that died leaves a record that is stale at
//! once and is reaped by the next taker.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use team_core::team_state_store::lock_publish::publish_lock_record;
use team_core::team_state_store::lock_reclaim::{LockReclaimDeps, remove_lock_record_if_unchanged};
use team_core::team_state_store::lock_record::{build_lock_record, mark_lock_record_released};
use team_core::team_state_store::locks::{LockReclaimOutcome, reap_stale_lock_with_threshold};

use super::process_state::keychain_process_state;

/// The owner tag of a prompt-lock record.
const PROMPT_LOCK_OWNER: &str = "keychain-prompt";
/// Upstream passes `Number.POSITIVE_INFINITY`: a record is moved aside only when its owner is gone.
const NEVER_STALE_MS: i64 = i64::MAX;

/// The release's unlink, replaceable in tests.
pub type RecordRemover = Arc<dyn Fn(&Path, &str) + Send + Sync>;

/// Test seams: `before_publish` runs between this caller's reservation and its publish (holding one
/// copy there makes a race deterministic); `remove_record` replaces the release's unlink, so a test
/// can observe what holds while it runs.
#[derive(Clone, Default)]
pub struct PromptLockHooks {
    pub before_publish: Option<Arc<dyn Fn() + Send + Sync>>,
    pub remove_record: Option<RecordRemover>,
}

impl PromptLockHooks {
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }
}

/// The held prompt lock: released when it drops.
pub struct PromptLockGuard {
    path: PathBuf,
    record: String,
    remove_record: Option<RecordRemover>,
}

impl PromptLockGuard {
    /// The record this holder published.
    #[must_use]
    pub fn record(&self) -> &str {
        &self.record
    }
}

impl Drop for PromptLockGuard {
    fn drop(&mut self) {
        mark_lock_record_released(&self.record);
        match &self.remove_record {
            Some(remove) => remove(&self.path, &self.record),
            None => {
                let _ = remove_lock_record_if_unchanged(
                    &self.path,
                    &self.record,
                    NEVER_STALE_MS,
                    &LockReclaimDeps::default(),
                );
            }
        }
        keychain_process_state()
            .held_prompt_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.path.to_string_lossy().into_owned());
    }
}

fn reserve(path: &Path) -> bool {
    keychain_process_state()
        .held_prompt_locks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(path.to_string_lossy().into_owned())
}

fn release_reservation(path: &Path) {
    keychain_process_state()
        .held_prompt_locks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&path.to_string_lossy().into_owned());
}

/// Takes the machine-wide prompt lock at `path` with zero wait, or answers `None` when another
/// caller already holds it.
///
/// Every copy in this process shares the held set. Checking and reserving it with no yield in
/// between means two copies can never both proceed. A record on disk carrying this pid that is NOT
/// in the set is therefore no live holder here (a recycled pid's leftover, or a release whose unlink
/// failed), and the reaper removes it as stale.
pub fn prompt_lock_at(path: &Path, hooks: &PromptLockHooks) -> Option<PromptLockGuard> {
    if !reserve(path) {
        return None;
    }
    let acquired = acquire(path, hooks);
    if acquired.is_none() {
        release_reservation(path);
    }
    acquired.map(|record| PromptLockGuard {
        path: path.to_path_buf(),
        record,
        remove_record: hooks.remove_record.clone(),
    })
}

fn acquire(path: &Path, hooks: &PromptLockHooks) -> Option<String> {
    let directory = path.parent()?;
    std::fs::create_dir_all(directory).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700));
    }
    if let Some(before_publish) = &hooks.before_publish {
        before_publish();
    }
    for _attempt in 0..2 {
        let record = build_lock_record(PROMPT_LOCK_OWNER);
        if publish_lock_record(path, &record).is_ok_and(|published| published) {
            return Some(record);
        }
        if reap_stale_lock_with_threshold(path, NEVER_STALE_MS).ok()? != LockReclaimOutcome::Removed
        {
            return None;
        }
    }
    None
}
