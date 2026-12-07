//! omo `packages/account-core/src/calls/custody-log.ts`, the part every custody-bearing call reaches: the
//! `CustodyLog` it writes `started` and `terminal` records through, and `audited`, the wrapper that runs a call
//! between them.
//!
//! The custody log's own storage (its file, lock, recovery and owner-only protection) is another slice. These calls
//! take it as the [`AuditLog`] port, as the TS calls take the `CustodyLog` type structurally; the slice that ports
//! `custody-log.ts` implements [`AuditLog`] for its log and may then replace this module's [`audited`] with its own.

use super::outcome::{CallOutcome, Refusal};

/// `CustodyCapability`: the custody-bearing calls this slice owns, by their SDK names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    SignIn,
    SignOut,
    Forget,
    StoreEnable,
    StoreDisable,
    Adopt,
    CredentialsHandOver,
}

impl Capability {
    pub fn as_str(&self) -> &'static str {
        match self {
            Capability::SignIn => "account.signIn",
            Capability::SignOut => "account.signOut",
            Capability::Forget => "account.forget",
            Capability::StoreEnable => "account.store.enable",
            Capability::StoreDisable => "account.store.disable",
            Capability::Adopt => "account.adopt",
            Capability::CredentialsHandOver => "account.credentials.handOver",
        }
    }
}

/// `CustodyOutcome`, without `interrupted`, which only the log's own recovery step writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditOutcome {
    Ok,
    Refused,
    Cancelled,
    Partial,
    Failed,
}

impl AuditOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            AuditOutcome::Ok => "ok",
            AuditOutcome::Refused => "refused",
            AuditOutcome::Cancelled => "cancelled",
            AuditOutcome::Partial => "partial",
            AuditOutcome::Failed => "failed",
        }
    }
}

/// `CustodyOperation`: one started operation.
pub trait AuditOperation {
    /// Whether the `started` record was written.
    fn recorded(&self) -> bool;
    /// Writes the `terminal` record; answers whether it was written.
    fn end(self: Box<Self>, outcome: AuditOutcome, code: Option<&str>) -> bool;
}

/// `CustodyLog`: what a custody-bearing call writes through.
pub trait AuditLog {
    fn begin(&self, capability: Capability) -> Box<dyn AuditOperation>;
    /// A call refused before it ran (the root's boundary): one terminal `refused` record with the refusal's code.
    fn refused(&self, capability: Capability, code: &str) -> bool;
}

/// A failure a custody-bearing call can raise; its code is what the terminal record stores
/// (`failureCode` in `custody-log.ts`).
pub trait AuditFailure {
    fn code(&self) -> &'static str;
}

/// What a call's port raises instead of answering: the credential store, the keychain or the session failed.
/// `message` is the lower layer's own words and never carries a credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallFailure {
    /// `KeychainLockedError`.
    KeychainLocked(String),
    /// `CredentialStoreError`.
    CredentialStore(String),
    /// `InvalidCredentialState`: the stored credential does not parse.
    InvalidCredentialState(String),
    Other(String),
}

impl CallFailure {
    pub fn message(&self) -> &str {
        match self {
            CallFailure::KeychainLocked(message)
            | CallFailure::CredentialStore(message)
            | CallFailure::InvalidCredentialState(message)
            | CallFailure::Other(message) => message,
        }
    }
}

impl std::fmt::Display for CallFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for CallFailure {}

impl AuditFailure for CallFailure {
    fn code(&self) -> &'static str {
        match self {
            CallFailure::KeychainLocked(_) => "credential_store_locked",
            CallFailure::CredentialStore(_) => "credential_store_unavailable",
            CallFailure::InvalidCredentialState(_) | CallFailure::Other(_) => "internal_error",
        }
    }
}

/// What a CLI prints when a custody-bearing call ran but its custody record could not be written (8.2).
pub const AUDIT_UNAVAILABLE_NOTE: &str =
    "omo: the custody log could not be written, so this change is not recorded in it.";

/// `Audited<Value>`: a custody-bearing call's value, marked when a custody record could not be written; the call
/// ran as it always has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audited<Value> {
    pub value: Value,
    pub audit_unavailable: bool,
}

impl<Value> Audited<Value> {
    pub fn plain(value: Value) -> Self {
        Self {
            value,
            audit_unavailable: false,
        }
    }
}

/// `ValueOutcome`: how a call's value reads in its terminal record, where `ok` alone does not say it (a revoke
/// left unconfirmed).
pub type ValueOutcome<'a, Value> = &'a dyn Fn(&Value) -> (AuditOutcome, Option<String>);

/// Runs a custody-bearing call between its `started` and `terminal` records; a failure is recorded, then returned
/// to the caller unchanged.
pub fn audited<Value, R, Failure>(
    log: Option<&dyn AuditLog>,
    capability: Capability,
    run: impl FnOnce() -> Result<CallOutcome<Value, R>, Failure>,
    value_outcome: Option<ValueOutcome<'_, Value>>,
) -> Result<CallOutcome<Audited<Value>, R>, Failure>
where
    R: Refusal,
    Failure: AuditFailure,
{
    let Some(log) = log else {
        return run().map(|outcome| match outcome {
            CallOutcome::Ok(value) => CallOutcome::Ok(Audited::plain(value)),
            CallOutcome::Refused(refusal) => CallOutcome::Refused(refusal),
        });
    };
    let operation = log.begin(capability);
    let recorded = operation.recorded();
    let outcome = match run() {
        Ok(outcome) => outcome,
        Err(error) => {
            operation.end(AuditOutcome::Failed, Some(error.code()));
            return Err(error);
        }
    };
    let (read, code) = match &outcome {
        CallOutcome::Ok(value) => match value_outcome {
            Some(read) => read(value),
            None => (AuditOutcome::Ok, None),
        },
        CallOutcome::Refused(refusal) if refusal.code() == "cancelled" => {
            (AuditOutcome::Cancelled, Some(refusal.code().to_owned()))
        }
        CallOutcome::Refused(refusal) => (AuditOutcome::Refused, Some(refusal.code().to_owned())),
    };
    let ended = operation.end(read, code.as_deref());
    Ok(match outcome {
        CallOutcome::Ok(value) => CallOutcome::Ok(Audited {
            value,
            audit_unavailable: !(recorded && ended),
        }),
        CallOutcome::Refused(refusal) => CallOutcome::Refused(refusal),
    })
}
