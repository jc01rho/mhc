use crate::support;

use lsp_core::LspClientOptions;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use support::*;

fn ts_capabilities() -> Value {
    json!({ "executeCommandProvider": { "commands": ["typescript.tsserverRequest"] } })
}

fn ts_options() -> LspClientOptions {
    LspClientOptions {
        diagnostics_freshness_timeout_ms: Some(3_000),
        versionless_publish_quiescence_ms: Some(10.0),
        ..default_options()
    }
}

async fn open_clean_file(
    type_script_diagnostics: Value,
    publish_trigger: Option<(&str, Value, Value)>,
) -> WorkspaceEditTestContext {
    let mut publishes = vec![json!({
        "trigger": "didOpen", "diagnostics": [], "awaitClientDelivery": true,
    })];
    if let Some((trigger, version, diagnostics)) = publish_trigger {
        publishes.push(json!({
            "trigger": trigger, "version": version, "diagnostics": diagnostics,
        }));
    }
    let context = make_client_with(
        json!({
            "capabilities": ts_capabilities(),
            "typeScriptDiagnostics": type_script_diagnostics,
            "publishDiagnostics": publishes,
        }),
        ts_options(),
    )
    .await;
    context
        .client
        .open_file(&context.source)
        .await
        .expect("open");
    let first = context
        .client
        .diagnostics(&context.source, None)
        .await
        .expect("first");
    assert_eq!(first.items, vec![]);
    assert_eq!(first.transient_error, None);
    context
}

#[tokio::test]
async fn confirms_a_newer_clean_document_without_a_second_publish() {
    let context = open_clean_file(json!({}), None).await;
    std::fs::write(&context.source, "const before = 2;\n").expect("write");

    let result = context
        .client
        .diagnostics(&context.source, None)
        .await
        .expect("diagnostics");

    assert_eq!(result.items, vec![]);
    assert_eq!(result.transient_error, None);
    let requests: Vec<Value> = read_events(&context.events)
        .into_iter()
        .filter(|event| is_event(event, "clientRequest", "workspace/executeCommand"))
        .map(|event| event["params"]["arguments"][0].clone())
        .collect();
    assert_eq!(
        Value::Array(requests),
        json!([
            "syntacticDiagnosticsSync",
            "semanticDiagnosticsSync",
            "suggestionDiagnosticsSync"
        ])
    );
    context.stop().await;
}

#[tokio::test]
async fn a_newer_check_finding_an_error_keeps_the_ordinary_timeout() {
    let context = open_clean_file(
        json!({ "semanticDiagnosticsSync": [{ "code": 2322 }] }),
        None,
    )
    .await;
    std::fs::write(&context.source, "const before: number = \"new error\";\n").expect("write");

    // Freshness is 3000ms here; the probe must fail fast on the semantic body, not wait it out.
    let result = context
        .client
        .diagnostics(&context.source, None)
        .await
        .expect("diagnostics");

    assert_eq!(
        result.transient_error.as_ref().map(|error| error.kind),
        Some("freshness_timeout")
    );
    let count = read_events(&context.events)
        .into_iter()
        .filter(|event| is_event(event, "clientRequest", "workspace/executeCommand"))
        .count();
    assert_eq!(count, 2);
    context.stop().await;
}

#[tokio::test]
async fn an_exact_version_publish_wins_even_if_confirmation_never_responds() {
    let context = open_clean_file(
        json!({ "syntacticDiagnosticsSync": "hang" }),
        Some((
            "typeScriptDiagnosticRequest",
            json!(2),
            json!([diagnostic_json("current")]),
        )),
    )
    .await;
    std::fs::write(&context.source, "const before: number = ;\n").expect("write");

    let result = context
        .client
        .diagnostics(&context.source, None)
        .await
        .expect("diagnostics");

    assert_eq!(result.items, vec![diagnostic("current")]);
    let count = read_events(&context.events)
        .into_iter()
        .filter(|event| is_event(event, "clientRequest", "workspace/executeCommand"))
        .count();
    assert_eq!(count, 1);
    context.stop().await;
}

#[tokio::test]
async fn a_clean_check_overtaken_by_a_newer_edit_does_not_return_clean() {
    let context = open_clean_file(
        json!({ "suggestionDiagnosticsSync": "releaseOnDidChange" }),
        Some(("didChange:3", json!(3), json!([diagnostic_json("current")]))),
    )
    .await;
    std::fs::write(&context.source, "const before = 2;\n").expect("write");
    let owned_client = std::sync::Arc::new(context.client);
    let pending = tokio::spawn({
        let client = owned_client.clone();
        let source = context.source.clone();
        async move { client.diagnostics(&source, None).await }
    });
    let requests = wait_for_event_count(
        &context.events,
        |event| is_event(event, "clientRequest", "workspace/executeCommand"),
        3,
    )
    .await;
    assert_eq!(requests.len(), 3);

    std::fs::write(&context.source, "const before: number = ;\n").expect("write");
    owned_client
        .open_file(&context.source)
        .await
        .expect("reopen");

    let result = pending.await.expect("join").expect("diagnostics");
    assert_eq!(result.items, vec![diagnostic("current")]);
    let cancels = wait_for_event_count(
        &context.events,
        |event| is_event(event, "clientNotification", "$/cancelRequest"),
        1,
    )
    .await;
    assert_eq!(cancels[0]["params"], json!({ "id": requests[2]["id"] }));
    owned_client.stop().await;
}
