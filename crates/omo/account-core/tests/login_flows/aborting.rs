use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use account_core::device_flow::{DeviceLoginOptions, DisplayCode, login_device};
use account_core::login_session::{AbortSignal, Aborted};
use account_core::loopback::{OpenBrowser, login_loopback};
use futures::executor::block_on;

use crate::http::{FakeApi, Request, Response};
use crate::support::{Clock, TestSession, device_options, grant, loopback_options, minted, opened};

#[test]
fn an_aborted_signal_ends_the_device_poll_without_waiting_or_polling() {
    let clock = Clock::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            return Response::json(200, &minted());
        }
        counted.fetch_add(1, Ordering::SeqCst);
        Response::json(200, &grant())
    });
    let signal = AbortSignal::new();
    let session = TestSession::with_signal(&api, signal.clone());
    let aborting = signal.clone();
    let options = DeviceLoginOptions {
        show: Arc::new(move |_: &DisplayCode| aborting.abort()),
        sleep: None,
        ..device_options(&clock)
    };
    let result = block_on(login_device(&session, &options));
    let error = result.expect_err("an aborted sign-in");
    assert!(error.downcast_ref::<Aborted>().is_some());
    assert_eq!(polls.load(Ordering::SeqCst), 0);
    assert!(session.saved().is_empty());
}

#[test]
fn an_abort_during_the_browser_wait_ends_the_loopback_sign_in() {
    let exchanges = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&exchanges);
    let api = FakeApi::start(move |_: &Request| {
        counted.fetch_add(1, Ordering::SeqCst);
        Response::json(200, &grant())
    });
    let signal = AbortSignal::new();
    let session = TestSession::with_signal(&api, signal.clone());
    let aborting = signal.clone();
    let open: OpenBrowser = Arc::new(move |_: &str| {
        aborting.abort();
        opened(true)
    });
    let options = loopback_options("https://signin.omo.dev", open);
    let result = block_on(login_loopback(&session, &options));
    let error = result.expect_err("an aborted browser sign-in");
    assert_eq!(error.to_string(), "Browser sign-in cancelled or timed out.");
    assert_eq!(exchanges.load(Ordering::SeqCst), 0);
    assert!(session.saved().is_empty());
}
