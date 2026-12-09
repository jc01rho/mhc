use super::{
    error::OAuthError, resource_indicator::select_resource_indicator, url::parse_oauth_url,
};
use futures::{FutureExt, future::BoxFuture, future::Shared};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuthServerMetadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub authorization_response_iss_parameter_supported: bool,
    pub code_challenge_methods_supported: Option<Vec<String>>,
    pub scopes_supported: Option<Vec<String>>,
    pub resource_scopes_supported: Option<Vec<String>>,
    pub client_id_metadata_document_supported: bool,
    pub token_endpoint_auth_methods_supported: Option<Vec<String>>,
    pub resource: String,
}

#[derive(Clone)]
pub struct OAuthDiscoveryOptions {
    pub client: reqwest::Client,
    pub resource_metadata_url: Option<String>,
    pub force_refresh: bool,
    pub allow_loopback_http: bool,
}

impl OAuthDiscoveryOptions {
    pub fn new(client: reqwest::Client) -> Self {
        Self {
            client,
            resource_metadata_url: None,
            force_refresh: false,
            allow_loopback_http: false,
        }
    }
}

type DiscoveryFuture = Shared<BoxFuture<'static, Result<OAuthServerMetadata, OAuthError>>>;
type PendingDiscovery = HashMap<String, (u64, DiscoveryFuture)>;

static CACHE: LazyLock<Mutex<HashMap<String, OAuthServerMetadata>>> =
    LazyLock::new(Default::default);
static PENDING: LazyLock<Mutex<PendingDiscovery>> = LazyLock::new(Default::default);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn reset_discovery_cache() {
    lock(&CACHE).clear();
    lock(&PENDING).clear();
}

pub async fn discover_oauth_server_metadata(
    resource: &str,
    options: &OAuthDiscoveryOptions,
) -> Result<OAuthServerMetadata, OAuthError> {
    let url = parse_oauth_url(resource, "resource server", options.allow_loopback_http)?;
    let key = format!(
        "{}\n{}\n{}",
        url,
        options.resource_metadata_url.as_deref().unwrap_or(""),
        options.allow_loopback_http
    );
    if !options.force_refresh
        && let Some(cached) = lock(&CACHE).get(&key).cloned()
    {
        return Ok(cached);
    }
    let pending = {
        let mut pending = lock(&PENDING);
        if let Some((_, existing)) = pending.get(&key) {
            existing.clone()
        } else {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let resource = resource.to_owned();
            let options = options.clone();
            let flight_key = key.clone();
            let discovery_task = tokio::spawn(async move { discover(&resource, &options).await });
            let task = tokio::spawn(async move {
                let result = match discovery_task.await {
                    Ok(result) => result,
                    Err(_) => Err(OAuthError::DiscoveryTask),
                };
                // Only the flight still registered may publish: a reset or a newer discovery that
                // replaced it must not be overwritten by this late result.
                let mut pending = lock(&PENDING);
                if pending
                    .get(&flight_key)
                    .is_some_and(|(current, _)| *current == id)
                {
                    pending.remove(&flight_key);
                    if let Ok(metadata) = &result {
                        lock(&CACHE).insert(flight_key.clone(), metadata.clone());
                    }
                }
                result
            });
            let future = async move { task.await.map_err(|_| OAuthError::DiscoveryTask)? }
                .boxed()
                .shared();
            pending.insert(key, (id, future.clone()));
            future
        }
    };
    pending.await
}

enum MetadataResponse {
    Found(Value),
    Status(u16),
}

const MAX_METADATA_BYTES: usize = 1024 * 1024;

async fn fetch_metadata(
    client: &reqwest::Client,
    address: &str,
) -> Result<MetadataResponse, OAuthError> {
    let _ = client;
    let response = super::url::redirect_free_client()
        .get(address)
        .header("accept", "application/json")
        .timeout(Duration::from_secs(15))
        .send()
        .await?;
    if !response.status().is_success() {
        return Ok(MetadataResponse::Status(response.status().as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_METADATA_BYTES as u64)
    {
        return Err(OAuthError::InvalidMetadata("metadata body is too large"));
    }
    let bytes = response.bytes().await?;
    if bytes.len() > MAX_METADATA_BYTES {
        return Err(OAuthError::InvalidMetadata("metadata body is too large"));
    }
    // A 200 that is not JSON (an SPA catch-all page, say) means this candidate does not exist:
    // the next well-known URL still gets its turn instead of failing the whole discovery.
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(MetadataResponse::Status(404));
    };
    if !value.is_object() {
        return Ok(MetadataResponse::Status(404));
    }
    Ok(MetadataResponse::Found(value))
}

fn string_field<'a>(value: &'a Value, name: &'static str) -> Result<&'a str, OAuthError> {
    value
        .get(name)
        .and_then(Value::as_str)
        .filter(|field| !field.is_empty())
        .ok_or(OAuthError::InvalidMetadata(name))
}

fn string_list(value: &Value, name: &str) -> Option<Vec<String>> {
    value.get(name).and_then(Value::as_array).map(|items| {
        items
            .iter()
            .filter_map(Value::as_str)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect()
    })
}

async fn discover(
    resource: &str,
    options: &OAuthDiscoveryOptions,
) -> Result<OAuthServerMetadata, OAuthError> {
    let resource_url = parse_oauth_url(resource, "resource server", options.allow_loopback_http)?;
    let origin = resource_url.origin().ascii_serialization();
    let path = resource_url.path().trim_end_matches('/');
    let mut candidates = Vec::new();
    if let Some(url) = &options.resource_metadata_url {
        candidates.push(
            parse_oauth_url(url, "resource metadata", options.allow_loopback_http)?.to_string(),
        );
    }
    if !path.is_empty() {
        candidates.push(format!(
            "{origin}/.well-known/oauth-protected-resource{path}"
        ));
    }
    candidates.push(format!("{origin}/.well-known/oauth-protected-resource"));
    let mut protected = None;
    for candidate in candidates {
        match fetch_metadata(&options.client, &candidate).await? {
            MetadataResponse::Found(value) => {
                protected = Some(value);
                break;
            }
            MetadataResponse::Status(404) => (),
            MetadataResponse::Status(status) => return Err(OAuthError::MetadataStatus(status)),
        }
    }
    let (issuer, selected_resource, resource_scopes) = if let Some(value) = protected {
        let issuer = string_list(&value, "authorization_servers")
            .and_then(|servers| servers.into_iter().next())
            .ok_or(OAuthError::InvalidMetadata("authorization_servers"))?;
        let documented = value
            .get("resource")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        (
            issuer,
            select_resource_indicator(resource, documented, options.allow_loopback_http)?,
            string_list(&value, "scopes_supported"),
        )
    } else {
        (
            origin,
            select_resource_indicator(resource, None, options.allow_loopback_http)?,
            None,
        )
    };
    let issuer_url = parse_oauth_url(&issuer, "authorization server", options.allow_loopback_http)?;
    let origin = issuer_url.origin().ascii_serialization();
    let path = issuer_url.path().trim_end_matches('/');
    let candidates = if path.is_empty() {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server"),
            format!("{origin}/.well-known/openid-configuration"),
        ]
    } else {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server{path}"),
            format!("{origin}/.well-known/openid-configuration{path}"),
            format!("{origin}{path}/.well-known/openid-configuration"),
        ]
    };
    for candidate in candidates {
        match fetch_metadata(&options.client, &candidate).await? {
            MetadataResponse::Found(value) => {
                return parse_authorization_metadata(
                    &value,
                    &issuer,
                    selected_resource,
                    resource_scopes,
                    options.allow_loopback_http,
                );
            }
            MetadataResponse::Status(status) if (400..500).contains(&status) => (),
            MetadataResponse::Status(status) => return Err(OAuthError::MetadataStatus(status)),
        }
    }
    Err(OAuthError::InvalidMetadata(
        "authorization server metadata not found",
    ))
}

fn parse_authorization_metadata(
    value: &Value,
    issuer: &str,
    resource: String,
    resource_scopes_supported: Option<Vec<String>>,
    allow_loopback_http: bool,
) -> Result<OAuthServerMetadata, OAuthError> {
    let actual_issuer = string_field(value, "issuer")?;
    parse_oauth_url(actual_issuer, "issuer", allow_loopback_http)?;
    if actual_issuer != issuer {
        return Err(OAuthError::IssuerMismatch);
    }
    let endpoint = |name| {
        parse_oauth_url(string_field(value, name)?, name, allow_loopback_http)
            .map(|url| url.to_string())
    };
    let registration_endpoint = value
        .get("registration_endpoint")
        .and_then(Value::as_str)
        .filter(|endpoint| !endpoint.is_empty())
        .map(|endpoint| {
            parse_oauth_url(endpoint, "registration_endpoint", allow_loopback_http)
                .map(|url| url.to_string())
        })
        .transpose()?;
    Ok(OAuthServerMetadata {
        issuer: issuer.to_owned(),
        authorization_endpoint: endpoint("authorization_endpoint")?,
        token_endpoint: endpoint("token_endpoint")?,
        registration_endpoint,
        authorization_response_iss_parameter_supported: value
            .get("authorization_response_iss_parameter_supported")
            == Some(&Value::Bool(true)),
        code_challenge_methods_supported: string_list(value, "code_challenge_methods_supported"),
        scopes_supported: string_list(value, "scopes_supported"),
        resource_scopes_supported,
        client_id_metadata_document_supported: value.get("client_id_metadata_document_supported")
            == Some(&Value::Bool(true)),
        token_endpoint_auth_methods_supported: string_list(
            value,
            "token_endpoint_auth_methods_supported",
        ),
        resource,
    })
}
