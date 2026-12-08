//! omo `packages/account-core/src/device-invite-mint.ts`: the inviting device's half (#14368). It mints an
//! invite for exactly the key a new machine reported, proving its own registered key in a mint assertion; a
//! spend of a person's enrollment grant (agent-skills#309) is the same mint on its own route and transcript.
//! The transcripts come from `device_invite.rs`; the signature comes from the caller's signer
//! (`signWithDeviceKey` over the device's registered key), which this module never sees.

use std::fmt;

use serde_json::{Map, Value, json};

use crate::device_invite::{
    GrantSpendBody, InviteClaims, InviteMintBody, access_token_claims, device_invite_pattern,
    epoch_seconds, grant_spend_transcript, invite_issuer_pattern, invite_mint_transcript, new_jti,
};
use crate::device_invite_refusal::{GrantRefusalCode, grant_refusal_code, invite_refusal_detail};
use crate::protocol::ServiceRefusal;
use crate::service_session::{Method, ServiceRequest, ServiceSession};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MintRefusalCode {
    InvitesUnavailable,
    InvitesOff,
    EmailUnverified,
    RateLimited,
    DeviceLimit,
    KeyKnown,
    DeviceRevoked,
    NotAMachineDevice,
    AccessNotOpen,
    ClockSkew,
    SignedOut,
    AccountsUnreachable,
    GrantUnknown,
    GrantRevoked,
    GrantExpired,
    GrantExhausted,
    GrantNamePrefix,
    GrantProvider,
    InvalidResponse,
}

impl MintRefusalCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InvitesUnavailable => "invites_unavailable",
            Self::InvitesOff => "invites_off",
            Self::EmailUnverified => "email_unverified",
            Self::RateLimited => "rate_limited",
            Self::DeviceLimit => "device_limit",
            Self::KeyKnown => "key_known",
            Self::DeviceRevoked => "device_revoked",
            Self::NotAMachineDevice => "not_a_machine_device",
            Self::AccessNotOpen => "access_not_open",
            Self::ClockSkew => "clock_skew",
            Self::SignedOut => "signed_out",
            Self::AccountsUnreachable => "accounts_unreachable",
            Self::GrantUnknown => "grant_unknown",
            Self::GrantRevoked => "grant_revoked",
            Self::GrantExpired => "grant_expired",
            Self::GrantExhausted => "grant_exhausted",
            Self::GrantNamePrefix => "grant_name_prefix",
            Self::GrantProvider => "grant_provider",
            Self::InvalidResponse => "invalid_response",
        }
    }

    /// A grant's bound as a mint refusal; `not_spender` is a revoke's refusal and never a mint's.
    fn from_grant(code: GrantRefusalCode) -> Option<Self> {
        match code {
            GrantRefusalCode::GrantUnknown => Some(Self::GrantUnknown),
            GrantRefusalCode::GrantRevoked => Some(Self::GrantRevoked),
            GrantRefusalCode::GrantExpired => Some(Self::GrantExpired),
            GrantRefusalCode::GrantExhausted => Some(Self::GrantExhausted),
            GrantRefusalCode::GrantNamePrefix => Some(Self::GrantNamePrefix),
            GrantRefusalCode::GrantProvider => Some(Self::GrantProvider),
            GrantRefusalCode::NotSpender => None,
        }
    }
}

/// The invite is in the minted answer only; no answer here carries a service message.
#[derive(Clone, PartialEq)]
pub enum MintAnswer {
    Minted {
        invite: String,
        issuer: String,
    },
    Refused {
        code: MintRefusalCode,
        details: Option<Value>,
    },
}

/// An invite admits a new machine to the account, so `Debug` never prints it.
impl fmt::Debug for MintAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Minted { issuer, .. } => f
                .debug_struct("Minted")
                .field("invite", &"<redacted>")
                .field("issuer", issuer)
                .finish(),
            Self::Refused { code, details } => f
                .debug_struct("Refused")
                .field("code", code)
                .field("details", details)
                .finish(),
        }
    }
}

/// What a mint throws instead of answering: the session's error when it is no service refusal, a transcript
/// line that is not printable ASCII (TS throws `RangeError`), the signer's failure, or no randomness for the
/// jti. None of them carries the token, the key or the invite.
#[derive(Debug)]
pub enum MintError<E> {
    Session(E),
    Transcript(String),
    Sign(String),
    Entropy(getrandom::Error),
}

impl<E: fmt::Display> fmt::Display for MintError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(error) => fmt::Display::fmt(error, f),
            Self::Transcript(reason) => write!(f, "The invite transcript is invalid: {reason}"),
            Self::Sign(reason) => write!(f, "The invite could not be signed: {reason}"),
            Self::Entropy(error) => write!(f, "No randomness for the invite: {error}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for MintError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Session(error) => Some(error),
            Self::Transcript(_) | Self::Sign(_) | Self::Entropy(_) => None,
        }
    }
}

pub struct MintOptions<'a> {
    /// Signs a transcript with this device's registered key; the key itself never reaches this module.
    pub sign: &'a dyn Fn(&str) -> Result<String, String>,
    /// Milliseconds since the epoch; the system clock when absent.
    pub now: Option<&'a dyn Fn() -> i64>,
}

fn refused(code: MintRefusalCode, details: Option<Value>) -> MintAnswer {
    MintAnswer::Refused { code, details }
}

fn invalid_response(code: &str) -> MintAnswer {
    refused(
        MintRefusalCode::InvalidResponse,
        Some(json!({ "code": code })),
    )
}

/// The mint route's typed refusals (the service's mint-route.ts) in this client's codes. The typed code decides
/// first: its status (a 401 device_revoked, say) must not read as a generic one.
fn mint_refusal(refusal: &ServiceRefusal) -> MintAnswer {
    let Some(code) = refusal.code.as_deref() else {
        return refused(
            if refusal.status == Some(404) {
                MintRefusalCode::InvitesUnavailable
            } else {
                MintRefusalCode::AccountsUnreachable
            },
            None,
        );
    };
    let detail = invite_refusal_detail(refusal.detail.as_ref().unwrap_or(&Value::Null));
    let mut counts = Map::new();
    if let Some(used) = detail.used {
        counts.insert("used".to_string(), json!(used));
    }
    if let Some(limit) = detail.limit {
        counts.insert("limit".to_string(), json!(limit));
    }
    match code {
        "rate_limited" => refused(
            MintRefusalCode::RateLimited,
            refusal
                .retry_after_seconds
                .map(|seconds| json!({ "retryAfterSeconds": seconds })),
        ),
        "not_available" => refused(MintRefusalCode::InvitesOff, None),
        "conflict" => refused(MintRefusalCode::KeyKnown, None),
        "device_revoked" => refused(MintRefusalCode::DeviceRevoked, None),
        "access_not_open" => refused(MintRefusalCode::AccessNotOpen, None),
        "clock_skew" => refused(MintRefusalCode::ClockSkew, None),
        "entitlement_required" => {
            if detail.reason.as_deref() == Some("device_limit") {
                refused(MintRefusalCode::DeviceLimit, Some(Value::Object(counts)))
            } else {
                invalid_response(code)
            }
        }
        "forbidden" => match detail.reason.as_deref() {
            Some("email_unverified") => refused(MintRefusalCode::EmailUnverified, None),
            Some("enrollment_grant") => {
                match grant_refusal_code(detail.refusal.as_deref())
                    .and_then(MintRefusalCode::from_grant)
                {
                    Some(grant) => {
                        let mut details = Map::new();
                        if let Some(prefix) = &detail.name_prefix {
                            details.insert("namePrefix".to_string(), json!(prefix));
                        }
                        details.extend(counts);
                        refused(
                            grant,
                            (!details.is_empty()).then_some(Value::Object(details)),
                        )
                    }
                    None => invalid_response(code),
                }
            }
            _ => refused(MintRefusalCode::NotAMachineDevice, None),
        },
        // Both routes answer as an unknown route while the service variable is off (decision 1).
        _ => match refusal.status {
            Some(404) => refused(MintRefusalCode::InvitesUnavailable, None),
            Some(401) => refused(MintRefusalCode::SignedOut, None),
            Some(429) => refused(MintRefusalCode::RateLimited, None),
            Some(status) if status >= 500 => refused(
                MintRefusalCode::AccountsUnreachable,
                Some(json!({ "status": status })),
            ),
            _ => invalid_response(code),
        },
    }
}

fn mint_body_json(body: &InviteMintBody) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("signingKey".to_string(), json!(body.signing_key));
    fields.insert("platform".to_string(), json!(body.platform.as_str()));
    fields.insert("name".to_string(), json!(body.name));
    fields
}

/// `mintDeviceInvite`: `POST /v1/device-invites`, authenticated by the access token and the mint assertion.
pub fn mint_device_invite<S: ServiceSession>(
    session: &S,
    body: &InviteMintBody,
    options: &MintOptions<'_>,
) -> Result<MintAnswer, MintError<S::Error>> {
    signed_mint(
        session,
        "/v1/device-invites",
        mint_body_json(body),
        &|issuer: &str, claims: &InviteClaims| invite_mint_transcript(issuer, claims, body),
        options,
    )
}

/// `spendEnrollmentGrant`: `POST /v1/device-invites/grant`, an invite spent from a person's enrollment grant,
/// signed over the grant, the spending session and the provider too. The answer is a mint's.
pub fn spend_enrollment_grant<S: ServiceSession>(
    session: &S,
    body: &GrantSpendBody,
    options: &MintOptions<'_>,
) -> Result<MintAnswer, MintError<S::Error>> {
    let mut fields = mint_body_json(&body.mint);
    fields.insert("grant".to_string(), json!(body.grant));
    fields.insert("session".to_string(), json!(body.session));
    if let Some(provider) = &body.provider {
        fields.insert("provider".to_string(), json!(provider));
    }
    signed_mint(
        session,
        "/v1/device-invites/grant",
        fields,
        &|issuer: &str, claims: &InviteClaims| grant_spend_transcript(issuer, claims, body),
        options,
    )
}

fn signed_mint<S: ServiceSession>(
    session: &S,
    route: &str,
    body: Map<String, Value>,
    transcript_of: &dyn Fn(&str, &InviteClaims) -> Result<String, String>,
    options: &MintOptions<'_>,
) -> Result<MintAnswer, MintError<S::Error>> {
    let answer_refusal = |error: S::Error| match session.refusal_of(&error) {
        Some(refusal) => Ok(mint_refusal(&refusal)),
        None => Err(MintError::Session(error)),
    };
    let access = match session.access_token() {
        Ok(access) => access,
        Err(error) => return answer_refusal(error),
    };
    let claims = access_token_claims(&access);
    let Some(dev) = claims.dev else {
        return Ok(refused(MintRefusalCode::NotAMachineDevice, None));
    };
    let (Some(iss), Some(acc)) = (claims.iss, claims.acc) else {
        return Ok(invalid_response("token_claims"));
    };
    if !invite_issuer_pattern().is_match(&iss) {
        return Ok(invalid_response("token_claims"));
    }
    let now = match options.now {
        Some(now) => now(),
        None => chrono::Utc::now().timestamp_millis(),
    };
    let invite_claims = InviteClaims {
        acc,
        dev,
        iat: epoch_seconds(now),
        jti: new_jti().map_err(MintError::Entropy)?,
    };
    let transcript = transcript_of(&iss, &invite_claims).map_err(MintError::Transcript)?;
    let signature = (options.sign)(&transcript).map_err(MintError::Sign)?;
    let mut payload = body;
    payload.insert("iat".to_string(), json!(invite_claims.iat));
    payload.insert("jti".to_string(), json!(invite_claims.jti));
    payload.insert("signature".to_string(), json!(signature));
    let answer = match session.request(
        route,
        ServiceRequest::new(Method::Post, &access).with_json(&Value::Object(payload)),
    ) {
        Ok(answer) => answer,
        Err(error) => return answer_refusal(error),
    };
    match answer.get("invite").and_then(Value::as_str) {
        Some(invite) if device_invite_pattern().is_match(invite) => Ok(MintAnswer::Minted {
            invite: invite.to_owned(),
            issuer: iss,
        }),
        _ => Ok(invalid_response("invite")),
    }
}
