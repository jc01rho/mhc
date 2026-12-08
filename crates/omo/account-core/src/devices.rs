//! omo `packages/account-core/src/devices.ts` (HTTP half): `listLiveDevices`, `isDeviceRevoked`,
//! `revokeDevice` and `renameDevice`, over the listed row and `live` mapping in `listed_device.rs`.

use std::fmt;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::listed_device::{ListedDevice, live_devices};
use crate::live_device::LiveDevice;
use crate::service_session::{Method, ServiceRequest, ServiceSession, encode_uri_component};

#[derive(Deserialize)]
struct Listed {
    devices: Vec<ListedDevice>,
}

/// A device call's failure: the session's own error, or a body that is not the device list
/// (`listedSchema.parse` throws). The body is never echoed: rows can carry names and principals.
#[derive(Debug)]
pub enum DevicesError<E> {
    Session(E),
    InvalidList,
}

impl<E: fmt::Display> fmt::Display for DevicesError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(error) => fmt::Display::fmt(error, f),
            Self::InvalidList => {
                f.write_str("The account's device list was not in the expected shape.")
            }
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for DevicesError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Session(error) => Some(error),
            Self::InvalidList => None,
        }
    }
}

fn parse_listed<E>(body: Value) -> Result<Vec<ListedDevice>, DevicesError<E>> {
    let listed: Listed = serde_json::from_value(body).map_err(|_| DevicesError::InvalidList)?;
    if listed
        .devices
        .iter()
        .any(|device| device.validate().is_err())
    {
        return Err(DevicesError::InvalidList);
    }
    Ok(listed.devices)
}

fn read_listed<S: ServiceSession>(
    session: &S,
    signal: Option<&dyn Fn() -> bool>,
) -> Result<Vec<ListedDevice>, DevicesError<S::Error>> {
    let access = session.access_token().map_err(DevicesError::Session)?;
    let body = session
        .request(
            "/v1/devices",
            ServiceRequest::new(Method::Get, &access).with_signal(signal),
        )
        .map_err(DevicesError::Session)?;
    parse_listed(body)
}

/// `listLiveDevices`: the account's devices as this sign-in lists them, revoked rows dropped. `signal`, when
/// given, ends the request.
pub fn list_live_devices<S: ServiceSession>(
    session: &S,
    signal: Option<&dyn Fn() -> bool>,
) -> Result<Vec<LiveDevice>, DevicesError<S::Error>> {
    read_listed(session, signal).map(live_devices)
}

/// `isDeviceRevoked`: whether the account lists this device id as revoked (the live list drops such rows).
pub fn is_device_revoked<S: ServiceSession>(
    session: &S,
    id: &str,
) -> Result<bool, DevicesError<S::Error>> {
    Ok(read_listed(session, None)?
        .iter()
        .any(|device| device.id == id && device.revoked_at.is_some()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevokeOutcome {
    Revoked(LiveDevice),
    NotFound,
    ThisDevice(LiveDevice),
    ConfirmationMismatch(LiveDevice),
    StillLive(LiveDevice),
}

/// `revokeDevice`'s target. `this_device_id` is the stored credential's device, so a service that omits or
/// misreports `current` never gets this device revoked; `listed` is a list the caller has just read.
#[derive(Debug, Clone, Copy)]
pub struct RevokeTarget<'a> {
    pub id: &'a str,
    pub this_device_id: Option<&'a str>,
    pub confirm_name: Option<&'a str>,
    pub listed: Option<&'a [LiveDevice]>,
}

/// `revokeDevice` (#13189): signs ANOTHER device of this account out. The refusals are decided on a fresh list
/// (or the caller's) before any request, and the revoke counts only once the account no longer lists it.
pub fn revoke_device<S: ServiceSession>(
    session: &S,
    target: &RevokeTarget<'_>,
) -> Result<RevokeOutcome, DevicesError<S::Error>> {
    let fresh;
    let listed = match target.listed {
        Some(listed) => listed,
        None => {
            fresh = list_live_devices(session, None)?;
            fresh.as_slice()
        }
    };
    let Some(device) = listed.iter().find(|listed| listed.id == target.id).cloned() else {
        return Ok(RevokeOutcome::NotFound);
    };
    if device.current || Some(device.id.as_str()) == target.this_device_id {
        return Ok(RevokeOutcome::ThisDevice(device));
    }
    if target.confirm_name.is_some_and(|name| name != device.name) {
        return Ok(RevokeOutcome::ConfirmationMismatch(device));
    }
    let access = session.access_token().map_err(DevicesError::Session)?;
    let path = format!("/v1/devices/{}", encode_uri_component(&device.id));
    if let Err(error) = session.request(&path, ServiceRequest::new(Method::Delete, &access)) {
        // Another caller revoked it between the list and the delete: the account answers 404 for a device it
        // no longer has.
        let gone = session
            .refusal_of(&error)
            .is_some_and(|refusal| refusal.code.is_some() && refusal.status == Some(404));
        if !gone {
            return Err(DevicesError::Session(error));
        }
    }
    let still_live = list_live_devices(session, None)?
        .iter()
        .any(|listed| listed.id == device.id);
    Ok(if still_live {
        RevokeOutcome::StillLive(device)
    } else {
        RevokeOutcome::Revoked(device)
    })
}

/// `renameDevice`: the device as the account lists it afterwards, `None` once the account no longer lists it;
/// the service answers 404 `not_found` for an id the account does not have.
pub fn rename_device<S: ServiceSession>(
    session: &S,
    id: &str,
    name: &str,
    signal: Option<&dyn Fn() -> bool>,
) -> Result<Option<LiveDevice>, DevicesError<S::Error>> {
    let access = session.access_token().map_err(DevicesError::Session)?;
    let path = format!("/v1/devices/{}", encode_uri_component(id));
    session
        .request(
            &path,
            ServiceRequest::new(Method::Patch, &access)
                .with_json(&json!({ "name": name }))
                .with_signal(signal),
        )
        .map_err(DevicesError::Session)?;
    Ok(list_live_devices(session, signal)?
        .into_iter()
        .find(|device| device.id == id))
}
