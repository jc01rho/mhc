use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use account_core::device_flow::{
    DeviceLoginOptions, DeviceSignInRefusalCode, DeviceSignInRefused, DisplayCode,
};
use account_core::login_session::{DeviceChoice, LoginError};
use serde_json::{Value, json};

use crate::http::{FakeApi, Request, Response};
use crate::support::{
    Clock, choosing, device_options, grant, limit_detail, locked, minted, minted_with, refusal,
    run_device,
};

fn device_code() -> String {
    format!("dc.{}", "a".repeat(43))
}

fn refusal_code(error: &LoginError) -> Option<DeviceSignInRefusalCode> {
    error
        .downcast_ref::<DeviceSignInRefused>()
        .map(|refused| refused.code)
}

#[test]
fn prints_codes_backs_off_pending_and_slow_down_and_persists_approval() {
    let clock = Clock::new();
    let outcomes = Mutex::new(VecDeque::from([
        "authorization_pending",
        "slow_down",
        "approved",
    ]));
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorder = Arc::clone(&seen);
    let api = FakeApi::start(move |request: &Request| {
        locked(&recorder).push(request.json());
        if request.path.ends_with("/code") {
            return Response::json(200, &minted());
        }
        match locked(&outcomes).pop_front() {
            Some("approved") => Response::json(200, &grant()),
            other => refusal(other.unwrap_or("invalid_grant"), None, 400),
        }
    });
    let shown = Arc::new(Mutex::new(Vec::<DisplayCode>::new()));
    let displayed = Arc::clone(&shown);
    let options = DeviceLoginOptions {
        name: "Test CLI".to_string(),
        show: Arc::new(move |code: &DisplayCode| locked(&displayed).push(code.clone())),
        ..device_options(&clock)
    };
    let (result, session) = run_device(&api, &options);
    result.expect("the approved sign-in");
    assert_eq!(clock.delays(), vec![5000, 5000, 10000]);
    assert_eq!(
        *locked(&shown),
        vec![DisplayCode {
            verification_uri: "https://signin.omo.dev/device?code=BCDF-GHJK".to_string(),
            user_code: "BCDF-GHJK".to_string(),
            matching_code: "482 913".to_string(),
            expires_at: "2030-01-01T00:05:00.000Z".to_string(),
        }]
    );
    assert!(!format!("{:?}", locked(&shown)).contains(&device_code()));
    let saved = session.saved();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].grant.token.access_token, "synthetic-access-token");
    let seen = locked(&seen);
    assert_eq!(seen.len(), 4);
    assert_eq!(
        seen[0],
        json!({ "client": { "name": "Test CLI", "platform": "linux" } })
    );
    for body in seen.iter().skip(1) {
        assert!(body.get("userCode").is_none());
        assert_eq!(body["deviceCode"], json!(device_code()));
    }
}

fn stops_without_minting_or_polling_again(code: &'static str, expected: DeviceSignInRefusalCode) {
    let clock = Clock::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            return Response::json(200, &minted());
        }
        counted.fetch_add(1, Ordering::SeqCst);
        refusal(code, None, 400)
    });
    let (result, session) = run_device(&api, &device_options(&clock));
    let error = result.expect_err("a refused approval");
    assert_eq!(refusal_code(&error), Some(expected));
    assert_eq!(polls.load(Ordering::SeqCst), 1);
    assert!(session.saved().is_empty());
}

#[test]
fn stops_on_access_denied_without_minting_or_polling_again() {
    stops_without_minting_or_polling_again(
        "access_denied",
        DeviceSignInRefusalCode::ApprovalDenied,
    );
}

#[test]
fn stops_on_expired_token_without_minting_or_polling_again() {
    stops_without_minting_or_polling_again(
        "expired_token",
        DeviceSignInRefusalCode::ApprovalExpired,
    );
}

#[test]
fn stops_on_invalid_grant_without_minting_or_polling_again() {
    stops_without_minting_or_polling_again(
        "invalid_grant",
        DeviceSignInRefusalCode::ApprovalExpired,
    );
}

#[test]
fn stops_at_expires_at_without_one_late_poll() {
    let clock = Clock::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            return Response::json(
                200,
                &minted_with("expiresAt", json!("2030-01-01T00:00:05.000Z")),
            );
        }
        counted.fetch_add(1, Ordering::SeqCst);
        refusal("authorization_pending", None, 400)
    });
    let (result, _session) = run_device(&api, &device_options(&clock));
    let error = result.expect_err("an expired code");
    assert_eq!(
        refusal_code(&error),
        Some(DeviceSignInRefusalCode::ApprovalExpired)
    );
    assert_eq!(polls.load(Ordering::SeqCst), 0);
    assert_eq!(clock.delays(), vec![5000]);
}

fn device_limit(chosen: Option<&str>) {
    let clock = Clock::new();
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let device_codes = Arc::new(Mutex::new(Vec::<Value>::new()));
    let management = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let polls = Arc::new(AtomicUsize::new(0));
    let (recorded_calls, recorded_codes, recorded_management, counted) = (
        Arc::clone(&calls),
        Arc::clone(&device_codes),
        Arc::clone(&management),
        Arc::clone(&polls),
    );
    let api = FakeApi::start(move |request: &Request| {
        locked(&recorded_calls).push(format!("{} {}", request.method, request.path));
        match request.path.as_str() {
            "/v1/device/code" => Response::json(200, &minted()),
            "/v1/device/token" => {
                locked(&recorded_codes).push(request.json()["deviceCode"].clone());
                if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                    refusal("entitlement_required", Some(limit_detail()), 403)
                } else {
                    Response::json(200, &grant())
                }
            }
            _ => {
                locked(&recorded_management)
                    .push(request.header("authorization").map(str::to_string));
                if request.method == "DELETE" {
                    Response::no_content()
                } else {
                    Response::json(
                        200,
                        &json!({
                            "devices": [{ "id": "old", "name": "Old", "revokedAt": null }],
                            "browsers": [],
                        }),
                    )
                }
            }
        }
    });
    let offers = Arc::new(Mutex::new(Vec::<Vec<DeviceChoice>>::new()));
    let options = DeviceLoginOptions {
        choose_device: choosing(chosen, &offers),
        ..device_options(&clock)
    };
    let (result, session) = run_device(&api, &options);
    let mut expected = vec![
        "POST /v1/device/code",
        "POST /v1/device/token",
        "GET /v1/devices",
    ];
    if chosen.is_some() {
        result.expect("the sign-in after removing a device");
        expected.extend(["DELETE /v1/devices/old", "POST /v1/device/token"]);
        assert_eq!(session.saved().len(), 1);
    } else {
        let error = result.expect_err("a declined removal");
        assert_eq!(
            refusal_code(&error),
            Some(DeviceSignInRefusalCode::DeviceLimit)
        );
        assert!(session.saved().is_empty());
    }
    assert_eq!(*locked(&calls), expected);
    let offered = locked(&offers);
    let first_offer = offered.first().and_then(|devices| devices.first());
    assert_eq!(first_offer.map(|device| device.id.as_str()), Some("old"));
    let management = locked(&management);
    assert!(!management.is_empty());
    assert!(
        management
            .iter()
            .all(|header| header.as_deref() == Some("Bearer synthetic-management"))
    );
    assert!(
        locked(&device_codes)
            .iter()
            .all(|code| *code == json!(device_code()))
    );
}

#[test]
fn device_limit_lists_revokes_the_selected_device_and_retries_the_same_approved_code() {
    device_limit(Some("old"));
}

#[test]
fn device_limit_decline_changes_nothing() {
    device_limit(None);
}

fn invalid_detail_never_offers_revoke(detail: Option<Value>) {
    let clock = Clock::new();
    let api = FakeApi::start(move |request: &Request| {
        if request.path.ends_with("/code") {
            Response::json(200, &minted())
        } else {
            refusal("entitlement_required", detail.clone(), 403)
        }
    });
    let offers = Arc::new(Mutex::new(Vec::<Vec<DeviceChoice>>::new()));
    let options = DeviceLoginOptions {
        choose_device: choosing(Some("old"), &offers),
        ..device_options(&clock)
    };
    let (result, _session) = run_device(&api, &options);
    assert!(result.is_err());
    assert!(locked(&offers).is_empty());
}

#[test]
fn a_missing_entitlement_detail_never_offers_revoke() {
    invalid_detail_never_offers_revoke(None);
}

#[test]
fn an_empty_entitlement_detail_never_offers_revoke() {
    invalid_detail_never_offers_revoke(Some(json!({})));
}

#[test]
fn a_malformed_limit_never_offers_revoke() {
    let mut detail = limit_detail();
    detail["limit"] = json!("bad");
    invalid_detail_never_offers_revoke(Some(detail));
}

#[test]
fn an_unknown_limit_reason_never_offers_revoke() {
    let mut detail = limit_detail();
    detail["reason"] = json!("billing_closed");
    invalid_detail_never_offers_revoke(Some(detail));
}

// #6503: the digest rides the token poll, and a machine that already has its device is a terminal refusal.
#[test]
fn sends_machine_digest_with_the_token_poll_and_machine_exists_stops_without_retry_save_or_removal()
{
    let digest = "c".repeat(64);
    let clock = Clock::new();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let digests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let (recorded_calls, recorded_digests) = (Arc::clone(&seen), Arc::clone(&digests));
    let api = FakeApi::start(move |request: &Request| {
        locked(&recorded_calls).push(format!("{} {}", request.method, request.path));
        if request.path.ends_with("/code") {
            return Response::json(200, &minted());
        }
        locked(&recorded_digests).push(request.json()["machineDigest"].clone());
        refusal(
            "machine_exists",
            Some(json!({ "deviceId": "dev-existing" })),
            409,
        )
    });
    let offers = Arc::new(Mutex::new(Vec::<Vec<DeviceChoice>>::new()));
    let options = DeviceLoginOptions {
        machine_digest: Some(digest.clone()),
        choose_device: choosing(Some("old"), &offers),
        ..device_options(&clock)
    };
    let (result, session) = run_device(&api, &options);
    let error = result.expect_err("a machine that already has its device");
    assert!(
        error
            .to_string()
            .contains("This computer already has an OmO device")
    );
    assert_eq!(
        *locked(&seen),
        vec!["POST /v1/device/code", "POST /v1/device/token"]
    );
    assert_eq!(*locked(&digests), vec![json!(digest)]);
    assert!(session.saved().is_empty());
    assert!(locked(&offers).is_empty());
}
