use crate::support::{TestServer, TokenExpectation};
use mcp_client_core::oauth::{
    discovery::{OAuthDiscoveryOptions, discover_oauth_server_metadata},
    error::OAuthError,
    resource_indicator::select_resource_indicator,
    scope::{ScopeSelectionInput, select_authorization_scopes},
    step_up::is_step_up_required,
    token_exchange::request_token,
};
use serde_json::json;

#[tokio::test]
async fn token_exchange_sends_resource_and_returns_the_server_token() {
    let server = TestServer::start().await;
    let resource = format!("{}/mcp", server.base);
    server.token(TokenExpectation {
        grant_type: "refresh_token".into(),
        code_or_refresh: "refresh-old".into(),
        challenge: None,
        redirect_uri: None,
        resource: resource.clone(),
    });
    let result = request_token(
        &reqwest::Client::new(),
        &format!("{}/token", server.base),
        &[
            ("grant_type".into(), "refresh_token".into()),
            ("refresh_token".into(), "refresh-old".into()),
            ("client_id".into(), "test-client".into()),
            ("resource".into(), resource),
        ],
    )
    .await
    .expect("exchange token");
    assert_eq!(result["access_token"], "access-new");
    server.close().await;
}

#[tokio::test]
async fn discovery_uses_challenge_path_and_oidc_fallback_in_order() {
    let server = TestServer::start().await;
    let issuer = format!("{}/tenant", server.base);
    server.route("/challenge", 404, json!({}));
    server.route(
        "/.well-known/oauth-protected-resource/team/mcp",
        200,
        json!({
            "authorization_servers": [issuer],
            "resource": format!("{}/team", server.base),
            "scopes_supported": ["read"]
        }),
    );
    server.route(
        "/.well-known/oauth-authorization-server/tenant",
        404,
        json!({}),
    );
    server.route("/.well-known/openid-configuration/tenant", 401, json!({}));
    server.route(
        "/tenant/.well-known/openid-configuration",
        200,
        json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{}/authorize", server.base),
            "token_endpoint": format!("{}/token", server.base)
        }),
    );
    let mut options = OAuthDiscoveryOptions::new(reqwest::Client::new());
    options.allow_loopback_http = true;
    options.resource_metadata_url = Some(format!("{}/challenge", server.base));
    let metadata = discover_oauth_server_metadata(&format!("{}/team/mcp", server.base), &options)
        .await
        .expect("discover metadata");
    assert_eq!(metadata.issuer, issuer);
    assert_eq!(metadata.resource, format!("{}/team", server.base));
    assert_eq!(
        metadata.resource_scopes_supported,
        Some(vec!["read".into()])
    );
    assert_eq!(
        server.hits(),
        vec![
            "/challenge",
            "/.well-known/oauth-protected-resource/team/mcp",
            "/.well-known/oauth-authorization-server/tenant",
            "/.well-known/openid-configuration/tenant",
            "/tenant/.well-known/openid-configuration"
        ]
    );
    server.close().await;
}

#[tokio::test]
async fn discovery_rejects_unrelated_resource_before_fetching_issuer() {
    let server = TestServer::start().await;
    server.route(
        "/.well-known/oauth-protected-resource/team/mcp",
        200,
        json!({
            "authorization_servers": [server.base],
            "resource": format!("{}/teammate", server.base)
        }),
    );
    let mut options = OAuthDiscoveryOptions::new(reqwest::Client::new());
    options.allow_loopback_http = true;
    let result =
        discover_oauth_server_metadata(&format!("{}/team/mcp", server.base), &options).await;
    assert!(matches!(result, Err(OAuthError::ResourceMismatch)));
    assert_eq!(
        server.hits(),
        vec!["/.well-known/oauth-protected-resource/team/mcp"]
    );
    server.close().await;
}

#[tokio::test]
async fn discovery_rejects_mismatched_issuer_without_trying_another_document() {
    let server = TestServer::start().await;
    server.standard_metadata();
    server.route(
        "/.well-known/oauth-authorization-server",
        200,
        json!({
            "issuer": format!("{}/", server.base),
            "authorization_endpoint": format!("{}/authorize", server.base),
            "token_endpoint": format!("{}/token", server.base)
        }),
    );
    let mut options = OAuthDiscoveryOptions::new(reqwest::Client::new());
    options.allow_loopback_http = true;
    let result = discover_oauth_server_metadata(&format!("{}/mcp", server.base), &options).await;
    assert!(matches!(result, Err(OAuthError::IssuerMismatch)));
    assert_eq!(
        server.hits(),
        vec![
            "/.well-known/oauth-protected-resource/mcp",
            "/.well-known/oauth-authorization-server"
        ]
    );
    server.close().await;
}

#[tokio::test]
async fn absent_protected_resource_falls_back_to_origin_and_openid_metadata() {
    let server = TestServer::start().await;
    server.route(
        "/.well-known/openid-configuration",
        200,
        json!({
            "issuer": server.base,
            "authorization_endpoint": format!("{}/authorize", server.base),
            "token_endpoint": format!("{}/token", server.base)
        }),
    );
    let mut options = OAuthDiscoveryOptions::new(reqwest::Client::new());
    options.allow_loopback_http = true;
    let url = format!("{}/deep/mcp?parameter=value", server.base);
    let metadata = discover_oauth_server_metadata(&url, &options)
        .await
        .expect("discover origin");
    assert_eq!(metadata.issuer, server.base);
    assert_eq!(metadata.resource, format!("{}/deep/mcp", server.base));
    assert_eq!(
        server.hits(),
        vec![
            "/.well-known/oauth-protected-resource/deep/mcp",
            "/.well-known/oauth-protected-resource",
            "/.well-known/oauth-authorization-server",
            "/.well-known/openid-configuration"
        ]
    );
    server.close().await;
}

#[tokio::test]
async fn protected_resource_server_error_stops_fallback() {
    let server = TestServer::start().await;
    server.route("/.well-known/oauth-protected-resource/mcp", 503, json!({}));
    let mut options = OAuthDiscoveryOptions::new(reqwest::Client::new());
    options.allow_loopback_http = true;
    let result = discover_oauth_server_metadata(&format!("{}/mcp", server.base), &options).await;
    assert!(matches!(result, Err(OAuthError::MetadataStatus(503))));
    assert_eq!(
        server.hits(),
        vec!["/.well-known/oauth-protected-resource/mcp"]
    );
    server.close().await;
}

#[test]
fn resource_path_comparison_respects_segment_boundaries() {
    assert!(
        select_resource_indicator(
            "https://example.test/api/users",
            Some("https://example.test/api"),
            false
        )
        .is_ok()
    );
    for (requested, configured) in [
        ("https://example.test/api2", "https://example.test/api"),
        ("https://example.test/api/a", "https://example.test/api//"),
        ("https://example.test/api", "https://other.test/api"),
    ] {
        assert!(matches!(
            select_resource_indicator(requested, Some(configured), false),
            Err(OAuthError::ResourceMismatch)
        ));
    }
}

#[test]
fn step_up_unions_scopes_and_requests_offline_consent_once() {
    let granted = vec!["read".into()];
    let step_up = vec!["write".into()];
    let challenge = vec!["write".into(), "admin".into()];
    let configured = vec!["read".into()];
    let available = vec!["offline_access".into()];
    let selected = select_authorization_scopes(&ScopeSelectionInput {
        granted_scopes: &granted,
        step_up_scopes: &step_up,
        challenge_scopes: &challenge,
        configured_scopes: &configured,
        authorization_server_scopes_supported: &available,
        ..ScopeSelectionInput::default()
    });
    assert_eq!(
        selected.scopes,
        ["read", "write", "admin", "offline_access"]
    );
    assert!(selected.offline_access);
    let parsed = is_step_up_required(403, Some("Basic realm=\"x\", Bearer scope=\"read write\""))
        .expect("bearer step-up");
    assert_eq!(parsed.scopes, ["read", "write"]);
    assert!(is_step_up_required(401, Some("Bearer scope=\"read\"")).is_none());
}
