//! Port of `packages/mcp-client-core/src/skill-mcp-manager/connection.ts`.

use super::{
    connection_type::{ConnectionType, get_connection_type},
    environment_grant_policy::EnvironmentGrantPolicy,
    policy_connection::connect_with_policy_signal,
    types::{
        Environment, ManagedClient, McpClient, PendingConnection, SharedState, SkillMcpClientInfo,
    },
};
use serde_json::Value;
use std::{sync::Arc, time::Instant};
use tokio::sync::watch;

#[derive(Clone)]
struct ReconnectContext {
    scopes: Arc<std::sync::Mutex<Vec<String>>>,
    shutdown: u64,
    disconnect: u64,
}

/// Writes the scopes accumulated by step-up into the resolved OAuth config, after the policy
/// digest was taken from the declaration, so a reconnect signs in with them.
fn apply_scopes(config: &mut Value, scopes: &std::sync::Mutex<Vec<String>>) {
    if !config.get("oauth").is_some_and(Value::is_object) {
        return;
    }
    let scopes = scopes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if !scopes.is_empty() {
        config["oauth"]["scopes"] = serde_json::json!(scopes);
    }
}

struct ConnectOptions<'a> {
    explicit: &'a Environment,
    cdp_url: Option<&'a str>,
    reconnect: Option<ReconnectContext>,
}

pub async fn get_or_create_client(
    state: &SharedState,
    policy: &Arc<EnvironmentGrantPolicy>,
    base_key: String,
    info: &SkillMcpClientInfo,
    raw: &Value,
    explicit: &Environment,
    cdp_url: Option<&str>,
) -> super::Result<Arc<McpClient>> {
    get_or_create_client_inner(
        state,
        policy,
        base_key,
        info,
        raw,
        ConnectOptions {
            explicit,
            cdp_url,
            reconnect: None,
        },
    )
    .await
}

async fn get_or_create_client_inner(
    state: &SharedState,
    policy: &Arc<EnvironmentGrantPolicy>,
    base_key: String,
    info: &SkillMcpClientInfo,
    raw: &Value,
    options: ConnectOptions<'_>,
) -> super::Result<Arc<McpClient>> {
    let ConnectOptions {
        explicit,
        cdp_url,
        reconnect,
    } = options;
    let (shutdown, disconnect) = {
        let state = state.lock().await;
        if state.disposed {
            return Err("MCP manager has been shut down".into());
        }
        let generation = (
            state.shutdown_generation,
            *state
                .disconnected_sessions
                .get(&info.session_id)
                .unwrap_or(&0),
        );
        if reconnect
            .as_ref()
            .is_some_and(|previous| (previous.shutdown, previous.disconnect) != generation)
        {
            return Err("Session disconnected before MCP reauthorization completed.".into());
        }
        generation
    };
    let mut info = info.clone();
    let mut config = raw.clone();
    if let Some(revalidate) = &info.revalidate_declaration {
        let current = revalidate()
            .await?
            .ok_or("The MCP declaration is no longer available.")?;
        config = current.config;
        info.source_path = Some(current.source_path);
        info.source_kind = Some(current.source_kind);
    }
    let declaration = config.clone();
    let explicit = explicit.clone();
    let cdp_url = cdp_url.map(str::to_owned);
    let prepared = policy.prepare(&info, &config, &explicit).await;
    let key = prepared
        .as_ref()
        .map(|p| format!("{base_key}::identity={}::policy={}", p.identity, p.digest))
        .unwrap_or_else(|| base_key.clone());
    let token = uuid::Uuid::new_v4().to_string();
    let (sender, receiver) = watch::channel(None);
    let mut pending = {
        let mut state = state.lock().await;
        if state.disposed
            || state.shutdown_generation != shutdown
            || *state
                .disconnected_sessions
                .get(&info.session_id)
                .unwrap_or(&0)
                != disconnect
        {
            return Err("Session disconnected during MCP policy resolution.".into());
        }
        // The GET owns a legacy SSE session. Never reuse its advertised endpoint
        // after EOF; only a subsequent operation may establish a new session.
        if state
            .clients
            .get(&key)
            .is_some_and(|entry| entry.client.is_legacy_sse() && *entry.client.closed.borrow())
        {
            state.clients.remove(&key);
        }
        if let Some(existing) = state.clients.get_mut(&key) {
            existing.last_used_at = Instant::now();
            return Ok(existing.client.clone());
        }
        if let Some(pending) = state.pending_connections.get(&key) {
            Some(pending.result.clone())
        } else {
            state.pending_connections.insert(
                key.clone(),
                PendingConnection {
                    token: token.clone(),
                    result: receiver,
                },
            );
            None
        }
    };
    if let Some(receiver) = pending.as_mut() {
        loop {
            if let Some(result) = receiver.borrow().clone() {
                return result;
            }
            receiver
                .changed()
                .await
                .map_err(|_| "MCP connection task ended".to_owned())?;
        }
    }
    if let Some(prepared) = &prepared {
        config = prepared.config.clone();
    } else {
        config=claude_code_compat_core::features::claude_code_mcp_loader::env_expander::expand_env_vars_in_object(&config,claude_code_compat_core::features::claude_code_mcp_loader::env_expander::ExpandEnvVarsOptions {trusted:!super::project_env_policy::uses_project_environment(&info)});
    }
    if let Some(cdp) = cdp_url.as_deref() {
        let mut args = config["args"].as_array().cloned().unwrap_or_default();
        args.push(Value::String("--cdp-endpoint".into()));
        args.push(Value::String(cdp.into()));
        config["args"] = Value::Array(args);
    }
    let scopes = reconnect
        .map(|previous| previous.scopes)
        .unwrap_or_else(|| {
            Arc::new(std::sync::Mutex::new(
                config["oauth"]["scopes"]
                    .as_array()
                    .map(|scopes| {
                        scopes
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
            ))
        });
    apply_scopes(&mut config, &scopes);
    let reconnect = ReconnectContext {
        scopes,
        shutdown,
        disconnect,
    };
    // Spawn independently of the caller: cancelling one waiter must not strand pending peers.
    let state = state.clone();
    let policy = policy.clone();
    let mut result_receiver = sender.subscribe();
    tokio::spawn(async move {
        let result = async {
            let era_key = super::protocol_transport::config_key(&info, &config);
            let materialize = async {
                match get_connection_type(&config) {
                    Some(ConnectionType::Stdio) => super::stdio_client::create_stdio_client(
                        &info,
                        &config,
                        prepared.as_ref().map(|p| &p.environment),
                    )
                    .await,
                    Some(ConnectionType::Http) => {
                        super::http_client::create_http_client(&info, &config).await
                    }
                    None => Err(format!("MCP server {:?} has no valid connection configuration: specify a URL or command in skill {:?}.", info.server_name, info.skill_name)),
                }
            };
            let client = match super::policy_connection::await_policy_signal(
                materialize,
                prepared.as_ref().map(|p| p.signal.clone()),
            )
            .await {
                Ok(client) => client,
                Err(error) => {
                    super::protocol_transport::forget(era_key.as_deref());
                    return Err(error);
                }
            };
            if config.get("oauth").is_some() {
                client
                    .set_auth_challenge_handler(Arc::new(SkillStepUp {
                        state: Arc::downgrade(&state),
                        policy: Arc::downgrade(&policy),
                        info: info.clone(),
                        config: std::sync::Mutex::new(config.clone()),
                        declaration: declaration.clone(),
                        explicit: explicit.clone(),
                        cdp_url: cdp_url.clone(),
                        base_key: base_key.clone(),
                        reconnect: reconnect.clone(),
                        key: key.clone(),
                    }))
                    .await;
            }
            let connected =
                connect_with_policy_signal(&client, prepared.as_ref().map(|p| p.signal.clone()))
                    .await;
            super::protocol_transport::record_connection(era_key, &client, connected.is_ok());
            if let Err(error) = connected {
                if let Err(close_error) = client.close().await {
                    eprintln!(
                        "MCP failed connection cleanup: {}",
                        super::error_redaction::redact_error(&close_error.to_string())
                    );
                }
                return Err(error);
            }
            let policy_changed = if let Some(p) = &prepared {
                policy.version(&p.identity).await != p.version
            } else {
                false
            };
            let mut locked = state.lock().await;
            let stale = locked
                .pending_connections
                .get(&key)
                .is_none_or(|p| p.token != token)
                || locked.shutdown_generation != shutdown
                || *locked
                    .disconnected_sessions
                    .get(&info.session_id)
                    .unwrap_or(&0)
                    != disconnect
                || policy_changed;
            if stale {
                drop(locked);
                if let Err(error) = client.close().await {
                    eprintln!(
                        "MCP stale connection cleanup: {}",
                        super::error_redaction::redact_error(&error.to_string())
                    );
                }
                return Err("MCP connection superseded or policy/session changed.".into());
            }
            locked.clients.insert(
                key.clone(),
                ManagedClient {
                    client: client.clone(),
                    skill_name: info.skill_name,
                    last_used_at: Instant::now(),
                    identity: prepared.as_ref().map(|p| p.identity.clone()),
                },
            );
            Ok(client)
        }
        .await
        .map_err(|error| super::error_redaction::redact_error(&error));
        let mut state = state.lock().await;
        if state
            .pending_connections
            .get(&key)
            .is_some_and(|p| p.token == token)
        {
            state.pending_connections.remove(&key);
        }
        sender.send_replace(Some(result));
    });
    loop {
        if let Some(result) = result_receiver.borrow().clone() {
            return result;
        }
        result_receiver
            .changed()
            .await
            .map_err(|_| "MCP connection task ended".to_owned())?;
    }
}
pub async fn get_or_create_client_with_retry_impl(
    state: &SharedState,
    policy: &Arc<EnvironmentGrantPolicy>,
    key: String,
    info: &SkillMcpClientInfo,
    config: &Value,
    env: &Environment,
    cdp: Option<&str>,
) -> super::Result<Arc<McpClient>> {
    match get_or_create_client(state, policy, key.clone(), info, config, env, cdp).await {
        Ok(client) => Ok(client),
        Err(error) => {
            if super::cleanup::force_reconnect(state, &key).await {
                get_or_create_client(state, policy, key, info, config, env, cdp).await
            } else {
                Err(error)
            }
        }
    }
}

struct SkillStepUp {
    state: std::sync::Weak<tokio::sync::Mutex<super::types::SkillMcpManagerState>>,
    policy: std::sync::Weak<EnvironmentGrantPolicy>,
    info: SkillMcpClientInfo,
    config: std::sync::Mutex<Value>,
    declaration: Value,
    explicit: Environment,
    cdp_url: Option<String>,
    base_key: String,
    reconnect: ReconnectContext,
    key: String,
}
impl maho_ext_mcp::auth::challenge::McpAuthChallengeHandler for SkillStepUp {
    fn reauthorize(
        &self,
        required: Vec<String>,
    ) -> futures::future::BoxFuture<'_, Result<(), maho_ext_mcp::errors::McpError>> {
        let scopes = {
            let mut scopes = self
                .reconnect
                .scopes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *scopes = super::oauth_compat::merge_scopes(&scopes, &required);
            scopes.clone()
        };
        let config = {
            let mut config = self
                .config
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            config["oauth"]["scopes"] = serde_json::json!(scopes);
            config.clone()
        };
        let info = self.info.clone();
        Box::pin(async move {
            let root = super::env_grants_store::resolve_grants_store_path(None)
                .parent()
                .expect("config directory")
                .to_path_buf();
            super::http_client::login(&info, &config, &root)
                .await
                .map_err(|e| {
                    maho_ext_mcp::errors::McpError::new(
                        maho_ext_mcp::errors::McpErrorKind::Auth,
                        super::error_redaction::redact_error(&e),
                    )
                })
        })
    }
    fn renew(
        &self,
    ) -> futures::future::BoxFuture<'_, Result<Arc<McpClient>, maho_ext_mcp::errors::McpError>>
    {
        let state = self.state.upgrade();
        let policy = self.policy.upgrade();
        let info = self.info.clone();
        let declaration = self.declaration.clone();
        let explicit = self.explicit.clone();
        let cdp_url = self.cdp_url.clone();
        let base_key = self.base_key.clone();
        let reconnect = self.reconnect.clone();
        let key = self.key.clone();
        Box::pin(async move {
            let state = state.ok_or_else(|| {
                maho_ext_mcp::errors::McpError::new(
                    maho_ext_mcp::errors::McpErrorKind::Connect,
                    "MCP manager disposed",
                )
            })?;
            let policy = policy.ok_or_else(|| {
                maho_ext_mcp::errors::McpError::new(
                    maho_ext_mcp::errors::McpErrorKind::Connect,
                    "MCP policy disposed",
                )
            })?;
            let session = info.session_id.clone();
            let generation = (reconnect.shutdown, reconnect.disconnect);
            let current = super::cleanup::force_reconnect_when(&state, &key, |locked| {
                !locked.disposed
                    && (
                        locked.shutdown_generation,
                        *locked.disconnected_sessions.get(&session).unwrap_or(&0),
                    ) == generation
            })
            .await;
            if current.is_none() {
                return Err(maho_ext_mcp::errors::McpError::new(
                    maho_ext_mcp::errors::McpErrorKind::Connect,
                    "Session disconnected before MCP reauthorization completed.",
                ));
            }
            let reconnect: futures::future::BoxFuture<'_, super::Result<Arc<McpClient>>> =
                Box::pin(get_or_create_client_inner(
                    &state,
                    &policy,
                    base_key,
                    &info,
                    &declaration,
                    ConnectOptions {
                        explicit: &explicit,
                        cdp_url: cdp_url.as_deref(),
                        reconnect: Some(reconnect),
                    },
                ));
            reconnect.await.map_err(|error| {
                maho_ext_mcp::errors::McpError::new(
                    maho_ext_mcp::errors::McpErrorKind::Connect,
                    error,
                )
            })
        })
    }
}

#[cfg(test)]
#[path = "connection_tests.rs"]
mod tests;
