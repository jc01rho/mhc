//! `protocol-review.test.ts`: the five error scenarios never expose a credential or raw response
//! content, the six insecure overrides are refused, and `protocol-request.ts`'s own mapping.

use std::cell::RefCell;

use account_core::protocol::{
    ApiRefusal, Limit, MachineDevice, RefusalGuidance, RequestFailure, ServiceResource,
    json_request, refusal_guidance, service_origin, service_refusal,
};
use account_core::protocol_request::{
    ApiFuture, ApiRequest, ApiResponse, ApiTransport, InvalidApiResponse, REQUEST_TIMEOUT_MS,
    RequestInit, TransportFailure, not_sent_code, request_api, resource_of,
};

const API: &str = "https://accounts.example.com";

/// A transport that answers with one canned reply and keeps the calls it saw.
struct FakeTransport {
    reply: Result<ApiResponse, TransportFailure>,
    seen: RefCell<Vec<ApiRequest>>,
}

impl FakeTransport {
    fn answering(reply: Result<ApiResponse, TransportFailure>) -> Self {
        Self {
            reply,
            seen: RefCell::new(vec![]),
        }
    }

    fn calls(&self) -> usize {
        self.seen.borrow().len()
    }
}

impl ApiTransport for FakeTransport {
    fn send(&self, request: ApiRequest) -> ApiFuture<'_> {
        self.seen.borrow_mut().push(request);
        let reply = self.reply.clone();
        Box::pin(async move { reply })
    }
}

fn reply(status: u16, body: &str) -> Result<ApiResponse, TransportFailure> {
    Ok(ApiResponse {
        status,
        headers: vec![],
        body: body.as_bytes().to_vec(),
    })
}

fn envelope(code: &str, message: &str, detail: serde_json::Value) -> String {
    serde_json::json!({
        "error": {
            "code": code,
            "message": message,
            "retryable": false,
            "requestId": "test",
            "detail": detail,
        }
    })
    .to_string()
}

fn secrets() -> Vec<String> {
    vec![
        "access-secret".to_string(),
        "refresh-secret".to_string(),
        "management-secret".to_string(),
        "dc.device-code-secret".to_string(),
    ]
}

fn limit_detail() -> serde_json::Value {
    serde_json::json!({
        "reason": "device_limit",
        "managementToken": "management-secret",
        "used": 3,
        "limit": 3,
    })
}

async fn error_of<F>(future: F) -> Box<dyn std::error::Error + Send + Sync>
where
    F: std::future::Future<
            Output = Result<serde_json::Value, Box<dyn std::error::Error + Send + Sync>>,
        >,
{
    match future.await {
        Ok(value) => panic!("expected a failure, got {value}"),
        Err(error) => error,
    }
}

#[tokio::test]
async fn every_error_scenario_shows_no_secret_and_no_response_content() {
    let secrets = secrets();
    for scenario in ["terminal", "network", "body", "management", "unknown-code"] {
        let code = match scenario {
            "terminal" => "reauth_required".to_string(),
            "management" => "entitlement_required".to_string(),
            _ => secrets.join(":"),
        };
        let payload = envelope(&code, &secrets.join(" "), limit_detail());
        let transport = match scenario {
            "network" => FakeTransport::answering(Err(TransportFailure::new("ECONNREFUSED"))),
            "body" => FakeTransport::answering(reply(401, &secrets.join(" "))),
            "management" => FakeTransport::answering(reply(403, &payload)),
            _ => FakeTransport::answering(reply(401, &payload)),
        };
        let error = error_of(request_api(
            &transport,
            API,
            "/v1/device/token",
            &RequestInit::json(&serde_json::json!({"deviceCode": "dc.device-code-secret"})),
        ))
        .await;
        assert_eq!(transport.calls(), 1, "{scenario}");
        let shown = format!("{error} {error:?}");
        for secret in &secrets {
            assert!(
                !shown.contains(secret.as_str()),
                "{scenario} shows {secret}: {shown}"
            );
        }
        assert!(
            error.downcast_ref::<ApiRefusal>().is_some()
                || error.downcast_ref::<RequestFailure>().is_some(),
            "{scenario} is not a readable refusal"
        );
    }
}

#[tokio::test]
async fn a_management_refusal_carries_the_limit_only_for_entitlement_required() {
    let payload = envelope("entitlement_required", "no", limit_detail());
    let transport = FakeTransport::answering(reply(403, &payload));
    let error = error_of(request_api(
        &transport,
        API,
        "/v1/devices",
        &RequestInit::default(),
    ))
    .await;
    let refusal = error
        .downcast_ref::<ApiRefusal>()
        .expect("entitlement_required is an ApiRefusal");
    assert_eq!(
        refusal.detail,
        Some(Limit {
            reason: "device_limit".to_string(),
            management_token: "management-secret".to_string(),
            used: 3,
            limit: 3,
        })
    );
    assert_eq!(refusal.status, 403);
    assert_eq!(
        refusal_guidance(refusal.code, refusal.status),
        RefusalGuidance::AccountRefused
    );
    assert_eq!(refusal.context.resource, Some(ServiceResource::Device));

    let other = envelope("forbidden", "no", limit_detail());
    let transport = FakeTransport::answering(reply(403, &other));
    let error = error_of(request_api(
        &transport,
        API,
        "/v1/me",
        &RequestInit::default(),
    ))
    .await;
    let refusal = error.downcast_ref::<ApiRefusal>().expect("an ApiRefusal");
    assert_eq!(refusal.detail, None);
    assert_eq!(refusal.context.resource, Some(ServiceResource::Account));
}

#[tokio::test]
async fn a_machine_exists_refusal_names_the_earlier_device_and_an_invalid_grant_a_replace_mismatch()
{
    let payload = envelope(
        "machine_exists",
        "taken",
        serde_json::json!({"deviceId": "d0", "deviceName": "old box"}),
    );
    let transport = FakeTransport::answering(reply(409, &payload));
    let error = error_of(request_api(
        &transport,
        API,
        "/v1/devices",
        &RequestInit::default(),
    ))
    .await;
    let refusal = error.downcast_ref::<ApiRefusal>().expect("an ApiRefusal");
    assert_eq!(
        refusal.machine_device(),
        MachineDevice {
            device_id: Some("d0".to_string()),
            device_name: Some("old box".to_string()),
        }
    );
    assert!(!refusal.replace_mismatch());

    let mismatch = envelope(
        "invalid_grant",
        "no",
        serde_json::json!({"reason": "replace_mismatch"}),
    );
    let transport = FakeTransport::answering(reply(401, &mismatch));
    let error = error_of(request_api(
        &transport,
        API,
        "/v1/device/token",
        &RequestInit::default(),
    ))
    .await;
    let refusal = error.downcast_ref::<ApiRefusal>().expect("an ApiRefusal");
    assert!(refusal.replace_mismatch());
    assert_eq!(refusal.machine_device(), MachineDevice::default());
    assert_eq!(refusal.context.resource, None);

    let plain = envelope(
        "invalid_grant",
        "no",
        serde_json::json!({"reason": "other"}),
    );
    let transport = FakeTransport::answering(reply(401, &plain));
    let error = error_of(request_api(
        &transport,
        API,
        "/v1/device/token",
        &RequestInit::default(),
    ))
    .await;
    let refusal = error.downcast_ref::<ApiRefusal>().expect("an ApiRefusal");
    assert!(!refusal.replace_mismatch());
}

#[tokio::test]
async fn a_refusal_reads_the_wire_code_and_detail_and_the_retry_after_header() {
    let payload = envelope("no_such_code", "no", serde_json::json!({"limit": 3}));
    let transport = FakeTransport::answering(Ok(ApiResponse {
        status: 429,
        headers: vec![("Retry-After".to_string(), "7".to_string())],
        body: payload.into_bytes(),
    }));
    let error = error_of(request_api(
        &transport,
        API,
        "/v1/me",
        &RequestInit::default(),
    ))
    .await;
    let refusal = error.downcast_ref::<ApiRefusal>().expect("an ApiRefusal");
    assert_eq!(refusal.code.as_str(), "unknown");
    assert_eq!(
        refusal.wire().map(|wire| wire.code.as_str()),
        Some("no_such_code")
    );
    assert_eq!(refusal.retry_after.as_deref(), Some("7"));
    assert!(refusal.retryable);
    let plain = service_refusal(refusal).expect("plain data");
    assert_eq!(plain.code.as_deref(), Some("no_such_code"));
    assert_eq!(plain.retry_after_seconds, Some(7));
    assert_eq!(plain.detail, Some(serde_json::json!({"limit": 3})));
}

#[tokio::test]
async fn a_204_reply_is_null_and_a_plain_success_is_the_body() {
    let transport = FakeTransport::answering(reply(204, ""));
    assert_eq!(
        request_api(&transport, API, "/v1/me", &RequestInit::default())
            .await
            .expect("204"),
        serde_json::Value::Null
    );
    let transport = FakeTransport::answering(reply(200, r#"{"accountId":"a1"}"#));
    assert_eq!(
        request_api(&transport, API, "/v1/me", &RequestInit::default())
            .await
            .expect("body"),
        serde_json::json!({"accountId": "a1"})
    );
}

#[tokio::test]
async fn a_body_that_is_not_json_is_a_request_failure_that_names_its_status() {
    let transport = FakeTransport::answering(reply(502, "not json at all"));
    let error = error_of(request_api(
        &transport,
        API,
        "/v1/me",
        &RequestInit::default(),
    ))
    .await;
    let failure = error
        .downcast_ref::<RequestFailure>()
        .expect("a RequestFailure");
    assert!(!failure.not_sent);
    assert_eq!(failure.response_status, Some(502));
    assert!(failure.retryable);
    assert_eq!(error.to_string(), failure.to_string());
}

#[tokio::test]
async fn an_error_reply_without_the_envelope_is_an_invalid_api_response() {
    let transport = FakeTransport::answering(reply(500, r#"{"unexpected":true}"#));
    let error = error_of(request_api(
        &transport,
        API,
        "/v1/me",
        &RequestInit::default(),
    ))
    .await;
    let invalid = error
        .downcast_ref::<InvalidApiResponse>()
        .expect("InvalidApiResponse");
    assert_eq!(invalid.status, 500);
    assert_eq!(
        error.to_string(),
        "The service returned an invalid error response."
    );
    assert!(error.downcast_ref::<ApiRefusal>().is_none());
    assert!(error.downcast_ref::<RequestFailure>().is_none());

    let empty_code = r#"{"error":{"code":"","message":"","retryable":false,"requestId":""}}"#;
    let transport = FakeTransport::answering(reply(400, empty_code));
    assert!(
        error_of(request_api(
            &transport,
            API,
            "/v1/me",
            &RequestInit::default()
        ))
        .await
        .downcast_ref::<InvalidApiResponse>()
        .is_some()
    );
}

#[tokio::test]
async fn a_transport_code_outside_the_allowlist_could_have_reached_the_service() {
    for code in [
        "ENOTFOUND",
        "ECONNREFUSED",
        "CERT_HAS_EXPIRED",
        "ERR_TLS_HANDSHAKE_TIMEOUT",
    ] {
        assert!(not_sent_code(code), "{code}");
        let transport = FakeTransport::answering(Err(TransportFailure::new(code)));
        let error = error_of(request_api(
            &transport,
            API,
            "/v1/me",
            &RequestInit::default(),
        ))
        .await;
        let failure = error
            .downcast_ref::<RequestFailure>()
            .expect("a RequestFailure");
        assert!(failure.not_sent, "{code}");
        assert_eq!(failure.response_status, None);
    }
    for code in ["ECONNRESET", "ETIMEDOUT", "something", ""] {
        assert!(!not_sent_code(code), "{code}");
        let transport = FakeTransport::answering(Err(TransportFailure::new(code)));
        let error = error_of(request_api(
            &transport,
            API,
            "/v1/me",
            &RequestInit::default(),
        ))
        .await;
        let failure = error
            .downcast_ref::<RequestFailure>()
            .expect("a RequestFailure");
        assert!(!failure.not_sent, "{code}");
    }
    let transport = FakeTransport::answering(Err(TransportFailure::unclassified()));
    let error = error_of(request_api(
        &transport,
        API,
        "/v1/me",
        &RequestInit::default(),
    ))
    .await;
    assert!(
        !error
            .downcast_ref::<RequestFailure>()
            .expect("a RequestFailure")
            .not_sent
    );
}

#[tokio::test]
async fn a_call_carries_the_url_the_init_and_the_two_bounds_every_call_has() {
    let transport = FakeTransport::answering(reply(204, ""));
    request_api(
        &transport,
        API,
        "/v1/device/token",
        &RequestInit::json(&serde_json::json!({"deviceCode": "dc.abc"})),
    )
    .await
    .expect("204");
    {
        let seen = transport.seen.borrow();
        let request = seen.first().expect("one call");
        assert_eq!(request.method, "POST");
        assert_eq!(request.url, "https://accounts.example.com/v1/device/token");
        assert_eq!(
            request.headers,
            [("content-type".to_string(), "application/json".to_string())]
        );
        assert_eq!(request.body.as_deref(), Some(r#"{"deviceCode":"dc.abc"}"#));
        assert!(!request.follow_redirects);
        assert_eq!(request.timeout_ms, REQUEST_TIMEOUT_MS);
    }

    let transport = FakeTransport::answering(reply(204, ""));
    request_api(&transport, API, "/v1/me", &RequestInit::default())
        .await
        .expect("204");
    let seen = transport.seen.borrow();
    let request = seen.first().expect("one call");
    assert_eq!(request.method, "GET");
    assert_eq!(request.body, None);
}

#[tokio::test]
async fn the_envelope_requires_every_field_the_schema_names_in_its_own_case() {
    // A `retryable` renamed to `Retryable`, a missing `requestId` or a non-string `message` is not
    // the envelope, so the reply is an invalid response rather than a refusal with a stray code.
    let cases = [
        r#"{"error":{"code":"rate_limited","message":"no","retryable":false}}"#,
        r#"{"error":{"code":"rate_limited","message":"no","Retryable":false,"requestId":"r"}}"#,
        r#"{"error":{"code":"rate_limited","message":7,"retryable":false,"requestId":"r"}}"#,
        r#"{"error":{"code":"rate_limited","message":"no","retryable":"false","requestId":"r"}}"#,
    ];
    for body in cases {
        let transport = FakeTransport::answering(reply(429, body));
        let error = error_of(request_api(
            &transport,
            API,
            "/v1/me",
            &RequestInit::default(),
        ))
        .await;
        assert!(
            error.downcast_ref::<InvalidApiResponse>().is_some(),
            "{body}: {error}"
        );
    }
    // `detail` is optional, so its absence still reads as a refusal.
    let bare =
        r#"{"error":{"code":"rate_limited","message":"no","retryable":true,"requestId":"r"}}"#;
    let transport = FakeTransport::answering(reply(429, bare));
    let error = error_of(request_api(
        &transport,
        API,
        "/v1/me",
        &RequestInit::default(),
    ))
    .await;
    assert!(error.downcast_ref::<ApiRefusal>().is_some(), "{error}");
}

#[test]
fn a_request_init_from_a_json_request_is_the_post_the_credential_calls_send() {
    let init = RequestInit::from(json_request(&serde_json::json!({"a": 1})));
    assert_eq!(init.method.as_deref(), Some("POST"));
    assert_eq!(init.body.as_deref(), Some(r#"{"a":1}"#));
    assert_eq!(
        init.headers,
        [("content-type".to_string(), "application/json".to_string())]
    );
}

#[test]
fn the_resource_a_path_names_is_the_account_or_the_device() {
    assert_eq!(resource_of("/v1/me"), Some(ServiceResource::Account));
    assert_eq!(resource_of("/v1/devices"), Some(ServiceResource::Device));
    assert_eq!(resource_of("/v1/devices/d1"), Some(ServiceResource::Device));
    assert_eq!(resource_of("/v1/device/token"), None);
    assert_eq!(resource_of("/v1/me/extra"), None);
}

const INSECURE_ORIGINS: [&str; 6] = [
    "http://example.com",
    "http://localhost:8080",
    "http://127.0.0.1",
    "http://[::1]:8080",
    "file:///tmp/test",
    "javascript:alert(1)",
];

/// TS refuses an override where the session builds the origin (`serviceOrigin`), not in
/// `requestApi`, so that is where the port refuses it too.
#[test]
fn an_insecure_api_origin_is_refused_where_the_session_builds_the_origin() {
    for origin in INSECURE_ORIGINS {
        assert!(service_origin(origin).is_err(), "{origin}");
    }
    assert_eq!(
        service_origin(API).as_deref(),
        Ok("https://accounts.example.com")
    );
    assert_eq!(
        service_origin("http://127.0.0.1:32145").as_deref(),
        Ok("http://127.0.0.1:32145")
    );
}

#[test]
fn the_local_only_mark_refuses_a_call_at_the_ts_site_name() {
    let site = "service-auth/protocol-request.ts requestApi";
    let guard = maho_service_endpoints::LocalOnlyGuard::new();
    assert!(guard.refuse(site).is_ok());
    guard.mark();
    let refused = guard.refuse(site).expect_err("marked");
    assert_eq!(refused.site(), site);
    assert_eq!(
        refused.code(),
        maho_service_endpoints::LocalOnlyNetworkRefused::CODE
    );
}
