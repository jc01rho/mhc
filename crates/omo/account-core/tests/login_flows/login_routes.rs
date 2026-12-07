use std::sync::{Arc, Mutex};

use account_core::device_flow::DeviceLoginOptions;
use account_core::login_routes::SignInRoutes;
use account_core::login_session::LoginError;
use account_core::loopback::OpenBrowser;
use account_core::protocol::{Credentials, MachineDevice};
use futures::FutureExt;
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
