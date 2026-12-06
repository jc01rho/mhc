//! omo `packages/account-core`: account sign-in, device registration, and credential
//! storage (SUL-1.0).
//!
//! The ported modules and their status are listed in `parity.d/`; the remaining modules are
//! open scope in `docs/omo-sync/v5.1.99/open-scope.md`.

pub mod accounts_gate;
pub mod bounded_command;
pub mod calls;
pub mod credential_owner;
pub mod device_name;
pub mod protocol;
pub mod recovery_clock;
pub mod terminal_text;

pub use accounts_gate::{
    Hint, SERVICE_ACCOUNTS_OPEN, SignInRoute, default_sign_in_route, service_accounts_open,
    sign_in_hint, sign_in_route,
};
pub use credential_owner::CredentialOwner;
pub use device_name::{UNNAMED, device_name, device_platform, is_generated_device_name};
pub use protocol::{
    ApiRefusal, Credentials, DeviceCode, DeviceRef, DeviceTokenGrant, Grant, Limit, MachineDevice,
    Platform, RefusalCode, RefusalContext, RefusalGuidance, ReplaceMismatch, RequestFailure,
    ServiceRefusal, SignInError, Token, WireRefusal, current_service_device, json_request,
    refusal_guidance, refusal_message, service_origin, service_refusal,
};
pub use terminal_text::terminal_text;
