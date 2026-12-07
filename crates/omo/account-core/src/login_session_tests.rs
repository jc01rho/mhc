use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures::executor::block_on;

use super::*;

fn counting_listener(runs: Arc<AtomicUsize>) -> impl FnOnce() + Send + 'static {
    move || {
        runs.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn an_abort_runs_each_listener_once() {
    let signal = AbortSignal::new();
    let runs = Arc::new(AtomicUsize::new(0));
    let _registration = signal.on_abort(counting_listener(Arc::clone(&runs)));
    assert!(!signal.is_aborted());
    signal.abort();
    signal.abort();
    assert!(signal.is_aborted());
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[test]
fn a_listener_added_after_the_abort_runs_at_once() {
    let signal = AbortSignal::new();
    signal.abort();
    let runs = Arc::new(AtomicUsize::new(0));
    let _registration = signal.on_abort(counting_listener(Arc::clone(&runs)));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[test]
fn a_dropped_registration_removes_its_listener() {
    let signal = AbortSignal::new();
    let runs = Arc::new(AtomicUsize::new(0));
    let registration = signal.on_abort(counting_listener(Arc::clone(&runs)));
    drop(registration);
    assert!(lock(&signal.state.listeners).is_empty());
    signal.abort();
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[test]
fn throw_if_aborted_fails_with_aborted_only_after_the_abort() {
    let signal = AbortSignal::new();
    assert!(signal.throw_if_aborted().is_ok());
    signal.abort();
    let error = signal.throw_if_aborted().expect_err("an aborted signal");
    assert!(error.downcast_ref::<Aborted>().is_some());
    assert!(throw_if_aborted(None).is_ok());
}

#[test]
fn the_first_settled_outcome_wins() {
    let (first, receiver) = First::<u8>::new();
    first.settle(1);
    first.settle(2);
    assert_eq!(block_on(receiver), Ok(1));
}

#[test]
fn a_gate_that_opens_early_is_not_timed_out() {
    let gate = Gate::default();
    gate.open();
    assert!(!gate.timed_out(Duration::from_secs(600)));
}

#[test]
fn a_gate_that_stays_closed_times_out() {
    assert!(Gate::default().timed_out(Duration::from_millis(1)));
}

#[test]
fn a_sleep_completes_when_its_time_is_up() {
    assert!(block_on(abortable_sleep(1, None)).is_ok());
}

#[test]
fn a_finished_sleep_leaves_no_listener_on_the_signal() {
    let signal = AbortSignal::new();
    assert!(block_on(abortable_sleep(1, Some(signal.clone()))).is_ok());
    assert!(lock(&signal.state.listeners).is_empty());
}

#[test]
fn a_sleep_ends_as_soon_as_the_signal_is_aborted() {
    let signal = AbortSignal::new();
    let sleeping = abortable_sleep(600_000, Some(signal.clone()));
    signal.abort();
    let error = block_on(sleeping).expect_err("an aborted sleep");
    assert!(error.downcast_ref::<Aborted>().is_some());
}
