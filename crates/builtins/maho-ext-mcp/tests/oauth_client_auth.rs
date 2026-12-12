use maho_ext_mcp::auth::oauth::{OAuthServerInfo, request_tokens};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

#[tokio::test]
async fn token_endpoint_authentication_matches_server_metadata_and_registration() {
    use axum::{Form, Json, Router, http::HeaderMap, routing::post};
    let (sender, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let handler = post(
        move |headers: HeaderMap, Form(form): Form<BTreeMap<String, String>>| {
            let sender = sender.clone();
            async move {
                sender
                    .send((
                        headers
                            .get("authorization")
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned),
                        form,
                    ))
                    .unwrap();
                Json(json!({"access_token":"fixture-access","token_type":"Bearer"}))
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/token", handler))
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    let client = reqwest::Client::new();
    for (methods, hint, expected) in [
        (None, None, "basic"),
        (Some(vec!["client_secret_post"]), None, "post"),
        (Some(vec!["none"]), None, "none"),
        (
            Some(vec!["client_secret_basic", "client_secret_post"]),
            Some("client_secret_post"),
            "post",
        ),
    ] {
        let mut metadata = json!({"token_endpoint":format!("http://{address}/token")});
        if let Some(methods) = methods {
            metadata["token_endpoint_auth_methods_supported"] = json!(methods);
        }
        let info = OAuthServerInfo {
            authorization_server_url: format!("http://{address}"),
            authorization_server_metadata: metadata,
            resource_metadata: Value::Null,
        };
        let mut registration = json!({"client_id":"client","client_secret":"secret"});
        if let Some(hint) = hint {
            registration["token_endpoint_auth_method"] = json!(hint);
        }
        request_tokens(
            &client,
            &info,
            &registration,
            vec![("grant_type".into(), "client_credentials".into())],
        )
        .await
        .unwrap();
        let (authorization, form) = tokio::time::timeout(Duration::from_secs(2), requests.recv())
            .await
            .unwrap()
            .unwrap();
        match expected {
            "basic" => {
                assert_eq!(authorization.as_deref(), Some("Basic Y2xpZW50OnNlY3JldA=="));
                assert!(!form.contains_key("client_secret"));
                assert!(!form.contains_key("client_id"));
            }
            "post" => {
                assert!(authorization.is_none());
                assert_eq!(form["client_id"], "client");
                assert_eq!(form["client_secret"], "secret");
            }
            _ => {
                assert!(authorization.is_none());
                assert_eq!(form["client_id"], "client");
                assert!(!form.contains_key("client_secret"));
            }
        }
    }
    drop(client);
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}
#[tokio::test]
async fn discovery_falls_back_to_origin_without_resource_metadata() {
    use axum::{Json, Router, routing::get};
    use maho_ext_mcp::auth::{
        oauth::discover, oauth_provider::McpOAuthProvider, token_store::McpTokenStore,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let metadata = json!({"issuer":format!("http://{address}"),"authorization_endpoint":format!("http://{address}/authorize"),"token_endpoint":format!("http://{address}/token"),"response_types_supported":["code"]});
    let expected = metadata.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let metadata = metadata.clone();
                    async move { Json(metadata) }
                }),
            ),
        )
        .with_graceful_shutdown(async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    let root = tempfile::tempdir().unwrap();
    let mut provider = McpOAuthProvider::new(McpTokenStore::new(
        root.path(),
        "fallback",
        &format!("http://{address}/mcp"),
    ));
    provider.require_https = false;
    let client = reqwest::Client::new();
    let info = discover(&provider, &client).await.unwrap();
    assert_eq!(info.authorization_server_url, format!("http://{address}/"));
    assert_eq!(info.authorization_server_metadata, expected);
    assert!(info.resource_metadata.is_null());
    drop(client);
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}

// oauth-client-secret.test.ts (audit D-08): a configured client authenticates with its secret instead of a stored
// registration, and a server that accepts no secret form refuses it.
#[test]
fn a_configured_client_secret_wins_over_the_stored_registration() {
    let root = tempfile::tempdir().unwrap();
    let mut provider = maho_ext_mcp::auth::oauth_provider::McpOAuthProvider::new(
        maho_ext_mcp::auth::token_store::McpTokenStore::new(root.path(), "fix", "https://mcp.test"),
    );
    provider.server_name = "fix".into();
    provider.client_id = Some("cc-client".into());
    provider.client_secret = Some("s3cret".into());
    let info = provider
        .client_information_for_metadata(Some(&json!(
            {"token_endpoint_auth_methods_supported": ["client_secret_basic"]}
        )))
        .unwrap()
        .expect("the configured client");
    assert_eq!(info["client_id"], "cc-client");
    assert_eq!(info["client_secret"], "s3cret");
    let error = provider
        .client_information_for_metadata(Some(&json!(
            {"token_endpoint_auth_methods_supported": ["private_key_jwt"]}
        )))
        .expect_err("no secret form is supported");
    assert!(error.terminal);
}

// oauth-client-registration.test.ts (audit D-07): the metadata document is used only where the server advertises
// support, `cimd` refuses a server without it, and a configured clientId wins over a supported document.
#[test]
fn client_selection_follows_the_advertised_support() {
    use maho_ext_mcp::config_schema::ClientRegistration;
    let root = tempfile::tempdir().unwrap();
    let mut provider = maho_ext_mcp::auth::oauth_provider::McpOAuthProvider::new(
        maho_ext_mcp::auth::token_store::McpTokenStore::new(root.path(), "fix", "https://mcp.test"),
    );
    provider.server_name = "fix".into();
    provider.client_metadata_url = Some("https://client.example/doc.json".into());
    let supporting = json!({"client_id_metadata_document_supported": true});
    assert_eq!(
        provider
            .configured_client_information(Some(&supporting))
            .unwrap()
            .expect("the document")["client_id"],
        "https://client.example/doc.json"
    );
    assert_eq!(
        provider
            .configured_client_information(Some(&json!({})))
            .unwrap(),
        None
    );
    provider.client_registration = Some(ClientRegistration::Cimd);
    let error = provider
        .configured_client_information(Some(&json!({})))
        .expect_err("cimd refuses a server without document support");
    assert!(error.terminal);
    provider.client_id = Some("configured".into());
    provider.client_registration = None;
    assert_eq!(
        provider
            .configured_client_information(Some(&supporting))
            .unwrap()
            .expect("the configured client")["client_id"],
        "configured"
    );
}

// oauth-client-registration.test.ts (D-07): a dynamic registration sends `oauth.clientName` as `client_name`.
#[test]
fn a_dynamic_registration_sends_the_configured_client_name() {
    let root = tempfile::tempdir().unwrap();
    let mut provider = maho_ext_mcp::auth::oauth_provider::McpOAuthProvider::new(
        maho_ext_mcp::auth::token_store::McpTokenStore::new(root.path(), "fix", "https://mcp.test"),
    );
    provider.client_name = Some("my client".into());
    assert_eq!(provider.client_metadata()["client_name"], "my client");
}
