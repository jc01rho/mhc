use std::sync::{Arc, Mutex};

use account_core::device_flow::{DeviceLoginOptions, DeviceLoginResult};
use account_core::login_routes::SignInRoutes;
use account_core::login_session::{AbortSignal, LoginError};
use account_core::loopback::OpenBrowser;
use account_core::protocol::{Credentials, MachineDevice};
use futures::FutureExt;
use futures::executor::block_on;
use futures::future::ready;
use serde_json::{Value, json};

use crate::http::{FakeApi, Request, Response};
use crate::support::{
    Clock, TestSession, device_options, earlier, earlier_json, grant_replacing, locked,
    loopback_options, minted, opened, parse_authorize, refusal, run_routes,
};

fn approve_in_browser() -> OpenBrowser {
    Arc::new(|url: &str| {
        assert_eq!(parse_authorize(url).deliver("one-use-code").status, 200);
        opened(true)
    })
}

struct RoutedRun {
    result: Result<account_core::device_flow::DeviceLoginResult, LoginError>,
    session: TestSession,
    calls: Vec<String>,
    code_bodies: Vec<Value>,
    offered: Vec<MachineDevice>,
}

// #14032: the browser exchange answers machine_exists; the device-code replace sign-in then answers with the grant.
fn browser_refused_run(accept: bool) -> RoutedRun {
    let clock = Clock::new();
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let code_bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let (recorded_calls, recorded_bodies) = (Arc::clone(&calls), Arc::clone(&code_bodies));
    let api = FakeApi::start(move |request: &Request| {
        locked(&recorded_calls).push(request.path.clone());
        match request.path.as_str() {
            "/v1/session/exchange" => refusal("machine_exists", Some(earlier_json()), 409),
            "/v1/device/code" => {
                locked(&recorded_bodies).push(request.json());
                Response::json(200, &minted())
            }
            _ => Response::json(200, &grant_replacing("dev-earlier")),
        }
    });
    let offered = Arc::new(Mutex::new(Vec::<MachineDevice>::new()));
    let recorded_offers = Arc::clone(&offered);
    let routes = SignInRoutes {
        loopback: Some(loopback_options(
            "https://signin.omo.dev",
            approve_in_browser(),
        )),
        device: DeviceLoginOptions {
            name: "Test CLI".to_string(),
            replace_device: Some(Arc::new(move |existing: &MachineDevice| {
                locked(&recorded_offers).push(existing.clone());
                ready(Ok::<bool, LoginError>(accept)).boxed()
            })),
            ..device_options(&clock)
        },
    };
    let (result, session) = run_routes(&api, &routes);
    let run = RoutedRun {
        result,
        session,
        calls: locked(&calls).clone(),
        code_bodies: locked(&code_bodies).clone(),
        offered: locked(&offered).clone(),
    };
    drop(api);
    run
}

fn saved_credentials(run: &RoutedRun) -> Vec<Credentials> {
    run.session.saved()
}

#[test]
fn an_accepted_replacement_continues_as_a_device_code_replace_sign_in_and_the_stored_credential_omits_replaced_device_id()
 {
    let run = browser_refused_run(true);
    let result = run.result.as_ref().expect("the replace sign-in");
    assert_eq!(result.replaced_device_id.as_deref(), Some("dev-earlier"));
    assert_eq!(run.offered, vec![earlier()]);
    assert_eq!(
        run.calls,
        vec![
            "/v1/session/exchange",
            "/v1/device/code",
            "/v1/device/token"
        ]
    );
    assert_eq!(
        run.code_bodies,
        vec![json!({
            "client": { "name": "Test CLI", "platform": "linux" },
            "replace": { "deviceId": "dev-earlier" },
        })]
    );
    let saved = saved_credentials(&run);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].grant.token.access_token, "synthetic-access-token");
    let stored = serde_json::to_value(&saved[0]).expect("the credential serializes");
    assert!(stored.get("replacedDeviceId").is_none());
}

#[test]
fn a_declined_replacement_keeps_the_refusal_without_a_device_code_or_a_save() {
    let run = browser_refused_run(false);
    let error = run.result.as_ref().expect_err("a declined replacement");
    assert!(
        error
            .to_string()
            .contains("This computer already has an OmO device")
    );
    assert_eq!(run.calls, vec!["/v1/session/exchange"]);
    assert!(saved_credentials(&run).is_empty());
}

// A browser that will not open must not lose the sign-in: the device code runs and saves.
#[test]
fn a_browser_that_does_not_open_falls_back_to_the_device_code_and_saves() {
    let clock = Clock::new();
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let (recorded_calls, recorded_bodies) = (
        Arc::clone(&calls),
        Arc::new(Mutex::new(Vec::<Value>::new())),
    );
    let bodies = Arc::clone(&recorded_bodies);
    let api = FakeApi::start(move |request: &Request| {
        locked(&recorded_calls).push(request.path.clone());
        match request.path.as_str() {
            "/v1/device/code" => {
                locked(&bodies).push(request.json());
                Response::json(200, &minted())
            }
            _ => Response::json(200, &grant_replacing("dev-earlier")),
        }
    });
    let routes = SignInRoutes {
        loopback: Some(loopback_options(
            "https://signin.omo.dev",
            Arc::new(|_: &str| opened(false)),
        )),
        device: device_options(&clock),
    };
    let (result, session) = run_routes(&api, &routes);
    let result = result.expect("the device-code fallback");
    assert_eq!(result.replaced_device_id.as_deref(), Some("dev-earlier"));
    assert_eq!(
        locked(&calls).clone(),
        vec!["/v1/device/code", "/v1/device/token"]
    );
    assert_eq!(session.saved().len(), 1);
}

// Anything that is not a missing browser keeps its own error: a cancelled browser wait must not silently
// start a device-code sign-in the person did not ask for.
#[test]
fn a_cancelled_browser_wait_does_not_fall_back_to_the_device_code() {
    let clock = Clock::new();
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = Arc::clone(&calls);
    let api = FakeApi::start(move |request: &Request| {
        locked(&recorded).push(request.path.clone());
        Response::json(200, &minted())
    });
    let signal = AbortSignal::new();
    signal.abort();
    let routes = SignInRoutes {
        loopback: Some(loopback_options(
            "https://signin.omo.dev",
            Arc::new(|_: &str| opened(true)),
        )),
        device: device_options(&clock),
    };
    let session = TestSession::with_signal(&api, signal);
    let result = block_on(account_core::login_routes::sign_in_by_route(
        &session, &routes,
    ));
    assert!(result.is_err(), "a cancelled browser wait must not sign in");
    assert!(
        !locked(&calls).iter().any(|call| call == "/v1/device/code"),
        "the device code must not be requested after a cancel"
    );
}

// The browser route's success path was never asserted: it must report the loopback default and save the
// credential the exchange produced, without falling into the device flow.
#[test]
fn a_browser_sign_in_that_succeeds_reports_the_default_result_and_saves() {
    let clock = Clock::new();
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = Arc::clone(&calls);
    let api = FakeApi::start(move |request: &Request| {
        locked(&recorded).push(request.path.clone());
        Response::json(200, &grant_replacing("dev-earlier"))
    });
    let routes = SignInRoutes {
        loopback: Some(loopback_options(
            "https://signin.omo.dev",
            approve_in_browser(),
        )),
        device: device_options(&clock),
    };
    let (result, session) = run_routes(&api, &routes);
    let result = result.expect("the browser sign-in");
    assert_eq!(result, DeviceLoginResult::default());
    assert!(result.replaced_device_id.is_none());
    assert_eq!(locked(&calls).clone(), vec!["/v1/session/exchange"]);
    assert_eq!(session.saved().len(), 1);
}

// Nothing to open a browser with means the device code runs on its own.
#[test]
fn a_sign_in_without_a_browser_route_uses_the_device_code() {
    let clock = Clock::new();
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = Arc::clone(&calls);
    let api = FakeApi::start(move |request: &Request| {
        locked(&recorded).push(request.path.clone());
        match request.path.as_str() {
            "/v1/device/code" => Response::json(200, &minted()),
            _ => Response::json(200, &grant_replacing("dev-earlier")),
        }
    });
    let routes = SignInRoutes {
        loopback: None,
        device: device_options(&clock),
    };
    let (result, session) = run_routes(&api, &routes);
    let result = result.expect("the device sign-in");
    assert_eq!(result.replaced_device_id.as_deref(), Some("dev-earlier"));
    assert_eq!(
        locked(&calls).clone(),
        vec!["/v1/device/code", "/v1/device/token"]
    );
    assert_eq!(session.saved().len(), 1);
}
