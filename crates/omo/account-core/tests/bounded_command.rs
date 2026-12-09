#![cfg(unix)]

use std::process::Command;
use std::time::Duration;

use account_core::bounded_command::{run_bounded, run_bounded_with_stderr};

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

#[test]
fn bounded_command_drains_large_stdout_and_stderr() {
    let (status, out, err) = run_bounded_with_stderr(
        Command::new("sh").args([
            "-c",
            "head -c 131072 /dev/zero | tr '\\0' x; head -c 131072 /dev/zero | tr '\\0' y >&2",
        ]),
        Duration::from_secs(10),
    )
    .expect("finishes");
    assert!(status.success());
    assert_eq!(out, "x".repeat(131072));
    assert_eq!(err, "y".repeat(131072));
}

#[test]
fn bounded_command_with_stderr_times_out_and_reports_spawn_failure() {
    assert!(
        run_bounded_with_stderr(
            Command::new("sh").args(["-c", "exec sleep 30"]),
            Duration::from_millis(200)
        )
        .is_none()
    );
    assert!(
        run_bounded_with_stderr(
            &mut Command::new("/nonexistent/binary"),
            Duration::from_secs(1)
        )
        .is_none()
    );
}

#[test]
fn captured_stderr_is_drained_even_when_it_exceeds_a_pipe_buffer() {
    let (status, stdout, stderr) = run_bounded_with_stderr(
        Command::new("sh").args(["-c", "head -c 131072 /dev/zero >&2; printf done"]),
        Duration::from_secs(10),
    )
    .expect("finishes");
    assert!(status.success());
    assert_eq!(stdout, "done");
    assert_eq!(stderr.len(), 131_072);
}

#[test]
fn output_that_is_not_utf8_keeps_the_exit_status_and_decodes_lossily() {
    let (status, stdout, stderr) = run_bounded_with_stderr(
        Command::new("sh").args(["-c", "printf 'ok\\377'; printf '\\377' >&2"]),
        Duration::from_secs(10),
    )
    .expect("finishes");
    assert!(status.success());
    assert_eq!(stdout, "ok\u{FFFD}");
    assert_eq!(stderr, "\u{FFFD}");
}
