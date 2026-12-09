use super::{
    discovery::OAuthServerMetadata,
    error::OAuthError,
    storage::{ClientCredentials, OAuthTokenData},
};
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};

pub async fn request_token(
    client: &reqwest::Client,
    token_endpoint: &str,
    params: &[(String, String)],
) -> Result<Value, OAuthError> {
    let request = client.post(token_endpoint);
    send_form(request, params).await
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
    let method = preferred.unwrap_or_else(|| {
        if secret.is_some() && (methods.is_empty() || supports("client_secret_basic")) {
            "client_secret_basic"
        } else if secret.is_some() && supports("client_secret_post") {
            "client_secret_post"
        } else {
            "none"
        }
    });
    let mut params = request.params.to_vec();
    let mut builder = client.post(&request.metadata.token_endpoint);
    match method {
        "client_secret_basic" => {
            let secret = secret.ok_or(OAuthError::InvalidToken("client secret is missing"))?;
            builder = builder.basic_auth(id, Some(secret));
        }
        "client_secret_post" => {
            params.push(("client_id".into(), id.into()));
            let secret = secret.ok_or(OAuthError::InvalidToken("client secret is missing"))?;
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
) -> Result<OAuthTokenData, OAuthError> {
    let access_token = value
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or(OAuthError::InvalidToken("missing access_token"))?;
    Ok(OAuthTokenData {
        access_token: access_token.to_owned(),
        refresh_token: value
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| previous.and_then(|token| token.refresh_token.clone())),
        expires_at: value
            .get("expires_in")
            .and_then(Value::as_f64)
            .map(|seconds| now_seconds.floor() + seconds),
        scope: value
            .get("scope")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| previous.and_then(|token| token.scope.clone())),
        issuer: client_info.issuer.clone(),
        client_info: Some(client_info.clone()),
        extra: BTreeMap::new(),
    })
}

pub fn is_token_expired(token: &OAuthTokenData, now_seconds: f64) -> bool {
    token
        .expires_at
        .is_some_and(|expires| expires < now_seconds)
}
