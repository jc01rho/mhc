//! omo `packages/account-core/src/enrollment-grant.ts`: a person's enrollment grant (agent-skills#309) as the
//! spending device reads and uses it past the spend itself (`device_invite_mint.rs`): the name prefix the grant
//! requires, from the account's device listing, and the revoke of a device this device enrolled under it in one
//! agent session.

use serde_json::{Value, json};

use crate::device_invite_refusal::{GrantRefusalCode, grant_refusal_code, invite_refusal_detail};
use crate::protocol::ServiceRefusal;
use crate::service_session::{Method, ServiceRequest, ServiceSession, encode_uri_component};

/// `enrollmentGrantPrefix`: the name prefix the account lists for this grant; `None` when it lists no such
/// grant.
pub fn enrollment_grant_prefix<S: ServiceSession>(
    session: &S,
    grant: &str,
) -> Result<Option<String>, S::Error> {
    let access = session.access_token()?;
    let body = session.request("/v1/devices", ServiceRequest::new(Method::Get, &access))?;
    Ok(body
        .get("enrollmentGrants")
        .and_then(Value::as_array)
        .and_then(|grants| {
            grants
                .iter()
                .find(|row| row.get("id").and_then(Value::as_str) == Some(grant))
        })
        .and_then(|row| row.get("namePrefix"))
        .and_then(Value::as_str)
        .filter(|prefix| !prefix.is_empty())
        .map(str::to_owned))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantDeviceRevokeCode {
    Grant(GrantRefusalCode),
    NotFound,
    SignedOut,
    AccountsUnreachable,
    InvalidResponse,
}

impl GrantDeviceRevokeCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Grant(code) => code.as_str(),
            Self::NotFound => "not_found",
            Self::SignedOut => "signed_out",
            Self::AccountsUnreachable => "accounts_unreachable",
            Self::InvalidResponse => "invalid_response",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum GrantDeviceRevokeAnswer {
    Revoked,
    Refused {
        code: GrantDeviceRevokeCode,
        details: Option<Value>,
    },
}

fn refused(code: GrantDeviceRevokeCode, details: Option<Value>) -> GrantDeviceRevokeAnswer {
    GrantDeviceRevokeAnswer::Refused { code, details }
}

fn revoke_refusal(refusal: &ServiceRefusal) -> GrantDeviceRevokeAnswer {
    let detail = invite_refusal_detail(refusal.detail.as_ref().unwrap_or(&Value::Null));
    let code = refusal.code.as_deref();
    let grant = if code == Some("forbidden") && detail.reason.as_deref() == Some("enrollment_grant")
    {
        grant_refusal_code(detail.refusal.as_deref())
    } else {
        None
    };
    if let Some(grant) = grant {
        return refused(GrantDeviceRevokeCode::Grant(grant), None);
    }
    if refusal.status == Some(401) || code == Some("device_revoked") {
        return refused(GrantDeviceRevokeCode::SignedOut, None);
    }
    if refusal.status == Some(404) {
        return refused(GrantDeviceRevokeCode::NotFound, None);
    }
    if let Some(status) = refusal.status.filter(|status| *status >= 500) {
        return refused(
            GrantDeviceRevokeCode::AccountsUnreachable,
            Some(json!({ "status": status })),
        );
    }
    let details = match code {
        Some(code) => json!({ "code": code }),
        None => json!({}),
    };
    refused(GrantDeviceRevokeCode::InvalidResponse, Some(details))
}

#[derive(Debug, Clone, Copy)]
pub struct GrantDeviceTarget<'a> {
    pub grant: &'a str,
    pub device_id: &'a str,
    /// The agent session the spend signed; the service refuses `not_spender` for any other.
    pub session: &'a str,
}

/// `revokeGrantDevice`: `POST /v1/account/enrollment-grants/:id/devices/:deviceId/revoke` signs out a device
/// this device enrolled under the grant, in the agent session `target.session` names.
pub fn revoke_grant_device<S: ServiceSession>(
    session: &S,
    target: &GrantDeviceTarget<'_>,
) -> Result<GrantDeviceRevokeAnswer, S::Error> {
    let path = format!(
        "/v1/account/enrollment-grants/{}/devices/{}/revoke",
        encode_uri_component(target.grant),
        encode_uri_component(target.device_id)
    );
    let sent = session.access_token().and_then(|access| {
        session.request(
            &path,
            ServiceRequest::new(Method::Post, &access)
                .with_json(&json!({ "session": target.session })),
        )
    });
    match sent {
        Ok(_) => Ok(GrantDeviceRevokeAnswer::Revoked),
        Err(error) => match session.refusal_of(&error) {
            Some(refusal) => Ok(revoke_refusal(&refusal)),
            None => Err(error),
        },
    }
}
