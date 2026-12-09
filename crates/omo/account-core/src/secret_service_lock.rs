//! omo `packages/account-core/src/secret-service-lock.ts`: whether a Linux Secret Service exists and
//! whether its default collection is locked, asked over the session bus before any secret call
//! (#7185b, #13640 review M1). A locked collection is never touched, because libsecret answers it by
//! opening an unlock prompt; no Secret Service at all is the one answer that sends the sign-in to the
//! state file, and a probe that cannot answer asks libsecret directly as it did before the probe.

#[cfg(target_os = "linux")]
use std::{process::Command, time::Duration};

#[cfg(target_os = "linux")]
use crate::bounded_command::run_bounded_with_stderr;

/// `Absent`: no session bus, or nothing owns `org.freedesktop.secrets`, so the sign-in lives in the
/// state file. `Unknown`: the probe could not answer (no gdbus, a bus that did not reply, no default
/// collection). The store asks this before every keyring path; `Locked` never falls back to the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretServiceLockState {
    Locked,
    Unlocked,
    Absent,
    Unknown,
}

pub type SecretServiceLockProbe = fn() -> SecretServiceLockState;

#[cfg(target_os = "linux")]
const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";
/// The first call can D-Bus-activate gnome-keyring-daemon, slow on a cold or loaded session.
#[cfg(target_os = "linux")]
const PROBE_TIMEOUT_MS: u64 = 10_000;
/// The Unlock request goes to a service that has just answered, so it needs no activation time.
#[cfg(target_os = "linux")]
const UNLOCK_TIMEOUT_MS: u64 = 5_000;

/// `<true>` is a locked default collection, `<false>` an unlocked one; any other text answers nothing.
#[must_use]
pub fn parse_locked_reply(stdout: &str) -> Option<SecretServiceLockState> {
    let after_open = stdout.get(stdout.find('<')? + 1..)?;
    let word = after_open.get(..after_open.find('>')?)?.trim();
    match word {
        "true" => Some(SecretServiceLockState::Locked),
        "false" => Some(SecretServiceLockState::Unlocked),
        _ => None,
    }
}

/// Only two gdbus answers prove there is no Secret Service: no session bus at all, or a bus where
/// nothing owns or can activate that name. A bus that refuses this process (another user's address
/// under `sudo -u`), a refused connection, a timeout or any other failure leaves the question open, so
/// a running keyring is never bypassed for the file (#13640 review M1).
#[must_use]
pub fn classify_probe_failure(stderr: &str) -> SecretServiceLockState {
    let no_bus = stderr.lines().any(|line| {
        line.starts_with("Error connecting: ")
            && (line.contains("Could not connect: No such file or directory")
                || line.contains("Cannot autolaunch D-Bus without X11 $DISPLAY")
                || (line.contains("Failed to execute child process")
                    && line.contains("dbus-launch")
                    && line.contains("(No such file or directory)")))
    });
    let unowned = stderr.contains("org.freedesktop.DBus.Error.ServiceUnknown")
        || stderr.contains("org.freedesktop.DBus.Error.NameHasNoOwner");
    if no_bus || unowned {
        SecretServiceLockState::Absent
    } else {
        SecretServiceLockState::Unknown
    }
}

/// `Service.Unlock` answers (unlocked objects, prompt). A prompt of `/` means the request finished with
/// nobody asked (a keyring with an empty password, #14039). The object list is not compared: a service
/// may answer the alias with the real collection path, or list nothing because another client unlocked
/// it first, so `Locked` is read again instead.
#[cfg(target_os = "linux")]
fn finished_without_prompt(stdout: &str) -> bool {
    stdout
        .trim_end()
        .strip_suffix(')')
        .is_some_and(|head| head.trim_end().ends_with("objectpath '/'"))
}

#[cfg(target_os = "linux")]
enum GdbusAnswer {
    Reply(String),
    Failed(String),
    Unknown,
}

/// One `gdbus call` on the session bus. `LC_ALL=C` keeps the "Error connecting:" prefix the
/// classification reads in English; a missing gdbus and a call past its bound both answer nothing
/// about the keyring.
#[cfg(target_os = "linux")]
fn gdbus(args: &[&str], timeout_ms: u64) -> GdbusAnswer {
    let mut command = Command::new("gdbus");
    command
        .arg("call")
        .arg("--session")
        .arg("--dest")
        .arg("org.freedesktop.secrets")
        .args(args)
        .env("LC_ALL", "C");
    let Some((status, stdout, stderr)) =
        run_bounded_with_stderr(&mut command, Duration::from_millis(timeout_ms))
    else {
        return GdbusAnswer::Unknown;
    };
    if status.success() {
        GdbusAnswer::Reply(stdout)
    } else {
        GdbusAnswer::Failed(stderr)
    }
}

#[cfg(target_os = "linux")]
fn read_locked(timeout_ms: u64) -> SecretServiceLockState {
    let answer = gdbus(
        &[
            "--object-path",
            DEFAULT_COLLECTION,
            "--method",
            "org.freedesktop.DBus.Properties.Get",
            "org.freedesktop.Secret.Collection",
            "Locked",
        ],
        timeout_ms,
    );
    match answer {
        GdbusAnswer::Unknown => SecretServiceLockState::Unknown,
        GdbusAnswer::Reply(stdout) => {
            parse_locked_reply(&stdout).unwrap_or(SecretServiceLockState::Unknown)
        }
        GdbusAnswer::Failed(stderr) => classify_probe_failure(&stderr),
    }
}

/// A locked default collection is first asked to unlock without a prompt; it stays `Locked` when that
/// needs a prompt, fails, or does not answer in time, so no dialog ever opens and nothing falls back to
/// a file. A returned prompt object is deliberately neither run nor dismissed: the service drops it
/// when this gdbus call disconnects.
#[cfg(target_os = "linux")]
#[must_use]
pub fn probe_secret_service_lock() -> SecretServiceLockState {
    let state = read_locked(PROBE_TIMEOUT_MS);
    if state != SecretServiceLockState::Locked {
        return state;
    }
    let collections = format!("['{DEFAULT_COLLECTION}']");
    let unlock = gdbus(
        &[
            "--object-path",
            "/org/freedesktop/secrets",
            "--method",
            "org.freedesktop.Secret.Service.Unlock",
            &collections,
        ],
        UNLOCK_TIMEOUT_MS,
    );
    match unlock {
        GdbusAnswer::Reply(stdout) if finished_without_prompt(&stdout) => {}
        _ => return SecretServiceLockState::Locked,
    }
    if read_locked(UNLOCK_TIMEOUT_MS) == SecretServiceLockState::Unlocked {
        SecretServiceLockState::Unlocked
    } else {
        SecretServiceLockState::Locked
    }
}

/// Off Linux there is no Secret Service to ask, and that is not proof of absence either.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn probe_secret_service_lock() -> SecretServiceLockState {
    SecretServiceLockState::Unknown
}
