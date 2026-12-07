//! Port of `packages/mcp-client-core/src/skill-mcp-manager/error-redaction.ts`.

use regex::Regex;
use std::sync::LazyLock;

static SENSITIVE_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r#"(?i)[a-zA-Z0-9_-]*(?:api[_-]?key|apikey)["\s]*[:=]["\s]*[a-zA-Z0-9_-]{16,}"#,
        r#"(?i)[a-zA-Z0-9_-]*(?:auth[_-]?token|authtoken)["\s]*[:=]["\s]*[a-zA-Z0-9_-]{16,}"#,
        r#"(?i)[a-zA-Z0-9_-]*(?:access[_-]?token|accesstoken)["\s]*[:=]["\s]*[a-zA-Z0-9_-]{16,}"#,
        r#"(?i)[a-zA-Z0-9_-]*secret["\s]*[:=]["\s]*[a-zA-Z0-9_-]{16,}"#,
        r#"(?i)[a-zA-Z0-9_-]*password["\s]*[:=]["\s]*[a-zA-Z0-9_-]{8,}"#,
        r"(?i)bearer\s+[a-zA-Z0-9_-]{20,}",
        r"sk-[a-zA-Z0-9]{20,}",
        r"(?i)gh[pousr]_[a-zA-Z0-9]{20,}",
        r"(?i)glpat-[a-zA-Z0-9_-]{20,}",
        r"(?i)xox[baprs]-[a-zA-Z0-9-]{10,}",
        r"[A-Za-z0-9_]{20,}-[A-Za-z0-9_]{10,}-[A-Za-z0-9_]{10,}",
    ]
    .into_iter()
    .map(|pattern| Regex::new(pattern).expect("redaction patterns are valid literals"))
    .collect()
});

pub fn redact_sensitive_data(input: &str) -> String {
    SENSITIVE_PATTERNS
        .iter()
        .fold(input.to_owned(), |text, pattern| {
            pattern.replace_all(&text, "[REDACTED]").into_owned()
        })
}

pub fn redact_error(input: &str) -> String {
    let headers = match maho_ext_mcp::log::redact_mcp_log_text(input) {
        Ok(text) => text,
        Err(_) => return "[REDACTED]".to_owned(),
    };
    let secrets = redact_sensitive_data(&headers);
    maho_ext_mcp::log::redact_urls_in_text(&secrets)
}

#[cfg(test)]
#[path = "error_redaction_tests.rs"]
mod tests;
