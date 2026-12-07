//! omo `packages/account-core/src/keychain-helper`: the layer under the macOS keychain store
//! (#11262 design 1-3.6).
//!
//! This layer adds the store's reading, writing and retirement steps to the shared half: the Darwin
//! read and store, the migration of retired copies, the recovery plan, and the dedicated store's
//! refusal wording. The backend, the store binding, the dedicated switch and the creator hand-off
//! arrive in the last slice.

pub mod access;
pub mod approval_cache;
pub mod client;
pub mod darwin_read;
pub mod darwin_store;
pub mod dedicated_store;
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
pub mod test_preload;
