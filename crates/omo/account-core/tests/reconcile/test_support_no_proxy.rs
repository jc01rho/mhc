//! omo `test-support-no-proxy.test.ts`: a fake API must reach its client without a proxy in the
//! way, and must leave nothing behind once its test finished. Bun holds one shared `NO_PROXY`
//! override while any fake API lives and restores it afterwards. Rust forbids process-environment
//! writes, so the equivalent guarantee is that a fake API never touches the environment at all
//! and is reached over a raw loopback socket; what these cases pin is that and the teardown.

use std::sync::Arc;

use account_core::machine_reconcile::{Method, ServiceRequest};
use futures::executor::block_on;
use serde_json::json;

use super::support::{FakeApi, FakeResponse, over_http};

fn get(path: &str) -> ServiceRequest {
    ServiceRequest {
        method: Method::Get,
        path: path.to_owned(),
        headers: Vec::new(),
        body: None,
    }
}

#[test]
fn two_fake_apis_in_one_test_answer_on_their_own_loopback_ports_and_leave_the_environment_alone() {
    let before = std::env::var_os("NO_PROXY");
    let first = FakeApi::start(|_| FakeResponse::json(200, &json!({ "api": "first" })));
    let second = FakeApi::start(|_| FakeResponse::json(200, &json!({ "api": "second" })));

    assert_ne!(first.origin(), second.origin());
    assert!(first.origin().starts_with("http://127.0.0.1:"));
    assert!(second.origin().starts_with("http://127.0.0.1:"));
    let from_first = block_on(over_http(first.origin())(get("/probe"))).expect("the first answers");
    let from_second =
        block_on(over_http(second.origin())(get("/probe"))).expect("the second answers");
    assert_eq!(from_first["api"], "first");
    assert_eq!(from_second["api"], "second");
    assert_eq!(std::env::var_os("NO_PROXY"), before);
}

#[test]
fn a_fake_api_stops_with_its_test_and_its_acceptor_releases_the_handler() {
    let marker = Arc::new(());
    let held = Arc::clone(&marker);
    let api = FakeApi::start(move |_| {
        let _alive = &held;
        FakeResponse::no_content()
    });
    assert_eq!(Arc::strong_count(&marker), 2);

    drop(api);
    assert_eq!(Arc::strong_count(&marker), 1);
}
