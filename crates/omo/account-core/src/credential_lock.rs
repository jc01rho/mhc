//! Per-origin credential locking and helper lease handover.

use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;
use sha2::{Digest, Sha256};

use crate::account_home::{account_home, lock_directory_in};
use crate::protocol::{SignInError, service_origin};

#[path = "credential_lock_guard.rs"]
mod guard;
#[path = "credential_lock_holder.rs"]
mod holder;
#[path = "credential_lock_lease.rs"]
mod lease;
#[path = "credential_lock_record.rs"]
mod record;
#[path = "credential_lock_runtime.rs"]
mod runtime;

pub use lease::CredentialLockLease;
pub use runtime::{
    credential_lock_scope, held_credential_lease, held_credential_lease_in, with_credential_lock,
    with_credential_lock_in, with_credential_lock_in_with_clock,
};
pub use team_core::team_state_store::locks::LockClock;

#[derive(Debug)]
pub enum LockError {
    Busy(SignInError),
    InvalidOrigin(SignInError),
    Io(io::Error),
    LeaseLost,
    InvalidHandover(String),
    RegistryPoisoned,
    Combined {
        operation: Box<LockError>,
        cleanup: Box<LockError>,
    },
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy(error) | Self::InvalidOrigin(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "{error}"),
            Self::LeaseLost => f.write_str("credential lock lease was lost"),
            Self::InvalidHandover(message) => f.write_str(message),
            Self::RegistryPoisoned => f.write_str("credential lock registry is poisoned"),
            Self::Combined { operation, cleanup } => {
                write!(f, "{operation}; cleanup also failed: {cleanup}")
            }
        }
    }
}

impl std::error::Error for LockError {}

impl From<io::Error> for LockError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug)]
pub enum CredentialLockError<E> {
    Lock(LockError),
    Action(E),
    ActionAndRelease { action: E, release: LockError },
}

impl<E: fmt::Display> fmt::Display for CredentialLockError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lock(error) => write!(f, "{error}"),
            Self::Action(error) => write!(f, "{error}"),
            Self::ActionAndRelease { action, release } => {
                write!(
                    f,
                    "{action}; credential lock release also failed: {release}"
                )
            }
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for CredentialLockError<E> {}

/// The wait a credential-lock caller bounds its acquire by; the injected [`LockClock`] measures it.
#[derive(Clone, Default)]
pub struct CredentialLockWaitOptions {
    /// The clock the acquire wait's deadline is measured on; the real clock by default (omo 59a3b394a5).
    pub clock: Option<std::sync::Arc<dyn LockClock>>,
    /// True when `clock` is the real clock: the retry wait then sleeps asynchronously through tokio
    /// so a current-thread runtime keeps polling. An injected clock advances its own counter via
    /// `LockClock::sleep` instead. The default (no clock) is the real one.
    pub is_real_time: bool,
}

impl std::fmt::Debug for CredentialLockWaitOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialLockWaitOptions")
            .field("clock", &self.clock.is_some())
            .field("is_real_time", &self.is_real_time)
            .finish()
    }
}

/// A torn or dead-pid record older than this is stale; a live owner is never stale (#12989).
pub const CREDENTIAL_LOCK_STALE_AFTER_MS: i64 = 60_000;
/// The same-process queue bound: a same-process holder that keeps the lock this long is stuck.
pub const IN_PROCESS_WAIT_MS: i64 = 15_000;
pub const IN_PROCESS_POLL_MS: i64 = 50;
/// A keychain helper finishes a mutation it already started within this long (#14029).
pub const HELPER_FINISHING_MS: i64 = 60_000;

/// The one per-origin lock and desktop generation record (account-transport-api v7
/// section 4.1). Never pass a path around instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialLockPaths {
    pub directory: PathBuf,
    pub lock: PathBuf,
    pub desktop_record: PathBuf,
}

pub fn credential_lock_paths(api: &str) -> Result<CredentialLockPaths, SignInError> {
    credential_lock_paths_in(api, &account_home())
}

pub fn credential_lock_paths_in(api: &str, home: &str) -> Result<CredentialLockPaths, SignInError> {
    let origin = service_origin(api)?;
    let digest = Sha256::digest(origin.as_bytes());
    let id: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let directory = lock_directory_in(home);
    Ok(CredentialLockPaths {
        lock: directory.join(format!("{id}.lock")),
        desktop_record: directory.join(format!("{id}.desktop-generation.json")),
        directory,
    })
}

/// `duration`: a millisecond span as "2 hours" / "under a second".
pub fn duration(ms: i64) -> String {
    const UNITS: [(i64, &str); 4] = [
        (86_400_000, "day"),
        (3_600_000, "hour"),
        (60_000, "minute"),
        (1_000, "second"),
    ];
    for (size, unit) in UNITS {
        let count = ms / size;
        if count >= 1 {
            return format!("{count} {unit}{}", if count == 1 { "" } else { "s" });
        }
    }
    "under a second".to_string()
}

/// A holder in this very process kept the lock for the whole wait: a queued caller's bound,
/// or a leaked lease.
pub fn same_process_holder(lock: &str, held_for_ms: i64, pid: u32) -> SignInError {
    SignInError::new(
        format!(
            "This omo process (pid {pid}) has held OmO's sign-in lock ({lock}) for {} in another part of the same command and did not release it. Run the command again, and report it with /bug if it keeps failing.",
            duration(held_for_ms)
        ),
        false,
    )
}

/// The keychain helper's process command name, as upstream's `/(^|-)omo-keychain(-test)?$/`
/// reads it: `omo-keychain` or `omo-keychain-test`, alone or after a `-`-joined prefix. The
/// name is the bare command name `getProcessCommandName` answers; a path never matches.
pub fn is_helper_argv0(name: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(^|-)omo-keychain(-test)?$").expect("static regex"));
    !name.contains(['/', '\\']) && RE.is_match(name)
}
