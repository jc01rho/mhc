//! Skill-scoped MCP client lifecycle (port of `packages/mcp-client-core`).

pub mod skill_mcp_manager;

pub use skill_mcp_manager::{
    SkillMcpClientInfo, SkillMcpClientOptions, SkillMcpManager, SkillMcpServerContext,
    build_skill_mcp_client_key,
};
