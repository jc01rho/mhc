//! Ports `rpc-host/handle-liveness.test.ts` against an explicit clock.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::*;
use crate::state::host_liveness::HostLivenessStatus;

#[derive(Default)]
struct StalledPort {
    sent: Mutex<Vec<Value>>,
    /// `None`: every state probe is refused (stalled); `Some`: it answers.
    state: Mutex<Option<Value>>,
    missing: Mutex<bool>,
    closes: Mutex<usize>,
    close_failures: Mutex<usize>,
    probes: Mutex<usize>,
    probe_release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    probe_entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    outcome_release: std::sync::Condvar,
    outcome_entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    detaches: Mutex<usize>,
    lost: Mutex<Vec<String>>,
}

impl HostSessionPort for StalledPort {
    fn send(&self, command: Value) -> Result<(), HostError> {
        self.sent.lock().expect("sent").push(command);
        Ok(())
    }
    fn get_state(&self) -> Result<Value, HostError> {
        *self.probes.lock().expect("probes") += 1;
        let release = self.probe_release.lock().expect("probe release").take();
        if let Some(release) = release {
            if let Some(entered) = self.probe_entered.lock().expect("probe entered").take() {
                entered.send(()).expect("probe listener");
            }
            release
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("probe release signal");
        }
        if *self.missing.lock().expect("missing") {
            return Err(HostError {
                message: "unknown_session".into(),
            });
        }
        self.state.lock().expect("state").clone().ok_or(HostError {
            message: "Timeout waiting for response to get_state".into(),
        })
    }
    fn on_event(&self, _listener: ManagedChildListener) -> Unsubscribe {
        Box::new(|| {})
    }
    fn close(&self) -> Result<(), HostError> {
        self.transport_lost("closed".into());
        Ok(())
    }
    fn detach(&self) -> Result<(), HostError> {
        *self.detaches.lock().expect("detaches") += 1;
        Ok(())
    }
    fn transport_lost(&self, message: String) {
        self.lost.lock().expect("lost").push(message);
        self.outcome_release.notify_all();
    }
    fn wait_for_outcome(&self) -> Option<RunnerOutcome> {
        let lost = self.lost.lock().expect("lost");
        if let Some(entered) = self.outcome_entered.lock().expect("outcome entered").take() {
            entered.send(()).expect("outcome listener");
        }
        let (_lost, wait) = self
            .outcome_release
            .wait_timeout_while(lost, std::time::Duration::from_secs(5), |lost| {
                lost.is_empty()
            })
            .expect("outcome signal");
        assert!(!wait.timed_out(), "transport must settle outcome");
        Some(RunnerOutcome::Cancelled)
    }
    fn close_confirmed(&self) -> Option<Result<(), HostError>> {
        *self.closes.lock().expect("closes") += 1;
        let mut failures = self.close_failures.lock().expect("close failures");
        if *failures > 0 {
            *failures -= 1;
            return Some(Err(HostError {
                message: "host unreachable".into(),
            }));
        }
        Some(Ok(()))
    }
}

fn stalled() -> (Arc<HostSessionHandle>, Arc<StalledPort>) {
    let port = Arc::new(StalledPort::default());
    let opened = OpenedHostSession {
        session: HostSessionIdentity {
            routing_id: "route".into(),
            session_path: "path".into(),
            instance_id: "host".into(),
        },
        attached: true,
        durable_session_id: None,
        reported_model: None,
    };
    let handle = create_host_session_handle(
        "st_00000001".into(),
        Arc::clone(&port) as Arc<dyn HostSessionPort>,
        opened,
        Arc::new(|| RunnerOutcome::Cancelled),
    );
    (handle, port)
}

/// Three refused probes, starting `at`: the session publishes `unresponsive`.
fn miss_three(handle: &HostSessionHandle, at: i64) {
    for step in 0..3 {
        let _ = handle.liveness_step_at(at + step * HOST_HEARTBEAT_INTERVAL_MS);
    }
}

#[test]
fn missed_probes_keep_the_child_nonterminal_and_refuse_input_until_it_answers() {
    let (handle, port) = stalled();
    let start = now_ms() + HOST_HEARTBEAT_INTERVAL_MS;
    miss_three(&handle, start);
    assert!(matches!(
        handle.liveness(),
        Some(HostLivenessStatus::Unresponsive { .. })
    ));
    let refused = handle.steer("queued").expect_err("nothing is sent");
    assert!(crate::runners::rpc_host::session_wire::is_host_session_unresponsive(&refused));
    assert!(port.sent.lock().expect("sent").is_empty());
    assert_eq!(*port.detaches.lock().expect("detaches"), 0);
    *port.state.lock().expect("state") = Some(json!({ "sessionId": "same-child" }));
    handle
        .liveness_step_at(start + 60_000)
        .expect("a good probe");
    assert_eq!(handle.liveness(), Some(HostLivenessStatus::Running));
    handle.steer("continue").expect("steer");
    let steered: Vec<Value> = port.sent.lock().expect("sent").clone();
    assert_eq!(steered[0]["type"], "steer");
    assert_eq!(steered[0]["message"], "continue");
}

#[test]
fn a_pending_host_probe_stays_single_flight_until_the_driver_receives_its_answer() {
    let (handle, port) = stalled();
    let (answer_tx, answer_rx) = std::sync::mpsc::channel();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    *port.probe_release.lock().expect("probe release") = Some(answer_rx);
    *port.probe_entered.lock().expect("probe entered") = Some(entered_tx);
    let start = now_ms() + HOST_HEARTBEAT_INTERVAL_MS;
    handle
        .liveness_step_with_deadline(start, std::time::Duration::ZERO)
        .expect("first driver probe");
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("probe entered");
    handle
        .liveness_step_with_deadline(start + 60_000, std::time::Duration::ZERO)
        .expect("overdue driver probe");
    assert_eq!(*port.probes.lock().expect("probes"), 1);
    let step_handle = Arc::clone(&handle);
    let step = std::thread::spawn(move || {
        let _ = step_handle.liveness_step_at(start + 60_001);
    });
    answer_tx.send(()).expect("release probe");
    step.join().expect("probe step");
    assert_eq!(*port.probes.lock().expect("probes"), 1);
}

#[test]
fn an_overdue_session_is_aborted_and_closed_before_reporting_terminal() {
    let (handle, port) = stalled();
    let start = now_ms() + HOST_HEARTBEAT_INTERVAL_MS;
    miss_three(&handle, start);
    handle
        .liveness_step_at(start + 170_000)
        .expect("terminal-pending step");
    assert!(matches!(
        handle.liveness(),
        Some(HostLivenessStatus::TerminalPending { .. })
    ));
    handle.settle_close_for_tests();
    assert!(
        port.sent
            .lock()
            .expect("sent")
            .iter()
            .any(|command| command["type"] == "abort")
    );
    assert_eq!(*port.closes.lock().expect("closes"), 1);
    assert!(handle.stopped());
    let RunnerOutcome::Error { failure, .. } = handle.wait_for_outcome() else {
        panic!("expected the unresponsive close outcome");
    };
    assert_eq!(
        failure.kind,
        crate::runners::RunnerFailureKind::ChildUnresponsive
    );
}

#[test]
fn an_unreachable_host_retries_confirmed_close_without_releasing_outcome_waiters() {
    let (handle, port) = stalled();
    *port.close_failures.lock().expect("close failures") = 1;
    let waiter_handle = Arc::clone(&handle);
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    *port.outcome_entered.lock().expect("outcome entered") = Some(started_tx);
    let waiter =
        std::thread::spawn(move || ManagedChildHandle::wait_for_outcome(waiter_handle.as_ref()));
    started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("waiter started");
    let start = now_ms() + HOST_HEARTBEAT_INTERVAL_MS;
    miss_three(&handle, start);
    handle
        .liveness_step_at(start + 170_000)
        .expect("terminal-pending step");
    handle.settle_close_for_tests();
    assert!(!handle.stopped());
    assert!(!waiter.is_finished());
    assert_eq!(*port.closes.lock().expect("closes"), 1);
    let probes = *port.probes.lock().expect("probes");
    handle
        .liveness_step_at(start + 200_000)
        .expect("retry close");
    handle.settle_close_for_tests();
    assert!(handle.stopped());
    assert_eq!(*port.closes.lock().expect("closes"), 2);
    assert_eq!(*port.probes.lock().expect("probes"), probes);
    let outcome = waiter.join().expect("outcome waiter");
    assert!(matches!(outcome, RunnerOutcome::Error { .. }));
}

#[test]
fn a_live_hosts_missing_session_reply_ends_the_handle_immediately() {
    let (handle, port) = stalled();
    *port.missing.lock().expect("missing") = true;
    handle
        .liveness_step_at(now_ms() + HOST_HEARTBEAT_INTERVAL_MS)
        .expect("gone is not a transport loss");
    assert!(handle.stopped());
    assert_eq!(*port.closes.lock().expect("closes"), 0);
    assert_eq!(*port.detaches.lock().expect("detaches"), 1);
    assert_eq!(
        *port.lost.lock().expect("lost"),
        vec!["host session closed: unknown_session".to_string()]
    );
}

#[test]
fn termination_releases_a_waiter_created_before_terminal_pending() {
    let (handle, port) = stalled();
    *port.close_failures.lock().expect("close failures") = 1;
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    *port.outcome_entered.lock().expect("outcome entered") = Some(entered_tx);
    let waiting_handle = Arc::clone(&handle);
    let waiter = std::thread::spawn(move || waiting_handle.wait_for_outcome());
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("outcome waiter entered before terminal pending");
    let start = now_ms() + HOST_HEARTBEAT_INTERVAL_MS;
    miss_three(&handle, start);
    handle
        .liveness_step_at(start + 170_000)
        .expect("overdue step");
    handle.settle_close_for_tests();
    assert!(!waiter.is_finished());

    handle.terminate().expect("terminate");

    assert!(handle.stopped());
    assert_eq!(
        waiter.join().expect("early waiter"),
        RunnerOutcome::Cancelled
    );
    assert_eq!(handle.wait_for_outcome(), RunnerOutcome::Cancelled);
}

/// `session-confirmed-close.test.ts` `closureFixture("answers", acked: true, listed: true)`: the
/// real session connection over a fake host RPC client that acknowledges `close_session`, emits a
/// `session_closed` lifecycle frame during it, and still lists the session afterwards.
struct ClosingHost {
    frame: Option<&'static str>,
    listeners: Mutex<Vec<ManagedChildListener>>,
    listings: Mutex<usize>,
    detaches: Mutex<usize>,
}

impl ClosingHost {
    fn emit(&self, reason: &str) {
        let frame = crate::shared::ManagedChildEvent {
            event_type: "session_closed".into(),
            reason: Some(reason.into()),
            ..crate::shared::ManagedChildEvent::default()
        };
        let listeners: Vec<_> = self.listeners.lock().expect("listeners").clone();
        for listener in listeners {
            listener(&frame);
        }
    }
}

impl super::super::host_command_dispatch::HostRpcClient for ClosingHost {
    fn command(&self, _command: Value) -> Result<(), HostError> {
        Ok(())
    }
    fn get_state(&self) -> Result<Value, HostError> {
        Err(HostError {
            message: "Timeout waiting for response to get_state".into(),
        })
    }
    fn on_event(&self, listener: ManagedChildListener) -> Unsubscribe {
        self.listeners.lock().expect("listeners").push(listener);
        Box::new(|| {})
    }
    fn close(&self, _routing_id: &str) -> Result<(), HostError> {
        if let Some(reason) = self.frame {
            self.emit(reason);
        }
        Ok(())
    }
    fn list_sessions(&self) -> Result<Option<Vec<String>>, HostError> {
        *self.listings.lock().expect("listings") += 1;
        Ok(Some(vec!["closing-session".to_string()]))
    }
    fn detach(&self, _routing_id: &str) -> Result<(), HostError> {
        *self.detaches.lock().expect("detaches") += 1;
        Ok(())
    }
}

impl super::super::task_parent_wire::HostRunHoldClient for ClosingHost {}

type ClosingFixture = (
    Arc<HostSessionHandle>,
    Arc<ClosingHost>,
    Arc<Mutex<Vec<&'static str>>>,
);

fn closing(frame: Option<&'static str>) -> ClosingFixture {
    let host = Arc::new(ClosingHost {
        frame,
        listeners: Mutex::new(Vec::new()),
        listings: Mutex::new(0),
        detaches: Mutex::new(0),
    });
    let connection = super::super::session_client_connection::SessionClientConnection::new(
        "closing-session".into(),
        Arc::clone(&host) as Arc<dyn super::super::host_command_dispatch::HostRpcClient>,
        Arc::clone(&host) as Arc<dyn super::super::task_parent_wire::HostRunHoldClient>,
    );
    let opened = OpenedHostSession {
        session: HostSessionIdentity {
            routing_id: "closing-session".into(),
            session_path: "/tmp/sessions/close-proof.jsonl".into(),
            instance_id: "close-proof".into(),
        },
        attached: true,
        durable_session_id: None,
        reported_model: None,
    };
    let handle = create_host_session_handle(
        "st_close_proof".into(),
        Arc::new(connection) as Arc<dyn HostSessionPort>,
        opened,
        Arc::new(|| RunnerOutcome::Cancelled),
    );
    let notices = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&notices);
    let _kept = ManagedChildHandle::on_liveness(
        handle.as_ref(),
        Arc::new(move |status| {
            sink.lock().expect("notices").push(match status {
                HostLivenessStatus::Running => "running",
                HostLivenessStatus::Unresponsive { .. } => "unresponsive",
                HostLivenessStatus::TerminalPending { .. } => "terminal-pending",
            });
        }),
    );
    (handle, host, notices)
}

/// `session-confirmed-close.test.ts` "a {handoff_parked, client_close} frame cannot confirm an
/// overdue session that remains listed": the frame arrives during the confirmed close and is a
/// hint, not proof; the still-listed session stays owned and terminal-pending.
#[test]
fn a_lifecycle_frame_cannot_confirm_an_overdue_session_that_remains_listed() {
    for reason in ["handoff_parked", "client_close"] {
        let (handle, host, notices) = closing(Some(reason));
        let start = now_ms() + HOST_HEARTBEAT_INTERVAL_MS;
        miss_three(&handle, start);
        // When the liveness deadline requests closure.
        handle
            .liveness_step_at(start + 170_000)
            .expect("terminal-pending step");
        handle.settle_close_for_tests();
        assert!(!handle.stopped(), "{reason}: the session has not exited");
        assert!(
            matches!(
                handle.liveness(),
                Some(HostLivenessStatus::TerminalPending { .. })
            ),
            "{reason}"
        );
        assert_eq!(*host.listings.lock().expect("listings"), 1, "{reason}");
        assert_eq!(
            *notices.lock().expect("notices"),
            vec!["unresponsive", "terminal-pending"],
            "{reason}"
        );
    }
}

/// `handle.ts` `clientBinding.onClosed`: outside the confirmed close, a `session_closed` frame
/// ends this child's session (`endSession`), and is never counted as liveness activity.
#[test]
fn a_session_closed_frame_on_a_running_session_ends_it() {
    let (handle, host, notices) = closing(None);
    host.emit("client_close");
    assert!(handle.stopped());
    assert!(notices.lock().expect("notices").is_empty());
    assert_eq!(*host.listings.lock().expect("listings"), 0);
    assert_eq!(*host.detaches.lock().expect("detaches"), 1);
}

#[test]
fn a_close_worker_that_ends_without_answering_counts_as_a_failed_attempt() {
    // omo #11347: every settled attempt counts once toward the escalation, including one whose
    // worker disappeared without an answer (a disconnected result channel).
    let (handle, port) = stalled();
    *port.close_failures.lock().expect("close failures") = 100;
    let start = now_ms() + HOST_HEARTBEAT_INTERVAL_MS;
    miss_three(&handle, start);
    handle
        .liveness_step_at(start + 170_000)
        .expect("terminal-pending step");
    handle.settle_close_for_tests();
    assert!(
        !handle
            .liveness()
            .is_some_and(|status| status.is_escalated())
    );
    for _ in 0..2 {
        let (sender, receiver) = std::sync::mpsc::channel::<Result<(), HostError>>();
        drop(sender);
        *handle.pending_close.lock().expect("pending close") = Some(receiver);
        handle.collect_close();
    }
    assert!(
        handle
            .liveness()
            .is_some_and(|status| status.is_escalated()),
        "one answered failure and two silent workers are three failed attempts"
    );
    assert!(
        handle
            .pending_close
            .lock()
            .expect("pending close")
            .is_none()
    );
}

/// Counts confirmed closes, blocks the first one until released, and fails a fixed number of
/// attempts. Two close callers racing a blocked attempt must share one attempt, not start two.
struct CountingClosePort {
    attempts: std::sync::atomic::AtomicUsize,
    failures_left: std::sync::atomic::AtomicUsize,
    failure_message: Mutex<Option<String>>,
    /// The caller of the currently-settling attempt has been told `release` is its to send:
    /// it receives on a bounded channel per attempt, so a blocked attempt never holds a lock.
    release: Mutex<std::collections::VecDeque<std::sync::mpsc::Receiver<()>>>,
    entered: Mutex<std::collections::VecDeque<std::sync::mpsc::Sender<()>>>,
}

impl CountingClosePort {
    fn new(failures: usize) -> Arc<Self> {
        Arc::new(Self {
            attempts: std::sync::atomic::AtomicUsize::new(0),
            failures_left: std::sync::atomic::AtomicUsize::new(failures),
            failure_message: Mutex::new(None),
            release: Mutex::new(std::collections::VecDeque::new()),
            entered: Mutex::new(std::collections::VecDeque::new()),
        })
    }

    fn block_next(&self) -> (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        self.release.lock().expect("release").push_back(release_rx);
        self.entered.lock().expect("entered").push_back(entered_tx);
        (release_tx, entered_rx)
    }

    /// Arms the next attempt to block until released.
    fn block_next_attempt(&self) -> (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
        self.block_next()
    }

    fn attempts(&self) -> usize {
        self.attempts.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn last_failure_message(&self) -> Option<String> {
        (self.attempts() > 0)
            .then(|| {
                self.failure_message
                    .lock()
                    .expect("failure message")
                    .clone()
            })
            .flatten()
    }
}

impl HostSessionPort for CountingClosePort {
    fn send(&self, _command: Value) -> Result<(), HostError> {
        Ok(())
    }
    // The session is stalled: every state probe times out (not `unknown_session`, which would
    // read as a missing session), so the heartbeat counts misses, goes unresponsive and then
    // terminal-pending, and the handle starts its confirmed closes against this port.
    fn get_state(&self) -> Result<Value, HostError> {
        Err(HostError {
            message: "Timeout waiting for response to get_state".into(),
        })
    }
    fn on_event(&self, _listener: ManagedChildListener) -> Unsubscribe {
        Box::new(|| {})
    }
    fn close(&self) -> Result<(), HostError> {
        Ok(())
    }
    fn detach(&self) -> Result<(), HostError> {
        Ok(())
    }
    fn close_confirmed(&self) -> Option<Result<(), HostError>> {
        self.attempts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(entered) = self.entered.lock().expect("entered").pop_front() {
            entered.send(()).expect("close listener");
        }
        if let Some(release) = self.release.lock().expect("release").pop_front() {
            release
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("close release signal");
        }
        let failures = self.failures_left.load(std::sync::atomic::Ordering::SeqCst);
        if failures > 0 {
            self.failures_left
                .store(failures - 1, std::sync::atomic::Ordering::SeqCst);
            let message = format!("host unreachable on attempt {}", self.attempts());
            *self.failure_message.lock().expect("failure message") = Some(message.clone());
            Some(Err(HostError { message }))
        } else {
            Some(Ok(()))
        }
    }
}

fn counting_handle(port: Arc<CountingClosePort>) -> Arc<HostSessionHandle> {
    let opened = OpenedHostSession {
        session: HostSessionIdentity {
            routing_id: "route".into(),
            session_path: "path".into(),
            instance_id: "host".into(),
        },
        attached: true,
        durable_session_id: None,
        reported_model: None,
    };
    create_host_session_handle(
        "st_00000001".into(),
        port as Arc<dyn HostSessionPort>,
        opened,
        Arc::new(|| RunnerOutcome::Cancelled),
    )
}

#[test]
fn overlapping_close_callers_share_one_attempt_and_a_settled_failure_frees_the_next() {
    let port = CountingClosePort::new(1);
    let (release_tx, entered_rx) = port.block_next();
    let close = super::super::unresponsive_close::create_unresponsive_close(
        super::super::unresponsive_close::UnresponsiveCloseInput {
            task_id: "st_00000001".into(),
            close_grace: std::time::Duration::from_millis(10),
            reattach: None,
            port: Arc::new({
                let port = Arc::clone(&port);
                move || port.clone() as Arc<dyn HostSessionPort>
            }),
            session: Arc::new(|| HostSessionIdentity {
                routing_id: "route".into(),
                session_path: "path".into(),
                instance_id: "host".into(),
            }),
            stopped: Arc::new(|| false),
            adopt: Arc::new(|_, _| {}),
        },
    );
    let close = Arc::new(close);
    let first = {
        let close = Arc::clone(&close);
        std::thread::spawn(move || close.close())
    };
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the attempt entered the port");
    let second = {
        let close = Arc::clone(&close);
        std::thread::spawn(move || close.close())
    };
    // Release only once the second caller has joined the in-flight attempt (observed on the
    // attempt itself, not on a counter bumped before `close()`): from then on it receives that
    // attempt's result whenever it settles.
    assert!(
        close.wait_for_joiners_for_tests(1, std::time::Duration::from_secs(5)),
        "the second caller joined the in-flight attempt"
    );
    assert_eq!(
        port.attempts(),
        1,
        "the second caller joined the in-flight attempt"
    );
    release_tx.send(()).expect("release the close");
    let first_result = first.join().expect("first caller");
    let joined = second.join().expect("joining caller");
    let message = port.last_failure_message().expect("the attempt failed");
    assert_eq!(
        first_result.expect_err("first caller fails").message,
        message
    );
    assert_eq!(
        joined
            .expect_err("the joiner shares the settled attempt's failure")
            .message,
        message,
        "the joiner receives the same Err the first caller received"
    );
    assert_eq!(port.attempts(), 1);
    // A settled failure frees the slot: the next caller starts a second attempt.
    assert!(close.close().is_ok());
    assert_eq!(port.attempts(), 2);
}

#[test]
fn three_failed_close_attempts_escalate_once_at_the_handle_layer() {
    let port = CountingClosePort::new(usize::MAX);
    let handle = counting_handle(Arc::clone(&port));
    let escalations = Arc::new(std::sync::Mutex::new(0_usize));
    let seen = Arc::clone(&escalations);
    let _unsubscribe = handle.on_liveness(Arc::new(move |status| {
        if status.is_escalated() {
            *seen.lock().expect("escalations") += 1;
        }
    }));
    let mut notices = Vec::new();
    // Arm enough blocked attempts up front: `close_confirmed` pops the next release per attempt,
    // so an attempt never settles before its release is sent from here.
    let mut releases = Vec::new();
    for _ in 0..4 {
        releases.push(port.block_next_attempt());
    }
    let start = now_ms() + HOST_HEARTBEAT_INTERVAL_MS;
    miss_three(&handle, start);
    // Drive the handle at the machine's own schedule: after each settle the next close is due
    // MAX_BACKOFF_MS after the due time that started it, so step at `start + 170_000` for the
    // first attempt and then at the previous due time plus that backoff. (The heartbeat machine
    // only starts a close when the driver's `now` reaches `next_close_at`.)
    let mut due = start + 170_000;
    for attempt in 0_usize..3 {
        handle
            .liveness_step_at(due)
            .expect("terminal-pending / close step");
        let (release_tx, entered_rx) = releases.remove(0);
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the close attempt entered the port");
        // A tick while this attempt is in flight collects nothing and starts nothing new:
        // `start_close` keeps the single pending close.
        handle
            .liveness_step_at(due)
            .expect("a tick while the attempt is in flight joins it");
        assert_eq!(
            port.attempts(),
            attempt + 1,
            "ticks during an in-flight attempt must not start another close"
        );
        release_tx.send(()).expect("release the close");
        handle.settle_close_for_tests();
        notices.push(handle.liveness());
        due += 30_000;
    }
    assert_eq!(port.attempts(), 3);
    let finally_escalated = notices
        .iter()
        .filter(|status| status.is_some_and(|status| status.is_escalated()))
        .count();
    assert_eq!(finally_escalated, 1, "{notices:?}");
    assert_eq!(*escalations.lock().expect("escalations"), 1);
    // A fourth failed attempt does not escalate again.
    handle.liveness_step_at(due).expect("close retry");
    let (release_tx, entered_rx) = releases.remove(0);
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the fourth attempt entered the port");
    release_tx.send(()).expect("release the fourth close");
    handle.settle_close_for_tests();
    assert_eq!(port.attempts(), 4);
    assert!(
        handle
            .liveness()
            .is_some_and(|status| status.is_escalated())
    );
}
