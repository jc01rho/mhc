//! omo `packages/account-core`: account sign-in, device registration, and credential
//! storage (SUL-1.0).
//!
//! Slices of the v5.1.99 track port `device-name.ts`, `terminal-text.ts`,
//! `credential-owner.ts`, `accounts-gate.ts`, `calls/outcome.ts`, and the `protocol.ts`
//! error/platform types; the remaining modules are open scope in
//! `docs/omo-sync/v5.1.99/open-scope.md`.

pub mod account_home;
pub mod accounts_gate;
pub mod calls;
pub mod credential_lock;
pub mod credential_owner;
pub mod device_name;
pub mod listed_device;
pub mod live_device;
pub mod machine_digest;
pub mod protocol;
pub mod protocol_v2;
pub mod recovery_clock;
pub mod refresh_attempt;
pub mod signed_out_marker;
pub mod terminal_text;

pub use accounts_gate::{
    Hint, SERVICE_ACCOUNTS_OPEN, SignInRoute, default_sign_in_route, service_accounts_open,
    sign_in_hint, sign_in_route,
};
pub use credential_owner::CredentialOwner;
pub use device_name::{UNNAMED, device_name, device_platform, is_generated_device_name};
pub use listed_device::{ListedDevice, live_devices};
pub use live_device::LiveDevice;
pub use protocol::{
    ApiRefusal, Credentials, DeviceCode, DeviceRef, DeviceTokenGrant, Grant, Limit, MachineDevice,
    Platform, RefusalCode, RefusalContext, RefusalGuidance, ReplaceMismatch, RequestFailure,
    ServiceRefusal, SignInError, Token, WireRefusal, current_service_device, json_request,
    refusal_guidance, refusal_message, service_origin, service_refusal,
};
pub use terminal_text::terminal_text;
