use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "windows"))]
use std::time::Duration;

use super::record;
use super::{HELPER_FINISHING_MS, LockError, duration, is_helper_argv0, same_process_holder};
use crate::protocol::SignInError;

fn unreadable_holder(path: &Path) -> SignInError {
    SignInError::new(
        format!(
            "OmO's sign-in lock stayed busy and its holder has exited or could not be read. Run the command again. If it keeps failing while no omo command is running, delete {} and try again.",
            path.display()
        ),
        false,
    )
}

/// `credentialLockBusy` (#14029): names the holder of a lock that stayed held for the whole
/// wait and the one action that frees it.
pub(super) fn busy_holder(path: &Path) -> Result<SignInError, LockError> {
    let observed = record::observe(path)?;
    let Some(holder) = observed
        .as_ref()
        .and_then(|observed_record| record::holder(&observed_record.content))
    else {
        return Ok(unreadable_holder(path));
    };
    let age = chrono::Utc::now()
        .timestamp_millis()
        .saturating_sub(holder.acquired_ms)
        .max(0);
    if holder.pid == std::process::id() {
        return Ok(same_process_holder(
            &path.display().to_string(),
            age,
            holder.pid,
        ));
    }
    let Some(name) = process_command_name(holder.pid) else {
        return Ok(unreadable_holder(path));
    };
    let pid = holder.pid;
    let held = format!(
        "has held OmO's sign-in lock ({}) for {}",
        path.display(),
        duration(age)
    );
    let end = if cfg!(windows) {
        format!("taskkill /PID {pid} /F")
    } else {
        format!("kill {pid}")
    };
    let message = if !is_helper_argv0(&name) {
        format!(
            "Another process (pid {pid}, {name}) {held}. Wait for it to finish, or end it with `{end}`, then run the command again."
        )
    } else if age < HELPER_FINISHING_MS {
        format!(
            "An OmO keychain helper (pid {pid}) {held} and is finishing a keychain change. Try again in a minute."
        )
    } else {
        let force = if cfg!(windows) {
            end
        } else {
            format!("kill -9 {pid}")
        };
        format!(
            "An OmO keychain helper (pid {pid}) left behind by an earlier omo command {held}. End it with `{force}`, then run the command again."
        )
    };
    Ok(SignInError::new(message, false))
}

/// `getProcessCommandName`: the basename of a live process's argv[0] (Windows: its image name).
fn process_command_name(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let command = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let first = command.split(|byte| *byte == 0).next()?;
        let argument = std::str::from_utf8(first).ok()?;
        Path::new(argument).file_name()?.to_str().map(str::to_owned)
    }
    #[cfg(any(target_os = "macos", target_os = "freebsd"))]
    {
        let mut command = std::process::Command::new("/bin/ps");
        command.args(["-o", "args=", "-p", &pid.to_string()]);
        let (status, output) =
            crate::bounded_command::run_bounded(&mut command, Duration::from_secs(2))?;
        if !status.success() {
            return None;
        }
        let argument = output.split_whitespace().next()?;
        Path::new(argument).file_name()?.to_str().map(str::to_owned)
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = std::process::Command::new("tasklist.exe");
        command.args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]);
        let (status, output) =
            crate::bounded_command::run_bounded(&mut command, Duration::from_secs(2))?;
        if !status.success() {
            return None;
        }
        let mut columns = output.trim().split(',');
        let name = columns.next()?.strip_prefix('"')?.strip_suffix('"')?;
        let found = columns.next()?.trim_matches('"').parse::<u32>().ok()?;
        (found == pid).then(|| name.to_owned())
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "windows"
    )))]
    {
        let _ = pid;
        None
    }
}
