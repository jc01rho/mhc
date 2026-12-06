//! omo `packages/account-core/src/credential-lock.ts` (pure parts): the per-origin lock
//! paths, the stale bound, and the holder messages. The async `withCredentialLock` queue
//! needs tokio task-locals plus team-core's `with_lock`, and the busy-holder message needs
//! `getProcessCommandName`; both are open scope for a later slice.

use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;
use sha2::{Digest, Sha256};

use crate::account_home::{account_home, lock_directory_in};
use crate::protocol::{SignInError, service_origin};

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
