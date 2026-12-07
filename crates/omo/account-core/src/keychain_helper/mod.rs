//! omo `packages/account-core/src/keychain-helper`.

pub mod access;
pub mod location;
pub mod pin;
pub mod runtime_capabilities;
pub mod signature;
pub mod test_preload;

pub use access::{
    HelperAccess, HelperAccessOptions, HelperHandle, PinFn, SharedVerifier, process_verifier,
    resolve_helper_access,
};
pub use location::{HelperLocation, bundle_candidates, locate_helper, machine_candidates};
pub use pin::{PinResult, pin_verified_copy, sweep_dead_pin_dirs};
pub use runtime_capabilities::{
    RUNTIME_CAPABILITIES_FILE, RUNTIME_CAPABILITIES_TEXT, runtime_declares_keychain_handoff,
};
pub use signature::{
    KEYCHAIN_HELPER_REQUIREMENT, SignatureChecker, SignatureVerdict, Verifier,
    process_signature_checker,
};
pub use test_preload::{TEST_RUN_MARK, current_test_run, guard_helper_under_test, under_test_run};
