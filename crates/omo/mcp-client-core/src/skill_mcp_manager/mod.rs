//! Project-scoped skill MCP clients and durable environment grants.
//! Port of `packages/mcp-client-core/src/skill-mcp-manager/index.ts`.
pub mod cleanup;
pub mod connection;
pub mod connection_type;
pub mod env_cleaner;
pub mod env_grant_store;
pub mod env_grants_store;
pub mod environment_grant_policy;
pub mod error_redaction;
pub mod header_mismatch_retry;
pub mod http_client;
pub mod index;
pub mod manager;
pub mod oauth_compat;
pub mod policy_connection;
pub mod project_env_policy;
pub mod protocol_transport;
pub mod request_options;
pub mod stdio_client;
#[cfg(test)]
mod tests;
pub mod timeouts;
pub mod types;

pub use manager::{SkillMcpClientOptions, SkillMcpManager, build_skill_mcp_client_key};
pub use types::{SkillMcpClientInfo, SkillMcpServerContext};
pub type Result<T> = std::result::Result<T, String>;
