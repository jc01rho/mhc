//! omo `packages/account-core/src/protocol-request.ts`: the service's one HTTP entry point, run
//! against a loopback listener that answers with the exact bytes each case needs.
//!
//! The local-only mark is process-wide and sticky, so its case lives in
//! `tests/protocol_request_local_only.rs` and cannot colour the cases here.

use std::error::Error;
use std::time::Duration;

use account_core::protocol::{ApiRefusal, Limit, MachineDevice, RequestFailure, ServiceResource};
use account_core::protocol_request::{ApiRequest, InvalidApiResponse, request_api, resource_of};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// An HTTP/1.1 reply the client's own framing can end: the length is the body's own.
fn http_response(status_line: &str, extra: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut head = format!(
        "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let mut reply = head.into_bytes();
    reply.extend_from_slice(body);
    reply
}

fn content_length(head: &str) -> usize {
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0)
}

/// Reads one whole request: its head, then exactly the body its own length announces.
async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        let read = socket.read(&mut chunk).await.expect("request body");
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
            if buffer.len() >= end + 4 + content_length(&head) {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buffer).into_owned()
}

/// Binds one loopback listener, answers the first connection with `reply`, and hands back the
/// request it read. The listener is bound before the reply is built so the port is known first.
async fn serve_once(reply: Vec<u8>) -> (String, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback listener");
    let address = listener.local_addr().expect("listener address");
    let server = tokio::spawn(async move {
        // Bounded, so a client that never dials fails this case instead of hanging the binary.
        let (mut socket, _) = tokio::time::timeout(Duration::from_secs(20), listener.accept())
            .await
            .expect("the client dials the listener")
            .expect("connection");
        let request = read_request(&mut socket).await;
        socket.write_all(&reply).await.expect("reply");
        socket.flush().await.expect("reply flush");
        request
    });
    (format!("http://{address}"), server)
}

fn refusal_of(error: &(dyn Error + Send + Sync + 'static)) -> ApiRefusal {
    error
        .downcast_ref::<ApiRefusal>()
        .cloned()
        .expect("an ApiRefusal")
}

fn failure_of(error: &(dyn Error + Send + Sync + 'static)) -> RequestFailure {
    error
        .downcast_ref::<RequestFailure>()
        .cloned()
        .expect("a RequestFailure")
}

fn envelope(code: &str, detail: Option<Value>) -> Value {
    let mut error = json!({
        "code": code,
        "message": "the service refused this request",
        "retryable": false,
        "requestId": "req-7f1c",
    });
    if let Some(detail) = detail {
        error["detail"] = detail;
    }
    json!({ "error": error })
}

#[tokio::test]
async fn a_json_answer_comes_back_as_the_service_sent_it() {
    let (api, server) = serve_once(http_response("200 OK", &[], br#"{"status":"ok"}"#)).await;
    let body = request_api(&api, "/v1/health", &ApiRequest::get())
        .await
        .expect("a reply");
    assert_eq!(body, json!({ "status": "ok" }));
    let request = server.await.expect("served");
    assert!(request.starts_with("GET /v1/health HTTP/1.1"), "{request}");
}

#[tokio::test]
async fn an_empty_reply_is_null() {
    // A 204 carries no body fields at all: a content-length header would be a framing the
    // HTTP/1.1 spec forbids for this status.
    let (api, server) =
        serve_once(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n".to_vec()).await;
    let body = request_api(&api, "/v1/devices/dev-1", &ApiRequest::get())
        .await
        .expect("a reply");
    assert_eq!(body, Value::Null);
    server.await.expect("served");
}

#[tokio::test]
async fn a_body_that_is_not_the_refusal_envelope_is_an_invalid_api_response() {
    let (api, server) =
        serve_once(http_response("502 Bad Gateway", &[], br#"{"oops":true}"#)).await;
    let error = request_api(&api, "/v1/me", &ApiRequest::get())
        .await
        .expect_err("an invalid answer");
    let invalid = error
        .downcast_ref::<InvalidApiResponse>()
        .expect("an InvalidApiResponse");
    assert_eq!(invalid.status, 502);
    assert_eq!(
        invalid.to_string(),
        "The service returned an invalid error response."
    );
    server.await.expect("served");
}

#[tokio::test]
async fn a_machine_exists_refusal_names_the_earlier_device() {
    let body = envelope(
        "machine_exists",
        Some(json!({ "deviceId": "dev-9", "deviceName": "old-laptop" })),
    );
    let (api, server) = serve_once(http_response(
        "409 Conflict",
        &[],
        body.to_string().as_bytes(),
    ))
    .await;
    let error = request_api(
        &api,
        "/v1/devices",
        &ApiRequest::post(&json!({ "name": "this-one" })),
    )
    .await
    .expect_err("a refusal");
    let refusal = refusal_of(&*error);
    assert_eq!(refusal.code.as_str(), "machine_exists");
    assert_eq!(refusal.status, 409);
    assert_eq!(
        refusal.machine_device(),
        MachineDevice {
            device_id: Some("dev-9".to_string()),
            device_name: Some("old-laptop".to_string()),
        }
    );
    assert_eq!(refusal.context.resource, Some(ServiceResource::Device));
    assert_eq!(
        refusal.wire().map(|wire| wire.code.clone()),
        Some("machine_exists".to_string())
    );
    let request = server.await.expect("served");
    assert!(
        request.starts_with("POST /v1/devices HTTP/1.1"),
        "{request}"
    );
    assert!(request.contains("this-one"), "{request}");
}

#[tokio::test]
async fn a_device_limit_refusal_keeps_its_management_token() {
    let body = envelope(
        "entitlement_required",
        Some(json!({
            "reason": "device_limit",
            "managementToken": "mt-2b",
            "used": 3,
            "limit": 3,
        })),
    );
    let (api, server) = serve_once(http_response(
        "403 Forbidden",
        &[],
        body.to_string().as_bytes(),
    ))
    .await;
    let error = request_api(&api, "/v1/devices", &ApiRequest::post(&json!({})))
        .await
        .expect_err("a refusal");
    let refusal = refusal_of(&*error);
    assert_eq!(
        refusal.detail,
        Some(Limit {
            reason: "device_limit".to_string(),
            management_token: "mt-2b".to_string(),
            used: 3,
            limit: 3,
        })
    );
    assert!(!refusal.retryable);
    server.await.expect("served");
}

#[tokio::test]
async fn a_detail_field_of_the_wrong_shape_fails_that_detail_not_the_refusal() {
    // `machineDeviceSchema.safeParse`: both fields are optional, but a present field of the
    // wrong type fails the whole parse, so the refusal keeps its code and drops the device.
    let body = envelope("machine_exists", Some(json!({ "deviceId": 123 })));
    let (api, server) = serve_once(http_response(
        "409 Conflict",
        &[],
        body.to_string().as_bytes(),
    ))
    .await;
    let error = request_api(&api, "/v1/devices", &ApiRequest::post(&json!({})))
        .await
        .expect_err("a refusal");
    let refusal = refusal_of(&*error);
    assert_eq!(refusal.code.as_str(), "machine_exists");
    assert_eq!(refusal.machine_device(), MachineDevice::default());
    // The wire detail is kept as sent: only the typed parse failed.
    assert_eq!(
        refusal.wire().and_then(|wire| wire.detail.clone()),
        Some(json!({ "deviceId": 123 }))
    );
    server.await.expect("served");
}

#[tokio::test]
async fn a_device_limit_whose_numbers_are_not_numbers_keeps_no_typed_limit() {
    // `limitSchema.safeParse` fails on the first wrong field, so a `used` that is a string is
    // not a limit the caller may act on.
    let body = envelope(
        "entitlement_required",
        Some(json!({
            "reason": "device_limit",
            "managementToken": "mt-2b",
            "used": "3",
            "limit": 3,
        })),
    );
    let (api, server) = serve_once(http_response(
        "403 Forbidden",
        &[],
        body.to_string().as_bytes(),
    ))
    .await;
    let error = request_api(&api, "/v1/devices", &ApiRequest::post(&json!({})))
        .await
        .expect_err("a refusal");
    let refusal = refusal_of(&*error);
    assert_eq!(refusal.code.as_str(), "entitlement_required");
    assert_eq!(refusal.detail, None);
    server.await.expect("served");
}

#[tokio::test]
async fn a_server_error_refusal_is_retryable_whatever_the_envelope_says() {
    // The envelope's own `retryable` is shape-checked and then ignored: the status decides, and
    // a 5xx is retryable even with an envelope that says it is not.
    let body = envelope("unavailable", None);
    let (api, server) = serve_once(http_response(
        "503 Service Unavailable",
        &[],
        body.to_string().as_bytes(),
    ))
    .await;
    let error = request_api(&api, "/v1/health", &ApiRequest::get())
        .await
        .expect_err("a refusal");
    let refusal = refusal_of(&*error);
    assert!(refusal.retryable);
    assert_eq!(refusal.status, 503);
    server.await.expect("served");
}

#[tokio::test]
async fn a_replace_mismatch_grant_is_flagged_and_keeps_no_limit() {
    let body = envelope(
        "invalid_grant",
        Some(json!({ "reason": "replace_mismatch" })),
    );
    let (api, server) = serve_once(http_response(
        "400 Bad Request",
        &[],
        body.to_string().as_bytes(),
    ))
    .await;
    let error = request_api(&api, "/v1/device/token", &ApiRequest::post(&json!({})))
        .await
        .expect_err("a refusal");
    let refusal = refusal_of(&*error);
    assert!(refusal.replace_mismatch());
    // Only `entitlement_required` carries the device limit, whatever the detail's shape.
    assert_eq!(refusal.detail, None);
    assert_eq!(refusal.context.resource, None);
    assert_eq!(refusal.context.machine_device, None);
    assert_eq!(refusal.context.replace_mismatch, Some(true));
    server.await.expect("served");
}

#[tokio::test]
async fn the_callers_headers_reach_the_wire() {
    let (api, server) = serve_once(http_response("200 OK", &[], br#"{"status":"ok"}"#)).await;
    let request = ApiRequest::get().with_headers(vec![
        ("authorization".to_string(), "Bearer t-1".to_string()),
        ("x-omo-device".to_string(), "dev-1".to_string()),
    ]);
    request_api(&api, "/v1/me", &request)
        .await
        .expect("a reply");
    let sent = server.await.expect("served");
    assert!(sent.contains("authorization: Bearer t-1"), "{sent}");
    assert!(sent.contains("x-omo-device: dev-1"), "{sent}");
}

#[tokio::test]
async fn a_non_json_body_is_a_failure_carrying_the_status() {
    // A gateway answers 502 with its own HTML page; upstream's `response.json()` rejects there,
    // so the envelope is never examined and the answer is a `RequestFailure` with its status.
    let (api, server) = serve_once(http_response(
        "502 Bad Gateway",
        &[],
        b"<html><body>bad gateway</body></html>",
    ))
    .await;
    let error = request_api(&api, "/v1/me", &ApiRequest::get())
        .await
        .expect_err("no typed answer");
    let failure = failure_of(&*error);
    assert!(!failure.not_sent);
    assert_eq!(failure.response_status, Some(502));
    assert!(error.downcast_ref::<InvalidApiResponse>().is_none());
    server.await.expect("served");
}

#[tokio::test]
async fn not_modified_keeps_its_status_instead_of_becoming_a_redirect() {
    // 304 is a normal answer to a conditional request, so `fetch` does not reject it: upstream
    // reaches `response.json()`, which fails on the empty body and reports the status.
    let (api, server) = serve_once(http_response("304 Not Modified", &[], b"")).await;
    let error = request_api(&api, "/v1/me", &ApiRequest::get())
        .await
        .expect_err("no JSON body");
    let failure = failure_of(&*error);
    assert!(!failure.not_sent);
    assert_eq!(failure.response_status, Some(304));
    server.await.expect("served");
}

#[tokio::test]
async fn an_unusable_header_is_the_callers_bug_not_a_transport_failure() {
    // Port 1 on loopback has no listener, so anything that reached the wire would answer with a
    // transport failure instead: the error below can only come from building the request.
    let request =
        ApiRequest::get().with_headers(vec![("bad header".to_string(), "value".to_string())]);
    let error = request_api("http://127.0.0.1:1", "/v1/me", &request)
        .await
        .expect_err("refused before sending");
    // Not a `RequestFailure`: a caller that retried on one would retry its own bug forever.
    assert!(error.downcast_ref::<RequestFailure>().is_none());
    assert!(error.to_string().starts_with("Invalid service request:"));
    // The builder error repeats the request URL, and the URL carries the caller's path: a
    // message that kept it would put whatever the path held into a log.
    assert!(!error.to_string().contains("127.0.0.1"), "{error}");
}

#[tokio::test]
async fn a_rate_limited_refusal_keeps_its_retry_after() {
    let body = envelope("rate_limited", None);
    let (api, server) = serve_once(http_response(
        "429 Too Many Requests",
        &[("retry-after", "12")],
        body.to_string().as_bytes(),
    ))
    .await;
    let error = request_api(&api, "/v1/health", &ApiRequest::get())
        .await
        .expect_err("a refusal");
    let refusal = refusal_of(&*error);
    assert_eq!(refusal.retry_after.as_deref(), Some("12"));
    // `retryable` is the status's own answer, not the envelope's `retryable` field: upstream's
    // constructor passes `status === 429 || status >= 500` and the envelope field is only shape-checked.
    assert!(refusal.retryable);
    server.await.expect("served");
}

#[tokio::test]
async fn a_redirected_request_got_no_answer() {
    let (api, server) = serve_once(http_response(
        "302 Found",
        &[("location", "https://example.invalid/elsewhere")],
        b"",
    ))
    .await;
    let error = request_api(&api, "/v1/me", &ApiRequest::get())
        .await
        .expect_err("no answer");
    let failure = failure_of(&*error);
    assert!(!failure.not_sent);
    assert_eq!(failure.response_status, None);
    server.await.expect("served");
}

#[tokio::test]
async fn a_refused_connection_never_reached_http() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback listener");
    let address = listener.local_addr().expect("listener address");
    drop(listener);
    let error = request_api(
        &format!("http://{address}"),
        "/v1/health",
        &ApiRequest::get(),
    )
    .await
    .expect_err("no connection");
    let failure = failure_of(&*error);
    assert!(failure.not_sent);
    assert_eq!(failure.response_status, None);
}

#[test]
fn only_the_account_and_device_paths_name_a_resource() {
    assert_eq!(resource_of("/v1/me"), Some(ServiceResource::Account));
    assert_eq!(resource_of("/v1/devices"), Some(ServiceResource::Device));
    assert_eq!(
        resource_of("/v1/devices/dev-1"),
        Some(ServiceResource::Device)
    );
    assert_eq!(resource_of("/v1/health"), None);
    assert_eq!(resource_of("/v1/device/token"), None);
    // Upstream's `startsWith` also claims a sibling route; the port keeps that reading rather
    // than answering a different 404 message than the original.
    assert_eq!(
        resource_of("/v1/devices-archive"),
        Some(ServiceResource::Device)
    );
}
