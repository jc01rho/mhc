//! omo packages/account-core/src/keychain-helper/approval-cache.ts: the cached `approve` answer of
//! this process (design 3.2 step 3; addendum rows 12, 13, 22, 23).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How far a write's `mdat` may sit ahead of this process's clock before `after_own_write` stops waiting for the
/// second to pass. A stamp past this is not a clock this code can reason about, so the entry is dropped instead.
const MAX_WRITE_SKEW_SECONDS: f64 = 5.0;

/// The two item attributes a cached answer is valid against. Both are **Unix epoch seconds**, the clock
/// `SystemApprovalClock` uses; a helper reporting CFAbsoluteTime instead would make the same-second write defence
/// below always true and silently disable it, so the helper-access layer must normalise before filling these in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemAttributes {
    pub cdat: f64,
    pub mdat: f64,
}

/// A cached answer: the item it read, that item's attributes, and when the read started.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalEntry {
    /// The item this answer was read from. Upstream keys the cache on attributes alone, which cannot tell two items
    /// created and modified in the same second apart, so this port also requires the name to match.
    pub item: String,
    pub value: String,
    pub cdat: f64,
    pub mdat: f64,
    pub read_started_at: f64,
}

/// What one `approve` answered.
#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalAnswer {
    Approved {
        value: String,
        attributes: ItemAttributes,
    },
    Denied,
    Missing,
}

/// The two clock reads the cache needs, injected in tests.
pub trait ApprovalClock: Send + Sync {
    fn now_seconds(&self) -> f64;
    fn sleep_ms(&self, ms: u64);
}

/// `Date.now() / 1_000` and `setTimeout`.
pub struct SystemClock;

impl ApprovalClock for SystemClock {
    fn now_seconds(&self) -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_secs_f64())
    }

    fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// A cached `approve` answer serves a read only while `<A>` is exactly the item that answer read:
/// equal `cdat` and `mdat`, and `floor(mdat) < floor(readStartedAt)` so any write after the approval
/// read started (which lands in that second or later) invalidates it. A clock that went backwards
/// since then drops the entry (design 3.5).
#[must_use]
pub fn is_entry_valid(entry: &ApprovalEntry, current: &ItemAttributes, now_seconds: f64) -> bool {
    if now_seconds < entry.read_started_at {
        return false;
    }
    current.cdat == entry.cdat
        && current.mdat == entry.mdat
        && current.mdat.floor() < entry.read_started_at.floor()
}

struct ApprovalCacheInner {
    clock: Box<dyn ApprovalClock>,
    entry: Mutex<Option<ApprovalEntry>>,
    denied_for_background: AtomicBool,
    /// The `approve` gate: a second caller waits for the running one instead of opening a second
    /// dialog. Upstream's pending `Promise` is this lock's holder.
    approving: Mutex<()>,
}

/// One cache per process: the validated answer, the one in-flight `approve` every caller attaches
/// to, and a remembered "Deny" that only background paths honor. Cheap to clone: every clone is the
/// same cache.
#[derive(Clone)]
pub struct ApprovalCache {
    inner: Arc<ApprovalCacheInner>,
}

impl ApprovalCache {
    /// The cached value, while it is still the item that was approved.
    pub fn consume(&self, item: &str, current: &ItemAttributes) -> Option<String> {
        let mut entry = self
            .inner
            .entry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let held = entry.as_ref()?;
        if held.item != item || !is_entry_valid(held, current, self.inner.clock.now_seconds()) {
            *entry = None;
            return None;
        }
        Some(held.value.clone())
    }

    #[must_use]
    pub fn denied_for_background(&self) -> bool {
        self.inner.denied_for_background.load(Ordering::SeqCst)
    }

    /// Runs `approve` at most once at a time per process: the `approving` guard is held across `run`, so a later
    /// caller of a different item waits for that dialog to finish and then runs its own instead of being handed the
    /// first item's answer. A late answer still fills the cache after a caller's bounded wait expired (3.2 step 4).
    pub fn approve<F, E>(&self, item: &str, run: F) -> Result<ApprovalAnswer, E>
    where
        F: FnOnce() -> Result<ApprovalAnswer, E>,
    {
        let _running = self
            .inner
            .approving
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let read_started_at = self.inner.clock.now_seconds();
        let answer = run()?;
        // The entry is labelled with the item this call asked about, and the guard above makes that the item `run`
        // read: no other caller can reach the store below while the guard is held, so a waiting caller cannot publish
        // its own name over an answer it did not receive.
        match &answer {
            ApprovalAnswer::Approved { value, attributes } => {
                *self
                    .inner
                    .entry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ApprovalEntry {
                    item: item.to_owned(),
                    value: value.clone(),
                    cdat: attributes.cdat,
                    mdat: attributes.mdat,
                    read_started_at,
                });
                self.inner
                    .denied_for_background
                    .store(false, Ordering::SeqCst);
            }
            ApprovalAnswer::Denied => self
                .inner
                .denied_for_background
                .store(true, Ordering::SeqCst),
            ApprovalAnswer::Missing => {}
        }
        Ok(answer)
    }

    /// After this process wrote a non-owned item under the session lock, keep serving it: take the
    /// written value, wait until the clock has left the write's second, then re-stamp from a fresh
    /// attribute read. Any later foreign write lands in a later second and fails validation.
    pub fn after_own_write<F>(&self, item: &str, value: &str, mut read_attributes: F)
    where
        F: FnMut() -> Option<ItemAttributes>,
    {
        let lock_entry = || {
            let mut entry = self
                .inner
                .entry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *entry)
        };
        if lock_entry().is_none() {
            return;
        }
        let Some(written) = read_attributes() else {
            return;
        };
        while self.inner.clock.now_seconds().floor() <= written.mdat.floor() {
            let remaining_ms =
                (written.mdat.floor() + 1.0 - self.inner.clock.now_seconds()) * 1_000.0;
            // The ceiling bounds the whole wait, not one sleep, and passing it drops the entry. A stamp far in the
            // future (clock skew, a bad attribute) would otherwise hold the session lock for that whole span.
            if remaining_ms > MAX_WRITE_SKEW_SECONDS * 1_000.0 {
                self.drop_entry();
                return;
            }
            let waiting = remaining_ms.ceil().max(1.0);
            let wait = if waiting.is_finite() && waiting > 0.0 {
                u64::try_from(waiting as i64).unwrap_or(1)
            } else {
                1
            };
            self.inner.clock.sleep_ms(wait);
        }
        let read_started_at = self.inner.clock.now_seconds();
        *self
            .inner
            .entry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            read_attributes().map(|fresh| ApprovalEntry {
                item: item.to_owned(),
                value: value.to_string(),
                cdat: fresh.cdat,
                mdat: fresh.mdat,
                read_started_at,
            });
    }

    pub fn drop_entry(&self) {
        *self
            .inner
            .entry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// A cache with the system clock.
#[must_use]
pub fn create_approval_cache() -> ApprovalCache {
    create_approval_cache_with(Box::new(SystemClock))
}

/// A cache whose clock a test controls.
#[must_use]
pub fn create_approval_cache_with(clock: Box<dyn ApprovalClock>) -> ApprovalCache {
    ApprovalCache {
        inner: Arc::new(ApprovalCacheInner {
            clock,
            entry: Mutex::new(None),
            denied_for_background: AtomicBool::new(false),
            approving: Mutex::new(()),
        }),
    }
}
