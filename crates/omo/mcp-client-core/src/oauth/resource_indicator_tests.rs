//! Tests for `packages/mcp-client-core/src/mcp-oauth/resource-indicator.test.ts`.

use super::{get_resource_indicator, select_resource_indicator};
use crate::mcp_oauth::error::OAuthError;

#[test]
fn treats_a_trailing_slash_as_the_same_protected_resource() {
    let selected =
        select_resource_indicator("https://x.test/mcp", Some("https://x.test/mcp/"), false)
            .expect("same resource");
    assert_eq!(selected, "https://x.test/mcp");
    assert_eq!(
        get_resource_indicator("https://x.test/mcp").expect("indicator"),
        selected
    );
}

#[test]
fn keeps_the_documented_resource_when_it_covers_the_server() {
    assert_eq!(
        select_resource_indicator(
            "https://x.test/mcp/tools",
            Some("https://x.test/mcp"),
            false
        )
        .expect("covered"),
        "https://x.test/mcp"
    );
}

#[test]
fn rejects_fragments_other_origins_and_uncovered_paths() {
    for (server, documented) in [
        ("https://x.test/mcp", "https://x.test/mcp#fragment"),
        ("https://x.test/mcp", "https://y.test/mcp"),
        ("https://x.test/mcp", "https://x.test/other"),
        ("https://x.test/mcp", "https://x.test/mcp//"),
        ("https://x.test/mcp?tenant=a", "https://x.test/mcp?tenant=b"),
    ] {
        assert!(
            matches!(
                select_resource_indicator(server, Some(documented), false),
                Err(OAuthError::ResourceMismatch | OAuthError::InvalidMetadata(_))
            ),
            "{server} vs {documented}"
        );
    }
}
