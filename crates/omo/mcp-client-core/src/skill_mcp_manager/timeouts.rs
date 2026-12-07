//! Port of `packages/mcp-client-core/src/skill-mcp-manager/timeouts.ts`.

use std::time::Duration;

pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
// The shared stdio probe uses at most one quarter of its supplied budget.
pub const STDIO_NEGOTIATION_BUDGET: Duration = Duration::from_secs(8);
