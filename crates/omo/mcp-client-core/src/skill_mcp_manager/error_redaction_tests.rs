//! Tests for `packages/mcp-client-core/src/skill-mcp-manager/core-behavior.test.ts`.

use super::{redact_error, redact_sensitive_data};

#[test]
fn removes_recognizable_credentials_from_errors() {
    let cases = [
        (
            "Authorization: Bearer abcdefghijklmnopqrst",
            "abcdefghijklmnopqrst",
        ),
        (
            "mcp args: --token=xoxp-1111111111-2222222222",
            "xoxp-1111111111-2222222222",
        ),
        ("api_key=abcdefghijklmnop", "abcdefghijklmnop"),
        ("password=abcdefgh", "abcdefgh"),
        (
            "credential sk-abcdefghijklmnopqrst",
            "sk-abcdefghijklmnopqrst",
        ),
    ];

    for (input, secret) in cases {
        let redacted = redact_sensitive_data(input);
        assert!(!redacted.contains(secret), "secret was not redacted");
        assert!(redacted.contains("[REDACTED]"));
    }
}

#[test]
fn preserves_messages_without_credentials() {
    let message = "MCP server closed the connection";
    assert_eq!(redact_sensitive_data(message), message);
}

#[test]
fn removes_short_header_and_query_credentials_from_errors() {
    let cases = [
        (r#"{"authorization":"Basic c2FtcGxl"}"#, "c2FtcGxl"),
        ("x-api-key: shortsecret", "shortsecret"),
        (
            "https://example.test/mcp?token=querysecret&mode=read",
            "querysecret",
        ),
    ];

    for (message, secret) in cases {
        assert!(!redact_error(message).contains(secret));
    }
}
