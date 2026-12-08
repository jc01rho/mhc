use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use account_core::login_session::DeviceChoice;
use account_core::loopback::{LoopbackOptions, OpenBrowser};
use account_core::protocol::SignInError;
use aws_lc_rs::agreement;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::http::{FakeApi, Request, Response};
use crate::support::{
    choosing, grant, limit_detail, locked, loopback_options, opened, parse_authorize, refusal,
    run_loopback,
};

fn is_public_key(value: &str) -> bool {
    value.len() == 43
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
}

// The TS case also lists the credential-lock files under the temporary home and asserts none holds the refresh
// token and nothing else is left there. That is a property of the session's credential store and lock, which this
// test double replaces; here the stored credential is the flow's own output.
#[test]
fn rejects_wrong_state_proves_pkce_exchanges_public_keys_and_stores_private_keys() {
    let exchanges = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let recorder = Arc::clone(&exchanges);
    let api = FakeApi::start(move |request: &Request| {
        locked(&recorder).push((request.path.clone(), request.json()));
        Response::json(200, &grant())
    });
    let challenge = Arc::new(Mutex::new(String::new()));
    let (recorded_challenge, early) = (Arc::clone(&challenge), Arc::clone(&exchanges));
    let open: OpenBrowser = Arc::new(move |url: &str| {
        let authorize = parse_authorize(url);
        assert_eq!(authorize.url.path(), "/");
        assert_eq!(
            authorize.param("code_challenge_method").as_deref(),
            Some("S256")
        );
        assert!(authorize.param("client_id").is_none());
        *locked(&recorded_challenge) = authorize.param("code_challenge").unwrap_or_default();
        assert_eq!(authorize.redirect.host_str(), Some("127.0.0.1"));
        assert!(authorize.redirect.port().is_some_and(|port| port > 0));
        let wrong = [("code", "one-use-code"), ("state", "wrong")];
        assert_eq!(authorize.get(&wrong, &[]).status, 400);
        assert!(locked(&early).is_empty());
        let state = authorize.state.as_str();
        let valid = [("code", "one-use-code"), ("state", state)];
        assert_eq!(authorize.call("POST", &valid, &[]).status, 404);
        let forwarded = [("forwarded", "for=203.0.113.1")];
        assert_eq!(authorize.get(&valid, &forwarded).status, 404);
        assert_eq!(authorize.get(&valid, &[("host", "localhost")]).status, 404);
        let repeated = [("code", "one-use-code"), ("state", state), ("state", state)];
        assert_eq!(authorize.get(&repeated, &[]).status, 400);
        assert_eq!(authorize.get(&valid, &[]).status, 200);
        opened(true)
    });
    let (result, session) = run_loopback(&api, &loopback_options("https://signin.omo.dev", open));
    result.expect("the browser sign-in");
    let exchanges = locked(&exchanges);
    assert_eq!(exchanges.len(), 1);
    let (path, body) = &exchanges[0];
    assert_eq!(path, "/v1/session/exchange");
    assert_eq!(body["kind"], json!("cli"));
    assert!(body.get("client_id").is_none());
    let verifier = body["codeVerifier"].as_str().expect("a code verifier");
    assert!((43..=128).contains(&verifier.len()));
    assert!(
        verifier
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._~-".contains(character))
    );
    assert_eq!(
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
        *locked(&challenge)
    );
    let signing_key = body["signingKey"].as_str().expect("a signing key");
    let sealing_key = body["sealingKey"].as_str().expect("a sealing key");
    assert!(is_public_key(signing_key));
    assert!(is_public_key(sealing_key));
    let saved = session.saved();
    assert_eq!(saved.len(), 1);
    assert_eq!(
        saved[0].grant.token.refresh_token,
        "synthetic-refresh-token"
    );
    let signing_der = STANDARD
        .decode(&saved[0].signing_private_key)
        .expect("a base64 signing key");
    let signing = Ed25519KeyPair::from_pkcs8(&signing_der).expect("an Ed25519 PKCS#8 key");
    assert_eq!(
        URL_SAFE_NO_PAD.encode(signing.public_key().as_ref()),
        signing_key
    );
    let sealing_der = STANDARD
        .decode(&saved[0].sealing_private_key)
        .expect("a base64 sealing key");
    let scalar = sealing_der
        .get(sealing_der.len().saturating_sub(32)..)
        .expect("the X25519 scalar");
    let sealing =
        agreement::PrivateKey::from_private_key(&agreement::X25519, scalar).expect("an X25519 key");
    let sealing_public = sealing.compute_public_key().expect("the X25519 public key");
    assert_eq!(URL_SAFE_NO_PAD.encode(sealing_public.as_ref()), sealing_key);
}

#[test]
fn device_limit_recovery_starts_a_new_authorization_instead_of_reusing_a_code() {
    let codes = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorder = Arc::clone(&codes);
    let api = FakeApi::start(move |request: &Request| {
        if request.path == "/v1/devices" {
            return Response::json(
                200,
                &json!({
                    "devices": [{ "id": "old", "name": "Old CLI", "revokedAt": null }],
                    "browsers": [],
                }),
            );
        }
        if request.method == "DELETE" {
            return Response::no_content();
        }
        let mut seen = locked(&recorder);
        seen.push(request.json()["code"].clone());
        if seen.len() == 1 {
            refusal("entitlement_required", Some(limit_detail()), 403)
        } else {
            Response::json(200, &grant())
        }
    });
    let opens = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&opens);
    let open: OpenBrowser = Arc::new(move |url: &str| {
        let authorize = parse_authorize(url);
        let number = counted.fetch_add(1, Ordering::SeqCst) + 1;
        assert_eq!(authorize.deliver(&format!("code-{number}")).status, 200);
        opened(true)
    });
    let offers = Arc::new(Mutex::new(Vec::<Vec<DeviceChoice>>::new()));
    let options = LoopbackOptions {
        choose_device: choosing(Some("old"), &offers),
        ..loopback_options("https://signin.omo.dev", open)
    };
    let (result, session) = run_loopback(&api, &options);
    result.expect("the sign-in after removing a device");
    assert_eq!(*locked(&codes), vec![json!("code-1"), json!("code-2")]);
    assert_eq!(opens.load(Ordering::SeqCst), 2);
    assert_eq!(session.saved().len(), 1);
}

// #6503: the digest rides the exchange; machine_exists ends the sign-in without offering to remove any device.
#[test]
fn sends_machine_digest_with_the_exchange_and_machine_exists_ends_the_sign_in_without_removing_a_device()
 {
    let digest = "d".repeat(64);
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let digests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let (recorded_calls, recorded_digests) = (Arc::clone(&seen), Arc::clone(&digests));
    let api = FakeApi::start(move |request: &Request| {
        locked(&recorded_calls).push(format!("{} {}", request.method, request.path));
        locked(&recorded_digests).push(request.json()["machineDigest"].clone());
        refusal(
            "machine_exists",
            Some(json!({ "deviceId": "dev-existing" })),
            409,
        )
    });
    let open: OpenBrowser = Arc::new(|url: &str| {
        assert_eq!(parse_authorize(url).deliver("one-use-code").status, 200);
        opened(true)
    });
    let offers = Arc::new(Mutex::new(Vec::<Vec<DeviceChoice>>::new()));
    let options = LoopbackOptions {
        name: "Test CLI".to_string(),
        machine_digest: Some(digest.clone()),
        choose_device: choosing(Some("old"), &offers),
        ..loopback_options("https://signin.omo.dev", open)
    };
    let (result, session) = run_loopback(&api, &options);
    let error = result.expect_err("a machine that already has its device");
    assert!(
        error
            .to_string()
            .contains("This computer already has an OmO device")
    );
    assert_eq!(*locked(&seen), vec!["POST /v1/session/exchange"]);
    assert_eq!(*locked(&digests), vec![json!(digest)]);
    assert!(session.saved().is_empty());
    assert!(locked(&offers).is_empty());
}

// The recovery bound is the one place this port deliberately differs from the original, so it is pinned here: five
// devices are removed and the next refusal ends the sign-in. Checking the bound after the removal removed one device
// past the limit and then gave up, taking a device the sign-in never went on to use.
#[test]
fn the_recovery_bound_stops_before_removing_a_device_it_will_not_use() {
    let removals = Arc::new(AtomicUsize::new(0));
    let deleted = Arc::clone(&removals);
    let api = FakeApi::start(move |request: &Request| {
        if request.path == "/v1/devices" {
            return Response::json(
                200,
                &json!({
                    "devices": [{ "id": "old", "name": "Old CLI", "revokedAt": null }],
                    "browsers": [],
                }),
            );
        }
        if request.method == "DELETE" {
            deleted.fetch_add(1, Ordering::SeqCst);
            return Response::no_content();
        }
        refusal("entitlement_required", Some(limit_detail()), 403)
    });
    let opens = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&opens);
    let open: OpenBrowser = Arc::new(move |url: &str| {
        let number = counted.fetch_add(1, Ordering::SeqCst) + 1;
        assert_eq!(
            parse_authorize(url)
                .deliver(&format!("code-{number}"))
                .status,
            200
        );
        opened(true)
    });
    let options = LoopbackOptions {
        choose_device: choosing(Some("old"), &Arc::new(Mutex::new(Vec::new()))),
        ..loopback_options("https://signin.omo.dev", open)
    };
    let (result, session) = run_loopback(&api, &options);
    let error = result.expect_err("a service that keeps naming another device");
    assert_eq!(
        error
            .downcast_ref::<SignInError>()
            .map(|error| error.message.as_str()),
        Some("Sign-in gave up after removing several devices.")
    );
    assert_eq!(removals.load(Ordering::SeqCst), 5);
    assert_eq!(opens.load(Ordering::SeqCst), 6);
    assert!(session.saved().is_empty());
}
