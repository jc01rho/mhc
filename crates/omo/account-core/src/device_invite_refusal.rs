//! omo `packages/account-core/src/device-invite-refusal.ts`: the device invite routes'
//! refusals (#14368) as the invite clients read them — the typed reason and counts in the
//! detail the service sent. Fields of the wrong shape are dropped, never trusted.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::recovery_clock::MAX_SAFE_INTEGER;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InviteRefusalDetail {
    pub reason: Option<String>,
    /// With the `enrollment_grant` reason: which of the grant's bounds refused it.
    pub refusal: Option<String>,
    pub name_prefix: Option<String>,
    pub used: Option<u64>,
    pub limit: Option<u64>,
    pub device_id: Option<String>,
}

/// An enrollment grant's refusals (the contract's ENROLLMENT_GRANT_REFUSALS) in the client's
/// codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantRefusalCode {
    GrantUnknown,
    GrantRevoked,
    GrantExpired,
    GrantExhausted,
    GrantNamePrefix,
    GrantProvider,
    NotSpender,
}

impl GrantRefusalCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GrantUnknown => "grant_unknown",
            Self::GrantRevoked => "grant_revoked",
            Self::GrantExpired => "grant_expired",
            Self::GrantExhausted => "grant_exhausted",
            Self::GrantNamePrefix => "grant_name_prefix",
            Self::GrantProvider => "grant_provider",
            Self::NotSpender => "not_spender",
        }
    }
}

/// The client's code for a grant refusal the service named; `None` for one this client does
/// not know.
pub fn grant_refusal_code(refusal: Option<&str>) -> Option<GrantRefusalCode> {
    match refusal? {
        "not_spender" => Some(GrantRefusalCode::NotSpender),
        "unknown" => Some(GrantRefusalCode::GrantUnknown),
        "revoked" => Some(GrantRefusalCode::GrantRevoked),
        "expired" => Some(GrantRefusalCode::GrantExpired),
        "exhausted" => Some(GrantRefusalCode::GrantExhausted),
        "name_prefix" => Some(GrantRefusalCode::GrantNamePrefix),
        "provider" => Some(GrantRefusalCode::GrantProvider),
        _ => None,
    }
}

fn reason(detail: &Value, key: &str) -> Option<String> {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[a-z_]{1,64}$").expect("static regex"));
    let value = detail.get(key)?.as_str()?;
    RE.is_match(value).then(|| value.to_owned())
}

fn id(detail: &Value, key: &str) -> Option<String> {
    detail
        .get(key)?
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn safe_count(detail: &Value, key: &str) -> Option<u64> {
    let value = detail.get(key)?;
    // Unlike upstream's Number.isInteger, reject counts outside the safe integer range (#146).
    if let Some(n) = value.as_u64() {
        return (n <= MAX_SAFE_INTEGER as u64).then_some(n);
    }
    value
        .as_f64()
        .filter(|n| n.fract() == 0.0 && *n >= 0.0 && *n <= MAX_SAFE_INTEGER as f64)
        .map(|n| n as u64)
}

pub fn invite_refusal_detail(detail: &Value) -> InviteRefusalDetail {
    InviteRefusalDetail {
        reason: reason(detail, "reason"),
        refusal: reason(detail, "refusal"),
        name_prefix: id(detail, "namePrefix"),
        used: safe_count(detail, "used"),
        limit: safe_count(detail, "limit"),
        device_id: id(detail, "deviceId"),
    }
}
