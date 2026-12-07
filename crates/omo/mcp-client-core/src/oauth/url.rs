use super::error::OAuthError;

pub fn parse_oauth_url(
    value: &str,
    field: &'static str,
    allow_loopback_http: bool,
) -> Result<url::Url, OAuthError> {
    let parsed =
        url::Url::parse(value).map_err(|source| OAuthError::InvalidUrl { field, source })?;
    let loopback = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if parsed.scheme() != "https" && !(allow_loopback_http && parsed.scheme() == "http" && loopback)
    {
        return Err(OAuthError::InsecureUrl(field));
    }
    Ok(parsed)
}
