use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use account_core::login_session::LoginError;
use account_core::loopback::{BrowserUnavailable, OpenBrowser};
use account_core::protocol::SignInError;
use futures::FutureExt;
use futures::future::ready;

use crate::http::{FakeApi, Request, Response};
use crate::support::{grant, loopback_options, opened, parse_authorize, run_loopback};

fn counting_api() -> (FakeApi, Arc<AtomicUsize>) {
    let exchanges = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&exchanges);
    let api = FakeApi::start(move |_: &Request| {
        counted.fetch_add(1, Ordering::SeqCst);
        Response::json(200, &grant())
    });
    (api, exchanges)
}

fn opener_outcome(rejects: bool) -> futures::future::BoxFuture<'static, Result<bool, LoginError>> {
    if rejects {
        ready(Err::<bool, LoginError>(Box::new(SignInError::new(
            "opener exited unsuccessfully",
            false,
        ))))
        .boxed()
    } else {
        opened(false)
    }
}

fn a_valid_callback_survives_the_opener(rejects: bool) {
    let (api, exchanges) = counting_api();
    let open: OpenBrowser = Arc::new(move |url: &str| {
        assert_eq!(parse_authorize(url).deliver("one-use-code").status, 200);
        opener_outcome(rejects)
    });
    let (result, session) = run_loopback(&api, &loopback_options("https://signin.omo.dev", open));
    result.expect("the sign-in whose callback arrived");
    assert_eq!(exchanges.load(Ordering::SeqCst), 1);
    let saved = session.saved();
    assert_eq!(saved.len(), 1);
    assert_eq!(
        saved[0].grant.token.refresh_token,
        "synthetic-refresh-token"
    );
}

fn an_opener_failure_without_a_callback_allows_device_fallback(rejects: bool) {
    let (api, exchanges) = counting_api();
    let open: OpenBrowser = Arc::new(move |_: &str| opener_outcome(rejects));
    let (result, session) = run_loopback(&api, &loopback_options("https://signin.omo.dev", open));
    let error = result.expect_err("a sign-in without a browser");
    assert!(error.downcast_ref::<BrowserUnavailable>().is_some());
    assert_eq!(exchanges.load(Ordering::SeqCst), 0);
    assert!(session.saved().is_empty());
}

#[test]
fn a_valid_loopback_callback_survives_opener_false() {
    a_valid_callback_survives_the_opener(false);
}

#[test]
fn a_valid_loopback_callback_survives_opener_reject() {
    a_valid_callback_survives_the_opener(true);
}

#[test]
fn opener_false_without_a_callback_still_allows_device_fallback() {
    an_opener_failure_without_a_callback_allows_device_fallback(false);
}

#[test]
fn opener_reject_without_a_callback_still_allows_device_fallback() {
    an_opener_failure_without_a_callback_allows_device_fallback(true);
}
