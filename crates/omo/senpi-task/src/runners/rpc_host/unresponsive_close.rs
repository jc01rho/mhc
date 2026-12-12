//! `runners/rpc-host/unresponsive-close.ts`: reacquire only this session to close it; never
//! resume a turn or signal its shared host.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

use super::handle_port::{HostSessionIdentity, HostSessionPort};
use super::session_wire::host_session_unresponsive_error;
use crate::host::HostError;

/// The abort before the confirmed close waits at most this long (`min(closeGrace, 2 s)`).
const ABORT_BOUND: Duration = Duration::from_millis(2_000);

/// The reattach seam: reopen ONLY this session; `Ok(None)` when the host refused it.
pub type UnresponsiveReattach = Arc<
    dyn Fn(
            &HostSessionIdentity,
        )
            -> Result<Option<(Arc<dyn HostSessionPort>, HostSessionIdentity, bool)>, HostError>
        + Send
        + Sync,
>;

pub struct UnresponsiveCloseInput {
    pub task_id: String,
    pub close_grace: Duration,
    pub reattach: Option<UnresponsiveReattach>,
    pub port: Arc<dyn Fn() -> Arc<dyn HostSessionPort> + Send + Sync>,
    pub session: Arc<dyn Fn() -> HostSessionIdentity + Send + Sync>,
    pub stopped: Arc<dyn Fn() -> bool + Send + Sync>,
    pub adopt: Arc<dyn Fn(Arc<dyn HostSessionPort>, HostSessionIdentity) + Send + Sync>,
}

/// The probe answered that the original live session is gone (`unknown_session`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnresponsiveProbe {
    State(Value),
    Missing,
}

pub struct UnresponsiveClose {
    inner: Arc<UnresponsiveCloseInner>,
}

struct UnresponsiveCloseInner {
    input: UnresponsiveCloseInput,
    disconnected: AtomicBool,
    reopened: AtomicBool,
    reconnecting: Mutex<()>,
    closing: Mutex<Option<Arc<CloseAttempt>>>,
    stop_requested: AtomicBool,
}

/// One outstanding close attempt (#11347): concurrent callers join it instead of piling new
/// close probes onto a stalled host; `done` carries the attempt's result to every joiner.
struct CloseAttempt {
    done: Mutex<Option<Result<(), HostError>>>,
    changed: std::sync::Condvar,
    /// Callers that joined this attempt after it started (they share its result).
    joined: Mutex<usize>,
    joined_changed: std::sync::Condvar,
}

impl CloseAttempt {
    fn new() -> Self {
        Self {
            done: Mutex::new(None),
            changed: std::sync::Condvar::new(),
            joined: Mutex::new(0),
            joined_changed: std::sync::Condvar::new(),
        }
    }

    fn settle(&self, result: Result<(), HostError>) {
        *self.done.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        self.changed.notify_all();
    }

    fn mark_joined(&self) {
        *self.joined.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.joined_changed.notify_all();
    }
}

pub fn create_unresponsive_close(input: UnresponsiveCloseInput) -> UnresponsiveClose {
    UnresponsiveClose {
        inner: Arc::new(UnresponsiveCloseInner {
            input,
            disconnected: AtomicBool::new(false),
            reopened: AtomicBool::new(false),
            reconnecting: Mutex::new(()),
            closing: Mutex::new(None),
            stop_requested: AtomicBool::new(false),
        }),
    }
}

fn detached(operation: &str) -> HostError {
    HostError {
        message: format!("the host session holds no connection ({operation})"),
    }
}

fn close_port(port: &dyn HostSessionPort) -> Result<(), HostError> {
    port.close_confirmed()
        .unwrap_or_else(|| Err(host_session_unresponsive_error()))
}

impl UnresponsiveCloseInner {
    pub fn stop(&self) {
        self.stop_requested.store(true, Ordering::Release);
    }

    pub fn transport_lost(&self) {
        self.disconnected.store(true, Ordering::Release);
    }

    fn stopped(&self) -> bool {
        self.stop_requested.load(Ordering::Acquire) || (self.input.stopped)()
    }

    fn connect(&self) -> Result<(), HostError> {
        let _single = self
            .reconnecting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !self.disconnected.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(reattach) = &self.input.reattach else {
            return Err(detached("close_session"));
        };
        let Some((port, session, attached)) = reattach(&(self.input.session)())? else {
            return Err(detached("close_session"));
        };
        if (self.input.stopped)() {
            return port.detach();
        }
        (self.input.adopt)(port, session);
        self.reopened.store(!attached, Ordering::Release);
        self.disconnected.store(false, Ordering::Release);
        Ok(())
    }

    /// The heartbeat probe while not running: reconnect first; a reopened transcript is closed and
    /// reported missing, never re-prompted.
    pub fn probe(&self) -> Result<UnresponsiveProbe, HostError> {
        self.connect()?;
        let port = (self.input.port)();
        if self.reopened.load(Ordering::Acquire) {
            close_port(port.as_ref())?;
            return Ok(UnresponsiveProbe::Missing);
        }
        port.get_state().map(UnresponsiveProbe::State)
    }

    /// The terminal-pending close: a bounded abort, then the confirmed close. One attempt at a
    /// time per handle (#11347): a caller that arrives while an attempt is in flight joins it
    /// and shares its result; a settled failure clears the slot for the next tick.
    fn close_shared(self: &Arc<Self>) -> Result<(), HostError> {
        let attempt = {
            let mut slot = self.closing.lock().unwrap_or_else(PoisonError::into_inner);
            match slot.as_ref() {
                Some(existing) => {
                    // Joined under the slot lock: from here this caller holds the attempt and
                    // will receive exactly its result, whenever it settles.
                    existing.mark_joined();
                    Arc::clone(existing)
                }
                None => {
                    let created = Arc::new(CloseAttempt::new());
                    *slot = Some(Arc::clone(&created));
                    drop(slot);
                    let worker = Arc::clone(&created);
                    let this = Arc::clone(self);
                    // Every exit of the attempt settles it: a panicking close and a worker that
                    // could not start both answer `Err`, so no joiner waits forever and the
                    // settled slot is cleared for the next tick.
                    let spawned = std::thread::Builder::new()
                        .name("senpi-unresponsive-close".into())
                        .spawn(move || {
                            let result =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    this.run_close()
                                }))
                                .unwrap_or_else(|_| {
                                    Err(HostError {
                                        message: "the unresponsive session close panicked".into(),
                                    })
                                });
                            worker.settle(result);
                        });
                    if let Err(error) = spawned {
                        created.settle(Err(HostError {
                            message: format!(
                                "the unresponsive session close could not start: {error}"
                            ),
                        }));
                    }
                    created
                }
            }
        };
        let mut done = attempt.done.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(result) = done.as_ref() {
                let result = result.clone();
                drop(done);
                let mut slot = self.closing.lock().unwrap_or_else(PoisonError::into_inner);
                if slot
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &attempt))
                {
                    *slot = None;
                }
                return result;
            }
            done = attempt
                .changed
                .wait(done)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Waits until `joiners` callers have joined the in-flight attempt (tests only): a test
    /// releases a blocked attempt only once a second caller has provably joined it.
    #[cfg(test)]
    fn wait_for_joiners(&self, joiners: usize, within: Duration) -> bool {
        let attempt = self
            .closing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(attempt) = attempt else {
            return false;
        };
        let joined = attempt
            .joined
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (_joined, wait) = attempt
            .joined_changed
            .wait_timeout_while(joined, within, |count| *count < joiners)
            .unwrap_or_else(PoisonError::into_inner);
        !wait.timed_out()
    }

    fn run_close(&self) -> Result<(), HostError> {
        self.connect()?;
        if self.stopped() {
            return Ok(());
        }
        let port = (self.input.port)();
        let bound = self.input.close_grace.min(ABORT_BOUND);
        let (sent_tx, sent_rx) = std::sync::mpsc::channel();
        let abort_port = Arc::clone(&port);
        std::thread::spawn(move || {
            let _ = sent_tx.send(abort_port.send(json!({ "type": "abort" })));
        });
        match sent_rx.recv_timeout(bound) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => log_abort_pending(&self.input.task_id, &error.message),
            Err(_) => log_abort_pending(&self.input.task_id, "abort was not acknowledged in time"),
        }
        if self.stopped() {
            return Ok(());
        }
        // Parent shutdown's best-effort helper swallows this failure. Liveness cannot.
        close_port(port.as_ref())
    }
}

impl UnresponsiveClose {
    pub fn stop(&self) {
        self.inner.stop();
    }

    pub fn transport_lost(&self) {
        self.inner.transport_lost();
    }

    pub fn probe(&self) -> Result<UnresponsiveProbe, HostError> {
        self.inner.probe()
    }

    pub fn close(&self) -> Result<(), HostError> {
        self.inner.close_shared()
    }

    /// See [`UnresponsiveCloseInner::wait_for_joiners`] (tests only).
    #[cfg(test)]
    pub(crate) fn wait_for_joiners_for_tests(&self, joiners: usize, within: Duration) -> bool {
        self.inner.wait_for_joiners(joiners, within)
    }
}

fn log_abort_pending(task_id: &str, error: &str) {
    utils::logger::log(
        "senpi-task unresponsive session abort pending",
        Some(&json!({ "taskId": task_id, "error": error })),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first port lookup blocks until released and every lookup panics, so the first close
    /// attempt is held in flight while a second caller joins it.
    fn blocking_panicking_close(
        lookups: Arc<std::sync::atomic::AtomicUsize>,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) -> UnresponsiveClose {
        let entered = Mutex::new(entered);
        let release = Mutex::new(release);
        create_unresponsive_close(UnresponsiveCloseInput {
            task_id: "st_00000001".into(),
            close_grace: Duration::from_millis(10),
            reattach: None,
            port: Arc::new(move || -> Arc<dyn HostSessionPort> {
                if lookups.fetch_add(1, Ordering::SeqCst) == 0 {
                    entered
                        .lock()
                        .expect("entered")
                        .send(())
                        .expect("entered listener");
                    release
                        .lock()
                        .expect("release")
                        .recv_timeout(Duration::from_secs(5))
                        .expect("release signal");
                }
                panic!("port unavailable")
            }),
            session: Arc::new(|| HostSessionIdentity {
                routing_id: String::new(),
                session_path: String::new(),
                instance_id: String::new(),
            }),
            stopped: Arc::new(|| false),
            adopt: Arc::new(|_, _| {}),
        })
    }

    #[test]
    fn a_panicking_close_settles_every_joiner_and_frees_the_slot() {
        let lookups = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let close = Arc::new(blocking_panicking_close(
            Arc::clone(&lookups),
            entered_tx,
            release_rx,
        ));
        let first = {
            let close = Arc::clone(&close);
            std::thread::spawn(move || close.close())
        };
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the first attempt reached the port");
        let second = {
            let close = Arc::clone(&close);
            std::thread::spawn(move || close.close())
        };
        assert!(
            close.wait_for_joiners_for_tests(1, Duration::from_secs(5)),
            "the second caller joined the in-flight attempt"
        );
        release_tx.send(()).expect("release the attempt");
        let first = first
            .join()
            .expect("first caller")
            .expect_err("a panicking close answers Err");
        let second = second
            .join()
            .expect("joining caller")
            .expect_err("the joiner shares that Err");
        assert!(first.message.contains("panicked"), "{}", first.message);
        assert_eq!(
            second, first,
            "every joiner receives the same settled result"
        );
        assert_eq!(
            lookups.load(Ordering::SeqCst),
            1,
            "one attempt for both callers"
        );
        // The settled slot is free: a later caller starts (and settles) a new attempt.
        assert!(close.close().is_err());
        assert_eq!(lookups.load(Ordering::SeqCst), 2);
    }
}
