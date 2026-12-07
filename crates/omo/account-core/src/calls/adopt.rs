//! omo `packages/account-core/src/calls/adopt.ts`: `account.adopt` — a sign-in another process of ours hands over,
//! read once from a handle the caller opened, never from an argument or the environment. Another device already
//! signed in is a conflict unless replace; a stored credential of the same device with a later expiry is kept. The
//! answer names the device and the storage; the credential is never part of it.

use crate::protocol::{Credentials, DeviceRef};

use super::audit::{AuditLog, Audited, CallFailure, Capability, audited};
use super::outcome::{CallOutcome, Refusal};
use super::store::Storage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdoptRefusal {
    InvalidCredential,
    Conflict(DeviceRef),
}

impl AdoptRefusal {
    pub fn device(&self) -> Option<&DeviceRef> {
        match self {
            AdoptRefusal::InvalidCredential => None,
            AdoptRefusal::Conflict(device) => Some(device),
        }
    }
}

impl Refusal for AdoptRefusal {
    fn code(&self) -> &str {
        match self {
            AdoptRefusal::InvalidCredential => "invalid_credential",
            AdoptRefusal::Conflict(_) => "conflict",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adopted {
    pub device: DeviceRef,
    pub storage: Storage,
}

/// What `session.update`'s action answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionUpdate {
    Conflict(DeviceRef),
    Adopted(Credentials),
}

/// The part of `Session` `account.adopt` reaches: `Pick<Session, "update" | "discard" | "clearSignedOutMarker">`.
pub trait AdoptSession {
    /// `update(action, {replaceInvalid})`: runs the action under the store's own lock, the action seeing the current
    /// credential (`None` when nobody is signed in).
    fn update(
        &self,
        replace_invalid: bool,
        action: &mut dyn FnMut(Option<&Credentials>) -> Result<SessionUpdate, CallFailure>,
    ) -> Result<SessionUpdate, CallFailure>;

    /// `discard(current, cause)`: drops the keys before the store write replaces them.
    fn discard(&self, current: &Credentials, cause: &str) -> Result<(), CallFailure>;

    fn clear_signed_out_marker(&self) -> Result<(), CallFailure>;
}

/// The device service's own hand-over (`DeviceServiceHandoff.adopt`).
pub trait AdoptDeviceService {
    fn adopt(&self, credentials: &Credentials) -> Result<(), CallFailure>;
}

pub struct AdoptDependencies<'a> {
    /// Reads the handed-over credential's text, once.
    pub read: &'a dyn Fn() -> Result<String, CallFailure>,
    pub session: &'a dyn AdoptSession,
    pub write: &'a dyn Fn(&Credentials) -> Result<(), CallFailure>,
    pub storage: &'a dyn Fn() -> Storage,
    pub device_service: Option<&'a dyn AdoptDeviceService>,
    pub custody: Option<&'a dyn AuditLog>,
}

fn device_of(value: &Credentials) -> DeviceRef {
    value.grant.device.clone()
}

/// A local recovery marker is this device's own state, never input to a fresh adoption.
fn parse_credential(text: &str) -> Option<Credentials> {
    let mut parsed: Credentials = serde_json::from_str(text).ok()?;
    parsed.validate().ok()?;
    parsed.refresh_state = None;
    parsed.refresh_attempt = None;
    Some(parsed)
}

fn keeps_current(current: &Credentials, incoming: &Credentials) -> bool {
    current.grant.device.id == incoming.grant.device.id
        && current.refresh_state.as_deref() != Some("uncertain")
        && expires_later(
            &current.grant.token.access_token_expires_at,
            &incoming.grant.token.access_token_expires_at,
        )
}

fn expires_later(current: &str, incoming: &str) -> bool {
    let parse = |value: &str| {
        chrono::DateTime::parse_from_rfc3339(value)
            .ok()
            .map(|at| at.timestamp_millis())
    };
    match (parse(current), parse(incoming)) {
        (Some(current), Some(incoming)) => current > incoming,
        _ => false,
    }
}

fn adopt(
    deps: &AdoptDependencies<'_>,
    incoming: &Credentials,
    replace: bool,
) -> Result<CallOutcome<Adopted, AdoptRefusal>, CallFailure> {
    let mut updated = |current: Option<&Credentials>| -> Result<SessionUpdate, CallFailure> {
        if let Some(current) = current {
            if current.grant.device.id != incoming.grant.device.id {
                if !replace {
                    return Ok(SessionUpdate::Conflict(device_of(current)));
                }
                deps.session.discard(current, "replaced")?;
            }
            if keeps_current(current, incoming) {
                deps.session.clear_signed_out_marker()?;
                return Ok(SessionUpdate::Adopted(current.clone()));
            }
        }
        (deps.write)(incoming)?;
        deps.session.clear_signed_out_marker()?;
        Ok(SessionUpdate::Adopted(incoming.clone()))
    };
    let result = deps.session.update(replace, &mut updated)?;
    match result {
        SessionUpdate::Conflict(device) => {
            Ok(CallOutcome::refused_with(AdoptRefusal::Conflict(device)))
        }
        SessionUpdate::Adopted(adopted) => {
            if let Some(service) = deps.device_service {
                service.adopt(&adopted)?;
            }
            Ok(CallOutcome::ok(Adopted {
                device: device_of(&adopted),
                storage: (deps.storage)(),
            }))
        }
    }
}

pub fn account_adopt(
    deps: &AdoptDependencies<'_>,
    replace: bool,
) -> Result<CallOutcome<Audited<Adopted>, AdoptRefusal>, CallFailure> {
    // A handle that cannot be read is the caller's input, refused like one that holds no credential.
    let incoming = (deps.read)().ok().and_then(|text| parse_credential(&text));
    // Input that is not a credential is refused at the core's own boundary: one terminal record, nothing touched.
    let Some(incoming) = incoming else {
        if let Some(custody) = deps.custody {
            custody.refused(Capability::Adopt, "invalid_credential");
        }
        return Ok(CallOutcome::refused_with(AdoptRefusal::InvalidCredential));
    };
    audited(
        deps.custody,
        Capability::Adopt,
        || adopt(deps, &incoming, replace),
        None,
    )
}
