//! omo `packages/account-core/src/protocol-request.ts`: the service's one HTTP entry point
//! (`requestApi`), kept apart from the credential schemas so a module that only reads or
//! validates credentials never reaches the network.
//!
//! The connection is injected ([`ApiTransport`]) because the TS function awaits `fetch`: this
//! module owns the envelope, the refusal assembly and the failure classes, and the caller owns
//! the socket and the cancellations its session adds to the 30 s bound.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use serde_json::Value;

use crate::protocol::{
    ApiRefusal, JsonRequest, Limit, MachineDevice, RefusalContext, ReplaceMismatch, RequestFailure,
    ServiceResource, WireRefusal, parse_reply,
};

/// The bound every call carries (`AbortSignal.timeout(30_000)`).
pub const REQUEST_TIMEOUT_MS: u64 = 30_000;

/// The call site the local-only mark names.
const LOCAL_ONLY_SITE: &str = "service-auth/protocol-request.ts requestApi";

/// A transport code proving the request never reached the service: certificate checks and
/// explicit connect or handshake-phase failures precede HTTP. A generic reset or timeout does not
/// prove which phase failed, so it stays a request that may have arrived.
const NOT_SENT_CODES: [&str; 22] = [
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

/// Whether a transport code proves the request never reached the service.
pub fn not_sent_code(code: &str) -> bool {
    NOT_SENT_CODES.contains(&code)
}

/// `RequestInit` minus the signal: the body is already serialized, as `fetch` receives it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestInit {
    /// The `fetch` default is `GET`, so `None` means `GET`.
    pub method: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

impl RequestInit {
    pub fn json(value: &Value) -> Self {
        Self::from(json_request(value))
    }
}

impl From<JsonRequest> for RequestInit {
    fn from(request: JsonRequest) -> Self {
        Self {
            method: Some(request.method.to_string()),
            headers: request.headers,
            body: Some(request.body),
        }
    }
}

/// One call as the transport sees it, with the two bounds every call carries: a redirect is an
/// error rather than something to follow (`redirect: "error"`), and the call is bounded by
/// [`REQUEST_TIMEOUT_MS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    /// Always `false`.
    pub follow_redirects: bool,
    /// Always [`REQUEST_TIMEOUT_MS`].
    pub timeout_ms: u64,
}

/// A reply as it arrived; the body stays bytes because reading it as JSON can fail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl ApiResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A transport failure as the platform named it. The message is not kept: a transport error can
/// carry the URL, the request or a credential, and `RequestFailure` never echoes any of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransportFailure {
    /// The platform's error code (`cause.code` in TS), when it gave one.
    pub code: Option<String>,
}

impl TransportFailure {
    pub fn new(code: impl Into<String>) -> Self {
        Self {
            code: Some(code.into()),
        }
    }

    /// A failure the platform gave no code for.
    pub fn unclassified() -> Self {
        Self::default()
    }
}

pub type ApiFuture<'a> =
    Pin<Box<dyn Future<Output = Result<ApiResponse, TransportFailure>> + Send + 'a>>;

/// `fetch` behind the mapping: `Err` is a call that produced no reply.
pub trait ApiTransport {
    fn send(&self, request: ApiRequest) -> ApiFuture<'_>;
}

/// `InvalidApiResponse`: an error reply whose envelope the service did not shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidApiResponse {
    pub status: u16,
}

impl fmt::Display for InvalidApiResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The service returned an invalid error response.")
    }
}

impl std::error::Error for InvalidApiResponse {}

/// `envelopeSchema` without a typed reader: every field the schema requires is checked on the
/// `Value`, so the envelope's own text, flag and id never land in a struct that has to be kept
/// alive only for serde to fill it.
struct Envelope {
    code: String,
    detail: Option<Value>,
}

impl Envelope {
    /// `envelopeSchema.safeParse`: an `error` object whose `code` is `nonempty`, `message` and
    /// `requestId` strings and `retryable` a boolean. `detail` is `unknown` and optional.
    fn parse(body: &Value) -> Option<Self> {
        let error = body.get("error")?.as_object()?;
        let code = error.get("code")?.as_str()?;
        if code.is_empty() {
            return None;
        }
        error.get("message")?.as_str()?;
        if !error.get("retryable")?.is_boolean() {
            return None;
        }
        error.get("requestId")?.as_str()?;
        Some(Self {
            code: code.to_string(),
            detail: error.get("detail").cloned(),
        })
    }
}

/// `resourceOf`: the resource a path names, so a 404 can say what was not found.
pub fn resource_of(path: &str) -> Option<ServiceResource> {
    if path == "/v1/me" {
        Some(ServiceResource::Account)
    } else if path.starts_with("/v1/devices") {
        Some(ServiceResource::Device)
    } else {
        None
    }
}

fn refusal(
    status: u16,
    headers: &[(String, String)],
    path: &str,
    envelope: &Envelope,
) -> ApiRefusal {
    let detail = envelope.detail.as_ref();
    let limit = detail
        .filter(|_| envelope.code == "entitlement_required")
        .and_then(|value| parse_reply::<Limit>(value).ok());
    let machine_device = detail
        .filter(|_| envelope.code == "machine_exists")
        .and_then(|value| parse_reply::<MachineDevice>(value).ok());
    let replace_mismatch = envelope.code == "invalid_grant"
        && detail.is_some_and(|value| parse_reply::<ReplaceMismatch>(value).is_ok());
    let retry_after = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("retry-after"))
        .map(|(_, value)| value.clone());
    ApiRefusal::new(
        &envelope.code,
        status,
        limit,
        retry_after,
        RefusalContext {
            machine_device,
            replace_mismatch: Some(replace_mismatch),
            resource: resource_of(path),
            wire: Some(WireRefusal {
                code: envelope.code.clone(),
                detail: envelope.detail.clone(),
            }),
        },
    )
}

/// `requestApi`: the service's one HTTP entry point. A 204 is `null`; a success is its body; and a
/// `!ok` reply whose envelope the service did not shape is an [`InvalidApiResponse`]. `Err` is one of
/// `RequestFailure`, `InvalidApiResponse` or `ApiRefusal`, so [`crate::protocol::service_refusal`]
/// reads it exactly as the TS `instanceof` chain does.
pub async fn request_api(
    transport: &dyn ApiTransport,
    api: &str,
    path: &str,
    init: &RequestInit,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    maho_service_endpoints::refuse_if_local_only(LOCAL_ONLY_SITE)?;
    let response = transport
        .send(ApiRequest {
            method: init.method.clone().unwrap_or_else(|| "GET".to_string()),
            url: format!("{api}{path}"),
            headers: init.headers.clone(),
            body: init.body.clone(),
            follow_redirects: false,
            timeout_ms: REQUEST_TIMEOUT_MS,
        })
        .await
        .map_err(|failure| {
            Box::new(RequestFailure::new(
                failure.code.as_deref().is_some_and(not_sent_code),
                None,
            )) as Box<dyn std::error::Error + Send + Sync>
        })?;
    if response.status == 204 {
        return Ok(Value::Null);
    }
    let Ok(body) = serde_json::from_slice::<Value>(&response.body) else {
        return Err(Box::new(RequestFailure::new(false, Some(response.status))));
    };
    if (200..300).contains(&response.status) {
        return Ok(body);
    }
    let envelope = Envelope::parse(&body);
    let Some(envelope) = envelope else {
        return Err(Box::new(InvalidApiResponse {
            status: response.status,
        }));
    };
    Err(Box::new(refusal(
        response.status,
        &response.headers,
        path,
        &envelope,
    )))
}
