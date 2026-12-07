use account_core::protocol::{
    ApiRefusal, Credentials, DeviceCode, DeviceRef, DeviceTokenGrant, Grant, REFUSAL_CODES,
    RefusalCode, RefusalContext, RefusalGuidance, RequestFailure, ServiceRefusal, Token,
    current_service_device, json_request, refusal_guidance, refusal_message, service_origin,
    service_refusal,
};

fn token() -> Token {
    Token {
        access_token: "at".to_string(),
        access_token_expires_at: "2026-12-06T00:00:00+00:00".to_string(),
        refresh_token: "rt".to_string(),
    }
}

#[test]
fn token_and_grant_validation() {
    assert!(token().validate().is_ok());
    let mut bad = token();
    bad.access_token_expires_at = "not-a-date".to_string();
    assert!(bad.validate().is_err());
    let grant = Grant {
        token: token(),
        device: account_core::protocol::DeviceRef {
            id: "d1".to_string(),
            name: "box".to_string(),
        },
        offline_grant: None,
        owner: None,
        writer_floor: Some(2),
        fresh_authorization_proof: None,
    };
    assert!(grant.validate().is_ok());
    let mut bad_grant = grant.clone();
    bad_grant.writer_floor = Some(3);
    assert!(bad_grant.validate().is_err());
}

#[test]
fn credentials_validate_refresh_state() {
    let c = Credentials {
        grant: Grant {
            token: token(),
            device: account_core::protocol::DeviceRef {
                id: "d1".to_string(),
                name: "box".to_string(),
            },
            offline_grant: None,
            owner: None,
            writer_floor: None,
            fresh_authorization_proof: None,
        },
        signing_private_key: "s".to_string(),
        sealing_private_key: "x".to_string(),
        refresh_state: Some("uncertain".to_string()),
        credential_generation: None,
        account_id: None,
        refresh_attempt: None,
    };
    assert!(c.validate().is_ok());
    let mut bad = c.clone();
    bad.refresh_state = Some("other".to_string());
    assert!(bad.validate().is_err());
}

#[test]
fn device_code_patterns() {
    let dc = DeviceCode {
        device_code: format!("dc.{}", "A".repeat(43)),
        user_code: "BCDF-GHJK".to_string(),
        matching_code: "123 456".to_string(),
        verification_uri: "https://accounts.example.com/device".to_string(),
        expires_at: "2026-12-06T00:00:00+00:00".to_string(),
        interval_seconds: 5,
    };
    assert!(dc.validate().is_ok());
    let mut bad = dc.clone();
    bad.device_code = "dc.short".to_string();
    assert!(bad.validate().is_err());
    let mut bad_uri = dc.clone();
    bad_uri.verification_uri = "not a url".to_string();
    assert!(bad_uri.validate().is_err());
    let mut escaped = dc.clone();
    escaped.verification_uri = "https://accounts.example.com/\x1b[31mdevice\u{200D}".to_string();
    assert!(escaped.validate().is_err());
    let normalized = escaped.normalized().expect("normalized");
    assert_eq!(
        normalized.verification_uri,
        "https://accounts.example.com/device"
    );
}

#[test]
fn a_listed_row_without_current_fails_the_parse_like_upstream() {
    // upstream currentDeviceListSchema has `current: z.boolean()` (required), so a row without
    // it makes the whole list unreadable and currentServiceDevice answers null.
    let body = serde_json::json!({
        "devices": [
            {"id": "a", "current": true, "revokedAt": null},
            {"id": "b", "revokedAt": null}
        ]
    });
    assert_eq!(current_service_device(&body), None);
}

#[test]
fn the_upgrade_and_recovery_codes_fall_back_on_status_like_unknown() {
    // upstream refusalGuidance groups these four codes with "unknown": the HTTP status decides.
    for code in [
        "client_upgrade_required",
        "writer_floor_mismatch",
        "service_upgrade_required",
        "refresh_recovery_expired",
    ] {
        assert!(REFUSAL_CODES.contains(&code));
        let parsed = RefusalCode::parse(code);
        assert_eq!(parsed.as_str(), code);
        for status in [401, 429, 503, 409] {
            assert_eq!(
                refusal_guidance(parsed, status),
                refusal_guidance(RefusalCode::parse("unknown"), status)
            );
        }
    }
}

#[test]
fn retry_delay_reads_http_dates_and_never_overflows_or_panics() {
    let with = |raw: &str| {
        ApiRefusal::new(
            "rate_limited",
            429,
            None,
            Some(raw.to_string()),
            RefusalContext::default(),
        )
    };
    let now = chrono::DateTime::parse_from_rfc2822("Wed, 21 Oct 2015 07:28:00 GMT")
        .expect("date")
        .timestamp_millis();
    assert_eq!(
        with("Wed, 21 Oct 2015 07:28:20 GMT").retry_delay(now, 1_000),
        20_000
    );
    assert_eq!(with("2015-10-21T07:28:10Z").retry_delay(now, 1_000), 10_000);
    assert_eq!(with("9223372036854775807").retry_delay(0, 1_000), 60_000);
    assert_eq!(
        with("99999999999999999999999").retry_delay(0, 1_000),
        60_000
    );
    assert_eq!(with("5").retry_delay(0, 120_000), 60_000);
    assert_eq!(with("not a date").retry_delay(0, 2_000), 2_000);
}

#[test]
fn current_service_device_names_exactly_one_unrevoked_current() {
    let body = serde_json::json!({
        "devices": [
            {"id": "a", "current": true, "revokedAt": null},
            {"id": "b", "current": false, "revokedAt": null}
        ]
    });
    assert_eq!(current_service_device(&body).as_deref(), Some("a"));
    let two = serde_json::json!({
        "devices": [
            {"id": "a", "current": true, "revokedAt": null},
            {"id": "b", "current": true, "revokedAt": null}
        ]
    });
    assert_eq!(current_service_device(&two), None);
    let revoked = serde_json::json!({
        "devices": [{"id": "a", "current": true, "revokedAt": "2026-12-01T00:00:00Z"}]
    });
    assert_eq!(current_service_device(&revoked), None);
    assert_eq!(current_service_device(&serde_json::json!({})), None);
}

#[test]
fn refusal_guidance_and_message() {
    assert_eq!(
        refusal_guidance(RefusalCode::parse("device_revoked"), 401),
        RefusalGuidance::SignInAgain
    );
    assert_eq!(
        refusal_guidance(RefusalCode::parse("rate_limited"), 429),
        RefusalGuidance::Wait
    );
    assert_eq!(
        refusal_guidance(RefusalCode::parse("machine_exists"), 409),
        RefusalGuidance::MachineExists
    );
    assert_eq!(
        refusal_guidance(RefusalCode::parse("something_new"), 401),
        RefusalGuidance::SignInAgain
    );
    assert_eq!(
        refusal_guidance(RefusalCode::parse("something_new"), 503),
        RefusalGuidance::ServiceTrouble
    );
    assert!(refusal_message(RefusalGuidance::SignInAgain).contains("sign-in ended"));
    assert_eq!(RefusalCode::parse("nope").as_str(), "unknown");
}

#[test]
fn api_refusal_never_echoes_server_text_and_clamps_retry_delay() {
    let r = ApiRefusal::new(
        "rate_limited",
        429,
        None,
        Some("30".to_string()),
        RefusalContext::default(),
    );
    assert!(r.retryable);
    assert_eq!(r.code.as_str(), "rate_limited");
    assert_eq!(r.retry_delay(0, 1_000), 30_000);
    let huge = ApiRefusal::new(
        "rate_limited",
        429,
        None,
        Some("999".to_string()),
        RefusalContext::default(),
    );
    assert_eq!(huge.retry_delay(0, 1_000), 60_000);
    let none = ApiRefusal::new("internal", 500, None, None, RefusalContext::default());
    assert_eq!(none.retry_delay(0, 5_000), 5_000);
}

#[test]
fn service_refusal_reads_typed_errors_as_plain_data() {
    let failure = RequestFailure {
        not_sent: false,
        response_status: Some(502),
    };
    let sr: ServiceRefusal = service_refusal(&failure).expect("request failure");
    assert_eq!(sr.status, Some(502));
    assert_eq!(sr.code, None);
    let refusal = ApiRefusal::new(
        "machine_exists",
        409,
        None,
        Some("7".to_string()),
        RefusalContext::default(),
    );
    let sr = service_refusal(&refusal).expect("api refusal");
    assert_eq!(sr.status, Some(409));
    assert_eq!(sr.code.as_deref(), Some("machine_exists"));
    assert_eq!(sr.retry_after_seconds, Some(7));
}

#[test]
fn service_origin_accepts_https_and_loopback_only() {
    assert_eq!(
        service_origin("https://accounts.example.com").unwrap(),
        "https://accounts.example.com"
    );
    assert_eq!(
        service_origin("http://127.0.0.1:8787").unwrap(),
        "http://127.0.0.1:8787"
    );
    assert!(service_origin("http://example.com").is_err());
    assert!(service_origin("https://user:pw@example.com").is_err());
    assert!(service_origin("https://example.com/path").is_err());
    assert!(service_origin("not a url").is_err());
}

#[test]
fn json_request_serializes_the_body() {
    let req = json_request(&serde_json::json!({"a": 1}));
    assert_eq!(req.body, r#"{"a":1}"#);
}

#[test]
fn a_null_refresh_attempt_journal_survives_the_round_trip() {
    let base = serde_json::json!({
        "accessToken": "at",
        "accessTokenExpiresAt": "2026-12-06T00:00:00+00:00",
        "refreshToken": "rt",
        "device": {"id": "d1", "name": "box"},
        "signingPrivateKey": "s",
        "sealingPrivateKey": "x"
    });
    let missing: Credentials = serde_json::from_value(base.clone()).expect("missing journal");
    assert_eq!(missing.refresh_attempt, None);
    assert!(
        serde_json::to_value(&missing)
            .expect("serialize")
            .get("refreshAttempt")
            .is_none()
    );
    let mut with_null = base;
    with_null["refreshAttempt"] = serde_json::Value::Null;
    let kept: Credentials = serde_json::from_value(with_null).expect("null journal");
    assert_eq!(kept.refresh_attempt, Some(serde_json::Value::Null));
    assert_eq!(
        serde_json::to_value(&kept).expect("serialize")["refreshAttempt"],
        serde_json::Value::Null
    );
    assert!(
        serde_json::to_value(&kept)
            .expect("serialize")
            .get("refreshAttempt")
            .is_some()
    );
}

#[test]
fn a_device_token_grant_validates_its_grant_and_the_replaced_device() {
    let grant = DeviceTokenGrant {
        grant: Grant {
            token: token(),
            device: DeviceRef {
                id: "d1".to_string(),
                name: "box".to_string(),
            },
            offline_grant: None,
            owner: None,
            writer_floor: None,
            fresh_authorization_proof: None,
        },
        replaced_device_id: Some("d0".to_string()),
    };
    assert!(grant.validate().is_ok());
    let mut empty = grant.clone();
    empty.replaced_device_id = Some(String::new());
    assert!(empty.validate().is_err());
    let mut bad_token = grant;
    bad_token.grant.token.refresh_token = String::new();
    assert!(bad_token.validate().is_err());
}

#[test]
fn service_refusal_and_retry_delay_read_a_padded_retry_after_alike() {
    let refusal = ApiRefusal::new(
        "rate_limited",
        429,
        None,
        Some(" 7 ".to_string()),
        RefusalContext::default(),
    );
    assert_eq!(refusal.retry_delay(0, 1_000), 7_000);
    assert_eq!(
        service_refusal(&refusal)
            .expect("api refusal")
            .retry_after_seconds,
        Some(7)
    );
}
