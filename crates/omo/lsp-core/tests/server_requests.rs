use crate::support;

use serde_json::{Value, json};
use support::*;

/// Has the fixture server send one request to omo right after `initialized` and returns omo's recorded reply.
async fn reply_to(method: &str, params: Value) -> (Value, String) {
    let (_transport, context) = make_bare_connection(json!({
        "serverRequestsOnInitialized": [{ "method": method, "params": params }],
    }))
    .await;
    let replies = wait_for_event_count(
        &context.events,
        |event| is_event(event, "clientResponse", method),
        1,
    )
    .await;
    (
        replies.into_iter().next().expect("recorded reply"),
        context.workspace.clone(),
    )
}

#[tokio::test]
async fn configuration_items_resolve_to_settings_values_or_null_for_absent_sections() {
    // given (#16501): unknown, known, nested and unscoped sections.
    let (reply, _workspace) = reply_to(
        "workspace/configuration",
        json!({ "items": [
            { "section": "csharp|code_style.formatting.indentation_and_spacing.tab_width" },
            { "section": "json" },
            { "section": "json.validate.enable" },
            { "section": "json.format" },
            { "scopeUri": "file:///workspace/source.ts" },
        ] }),
    )
    .await;

    // then: each slot is the settings value at that path, null when absent, the whole settings when unscoped.
    assert_eq!(reply["error"], Value::Null);
    assert_eq!(
        reply["result"],
        json!([
            null,
            { "validate": { "enable": true } },
            true,
            null,
            { "json": { "validate": { "enable": true } } },
        ])
    );
}

#[tokio::test]
async fn workspace_folders_request_returns_the_folder_sent_at_initialize() {
    let (reply, workspace) = reply_to("workspace/workspaceFolders", Value::Null).await;

    assert_eq!(reply["error"], Value::Null);
    // Contract (upstream `workspaceFoldersFor`): the handler derives the URI from the configured
    // root exactly as initialize did, without a filesystem canonicalization round-trip.
    let expected_uri = lsp_core::file_uri(&workspace);
    assert_eq!(
        reply["result"],
        json!([{ "uri": expected_uri, "name": "workspace" }])
    );
}

#[tokio::test]
async fn advertised_and_ui_requests_are_answered_null_instead_of_method_not_found() {
    for (method, params) in [
        (
            "client/registerCapability",
            json!({ "registrations": [{ "id": "watch", "method": "workspace/didChangeWatchedFiles" }] }),
        ),
        (
            "client/unregisterCapability",
            json!({ "unregisterations": [{ "id": "watch", "method": "workspace/didChangeWatchedFiles" }] }),
        ),
        (
            "window/workDoneProgress/create",
            json!({ "token": "startup" }),
        ),
        (
            "window/showMessageRequest",
            json!({ "type": 3, "message": "Restore packages?", "actions": [{ "title": "Yes" }] }),
        ),
    ] {
        let (reply, _workspace) = reply_to(method, params).await;
        assert_eq!(reply["error"], Value::Null, "{method}");
        assert_eq!(reply["result"], Value::Null, "{method}");
    }
}
