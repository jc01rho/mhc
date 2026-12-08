//! The part of omo's `Session` (`session.ts`) the account calls reach: `Pick<Session, "accessToken" |
//! "request">`, plus the classifier of what the session threw (`refusalOf`). `session.ts` itself (credential
//! store, refresh, sign-out) is another slice; a session implements [`ServiceSession`] to serve `devices`,
//! `enrollment_grant` and `device_invite_mint`.

use std::fmt;

use memory_core::sync::contract_version::sync_request_headers;

use crate::protocol::{ServiceRefusal, json_request};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Delete,
}

impl Method {
    pub fn as_str(&self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

/// `RequestInit` as the account calls build it. Its headers always start with `syncRequestHeaders` (the
/// contract version, the sync capabilities and this sign-in's bearer), because [`ServiceRequest::new`] is the
/// only constructor.
pub struct ServiceRequest<'a> {
    pub method: Method,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    /// `init.signal`: answers true once the caller cancelled or its deadline passed.
    pub signal: Option<&'a dyn Fn() -> bool>,
}

impl<'a> ServiceRequest<'a> {
    pub fn new(method: Method, access_token: &str) -> Self {
        Self {
            method,
            headers: sync_request_headers(access_token),
            body: None,
            signal: None,
        }
    }

    /// `jsonRequest`: a JSON body and its content type, after the contract headers.
    pub fn with_json(mut self, body: &serde_json::Value) -> Self {
        self.headers
            .push(("content-type".to_string(), "application/json".to_string()));
        self.body = Some(json_request(body).body);
        self
    }

    pub fn with_signal(mut self, signal: Option<&'a dyn Fn() -> bool>) -> Self {
        self.signal = signal;
        self
    }

    pub fn cancelled(&self) -> bool {
        self.signal.is_some_and(|signal| signal())
    }
}

/// The bearer token rides in a header and a body can carry a session string, so this names only the header
/// keys and the body's length.
impl fmt::Debug for ServiceRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceRequest")
            .field("method", &self.method)
            .field(
                "headers",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
            )
            .field("body_len", &self.body.as_ref().map(String::len))
            .field("signal", &self.signal.is_some())
            .finish()
    }
}

/// What the account calls need of a signed-in session.
pub trait ServiceSession {
    type Error;

    /// `accessToken()`: this sign-in's current access token.
    fn access_token(&self) -> Result<String, Self::Error>;

    /// `request(path, init)`: the service's JSON answer (`null` for 204), or the session's error for a refusal
    /// or a failed request.
    fn request(
        &self,
        path: &str,
        init: ServiceRequest<'_>,
    ) -> Result<serde_json::Value, Self::Error>;

    /// `refusalOf`: what the session threw, read with the session owner's own error type; `None` for an error
    /// that is no service refusal, which the caller passes on.
    fn refusal_of(&self, error: &Self::Error) -> Option<ServiceRefusal>;
}

/// `encodeURIComponent`: every byte but the unreserved marks percent-encoded with uppercase hex.
pub fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
