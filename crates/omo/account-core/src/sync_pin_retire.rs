//! omo `packages/account-core/src/sync-pin-retire.ts`: the one `beforeKeysDiscarded` every
//! production session passes (#12280). When this machine discards a principal's private keys,
//! the memory-sync trust pin that principal earned is retired by rename, so a later join pins
//! only through a ceremony. It never fails: a pin it cannot retire is logged and the discard
//! goes on (the degraded outcome is a stale pin, never a stalled sign-out).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use memory_core::sync::crypto::trust_pin::{TrustPinError, forget_trust_anchor};

use crate::session::{BeforeKeysDiscarded, DiscardedCredential};

type PinDir = Box<dyn Fn() -> PathBuf + Send + Sync>;
type LogLine = Box<dyn Fn(&str) + Send + Sync>;

/// Whether any account has a live (not retired) pin under `pin_dir` (`hasLiveTrustAnchor`). A
/// directory that cannot be read holds none, as the hook's `.catch(() => false)` reads it.
fn has_live_trust_anchor(pin_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(pin_dir.join("trust-anchor")) else {
        return false;
    };
    entries
        .filter_map(Result::ok)
        .any(|entry| !entry.file_name().to_string_lossy().contains(".retired-"))
}

/// `reason`: the error's `code` when it has one (the errno name for the cases a rename can
/// fail with), else `unknown`.
fn reason(error: &TrustPinError) -> &'static str {
    match error {
        TrustPinError::Io(error) => match error.kind() {
            io::ErrorKind::PermissionDenied => "EACCES",
            io::ErrorKind::NotFound => "ENOENT",
            io::ErrorKind::AlreadyExists => "EEXIST",
            io::ErrorKind::ReadOnlyFilesystem => "EROFS",
            io::ErrorKind::NotADirectory => "ENOTDIR",
            io::ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
            _ => "unknown",
        },
        TrustPinError::Refused(_) | TrustPinError::Entropy => "unknown",
    }
}

pub struct SyncPinRetire {
    pin_dir: PinDir,
    log: LogLine,
}

/// `retireSyncPinOnDiscard`: `pin_dir` is the trust-pin directory of the memory root the caller
/// already resolves, `log` the caller's own logger (one line per pin it could not retire).
pub fn retire_sync_pin_on_discard(
    pin_dir: impl Fn() -> PathBuf + Send + Sync + 'static,
    log: impl Fn(&str) + Send + Sync + 'static,
) -> SyncPinRetire {
    SyncPinRetire {
        pin_dir: Box::new(pin_dir),
        log: Box::new(log),
    }
}

impl SyncPinRetire {
    fn live_pin(&self) -> bool {
        has_live_trust_anchor(&(self.pin_dir)())
    }
}

impl BeforeKeysDiscarded for SyncPinRetire {
    fn discarded(&self, discarded: &DiscardedCredential) {
        let (owner, account_id) = match discarded {
            DiscardedCredential::Unreadable => {
                // Nothing is left in place when this machine holds no live pin, so nothing is reported.
                if self.live_pin() {
                    (self.log)(
                        "memory sync: a stored sign-in could not be read when its keys were discarded; its sync pin was left in place",
                    );
                }
                return;
            }
            DiscardedCredential::Credential {
                owner, account_id, ..
            } => (owner, account_id),
        };
        let account = owner
            .as_ref()
            .map(|owner| owner.account_id.as_str())
            .or(account_id.as_deref());
        let Some(account) = account else {
            // A sign-in that names no account usually never ran `omo sync` here: no live pin,
            // nothing to say. A live pin left here (a legacy sign-in whose account the service
            // could not be asked for) is kept, and the user is told how to clear it, since
            // `omo account show` keeps answering `joined` for it (#13662). The live pin may as
            // well belong to another account still signed in here (the desktop's), which only
            // the user can tell apart, so the line says so.
            if self.live_pin() {
                (self.log)(
                    "memory sync: the account of this sign-in is unknown, so a sync pin was kept; if it belongs to this sign-in's account, clear it with `omo account retire-sync --account <id>`. Do not retire the pin of an account that is still signed in here, such as the desktop's.",
                );
            }
            return;
        };
        if let Err(error) = forget_trust_anchor(&(self.pin_dir)(), account) {
            (self.log)(&format!(
                "memory sync: the sync pin could not be retired ({}); it was left in place",
                reason(&error)
            ));
        }
    }

    /// A pin earned before the account was stamped on the credential: every discard reads the
    /// account from the service first.
    fn wants_account(&self) -> bool {
        self.live_pin()
    }
}
