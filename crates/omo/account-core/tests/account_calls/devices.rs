use std::sync::atomic::{AtomicBool, Ordering};

use account_core::devices::{
    DevicesError, RevokeOutcome, RevokeTarget, is_device_revoked, list_live_devices, rename_device,
    revoke_device,
};
use account_core::live_device::LiveDevice;
use account_core::service_session::{Method, ServiceRequest};
use serde_json::{Value, json};

use crate::support::{FakeService, Reply, SessionFailure, assert_contract, calls};

const TOKEN: &str = "access-fixture";

fn two_devices() -> Value {
    json!({ "devices": [
        { "id": "a", "name": "device-a", "current": true, "revokedAt": null, "lastSeenAt": "2026-11-19T00:00:00Z" },
        { "id": "b", "name": "device-b", "revokedAt": "2026-11-18T00:00:00Z" },
    ] })
}

fn live(value: Value) -> LiveDevice {
    serde_json::from_value(value).expect("live device")
}

fn target(id: &str) -> RevokeTarget<'_> {
    RevokeTarget {
        id,
        this_device_id: Some("a"),
        confirm_name: None,
        listed: None,
    }
}

/// Lists `a` (current) and `dev/b`, and drops `dev/b` from the list once a delete reached it.
fn revoking_service() -> FakeService {
    let revoked = AtomicBool::new(false);
    FakeService::start(move |request| {
        if request.method == "DELETE" {
            revoked.store(true, Ordering::SeqCst);
            return Reply::empty(204);
        }
        let b_revoked = if revoked.load(Ordering::SeqCst) {
            json!("2026-12-07T00:00:00Z")
        } else {
            Value::Null
        };
        Reply::json(
            200,
            json!({ "devices": [
                { "id": "a", "name": "device-a", "current": true, "revokedAt": null },
                { "id": "dev/b", "name": "device-b", "revokedAt": b_revoked },
            ] }),
        )
    })
}

#[test]
fn a_list_with_a_revoked_device_answers_only_live_devices_with_this_sign_ins_bearer() {
    let service = FakeService::start(|_| Reply::json(200, two_devices()));
    let devices = list_live_devices(&service.session(TOKEN), None).expect("listed");
    assert_eq!(
        devices,
        vec![live(
            json!({ "id": "a", "name": "device-a", "lastSeenAt": "2026-11-19T00:00:00Z", "current": true })
        )]
    );
    let seen = service.seen();
    assert_eq!(calls(&seen), vec![("GET", "/v1/devices")]);
    assert_contract(&seen, TOKEN);
}

#[test]
fn a_body_without_a_device_list_is_an_error_not_an_empty_list() {
    let service = FakeService::start(|_| Reply::json(200, json!({})));
    assert!(matches!(
        list_live_devices(&service.session(TOKEN), None),
        Err(DevicesError::InvalidList)
    ));
}

#[test]
fn a_cancelled_signal_ends_the_read_before_anything_is_sent() {
    let service = FakeService::start(|_| Reply::json(200, two_devices()));
    let cancelled = || true;
    assert!(matches!(
        list_live_devices(&service.session(TOKEN), Some(&cancelled)),
        Err(DevicesError::Session(SessionFailure::Cancelled))
    ));
    assert!(service.seen().is_empty());
}

#[test]
fn is_device_revoked_reads_the_revoked_row_the_live_list_drops() {
    let service = FakeService::start(|_| Reply::json(200, two_devices()));
    let session = service.session(TOKEN);
    assert!(is_device_revoked(&session, "b").expect("read"));
    assert!(!is_device_revoked(&session, "a").expect("read"));
    assert!(!is_device_revoked(&session, "unknown").expect("read"));
    assert_contract(&service.seen(), TOKEN);
}

#[test]
fn revoking_another_device_deletes_it_by_its_encoded_id_and_confirms_on_a_fresh_list() {
    let service = revoking_service();
    let outcome = revoke_device(
        &service.session(TOKEN),
        &RevokeTarget {
            confirm_name: Some("device-b"),
            ..target("dev/b")
        },
    )
    .expect("revoked");
    assert_eq!(
        outcome,
        RevokeOutcome::Revoked(live(
            json!({ "id": "dev/b", "name": "device-b", "current": false })
        ))
    );
    let seen = service.seen();
    assert_eq!(
        calls(&seen),
        vec![
            ("GET", "/v1/devices"),
            ("DELETE", "/v1/devices/dev%2Fb"),
            ("GET", "/v1/devices"),
        ]
    );
    assert_contract(&seen, TOKEN);
}

#[test]
fn this_device_a_wrong_confirmation_and_an_unknown_id_are_refused_before_any_delete() {
    let service = revoking_service();
    let session = service.session(TOKEN);
    let current = revoke_device(
        &session,
        &RevokeTarget {
            this_device_id: None,
            ..target("a")
        },
    )
    .expect("answered");
    assert!(matches!(current, RevokeOutcome::ThisDevice(device) if device.id == "a"));
    // A service that does not mark the stored credential's device current still never gets it revoked.
    let stored = revoke_device(
        &session,
        &RevokeTarget {
            this_device_id: Some("dev/b"),
            ..target("dev/b")
        },
    )
    .expect("answered");
    assert!(matches!(stored, RevokeOutcome::ThisDevice(device) if device.id == "dev/b"));
    let mismatch = revoke_device(
        &session,
        &RevokeTarget {
            confirm_name: Some("device-c"),
            ..target("dev/b")
        },
    )
    .expect("answered");
    assert!(matches!(mismatch, RevokeOutcome::ConfirmationMismatch(_)));
    let missing = revoke_device(&session, &target("unknown")).expect("answered");
    assert_eq!(missing, RevokeOutcome::NotFound);
    let seen = service.seen();
    assert!(seen.iter().all(|request| request.method == "GET"));
    assert_contract(&seen, TOKEN);
}

#[test]
fn a_delete_another_caller_beat_with_a_404_counts_once_the_list_drops_the_device() {
    let service = FakeService::start(|request| {
        if request.method == "DELETE" {
            return Reply::refusal("not_found", None, 404);
        }
        Reply::json(
            200,
            json!({ "devices": [{ "id": "a", "name": "device-a", "current": true, "revokedAt": null }] }),
        )
    });
    let listed = [live(
        json!({ "id": "b", "name": "device-b", "current": false }),
    )];
    let outcome = revoke_device(
        &service.session(TOKEN),
        &RevokeTarget {
            listed: Some(&listed[..]),
            ..target("b")
        },
    )
    .expect("revoked");
    assert!(matches!(outcome, RevokeOutcome::Revoked(device) if device.id == "b"));
    let seen = service.seen();
    assert_eq!(
        calls(&seen),
        vec![("DELETE", "/v1/devices/b"), ("GET", "/v1/devices")]
    );
    assert_contract(&seen, TOKEN);
}

#[test]
fn a_delete_refused_otherwise_is_the_sessions_error_and_a_device_still_listed_is_still_live() {
    let refusing = FakeService::start(|request| {
        if request.method == "DELETE" {
            return Reply::refusal("forbidden", None, 403);
        }
        Reply::json(
            200,
            json!({ "devices": [{ "id": "b", "name": "device-b", "revokedAt": null }] }),
        )
    });
    assert!(matches!(
        revoke_device(&refusing.session(TOKEN), &target("b")),
        Err(DevicesError::Session(SessionFailure::Refused(_)))
    ));
    let ignoring = FakeService::start(|request| {
        if request.method == "DELETE" {
            return Reply::empty(204);
        }
        Reply::json(
            200,
            json!({ "devices": [{ "id": "b", "name": "device-b", "revokedAt": null }] }),
        )
    });
    assert!(matches!(
        revoke_device(&ignoring.session(TOKEN), &target("b")).expect("answered"),
        RevokeOutcome::StillLive(_)
    ));
    assert_contract(&ignoring.seen(), TOKEN);
}

#[test]
fn renaming_patches_the_name_as_json_and_answers_the_device_as_relisted() {
    let renamed = AtomicBool::new(false);
    let service = FakeService::start(move |request| {
        if request.method == "PATCH" {
            renamed.store(true, Ordering::SeqCst);
            return Reply::empty(204);
        }
        let name = if renamed.load(Ordering::SeqCst) {
            "build box"
        } else {
            "device-a"
        };
        Reply::json(
            200,
            json!({ "devices": [{ "id": "dev a", "name": name, "current": true, "revokedAt": null }] }),
        )
    });
    let session = service.session(TOKEN);
    let device = rename_device(&session, "dev a", "build box", None).expect("renamed");
    assert_eq!(
        device.map(|device| device.name),
        Some("build box".to_string())
    );
    let gone = rename_device(&session, "other", "x", None).expect("renamed");
    assert_eq!(gone, None);
    let seen = service.seen();
    assert_eq!(
        calls(&seen)[..2],
        [("PATCH", "/v1/devices/dev%20a"), ("GET", "/v1/devices")]
    );
    assert_eq!(seen[0].body, Some(json!({ "name": "build box" })));
    assert_contract(&seen, TOKEN);
}

#[test]
fn a_requests_debug_form_names_neither_the_token_nor_the_body() {
    let request = ServiceRequest::new(Method::Post, "secret-access-token")
        .with_json(&json!({ "session": "secret-session" }));
    let shown = format!("{request:?}");
    assert!(shown.contains("authorization"));
    assert!(!shown.contains("secret-access-token"));
    assert!(!shown.contains("secret-session"));
}
