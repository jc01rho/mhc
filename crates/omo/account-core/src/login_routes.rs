//! omo `packages/account-core/src/login-routes.ts`: `omo login`'s two routes. The browser sign-in when one is given,
//! else (or when no browser opens) the device code.

use crate::device_flow::{DeviceLoginOptions, DeviceLoginResult, login_device};
use crate::login_session::{LoginError, LoginSession, MACHINE_EXISTS};
use crate::loopback::{BrowserUnavailable, LoopbackOptions, login_loopback};
use crate::protocol::ApiRefusal;

pub struct SignInRoutes {
    pub loopback: Option<LoopbackOptions>,
    pub device: DeviceLoginOptions,
}

/// #14032: a browser sign-in refused with `machine_exists` gets the same replace decision as the device code, and an
/// accepted replacement continues as a device-code replace sign-in, since only that request carries `replace`.
pub async fn sign_in_by_route<S: LoginSession>(
    session: &S,
    routes: &SignInRoutes,
) -> Result<DeviceLoginResult, LoginError> {
    if let Some(loopback) = &routes.loopback {
        let error = match login_loopback(session, loopback).await {
            Ok(()) => return Ok(DeviceLoginResult::default()),
            Err(error) => error,
        };
        let existing = error
            .downcast_ref::<ApiRefusal>()
            .filter(|refusal| refusal.code.as_str() == MACHINE_EXISTS)
            .map(ApiRefusal::machine_device);
        if let Some(existing) = existing {
            let Some(replace) = &routes.device.replace_device else {
                return Err(error);
            };
            if !replace(&existing).await? {
                return Err(error);
            }
            let device = DeviceLoginOptions {
                replacing: Some(existing),
                ..routes.device.clone()
            };
            return login_device(session, &device).await;
        }
        if error.downcast_ref::<BrowserUnavailable>().is_none() {
            return Err(error);
        }
    }
    login_device(session, &routes.device).await
}
