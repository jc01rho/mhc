//! Port of `packages/mcp-client-core/src/skill-mcp-manager/env-cleaner.ts`.

use super::types::Environment;

pub fn create_clean_mcp_environment(custom: &Environment, ambient: &Environment) -> Environment {
    let mut clean = maho_ext_mcp::stdio_env::filter_host_env(ambient);
    clean.extend(custom.clone());
    clean
}

#[cfg(test)]
#[path = "env_cleaner_tests.rs"]
mod tests;
