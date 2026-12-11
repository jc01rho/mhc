//! Port of senpi packages/coding-agent/src/core/settings-resource-lists.ts.

use serde_json::Value;

use crate::settings_manager::Settings;

/// senpi checks `hooks` too; mhc leaves it out: its `hooks` setting also takes a single path, `{ "path": ... }` entries
/// and the inline hook configuration object (`maho-cli` `hook_sources.rs` `settings_hook_paths`, `agent_session.rs`
/// `LoadedHookSources::{global,project}_settings_hooks`), so every shape there is meaningful.
const RESOURCE_LIST_KEYS: [&str; 4] = ["extensions", "skills", "prompts", "themes"];

fn shape_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Array(_) => "array",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Object(_) => "object",
    }
}

fn invalid_shape(value: &Value) -> Option<String> {
    let Value::Array(entries) = value else {
        return Some(shape_of(value).to_owned());
    };
    entries
        .iter()
        .find(|entry| !entry.is_string())
        .map(|entry| format!("an array with a non-string item ({})", shape_of(entry)))
}

/// Removes each resource list key of one parsed settings scope whose value is not an array of path strings and
/// returns one warning per removed key naming `file`; the rest of the scope is kept. Settings are parsed without a
/// schema, so an object here reached the resource resolver (senpi#8439).
pub fn drop_invalid_resource_lists(settings: &mut Settings, file: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    for key in RESOURCE_LIST_KEYS {
        let Some(shape) = settings.get(key).and_then(invalid_shape) else {
            continue;
        };
        settings.remove(key);
        warnings.push(format!(
            "\"{key}\" in {file} must be an array of path strings, got {shape}; the setting is ignored"
        ));
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_a_string_a_number_and_a_mixed_array_while_keeping_valid_siblings() {
        let mut settings = json!({
            "hooks": "hooks/pre.json",
            "themes": 3,
            "skills": ["./skills", 7],
            "prompts": ["prompts/kept.md"],
            "extensions": {"PreToolUse": []},
        })
        .as_object()
        .expect("object")
        .clone();
        let warnings = drop_invalid_resource_lists(&mut settings, "/p/.omo/settings.json");
        assert_eq!(
            warnings,
            vec![
                "\"extensions\" in /p/.omo/settings.json must be an array of path strings, got object; the setting is ignored",
                "\"skills\" in /p/.omo/settings.json must be an array of path strings, got an array with a non-string item (number); the setting is ignored",
                "\"themes\" in /p/.omo/settings.json must be an array of path strings, got number; the setting is ignored",
            ]
        );
        assert_eq!(settings.get("prompts"), Some(&json!(["prompts/kept.md"])));
        assert_eq!(settings.get("hooks"), Some(&json!("hooks/pre.json")));
        assert!(!settings.contains_key("extensions"));
    }

    #[test]
    fn every_hooks_shape_stays() {
        let mut settings = json!({"hooks": [{"path": "extra.json"}]})
            .as_object()
            .expect("object")
            .clone();
        assert!(drop_invalid_resource_lists(&mut settings, "settings.json").is_empty());
        assert!(settings.contains_key("hooks"));
    }
}
