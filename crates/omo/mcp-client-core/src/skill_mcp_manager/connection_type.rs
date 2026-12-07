//! Port of `packages/mcp-client-core/src/skill-mcp-manager/connection-type.ts`.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionType {
    Http,
    Stdio,
}

pub fn get_connection_type(config: &Value) -> Option<ConnectionType> {
    match config.get("type").and_then(Value::as_str) {
        Some("http" | "sse") => Some(ConnectionType::Http),
        Some("stdio") => Some(ConnectionType::Stdio),
        _ if config
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|url| !url.is_empty()) =>
        {
            Some(ConnectionType::Http)
        }
        _ if config
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|command| !command.is_empty()) =>
        {
            Some(ConnectionType::Stdio)
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "connection_type_tests.rs"]
mod tests;
