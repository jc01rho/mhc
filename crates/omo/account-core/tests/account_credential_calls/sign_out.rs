use std::cell::RefCell;

use account_core::calls::audit::{AuditLog, AuditOperation, AuditOutcome, CallFailure, Capability};
use account_core::calls::sign_out::{SignOutDependencies, SignOutSession, account_sign_out};

struct Session {
    revoked: bool,
    locked: bool,
}

impl SignOutSession for Session {
    fn logout(&self) -> Result<bool, CallFailure> {
        if self.locked {
            return Err(CallFailure::KeychainLocked(
                "the keychain is locked".to_string(),
            ));
        }
        Ok(self.revoked)
    }
}

struct UnwritableLog {
    ended: RefCell<Vec<String>>,
}

struct UnwritableOperation {
    ended: RefCell<Vec<String>>,
}

impl AuditOperation for UnwritableOperation {
    fn recorded(&self) -> bool {
        true
    }

    fn end(self: Box<Self>, outcome: AuditOutcome, code: Option<&str>) -> bool {
        self.ended.borrow_mut().push(match code {
            Some(code) => format!("{} {code}", outcome.as_str()),
            None => outcome.as_str().to_string(),
        });
        false
    }
}

impl AuditLog for UnwritableLog {
    fn begin(&self, _capability: Capability) -> Box<dyn AuditOperation> {
        Box::new(UnwritableOperation {
            ended: self.ended.clone(),
        })
    }

    fn refused(&self, _capability: Capability, _code: &str) -> bool {
        false
    }
}

#[test]
fn given_a_confirmed_revoke_then_the_answer_says_signed_out_and_revoked_with_the_record_closed_ok()
{
    let session = Session {
        revoked: true,
        locked: false,
    };
    let ended = RefCell::new(Vec::new());
    let log = UnwritableLog {
        ended: ended.clone(),
    };
    let deps = SignOutDependencies {
        session: &session,
        custody: Some(&log),
    };
    let answer = account_sign_out(&deps).expect("signed out");
    assert!(answer.value.signed_out);
    assert!(answer.value.revoked);
    assert!(!answer.audit_unavailable);
    assert_eq!(*ended.borrow(), vec!["ok".to_string()]);
}

#[test]
fn given_an_unconfirmed_revoke_then_the_record_says_partial_and_names_the_unconfirmed_revoke() {
    let session = Session {
        revoked: false,
        locked: false,
    };
    let ended = RefCell::new(Vec::new());
    let log = UnwritableLog {
        ended: ended.clone(),
    };
    let deps = SignOutDependencies {
        session: &session,
        custody: Some(&log),
    };
    let answer = account_sign_out(&deps).expect("signed out");
    assert!(!answer.value.revoked);
    assert_eq!(
        *ended.borrow(),
        vec!["partial revoke_unconfirmed".to_string()]
    );
}

#[test]
fn given_a_locked_keychain_then_the_failure_is_raised_and_the_record_closed_as_failed() {
    let session = Session {
        revoked: false,
        locked: true,
    };
    let ended = RefCell::new(Vec::new());
    let log = UnwritableLog {
        ended: ended.clone(),
    };
    let deps = SignOutDependencies {
        session: &session,
        custody: Some(&log),
    };
    let error = account_sign_out(&deps).expect_err("locked");
    assert_eq!(error.code(), "credential_store_locked");
    assert_eq!(
        *ended.borrow(),
        vec!["failed credential_store_locked".to_string()]
    );
}

#[test]
fn given_no_custody_log_then_the_answer_is_the_sign_out_unmarked() {
    let session = Session {
        revoked: true,
        locked: false,
    };
    let deps = SignOutDependencies {
        session: &session,
        custody: None,
    };
    let answer = account_sign_out(&deps).expect("signed out");
    assert!(answer.value.revoked);
    assert!(!answer.audit_unavailable);
}
