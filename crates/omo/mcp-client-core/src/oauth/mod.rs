pub mod discovery;
pub mod error;
pub mod resource_indicator;
pub mod schema;
pub mod scope;
pub mod step_up;
pub mod storage;
pub mod storage_index;
pub mod token_exchange;
pub mod url;

pub use maho_ext_mcp::auth::{oauth_issuer, oauth_provider, oauth_refresh, token_store};

pub use discovery::{OAuthDiscoveryOptions, OAuthServerMetadata, discover_oauth_server_metadata};
