//! omo `packages/account-core/src/keychain-helper/approval-cache.ts`.

use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::watch;

/// The item's creation and modification times as the helper reports them: **Unix epoch seconds**, the same clock as
/// `SystemApprovalClock`. A helper that reports CFAbsoluteTime instead would make `is_entry_valid`'s
/// `floor(mdat) < floor(read_started_at)` test always true and silently drop the same-second write defence, so the
/// helper-access layer must normalise before filling this in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemAttributes {
    pub cdat: f64,
    pub mdat: f64,
}

#[derive(Clone, PartialEq)]
pub struct ApprovalEntry {
    /// The item this answer was read from. The source keys its cache on attributes alone, which cannot tell two items
    /// created and modified in the same second apart, so this port also requires the name to match.
    pub item: String,
    pub value: String,
    pub attributes: ItemAttributes,
    pub read_started_at: f64,
}

impl fmt::Debug for ApprovalEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalEntry")
            .field("item", &self.item)
            .field("value", &"[REDACTED]")
            .field("attributes", &self.attributes)
            .field("read_started_at", &self.read_started_at)
            .finish()
    }
}

#[derive(Clone, PartialEq)]
pub enum ApprovalAnswer {
    Approved {
        value: String,
        attributes: ItemAttributes,
    },
    Denied,
    Missing,
}

impl fmt::Debug for ApprovalAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Approved { attributes, .. } => f
                .debug_struct("Approved")
                .field("value", &"[REDACTED]")
                .field("attributes", attributes)
                .finish(),
            Self::Denied => f.write_str("Denied"),
            Self::Missing => f.write_str("Missing"),
        }
    }
}

pub type ClockSleep<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// How far a write's `mdat` may sit ahead of this process's clock before `after_own_write` stops waiting for the
/// second to pass. A stamp past this is not a clock this code can reason about, so the entry is dropped instead.
const MAX_WRITE_SKEW_SECONDS: f64 = 5.0;

pub trait ApprovalClock: Send + Sync {
    fn now_seconds(&self) -> f64;
    fn sleep(&self, duration: Duration) -> ClockSleep<'_>;
}

pub struct SystemApprovalClock;

impl ApprovalClock for SystemApprovalClock {
    fn now_seconds(&self) -> f64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_secs_f64(),
            Err(error) => -error.duration().as_secs_f64(),
        }
    }

    fn sleep(&self, duration: Duration) -> ClockSleep<'_> {
        Box::pin(tokio::time::sleep(duration))
    }
}

pub fn is_entry_valid(entry: &ApprovalEntry, current: ItemAttributes, now_seconds: f64) -> bool {
    now_seconds >= entry.read_started_at
        && current.cdat == entry.attributes.cdat
        && current.mdat == entry.attributes.mdat
        && current.mdat.floor() < entry.read_started_at.floor()
}

pub type ApprovalError = Arc<dyn Error + Send + Sync>;
pub type ApprovalResult = Result<ApprovalAnswer, ApprovalError>;

#[derive(Clone)]
pub struct ApprovalFlight {
    receiver: watch::Receiver<Option<ApprovalResult>>,
}

impl ApprovalFlight {
    pub async fn wait(mut self) -> ApprovalResult {
        let guard = self
            .receiver
            .wait_for(Option::is_some)
            .await
            .map_err(|error| Arc::new(error) as ApprovalError)?;
        let result = (*guard).clone();
        match result {
            Some(result) => result,
            None => Err(Arc::new(std::io::Error::other(
                "approval completed without an answer",
            ))),
        }
    }
}

#[derive(Default)]
struct CacheState {
    entry: Option<ApprovalEntry>,
    denied_for_background: bool,
    pending: Option<watch::Receiver<Option<ApprovalResult>>>,
}

impl CacheState {
    /// The in-flight approval, if one is still able to answer.    ///
    /// The sender lives in the task that runs the approval, so a runtime that shut down in the middle of one drops
    /// that task and closes the channel. A closed flight is discarded here: a process-level cache that kept it would
    /// make every later `approve` wait on an answer that can never arrive.
    fn live_pending(&mut self) -> Option<watch::Receiver<Option<ApprovalResult>>> {
        let receiver = self.pending.as_mut()?;
        if receiver.has_changed().is_err() {
            self.pending = None;
            return None;
        }
        self.pending.clone()
    }
}

pub struct ApprovalCache {
    state: Mutex<CacheState>,
    clock: Arc<dyn ApprovalClock>,
}

impl Default for ApprovalCache {
    fn default() -> Self {
        Self::new(Arc::new(SystemApprovalClock))
    }
}

impl ApprovalCache {
    pub fn new(clock: Arc<dyn ApprovalClock>) -> Self {
        Self {
            state: Mutex::new(CacheState::default()),
            clock,
        }
    }

    pub fn consume(&self, item: &str, current: ItemAttributes) -> Option<String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = state.entry.as_ref()?;
        if entry.item != item || !is_entry_valid(entry, current, self.clock.now_seconds()) {
            state.entry = None;
            return None;
        }
        Some(entry.value.clone())
    }

    pub fn denied_for_background(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .denied_for_background
    }

    pub fn in_flight(&self) -> Option<ApprovalFlight> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .live_pending()
            .map(|receiver| ApprovalFlight { receiver })
    }

    /// Runs an approval, one at a time per process, and caches an approved answer.
    ///
    /// Must be called inside a Tokio runtime: the approval runs as a spawned task so a panic in it becomes a
    /// `JoinError` answer instead of taking down the coordinator. `after_own_write` needs the runtime too, for its
    /// clock sleep.
    pub fn approve<F, Fut>(self: &Arc<Self>, item: String, run: F) -> ApprovalFlight
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = ApprovalResult> + Send + 'static,
    {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(receiver) = state.live_pending() {
            return ApprovalFlight { receiver };
        }
        let read_started_at = self.clock.now_seconds();
        let (sender, receiver) = watch::channel(None);
        state.pending = Some(receiver.clone());
        let cache = Arc::clone(self);
        tokio::spawn(async move {
            // The approval runs as its own task so a panic in it becomes a `JoinError` the cache can answer with,
            // instead of taking down the coordinator that publishes the answer and clears `pending`.
            let approved_item = item;
            let attempt = tokio::spawn(async move {
                let approval = run();
                approval.await
            });
            let answer: ApprovalResult = match attempt.await {
                Ok(answer) => answer,
                Err(error) => Err(Arc::new(error)),
            };
            {
                let mut state = cache
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match &answer {
                    Ok(ApprovalAnswer::Approved { value, attributes }) => {
                        state.entry = Some(ApprovalEntry {
                            item: approved_item.clone(),
                            value: value.clone(),
                            attributes: *attributes,
                            read_started_at,
                        });
                        state.denied_for_background = false;
                    }
                    Ok(ApprovalAnswer::Denied) => state.denied_for_background = true,
                    Ok(ApprovalAnswer::Missing) | Err(_) => {}
                }
                state.pending = None;
            }
            drop(sender.send_replace(Some(answer)));
        });
        ApprovalFlight { receiver }
    }

    /// The caller holds the session lock until the write's second has passed and attributes
    /// have been read again.
    pub async fn after_own_write<F, Fut, E>(
        &self,
        item: String,
        value: String,
        mut read_attributes: F,
    ) -> Result<(), E>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<Option<ItemAttributes>, E>>,
    {
        if self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry
            .is_none()
        {
            return Ok(());
        }
        // Waiting out the write's own second here is what keeps `is_entry_valid` from discarding this entry right
        // away: it requires `floor(mdat) < floor(read_started_at)`, and the stamp below is taken only after this loop
        // has seen a later second than the write.
        let Some(written) = read_attributes().await? else {
            self.discard();
            return Ok(());
        };
        loop {
            let now = self.clock.now_seconds();
            if now.floor() > written.mdat.floor() {
                break;
            }
            // A stamp far in the future (clock skew, a bad attribute) would otherwise hold the session lock for that
            // whole span. Past the ceiling the cache is dropped instead: it cannot be proven fresh, and refusing to
            // serve it is always safe.
            if written.mdat - now > MAX_WRITE_SKEW_SECONDS {
                self.discard();
                return Ok(());
            }
            let millis = ((written.mdat.floor() + 1.0 - now) * 1_000.0)
                .ceil()
                .clamp(1.0, 60_000.0);
            self.clock
                .sleep(Duration::from_secs_f64(millis / 1_000.0))
                .await;
        }
        let read_started_at = self.clock.now_seconds();
        let fresh = read_attributes().await?;
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry = fresh.map(|attributes| ApprovalEntry {
            item,
            value,
            attributes,
            read_started_at,
        });
        Ok(())
    }

    pub fn discard(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry = None;
    }
}

pub fn process_approval_cache() -> Arc<ApprovalCache> {
    Arc::clone(&super::process_state::keychain_process_state().approval_cache)
}
