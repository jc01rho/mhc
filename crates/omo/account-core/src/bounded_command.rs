//! A child process run with a wall-clock bound, the `execFile(..., { timeout })` shape the
//! TS sources use: stdout is read to its end on a helper thread, and a child that outlives
//! the bound is killed and reaped.

use std::io::Read;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// How often a child that already closed its stdout is checked for exit before the bound.
const EXIT_CHECK_INTERVAL: Duration = Duration::from_millis(10);

/// The exit status and stdout of `command`, or `None` when it could not start or ran past
/// `timeout`. The bound covers the whole run: a child that closes stdout and keeps running is
/// killed at the same deadline.
pub fn run_bounded(command: &mut Command, timeout: Duration) -> Option<(ExitStatus, String)> {
    let deadline = Instant::now().checked_add(timeout);
    let before_deadline = || deadline.is_none_or(|at| Instant::now() < at);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        let read = stdout.read_to_string(&mut text).map(|_| text);
        let _ = tx.send(read);
    });
    let remaining = deadline.map_or(timeout, |at| at.saturating_duration_since(Instant::now()));
    if let Ok(Ok(text)) = rx.recv_timeout(remaining) {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Some((status, text)),
                Ok(None) if before_deadline() => thread::sleep(EXIT_CHECK_INTERVAL),
                _ => break,
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

/// The same run with stderr kept as well, for a caller that reads the child's own error text
/// (`secret-service-lock.ts` classifies gdbus output by it). Both pipes are drained on their own
/// thread, so neither can fill and block the child while the other is read.
pub fn run_bounded_with_stderr(
    command: &mut Command,
    timeout: Duration,
) -> Option<(ExitStatus, String, String)> {
    let deadline = Instant::now().checked_add(timeout);
    let before_deadline = || deadline.is_none_or(|at| Instant::now() < at);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let mut stderr = child.stderr.take()?;
    let (out_tx, out_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        let read = stdout.read_to_string(&mut text).map(|_| text);
        let _ = out_tx.send(read);
    });
    let (err_tx, err_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        let read = stderr.read_to_string(&mut text).map(|_| text);
        let _ = err_tx.send(read);
    });
    let remaining = || deadline.map_or(timeout, |at| at.saturating_duration_since(Instant::now()));
    let Ok(Ok(stdout)) = out_rx.recv_timeout(remaining()) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let Ok(Ok(stderr)) = err_rx.recv_timeout(remaining()) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some((status, stdout, stderr)),
            Ok(None) if before_deadline() => thread::sleep(EXIT_CHECK_INTERVAL),
            _ => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}
