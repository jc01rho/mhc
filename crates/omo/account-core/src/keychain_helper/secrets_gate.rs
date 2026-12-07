//! omo packages/account-core/src/keychain-helper/secrets-gate.ts: every keychain call in the process
//! goes through this one queue (#11262 design 3.2 step 2).
//!
//! Keychain interaction is a process-wide switch: a call that started while another call had turned
//! interaction off would see -25308 and report "locked". So calls run one at a time, each to
//! completion, and a silent call turns interaction off only for its own duration.
//!
//! Upstream flips the switch with bun:ffi against `SecKeychainSetUserInteractionAllowed`. That call is
//! macOS-only FFI, so this port keeps upstream's own answer for a host where the switch cannot be
//! loaded: the queue still serializes, and `silent_secrets` fails with the same sentence instead of
//! risking a dialog.

use super::process_state::keychain_process_state;

/// One keychain call's answer.
pub type SecretsResult<T> = Result<T, SecretsError>;

/// Why a gated call could not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretsError {
    /// Keychain interaction cannot be switched off on this host (upstream's non-darwin answer).
    InteractionUnavailable,
}

impl std::fmt::Display for SecretsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keychain interaction cannot be switched off on this host.")
    }
}

impl std::error::Error for SecretsError {}

/// Runs one keychain call after every earlier one has settled.
pub fn gated_secrets<T, F>(run: F) -> T
where
    F: FnOnce() -> T,
{
    let queue = keychain_process_state().secrets_queue.clone();
    let guard = queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let answer = run();
    drop(guard);
    answer
}

/// The process-wide interaction switch, when this host has one.
///
/// Upstream caches the answer on the process state and answers `null` off darwin. This port has no
/// FFI binding for `SecKeychainSetUserInteractionAllowed`, which is the `null` arm: the caller then
/// refuses rather than run a call that could show a dialog.
#[must_use]
pub fn interaction_switch() -> Option<fn(bool)> {
    None
}

/// Turns interaction back on when it drops, so a call that panics cannot leave the switch off.
struct InteractionOff(fn(bool));

impl Drop for InteractionOff {
    fn drop(&mut self) {
        (self.0)(true);
    }
}

/// As `gated_secrets`, with keychain interaction off for exactly this call: it can never show a
/// dialog.
pub fn silent_secrets<T, F>(run: F) -> SecretsResult<T>
where
    F: FnOnce() -> T,
{
    gated_secrets(|| {
        let Some(set_interaction) = interaction_switch() else {
            return Err(SecretsError::InteractionUnavailable);
        };
        set_interaction(false);
        let _restore = InteractionOff(set_interaction);
        Ok(run())
    })
}
