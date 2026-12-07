use super::{
    discovery::OAuthServerMetadata,
    error::OAuthError,
    storage::{ClientCredentials, OAuthTokenData},
};
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};

/// The caller's client may follow redirects, which would resend the form (and any client secret)
/// to another host; token requests always go through a client that refuses redirects and the
/// endpoint is validated before the body is built.
pub async fn request_token(
    client: &reqwest::Client,
    token_endpoint: &str,
    params: &[(String, String)],
) -> Result<Value, OAuthError> {
    let endpoint = super::url::parse_oauth_url(token_endpoint, "token endpoint", true)?;
    let _ = client;
    let request = redirect_free_client().post(endpoint);
    send_form(request, params).await
}

use super::url::redirect_free_client;

/// Picks the token endpoint authentication method when the client registration names none:
/// a secret goes in the Basic header when allowed, else in the body; without a secret the client
/// is public, which a server that lists its methods must also allow.
pub fn select_auth_method(
    has_secret: bool,
    methods: &[String],
) -> Result<&'static str, OAuthError> {
    let supports = |method: &str| methods.is_empty() || methods.iter().any(|value| value == method);
    if has_secret && supports("client_secret_basic") {
        Ok("client_secret_basic")
    } else if has_secret && supports("client_secret_post") {
        Ok("client_secret_post")
    } else if supports("none") {
        Ok("none")
    } else {
        Err(OAuthError::UnsupportedTokenAuth)
    }
}

/// RFC 6749 2.3.1: the client id and secret are form-urlencoded before they are joined for Basic.
pub fn basic_credentials(id: &str, secret: &str) -> (String, String) {
    let encode = |value: &str| url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
    (encode(id), encode(secret))
}

pub struct ClientTokenRequest<'a> {
    pub metadata: &'a OAuthServerMetadata,
    pub client_info: &'a Value,
    pub params: &'a [(String, String)],
}

pub async fn request_client_token(
    client: &reqwest::Client,
    request: &ClientTokenRequest<'_>,
) -> Result<Value, OAuthError> {
    let id = request
        .client_info
        .get("client_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or(OAuthError::NoClient)?;
    let secret = request
        .client_info
        .get("client_secret")
        .and_then(Value::as_str)
        .filter(|secret| !secret.is_empty());
    let methods = request
        .metadata
        .token_endpoint_auth_methods_supported
        .as_deref()
        .unwrap_or(&[]);
    let supports = |method: &str| methods.iter().any(|value| value == method);
    let preferred = request
        .client_info
        .get("token_endpoint_auth_method")
        .and_then(Value::as_str)
        .filter(|method| {
            ["client_secret_basic", "client_secret_post", "none"].contains(method)
                && (methods.is_empty() || supports(method))
        });
    let method = match preferred {
        Some(method) => method,
        None => select_auth_method(secret.is_some(), methods)?,
    };
    // The client authenticates exactly once, in the place the chosen method names (RFC 6749 2.3).
    let mut params: Vec<(String, String)> = request
        .params
        .iter()
        .filter(|(name, _)| name != "client_id" && name != "client_secret")
        .cloned()
        .collect();
    let endpoint =
        super::url::parse_oauth_url(&request.metadata.token_endpoint, "token endpoint", true)?;
    let _ = client;
    let mut builder = redirect_free_client().post(endpoint);
    match method {
        "client_secret_basic" => {
            let secret = secret.ok_or(OAuthError::MissingSecret)?;
            let (user, password) = basic_credentials(id, secret);
            builder = builder.basic_auth(user, Some(password));
        }
        "client_secret_post" => {
            params.push(("client_id".into(), id.into()));
            let secret = secret.ok_or(OAuthError::MissingSecret)?;
            params.push(("client_secret".into(), secret.into()));
        }
        _ => params.push(("client_id".into(), id.into())),
    }
    send_form(builder, &params).await
}

async fn send_form(
    request: reqwest::RequestBuilder,
    params: &[(String, String)],
) -> Result<Value, OAuthError> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params)
        .finish();
    let response = request
        .header("content-type", "application/x-www-form-urlencoded")
        .timeout(Duration::from_secs(15))
        .body(body)
        .send()
        .await?;
    let status = response.status();
    if !status.is_success() {
        let oauth_error = match response.json::<Value>().await {
            Ok(value) => value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_owned),
            Err(error) if error.is_decode() => None,
            Err(error) => return Err(error.into()),
        };
        return Err(OAuthError::TokenRejected {
            status: status.as_u16(),
            oauth_error,
        });
    }
    let value = response.json::<Value>().await?;
    if !value.is_object() {
        return Err(OAuthError::InvalidToken("response must be an object"));
    }
    Ok(value)
}

pub fn build_oauth_token_data(
    value: &Value,
    client_info: &ClientCredentials,
    previous: Option<&OAuthTokenData>,
    now_seconds: f64,
    issuer: &str,
) -> Result<OAuthTokenData, OAuthError> {
    let text = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let access_token =
        text("access_token").ok_or(OAuthError::InvalidToken("missing access_token"))?;
    Ok(OAuthTokenData {
        access_token,
        refresh_token: text("refresh_token")
            .or_else(|| previous.and_then(|token| token.refresh_token.clone())),
        expires_at: expires_in_seconds(value).map(|seconds| now_seconds.floor() + seconds),
        scope: text("scope").or_else(|| previous.and_then(|token| token.scope.clone())),
        issuer: Some(issuer.to_owned()),
        client_info: Some(client_info.clone()),
        extra: BTreeMap::new(),
    })
}

const EXPIRY_SKEW_SECONDS: f64 = 30.0;

fn expires_in_seconds(value: &Value) -> Option<f64> {
    match value.get("expires_in")? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub fn is_token_expired(token: &OAuthTokenData, now_seconds: f64) -> bool {
    token
        .expires_at
        .is_some_and(|expires| expires - EXPIRY_SKEW_SECONDS < now_seconds)
}

#[cfg(test)]
#[path = "token_exchange_tests.rs"]
mod tests;
