//! omo packages/account-core/src/keychain-helper/runtime-capabilities.ts: what a built omo runtime
//! declares about itself (RULING-74), in a file beside the runtime binary.

use std::path::Path;

/// The file the release build writes next to every runtime it produces.
pub const RUNTIME_CAPABILITIES_FILE: &str = "omo-runtime-capabilities.json";

/// `keychainHandoff 1`: honours `OMO_KEYCHAIN_HANDOFF` (never shows a keychain dialog) and migrates
/// through its helper.
pub const RUNTIME_KEYCHAIN_HANDOFF_LEVEL: u32 = 1;

/// "{\"keychainHandoff\":1}\n", the file's contents.
#[must_use]
pub fn runtime_capabilities_text() -> String {
    format!("{{\"keychainHandoff\":{RUNTIME_KEYCHAIN_HANDOFF_LEVEL}}}\n")
}

/// True only when the file beside `runtime` parses and declares keychain hand-off support at level 1
/// or above.
#[must_use]
pub fn runtime_declares_keychain_handoff(runtime: &Path) -> bool {
    let Some(directory) = runtime.parent() else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(directory.join(RUNTIME_CAPABILITIES_FILE)) else {
        return false;
    };
    declares_keychain_handoff(&text)
}

/// The same answer for the file's text: strict on the field it reads, a passthrough on the rest.
#[must_use]
pub fn declares_keychain_handoff(text: &str) -> bool {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text) else {
        return false;
    };
    let Some(level) = parsed.get("keychainHandoff") else {
        return false;
    };
    level
        .as_f64()
        .filter(|_| level.as_f64().is_some_and(|value| value.fract() == 0.0))
        .is_some_and(|value| value >= f64::from(RUNTIME_KEYCHAIN_HANDOFF_LEVEL))
}
