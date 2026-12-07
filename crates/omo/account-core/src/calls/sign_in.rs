//! omo `packages/account-core/src/calls/sign-in.ts`: `account.signIn` — the device-code sign-in and the browser sign-in
//! as one call, run in this process. The codes a person approves go to `on_user_code` and nowhere else.
//!
//! The login flow itself (`beginLogin`, `signInByRoute`, the credential store write) belongs to the login-flow and
//! session slices; this call reaches it through [`SignInFlow`], the way the TS call reaches `deps.session`.

use std::cell::RefCell;

use crate::browser::{open_sign_in_browser, system_browser_exec};
use crate::device_name::{device_platform, machine_device_name};
use crate::listed_device::ListedDevice;
use crate::machine_digest::advertises_machine_identity;
use crate::protocol::{DeviceRef, MachineDevice, Platform};

use super::audit::{AuditLog, AuditOutcome, Audited, CallFailure, Capability, audited};
use super::outcome::{CallOutcome, Refusal};
use super::sign_in_refusal::{
    SignInCause, SignInRefusal, SignInRefusalCode, callback_refusal, sign_in_refusal,
};

/// The OmO sign-in page. `accounts.omo.dev` is the identity provider's own account portal (#9965).
pub const DEFAULT_ACCOUNTS_ORIGIN: &str = "https://signin.omo.dev";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInMethod {
    DeviceCode,
    Browser,
}

/// What the device-service setup after a fresh sign-in did, or `NotRun` when the caller supplied no setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceServiceOutcome {
    On,
    KeptOff,
    NotOn,
    Background,
    NotRun,
}

impl DeviceServiceOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            DeviceServiceOutcome::On => "on",
            DeviceServiceOutcome::KeptOff => "kept_off",
            DeviceServiceOutcome::NotOn => "not_on",
            DeviceServiceOutcome::Background => "background",
            DeviceServiceOutcome::NotRun => "not_run",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIn {
    pub api: String,
    pub device: DeviceRef,
    pub replaced_device_id: Option<String>,
    pub device_service: DeviceServiceOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInFailure {
    Refused(SignInRefusal),
    AccountsClosed,
    Cancelled,
}

impl Refusal for SignInFailure {
    fn code(&self) -> &str {
        match self {
            SignInFailure::Refused(refusal) => refusal.code.as_str(),
            SignInFailure::AccountsClosed => "accounts_closed",
            SignInFailure::Cancelled => "cancelled",
        }
    }
}

/// Everything the flow needs to run the sign-in, as `signInByRoute` is given it.
pub struct SignInRun<'a, Code> {
    /// Try the browser route first (the browser method without `--no-browser`).
    pub browser: bool,
    pub accounts: String,
    pub name: String,
    pub platform: Platform,
    pub machine_digest: Option<String>,
    /// Opens the sign-in page; answers whether a page opened.
    pub open_url: &'a dyn Fn(&str) -> bool,
    /// Picks a device to remove at the device limit: its id, or `None` to remove none.
    pub choose_device: &'a dyn Fn(&[ListedDevice]) -> Option<String>,
    /// Whether to replace this machine's earlier device when the service names one.
    pub replace_device: &'a dyn Fn(&MachineDevice) -> bool,
    /// Receives the code a person approves.
    pub show: &'a mut dyn FnMut(&Code),
}

/// `deps.session` as the sign-in reaches it, with `store.read` for what it stored.
pub trait SignInFlow {
    type Code;

    /// `beginLogin`: the service's health probe answer.
    fn begin(&self) -> Result<serde_json::Value, SignInCause>;

    /// `signInByRoute`: answers the earlier device the service signed out when this one replaced it.
    fn sign_in(&self, run: SignInRun<'_, Self::Code>) -> Result<Option<String>, SignInCause>;

    /// `store.read`: the device now stored, or `None` when nothing was stored.
    fn stored_device(&self) -> Result<Option<DeviceRef>, CallFailure>;
}

pub type SetUpDeviceService<'a> =
    &'a dyn Fn(Option<&dyn Fn() -> bool>) -> Result<DeviceServiceOutcome, CallFailure>;

pub struct SignInDependencies<'a, F: SignInFlow> {
    pub api: &'a str,
    pub flow: &'a F,
    /// Whether OmO accounts are open; while closed only the device-code method is admitted.
    pub accounts_open: bool,
    /// The device-service setup a fresh sign-in runs (launcher code); absent, it is not run and the answer says so.
    pub set_up_device_service: Option<SetUpDeviceService<'a>>,
    pub machine_digest: Option<&'a dyn Fn() -> Option<String>>,
    /// The custody log (security design 8.2); the sign-in never waits on it.
    pub custody: Option<&'a dyn AuditLog>,
}

pub struct SignInRequest<'a, Code> {
    pub method: SignInMethod,
    /// `false` is `--no-browser`: the browser method falls back to the device code without opening a page.
    pub open_browser: Option<bool>,
    pub accounts: Option<String>,
    pub device_name: Option<String>,
    /// Receives the code a person approves, and the call's signal. An `Err` names the callback's failure by its
    /// error name only, never its text.
    pub on_user_code: &'a dyn Fn(&Code, Option<&dyn Fn() -> bool>) -> Result<(), String>,
    /// Opens the sign-in page; absent, the system browser. Answers whether a page opened.
    pub on_open_url: Option<&'a dyn Fn(&str) -> bool>,
    /// Called once the service answered its health probe, before any code is minted or page opened.
    pub on_started: Option<&'a dyn Fn()>,
    /// Picks a device to remove at the device limit; absent, none is removed and the list comes back with the refusal.
    pub choose_device: Option<&'a dyn Fn(&[ListedDevice]) -> Option<String>>,
    /// Whether to replace this machine's earlier device when the service names one; absent, it is not replaced.
    pub replace_device: Option<&'a dyn Fn(&MachineDevice) -> bool>,
    /// Cancels the sign-in. Before the commit point (the request that turns the approval into a granted device
    /// together with the store write after it) the call answers `cancelled`: nothing is stored and no device was
    /// granted. At or after it, this machine is signed in and the call answers signed in.
    pub signal: Option<&'a dyn Fn() -> bool>,
}

fn default_open_url(url: &str) -> bool {
    let platform = if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(windows) {
        "win32"
    } else {
        "linux"
    };
    open_sign_in_browser(url, &system_browser_exec, platform, &|key| {
        std::env::var(key).ok()
    })
}

pub fn account_sign_in<F: SignInFlow>(
    deps: &SignInDependencies<'_, F>,
    request: &SignInRequest<'_, F::Code>,
) -> Result<CallOutcome<Audited<SignedIn>, SignInFailure>, CallFailure> {
    let cancelled_after_setup = |value: &SignedIn| {
        if request.signal.is_some_and(|signal| signal())
            && value.device_service == DeviceServiceOutcome::NotOn
        {
            (AuditOutcome::Partial, Some("setup_cancelled".to_string()))
        } else {
            (AuditOutcome::Ok, None)
        }
    };
    audited(
        deps.custody,
        Capability::SignIn,
        || sign_in(deps, request),
        Some(&cancelled_after_setup),
    )
}

fn sign_in<F: SignInFlow>(
    deps: &SignInDependencies<'_, F>,
    request: &SignInRequest<'_, F::Code>,
) -> Result<CallOutcome<SignedIn, SignInFailure>, CallFailure> {
    if !deps.accounts_open && request.method != SignInMethod::DeviceCode {
        return Ok(CallOutcome::refused_with(SignInFailure::AccountsClosed));
    }
    let cancelled = || request.signal.is_some_and(|signal| signal());
    if cancelled() {
        return Ok(CallOutcome::refused_with(SignInFailure::Cancelled));
    }
    let limit_devices: RefCell<Option<Vec<ListedDevice>>> = RefCell::new(None);
    let callback_failure: RefCell<Option<String>> = RefCell::new(None);
    let replaced = run_flow(deps, request, &limit_devices, &callback_failure);
    let replaced_device_id = match replaced {
        Ok(replaced) => replaced,
        Err(cause) => {
            if cancelled() && matches!(deps.flow.stored_device(), Ok(None) | Err(_)) {
                return Ok(CallOutcome::refused_with(SignInFailure::Cancelled));
            }
            if let Some(name) = callback_failure.borrow().as_deref() {
                return Ok(refused(callback_refusal(name)));
            }
            let devices = limit_devices.borrow();
            return Ok(refused(sign_in_refusal(&cause, devices.as_deref())));
        }
    };
    let Some(device) = deps.flow.stored_device()? else {
        return Ok(refused(SignInRefusal {
            code: SignInRefusalCode::InternalError,
            message: "the approved sign-in was not stored",
            next_action: "sign in again",
            details: None,
        }));
    };
    let device_service = match deps.set_up_device_service {
        None => DeviceServiceOutcome::NotRun,
        Some(_) if cancelled() => DeviceServiceOutcome::NotOn,
        Some(set_up) => set_up(request.signal).unwrap_or(DeviceServiceOutcome::NotOn),
    };
    Ok(CallOutcome::ok(SignedIn {
        api: deps.api.to_string(),
        device,
        replaced_device_id,
        device_service,
    }))
}

fn refused(refusal: SignInRefusal) -> CallOutcome<SignedIn, SignInFailure> {
    CallOutcome::refused_with(SignInFailure::Refused(refusal))
}

fn run_flow<F: SignInFlow>(
    deps: &SignInDependencies<'_, F>,
    request: &SignInRequest<'_, F::Code>,
    limit_devices: &RefCell<Option<Vec<ListedDevice>>>,
    callback_failure: &RefCell<Option<String>>,
) -> Result<Option<String>, SignInCause> {
    let health = deps.flow.begin()?;
    let machine_digest = if advertises_machine_identity(&health) {
        deps.machine_digest.and_then(|read| read())
    } else {
        None
    };
    if let Some(started) = request.on_started {
        started();
    }
    let name = request
        .device_name
        .clone()
        .unwrap_or_else(machine_device_name);
    let platform = device_platform().map_err(|error| SignInCause::Other {
        name: error.message,
    })?;
    let remember_devices = |devices: &[ListedDevice]| -> Option<String> {
        *limit_devices.borrow_mut() = Some(devices.to_vec());
        None
    };
    let choose_device: &dyn Fn(&[ListedDevice]) -> Option<String> = match request.choose_device {
        Some(choose) => choose,
        None => &remember_devices,
    };
    let no_replacement = |_: &MachineDevice| false;
    let replace_device: &dyn Fn(&MachineDevice) -> bool = match request.replace_device {
        Some(replace) => replace,
        None => &no_replacement,
    };
    let open_url: &dyn Fn(&str) -> bool = match request.on_open_url {
        Some(open) => open,
        None => &default_open_url,
    };
    let mut show = |code: &F::Code| {
        if let Err(name) = (request.on_user_code)(code, request.signal) {
            *callback_failure.borrow_mut() = Some(name);
        }
    };
    deps.flow.sign_in(SignInRun {
        browser: request.method == SignInMethod::Browser && request.open_browser != Some(false),
        accounts: request
            .accounts
            .clone()
            .unwrap_or_else(|| DEFAULT_ACCOUNTS_ORIGIN.to_string()),
        name,
        platform,
        machine_digest,
        open_url,
        choose_device,
        replace_device,
        show: &mut show,
    })
}
