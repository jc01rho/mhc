//! Port of senpi test/mcp/request-timeout-progress.test.ts (senpi#7856, D-29), legacy era: a tool call's request
//! timeout restarts on each progress report, a silent call is cancelled at the request timeout, and a call that
//! reports progress forever ends at ten times the request timeout. Time is the behaviour under test; the request
//! timeout is scaled down from the 60 s default so the margins stay wide.
use axum::{
    Json, Router,
    body::Body,
    http::{StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::post,
};
use maho_ext_mcp::{
    catalog::McpToolCatalogEntry,
    config_schema::{Auth, McpServerConfig, Transport},
    connection::ServerConnection,
    expose::call::call_mcp_tool,
    log::McpLogger,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const REQUEST_TIMEOUT: Duration = Duration::from_millis(300);

fn progress_event(token: &Value, progress: u64) -> String {
    format!(
        "data: {}\n\n",
        json!({"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":token,"progress":progress}})
    )
}

/// The tool named in the call decides its pace: `steady` reports every 100 ms and answers after 7 reports, `silent`
/// never writes, `forever` reports every 50 ms and never answers.
fn tool_call_stream(name: &str, id: Value, token: Value) -> Response {
    let (every, reports) = match name {
        "steady" => (Duration::from_millis(100), Some(7)),
        "forever" => (Duration::from_millis(50), None),
        _ => (Duration::from_secs(3600), None),
    };
    let stream = futures::stream::unfold(0u64, move |sent| {
        let (id, token) = (id.clone(), token.clone());
        async move {
            if reports == Some(sent) {
                return None;
            }
            tokio::time::sleep(every).await;
            let chunk = if reports == Some(sent + 1) {
                format!(
                    "{}data: {}\n\n",
                    progress_event(&token, sent + 1),
                    json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"done"}]}})
                )
            } else {
                progress_event(&token, sent + 1)
            };
            Some((Ok::<_, std::io::Error>(chunk), sent + 1))
        }
    });
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn serve() -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let methods = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = methods.clone();
    let app = Router::new().route(
        "/mcp",
        post(move |Json(request): Json<Value>| {
            let seen = seen.clone();
            async move {
                let method = request["method"].as_str().unwrap_or_default().to_owned();
                seen.lock().unwrap().push(method.clone());
                if request.get("id").is_none() {
                    return StatusCode::ACCEPTED.into_response();
                }
                let id = request["id"].clone();
                let result = match method.as_str() {
                    "server/discover" => {
                        return Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}))
                            .into_response();
                    }
                    "initialize" => {
                        json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"pace","version":"1"}})
                    }
                    "tools/call" => {
                        let name = request["params"]["name"].as_str().unwrap_or_default();
                        let token = request["params"]["_meta"]["progressToken"].clone();
                        return tool_call_stream(name, id, token);
                    }
                    _ => json!({}),
                };
                Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{address}/mcp"), methods, task)
}

async fn entry(url: String, root: &std::path::Path, tool: &str) -> McpToolCatalogEntry {
    let connection = ServerConnection::new(
        "pace",
        McpServerConfig {
            enabled: Some(true),
            transport: Some(Transport::Http),
            url: Some(url),
            auth: Some(Auth::Disabled(false)),
            connect_timeout_ms: Some(5000.0),
            ..Default::default()
        },
        None,
        Arc::new(Mutex::new(McpLogger::new("pace", root, None).unwrap())),
    );
    connection.connect().await.unwrap();
    McpToolCatalogEntry {
        server: "pace".into(),
        tool: tool.into(),
        schema: json!({"type":"object"}),
        output_schema: None,
        modern: false,
        description: None,
        annotations: None,
        request_timeout: REQUEST_TIMEOUT,
        client: None,
        runtime: None,
        connection: Some(connection),
        ensure_connected: None,
        ensure_fresh: None,
        agent_dir: None,
        artifacts: None,
        output_guard: None,
        request_origin: None,
        invocation: None,
    }
}

// request-timeout-progress.test.ts "lets a call that reports progress every 20 s finish after 70 s with default
// settings": each report restarts the request timeout.
#[tokio::test]
async fn a_call_that_reports_progress_outlives_its_request_timeout() {
    let (url, methods, server) = serve().await;
    let root = tempfile::tempdir().unwrap();
    let entry = entry(url, root.path(), "steady").await;
    let started = Instant::now();
    let result = call_mcp_tool(
        &entry,
        json!({}),
        "call",
        &maho_ext_api::AbortSignal::default(),
        None,
    )
    .await
    .expect("the reporting call finishes");
    assert!(started.elapsed() > REQUEST_TIMEOUT * 2);
    assert_eq!(result["content"][0]["text"], "done");
    assert!(
        !methods
            .lock()
            .unwrap()
            .iter()
            .any(|method| method == "notifications/cancelled")
    );
    server.abort();
}

// request-timeout-progress.test.ts "cancels a call that stays silent at the 60 s default" and "rejects a timed-out
// call without sending it a second time".
#[tokio::test]
async fn a_silent_call_is_cancelled_at_its_request_timeout_and_never_resent() {
    let (url, methods, server) = serve().await;
    let root = tempfile::tempdir().unwrap();
    let entry = entry(url, root.path(), "silent").await;
    let started = Instant::now();
    let error = call_mcp_tool(
        &entry,
        json!({}),
        "call",
        &maho_ext_api::AbortSignal::default(),
        None,
    )
    .await
    .expect_err("the silent call times out");
    let elapsed = started.elapsed();
    assert!(elapsed >= REQUEST_TIMEOUT, "{elapsed:?}");
    assert!(elapsed < REQUEST_TIMEOUT * 10, "{elapsed:?}");
    assert!(error.to_string().contains("timed out"), "{error}");
    let methods = methods.lock().unwrap().clone();
    assert_eq!(
        methods
            .iter()
            .filter(|method| *method == "tools/call")
            .count(),
        1
    );
    assert!(
        methods
            .iter()
            .any(|method| method == "notifications/cancelled")
    );
    server.abort();
}

// request-timeout-progress.test.ts "cancels a call that reports progress forever at the 600 s total cap".
#[tokio::test]
async fn a_call_that_reports_progress_forever_ends_at_ten_request_timeouts() {
    let (url, _methods, server) = serve().await;
    let root = tempfile::tempdir().unwrap();
    let entry = entry(url, root.path(), "forever").await;
    let started = Instant::now();
    let error = call_mcp_tool(
        &entry,
        json!({}),
        "call",
        &maho_ext_api::AbortSignal::default(),
        None,
    )
    .await
    .expect_err("the total cap ends the call");
    assert!(started.elapsed() >= REQUEST_TIMEOUT * 10);
    assert!(error.to_string().contains("timed out"), "{error}");
    server.abort();
}

// config.test.ts: the default request timeout is 60 seconds.
#[test]
fn the_default_request_timeout_is_60_seconds() {
    let config = maho_ext_mcp::config::normalize_server(McpServerConfig::default());
    assert_eq!(config.request_timeout_ms, Some(60_000.0));
}
