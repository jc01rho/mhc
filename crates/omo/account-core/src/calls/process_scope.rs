//! Process identities and PID namespaces used by the custody log and its lock.

use std::sync::OnceLock;

use memory_core::locks::{ProcessLiveness, get_process_start_identity};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

#[cfg(not(target_os = "macos"))]
use crate::recovery_clock::read_recovery_clock;

/// An absent identity field is a record written before the field existed; a present null is an
/// identity the writer could not read, which proves nothing about the process.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NamedScope {
    #[default]
    Absent,
    Unknown,
    Known(String),
}

impl NamedScope {
    pub fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }
}

impl Serialize for NamedScope {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Absent => serializer.serialize_unit(),
            Self::Unknown => serializer.serialize_none(),
            Self::Known(value) => serializer.serialize_some(value),
        }
    }
}

impl<'de> Deserialize<'de> for NamedScope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Option::<String>::deserialize(deserializer)? {
            Some(value) => Self::Known(value),
            None => Self::Unknown,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedProcess {
    pub pid: u32,
    pub start: Option<String>,
    pub scope: NamedScope,
}

impl NamedProcess {
    /// Reads the process fields of a lock holder or a started custody record.
    pub fn from_fields(value: &Value, start: &str, scope: &str) -> Option<Self> {
        let number = value.get("pid")?;
        let pid = if let Some(pid) = number.as_u64() {
            u32::try_from(pid).ok()?
        } else {
            let pid = number.as_f64()?;
            if !(1.0..=f64::from(u32::MAX)).contains(&pid) || pid.fract() != 0.0 {
                return None;
            }
            format!("{pid:.0}").parse().ok()?
        };
        if pid == 0 {
            return None;
        }
        let start = value
            .get(start)
            .and_then(Value::as_str)
            .filter(|start| !start.trim().is_empty())
            .map(str::to_owned);
        let scope = match value.get(scope) {
            None => NamedScope::Absent,
            Some(Value::String(scope)) if !scope.trim().is_empty() => {
                NamedScope::Known(scope.clone())
            }
            Some(_) => NamedScope::Unknown,
        };
        Some(Self { pid, start, scope })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Gone,
    Alive,
    Elsewhere,
    Unknown,
}

fn boot_identity() -> Option<String> {
    static BOOT: OnceLock<String> = OnceLock::new();
    if let Some(boot) = BOOT.get() {
        return Some(boot.clone());
    }
    let boot = read_boot_identity()?;
    Some(BOOT.get_or_init(|| boot).clone())
}

fn read_boot_identity() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        use std::time::Duration;

        let mut command = Command::new("/usr/sbin/sysctl");
        command.args(["-n", "kern.bootsessionuuid"]);
        let (status, output) =
            crate::bounded_command::run_bounded(&mut command, Duration::from_secs(2))?;
        let boot = output.trim();
        if !status.success()
            || boot.len() != 36
            || !boot
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        {
            return None;
        }
        Some(boot.to_owned())
    }
    #[cfg(not(target_os = "macos"))]
    {
        read_recovery_clock().map(|clock| clock.boot_id)
    }
}

/// The boot and creation identity of a PID, or no proof when either is unreadable.
pub fn process_start(pid: u32) -> Option<String> {
    let start = get_process_start_identity(pid)?;
    #[cfg(target_os = "macos")]
    if !start.starts_with("proc-start-epoch:") {
        return None;
    }
    #[cfg(target_os = "windows")]
    let start = format!(
        "win32-creation-filetime:{}",
        start.strip_prefix("windows-process-creation-filetime:")?
    );
    let boot = boot_identity()?;
    Some(format!("{boot}:{start}"))
}

fn read_scope() -> Option<String> {
    let boot = boot_identity()?;
    #[cfg(target_os = "linux")]
    {
        let namespace = std::fs::read_link("/proc/self/ns/pid").ok()?;
        let namespace = namespace.to_str()?;
        let inode = namespace.strip_prefix("pid:[")?.strip_suffix(']')?;
        if inode.is_empty() || !inode.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(format!("{boot}:pid-ns:{inode}"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Some(boot)
    }
}

/// The current process-number space, read once per process like upstream; an unreadable
/// identity is never treated as an absent field.
pub fn process_scope() -> Option<String> {
    static SCOPE: OnceLock<Option<String>> = OnceLock::new();
    SCOPE.get_or_init(read_scope).clone()
}

#[cfg(unix)]
fn pid_liveness(pid: u32) -> ProcessLiveness {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    let Ok(pid) = i32::try_from(pid) else {
        return ProcessLiveness::Unknown;
    };
    if pid == 0 {
        return ProcessLiveness::Unknown;
    }
    match kill(Pid::from_raw(pid), None) {
        Ok(()) | Err(Errno::EPERM) => ProcessLiveness::Alive,
        Err(Errno::ESRCH) => ProcessLiveness::Dead,
        Err(_) => ProcessLiveness::Unknown,
    }
}

#[cfg(not(unix))]
fn pid_liveness(pid: u32) -> ProcessLiveness {
    memory_core::locks::get_pid_liveness(pid)
}

fn judge(
    named: &NamedProcess,
    own: Option<&str>,
    liveness: impl FnOnce(u32) -> ProcessLiveness,
    start_of: impl FnOnce(u32) -> Option<String>,
) -> ProcessState {
    let legacy = match &named.scope {
        NamedScope::Absent => true,
        NamedScope::Unknown => return ProcessState::Unknown,
        NamedScope::Known(scope) => match own {
            None => return ProcessState::Unknown,
            Some(own) if own != scope.as_str() => return ProcessState::Elsewhere,
            Some(_) => false,
        },
    };
    let confirmed_alive = match liveness(named.pid) {
        ProcessLiveness::Dead => return ProcessState::Gone,
        ProcessLiveness::Alive => true,
        ProcessLiveness::Unknown => false,
    };
    let Some(expected) = named.start.as_deref() else {
        return if legacy && confirmed_alive {
            ProcessState::Alive
        } else {
            ProcessState::Unknown
        };
    };
    match start_of(named.pid) {
        Some(actual) if actual != expected => ProcessState::Gone,
        Some(_) => ProcessState::Alive,
        None if legacy && confirmed_alive => ProcessState::Alive,
        None => ProcessState::Unknown,
    }
}

/// Judges a process only inside the reader's process-number space.
pub fn process_state(named: &NamedProcess, own: Option<&str>) -> ProcessState {
    process_state_with(named, own, process_start)
}

/// As `process_state`, with a caller-provided process-start reader.
pub fn process_state_with(
    named: &NamedProcess,
    own: Option<&str>,
    start_of: impl FnOnce(u32) -> Option<String>,
) -> ProcessState {
    judge(named, own, pid_liveness, start_of)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreadable_or_foreign_scope_never_proves_a_process_gone() {
        let mut named = NamedProcess {
            pid: 123,
            start: None,
            scope: NamedScope::Unknown,
        };
        let dead = |_| ProcessLiveness::Dead;
        assert_eq!(
            judge(&named, Some("here"), dead, |_| None),
            ProcessState::Unknown
        );
        named.scope = NamedScope::Known("there".into());
        assert_eq!(judge(&named, None, dead, |_| None), ProcessState::Unknown);
        assert_eq!(
            judge(&named, Some("here"), dead, |_| None),
            ProcessState::Elsewhere
        );
        assert_eq!(
            judge(&named, Some("there"), dead, |_| None),
            ProcessState::Gone
        );
    }

    #[test]
    fn a_legacy_process_uses_its_pid_without_conflating_null_scope() {
        let mut named = NamedProcess {
            pid: 123,
            start: None,
            scope: NamedScope::Absent,
        };
        let alive = |_| ProcessLiveness::Alive;
        assert_eq!(judge(&named, None, alive, |_| None), ProcessState::Alive);
        named.start = Some("old".into());
        assert_eq!(judge(&named, None, alive, |_| None), ProcessState::Alive);
        assert_eq!(
            judge(&named, None, alive, |_| Some("new".into())),
            ProcessState::Gone
        );
        named.scope = NamedScope::Unknown;
        assert_eq!(judge(&named, None, alive, |_| None), ProcessState::Unknown);
    }

    #[test]
    fn a_pid_whose_liveness_cannot_be_read_is_never_called_alive_without_a_matching_start() {
        let unreadable = |_| ProcessLiveness::Unknown;
        for scope in [NamedScope::Absent, NamedScope::Known("here".to_owned())] {
            let mut named = NamedProcess {
                pid: 123,
                start: None,
                scope,
            };
            assert_eq!(
                judge(&named, Some("here"), unreadable, |_| None),
                ProcessState::Unknown
            );
            named.start = Some("boot:start".to_owned());
            assert_eq!(
                judge(&named, Some("here"), unreadable, |_| None),
                ProcessState::Unknown
            );
            assert_eq!(
                judge(&named, Some("here"), unreadable, |_| Some(
                    "boot:start".into()
                )),
                ProcessState::Alive
            );
            assert_eq!(
                judge(&named, Some("here"), unreadable, |_| Some(
                    "boot:other".into()
                )),
                ProcessState::Gone
            );
        }
    }
}
