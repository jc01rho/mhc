//! Port of `packages/mcp-client-core/src/skill-mcp-manager/header-mismatch-retry.ts`.

use maho_ext_mcp::{
    errors::McpError, modern::wire::HEADER_MISMATCH, request_origin::McpRequestOptions,
    transport_sdk::McpClient,
};
use serde_json::{Value, json};
use std::time::Duration;

pub(super) struct Call<'a> {
    pub client: &'a McpClient,
    pub params: &'a Value,
    pub timeout: Duration,
    pub options: &'a McpRequestOptions,
}

fn remote_code(error: &McpError) -> Option<i64> {
    let cause = error.cause.as_deref()?;
    cause
        .get("code")
        .and_then(Value::as_i64)
        .or_else(|| cause.get("remoteCode").and_then(Value::as_i64))
}

fn aborted(call: &Call<'_>) -> bool {
    call.options
        .signal
        .as_ref()
        .is_some_and(maho_ext_api::AbortSignal::is_aborted)
}

pub(super) async fn retry(call: Call<'_>, mismatch: McpError) -> Result<Value, McpError> {
    if remote_code(&mismatch) != Some(HEADER_MISMATCH) {
        return Err(mismatch);
    }
    let Some(name) = call.params.get("name").and_then(Value::as_str) else {
        return Err(mismatch);
    };

    let mut cursor: Option<String> = None;
    let mut seen = std::collections::BTreeSet::new();
    let mut found = false;
    for _ in 0..100 {
        let params = cursor
            .as_ref()
            .map(|cursor| json!({"cursor": cursor}))
            .unwrap_or_else(|| json!({}));
        let page = match call
            .client
            .request_with_options("tools/list", params, call.timeout, call.options)
            .await
        {
            Ok(page) => page,
            Err(error) if aborted(&call) => return Err(error),
            Err(error) => {
                eprintln!(
                    "MCP catalog refresh failed: {}",
                    super::error_redaction::redact_error(&error.to_string())
                );
                return Err(mismatch);
            }
        };
        found |= page["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["name"].as_str() == Some(name)));
        cursor = page["nextCursor"]
            .as_str()
            .filter(|next| !next.is_empty() && seen.insert((*next).to_owned()))
            .map(str::to_owned);
        if cursor.is_some() {
            continue;
        }
        if !found {
            let mut unavailable = mismatch;
            unavailable.message = format!("MCP tool {name:?} is no longer available");
            return Err(unavailable);
        }
        return match call
            .client
            .request_with_options(
                "tools/call",
                call.params.clone(),
                call.timeout,
                call.options,
            )
            .await
        {
            Ok(result) => Ok(result),
            Err(error) if remote_code(&error).is_some() || aborted(&call) => Err(error),
            Err(error) => {
                eprintln!(
                    "MCP retry failed: {}",
                    super::error_redaction::redact_error(&error.to_string())
                );
                Err(mismatch)
            }
        };
    }
    Err(mismatch)
}
