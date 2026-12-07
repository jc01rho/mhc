//! Port of `packages/mcp-client-core/src/skill-mcp-manager/protocol-transport.ts`.

use maho_ext_mcp::{
    errors::McpError,
    modern::dispatch::{NegotiationInputs, materialize_negotiated_transport},
    transport_sdk::{McpClient, McpTransportSpec},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    future::Future,
    sync::{Arc, LazyLock, Mutex, atomic::Ordering},
};

use super::{
    connection_type::{ConnectionType, get_connection_type},
    types::SkillMcpClientInfo,
};

static LEGACY_SERVERS: LazyLock<Mutex<BTreeSet<String>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

fn fingerprint(identity: Value) -> String {
    format!("{:x}", Sha256::digest(identity.to_string().as_bytes()))
}

fn spec_key(spec: &McpTransportSpec, skill_sse: bool) -> Option<String> {
    match spec {
        McpTransportSpec::Stdio {
            command, args, cwd, ..
        } => Some(fingerprint(json!([
            "stdio",
            command,
            args,
            cwd.as_deref().unwrap_or("")
        ]))),
        McpTransportSpec::Http { url, .. } if !skill_sse => {
            Some(fingerprint(json!(["http", url.as_str()])))
        }
        McpTransportSpec::Http { .. } | McpTransportSpec::Sse { .. } => None,
    }
}

pub(super) fn config_key(info: &SkillMcpClientInfo, config: &Value) -> Option<String> {
    match get_connection_type(config)? {
        ConnectionType::Stdio => {
            let command = config["command"].as_str()?;
            let args: Vec<_> = config["args"]
                .as_array()
                .map(|args| args.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            Some(fingerprint(json!([
                "stdio",
                command,
                args,
                info.directory.as_deref().unwrap_or("")
            ])))
        }
        ConnectionType::Http if config["type"] != "sse" => {
            let url = url::Url::parse(config["url"].as_str()?).ok()?;
            Some(fingerprint(json!(["http", url.as_str()])))
        }
        ConnectionType::Http => None,
    }
}

pub(super) fn forget(key: Option<&str>) {
    if let Some(key) = key {
        LEGACY_SERVERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key);
    }
}

pub(super) fn record_connection(key: Option<String>, client: &McpClient, connected: bool) {
    let Some(key) = key else {
        return;
    };
    let mut remembered = LEGACY_SERVERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if connected && client.modern_route().is_none() {
        remembered.insert(key);
    } else {
        remembered.remove(&key);
    }
}

pub async fn materialize<F, Fut>(
    inputs: NegotiationInputs<'_>,
    server_name: &str,
    spawn: F,
) -> Result<Arc<McpClient>, McpError>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<Arc<McpClient>, McpError>>,
{
    let key = spec_key(inputs.spec, inputs.skill_sse);
    let remembered = key.as_ref().is_some_and(|key| {
        LEGACY_SERVERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(key)
    });
    if remembered {
        let client = match spawn().await {
            Ok(client) => client,
            Err(error) => {
                forget(key.as_deref());
                return Err(error);
            }
        };
        maho_ext_mcp::modern::client::create_mcp_request_client(
            &client,
            inputs.ui.as_ref(),
            inputs.readiness.as_ref(),
            inputs.elicitation_enabled,
        );
        client.protocol.legacy.store(true, Ordering::Release);
        client.protocol.resolve_stdio_diagnostics(false);
        return Ok(client);
    }
    let budget = match inputs.spec {
        McpTransportSpec::Stdio { .. } => super::timeouts::STDIO_NEGOTIATION_BUDGET,
        McpTransportSpec::Http { .. } | McpTransportSpec::Sse { .. } => {
            super::timeouts::DISCOVERY_TIMEOUT
        }
    };
    materialize_negotiated_transport(inputs, server_name, budget, spawn).await
}

#[cfg(test)]
#[path = "protocol_transport_tests.rs"]
mod tests;
