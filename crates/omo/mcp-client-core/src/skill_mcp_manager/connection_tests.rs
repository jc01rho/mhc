//! Tests for `packages/mcp-client-core/src/skill-mcp-manager/connection.ts`.

use super::{ConnectOptions, ReconnectContext, get_or_create_client_inner};
use crate::skill_mcp_manager::{
    SkillMcpClientInfo, SkillMcpManager, manager::build_skill_mcp_client_key, types::Environment,
};
use serde_json::json;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, time::timeout};

#[tokio::test]
async fn reauthorization_does_not_reopen_a_disconnected_session() {
    let root = tempfile::tempdir().expect("config root");
    let manager = SkillMcpManager::new(Some(root.path()), None, None);
    let info = SkillMcpClientInfo {
        session_id: "disconnected".into(),
        skill_name: "fixture".into(),
        server_name: "fixture".into(),
        scope: Some("user".into()),
        ..Default::default()
    };
    let previous = ReconnectContext {
        scopes: Arc::new(Mutex::new(Vec::new())),
        shutdown: 0,
        disconnect: 0,
    };
    manager.disconnect_session(&info.session_id).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let config = json!({"type":"http","url":format!("http://{}/mcp", listener.local_addr().expect("address"))});
    let explicit = Environment::new();
    let result = timeout(Duration::from_secs(5), async {
        tokio::select! {
            incoming = listener.accept() => panic!("disconnected session opened a connection: {incoming:?}"),
            result = get_or_create_client_inner(
                &manager.state,
                &manager.environment_policy,
                build_skill_mcp_client_key(&info, None),
                &info,
                &config,
                ConnectOptions { explicit: &explicit, cdp_url: None, reconnect: Some(previous) },
            ) => result.map(|_| ()),
        }
    })
    .await
    .expect("reauthorization completed");
    assert!(result.is_err());
    assert!(manager.state.lock().await.clients.is_empty());
    manager.disconnect_all().await;
}
