//! Tests for `packages/mcp-client-core/src/skill-mcp-manager/core-behavior.test.ts`.

use super::{ConnectionType, get_connection_type};
use serde_json::json;

#[test]
fn chooses_explicit_type_before_inferred_fields() {
    let cases = [
        (
            json!({"type": "sse", "command": "server"}),
            Some(ConnectionType::Http),
        ),
        (
            json!({"type": "http", "command": "server"}),
            Some(ConnectionType::Http),
        ),
        (
            json!({"type": "stdio", "url": "https://example.test"}),
            Some(ConnectionType::Stdio),
        ),
        (
            json!({"url": "https://example.test", "command": "server"}),
            Some(ConnectionType::Http),
        ),
    ];

    for (config, expected) in cases {
        assert_eq!(get_connection_type(&config), expected);
    }
}

#[test]
fn ignores_empty_or_missing_url_when_inferring_stdio() {
    for url in [json!(""), json!(null)] {
        assert_eq!(
            get_connection_type(&json!({"url": url, "command": "server"})),
            Some(ConnectionType::Stdio)
        );
    }
    assert_eq!(
        get_connection_type(&json!({"url": "", "command": ""})),
        None
    );
    assert_eq!(get_connection_type(&json!({})), None);
}
