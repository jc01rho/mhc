use std::cell::{Cell, RefCell};

use account_core::calls::audit::CallFailure;
use account_core::calls::outcome::CallOutcome;
use account_core::calls::sign_in::{
    DeviceServiceOutcome, SignInDependencies, SignInFailure, SignInFlow, SignInMethod,
    SignInRequest, SignInRun, account_sign_in,
};
use account_core::calls::sign_in_refusal::SignInCause;
use account_core::listed_device::ListedDevice;
use account_core::protocol::DeviceRef;

use crate::support::{FakeLog, records};

fn device() -> DeviceRef {
    DeviceRef {
        id: "dev-a".to_string(),
        name: "dev-a-name".to_string(),
    }
}

struct Flow {
    calls: RefCell<Vec<String>>,
    stored: Option<DeviceRef>,
    sign_in: RefCell<Option<Result<Option<String>, SignInCause>>>,
    limit: RefCell<Option<Vec<ListedDevice>>>,
}

impl SignInFlow for Flow {
    type Code = String;

    fn begin(&self) -> Result<serde_json::Value, SignInCause> {
        self.calls.borrow_mut().push("/v1/health".to_string());
        Ok(serde_json::json!({ "ok": true }))
    }

    fn sign_in(&self, mut run: SignInRun<'_, Self::Code>) -> Result<Option<String>, SignInCause> {
        self.calls.borrow_mut().push("/v1/device/code".to_string());
        (run.show)(&"dc.code".to_string());
        if let Some(list) = self.limit.borrow().clone() {
            (run.choose_device)(&list);
        }
        self.sign_in.borrow_mut().take().unwrap_or(Ok(None))
    }

    fn stored_device(&self) -> Result<Option<DeviceRef>, CallFailure> {
        Ok(self.stored.clone())
    }
}

fn flow(stored: Option<DeviceRef>) -> Flow {
    Flow {
        calls: RefCell::new(Vec::new()),
        stored,
        sign_in: RefCell::new(None),
        limit: RefCell::new(None),
    }
}

struct World {
    flow: Flow,
    records: crate::support::Records,
    aborted: Cell<bool>,
    setup_ran: Cell<bool>,
    setup_saw_signal: Cell<bool>,
}

fn world(stored: Option<DeviceRef>) -> World {
    World {
        flow: flow(stored),
        records: records(),
        aborted: Cell::new(false),
        setup_ran: Cell::new(false),
        setup_saw_signal: Cell::new(false),
    }
}

fn run(
    w: &World,
    method: SignInMethod,
    on_code: &dyn Fn(&String, Option<&dyn Fn() -> bool>) -> Result<(), String>,
) -> CallOutcome<
    account_core::calls::audit::Audited<account_core::calls::sign_in::SignedIn>,
    SignInFailure,
> {
    let log = FakeLog::new(&w.records);
    let signal = || w.aborted.get();
    let set_up = |signal: Option<&dyn Fn() -> bool>| -> Result<DeviceServiceOutcome, CallFailure> {
        w.setup_ran.set(true);
        if signal.is_some_and(|signal| signal()) {
            w.setup_saw_signal.set(true);
            return Ok(DeviceServiceOutcome::NotOn);
        }
        Ok(DeviceServiceOutcome::On)
    };
    let deps = SignInDependencies {
        api: "https://api.example.test",
        flow: &w.flow,
        accounts_open: false,
        set_up_device_service: Some(&set_up),
        machine_digest: None,
        custody: Some(&log),
    };
    let request = SignInRequest {
        method,
        open_browser: None,
        accounts: None,
        device_name: Some("test-box".to_string()),
        on_user_code: on_code,
        on_open_url: None,
        on_started: None,
        choose_device: None,
        replace_device: None,
        signal: Some(&signal),
    };
    account_sign_in(&deps, &request).expect("the flow answered")
}

fn ignore(_: &String, _: Option<&dyn Fn() -> bool>) -> Result<(), String> {
    Ok(())
}

#[test]
fn given_a_sign_in_that_completes_then_its_custody_record_closes_ok_and_the_device_service_is_on() {
    let w = world(Some(device()));
    let answer = run(&w, SignInMethod::DeviceCode, &ignore);
    let CallOutcome::Ok(audited) = answer else {
        panic!("signed in")
    };
    assert_eq!(audited.value.device.id, "dev-a");
    assert_eq!(audited.value.device_service, DeviceServiceOutcome::On);
    assert!(audited.value.replaced_device_id.is_none());
    assert_eq!(
        *w.records.borrow(),
        vec!["ended account.signIn ok".to_string()]
    );
}

#[test]
fn given_no_device_granted_and_a_callback_that_fails_then_the_answer_names_the_callbacks_failure() {
    let w = world(None);
    *w.flow.sign_in.borrow_mut() = Some(Err(SignInCause::DeviceRefused {
        code: "expired_token".to_string(),
    }));
    let rejects = |_: &String, _: Option<&dyn Fn() -> bool>| Err("TypeError".to_string());
    let answer = run(&w, SignInMethod::DeviceCode, &rejects);
    let CallOutcome::Refused(SignInFailure::Refused(refusal)) = answer else {
        panic!("refused")
    };
    assert_eq!(refusal.code.as_str(), "internal_error");
    let details = refusal.details.clone().expect("details");
    assert_eq!(details["reason"], "on_user_code_failed");
    assert_eq!(details["name"], "TypeError");
    assert!(!w.setup_ran.get());
}

#[test]
fn given_the_device_is_still_granted_and_stored_then_the_call_answers_signed_in() {
    let w = world(Some(device()));
    let rejects = |_: &String, _: Option<&dyn Fn() -> bool>| Err("TypeError".to_string());
    let answer = run(&w, SignInMethod::DeviceCode, &rejects);
    let CallOutcome::Ok(audited) = answer else {
        panic!("signed in")
    };
    assert_eq!(audited.value.device.id, "dev-a");
    assert_eq!(
        *w.records.borrow(),
        vec!["ended account.signIn ok".to_string()]
    );
}

#[test]
fn given_a_signal_already_aborted_then_it_answers_cancelled_before_any_request() {
    let w = world(Some(device()));
    w.aborted.set(true);
    let answer = run(&w, SignInMethod::DeviceCode, &ignore);
    assert_eq!(answer.code(), Some("cancelled"));
    assert!(w.flow.calls.borrow().is_empty());
    assert!(!w.setup_ran.get());
    assert_eq!(
        *w.records.borrow(),
        vec!["ended account.signIn cancelled cancelled".to_string()]
    );
}

#[test]
fn given_an_abort_while_the_code_waits_for_approval_then_cancelled_and_no_device_stored() {
    let w = world(None);
    let abort = |_: &String, _: Option<&dyn Fn() -> bool>| {
        w.aborted.set(true);
        Ok(())
    };
    *w.flow.sign_in.borrow_mut() = Some(Err(SignInCause::Other {
        name: "AbortError".to_string(),
    }));
    let answer = run(&w, SignInMethod::DeviceCode, &abort);
    assert_eq!(answer.code(), Some("cancelled"));
}

#[test]
fn given_an_abort_at_the_grant_then_the_grant_is_kept_and_the_setup_never_runs() {
    let w = world(Some(device()));
    w.aborted.set(true);
    let CallOutcome::Ok(audited) = run(&w, SignInMethod::DeviceCode, &ignore) else {
        panic!("signed in")
    };
    assert_eq!(audited.value.device_service, DeviceServiceOutcome::NotOn);
    assert!(!w.setup_ran.get());
    assert!(!audited.audit_unavailable);
}

#[test]
fn given_an_abort_during_the_setup_then_the_call_ends_signed_in_and_the_record_says_partial() {
    let w = world(Some(device()));
    let abort_in_setup = |_: &String, _: Option<&dyn Fn() -> bool>| Ok(());
    let log = FakeLog::new(&w.records);
    let signal = || w.aborted.get();
    let set_up = |_signal: Option<&dyn Fn() -> bool>| {
        w.aborted.set(true);
        w.setup_ran.set(true);
        Ok(DeviceServiceOutcome::NotOn)
    };
    let deps = SignInDependencies {
        api: "https://api.example.test",
        flow: &w.flow,
        accounts_open: false,
        set_up_device_service: Some(&set_up),
        machine_digest: None,
        custody: Some(&log),
    };
    let request = SignInRequest {
        method: SignInMethod::DeviceCode,
        open_browser: None,
        accounts: None,
        device_name: None,
        on_user_code: &abort_in_setup,
        on_open_url: None,
        on_started: None,
        choose_device: None,
        replace_device: None,
        signal: Some(&signal),
    };
    let CallOutcome::Ok(audited) = account_sign_in(&deps, &request).expect("answered") else {
        panic!("signed in")
    };
    assert_eq!(audited.value.device_service, DeviceServiceOutcome::NotOn);
    assert_eq!(
        *w.records.borrow(),
        vec!["ended account.signIn partial setup_cancelled".to_string()]
    );
}

#[test]
fn given_accounts_closed_then_the_browser_method_is_refused_as_accounts_closed() {
    let w = world(Some(device()));
    let answer = run(&w, SignInMethod::Browser, &ignore);
    assert_eq!(answer.code(), Some("accounts_closed"));
    assert!(w.flow.calls.borrow().is_empty());
}

#[test]
fn given_a_device_limit_refusal_then_the_refusal_carries_the_devices_it_offered() {
    let w = world(None);
    *w.flow.limit.borrow_mut() = Some(Vec::new());
    *w.flow.sign_in.borrow_mut() = Some(Err(SignInCause::DeviceRefused {
        code: "device_limit".to_string(),
    }));
    let answer = run(&w, SignInMethod::DeviceCode, &ignore);
    let CallOutcome::Refused(SignInFailure::Refused(refusal)) = answer else {
        panic!("refused")
    };
    assert_eq!(refusal.code.as_str(), "device_limit");
    let details = refusal.details.clone().expect("details");
    assert!(details["devices"].is_array());
}

#[test]
fn given_the_flow_answering_no_stored_device_after_a_sign_in_then_it_is_refused_as_an_internal_error()
 {
    let w = world(None);
    let answer = run(&w, SignInMethod::DeviceCode, &ignore);
    let CallOutcome::Refused(SignInFailure::Refused(refusal)) = answer else {
        panic!("refused")
    };
    assert_eq!(refusal.code.as_str(), "internal_error");
    let details = refusal.details;
    assert!(details.is_none());
}
