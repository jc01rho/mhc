#![cfg(unix)]

use std::process::Command;
use std::time::Duration;

use account_core::bounded_command::run_bounded;

#[test]
fn a_finished_command_returns_its_status_and_stdout() {
    let (status, out) = run_bounded(
        Command::new("sh").args(["-c", "echo hi"]),
        Duration::from_secs(10),
    )
    .expect("finishes");
    assert!(status.success());
    assert_eq!(out.trim(), "hi");
    let (failed, _) = run_bounded(
        Command::new("sh").args(["-c", "exit 3"]),
        Duration::from_secs(10),
    )
    .expect("finishes");
    assert_eq!(failed.code(), Some(3));
}

#[test]
fn a_command_past_its_bound_is_killed_and_one_that_cannot_start_is_none() {
    assert!(
        run_bounded(
            Command::new("sh").args(["-c", "exec sleep 30"]),
            Duration::from_millis(200)
        )
        .is_none()
    );
    assert!(
        run_bounded(
            &mut Command::new("/nonexistent/binary"),
            Duration::from_secs(1)
        )
        .is_none()
    );
}

#[test]
fn a_command_that_closes_stdout_and_keeps_running_is_killed_at_the_same_bound() {
    let killed = run_bounded(
        Command::new("sh").args(["-c", "exec 1>&-; exec sleep 30"]),
        Duration::from_millis(300),
    );
    assert!(killed.is_none());
}

#[test]
fn an_unbounded_timeout_does_not_overflow_the_deadline() {
    let (status, out) =
        run_bounded(Command::new("sh").args(["-c", "echo ok"]), Duration::MAX).expect("finishes");
    assert!(status.success());
    assert_eq!(out.trim(), "ok");
}
