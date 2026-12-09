//! Tests for `packages/mcp-client-core/src/mcp-oauth/step-up.test.ts`.

use super::parse_bearer_challenge;

#[test]
fn matches_the_bearer_scheme_only_at_a_parameter_boundary() {
    let challenge = parse_bearer_challenge("Basic realm=\"bearer-x\", Bearer scope=\"read write\"")
        .expect("bearer challenge");
    assert_eq!(challenge.scopes, ["read", "write"]);
    assert!(parse_bearer_challenge("Basic realm=\"bearer-x\"").is_none());
    assert!(parse_bearer_challenge("Digest realm=\"x\"").is_none());
}

#[test]
fn ignores_bearer_inside_quoted_values_and_longer_scheme_names() {
    let challenge = parse_bearer_challenge(
        "Basic realm=\"Use bearer token\", MyBearer realm=\"x\", Bearer scope=\"read\"",
    )
    .expect("bearer challenge");
    assert_eq!(challenge.scopes, ["read"]);
    assert!(parse_bearer_challenge("Basic realm=\"say \\\"bearer x\\\" here\"").is_none());
}
