use maho_ext_api::{ExecOptions, ExecResult};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::AsyncReadExt;

const IDLE_GRACE: Duration = Duration::from_millis(250);
const TERMINATE_GRACE: Duration = Duration::from_secs(1);

#[cfg(unix)]
struct ProcessGroupGuard(Option<u32>);

#[cfg(unix)]
impl ProcessGroupGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        signal_group(self.0, nix::sys::signal::Signal::SIGKILL);
    }
}

/// Win32 `CREATE_NO_WINDOW`.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub async fn exec_command(
    command: &str,
    args: &[String],
    cwd: &Path,
    options: ExecOptions,
) -> ExecResult {
    let mut command = tokio::process::Command::new(command);
    command
        .args(args)
        .current_dir(options.cwd.as_deref().unwrap_or(cwd))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("__PI_INTERNAL_SPAWN")
        .kill_on_drop(true);
    // senpi#3965 (senpi#6279): hide the console window for console-subsystem children on Windows.
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return ExecResult {
                stdout: String::new(),
                stderr: error.to_string(),
                code: 1,
                killed: false,
            };
        }
    };
    let group = child.id();
    #[cfg(unix)]
    let mut group_guard = ProcessGroupGuard(group);
    let pre_aborted = options
        .signal
        .as_ref()
        .is_some_and(|signal| signal.is_aborted());
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut out_buffer = [0; 8192];
    let mut err_buffer = [0; 8192];
    let mut status = None;
    let mut killed = pre_aborted;
    let mut exit_drain_deadline = None;
    let mut terminate_deadline = None;
    let timeout = options
        .timeout_ms
        .filter(|ms| *ms > 0)
        .map(|ms| tokio::time::Instant::now() + Duration::from_millis(ms));
    if pre_aborted {
        terminate(&mut child, group);
        terminate_deadline = Some(tokio::time::Instant::now() + TERMINATE_GRACE);
    }
    loop {
        if status.is_some() && stdout.is_none() && stderr.is_none() {
            break;
        }
        tokio::select! {
            result = child.wait(), if status.is_none() && !killed => {
                #[cfg(unix)]
                if result.is_ok() {
                    group_guard.disarm();
                }
                status = Some(result.map(|status| status.code().unwrap_or(0)).unwrap_or(1));
                exit_drain_deadline = Some(tokio::time::Instant::now() + IDLE_GRACE);
            }
            result = async { stdout.as_mut().expect("open stdout").read(&mut out_buffer).await }, if stdout.is_some() => {
                match result {
                    Ok(0) | Err(_) => stdout = None,
                    Ok(count) => out.extend_from_slice(&out_buffer[..count]),
                }
            }
            result = async { stderr.as_mut().expect("open stderr").read(&mut err_buffer).await }, if stderr.is_some() => {
                match result {
                    Ok(0) | Err(_) => stderr = None,
                    Ok(count) => err.extend_from_slice(&err_buffer[..count]),
                }
            }
            () = async { options.signal.as_ref().expect("abort signal").cancelled().await }, if options.signal.is_some() && !killed => {
                killed = true;
                terminate(&mut child, group);
                terminate_deadline = Some(tokio::time::Instant::now() + TERMINATE_GRACE);
            }
            () = deadline(timeout), if timeout.is_some() && !killed => {
                killed = true;
                terminate(&mut child, group);
                terminate_deadline = Some(tokio::time::Instant::now() + TERMINATE_GRACE);
            }
            () = deadline(terminate_deadline), if terminate_deadline.is_some() => {
                kill_group(&mut child, group);
                #[cfg(unix)]
                group_guard.disarm();
                if status.is_none() {
                    status = Some(
                        tokio::time::timeout(TERMINATE_GRACE, child.wait())
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .map_or(1, |status| status.code().unwrap_or(0)),
                    );
                }
                break;
            }
            () = deadline(exit_drain_deadline), if exit_drain_deadline.is_some() && terminate_deadline.is_none() => break,
        }
    }
    ExecResult {
        stdout: String::from_utf8_lossy(&out).into_owned(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
        code: status.unwrap_or(0),
        killed,
    }
}

async fn deadline(deadline: Option<tokio::time::Instant>) {
    tokio::time::sleep_until(deadline.expect("enabled deadline")).await;
}

#[cfg(unix)]
fn terminate(_child: &mut tokio::process::Child, group: Option<u32>) {
    signal_group(group, nix::sys::signal::Signal::SIGTERM);
}

#[cfg(not(unix))]
fn terminate(child: &mut tokio::process::Child, _group: Option<u32>) {
    let _ = child.start_kill();
}

#[cfg(unix)]
fn kill_group(child: &mut tokio::process::Child, group: Option<u32>) {
    signal_group(group, nix::sys::signal::Signal::SIGKILL);
    let _ = child.start_kill();
}

#[cfg(not(unix))]
fn kill_group(child: &mut tokio::process::Child, _group: Option<u32>) {
    let _ = child.start_kill();
}

#[cfg(unix)]
fn signal_group(group: Option<u32>, signal: nix::sys::signal::Signal) {
    if let Some(raw) = group.and_then(|id| i32::try_from(id).ok())
        && let Err(error) = nix::sys::signal::kill(nix::unistd::Pid::from_raw(-raw), signal)
        && error != nix::errno::Errno::ESRCH
    {
        eprintln!("failed to signal extension process group {raw}: {error}");
    }
}
