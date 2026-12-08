use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use account_core::device_flow::{
    DeviceLoginOptions, DeviceSignInRefusalCode, DeviceSignInRefused, DisplayCode,
};
use account_core::protocol::ApiRefusal;
use serde_json::json;

use crate::http::{FakeApi, Request, Response};
use crate::support::{
    Clock, device_options, grant, locked, minted, minted_with, refusal, run_device,
};

#[test]
fn device_polling_stops_immediately_on_off_contract_401_reauth_required() {
    let clock = Clock::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            return Response::json(200, &minted());
        }
        counted.fetch_add(1, Ordering::SeqCst);
        refusal("reauth_required", None, 401)
    });
    let (result, session) = run_device(&api, &device_options(&clock));
    let error = result.expect_err("an off-contract refusal");
    assert_eq!(
        error
            .downcast_ref::<ApiRefusal>()
            .map(|refusal| refusal.status),
        Some(401)
    );
    assert_eq!(polls.load(Ordering::SeqCst), 1);
    assert!(session.saved().is_empty());
}

fn rejects_unsafe_verification_uri(uri: &'static str) {
    let clock = Clock::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            return Response::json(200, &minted_with("verificationUri", json!(uri)));
        }
        counted.fetch_add(1, Ordering::SeqCst);
        Response::json(200, &grant())
    });
    let shown = Arc::new(AtomicBool::new(false));
    let displayed = Arc::clone(&shown);
    let options = DeviceLoginOptions {
        show: Arc::new(move |_: &DisplayCode| displayed.store(true, Ordering::SeqCst)),
        ..device_options(&clock)
    };
    let (result, session) = run_device(&api, &options);
    assert!(result.is_err());
    assert!(!shown.load(Ordering::SeqCst));
    assert_eq!(polls.load(Ordering::SeqCst), 0);
    assert!(session.saved().is_empty());
}

#[test]
fn device_verification_rejects_a_javascript_scheme() {
    rejects_unsafe_verification_uri("javascript:alert(1)");
}

#[test]
fn device_verification_rejects_a_file_scheme() {
    rejects_unsafe_verification_uri("file:///tmp/test");
}

#[test]
fn device_verification_rejects_plain_http_to_another_host() {
    rejects_unsafe_verification_uri("http://example.com/device");
}

#[test]
fn device_verification_rejects_http_to_localhost() {
    rejects_unsafe_verification_uri("http://localhost:8080/device");
}

#[test]
fn device_verification_rejects_loopback_without_a_port() {
    rejects_unsafe_verification_uri("http://127.0.0.1/device");
}

#[test]
fn device_display_strips_terminal_sequences_without_rewriting_a_normal_verification_query() {
    let clock = Clock::new();
    let base = "https://signin.omo.dev/device?code=BCDF-GHJK";
    let uri = format!("{base}&x=\u{1b}[31mred\u{1b}[0m\u{7}");
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            Response::json(200, &minted_with("verificationUri", json!(uri)))
        } else {
            Response::json(200, &grant())
        }
    });
    let shown = Arc::new(Mutex::new(Vec::<String>::new()));
    let displayed = Arc::clone(&shown);
    let options = DeviceLoginOptions {
        show: Arc::new(move |code: &DisplayCode| {
            locked(&displayed).push(code.verification_uri.clone());
        }),
        ..device_options(&clock)
    };
    let (result, _session) = run_device(&api, &options);
    result.expect("the sign-in with a sanitized URI");
    assert_eq!(*locked(&shown), vec![format!("{base}&x=red")]);
}

fn backs_off_429(retry_after: &'static str, expected_delay: u64) {
    let clock = Clock::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            return Response::json(200, &minted());
        }
        if counted.fetch_add(1, Ordering::SeqCst) > 0 {
            return Response::json(200, &grant());
        }
        let limited = refusal("rate_limited", None, 429);
        if retry_after.is_empty() {
            limited
        } else {
            limited.with_header("retry-after", retry_after)
        }
    });
    let (result, _session) = run_device(&api, &device_options(&clock));
    result.expect("the sign-in after a 429");
    assert_eq!(clock.delays(), vec![5000, expected_delay]);
    assert_eq!(polls.load(Ordering::SeqCst), 2);
}

#[test]
fn device_polling_backs_off_429_with_a_seconds_retry_after() {
    backs_off_429("12", 12_000);
}

#[test]
fn device_polling_caps_a_huge_retry_after_at_one_minute() {
    backs_off_429("999999999", 60_000);
}

#[test]
fn device_polling_backs_off_429_with_an_http_date_retry_after() {
    backs_off_429("Tue, 01 Jan 2030 00:00:17 GMT", 12_000);
}

#[test]
fn device_polling_backs_off_429_with_an_invalid_retry_after() {
    backs_off_429("invalid", 10_000);
}

#[test]
fn device_polling_backs_off_429_with_a_zero_retry_after() {
    backs_off_429("0", 10_000);
}

#[test]
fn device_polling_backs_off_429_with_a_negative_retry_after() {
    backs_off_429("-1", 10_000);
}

#[test]
fn device_polling_backs_off_429_with_an_absent_retry_after() {
    backs_off_429("", 10_000);
}

#[test]
fn a_429_backoff_stops_at_the_absolute_device_expiry_without_another_poll() {
    let clock = Clock::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            return Response::json(
                200,
                &minted_with("expiresAt", json!("2030-01-01T00:00:20Z")),
            );
        }
        counted.fetch_add(1, Ordering::SeqCst);
        refusal("rate_limited", None, 429).with_header("retry-after", "60")
    });
    let (result, _session) = run_device(&api, &device_options(&clock));
    let error = result.expect_err("an expired device code");
    assert_eq!(
        error
            .downcast_ref::<DeviceSignInRefused>()
            .map(|refused| refused.code),
        Some(DeviceSignInRefusalCode::ApprovalExpired)
    );
    assert_eq!(clock.delays(), vec![5000, 15000]);
    assert_eq!(polls.load(Ordering::SeqCst), 1);
}
// verificationUri is the only display field a service can put text into: userCode and matchingCode
// must match fixed alphabets and expiresAt must be RFC 3339, so an escape sequence there fails
// normalized() instead of reaching the terminal.
#[test]
fn a_control_sequence_in_the_code_or_the_expiry_is_refused_rather_than_displayed() {
    for field in ["userCode", "matchingCode", "expiresAt"] {
        let clock = Clock::new();
        let api = FakeApi::start(move |request: &Request| {
            assert!(request.path.ends_with("/code"), "no poll may follow");
            Response::json(200, &minted_with(field, json!("\u{1b}[31mred\u{7}")))
        });
        let shown = Arc::new(AtomicUsize::new(0));
        let displayed = Arc::clone(&shown);
        let options = DeviceLoginOptions {
            show: Arc::new(move |_: &DisplayCode| {
                displayed.fetch_add(1, Ordering::SeqCst);
            }),
            ..device_options(&clock)
        };
        let (result, session) = run_device(&api, &options);
        result.expect_err("a refused device code");
        assert_eq!(
            shown.load(Ordering::SeqCst),
            0,
            "{field} reached the terminal"
        );
        assert!(session.saved().is_empty());
    }
}
