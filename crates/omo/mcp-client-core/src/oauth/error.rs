use std::sync::Arc;

#[derive(Debug, Clone, thiserror::Error)]
pub enum OAuthError {
    #[error("OAuth HTTP request failed")]
    Http(#[source] Arc<reqwest::Error>),
    #[error("invalid OAuth URL in {field}")]
    InvalidUrl {
        field: &'static str,
        #[source]
        source: url::ParseError,
    },
    #[error("OAuth URL in {0} must use HTTPS")]
    InsecureUrl(&'static str),
    #[error("OAuth metadata request failed with HTTP status {0}")]
    MetadataStatus(u16),
    #[error("OAuth metadata is invalid: {0}")]
    InvalidMetadata(&'static str),
    #[error("OAuth authorization server issuer does not match discovery")]
    IssuerMismatch,
    #[error("OAuth protected resource does not cover the requested server")]
    ResourceMismatch,
    #[error("OAuth discovery task failed")]
    DiscoveryTask,
    #[error("OAuth credential storage failed")]
    Storage(#[source] Arc<std::io::Error>),
    #[error("OAuth credential data is invalid")]
    StorageJson(#[source] Arc<serde_json::Error>),
    #[error("existing MCP credential storage failed")]
    ExistingStore(#[source] Arc<maho_ext_mcp::auth::token_store::TokenStoreError>),
    #[error("OAuth token request was rejected with HTTP status {status}")]
    TokenRejected {
        status: u16,
        oauth_error: Option<String>,
    },
    #[error("OAuth token response is invalid: {0}")]
    InvalidToken(&'static str),
    #[error("OAuth callback was rejected")]
    CallbackRejected,
    #[error("OAuth callback timed out")]
    CallbackTimeout,
    #[error("OAuth callback server stopped unexpectedly")]
    CallbackStopped,
    #[error("OAuth authorization state did not match")]
    StateMismatch,
    #[error("OAuth authorization server does not support PKCE S256")]
    PkceUnsupported,
    #[error("OAuth client secret is missing for client_secret authentication")]
    MissingSecret,
    #[error("OAuth token endpoint supports no authentication method this client can use")]
    UnsupportedTokenAuth,
    #[error("OAuth client registration is unavailable")]
    NoClient,
    #[error("OAuth credentials require a new authorization")]
    NeedsAuthorization,
    #[error("secure random generation failed")]
    Random,
    #[error("existing MCP OAuth operation failed")]
    ExistingAuth(#[source] Arc<maho_ext_mcp::auth::oauth::OAuthRequestError>),
}

impl From<reqwest::Error> for OAuthError {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(Arc::new(error))
    }
}

impl From<std::io::Error> for OAuthError {
    fn from(error: std::io::Error) -> Self {
        Self::Storage(Arc::new(error))
    }
}

impl From<serde_json::Error> for OAuthError {
    fn from(error: serde_json::Error) -> Self {
        Self::StorageJson(Arc::new(error))
    }
}

impl From<maho_ext_mcp::auth::token_store::TokenStoreError> for OAuthError {
    fn from(error: maho_ext_mcp::auth::token_store::TokenStoreError) -> Self {
        Self::ExistingStore(Arc::new(error))
    }
}

impl From<maho_ext_mcp::auth::oauth::OAuthRequestError> for OAuthError {
    fn from(error: maho_ext_mcp::auth::oauth::OAuthRequestError) -> Self {
        Self::ExistingAuth(Arc::new(error))
    }
}
