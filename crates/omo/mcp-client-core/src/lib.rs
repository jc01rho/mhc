//! Skill-scoped MCP client lifecycle (port of `packages/mcp-client-core`).

#[path = "oauth/mod.rs"]
pub mod mcp_oauth;
pub mod skill_mcp_manager;

pub use mcp_oauth as oauth;

pub use skill_mcp_manager::{
    SkillMcpClientInfo, SkillMcpClientOptions, SkillMcpManager, SkillMcpServerContext,
    build_skill_mcp_client_key,
};
