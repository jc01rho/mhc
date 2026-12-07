//! omo `packages/account-core/src/calls/forget.ts`: `account.forget` — this device forgets its own sign-in, never
//! another device's (that is `devices.revoke`). With a device id the check and the clear run under the session's own
//! lock, so a sign-in that replaced the named one in between is never cleared.

use crate::protocol::{Credentials, DeviceRef};

use super::audit::{AuditLog, Audited, CallFailure, Capability, audited};
use super::outcome::{CallOutcome, Refusal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForgetRefusal {
    EmptyDevice,
    OtherDevice(DeviceRef),
    /// The stored credential does not parse; the message is the credential store's own words, which name the
    /// recovery.
    UnreadableCredential(String),
}

impl Refusal for ForgetRefusal {
    fn code(&self) -> &str {
        match self {
            ForgetRefusal::EmptyDevice => "empty_device",
            ForgetRefusal::OtherDevice(_) => "other_device",
            ForgetRefusal::UnreadableCredential(_) => "unreadable_credential",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forgotten {
    pub forgotten: bool,
}

/// The part of `Session` `account.forget` reaches: `Pick<Session, "forget" | "update" | "discard">`.
pub trait ForgetSession {
    fn forget(&self) -> Result<(), CallFailure>;

    /// `update(action)`: runs the action under the store's own lock; the action answers the other device that
    /// stays signed in, or `None` once this device's sign-in is cleared.
    fn update(
        &self,
        action: &mut dyn FnMut(Option<&Credentials>) -> Result<Option<DeviceRef>, CallFailure>,
    ) -> Result<Option<DeviceRef>, CallFailure>;

    fn discard(&self, current: &Credentials, cause: &str) -> Result<(), CallFailure>;
}

pub trait ForgetDeviceService {
    fn forget(&self) -> Result<(), CallFailure>;
}

pub struct ForgetDependencies<'a> {
    pub session: &'a dyn ForgetSession,
    pub clear_store: &'a dyn Fn() -> Result<(), CallFailure>,
    pub device_service: Option<&'a dyn ForgetDeviceService>,
    pub custody: Option<&'a dyn AuditLog>,
}

fn forget(
    deps: &ForgetDependencies<'_>,
    device: Option<&str>,
) -> Result<CallOutcome<Forgotten, ForgetRefusal>, CallFailure> {
    let Some(device) = device else {
        deps.session.forget()?;
        return Ok(CallOutcome::ok(Forgotten { forgotten: true }));
    };
    let mut action = |current: Option<&Credentials>| -> Result<Option<DeviceRef>, CallFailure> {
        match current {
            Some(current) if current.grant.device.id != device => {
                Ok(Some(current.grant.device.clone()))
            }
            Some(current) => {
                deps.session.discard(current, "forget")?;
                (deps.clear_store)()?;
                Ok(None)
            }
            None => {
                (deps.clear_store)()?;
                Ok(None)
            }
        }
    };
    let other = match deps.session.update(&mut action) {
        Ok(other) => other,
        Err(CallFailure::InvalidCredentialState(message)) => {
            return Ok(CallOutcome::refused_with(
                ForgetRefusal::UnreadableCredential(message),
            ));
        }
        Err(error) => return Err(error),
    };
    if let Some(other) = other {
        return Ok(CallOutcome::refused_with(ForgetRefusal::OtherDevice(other)));
    }
    if let Some(service) = deps.device_service {
        service.forget()?;
    }
    Ok(CallOutcome::ok(Forgotten { forgotten: true }))
}

pub fn account_forget(
    deps: &ForgetDependencies<'_>,
    device: Option<&str>,
) -> Result<CallOutcome<Audited<Forgotten>, ForgetRefusal>, CallFailure> {
    // An empty argument is a boundary refusal: one terminal record, no operation, no target.
    if device == Some("") {
        if let Some(custody) = deps.custody {
            custody.refused(Capability::Forget, "empty_device");
        }
        return Ok(CallOutcome::refused_with(ForgetRefusal::EmptyDevice));
    }
    audited(
        deps.custody,
        Capability::Forget,
        || forget(deps, device),
        None,
    )
}
