use std::process::Command;

use super::process_table::{ProcessInfo, parse_posix_process_table, parse_windows_process_table};

/// Signals sweep targets; the sweeper calls `terminate`, waits, then `kill`s survivors.
pub trait ProcessKiller {
    fn is_alive(&self, pid: u32) -> bool;
    fn kill(&self, pid: u32) -> Result<(), String>;
    fn terminate(&self, pid: u32) -> Result<(), String>;
}

pub type CodegraphProcessKiller = dyn ProcessKiller;

pub fn enumerate_processes(platform: &str) -> Result<Vec<ProcessInfo>, String> {
    if platform == "win32" {
        let script = [
            "Get-CimInstance Win32_Process",
            "Select-Object ProcessId,ParentProcessId,CommandLine",
            "ConvertTo-Json -Compress -Depth 2",
        ]
        .join(" | ");
        return run_for_stdout("powershell.exe", &["-NoProfile", "-Command", &script])
            .map(|stdout| parse_windows_process_table(&stdout));
    }
    run_for_stdout("ps", &["-eo", "pid=,ppid=,command="])
        .map(|stdout| parse_posix_process_table(&stdout))
}

pub fn enumerate_codegraph_processes(platform: &str) -> Result<Vec<ProcessInfo>, String> {
    enumerate_processes(platform)
}

pub fn create_default_process_killer(platform: &str) -> Box<dyn ProcessKiller + Send + Sync> {
    if platform == "win32" {
        Box::new(WindowsKiller)
    } else {
        Box::new(PosixKiller)
    }
}

pub fn create_default_codegraph_process_killer(
    platform: &str,
) -> Box<dyn ProcessKiller + Send + Sync> {
    create_default_process_killer(platform)
}

pub fn default_is_process_alive(pid: u32) -> bool {
    crate::process_tree::is_process_alive(pid)
}

struct PosixKiller;

impl ProcessKiller for PosixKiller {
    fn is_alive(&self, pid: u32) -> bool {
        default_is_process_alive(pid)
    }

    fn kill(&self, pid: u32) -> Result<(), String> {
        signal_pid(pid, Signal::Kill)
    }

    fn terminate(&self, pid: u32) -> Result<(), String> {
        signal_pid(pid, Signal::Term)
    }
}

struct WindowsKiller;

impl ProcessKiller for WindowsKiller {
    fn is_alive(&self, pid: u32) -> bool {
        default_is_process_alive(pid)
    }

    fn kill(&self, pid: u32) -> Result<(), String> {
        taskkill_tree(pid, true)
    }

    fn terminate(&self, pid: u32) -> Result<(), String> {
        taskkill_tree(pid, false)
    }
}

/// Ends `pid`'s tree by creation-checked PIDs (#11006) instead of a bare `taskkill /T`.
/// A tree that cannot be listed is a FAILED signal, not a kill: when the target is still
/// alive the sweep must report a failure and never claim it killed (659129970a).
fn taskkill_tree(pid: u32, force: bool) -> Result<(), String> {
    match crate::windows_taskkill_args::windows_taskkill_args(pid, force) {
        Ok(args) if !args.is_empty() => {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            run_for_stdout("taskkill.exe", &refs).map(drop)
        }
        Ok(_) => {
            if !default_is_process_alive(pid) {
                Ok(())
            } else {
                Err(format!(
                    "pid {pid} was not signalled: its process tree could not be listed or is protected"
                ))
            }
        }
        Err(error) => Err(error),
    }
}

#[derive(Clone, Copy)]
enum Signal {
    Kill,
    Term,
}

#[cfg(unix)]
fn signal_pid(pid: u32, signal: Signal) -> Result<(), String> {
    let raw = match signal {
        Signal::Kill => libc::SIGKILL,
        Signal::Term => libc::SIGTERM,
    };
    let target = libc::pid_t::try_from(pid).map_err(|_| format!("pid {pid} out of range"))?;
    // SAFETY: kill(2) only reads its integer arguments.
    if unsafe { libc::kill(target, raw) } == 0 {
        return Ok(());
    }
    Err(std::io::Error::last_os_error().to_string())
}

#[cfg(not(unix))]
fn signal_pid(pid: u32, signal: Signal) -> Result<(), String> {
    // Same creation-checked planning as the sweep killer; never a bare `/T` fallback.
    taskkill_tree(pid, matches!(signal, Signal::Kill))
}

fn run_for_stdout(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "{program} exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
