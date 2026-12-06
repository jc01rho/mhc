//! A child process run with a wall-clock bound, the `execFile(..., { timeout })` shape the
//! TS sources use: stdout is read to its end on a helper thread, and a child that outlives
//! the bound is killed and reaped.

use std::io::Read;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// The exit status and stdout of `command`, or `None` when it could not start or ran past
/// `timeout`.
pub fn run_bounded(command: &mut Command, timeout: Duration) -> Option<(ExitStatus, String)> {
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
    match rx.recv_timeout(timeout) {
        Ok(Ok(text)) => child.wait().ok().map(|status| (status, text)),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}
