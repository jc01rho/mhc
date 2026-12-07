//! omo `packages/account-core/src/keychain-helper`: the signed keychain helper every store call
//! of the macOS keychain path goes through (#11262 design 1-3.6).
//!
//! The helper is a separate, Developer-ID-signed binary the store resolves, pins, verifies and then
//! spawns once per call. Ported file-for-file and module-for-module:

pub mod access;
pub mod approval_cache;
pub mod client;
pub mod creator_handoff;
pub mod darwin_backend;
pub mod darwin_read;
pub mod darwin_store;
pub mod dedicated_store;
pub mod dedicated_switch;
pub mod location;
pub mod migration;
pub mod owner_marker;
pub mod pin;
pub mod process_state;
pub mod prompt_lock;
pub mod recovery;
pub mod runtime_capabilities;
pub mod secrets_gate;
pub mod signature;
pub mod store_binding;
pub mod test_preload;
