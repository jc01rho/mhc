//! omo `packages/account-core/src/protocol-request.ts`: the service's one HTTP entry point
//! (`fetch`), kept apart from the credential schemas in `protocol.rs` so a module that only
//! reads or validates credentials never reaches the network.
//!
//! Every failure the transport can produce is mapped to the types the rest of the package
//! already speaks: a connection that never produced an HTTP answer is a [`RequestFailure`]
//! (naming whether the connection phase was proven), a body that is not the service's refusal
//! envelope is an [`InvalidApiResponse`], and an envelope becomes the [`ApiRefusal`] the
//! caller's route reads its own answers from.

use std::time::Duration;

use maho_service_endpoints::refuse_if_local_only;
use reqwest::header::RETRY_AFTER;
use serde_json::Value;

use crate::protocol::{
    ApiRefusal, Limit, MachineDevice, RefusalContext, RequestFailure, ServiceResource, SignInError,
    WireRefusal,
};

/// The 30 s bound every request carries besides the caller's own cancel or deadline.
pub const REQUEST_TIMEOUT_MS: u64 = 30_000;

/// The call site the local-only mark names in its refusal.
const LOCAL_ONLY_SITE: &str = "service-auth/protocol-request.ts requestApi";

/// The service answered with something that is not its refusal envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidApiResponse {
    pub status: u16,
}

impl InvalidApiResponse {
    pub fn new(status: u16) -> Self {
        Self { status }
    }

    pub fn message(&self) -> &'static str {
        "The service returned an invalid error response."
    }
}

impl std::fmt::Display for InvalidApiResponse {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for InvalidApiResponse {}

impl From<InvalidApiResponse> for SignInError {
    fn from(error: InvalidApiResponse) -> Self {
        SignInError::new(error.message(), false)
    }
}

/// The refusal envelope's own fields, after the shape check the service's contract requires.
struct Envelope {
    code: String,
    detail: Option<Value>,
}

/// What a call site asks for: the method, the body, and the headers it needs.
#[derive(Debug, Clone, Default)]
pub struct ApiRequest {
    pub method: String,
    pub body: Option<Value>,
    pub headers: Vec<(String, String)>,
}

impl ApiRequest {
    pub fn get() -> Self {
        Self {
            method: "GET".to_string(),
            ..Self::default()
        }
    }

    pub fn post(body: &Value) -> Self {
        Self {
            method: "POST".to_string(),
            body: Some(body.clone()),
            ..Self::default()
        }
    }

    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.headers = headers;
        self
    }
}

/// `resourceOf`: which resource a refused path named, so a 404 can say what was not found
/// (#14523).
pub fn resource_of(path: &str) -> Option<ServiceResource> {
    if path == "/v1/me" {
        Some(ServiceResource::Account)
    } else if path.starts_with("/v1/devices") {
        Some(ServiceResource::Device)
    } else {
        None
    }
}

/// The transport errors that prove the connection phase failed before any HTTP answer.
///
/// Certificate checks and explicitly connect/handshake-phase failures precede HTTP; generic
/// resets and timeouts do not prove which phase failed, so they stay "no answer, phase unknown".
const CONNECT_PHASE_FAILURES: &[&str] = &[
    "ENOTFOUND",
    "ECONNREFUSED",
    "ENETUNREACH",
    "EHOSTUNREACH",
    "EAI_AGAIN",
    "ConnectionRefused",
    "EADDRNOTAVAIL",
    "ENETDOWN",
    "EHOSTDOWN",
    "UND_ERR_CONNECT_TIMEOUT",
    "ERR_TLS_HANDSHAKE_TIMEOUT",
    "DEPTH_ZERO_SELF_SIGNED_CERT",
    "CERT_HAS_EXPIRED",
    "ERR_TLS_CERT_ALTNAME_INVALID",
    "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
    "SELF_SIGNED_CERT_IN_CHAIN",
    "CERT_NOT_YET_VALID",
    "UNABLE_TO_GET_ISSUER_CERT",
    "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
    "CERT_SIGNATURE_FAILURE",
    "CERT_UNTRUSTED",
    "CERT_REJECTED",
];

/// Whether the transport error proves nothing reached HTTP.
///
/// The native client reports these as typed error kinds (a refused or unresolvable host, an
/// unbuilt TLS session) instead of Node's `code` strings, so both spellings are read.
pub fn connection_failed_before_http(error: &reqwest::Error) -> bool {
    if error.is_timeout() || error.is_body() || error.is_decode() {
        return false;
    }
    if error.is_connect() {
        return true;
    }
    let text = error.to_string();
    CONNECT_PHASE_FAILURES
        .iter()
        .any(|code| text.contains(*code))
}

fn nonempty_text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// `machineDeviceSchema.safeParse(detail)`: both fields are optional, but a field that is
/// present with the wrong shape fails the whole parse instead of being dropped.
fn machine_device_of(detail: Option<&Value>) -> Option<MachineDevice> {
    let detail = detail?.as_object()?;
    fn read(detail: &serde_json::Map<String, Value>, key: &str) -> Option<Option<String>> {
        match detail.get(key) {
            None => Some(None),
            Some(value) => nonempty_text(value).map(Some),
        }
    }
    let device_id = read(detail, "deviceId")?;
    let device_name = read(detail, "deviceName")?;
    Some(MachineDevice {
        device_id,
        device_name,
    })
}

/// `replaceMismatch: code === "invalid_grant" && replaceMismatchSchema.safeParse(detail).success`:
/// upstream always sets the field, so a grant refusal that is not a mismatch carries `false`.
fn replace_mismatch_of(code: &str, detail: Option<&Value>) -> bool {
    code == "invalid_grant"
        && detail
            .and_then(|detail| detail.get("reason"))
            .and_then(Value::as_str)
            == Some("replace_mismatch")
}

/// `limitSchema.safeParse` on the envelope's detail, read only for `entitlement_required`:
/// the device-limit refusal is the one route that answers with a management token.
fn limit_of(code: &str, detail: Option<&Value>) -> Option<Limit> {
    if code != "entitlement_required" {
        return None;
    }
    let detail = detail?.as_object()?;
    let limit = Limit {
        reason: detail.get("reason")?.as_str()?.to_owned(),
        management_token: detail.get("managementToken").and_then(nonempty_text)?,
        used: detail.get("used")?.as_u64()?,
        limit: detail.get("limit")?.as_u64()?,
    };
    limit.validate().ok()?;
    Some(limit)
}

/// `envelopeSchema.safeParse`: the service's refusal envelope, or `None` when the body is not
/// one. Every field the schema marks required is required here too.
fn envelope_of(body: &Value) -> Option<Envelope> {
    let error = body.get("error")?.as_object()?;
    let code = error.get("code").and_then(nonempty_text)?;
    error.get("message")?.as_str()?;
    error.get("retryable")?.as_bool()?;
    error.get("requestId")?.as_str()?;
    Some(Envelope {
        code,
        detail: error.get("detail").cloned(),
    })
}

/// The service's one HTTP entry point: `requestApi`.
///
/// Upstream joins three signals: the session's, the caller's (`init.signal`, its cancel or
/// deadline), and the request's own 30 s bound. The port carries the 30 s bound itself and
/// leaves the other two to the caller, which wraps this future in its own `timeout` or
/// `select!`; dropping the future cancels the request the same way an abort does.
pub async fn request_api(
    api: &str,
    path: &str,
    request: &ApiRequest,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    refuse_if_local_only(LOCAL_ONLY_SITE)?;
    let url = format!("{}{}", api.trim_end_matches('/'), path);
    let method = reqwest::Method::from_bytes(request.method.as_bytes())
        .map_err(|_| SignInError::new("Invalid HTTP method.", false))?;
    // `redirect: "error"`: a redirect is not a reply, so the policy never follows one and the
    // status check below turns the 3xx into the same no-answer failure `fetch` produces.
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut builder = client
        .request(method, &url)
        .timeout(Duration::from_millis(REQUEST_TIMEOUT_MS));
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    if let Some(body) = &request.body {
        builder = builder.json(body);
    }
    let response = match builder.send().await {
        Ok(response) => response,
        Err(error) => {
            return Err(Box::new(RequestFailure {
                not_sent: connection_failed_before_http(&error),
                response_status: None,
            }));
        }
    };
    let status = response.status();
    if status.is_redirection() {
        // `fetch` rejects the request before it hands back a `Response`, so a redirect is a
        // request that never got an answer, not a reply with an unexpected status.
        return Err(Box::new(RequestFailure {
            not_sent: false,
            response_status: None,
        }));
    }
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if status.as_u16() == 204 {
        return Ok(Value::Null);
    }
    let body: Value = match response.json().await {
        Ok(body) => body,
        Err(_) => {
            return Err(Box::new(RequestFailure {
                not_sent: false,
                response_status: Some(status.as_u16()),
            }));
        }
    };
    if status.is_success() {
        return Ok(body);
    }
    let Some(envelope) = envelope_of(&body) else {
        return Err(Box::new(InvalidApiResponse::new(status.as_u16())));
    };
    let detail = envelope.detail;
    let machine_device = if envelope.code == "machine_exists" {
        machine_device_of(detail.as_ref())
    } else {
        None
    };
    let limit = limit_of(&envelope.code, detail.as_ref());
    let context = RefusalContext {
        machine_device,
        replace_mismatch: Some(replace_mismatch_of(&envelope.code, detail.as_ref())),
        resource: resource_of(path),
        wire: Some(WireRefusal {
            code: envelope.code.clone(),
            detail,
        }),
    };
    Err(Box::new(ApiRefusal::new(
        &envelope.code,
        status.as_u16(),
        limit,
        retry_after,
        context,
    )))
}
