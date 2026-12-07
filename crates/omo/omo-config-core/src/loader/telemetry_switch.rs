use serde_json::Value;

use crate::internal::jsonc::parse_jsonc_safe;
use crate::internal::posix_path::posix_join;
use crate::loader::paths::resolve_user_omo_config_directory;
use crate::loader::types::{OmoConfigEnv, OmoConfigReadFileSystem};

/// The user layer directory the switch watches. It is [`resolve_user_omo_config_directory`]
/// unchanged, except that an empty `HOME`/`USERPROFILE` is dropped first: upstream reads those
/// variables for truthiness (`env.HOME || env.USERPROFILE || homedir()`), while `resolve_home_dir`
/// treats a present-but-empty value as the home. Dropping the empty entries gives the upstream
/// fallthrough and keeps the `.omo` join and platform rules in one place.
fn switch_config_directory(env: &OmoConfigEnv) -> String {
    if !["HOME", "USERPROFILE"]
        .iter()
        .any(|key| env.get(*key).is_some_and(|value| value.is_empty()))
    {
        return resolve_user_omo_config_directory(env);
    }
    let mut non_empty = env.clone();
    non_empty.retain(|key, value| !(*key == "HOME" || *key == "USERPROFILE") || !value.is_empty());
    resolve_user_omo_config_directory(&non_empty)
}

pub fn is_telemetry_switched_off_in_user_config(
    env: &OmoConfigEnv,
    file_system: &dyn OmoConfigReadFileSystem,
) -> bool {
    let directory = switch_config_directory(env);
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
