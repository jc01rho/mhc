//! omo `packages/account-core`: account sign-in, device registration, and credential
//! storage (SUL-1.0).
//!
//! First slice of the v5.1.99 track ports `device-name.ts` plus the `protocol.ts` error and
//! platform types; the remaining modules are open scope in `docs/omo-sync/v5.1.99/open-scope.md`.

pub mod device_name;
pub mod protocol;

pub use device_name::{UNNAMED, device_name, device_platform, is_generated_device_name};
pub use protocol::{Platform, SignInError};
