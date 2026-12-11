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
                Some(existing) => Arc::clone(existing),
                None => {
                    let created = Arc::new(CloseAttempt {
                        done: Mutex::new(None),
                        changed: std::sync::Condvar::new(),
                    });
                    *slot = Some(Arc::clone(&created));
                    drop(slot);
                    let worker = Arc::clone(&created);
                    let this = Arc::clone(self);
                    std::thread::spawn(move || {
                        let result = this.run_close();
                        {
                            let mut done =
                                worker.done.lock().unwrap_or_else(PoisonError::into_inner);
                            *done = Some(result);
                        }
                        worker.changed.notify_all();
                    });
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
}

fn log_abort_pending(task_id: &str, error: &str) {
    utils::logger::log(
        "senpi-task unresponsive session abort pending",
        Some(&json!({ "taskId": task_id, "error": error })),
    );
}
