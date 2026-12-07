use serde_json::Value;

use crate::internal::jsonc::parse_jsonc_safe;
use crate::internal::posix_path::{account_home_dir, posix_join};
use crate::loader::types::{OmoConfigEnv, OmoConfigReadFileSystem};

pub fn is_telemetry_switched_off_in_user_config(
    env: &OmoConfigEnv,
    file_system: &dyn OmoConfigReadFileSystem,
) -> bool {
    // `env.HOME || env.USERPROFILE || homedir()`: an empty variable falls through like in JS.
    let home = ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(|key| env.get(*key))
        .find(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(account_home_dir);
    let directory = posix_join(&[&home, ".omo"]);
    let jsonc_path = posix_join(&[&directory, "omo.jsonc"]);
    let path = if file_system.exists(&jsonc_path) {
        jsonc_path
    } else {
        posix_join(&[&directory, "omo.json"])
    };
    if !file_system.exists(&path) {
        return false;
    }
    let Ok(content) = file_system.read(&path) else {
        return false;
    };
    matches!(
        parse_jsonc_safe(&content)
            .data
            .as_ref()
            .and_then(|value| value.get("telemetry"))
            .and_then(|telemetry| telemetry.get("enabled")),
        Some(Value::Bool(false))
    )
}
