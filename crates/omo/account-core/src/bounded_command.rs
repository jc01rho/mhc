//! A child process run with a wall-clock bound, the `execFile(..., { timeout })` shape the
//! TS sources use: output is read on helper threads and decoded lossily as Node decodes it,
//! and a child that outlives the bound is killed and reaped.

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
    run_bounded_inner(command, timeout, false).map(|(status, stdout, _)| (status, stdout))
}

/// The same run with stderr kept as well, for a caller that reads the child's own error text
/// (`secret-service-lock.ts` classifies gdbus output by it). Both pipes are drained on their own
/// thread, so neither can fill and block the child while the other is read.
pub fn run_bounded_with_stderr(
    command: &mut Command,
    timeout: Duration,
) -> Option<(ExitStatus, String, String)> {
    run_bounded_inner(command, timeout, true)
}

fn read_output<R: Read + Send + 'static>(mut reader: R) -> mpsc::Receiver<std::io::Result<String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = reader
            .read_to_end(&mut bytes)
            .map(|_| String::from_utf8_lossy(&bytes).into_owned());
        let _ = tx.send(read);
    });
    rx
}

fn run_bounded_inner(
    command: &mut Command,
    timeout: Duration,
    capture_stderr: bool,
) -> Option<(ExitStatus, String, String)> {
    let deadline = Instant::now().checked_add(timeout);
    let before_deadline = || deadline.is_none_or(|at| Instant::now() < at);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if capture_stderr {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()
        .ok()?;
    let stdout = read_output(child.stdout.take()?);
    let stderr = child.stderr.take().map(read_output);
    let receive = |rx: mpsc::Receiver<std::io::Result<String>>| {
        let remaining = deadline.map_or(timeout, |at| at.saturating_duration_since(Instant::now()));
        rx.recv_timeout(remaining).ok()?.ok()
    };
    let stdout = receive(stdout);
    let stderr = match stderr {
        Some(rx) => receive(rx),
        None => Some(String::new()),
    };
    if let (Some(stdout), Some(stderr)) = (stdout, stderr) {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Some((status, stdout, stderr)),
                Ok(None) if before_deadline() => thread::sleep(EXIT_CHECK_INTERVAL),
                _ => break,
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}
