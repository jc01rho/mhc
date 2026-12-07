use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use account_core::device_flow::{DeviceLoginOptions, DeviceLoginResult, DisplayCode};
use account_core::login_session::{DeviceChoice, LoginError};
use account_core::protocol::{Credentials, MachineDevice};
use account_core::replace_device::{ReplaceOptions, decide_replace};
use futures::FutureExt;
use futures::future::ready;
use serde_json::{Value, json};

use crate::http::{FakeApi, Request, Response};
use crate::support::{
    Clock, choosing, device_options, earlier, earlier_json, grant, grant_replacing, locked, minted,
    refusal, run_device,
};

type Decide = Arc<dyn Fn(&MachineDevice) -> Result<bool, LoginError> + Send + Sync>;

fn always(answer: bool) -> Decide {
    Arc::new(move |_: &MachineDevice| Ok::<bool, LoginError>(answer))
}

struct ReplaceRun {
    result: Result<DeviceLoginResult, LoginError>,
    saved: Vec<Credentials>,
    code_bodies: Vec<Value>,
    shown: usize,
    offered: Vec<MachineDevice>,
    polls: usize,
}

// #14032: the first poll answers machine_exists naming the earlier device; the replace attempt's poll answers `second`.
fn replace_run(second: impl Fn() -> Response + Send + 'static, decide: Decide) -> ReplaceRun {
    let clock = Clock::new();
    let code_bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let polls = Arc::new(AtomicUsize::new(0));
    let (recorded, counted) = (Arc::clone(&code_bodies), Arc::clone(&polls));
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            locked(&recorded).push(request.json());
            return Response::json(200, &minted());
        }
        if counted.fetch_add(1, Ordering::SeqCst) == 0 {
            refusal("machine_exists", Some(earlier_json()), 409)
        } else {
            second()
        }
    });
    let shown = Arc::new(AtomicUsize::new(0));
    let offered = Arc::new(Mutex::new(Vec::<MachineDevice>::new()));
    let removals = Arc::new(Mutex::new(Vec::<Vec<DeviceChoice>>::new()));
    let (displayed, recorded_offers) = (Arc::clone(&shown), Arc::clone(&offered));
    let options = DeviceLoginOptions {
        name: "Test CLI".to_string(),
        show: Arc::new(move |_: &DisplayCode| {
            displayed.fetch_add(1, Ordering::SeqCst);
        }),
        choose_device: choosing(None, &removals),
        replace_device: Some(Arc::new(move |existing: &MachineDevice| {
            locked(&recorded_offers).push(existing.clone());
            ready(decide(existing)).boxed()
        })),
        ..device_options(&clock)
    };
    let (result, session) = run_device(&api, &options);
    assert!(
        locked(&removals).is_empty(),
        "no device may be offered for removal"
    );
    ReplaceRun {
        result,
        saved: session.saved(),
        code_bodies: locked(&code_bodies).clone(),
        shown: shown.load(Ordering::SeqCst),
        offered: locked(&offered).clone(),
        polls: polls.load(Ordering::SeqCst),
    }
}

fn mismatch_detail() -> Value {
    json!({ "reason": "replace_mismatch" })
}

fn plain_request() -> Value {
    json!({ "client": { "name": "Test CLI", "platform": "linux" } })
}

#[test]
fn an_accepted_offer_asks_for_a_new_code_with_replace_saves_the_grant_and_reports_the_replaced_device()
 {
    let run = replace_run(
        || Response::json(200, &grant_replacing("dev-earlier")),
        always(true),
    );
    let result = run.result.expect("the replace sign-in");
    assert_eq!(result.replaced_device_id.as_deref(), Some("dev-earlier"));
    assert_eq!(run.offered, vec![earlier()]);
    let mut replacing = plain_request();
    replacing["replace"] = json!({ "deviceId": "dev-earlier" });
    assert_eq!(run.code_bodies, vec![plain_request(), replacing]);
    assert_eq!(run.shown, 2);
    assert_eq!(run.saved.len(), 1);
    assert_eq!(
        run.saved[0].grant.token.access_token,
        "synthetic-access-token"
    );
    let stored = serde_json::to_value(&run.saved[0]).expect("the credential serializes");
    assert!(stored.get("replacedDeviceId").is_none());
}

#[test]
fn a_declined_offer_keeps_the_machine_exists_refusal_without_a_second_code_or_a_save() {
    let run = replace_run(|| Response::json(200, &grant()), always(false));
    let error = run.result.expect_err("a declined replacement");
    assert!(
        error
            .to_string()
            .contains("This computer already has an OmO device")
    );
    assert_eq!(run.code_bodies.len(), 1);
    assert!(run.saved.is_empty());
}

#[test]
fn omo_login_replace_in_a_script_replaces_without_prompting() {
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let logged = Arc::clone(&lines);
    let decide: Decide = Arc::new(move |existing: &MachineDevice| {
        let options = ReplaceOptions {
            replace: true,
            interactive: false,
            confirm: &|_: &str| false,
            log: &|line: &str| locked(&logged).push(line.to_string()),
        };
        decide_replace(&options, existing).map_err(|error| Box::new(error) as LoginError)
    });
    let run = replace_run(
        || Response::json(200, &grant_replacing("dev-earlier")),
        decide,
    );
    let result = run.result.expect("the scripted replace sign-in");
    assert_eq!(result.replaced_device_id.as_deref(), Some("dev-earlier"));
    assert_eq!(
        *locked(&lines),
        vec![
            "This computer already has an OmO device (Old Laptop, id dev-earlier). Replacing it with this sign-in."
        ]
    );
}

#[test]
fn a_script_without_replace_keeps_the_refusal_and_names_the_flag_never_prompting() {
    let decide: Decide = Arc::new(|existing: &MachineDevice| {
        let options = ReplaceOptions {
            replace: false,
            interactive: false,
            confirm: &|_: &str| false,
            log: &|_: &str| {},
        };
        decide_replace(&options, existing).map_err(|error| Box::new(error) as LoginError)
    });
    let run = replace_run(|| Response::json(200, &grant()), decide);
    let error = run.result.expect_err("a script without --replace");
    assert!(error.to_string().contains(
        "This computer already has an OmO device (Old Laptop, id dev-earlier). Run omo login --replace"
    ));
    assert_eq!(run.code_bodies.len(), 1);
    assert!(run.saved.is_empty());
}

#[test]
fn replace_mismatch_stops_with_a_start_over_message_and_saves_nothing() {
    let run = replace_run(
        || refusal("invalid_grant", Some(mismatch_detail()), 400),
        always(true),
    );
    let error = run.result.expect_err("a replace mismatch");
    assert!(
        error
            .to_string()
            .contains("not this computer's earlier device")
    );
    assert_eq!(run.polls, 2);
    assert!(run.saved.is_empty());
}

#[test]
fn a_service_without_replace_support_answers_machine_exists_again_and_is_named_as_such() {
    let run = replace_run(
        || refusal("machine_exists", Some(earlier_json()), 409),
        always(true),
    );
    let error = run.result.expect_err("a service without replace support");
    assert!(
        error
            .to_string()
            .contains("This OmO service can't replace a computer's earlier device yet")
    );
    assert_eq!(run.code_bodies.len(), 2);
    assert_eq!(run.offered.len(), 1);
    assert!(run.saved.is_empty());
}

#[test]
fn an_agreed_replacement_starts_with_replace_and_never_asks_for_a_plain_code() {
    let clock = Clock::new();
    let code_bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let polls = Arc::new(AtomicUsize::new(0));
    let (recorded, counted) = (Arc::clone(&code_bodies), Arc::clone(&polls));
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            locked(&recorded).push(request.json());
            return Response::json(200, &minted());
        }
        counted.fetch_add(1, Ordering::SeqCst);
        Response::json(200, &grant_replacing("dev-earlier"))
    });
    let shown = Arc::new(AtomicUsize::new(0));
    let displayed = Arc::clone(&shown);
    let options = DeviceLoginOptions {
        name: "Test CLI".to_string(),
        show: Arc::new(move |_: &DisplayCode| {
            displayed.fetch_add(1, Ordering::SeqCst);
        }),
        replacing: Some(earlier()),
        ..device_options(&clock)
    };
    let (result, session) = run_device(&api, &options);
    let result = result.expect("the agreed replacement");
    assert_eq!(result.replaced_device_id.as_deref(), Some("dev-earlier"));
    let mut replacing = plain_request();
    replacing["replace"] = json!({ "deviceId": "dev-earlier" });
    assert_eq!(locked(&code_bodies).clone(), vec![replacing]);
    assert_eq!(shown.load(Ordering::SeqCst), 1);
    assert_eq!(session.saved().len(), 1);
}
