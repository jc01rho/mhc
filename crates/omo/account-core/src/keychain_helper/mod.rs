//! omo `packages/account-core/src/keychain-helper`: the pieces every store call of the macOS keychain
//! path shares before the store itself (#11262 design 1-3.6).
//!
//! This layer carries the helper protocol, the signed-copy checks, the pinned copy, the process
//! state, the approval cache and the retirement records. The store, the creator hand-off and the
//! dedicated-keychain switch build on it in later slices.

pub mod access;
pub mod approval_cache;
pub mod client;
pub mod location;
pub mod owner_marker;
pub mod pin;
pub mod process_state;
pub mod prompt_lock;
pub mod runtime_capabilities;
pub mod secrets_gate;
pub mod signature;
pub mod test_preload;
