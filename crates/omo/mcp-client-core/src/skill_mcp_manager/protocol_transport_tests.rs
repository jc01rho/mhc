//! Tests for `packages/mcp-client-core/src/skill-mcp-manager/protocol-transport.test.ts`.

use super::{config_key, spec_key};
use crate::skill_mcp_manager::types::SkillMcpClientInfo;
use maho_ext_mcp::transport_sdk::McpTransportSpec;
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn configuration_and_transport_share_the_same_era_identity() {
    let info = SkillMcpClientInfo {
        directory: Some("/fixture".into()),
        ..Default::default()
    };
    let config = json!({"command":"server","args":["--serve","arg"]});
    let spec = McpTransportSpec::Stdio {
        command: "server".into(),
        args: vec!["--serve".into(), "arg".into()],
        cwd: Some("/fixture".into()),
        env: BTreeMap::new(),
    };
    let key = config_key(&info, &config).expect("stdio identity");
    assert_eq!(Some(key), spec_key(&spec, false));

    let config = json!({"url":"https://example.test/mcp"});
    let spec = McpTransportSpec::Http {
        url: "https://example.test/mcp".parse().expect("URL"),
        headers: BTreeMap::new(),
    };
    let key = config_key(&info, &config).expect("HTTP identity");
    assert_eq!(Some(key), spec_key(&spec, false));
    assert_eq!(spec_key(&spec, true), None);
    assert_eq!(
        config_key(
            &info,
            &json!({"type":"sse","url":"https://example.test/mcp"})
        ),
        None
    );
}
