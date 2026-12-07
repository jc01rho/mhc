//! omo `packages/account-core/src/calls/sign-out.ts`: `account.signOut` — revoke this machine's device and remove the
//! stored credential and device keys. `revoked` is whether the account service confirmed the revoke; the local
//! sign-out happens either way.

use super::audit::{AuditLog, AuditOutcome, Audited, CallFailure, Capability, audited};
use super::outcome::{CallOutcome, Refusal};

/// `account.signOut` has no refusal: its closed set is empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoRefusal {}

impl Refusal for NoRefusal {
    fn code(&self) -> &str {
        match *self {}
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedOut {
    pub signed_out: bool,
    pub revoked: bool,
}

/// `Pick<Session, "logout">`: answers whether the account service confirmed the revoke.
pub trait SignOutSession {
    fn logout(&self) -> Result<bool, CallFailure>;
}

pub struct SignOutDependencies<'a> {
    pub session: &'a dyn SignOutSession,
    pub custody: Option<&'a dyn AuditLog>,
}

pub fn account_sign_out(deps: &SignOutDependencies<'_>) -> Result<Audited<SignedOut>, CallFailure> {
    let read = |value: &SignedOut| {
        if value.revoked {
            (AuditOutcome::Ok, None)
        } else {
            (
                AuditOutcome::Partial,
                Some("revoke_unconfirmed".to_string()),
            )
        }
    };
    let outcome = audited(
        deps.custody,
        Capability::SignOut,
        || -> Result<CallOutcome<SignedOut, NoRefusal>, CallFailure> {
            Ok(CallOutcome::ok(SignedOut {
                signed_out: true,
                revoked: deps.session.logout()?,
            }))
        },
        Some(&read),
    )?;
    match outcome {
        CallOutcome::Ok(value) => Ok(value),
        CallOutcome::Refused(refusal) => match refusal {},
    }
}
