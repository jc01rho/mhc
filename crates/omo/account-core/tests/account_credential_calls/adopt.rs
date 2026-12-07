use std::cell::RefCell;

use account_core::calls::adopt::{
    AdoptDependencies, AdoptDeviceService, AdoptSession, SessionUpdate, account_adopt,
};
use account_core::calls::audit::CallFailure;
use account_core::calls::outcome::CallOutcome;
use account_core::calls::store::Storage;
use account_core::protocol::{Credentials, DeviceRef};

use crate::support::{EARLIER, FakeLog, LATER, credential, credential_with, records};

struct Session {
    events: RefCell<Vec<String>>,
    current: Option<Credentials>,
}

impl AdoptSession for Session {
    fn update(
        &self,
        replace_invalid: bool,
        action: &mut dyn FnMut(Option<&Credentials>) -> Result<SessionUpdate, CallFailure>,
    ) -> Result<SessionUpdate, CallFailure> {
        self.events
            .borrow_mut()
            .push(format!("update replaceInvalid={replace_invalid}"));
        action(self.current.as_ref())
    }

    fn discard(&self, current: &Credentials, cause: &str) -> Result<(), CallFailure> {
        self.events
            .borrow_mut()
            .push(format!("discard {} {cause}", current.grant.device.id));
        Ok(())
    }

    fn clear_signed_out_marker(&self) -> Result<(), CallFailure> {
        self.events
            .borrow_mut()
            .push("clearSignedOutMarker".to_string());
        Ok(())
    }
}

struct Service {
    handed: RefCell<Vec<String>>,
}

impl AdoptDeviceService for Service {
    fn adopt(&self, credentials: &Credentials) -> Result<(), CallFailure> {
        self.handed
            .borrow_mut()
            .push(credentials.grant.device.id.clone());
        Ok(())
    }
}

struct World {
    session: Session,
    service: Service,
    written: RefCell<Vec<Credentials>>,
    records: support::Records,
    input: String,
    unreadable: bool,
    read: RefCell<usize>,
}

fn world(current: Option<Credentials>, input: String) -> World {
    World {
        session: Session {
            events: RefCell::new(Vec::new()),
            current,
        },
        service: Service {
            handed: RefCell::new(Vec::new()),
        },
        written: RefCell::new(Vec::new()),
        records: records(),
        input,
        unreadable: false,
        read: RefCell::new(0),
    }
}

fn run(
    w: &World,
    replace: bool,
) -> CallOutcome<
    account_core::calls::audit::Audited<account_core::calls::adopt::Adopted>,
    account_core::calls::adopt::AdoptRefusal,
> {
    let read = |w: &World| -> Result<String, CallFailure> {
        *w.read.borrow_mut() += 1;
        if w.unreadable {
            return Err(CallFailure::Other("not a readable handle".to_string()));
        }
        Ok(w.input.clone())
    };
    let write = |w: &World, value: &Credentials| -> Result<(), CallFailure> {
        w.written.borrow_mut().push(value.clone());
        Ok(())
    };
    let log = FakeLog::new(&w.records);
    let deps = AdoptDependencies {
        read: &|| read(w),
        session: &w.session,
        write: &|value| write(w, value),
        storage: &|| Storage::Omo,
        device_service: Some(&w.service),
        custody: Some(&log),
    };
    account_adopt(&deps, replace).expect("the store answered")
}

fn device(id: &str) -> DeviceRef {
    DeviceRef {
        id: id.to_string(),
        name: format!("{id}-name"),
    }
}

#[test]
fn given_an_empty_store_when_a_valid_credential_is_adopted_then_it_is_written_the_marker_cleared_and_the_service_handed_it()
 {
    let incoming = credential("dev-a", LATER);
    let w = world(None, serde_json::to_string(&incoming).expect("json"));
    let answer = run(&w, false);
    let CallOutcome::Ok(audited) = answer else {
        panic!("adopted")
    };
    assert_eq!(audited.value.device, device("dev-a"));
    assert_eq!(audited.value.storage, Storage::Omo);
    assert!(!audited.audit_unavailable);
    assert_eq!(*w.written.borrow(), vec![incoming.clone()]);
    assert_eq!(*w.service.handed.borrow(), vec!["dev-a".to_string()]);
    assert_eq!(
        *w.session.events.borrow(),
        vec![
            "update replaceInvalid=false".to_string(),
            "clearSignedOutMarker".to_string()
        ]
    );
    assert_eq!(*w.read.borrow(), 1);
    assert!(
        !serde_json::to_string(&audited)
            .expect("json")
            .contains("canary")
    );
}

#[test]
fn given_input_that_is_not_a_credential_then_it_is_refused_as_invalid_credential_and_nothing_is_read_from_or_written_to_the_store()
 {
    let w = world(credential("dev-a", LATER), "{not json".to_string());
    let answer = run(&w, false);
    assert_eq!(answer.code(), Some("invalid_credential"));
    assert!(w.session.events.borrow().is_empty());
    assert!(w.written.borrow().is_empty());
    assert!(w.service.handed.borrow().is_empty());
    assert_eq!(
        *w.records.borrow(),
        vec!["refused account.adopt invalid_credential".to_string()]
    );
}

#[test]
fn given_a_handle_that_cannot_be_read_then_it_is_refused_as_invalid_credential_and_the_store_is_never_touched()
 {
    let mut w = world(None, String::new());
    w.unreadable = true;
    let answer = run(&w, false);
    assert_eq!(answer.code(), Some("invalid_credential"));
    assert!(w.session.events.borrow().is_empty());
    assert!(w.written.borrow().is_empty());
}

#[test]
fn given_another_device_signed_in_and_no_replace_then_it_is_a_conflict_naming_the_current_device_and_nothing_changes()
 {
    let w = world(
        credential("dev-current", LATER),
        serde_json::to_string(&credential("dev-b", LATER)).expect("json"),
    );
    let CallOutcome::Refused(refusal) = run(&w, false) else {
        panic!("conflict")
    };
    assert_eq!(refusal.device(), Some(&device("dev-current")));
    assert!(w.written.borrow().is_empty());
    assert!(w.service.handed.borrow().is_empty());
    assert_eq!(
        *w.session.events.borrow(),
        vec!["update replaceInvalid=false".to_string()]
    );
}

#[test]
fn given_another_device_signed_in_and_replace_then_the_current_one_is_discarded_as_replaced_and_the_incoming_one_written()
 {
    let incoming = credential("dev-b", EARLIER);
    let w = world(
        credential("dev-current", LATER),
        serde_json::to_string(&incoming).expect("json"),
    );
    let CallOutcome::Ok(audited) = run(&w, true) else {
        panic!("adopted")
    };
    assert_eq!(audited.value.device, device("dev-b"));
    assert_eq!(
        *w.session.events.borrow(),
        vec![
            "update replaceInvalid=true".to_string(),
            "discard dev-current replaced".to_string(),
            "clearSignedOutMarker".to_string()
        ]
    );
    assert_eq!(*w.written.borrow(), vec![incoming.clone()]);
    assert_eq!(*w.service.handed.borrow(), vec!["dev-b".to_string()]);
}

#[test]
fn given_the_same_device_with_a_later_expiry_already_stored_then_the_current_credential_is_kept_and_handed_to_the_service()
 {
    let current = credential("dev-a", LATER);
    let w = world(
        current.clone(),
        serde_json::to_string(&credential("dev-a", EARLIER)).expect("json"),
    );
    let CallOutcome::Ok(_) = run(&w, false) else {
        panic!("adopted")
    };
    assert!(w.written.borrow().is_empty());
    assert_eq!(*w.service.handed.borrow(), vec!["dev-a".to_string()]);
}

#[test]
fn given_the_same_device_whose_stored_refresh_state_is_uncertain_then_the_incoming_credential_replaces_it_even_with_an_earlier_expiry()
 {
    let incoming = credential("dev-a", EARLIER);
    let w = world(
        credential_with(
            "dev-a",
            LATER,
            serde_json::json!({ "refreshState": "uncertain" }),
        ),
        serde_json::to_string(&incoming).expect("json"),
    );
    run(&w, false);
    assert_eq!(*w.written.borrow(), vec![incoming]);
}

#[test]
fn given_an_incoming_credential_carrying_local_recovery_markers_then_they_are_not_adopted() {
    let w = world(
        None,
        serde_json::to_string(&credential_with(
            "dev-a",
            LATER,
            serde_json::json!({ "refreshState": "uncertain", "refreshAttempt": { "id": "x" } }),
        ))
        .expect("json"),
    );
    run(&w, false);
    let written = w.written.borrow();
    assert_eq!(written.len(), 1);
    let value = serde_json::to_value(&written[0]).expect("json");
    assert!(value.get("refreshState").is_none());
    assert!(value.get("refreshAttempt").is_none());
}

#[test]
fn given_a_successful_adopt_then_the_custody_log_holds_one_began_ended_pair_and_no_secret() {
    let w = world(
        None,
        serde_json::to_string(&credential("dev-a", LATER)).expect("json"),
    );
    run(&w, false);
    let records = w.records.borrow();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0], "began account.adopt");
    assert!(records[1].starts_with("ended account.adopt"));
    assert!(!records.join("\n").contains("canary"));
}
