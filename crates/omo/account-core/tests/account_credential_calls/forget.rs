use std::cell::RefCell;

use account_core::calls::audit::CallFailure;
use account_core::calls::forget::{ForgetDependencies, ForgetSession, account_forget};
use account_core::calls::outcome::CallOutcome;
use account_core::protocol::{Credentials, DeviceRef};

use crate::support::{FakeLog, credential, records};

struct Session {
    touched: RefCell<Vec<String>>,
    current: Option<Credentials>,
    unreadable: bool,
}

impl ForgetSession for Session {
    fn forget(&self) -> Result<(), CallFailure> {
        self.touched.borrow_mut().push("session.forget".to_string());
        Ok(())
    }

    fn update(
        &self,
        action: &mut dyn FnMut(Option<&Credentials>) -> Result<Option<DeviceRef>, CallFailure>,
    ) -> Result<Option<DeviceRef>, CallFailure> {
        self.touched.borrow_mut().push("session.update".to_string());
        if self.unreadable {
            return Err(CallFailure::InvalidCredentialState(
                "unreadable".to_string(),
            ));
        }
        action(self.current.as_ref())
    }

    fn discard(&self, current: &Credentials, cause: &str) -> Result<(), CallFailure> {
        self.touched.borrow_mut().push(format!(
            "session.discard {} {cause}",
            current.grant.device.id
        ));
        Ok(())
    }
}

fn run(
    session: &Session,
    cleared: &RefCell<Vec<String>>,
    records_holder: &crate::support::Records,
    device: Option<&str>,
) -> CallOutcome<
    account_core::calls::audit::Audited<account_core::calls::forget::Forgotten>,
    account_core::calls::forget::ForgetRefusal,
> {
    let log = FakeLog::new(records_holder);
    let deps = ForgetDependencies {
        session,
        clear_store: &|| {
            cleared.borrow_mut().push("store.clear".to_string());
            Ok(())
        },
        device_service: None,
        custody: Some(&log),
    };
    account_forget(&deps, device).expect("the store answered")
}

#[test]
fn given_an_empty_device_then_it_is_refused_as_empty_device_with_one_refused_record_and_nothing_touched()
 {
    let session = Session {
        touched: RefCell::new(Vec::new()),
        current: None,
        unreadable: false,
    };
    let cleared = RefCell::new(Vec::new());
    let records = records();
    let answer = run(&session, &cleared, &records, Some(""));
    assert_eq!(answer.code(), Some("empty_device"));
    assert_eq!(
        *records.borrow(),
        vec!["refused account.forget empty_device".to_string()]
    );
    assert!(session.touched.borrow().is_empty());
    assert!(cleared.borrow().is_empty());
}

#[test]
fn given_nobody_signed_in_then_the_store_is_cleared_and_the_answer_says_forgotten() {
    let session = Session {
        touched: RefCell::new(Vec::new()),
        current: None,
        unreadable: false,
    };
    let cleared = RefCell::new(Vec::new());
    let records = records();
    let answer = run(&session, &cleared, &records, Some("dev-a"));
    let CallOutcome::Ok(audited) = answer else {
        panic!("forgotten")
    };
    assert!(audited.value.forgotten);
    assert_eq!(*cleared.borrow(), vec!["store.clear".to_string()]);
    assert_eq!(
        *session.touched.borrow(),
        vec!["session.update".to_string()]
    );
}

#[test]
fn given_this_device_then_its_keys_are_discarded_as_forgotten_and_the_store_cleared() {
    let session = Session {
        touched: RefCell::new(Vec::new()),
        current: Some(credential("dev-a", "2026-12-31T00:00:00.000Z")),
        unreadable: false,
    };
    let cleared = RefCell::new(Vec::new());
    let records = records();
    let answer = run(&session, &cleared, &records, Some("dev-a"));
    assert!(answer.is_ok());
    assert_eq!(*cleared.borrow(), vec!["store.clear".to_string()]);
    assert_eq!(
        *session.touched.borrow(),
        vec![
            "session.update".to_string(),
            "session.discard dev-a forget".to_string()
        ]
    );
}

#[test]
fn given_another_device_then_it_is_refused_as_other_device_naming_it_and_nothing_is_cleared() {
    let session = Session {
        touched: RefCell::new(Vec::new()),
        current: Some(credential("dev-current", "2026-12-31T00:00:00.000Z")),
        unreadable: false,
    };
    let cleared = RefCell::new(Vec::new());
    let records = records();
    let answer = run(&session, &cleared, &records, Some("dev-a"));
    let CallOutcome::Refused(refusal) = answer else {
        panic!("refused")
    };
    assert_eq!(refusal.code(), "other_device");
    assert!(cleared.borrow().is_empty());
    assert_eq!(
        *session.touched.borrow(),
        vec!["session.update".to_string()]
    );
}

#[test]
fn given_a_stored_credential_that_does_not_parse_then_it_is_refused_as_unreadable_credential_with_the_stores_own_words()
 {
    let session = Session {
        touched: RefCell::new(Vec::new()),
        current: None,
        unreadable: true,
    };
    let cleared = RefCell::new(Vec::new());
    let records = records();
    let answer = run(&session, &cleared, &records, Some("dev-a"));
    assert_eq!(answer.code(), Some("unreadable_credential"));
    assert!(cleared.borrow().is_empty());
}

#[test]
fn given_no_device_at_all_then_the_whole_session_is_forgotten_without_reading_the_store() {
    let session = Session {
        touched: RefCell::new(Vec::new()),
        current: Some(credential("dev-a", "2026-12-31T00:00:00.000Z")),
        unreadable: false,
    };
    let cleared = RefCell::new(Vec::new());
    let records = records();
    let answer = run(&session, &cleared, &records, None);
    assert!(answer.is_ok());
    assert_eq!(
        *session.touched.borrow(),
        vec!["session.forget".to_string()]
    );
    assert!(cleared.borrow().is_empty());
}
