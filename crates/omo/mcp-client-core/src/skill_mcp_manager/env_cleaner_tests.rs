//! Tests for `packages/mcp-client-core/src/skill-mcp-manager/env-cleaner.ts`.

use super::create_clean_mcp_environment;
use crate::skill_mcp_manager::types::Environment;

fn env(entries: &[(&str, &str)]) -> Environment {
    entries
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn drops_package_manager_and_secret_variables_but_keeps_declared_ones() {
    let ambient = env(&[
        ("PATH", "/usr/bin"),
        ("NPM_CONFIG_REGISTRY", "https://registry.example"),
        ("pnpm_home", "/pnpm"),
        ("YARN_CACHE", "/yarn"),
        ("NO_UPDATE_NOTIFIER", "1"),
        ("OPENAI_API_KEY", "ambient"),
        ("SERVICE_TOKEN", "ambient"),
        ("AZURE_TENANT", "ambient"),
    ]);
    let declared = env(&[("SERVICE_TOKEN", "declared")]);
    assert_eq!(
        create_clean_mcp_environment(&declared, &ambient),
        env(&[("PATH", "/usr/bin"), ("SERVICE_TOKEN", "declared")])
    );
}
