//! The sync engine: one cycle for both directions (sync-design §5). Triggers - startup, an
//! advertised head beyond the applied cursor, a 10 s poll while the event stream is down, a local
//! commit after a 2 s debounce - only request a cycle; cycles run one at a time. A cycle resumes
//! any journaled work, receives outside the lock, captures and applies under it, then pushes
//! outside it; a stale base receives first and retries.
//!
//! The engine is single-threaded: `start` and the triggers spawn onto the current
//! `tokio::task::LocalSet`.
//! Upstream: packages/memory-core/src/sync/engine/engine.ts (omo v5.1.101).

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};

use super::apply::{
    CaptureOutcome, advance_with_holds, apply_verified_with_holds, capture_with_holds,
};
use super::engine_deps::EngineDeps;
use super::error::{EngineError, EngineResult};
use super::failure::{SyncFailure, SyncFailureKind, describe_sync_failure, is_failure_shown};
use super::held::{CycleEnd, HeldShown, held_shown, record_held};
use super::journal::{CycleStage, EngineState, SyncJournal};
use super::local_signal::{Generation, Signal};
use super::ports::{Cancel, FreezeOutcome, FreezeReason, RefusalCode, StreamHandlers, Unsubscribe};
use super::push::{PushOutcome, push_withheld, stale_backoff_ms, system_random};
use super::receive::receive;

pub use super::engine_deps::{CrashInjected, EngineFault, INBOUND_POINTS, OUTBOUND_POINTS};

pub const POLL_MS: u64 = 10_000;
pub const LOCAL_DEBOUNCE_MS: u64 = 2_000;
const PUSH_ATTEMPTS: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineStatus {
    Failing {
        failure: SyncFailure,
        since: i64,
        attempts: u64,
    },
    NeverSynced,
    Synced {
        at: i64,
        updated_while_offline: Option<u64>,
    },
    Paused {
        seq: u64,
        code: RefusalCode,
        held: Option<HeldShown>,
    },
    Held {
        at: Option<i64>,
        held: HeldShown,
    },
    /// The service froze pushes for a key rotation this device could not finish (#12280): sync is
    /// blocked, not synced, until a rotation lands.
    Frozen {
        reason: FreezeReason,
        since: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleReport {
    pub applied: usize,
    pub refused: u64,
    pub pushed: bool,
    pub snapshot: Option<u64>,
    pub held: Vec<String>,
    pub waiting: bool,
}

#[derive(Default)]
struct CycleProgress {
    applied: usize,
    refused: u64,
    snapshot: Option<u64>,
    memories: usize,
    holds: CaptureOutcome,
}

#[derive(Clone, PartialEq, Eq)]
enum ShownKey {
    Failure(SyncFailureKind, String),
    Held(Vec<String>, Vec<String>, usize),
}

#[derive(Clone)]
struct Failing {
    failure: SyncFailure,
    since: i64,
    attempts: u64,
}

struct Inner {
    stopped: Cell<bool>,
    failing: RefCell<Option<Failing>>,
    shown: RefCell<Option<Failing>>,
    last_error: RefCell<Option<String>>,
    deps: EngineDeps,
    journal: SyncJournal,
    cycles_run: Cell<u64>,
    loaded: Cell<bool>,
    rerun: Cell<bool>,
    rerun_on_event: Cell<bool>,
    next_ticket: Cell<u64>,
    serving_ticket: Cell<u64>,
    admitted: Cell<usize>,
    cancelled_tickets: RefCell<BTreeSet<u64>>,
    event_head: Cell<u64>,
    applied_mirror: Cell<u64>,
    captured_head: RefCell<Option<String>>,
    next_captured_head: RefCell<Option<String>>,
    offline_gap: Cell<Option<u64>>,
    held_key: RefCell<Option<ShownKey>>,
    next_held_key: RefCell<Option<ShownKey>>,
    /// The open service freeze and when this device first saw it.
    frozen: Cell<Option<(FreezeReason, i64)>>,
    /// Bumped whenever a cycle settles (successfully or not).
    settled: Generation,
    /// Bumped on every successful cycle, carrying its report.
    reports: Generation,
    last_report: RefCell<Option<CycleReport>>,
    unsubscribe: RefCell<Option<Unsubscribe>>,
    cancel_poll: RefCell<Option<Cancel>>,
    cancel_debounce: RefCell<Option<Cancel>>,
}

struct CyclePermit {
    inner: Rc<Inner>,
    ticket: u64,
}

impl Drop for CyclePermit {
    fn drop(&mut self) {
        let mut cancelled = self.inner.cancelled_tickets.borrow_mut();
        if self.ticket == self.inner.serving_ticket.get() {
            let mut next = self.ticket.wrapping_add(1);
            while cancelled.remove(&next) {
                next = next.wrapping_add(1);
            }
            self.inner.serving_ticket.set(next);
        } else {
            cancelled.insert(self.ticket);
        }
        drop(cancelled);
        self.inner.admitted.set(self.inner.admitted.get() - 1);
        self.inner.settled.bump();
    }
}

pub struct SyncEngine {
    inner: Rc<Inner>,
}

impl SyncEngine {
    pub fn new(deps: EngineDeps) -> Self {
        let journal = SyncJournal::new(deps.repo.git_dir());
        Self {
            inner: Rc::new(Inner {
                deps,
                stopped: Cell::new(false),
                failing: RefCell::new(None),
                shown: RefCell::new(None),
                last_error: RefCell::new(None),
                journal,
                cycles_run: Cell::new(0),
                loaded: Cell::new(false),
                rerun: Cell::new(false),
                rerun_on_event: Cell::new(false),
                next_ticket: Cell::new(0),
                serving_ticket: Cell::new(0),
                admitted: Cell::new(0),
                cancelled_tickets: RefCell::new(BTreeSet::new()),
                event_head: Cell::new(0),
                applied_mirror: Cell::new(0),
                captured_head: RefCell::new(None),
                next_captured_head: RefCell::new(None),
                offline_gap: Cell::new(None),
                held_key: RefCell::new(None),
                next_held_key: RefCell::new(None),
                frozen: Cell::new(None),
                settled: Generation::default(),
                reports: Generation::default(),
                last_report: RefCell::new(None),
                unsubscribe: RefCell::new(None),
                cancel_poll: RefCell::new(None),
                cancel_debounce: RefCell::new(None),
            }),
        }
    }

    pub fn journal(&self) -> &SyncJournal {
        &self.inner.journal
    }

    pub fn cycles_run(&self) -> u64 {
        self.inner.cycles_run.get()
    }

    pub fn state(&self) -> EngineResult<EngineState> {
        self.inner.journal.state()
    }

    /// What a UI shows: paused at a refused entry, else the last successful sync.
    pub fn status(&self) -> EngineResult<EngineStatus> {
        if let Some(failing) = self.inner.shown.borrow().as_ref() {
            return Ok(EngineStatus::Failing {
                failure: failing.failure.clone(),
                since: failing.since,
                attempts: failing.attempts,
            });
        }
        let s = self.inner.journal.state()?;
        let limit = self
            .inner
            .deps
            .batch_bytes
            .unwrap_or_else(|| self.inner.deps.sealer.limit_bytes());
        let held = s.held.as_ref().map(|items| held_shown(items, limit));
        if let Some(p) = s.paused {
            return Ok(EngineStatus::Paused {
                seq: p.seq,
                code: p.code,
                held,
            });
        }
        if let Some((reason, since)) = self.inner.frozen.get() {
            return Ok(EngineStatus::Frozen { reason, since });
        }
        if let Some(held) = held {
            return Ok(EngineStatus::Held {
                at: s.last_synced_at,
                held,
            });
        }
        Ok(match s.last_synced_at {
            None => EngineStatus::NeverSynced,
            Some(at) => EngineStatus::Synced {
                at,
                updated_while_offline: s.updated_while_offline,
            },
        })
    }

    pub fn start(&self) {
        self.inner.stopped.set(false);
        let advanced = Rc::downgrade(&self.inner);
        let connected = Rc::downgrade(&self.inner);
        let unsubscribe = self.inner.deps.transport.subscribe(StreamHandlers {
            on_advanced: Rc::new(move |head| {
                if let Some(inner) = advanced.upgrade() {
                    inner.event_head.set(inner.event_head.get().max(head));
                    if head > inner.applied_mirror.get() {
                        Inner::request_event(&inner);
                    }
                }
            }),
            on_connected: Rc::new(move |up| {
                if let Some(inner) = connected.upgrade() {
                    if up {
                        inner.stop_polling();
                    } else {
                        Inner::poll(&inner);
                    }
                }
            }),
        });
        *self.inner.unsubscribe.borrow_mut() = Some(unsubscribe);
        Inner::request(&self.inner);
    }

    /// Stops the triggers and waits for a running cycle to settle.
    pub async fn stop(&self) {
        self.stop_admissions().await;
    }

    /// Stops the engine after attempting one final cycle for unpushed local work.
    pub async fn stop_with_flush(&self) -> EngineResult<()> {
        let requested = self.stop_admissions().await;
        if !requested && !self.inner.local_work_owed()? {
            return Ok(());
        }
        let permit = Inner::reserve(&self.inner);
        let uploaded = match Inner::run_admitted(permit).await {
            Ok(_) => !self.inner.local_work_owed()?,
            Err(_) => false,
        };
        if !uploaded {
            self.inner.deps.log_line(
                "sync: local changes were not uploaded before sync stopped; they upload the next time sync starts on this device",
            );
        }
        Ok(())
    }

    async fn stop_admissions(&self) -> bool {
        let requested = self.inner.cancel_debounce.borrow().is_some() || self.inner.rerun.get();
        self.inner.stopped.set(true);
        self.inner.rerun.set(false);
        self.inner.rerun_on_event.set(false);
        if let Some(unsubscribe) = self.inner.unsubscribe.borrow_mut().take() {
            unsubscribe();
        }
        self.inner.stop_polling();
        if let Some(cancel) = self.inner.cancel_debounce.borrow_mut().take() {
            cancel();
        }
        while self.inner.admitted.get() > 0 {
            let seen = self.inner.settled.current();
            self.inner.settled.changed(seen).await;
        }
        requested
    }

    pub fn notify_local_commit(&self) {
        if self.inner.stopped.get() {
            return;
        }
        if let Some(cancel) = self.inner.cancel_debounce.borrow_mut().take() {
            cancel();
        }
        let weak = Rc::downgrade(&self.inner);
        let cancel = self.inner.deps.clock.after(
            LOCAL_DEBOUNCE_MS,
            Box::new(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.cancel_debounce.borrow_mut().take();
                    Inner::request(&inner);
                }
            }),
        );
        *self.inner.cancel_debounce.borrow_mut() = Some(cancel);
    }

    /// The next successful cycle's report (the running cycle's when one is running).
    pub async fn next_cycle(&self) -> EngineResult<CycleReport> {
        let mut seen = self.inner.reports.current();
        loop {
            self.inner.reports.changed(seen).await;
            seen = self.inner.reports.current();
            if let Some(error) = self.inner.last_error.borrow().as_ref() {
                return Err(EngineError::Other(error.clone()));
            }
            if let Some(report) = self.inner.last_report.borrow().clone() {
                return Ok(report);
            }
        }
    }

    /// Runs one cycle after any running one has settled.
    pub async fn run_cycle(&self) -> EngineResult<CycleReport> {
        if self.inner.stopped.get() {
            return Err(EngineError::Stopped);
        }
        let permit = Inner::reserve(&self.inner);
        Inner::run_admitted(permit).await
    }
}

impl Inner {
    fn reserve(this: &Rc<Self>) -> CyclePermit {
        let ticket = this.next_ticket.get();
        this.next_ticket.set(ticket.wrapping_add(1));
        this.admitted.set(this.admitted.get() + 1);
        CyclePermit {
            inner: Rc::clone(this),
            ticket,
        }
    }

    fn local_work_owed(&self) -> EngineResult<bool> {
        let Some(captured_head) = self.captured_head.borrow().clone() else {
            return Ok(true);
        };
        let pending = self.journal.pending()?;
        if !pending.items.is_empty() || pending.outgoing.is_some() {
            return Ok(true);
        }
        Ok(self
            .deps
            .repo
            .head()
            .map_or(true, |head| head.as_deref() != Some(captured_head.as_str())))
    }

    async fn run_admitted(permit: CyclePermit) -> EngineResult<CycleReport> {
        let this = Rc::clone(&permit.inner);
        while permit.ticket != this.serving_ticket.get() {
            let seen = this.settled.current();
            this.settled.changed(seen).await;
        }
        let before = this.shown_key();
        let outcome = this.cycle().await;
        match &outcome {
            Ok(report) => {
                *this.failing.borrow_mut() = None;
                *this.shown.borrow_mut() = None;
                *this.last_error.borrow_mut() = None;
                *this.last_report.borrow_mut() = Some(report.clone());
                *this.captured_head.borrow_mut() = this.next_captured_head.borrow().clone();
                *this.held_key.borrow_mut() = this.next_held_key.borrow().clone();
            }
            Err(error) => {
                let failure = describe_sync_failure(error);
                let previous = this.failing.borrow().clone();
                let (since, attempts) = previous
                    .filter(|p| p.failure.kind == failure.kind)
                    .map_or((this.deps.clock.now(), 1), |p| (p.since, p.attempts + 1));
                let failing = Failing {
                    failure,
                    since,
                    attempts,
                };
                if is_failure_shown(failing.failure.kind, attempts) {
                    *this.shown.borrow_mut() = Some(failing.clone());
                }
                *this.failing.borrow_mut() = Some(failing);
                *this.last_error.borrow_mut() = Some(error.to_string());
            }
        }
        if before != this.shown_key()
            && let Some(notify) = &this.deps.on_status_change
        {
            notify();
        }
        this.reports.bump();
        let rerun = this.rerun.replace(false);
        let rerun_on_event = this.rerun_on_event.replace(false);
        let requested = rerun
            || (rerun_on_event
                && (outcome.is_err() || this.event_head.get() > this.applied_mirror.get()));
        drop(permit);
        if requested {
            Self::request(&this);
        }
        outcome
    }

    fn shown_key(&self) -> Option<ShownKey> {
        if let Some(failing) = self.shown.borrow().as_ref() {
            return Some(ShownKey::Failure(
                failing.failure.kind,
                failing.failure.action.clone(),
            ));
        }
        self.held_key.borrow().clone()
    }

    fn request(this: &Rc<Self>) {
        Self::request_trigger(this, false);
    }

    fn request_event(this: &Rc<Self>) {
        Self::request_trigger(this, true);
    }

    fn request_trigger(this: &Rc<Self>, event: bool) {
        if this.stopped.get() {
            return;
        }
        if this.admitted.get() > 0 {
            if event {
                this.rerun_on_event.set(true);
            } else {
                this.rerun.set(true);
            }
            return;
        }
        let permit = Self::reserve(this);
        let inner = Rc::clone(this);
        tokio::task::spawn_local(async move {
            if let Err(error) = Self::run_admitted(permit).await {
                inner.deps.log_line(&format!("sync cycle failed: {error}"));
            }
        });
    }

    /// A journal names the device peer it was created under. One from another peer arrived with a
    /// copied repo: its pending ops are that device's to push, so it is retired, never resumed.
    fn claim_journal(&self) -> EngineResult<()> {
        let peer = self.deps.store.peer()?;
        let owner = self.journal.state()?.peer;
        if let Some(owner) = &owner
            && *owner != peer
        {
            self.deps.log_line(&format!(
                "sync: journal belongs to peer {owner}, this device is {peer}; retiring it"
            ));
            self.journal.retire()?;
        }
        if owner.as_deref() != Some(peer.as_str()) {
            self.journal.update_state(|s| s.peer = Some(peer.clone()))?;
        }
        Ok(())
    }

    async fn sleep(&self, ms: u64) {
        let signal = Signal::default();
        let fire = signal.clone();
        // The cancel handle is dropped: a backoff sleep always runs to its end.
        let _cancel = self.deps.clock.after(ms, Box::new(move || fire.fire()));
        signal.wait().await;
    }

    fn poll(this: &Rc<Self>) {
        if this.stopped.get() {
            return;
        }
        this.stop_polling();
        let weak: Weak<Self> = Rc::downgrade(this);
        let cancel = this.deps.clock.after(
            POLL_MS,
            Box::new(move || {
                if let Some(inner) = weak.upgrade() {
                    Self::request(&inner);
                    Self::poll(&inner);
                }
            }),
        );
        *this.cancel_poll.borrow_mut() = Some(cancel);
    }

    fn stop_polling(&self) {
        if let Some(cancel) = self.cancel_poll.borrow_mut().take() {
            cancel();
        }
    }

    async fn inbound(&self, progress: &mut CycleProgress) -> EngineResult<()> {
        let deps = &self.deps;
        let journal = &self.journal;
        let got = receive(deps, journal).await?;
        progress.refused += got.refused;
        progress.snapshot = got.snapshot.or(progress.snapshot);
        let mut done = None;
        let mut holds = None;
        let mut captured_head = None;
        deps.lock.with_lock(&mut || {
            let captured = capture_with_holds(deps, journal, None)?;
            done = Some(apply_verified_with_holds(
                deps,
                journal,
                &captured.blocked_keys(),
            )?);
            holds = Some(captured);
            captured_head = deps.repo.head()?;
            Ok(())
        })?;
        *self.next_captured_head.borrow_mut() = captured_head;
        if let Some(holds) = holds {
            progress.holds = holds;
        }
        if let Some(done) = done {
            progress.applied += done.batches;
            progress.memories += done.memories;
            if let Some(count) = self.offline_gap.get() {
                let updated = u64::try_from(done.memories)
                    .map_err(|_| EngineError::Other("offline count overflow".into()))?;
                self.offline_gap.set(Some(count.saturating_add(updated)));
            }
        }
        Ok(())
    }

    /// Records what a settle found: a freeze keeps the moment it was first seen, anything else ends it.
    fn note_freeze(&self, outcome: FreezeOutcome) {
        let next = match outcome {
            FreezeOutcome::Frozen(reason) => Some((
                reason,
                self.frozen
                    .get()
                    .map_or_else(|| self.deps.clock.now(), |(_, since)| since),
            )),
            _ => None,
        };
        if next != self.frozen.get() {
            self.frozen.set(next);
            if let Some(notify) = &self.deps.on_status_change {
                notify();
            }
        }
    }

    async fn cycle(&self) -> EngineResult<CycleReport> {
        let deps = &self.deps;
        let journal = &self.journal;
        if !self.loaded.get() {
            deps.store.load()?;
            self.claim_journal()?;
            if journal.state()?.last_synced_at.is_some() {
                self.offline_gap.set(Some(0));
            }
            self.loaded.set(true);
        }
        if self.offline_gap.get().is_none()
            && self
                .shown
                .borrow()
                .as_ref()
                .is_some_and(|failure| failure.failure.kind == SyncFailureKind::Offline)
        {
            self.offline_gap.set(Some(0));
        }
        let current = journal.state()?;
        let head = self.event_head.get().max(current.event_head);
        let before = if head == current.event_head {
            current
        } else {
            journal.update_state(|s| s.event_head = head)?
        };
        let mut progress = CycleProgress::default();
        if let Some(resumed) = before.cycle {
            deps.lock.with_lock(&mut || {
                // A cycle resumed at merged re-renders its keys over the working files: capture any
                // edit made since the crash first, so it merges into the doc instead of being
                // overwritten.
                if resumed.stage == CycleStage::Merged {
                    progress.holds = capture_with_holds(deps, journal, Some(&resumed))?;
                }
                advance_with_holds(
                    deps,
                    journal,
                    resumed.clone(),
                    &progress.holds.blocked_keys(),
                )
            })?;
        }
        self.inbound(&mut progress).await?;
        let mut pushed = false;
        let random: Rc<dyn Fn() -> f64> = deps
            .random
            .clone()
            .unwrap_or_else(|| Rc::new(system_random));
        for attempt in 0..PUSH_ATTEMPTS {
            let withheld = progress.holds.blocked_keys();
            let outcome = push_withheld(deps, journal, &withheld).await?;
            if outcome != PushOutcome::Stale {
                pushed = outcome == PushOutcome::Pushed;
                if pushed {
                    self.frozen.set(None);
                }
                break;
            }
            // A push refused `stale_base` asks the session's settler first: while a rotation is
            // pending the device rotates or waits instead of retrying (#12280).
            let settled = match &deps.freeze {
                Some(freeze) => Some(freeze.settle().await),
                None => None,
            };
            if let Some(outcome) = settled {
                self.note_freeze(outcome);
                if matches!(outcome, FreezeOutcome::Frozen(_)) {
                    break;
                }
            }
            if !settled.is_some_and(FreezeOutcome::ended) {
                self.sleep(stale_backoff_ms(attempt, random.as_ref())).await;
            }
            self.inbound(&mut progress).await?;
        }
        let held = record_held(
            deps,
            journal,
            CycleEnd {
                captured: &progress.holds.held,
                refused: progress.refused,
                offline: self.offline_gap.get(),
                memories: progress.memories,
            },
        )?;
        if progress.refused == 0 {
            self.offline_gap.set(None);
        }
        let state = journal.state()?;
        let limit = deps
            .batch_bytes
            .unwrap_or_else(|| deps.sealer.limit_bytes());
        *self.next_held_key.borrow_mut() = state
            .held
            .as_ref()
            .map(|items| ShownKey::Held(items.keys.clone(), items.stuck.clone(), limit));
        self.applied_mirror.set(state.applied);
        self.cycles_run.set(self.cycles_run.get() + 1);
        Ok(CycleReport {
            applied: progress.applied,
            refused: progress.refused,
            pushed,
            snapshot: progress.snapshot,
            held,
            waiting: false,
        })
    }
}

#[cfg(test)]
#[path = "engine_fake_server.rs"]
mod fake_server;

#[cfg(test)]
#[path = "engine_test_support.rs"]
mod test_support;

#[cfg(test)]
#[path = "engine_stop_tests.rs"]
mod stop_tests;

#[cfg(test)]
#[path = "engine_push_shape_tests.rs"]
mod push_shape_tests;

#[cfg(test)]
#[path = "engine_offline_tests.rs"]
mod offline_tests;

#[cfg(test)]
#[path = "engine_oversized_tests.rs"]
mod oversized_tests;
