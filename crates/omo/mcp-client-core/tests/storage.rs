use maho_ext_mcp::auth::{
    oauth_provider::stored_auth_to_tokens,
    token_store::{McpStoredAuth, McpTokenStore},
};
use mcp_client_core::oauth::storage::{
    ClientCredentials, OAuthTokenData, OmoTokenStore, import_omo_token,
};
use std::collections::BTreeMap;

fn token(issuer: Option<&str>) -> OAuthTokenData {
    OAuthTokenData {
        access_token: "legacy-access".into(),
        refresh_token: Some("legacy-refresh".into()),
        expires_at: Some(2_000_000_000.0),
        scope: Some("read write".into()),
        issuer: issuer.map(str::to_owned),
        client_info: Some(ClientCredentials {
            client_id: "test-client".into(),
            client_secret: Some("test-secret".into()),
            issuer: issuer.map(str::to_owned),
        }),
        extra: BTreeMap::new(),
    }
}

#[test]
fn imports_original_storage_into_existing_mhc_record_without_unit_loss() {
    let root = tempfile::tempdir().expect("storage root");
    let server = "https://example.test/mcp";
    let source = OmoTokenStore::new(root.path(), server, server);
    assert_eq!(source.hash(), "55897403baa310ff42079a6b4678a6c9");
    source
        .save(&token(Some("https://auth.example")))
        .expect("save original token");
    let destination = McpTokenStore::new(root.path(), "server-name", server);
    assert!(import_omo_token(&source, &destination).expect("import token"));
    let stored = destination
        .read()
        .expect("read destination")
        .expect("record");
    assert_eq!(stored.access_token.as_deref(), Some("legacy-access"));
    assert_eq!(stored.refresh_token.as_deref(), Some("legacy-refresh"));
    assert_eq!(stored.expires_at, Some(2_000_000_000_000.0));
    assert_eq!(stored.issuer.as_deref(), Some("https://auth.example"));
    assert_eq!(
        stored
            .client_info
            .as_ref()
            .and_then(|value| value.get("client_id"))
            .and_then(|value| value.as_str()),
        Some("test-client")
    );
    assert_eq!(
        stored.extra.get("scope").and_then(|value| value.as_str()),
        Some("read write")
    );
    assert!(source.token_path().exists());
}

#[test]
fn existing_mhc_token_is_not_overwritten_by_original_storage() {
    let root = tempfile::tempdir().expect("storage root");
    let server = "https://example.test/mcp";
    let source = OmoTokenStore::new(root.path(), server, server);
    source
        .save(&token(Some("https://auth.example")))
        .expect("save original token");
    let destination = McpTokenStore::new(root.path(), "server-name", server);
    destination
        .write(McpStoredAuth {
            access_token: Some("existing-access".into()),
            ..McpStoredAuth::default()
        })
        .expect("save existing token");
    assert!(!import_omo_token(&source, &destination).expect("skip import"));
    assert_eq!(
        destination
            .read()
            .expect("read destination")
            .and_then(|record| record.access_token),
        Some("existing-access".into())
    );
}

#[test]
fn unattributed_import_never_exposes_a_refresh_token() {
    let root = tempfile::tempdir().expect("storage root");
    let server = "https://example.test/mcp";
    let source = OmoTokenStore::new(root.path(), server, server);
    source.save(&token(None)).expect("save original token");
    let destination = McpTokenStore::new(root.path(), "server-name", server);
    assert!(import_omo_token(&source, &destination).expect("import token"));
    let stored = destination.read().expect("read destination");
    let usable = stored_auth_to_tokens(stored.as_ref(), 0.0).expect("access token");
    assert_eq!(usable.access_token, "legacy-access");
    assert!(usable.refresh_token.is_none());
}

#[test]
fn original_legacy_file_and_index_are_readable() {
    let root = tempfile::tempdir().expect("storage root");
    let server = "https://example.test/mcp";
    let source = OmoTokenStore::new(root.path(), server, server);
    let mut legacy = BTreeMap::new();
    legacy.insert(source.key(), token(Some("https://auth.example")));
    std::fs::write(
        root.path().join("mcp-oauth.json"),
        serde_json::to_vec(&legacy).expect("encode legacy"),
    )
    .expect("write legacy");
    assert_eq!(
        source
            .load()
            .expect("load legacy")
            .map(|value| value.access_token),
        Some("legacy-access".into())
    );
    source
        .save(&token(Some("https://auth.example")))
        .expect("save indexed token");
    assert!(
        source
            .list_by_host()
            .expect("list tokens")
            .contains_key(&source.key())
    );
    source.delete().expect("delete token");
    assert!(source.load().expect("load after delete").is_none());
}

#[cfg(unix)]
#[test]
fn original_token_files_are_private_without_changing_parent_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().expect("storage root");
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o750))
        .expect("set parent mode");
    let server = "https://example.test/mcp";
    let source = OmoTokenStore::new(root.path(), server, server);
    source
        .save(&token(Some("https://auth.example")))
        .expect("save token");
    assert_eq!(
        std::fs::metadata(source.token_path())
            .expect("file")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(source.directory())
            .expect("directory")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(root.path())
            .expect("parent")
            .permissions()
            .mode()
            & 0o777,
        0o750
    );
}
