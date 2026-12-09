//! Port of `packages/mcp-client-core/src/mcp-oauth/resource-indicator.ts`.

use super::{error::OAuthError, url::parse_oauth_url};

fn normalized(url: &url::Url) -> String {
    let mut copy = url.clone();
    copy.set_query(None);
    copy.set_fragment(None);
    let mut resource = copy.to_string();
    if resource.ends_with('/') {
        resource.pop();
    }
    resource
}

pub fn get_resource_indicator(server_url: &str) -> Result<String, OAuthError> {
    let url = url::Url::parse(server_url).map_err(|source| OAuthError::InvalidUrl {
        field: "resource server",
        source,
    })?;
    Ok(normalized(&url))
}

pub fn select_resource_indicator(
    server_url: &str,
    documented_resource: Option<&str>,
    allow_loopback_http: bool,
) -> Result<String, OAuthError> {
    let requested = parse_oauth_url(server_url, "resource server", allow_loopback_http)?;
    let Some(documented) = documented_resource else {
        return get_resource_indicator(server_url);
    };
    let configured = parse_oauth_url(documented, "documented resource", allow_loopback_http)?;
    if configured.fragment().is_some() {
        return Err(OAuthError::InvalidMetadata(
            "documented resource must not carry a fragment",
        ));
    }
    if configured
        .query()
        .is_some_and(|query| Some(query) != requested.query())
    {
        return Err(OAuthError::ResourceMismatch);
    }
    if requested.origin() != configured.origin() {
        return Err(OAuthError::ResourceMismatch);
    }
    let mut requested_path = requested.path().to_owned();
    if !requested_path.ends_with('/') {
        requested_path.push('/');
    }
    let mut configured_path = configured.path().to_owned();
    if !configured_path.ends_with('/') {
        configured_path.push('/');
    }
    if configured_path.ends_with("//") || !requested_path.starts_with(&configured_path) {
        return Err(OAuthError::ResourceMismatch);
    }
    Ok(normalized(&configured))
}

#[cfg(test)]
#[path = "resource_indicator_tests.rs"]
mod tests;
