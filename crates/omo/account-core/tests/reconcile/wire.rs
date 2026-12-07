//! `reconcile_device` and `settle_owed_revokes` over a real loopback socket: the request a
//! service sees, and the answer, a 204 or an error envelope, that comes back through the typed
//! refusal. The in-memory cases pin each decision; these pin that the two modules speak the
//! wire the service expects, with the headers, bodies and bearer a real HTTP client would send.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use account_core::credential_owner::CredentialOwner;
use account_core::device_name::device_platform;
use account_core::machine_reconcile::{
    ReconcileOptions, TextFuture, UnitFuture, machine_refusal_path, reconcile_device,
};
use account_core::owed_revoke::{
    OwedRevokeOutcome, SettleOptions, owe_revoke, owed_revoke_path, settle_owed_revokes,
};
use account_core::protocol::Credentials;
use futures::executor::block_on;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::support::{
    ACCOUNT_ID, API, DAY_MS, DEVICE_ID, DIGEST, FakeApi, FakeRequest, FakeResponse, NOW_MS,
    TemporaryHome, child_env, clock, credentials, limit_detail, locked, machine, minted,
    no_own_device, over_http, temporary_home,
};

struct Fixup {
    lines: Vec<String>,
    renamed: Vec<String>,
}

fn refusal_path(home: &TemporaryHome) -> PathBuf {
    machine_refusal_path(
        home.path().to_str().expect("a UTF-8 temporary path"),
        "credential-1",
    )
}

fn fix_up(origin: &str, credentials: &Credentials, refusal_path: &Path) -> Fixup {
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let renamed: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = {
        let lines = Arc::clone(&lines);
        move |line: &str| locked(&lines).push(line.to_owned())
    };
    let record = {
        let renamed = Arc::clone(&renamed);
        move |name: String| -> UnitFuture {
            locked(&renamed).push(name);
            Box::pin(async { Ok(()) })
        }
    };
    let account_of =
        |_token: String| -> TextFuture { Box::pin(async { Ok(Some(ACCOUNT_ID.to_owned())) }) };
    let request = over_http(origin);
    let identity = machine(Some(DIGEST));
    let signal = CancellationToken::new();
    block_on(reconcile_device(ReconcileOptions {
        api: API,
        credentials,
        machine: &identity,
        now_ms: NOW_MS,
        request: request.as_ref(),
        account_of: &account_of,
        renamed: &record,
        refusal_path,
        log: &log,
        signal: &signal,
    }));
    let lines = locked(&lines).clone();
    let renamed = locked(&renamed).clone();
    Fixup { lines, renamed }
}

fn summary(requests: &[FakeRequest]) -> Vec<String> {
    requests
        .iter()
        .map(|request| format!("{} {}", request.method, request.path))
        .collect()
}

fn own_row(name: &str, machine_bound: bool) -> Value {
    json!({
        "id": DEVICE_ID,
        "name": name,
        "current": true,
        "revokedAt": null,
        "machineBound": machine_bound,
    })
}

mod the_device_fixup {
    use super::*;

    #[test]
    fn a_bind_and_a_rename_cross_the_wire_as_the_service_expects_them() {
        let seen: Arc<Mutex<Vec<FakeRequest>>> = Arc::default();
        let log = Arc::clone(&seen);
        let api = FakeApi::start(move |request| {
            locked(&log).push(request.clone());
            match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/v1/devices") => FakeResponse::json(
                    200,
                    &json!({ "devices": [own_row("omo CLI on build-box", false)], "browsers": [] }),
                ),
                ("PUT", "/v1/devices/current/machine") => {
                    FakeResponse::json(200, &json!({ "deviceId": DEVICE_ID }))
                }
                ("PATCH", _) => FakeResponse::no_content(),
                _ => FakeResponse::refused("not_found", None, 404),
            }
        });
        let home = temporary_home();

        let run = fix_up(
            api.origin(),
            &credentials("omo CLI on build-box"),
            &refusal_path(&home),
        );
        let seen = locked(&seen).clone();
        assert_eq!(
            summary(&seen),
            [
                "GET /v1/devices".to_owned(),
                "PUT /v1/devices/current/machine".to_owned(),
                format!("PATCH /v1/devices/{DEVICE_ID}"),
            ]
        );
        for request in &seen {
            assert_eq!(
                request.header("authorization"),
                Some("Bearer synthetic-access-token")
            );
            assert!(request.header("omo-contract-version").is_some());
        }
        assert_eq!(seen[1].header("content-type"), Some("application/json"));
        let bind: Value = serde_json::from_str(&seen[1].body).expect("a JSON bind");
        assert_eq!(bind["machineDigest"], DIGEST);
        assert_eq!(bind["issuedAt"], NOW_MS / 1000);
        assert!(
            bind["signature"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
        assert_eq!(seen[2].body, r#"{"name":"build-box"}"#);
        assert_eq!(run.renamed, ["build-box"]);
        assert!(run.lines.is_empty());
    }

    #[test]
    fn a_machine_exists_envelope_arrives_as_the_refusal_the_fixup_remembers() {
        let api = FakeApi::start(|request| match request.method.as_str() {
            "GET" => FakeResponse::json(
                200,
                &json!({ "devices": [own_row("build-box", false)], "browsers": [] }),
            ),
            _ => FakeResponse::refused(
                "machine_exists",
                Some(json!({ "deviceId": "device-9", "deviceName": "other" })),
                409,
            ),
        });
        let home = temporary_home();
        let path = refusal_path(&home);

        let run = fix_up(api.origin(), &credentials("build-box"), &path);
        assert_eq!(run.lines.len(), 1);
        assert!(run.lines[0].starts_with("omo: another OmO device already holds this computer"));
        assert!(path.exists());
    }

    #[test]
    fn a_device_list_that_names_no_device_of_the_sign_in_is_logged_and_nothing_more_is_sent() {
        let seen: Arc<Mutex<Vec<FakeRequest>>> = Arc::default();
        let log = Arc::clone(&seen);
        let api = FakeApi::start(move |request| {
            locked(&log).push(request.clone());
            no_own_device(&request).unwrap_or_else(|| FakeResponse::refused("not_found", None, 404))
        });
        let home = temporary_home();

        let run = fix_up(
            api.origin(),
            &credentials("omo CLI on build-box"),
            &refusal_path(&home),
        );
        assert_eq!(summary(&locked(&seen)), ["GET /v1/devices"]);
        assert_eq!(run.lines.len(), 1);
        assert!(run.lines[0].contains("this device's entry in the account's device list"));
    }
}

fn signed_in(device: &str) -> Credentials {
    let mut signed_in = credentials(&format!("CLI {device}"));
    signed_in.grant.token.access_token = format!("access-{device}");
    signed_in.grant.device.id = device.to_owned();
    signed_in.account_id = None;
    signed_in.grant.owner = Some(CredentialOwner {
        account_id: ACCOUNT_ID.to_owned(),
        device_id: device.to_owned(),
        family_id: format!("family-{device}"),
        generation: 1,
        owner_handle: "h".to_owned(),
    });
    signed_in
}

fn settle(origin: &str, path: &Path, signed_in: &Credentials, now_ms: i64) -> OwedRevokeOutcome {
    let request = over_http(origin);
    let under_lock = |action: UnitFuture| -> UnitFuture { action };
    block_on(settle_owed_revokes(SettleOptions {
        path,
        signed_in,
        now_ms,
        request: request.as_ref(),
        locked: &under_lock,
    }))
    .expect("the settle")
}

mod the_owed_revoke {
    use super::*;

    fn account_devices() -> Value {
        let platform = device_platform().expect("a supported platform").as_str();
        json!({ "devices": [
            { "id": "device-1", "kind": "cli", "platform": platform, "current": false, "revokedAt": null },
            { "id": "device-2", "kind": "cli", "platform": platform, "current": true, "revokedAt": null },
        ], "browsers": [] })
    }

    #[test]
    fn a_revoke_crosses_the_wire_with_the_new_devices_bearer_and_an_unavailable_service_keeps_it() {
        let down = Arc::new(AtomicBool::new(true));
        let seen: Arc<Mutex<Vec<FakeRequest>>> = Arc::default();
        let (switch, log) = (Arc::clone(&down), Arc::clone(&seen));
        let api = FakeApi::start(move |request| {
            locked(&log).push(request.clone());
            if request.method == "GET" {
                FakeResponse::json(200, &account_devices())
            } else if switch.load(Ordering::SeqCst) {
                FakeResponse::refused("unavailable", None, 503)
            } else {
                FakeResponse::no_content()
            }
        });
        let home = temporary_home();
        let path = owed_revoke_path(home.path().to_str().expect("a UTF-8 path"), "credential-1");
        owe_revoke(&path, "device-1", Some(ACCOUNT_ID), NOW_MS).expect("the owe");
        let second = signed_in("device-2");

        let first_try = settle(api.origin(), &path, &second, NOW_MS);
        assert_eq!(first_try.unsent, 1);
        assert!(path.exists());

        down.store(false, Ordering::SeqCst);
        assert_eq!(
            settle(api.origin(), &path, &second, NOW_MS),
            OwedRevokeOutcome::default()
        );
        assert!(!path.exists());

        let revokes: Vec<(String, Option<String>)> = locked(&seen)
            .iter()
            .filter(|request| request.method == "DELETE")
            .map(|request| {
                (
                    request.path.clone(),
                    request.header("authorization").map(str::to_owned),
                )
            })
            .collect();
        assert_eq!(
            revokes,
            vec![
                (
                    "/v1/devices/device-1".to_owned(),
                    Some("Bearer access-device-2".to_owned())
                );
                2
            ]
        );
    }

    #[test]
    fn a_lasting_refusal_envelope_is_reported_by_its_code() {
        let api = FakeApi::start(|request| {
            if request.method == "GET" {
                FakeResponse::json(200, &account_devices())
            } else {
                FakeResponse::refused("forbidden", None, 403)
            }
        });
        let home = temporary_home();
        let path = owed_revoke_path(home.path().to_str().expect("a UTF-8 path"), "credential-1");
        owe_revoke(&path, "device-1", Some(ACCOUNT_ID), NOW_MS).expect("the owe");

        let outcome = settle(api.origin(), &path, &signed_in("device-2"), NOW_MS);
        assert_eq!(outcome.refused, ["forbidden"]);
        assert!(!path.exists());
    }

    #[test]
    fn an_owe_expires_once_the_injected_clock_has_slept_past_its_lifetime() {
        let api = FakeApi::start(|_| FakeResponse::json(200, &account_devices()));
        let home = temporary_home();
        let path = owed_revoke_path(home.path().to_str().expect("a UTF-8 path"), "credential-1");
        let mut clock = clock();
        owe_revoke(&path, "device-gone", None, clock.now()).expect("the owe");
        let second = signed_in("device-2");

        clock.sleep(30 * DAY_MS);
        assert_eq!(settle(api.origin(), &path, &second, clock.now()).expired, 0);
        assert!(path.exists());

        clock.sleep(1);
        assert_eq!(settle(api.origin(), &path, &second, clock.now()).expired, 1);
        assert!(!path.exists());
        assert_eq!(clock.delays, [30 * DAY_MS, 1]);
    }
}

mod the_fixtures {
    use super::*;

    #[test]
    fn the_minted_device_code_and_the_limit_are_valid_on_the_wire() {
        assert_eq!(minted().validate(), Ok(()));
        assert_eq!(minted().normalized(), Ok(minted()));
        assert_eq!(limit_detail().validate(), Ok(()));
    }

    #[test]
    fn a_child_gets_only_the_variables_an_os_started_process_has() {
        let home = temporary_home();
        let env = child_env(home.path());
        let keys: Vec<&str> = env.iter().map(|(key, _)| key.as_str()).collect();

        assert!(keys.contains(&"HOME") && keys.contains(&"USERPROFILE"));
        assert!(keys.iter().all(|key| {
            [
                "PATH",
                "HOME",
                "USERPROFILE",
                "SystemRoot",
                "SystemDrive",
                "WINDIR",
                "PATHEXT",
                "ComSpec",
            ]
            .contains(key)
        }));
        assert!(
            !keys
                .iter()
                .any(|key| key.to_ascii_lowercase().ends_with("_proxy"))
        );
    }

    #[test]
    fn the_clock_moves_only_when_a_test_sleeps() {
        let mut clock = clock();
        assert_eq!(clock.now(), NOW_MS);

        clock.sleep(5_000);
        assert_eq!(clock.now(), NOW_MS + 5_000);
        assert_eq!(clock.delays, [5_000]);
    }
}
