//! omo `packages/account-core/src/calls/whoami.ts`: `account.whoami` — this device from the store, then the account it
//! is signed in to, read once from the account service. The account read's own outcome comes back with the device:
//! the SDK answers a failed read as its failure, and `omo whoami` prints the device without the email, each as before.

use memory_core::sync::contract_version::sync_request_headers;

use crate::accounts_gate::{Hint, default_sign_in_route, sign_in_hint};
use crate::protocol::DeviceRef;

use super::audit::CallFailure;
use super::outcome::{CallOutcome, Refusal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountRead {
    Read {
        email: Option<String>,
        account_id: Option<String>,
    },
    Unread {
        error: CallFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhoAmIRead {
    pub device: DeviceRef,
    pub account: AccountRead,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhoAmIRefusal {
    SignedOut,
}

impl Refusal for WhoAmIRefusal {
    fn code(&self) -> &str {
        "signed_out"
    }
}

/// `Pick<Session, "accessToken" | "request">`: a `GET` of the account service with the given headers.
pub trait WhoAmISession {
    fn access_token(&self) -> Result<String, CallFailure>;
    fn request(
        &self,
        path: &str,
        headers: Vec<(String, String)>,
    ) -> Result<serde_json::Value, CallFailure>;
}

pub struct WhoAmIDependencies<'a> {
    /// Only the stored device is read: any store whose answer names it serves.
    pub read_device: &'a dyn Fn() -> Result<Option<DeviceRef>, CallFailure>,
    pub session: &'a dyn WhoAmISession,
}

/// What `omo whoami` says when this device has no sign-in: the session's own words for it.
pub fn not_signed_in_message() -> String {
    format!(
        "Not signed in. {}",
        sign_in_hint(Hint::First, default_sign_in_route())
    )
}

fn text(value: Option<&serde_json::Value>) -> Option<String> {
    value
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn field<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    value.as_object().and_then(|object| object.get(key))
}

pub fn account_whoami(
    deps: &WhoAmIDependencies<'_>,
) -> Result<CallOutcome<WhoAmIRead, WhoAmIRefusal>, CallFailure> {
    let Some(device) = (deps.read_device)()? else {
        return Ok(CallOutcome::refused_with(WhoAmIRefusal::SignedOut));
    };
    let access = deps.session.access_token()?;
    let body = match deps
        .session
        .request("/v1/me", sync_request_headers(&access))
    {
        Ok(body) => body,
        Err(error) => {
            return Ok(CallOutcome::ok(WhoAmIRead {
                device,
                account: AccountRead::Unread { error },
            }));
        }
    };
    let email = field(&body, "user").and_then(|user| text(field(user, "email")));
    let account_id = field(&body, "account").and_then(|account| text(field(account, "id")));
    Ok(CallOutcome::ok(WhoAmIRead {
        device,
        account: AccountRead::Read { email, account_id },
    }))
}
