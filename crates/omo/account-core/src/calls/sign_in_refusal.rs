//! omo `packages/account-core/src/calls/sign-in-refusal.ts`: the refusals of `account.signIn`, a closed set of codes
//! with this module's own message and next action, because a service or store message can carry a credential.

use crate::listed_device::ListedDevice;
use crate::protocol::{ApiRefusal, MachineDevice, RefusalCode};

use super::outcome::Refusal;

/// `SignInRefusalCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInRefusalCode {
    AlreadySignedIn,
    ApprovalExpired,
    ApprovalDenied,
    DeviceLimit,
    MachineExists,
    AccountsUnreachable,
    CredentialStoreLocked,
    CredentialStoreUnavailable,
    InternalError,
}

impl SignInRefusalCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            SignInRefusalCode::AlreadySignedIn => "already_signed_in",
            SignInRefusalCode::ApprovalExpired => "approval_expired",
            SignInRefusalCode::ApprovalDenied => "approval_denied",
            SignInRefusalCode::DeviceLimit => "device_limit",
            SignInRefusalCode::MachineExists => "machine_exists",
            SignInRefusalCode::AccountsUnreachable => "accounts_unreachable",
            SignInRefusalCode::CredentialStoreLocked => "credential_store_locked",
            SignInRefusalCode::CredentialStoreUnavailable => "credential_store_unavailable",
            SignInRefusalCode::InternalError => "internal_error",
        }
    }
}

/// `SignInRefusal`: a code, this module's own words, and the next action. `details` carries the device list, the
/// reason or the status a caller renders; nothing here ever holds a credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInRefusal {
    pub code: SignInRefusalCode,
    pub message: &'static str,
    pub next_action: &'static str,
    pub details: Option<serde_json::Value>,
}

impl SignInRefusal {
    fn new(
        code: SignInRefusalCode,
        message: &'static str,
        next_action: &'static str,
        details: Option<serde_json::Value>,
    ) -> Self {
        Self {
            code,
            message,
            next_action,
            details,
        }
    }
}

impl Refusal for SignInRefusal {
    fn code(&self) -> &str {
        self.code.as_str()
    }
}

/// Why a sign-in stopped, as the layers below it report it: the `instanceof` chain of `signInRefusal(error, …)`.
#[derive(Debug, Clone)]
pub enum SignInCause {
    /// `MachineAlreadySignedIn`.
    MachineAlreadySignedIn,
    /// `KeychainLockedError`.
    KeychainLocked,
    /// `MachineCredentialUnreadable` or `CredentialStoreError`.
    CredentialStoreUnreadable,
    /// `AccountsUnreachable` or `RequestFailure`.
    AccountsUnreachable,
    /// `DeviceSignInRefused`, by its own code.
    DeviceRefused { code: String },
    /// `ApiRefusal`, before its code and status are read.
    Api(ApiRefusal),
    /// Anything else; `name` is the error's own name or type, never its text.
    Other { name: String },
}

/// The caller's own `onUserCode` failed (#14523): named as that, with the error's name only, never its text.
pub fn callback_refusal(name: &str) -> SignInRefusal {
    SignInRefusal::new(
        SignInRefusalCode::InternalError,
        "the onUserCode callback failed",
        "fix the callback, then sign in again",
        Some(serde_json::json!({ "reason": "on_user_code_failed", "name": name })),
    )
}

fn devices(limit_devices: Option<&[ListedDevice]>) -> serde_json::Value {
    let rows: Vec<serde_json::Value> = limit_devices
        .unwrap_or_default()
        .iter()
        .map(|device| serde_json::json!({ "id": device.id, "name": device.name }))
        .collect();
    serde_json::Value::Array(rows)
}

fn machine_details(machine: &MachineDevice) -> serde_json::Map<String, serde_json::Value> {
    let mut details = serde_json::Map::new();
    if let Some(device_id) = &machine.device_id {
        details.insert("deviceId".to_string(), serde_json::json!(device_id));
    }
    if let Some(device_name) = &machine.device_name {
        details.insert("deviceName".to_string(), serde_json::json!(device_name));
    }
    details
}

pub fn sign_in_refusal(
    cause: &SignInCause,
    limit_devices: Option<&[ListedDevice]>,
) -> SignInRefusal {
    match cause {
        SignInCause::MachineAlreadySignedIn => SignInRefusal::new(
            SignInRefusalCode::AlreadySignedIn,
            "this machine already has an OmO sign-in",
            "use the existing sign-in",
            None,
        ),
        SignInCause::KeychainLocked => SignInRefusal::new(
            SignInRefusalCode::CredentialStoreLocked,
            "the credential store is locked",
            "unlock it, then sign in again",
            None,
        ),
        SignInCause::CredentialStoreUnreadable => SignInRefusal::new(
            SignInRefusalCode::CredentialStoreUnavailable,
            "the credential store could not be read or written",
            "make the system keychain available, then sign in again",
            None,
        ),
        SignInCause::AccountsUnreachable => SignInRefusal::new(
            SignInRefusalCode::AccountsUnreachable,
            "OmO accounts could not be reached",
            "check the connection, then retry",
            None,
        ),
        SignInCause::DeviceRefused { code } => match code.as_str() {
            "approval_denied" => SignInRefusal::new(
                SignInRefusalCode::ApprovalDenied,
                "the sign-in was denied",
                "start a new sign-in if that was a mistake",
                None,
            ),
            "approval_expired" => SignInRefusal::new(
                SignInRefusalCode::ApprovalExpired,
                "the code expired before it was approved",
                "start a new sign-in",
                None,
            ),
            "device_limit" => SignInRefusal::new(
                SignInRefusalCode::DeviceLimit,
                "the account has reached its device limit",
                "remove a device the account no longer uses, then sign in again",
                Some(serde_json::json!({ "devices": devices(limit_devices) })),
            ),
            "replace_unsupported" | "replace_mismatch" => SignInRefusal::new(
                SignInRefusalCode::MachineExists,
                "this machine's earlier device was not replaced",
                "start a new sign-in and approve replacing this machine's earlier device",
                Some(serde_json::json!({ "reason": code })),
            ),
            _ => SignInRefusal::new(
                SignInRefusalCode::InternalError,
                "the sign-in failed",
                "retry; report it if it repeats",
                Some(serde_json::json!({ "name": "DeviceSignInRefused" })),
            ),
        },
        SignInCause::Api(refusal) if refusal.code == RefusalCode::parse("machine_exists") => {
            SignInRefusal::new(
                SignInRefusalCode::MachineExists,
                "this machine already has a device on the account",
                "sign in again with replace, or remove that device first",
                Some(serde_json::Value::Object(machine_details(
                    &refusal.machine_device(),
                ))),
            )
        }
        SignInCause::Api(refusal) if refusal.status == 429 || refusal.status >= 500 => {
            SignInRefusal::new(
                SignInRefusalCode::AccountsUnreachable,
                "OmO accounts are not answering",
                "retry in a few minutes",
                Some(serde_json::json!({ "status": refusal.status })),
            )
        }
        SignInCause::Api(_) => SignInRefusal::new(
            SignInRefusalCode::InternalError,
            "the sign-in failed",
            "retry; report it if it repeats",
            Some(serde_json::json!({ "name": "ApiRefusal" })),
        ),
        SignInCause::Other { name } => SignInRefusal::new(
            SignInRefusalCode::InternalError,
            "the sign-in failed",
            "retry; report it if it repeats",
            Some(serde_json::json!({ "name": name })),
        ),
    }
}
