use super::{error::OAuthError, url::parse_oauth_url};

pub fn get_resource_indicator(server_url: &str) -> Result<String, OAuthError> {
    let mut url = url::Url::parse(server_url).map_err(|source| OAuthError::InvalidUrl {
        field: "resource server",
        source,
    })?;
    url.set_query(None);
    url.set_fragment(None);
    let mut resource = url.to_string();
    if resource.ends_with('/') {
        resource.pop();
    }
    Ok(resource)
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
    let requested_path = requested.path();
    let configured_path = configured.path();
    if requested.origin() != configured.origin() || requested_path.len() < configured_path.len() {
        return Err(OAuthError::ResourceMismatch);
    }
    let requested_path = if requested_path.ends_with('/') {
        requested_path.to_owned()
    } else {
        format!("{requested_path}/")
    };
    let configured_path = if configured_path.ends_with('/') {
        configured_path.to_owned()
    } else {
        format!("{configured_path}/")
    };
    if !requested_path.starts_with(&configured_path) {
        return Err(OAuthError::ResourceMismatch);
    }
    Ok(documented.to_owned())
}
