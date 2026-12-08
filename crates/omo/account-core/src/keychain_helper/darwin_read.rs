//! omo packages/account-core/src/keychain-helper/darwin-read.ts: design 3.2 for one read, including
//! the two product calls of the addendum (rows 8b and 9b).

use super::access::HelperAccess;
use super::approval_cache::{ApprovalAnswer, ApprovalCache, ItemAttributes};
use super::client::{HelperCall, HelperError, HelperReply, HelperVerb};
use super::dedicated_store::dedicated_store_refusal;
use super::process_state::process_approval_cache;
use super::prompt_lock::PromptLockGuard;

/// Which identity the value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadSource {
    Owned,
    OwnedUnmarked,
    OwnIdentity,
    Approved,
}

/// One read's answer.
#[derive(Debug, Clone, PartialEq)]
pub enum ReadResult {
    Value {
        value: String,
        source: ReadSource,
        reply: HelperReply,
    },
    Missing {
        reply: HelperReply,
    },
}

impl ReadResult {
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        match self {
            Self::Value { value, .. } => Some(value),
            Self::Missing { .. } => None,
        }
    }
}

/// Row 8b (addendum, PRODUCT CALL, recommended default): the item's creator is gone and the only
/// dialog left would be the login-password kind. `ReLogin` reads as signed out so the user signs in
/// again (save then retires the old item); `PasswordDialog` asks anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row8bChoice {
    ReLogin,
    PasswordDialog,
}

pub const ROW_8B_DEFAULT: Row8bChoice = Row8bChoice::ReLogin;

/// Why a read failed, as the keystore's own mapping needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFailure {
    Locked,
    Store,
    Pending,
    Denied,
    Acl,
    Dedicated,
    InteractionUnavailable,
}

/// Shown when the keychain is unlocked but this program is not on the item's access list.
pub const ACL_DENIAL_MESSAGE: &str = "macOS Keychain refused access because this program is not on the sign-in's access list. The keychain is unlocked. Remove the omo-cli item in Keychain Access, then sign in again.";

/// The one read error: its failure kind and the sentence the user acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperReadError {
    pub failure: ReadFailure,
    pub message: String,
}

impl HelperReadError {
    #[must_use]
    pub fn new(failure: ReadFailure, message: impl Into<String>) -> Self {
        Self {
            failure,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for HelperReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HelperReadError {}

/// The one dialog's machine-wide lock, taken with zero wait.
pub type TakePromptLock = dyn Fn() -> Option<PromptLockGuard> + Send + Sync;

/// Everything one read needs, as the store hands it over.
pub struct DarwinReadDeps {
    pub account: String,
    pub access: HelperAccess,
    /// This process's own identity, interaction off: the value, `None` when missing.
    pub own_silent_get: Box<dyn Fn() -> Result<Option<String>, HelperReadError> + Send + Sync>,
    pub cache: ApprovalCache,
    /// R4: the machine-wide prompt lock, taken with zero wait; `None` when another process holds it.
    pub take_prompt_lock: Box<TakePromptLock>,
    /// Asks the side that created the item to migrate it before any prompt; true when that ran.
    pub hand_off: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    pub no_dialog: bool,
    pub background: bool,
    pub row8b: Option<Row8bChoice>,
}

fn failure(reply: &HelperReply) -> HelperReadError {
    if let Some(dedicated) =
        dedicated_store_refusal(reply, &super::dedicated_store::account_home_directory())
    {
        return HelperReadError::new(ReadFailure::Dedicated, dedicated);
    }
    match reply.error {
        Some(HelperError::Locked) => {
            HelperReadError::new(ReadFailure::Locked, "The keychain is locked.")
        }
        Some(HelperError::Acl) => HelperReadError::new(ReadFailure::Acl, ACL_DENIAL_MESSAGE),
        other => HelperReadError::new(
            ReadFailure::Store,
            format!(
                "The keychain helper answered {}.",
                other.map_or("unexpectedly", |error| match error {
                    HelperError::Locked => "locked",
                    HelperError::Store => "store",
                    HelperError::NotOwned => "not-owned",
                    HelperError::Exists => "exists",
                    HelperError::Missing => "missing",
                    HelperError::Denied => "denied",
                    HelperError::Refused => "refused",
                    HelperError::Acl => "acl",
                    HelperError::StoreRefused => "store-refused",
                })
            ),
        ),
    }
}

fn approve_once(deps: &DarwinReadDeps) -> Result<ApprovalAnswer, HelperReadError> {
    // Rows 12, 13: a reader in this process attaches to the approve already running here, whichever
    // backend started it. The cache's own gate serializes the call and publishes its answer.
    let Some(guard) = (deps.take_prompt_lock)() else {
        return Err(HelperReadError::new(
            ReadFailure::Pending,
            "Another omo process is waiting for your keychain approval.",
        ));
    };
    let answer = deps.cache.approve(&deps.account, || {
        let call = HelperCall::new(HelperVerb::Approve, &deps.account);
        let reply = deps
            .access
            .call(&call, None)
            .map_err(|error| HelperReadError::new(ReadFailure::Store, error.to_string()))?;
        approval_from_reply(&reply)
    });
    drop(guard);
    answer
}

/// Turns one `approve` reply into the cache's answer.
pub fn approval_from_reply(reply: &HelperReply) -> Result<ApprovalAnswer, HelperReadError> {
    if reply.missing == Some(true) {
        return Ok(ApprovalAnswer::Missing);
    }
    if reply.error == Some(HelperError::Denied) {
        return Ok(ApprovalAnswer::Denied);
    }
    match (reply.error, reply.value.as_ref(), reply.cdat, reply.mdat) {
        (None, Some(value), Some(cdat), Some(mdat)) => Ok(ApprovalAnswer::Approved {
            value: value.clone(),
            attributes: ItemAttributes { cdat, mdat },
        }),
        _ => Err(failure(reply)),
    }
}

/// Design 3.2 for one read: the helper's read; for an item another identity owns, this process's own
/// silent read, then the process's validated approval, then (outside the session lock only) the
/// creator hand-off and at most one plain `approve` dialog. A login-password dialog is never shown
/// (addendum Q2): such an item reads per row 8b.
pub fn read_through_helper(
    deps: &DarwinReadDeps,
    allow_prompt: bool,
) -> Result<ReadResult, HelperReadError> {
    let call = HelperCall::new(HelperVerb::Read, &deps.account);
    let reply = deps
        .access
        .call(&call, None)
        .map_err(|error| HelperReadError::new(ReadFailure::Store, error.to_string()))?;
    if reply.error.is_some() {
        return Err(failure(&reply));
    }
    if reply.missing == Some(true) {
        return Ok(ReadResult::Missing { reply });
    }
    if reply.owned == Some(true)
        && let Some(value) = reply.value.clone()
    {
        let source = if reply.marker == Some(true) || reply.recover == Some(true) {
            ReadSource::Owned
        } else {
            ReadSource::OwnedUnmarked
        };
        return Ok(ReadResult::Value {
            value,
            source,
            reply,
        });
    }
    if let Ok(Some(own)) = (deps.own_silent_get)() {
        return Ok(ReadResult::Value {
            value: own,
            source: ReadSource::OwnIdentity,
            reply,
        });
    }
    let (Some(cdat), Some(mdat)) = (reply.cdat, reply.mdat) else {
        return Err(failure(&reply));
    };
    if let Some(cached) = deps
        .cache
        .consume(&deps.account, &ItemAttributes { cdat, mdat })
    {
        return Ok(ReadResult::Value {
            value: cached,
            source: ReadSource::Approved,
            reply,
        });
    }
    let relogin_instead = reply.partition != Some(super::client::Partition::Ours)
        && reply.partition != Some(super::client::Partition::None)
        && (deps.row8b.unwrap_or(ROW_8B_DEFAULT)) == Row8bChoice::ReLogin;
    if !allow_prompt {
        if relogin_instead {
            return Ok(ReadResult::Missing { reply });
        }
        return Err(HelperReadError::new(
            ReadFailure::Pending,
            "The keychain needs your approval; run an omo command in a terminal.",
        ));
    }
    if deps.background && deps.cache.denied_for_background() {
        return Err(HelperReadError::new(
            ReadFailure::Pending,
            "Keychain access was denied; run an omo command in a terminal to approve it.",
        ));
    }
    if relogin_instead {
        return Ok(ReadResult::Missing { reply });
    }
    // A hand-off child exists only to move the item silently; it never shows a dialog of its own (one
    // dialog in total).
    if deps.no_dialog {
        return Err(HelperReadError::new(
            ReadFailure::Pending,
            "The keychain hand-off cannot show a dialog.",
        ));
    }
    // Only here, where this process would otherwise show its one dialog, ask the item's creator to move
    // it first.
    if let Some(hand_off) = &deps.hand_off
        && hand_off()
    {
        let after = deps
            .access
            .call(&call, None)
            .map_err(|error| HelperReadError::new(ReadFailure::Store, error.to_string()))?;
        if after.owned == Some(true)
            && let Some(value) = after.value.clone()
        {
            return Ok(ReadResult::Value {
                value,
                source: ReadSource::Owned,
                reply: after,
            });
        }
    }
    match approve_once(deps)? {
        ApprovalAnswer::Approved { value, .. } => Ok(ReadResult::Value {
            value,
            source: ReadSource::Approved,
            reply,
        }),
        ApprovalAnswer::Missing => Ok(ReadResult::Missing { reply }),
        ApprovalAnswer::Denied => Err(HelperReadError::new(
            ReadFailure::Denied,
            "Keychain access was denied.",
        )),
    }
}

/// The process cache, for a caller that has none of its own.
#[must_use]
pub fn default_cache() -> ApprovalCache {
    process_approval_cache().clone()
}
