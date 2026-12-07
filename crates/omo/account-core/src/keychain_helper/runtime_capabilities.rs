//! omo `packages/account-core/src/keychain-helper/runtime-capabilities.ts`.

use std::path::Path;

pub const RUNTIME_CAPABILITIES_FILE: &str = "omo-runtime-capabilities.json";
pub const RUNTIME_CAPABILITIES_TEXT: &str = "{\"keychainHandoff\":1}\n";

pub fn runtime_declares_keychain_handoff(runtime: &Path) -> bool {
    let Some(directory) = runtime.parent() else {
        return false;
    };
    let Ok(contents) = std::fs::read(directory.join(RUNTIME_CAPABILITIES_FILE)) else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&contents) else {
        return false;
    };
    value
        .get("keychainHandoff")
        .and_then(serde_json::Value::as_f64)
        .is_some_and(|level| {
            (1.0..=9_007_199_254_740_991.0).contains(&level) && level.fract() == 0.0
        })
}
