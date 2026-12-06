use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::internal::validate::{Node, boolean, optional, strict_object};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OmoGithubCliReminderSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

pub fn omo_github_cli_reminder_settings_schema() -> Node {
    strict_object(vec![optional("enabled", boolean())])
}

pub fn is_github_cli_reminder_enabled(config: &Value) -> bool {
    config
        .get("github_cli_reminder")
        .and_then(|settings| settings.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(true)
}
