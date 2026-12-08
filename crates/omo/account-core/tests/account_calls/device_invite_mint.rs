use account_core::device_invite::{GrantSpendBody, InviteMintBody, sha256_hex};
use account_core::device_invite_mint::{
    MintAnswer, MintOptions, MintRefusalCode, mint_device_invite, spend_enrollment_grant,
};
use account_core::protocol::Platform;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

use crate::support::{FakeService, Reply, Seen, assert_contract, calls};

const ISSUER: &str = "https://auth.example.test";
/// 2030-01-01T00:00:00Z in milliseconds.
const NOW: i64 = 1_893_456_000_000;
const SESSION: &str = "01a229e9-32f8-7629-b517-601149b3ab95";
const REGISTERED_KEY: &str = "registered-device-key";

// The Ed25519 signer (`sign_with_device_key`) lands with the device-keys slice; the mint takes its signer as an
// option, so this keyed digest stands in for it: only the key the service registered reproduces it over the
// transcript the service rebuilds.
fn keyed_signature(key: &str, transcript: &str) -> String {
    sha256_hex(&format!("{key}\n{transcript}"))
}

fn invite() -> String {
    format!("dit1.YWNjLTE.{}", "i".repeat(43))
}

fn token(claims: Value) -> String {
    let segment = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    format!(
        "{}.{}.signature",
        segment(json!({ "alg": "EdDSA" })),
        segment(claims)
    )
}

fn device_token() -> String {
    token(json!({ "iss": ISSUER, "acc": "acc-1", "dev": "dev-1", "sub": "user-1" }))
}

fn mint_body() -> InviteMintBody {
    InviteMintBody {
        signing_key: "N".repeat(43),
        platform: Platform::Linux,
        name: "box".to_string(),
    }
}

fn grant_body() -> GrantSpendBody {
    GrantSpendBody {
        mint: mint_body(),
        grant: "grant-1".to_string(),
        session: SESSION.to_string(),
        provider: Some("instabox".to_string()),
    }
}

fn refused(code: MintRefusalCode, details: Option<Value>) -> MintAnswer {
    MintAnswer::Refused { code, details }
}

fn minted_reply() -> Reply {
    Reply::json(
        201,
        json!({ "invite": invite(), "expiresAt": "2030-01-01T00:05:00Z" }),
    )
}

fn mint_on(
    service: &FakeService,
    access_token: &str,
    signing_key: &str,
    spend: bool,
) -> MintAnswer {
    let sign = |text: &str| -> Result<String, String> { Ok(keyed_signature(signing_key, text)) };
    let now = || NOW;
    let options = MintOptions {
        sign: &sign,
        now: Some(&now),
    };
    let session = service.session(access_token);
    let answer = if spend {
        spend_enrollment_grant(&session, &grant_body(), &options)
    } else {
        mint_device_invite(&session, &mint_body(), &options)
    };
    answer.expect("answered")
}

fn mint(reply: Reply, access_token: &str, spend: bool) -> (MintAnswer, Vec<Seen>) {
    let service = FakeService::start(move |_| reply.clone());
    let answer = mint_on(&service, access_token, REGISTERED_KEY, spend);
    (answer, service.seen())
}

fn split_assertion(request: &Seen) -> (Value, i64, String, String) {
    let mut body = request.body.clone().expect("a JSON body");
    let fields = body.as_object_mut().expect("an object body");
    let iat = fields
        .remove("iat")
        .and_then(|value| value.as_i64())
        .expect("iat");
    let jti = fields
        .remove("jti")
        .and_then(|value| value.as_str().map(str::to_owned))
        .expect("jti");
    let signature = fields
        .remove("signature")
        .and_then(|value| value.as_str().map(str::to_owned))
        .expect("signature");
    (body, iat, jti, signature)
}

fn lines(domain: &str, iat: i64, jti: &str, body_hash: &str) -> String {
    let iat = iat.to_string();
    [
        domain,
        ISSUER,
        "acc-1",
        "dev-1",
        iat.as_str(),
        jti,
        body_hash,
    ]
    .join("\n")
}

#[test]
fn a_device_token_mints_over_the_contracts_seven_lines_and_the_invite_comes_back() {
    let (answer, seen) = mint(minted_reply(), &device_token(), false);
    assert_eq!(
        answer,
        MintAnswer::Minted {
            invite: invite(),
            issuer: ISSUER.to_string(),
        }
    );
    assert!(!format!("{answer:?}").contains(&invite()));
    assert_eq!(calls(&seen), vec![("POST", "/v1/device-invites")]);
    assert_contract(&seen, &device_token());
    let (rest, iat, jti, signature) = split_assertion(&seen[0]);
    assert_eq!(
        rest,
        json!({ "signingKey": "N".repeat(43), "platform": "linux", "name": "box" })
    );
    assert_eq!(iat, NOW / 1000);
    assert!((16..=128).contains(&jti.len()));
    assert!(
        jti.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    );
    let body_hash = sha256_hex(&format!("{}\nlinux\nbox", "N".repeat(43)));
    assert_eq!(
        signature,
        keyed_signature(
            REGISTERED_KEY,
            &lines("omo-device-invite-mint/v1", iat, &jti, &body_hash)
        )
    );
}

#[test]
fn an_access_token_that_names_no_device_mints_nothing_and_sends_nothing() {
    let (answer, seen) = mint(
        minted_reply(),
        &token(json!({ "iss": ISSUER, "acc": "acc-1" })),
        false,
    );
    assert_eq!(answer, refused(MintRefusalCode::NotAMachineDevice, None));
    assert!(seen.is_empty());
}

#[test]
fn an_http_issuer_off_the_loopback_test_origin_is_neither_signed_nor_sent() {
    let (answer, seen) = mint(
        minted_reply(),
        &token(json!({ "iss": "http://auth.example.test", "acc": "acc-1", "dev": "dev-1" })),
        false,
    );
    assert_eq!(
        answer,
        refused(
            MintRefusalCode::InvalidResponse,
            Some(json!({ "code": "token_claims" }))
        )
    );
    assert!(seen.is_empty());
}

#[test]
fn each_typed_refusal_of_the_mint_route_reads_as_its_own_code() {
    let cases = [
        (
            "invites switched off",
            Reply::refusal("not_available", None, 403),
            refused(MintRefusalCode::InvitesOff, None),
        ),
        (
            "no verified address",
            Reply::refusal(
                "forbidden",
                Some(json!({ "reason": "email_unverified" })),
                403,
            ),
            refused(MintRefusalCode::EmailUnverified, None),
        ),
        (
            "a mint rate limit",
            Reply::refusal("rate_limited", None, 429).with_header("retry-after", "120"),
            refused(
                MintRefusalCode::RateLimited,
                Some(json!({ "retryAfterSeconds": 120 })),
            ),
        ),
        (
            "the device limit",
            Reply::refusal(
                "entitlement_required",
                Some(json!({ "reason": "device_limit", "used": 3, "limit": 3 })),
                402,
            ),
            refused(
                MintRefusalCode::DeviceLimit,
                Some(json!({ "used": 3, "limit": 3 })),
            ),
        ),
        (
            "a key the account knows",
            Reply::refusal("conflict", None, 409),
            refused(MintRefusalCode::KeyKnown, None),
        ),
        (
            "a signed-out inviter",
            Reply::refusal("device_revoked", None, 401),
            refused(MintRefusalCode::DeviceRevoked, None),
        ),
        (
            "a browser or managed caller",
            Reply::refusal("forbidden", None, 403),
            refused(MintRefusalCode::NotAMachineDevice, None),
        ),
        (
            "the beta gate",
            Reply::refusal("access_not_open", None, 403),
            refused(MintRefusalCode::AccessNotOpen, None),
        ),
        (
            "a clock off",
            Reply::refusal(
                "clock_skew",
                Some(json!({ "reason": "clock_skew", "serverTime": 1 })),
                400,
            ),
            refused(MintRefusalCode::ClockSkew, None),
        ),
        (
            "routes closed",
            Reply::refusal("not_found", None, 404),
            refused(MintRefusalCode::InvitesUnavailable, None),
        ),
        (
            "an expired token",
            Reply::refusal("unauthorized", None, 401),
            refused(MintRefusalCode::SignedOut, None),
        ),
        (
            "a service failure",
            Reply::refusal("internal", None, 503),
            refused(
                MintRefusalCode::AccountsUnreachable,
                Some(json!({ "status": 503 })),
            ),
        ),
    ];
    for (case, reply, expected) in cases {
        let (answer, seen) = mint(reply, &device_token(), false);
        assert_eq!(answer, expected, "{case}");
        assert_contract(&seen, &device_token());
    }
}

#[test]
fn a_grant_spend_goes_to_its_own_route_and_is_signed_over_the_spend_transcript() {
    let (answer, seen) = mint(minted_reply(), &device_token(), true);
    assert_eq!(
        answer,
        MintAnswer::Minted {
            invite: invite(),
            issuer: ISSUER.to_string(),
        }
    );
    assert_eq!(calls(&seen), vec![("POST", "/v1/device-invites/grant")]);
    assert_contract(&seen, &device_token());
    let (rest, iat, jti, signature) = split_assertion(&seen[0]);
    assert_eq!(
        rest,
        json!({
            "signingKey": "N".repeat(43),
            "platform": "linux",
            "name": "box",
            "grant": "grant-1",
            "session": SESSION,
            "provider": "instabox",
        })
    );
    let body_hash = sha256_hex(
        &[
            "N".repeat(43).as_str(),
            "linux",
            "box",
            "grant-1",
            SESSION,
            "instabox",
        ]
        .join("\n"),
    );
    let spend = lines("omo-enrollment-grant-spend/v1", iat, &jti, &body_hash);
    assert_eq!(signature, keyed_signature(REGISTERED_KEY, &spend));
    let as_mint = lines("omo-device-invite-mint/v1", iat, &jti, &body_hash);
    assert_ne!(signature, keyed_signature(REGISTERED_KEY, &as_mint));
}

/// The service verifies a spend with the spending device's registered key, for the acc and dev its token names,
/// over the transcript it rebuilds from the body it received.
fn verifying_service() -> FakeService {
    let bearer = format!("Bearer {}", device_token());
    FakeService::start(move |request| {
        let (spent, iat, jti, signature) = split_assertion(request);
        let field = |key: &str| spent.get(key).and_then(Value::as_str).unwrap_or("");
        let digest = sha256_hex(
            &[
                field("signingKey"),
                field("platform"),
                field("name"),
                field("grant"),
                field("session"),
                field("provider"),
            ]
            .join("\n"),
        );
        let expected = keyed_signature(
            REGISTERED_KEY,
            &lines("omo-enrollment-grant-spend/v1", iat, &jti, &digest),
        );
        if request.header("authorization") == Some(bearer.as_str()) && signature == expected {
            minted_reply()
        } else {
            Reply::refusal("forbidden", None, 403)
        }
    })
}

#[test]
fn a_body_signed_by_another_devices_key_spends_nothing_while_this_devices_key_mints() {
    let service = verifying_service();
    assert_eq!(
        mint_on(&service, &device_token(), "another-device-key", true),
        refused(MintRefusalCode::NotAMachineDevice, None)
    );
    assert_eq!(
        mint_on(&service, &device_token(), REGISTERED_KEY, true),
        MintAnswer::Minted {
            invite: invite(),
            issuer: ISSUER.to_string(),
        }
    );
    assert_contract(&service.seen(), &device_token());
}

#[test]
fn each_grant_refusal_of_a_spend_reads_as_its_own_code() {
    let grant = |mut detail: Value| {
        detail["reason"] = json!("enrollment_grant");
        Reply::refusal("forbidden", Some(detail), 403)
    };
    let cases = [
        (
            "an unknown grant",
            grant(json!({ "refusal": "unknown" })),
            refused(MintRefusalCode::GrantUnknown, None),
        ),
        (
            "a revoked grant",
            grant(json!({ "refusal": "revoked" })),
            refused(MintRefusalCode::GrantRevoked, None),
        ),
        (
            "an expired grant",
            grant(json!({ "refusal": "expired" })),
            refused(MintRefusalCode::GrantExpired, None),
        ),
        (
            "a spent grant",
            grant(json!({ "refusal": "exhausted", "used": 2, "limit": 2 })),
            refused(
                MintRefusalCode::GrantExhausted,
                Some(json!({ "used": 2, "limit": 2 })),
            ),
        ),
        (
            "a name off the prefix",
            grant(json!({ "refusal": "name_prefix", "namePrefix": "agent-" })),
            refused(
                MintRefusalCode::GrantNamePrefix,
                Some(json!({ "namePrefix": "agent-" })),
            ),
        ),
        (
            "another provider",
            grant(json!({ "refusal": "provider" })),
            refused(MintRefusalCode::GrantProvider, None),
        ),
        (
            "a revoke's refusal on a spend",
            grant(json!({ "refusal": "not_spender" })),
            refused(
                MintRefusalCode::InvalidResponse,
                Some(json!({ "code": "forbidden" })),
            ),
        ),
        (
            "the device limit, as on any mint",
            Reply::refusal(
                "entitlement_required",
                Some(json!({ "reason": "device_limit", "used": 3, "limit": 3 })),
                402,
            ),
            refused(
                MintRefusalCode::DeviceLimit,
                Some(json!({ "used": 3, "limit": 3 })),
            ),
        ),
    ];
    for (case, reply, expected) in cases {
        let (answer, seen) = mint(reply, &device_token(), true);
        assert_eq!(answer, expected, "{case}");
        assert_contract(&seen, &device_token());
    }
}
