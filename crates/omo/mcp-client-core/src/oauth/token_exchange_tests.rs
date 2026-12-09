//! Tests for `packages/mcp-client-core/src/mcp-oauth/token-exchange.test.ts`.

use super::{
    ClientTokenRequest, basic_credentials, build_oauth_token_data, is_token_expired,
    request_client_token, select_auth_method,
};
use crate::mcp_oauth::storage::{ClientCredentials, OAuthTokenData};
use crate::mcp_oauth::{discovery::OAuthServerMetadata, error::OAuthError};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn credentials() -> ClientCredentials {
    ClientCredentials {
        client_id: "client".into(),
        client_secret: None,
        issuer: None,
    }
}

#[test]
fn inherits_the_refresh_token_and_scope_and_records_the_issuer() {
    let previous = OAuthTokenData {
        access_token: "old".into(),
        refresh_token: Some("refresh".into()),
        expires_at: Some(1.0),
        scope: Some("read".into()),
        issuer: Some("https://as.test".into()),
        client_info: None,
        extra: Default::default(),
    };
    let data = build_oauth_token_data(
        &json!({"access_token":"new","expires_in":3600}),
        &credentials(),
        Some(&previous),
        100.0,
        "https://as.test",
    )
    .expect("token data");
    assert_eq!(data.refresh_token.as_deref(), Some("refresh"));
    assert_eq!(data.scope.as_deref(), Some("read"));
    assert_eq!(data.expires_at, Some(3700.0));
    assert_eq!(data.issuer.as_deref(), Some("https://as.test"));
}

#[test]
fn accepts_a_numeric_string_expiry_and_expires_a_little_early() {
    let data = build_oauth_token_data(
        &json!({"access_token":"new","expires_in":"3600"}),
        &credentials(),
        None,
        0.0,
        "https://as.test",
    )
    .expect("string expiry");
    assert_eq!(data.expires_at, Some(3600.0));
    assert!(!is_token_expired(&data, 3500.0));
    assert!(is_token_expired(&data, 3590.0));
}

#[test]
fn rejects_empty_access_tokens_and_keeps_previous_values_for_empty_fields() {
    assert!(matches!(
        build_oauth_token_data(
            &json!({"access_token":""}),
            &credentials(),
            None,
            0.0,
            "https://as.test"
        ),
        Err(OAuthError::InvalidToken(_))
    ));
    let previous = OAuthTokenData {
        access_token: "old".into(),
        refresh_token: Some("refresh".into()),
        expires_at: None,
        scope: Some("read".into()),
        issuer: None,
        client_info: None,
        extra: Default::default(),
    };
    let data = build_oauth_token_data(
        &json!({"access_token":"new","refresh_token":"","scope":""}),
        &credentials(),
        Some(&previous),
        0.0,
        "https://as.test",
    )
    .expect("token data");
    assert_eq!(data.refresh_token.as_deref(), Some("refresh"));
    assert_eq!(data.scope.as_deref(), Some("read"));
}

#[test]
fn chooses_a_supported_method_and_refuses_when_none_fits() {
    let list = |values: &[&str]| {
        values
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        select_auth_method(true, &[]).expect("open"),
        "client_secret_basic"
    );
    assert_eq!(
        select_auth_method(true, &list(&["client_secret_post"])).expect("post"),
        "client_secret_post"
    );
    assert_eq!(
        select_auth_method(false, &list(&["none"])).expect("public"),
        "none"
    );
    assert!(matches!(
        select_auth_method(false, &list(&["client_secret_basic"])),
        Err(OAuthError::UnsupportedTokenAuth)
    ));
}

#[test]
fn form_encodes_basic_credentials() {
    assert_eq!(
        basic_credentials("https://client.example/id", "a:b+c d"),
        (
            "https%3A%2F%2Fclient.example%2Fid".to_owned(),
            "a%3Ab%2Bc+d".to_owned()
        )
    );
}

async fn one_shot_server(
    status: &'static str,
    body: &'static str,
) -> (String, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let read = stream.read(&mut buffer).await.expect("read");
            request.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&request);
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|value| value.trim().parse::<usize>().expect("length"))
                    })
                    .unwrap_or(0);
                if request.len() >= end + 4 + length || read == 0 {
                    break;
                }
            }
        }
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.expect("write");
        String::from_utf8_lossy(&request).into_owned()
    });
    (format!("http://{address}/token"), server)
}

fn metadata(token_endpoint: String, methods: &[&str]) -> OAuthServerMetadata {
    OAuthServerMetadata {
        issuer: "http://127.0.0.1".into(),
        authorization_endpoint: "http://127.0.0.1/authorize".into(),
        token_endpoint,
        registration_endpoint: None,
        authorization_response_iss_parameter_supported: false,
        code_challenge_methods_supported: None,
        scopes_supported: None,
        resource_scopes_supported: None,
        client_id_metadata_document_supported: false,
        token_endpoint_auth_methods_supported: Some(
            methods.iter().map(|value| (*value).to_owned()).collect(),
        ),
        resource: String::new(),
    }
}

#[tokio::test]
async fn sends_one_form_encoded_basic_credential_and_reads_the_oauth_error() {
    let (endpoint, server) =
        one_shot_server("400 Bad Request", r#"{"error":"invalid_grant"}"#).await;
    let metadata = metadata(endpoint, &["client_secret_basic"]);
    let client_info = json!({"client_id":"https://client.example/id","client_secret":"a:b"});
    let params = [
        ("grant_type".to_owned(), "refresh_token".to_owned()),
        ("client_id".to_owned(), "spoof".to_owned()),
    ];
    let error = request_client_token(
        &reqwest::Client::new(),
        &ClientTokenRequest {
            metadata: &metadata,
            client_info: &client_info,
            params: &params,
        },
    )
    .await
    .expect_err("rejected");
    assert!(
        matches!(error, OAuthError::TokenRejected { status: 400, oauth_error: Some(ref code) } if code == "invalid_grant")
    );
    let request = server.await.expect("server");
    let expected = STANDARD.encode("https%3A%2F%2Fclient.example%2Fid:a%3Ab");
    assert!(
        request
            .lines()
            .any(|line| line.eq_ignore_ascii_case(&format!("authorization: Basic {expected}"))),
        "{request}"
    );
    let body = request.rsplit("\r\n\r\n").next().unwrap_or_default();
    assert!(!body.contains("client_id"), "{body}");
}

#[tokio::test]
async fn rejects_a_successful_response_that_is_not_an_object() {
    let (endpoint, server) = one_shot_server("200 OK", "[]").await;
    let metadata = metadata(endpoint, &["none"]);
    let client_info = json!({"client_id":"public"});
    let error = request_client_token(
        &reqwest::Client::new(),
        &ClientTokenRequest {
            metadata: &metadata,
            client_info: &client_info,
            params: &[],
        },
    )
    .await
    .expect_err("not an object");
    assert!(matches!(error, OAuthError::InvalidToken(_)));
    drop(server.await);
}
