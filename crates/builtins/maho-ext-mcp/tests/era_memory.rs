//! Port of senpi test/mcp/era-protocol-setting.test.ts, era-memory.test.ts and the D-35 silent-probe case
//! (senpi#7857): the `protocol` setting pins the revision, a connection remembers its server's era across renewals,
//! and a legacy stdio server that stops answering after the probe is restarted once without it.
use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
use maho_ext_mcp::{
    config::validate_raw,
    config_schema::{Auth, McpServerConfig, ProtocolSetting, Transport},
    connection::{ServerConnection, ServerConnectionState},
    log::McpLogger,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// An HTTP peer recording every method; `modern` answers discovery, else discovery is method-not-found (legacy).
async fn peer(modern: bool) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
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
                    "server/discover" if modern => json!({
                        "resultType": "complete",
                        "supportedVersions": ["2026-07-28"],
                        "capabilities": {"tools": {}},
                    }),
                    "server/discover" => {
                        return Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}))
                            .into_response();
                    }
                    "initialize" => {
                        json!({"protocolVersion":"2025-11-25","capabilities":{},"serverInfo":{"name":"era","version":"1"}})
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

fn http_connection(
    url: String,
    protocol: Option<ProtocolSetting>,
    root: &std::path::Path,
) -> Arc<ServerConnection> {
    ServerConnection::new(
        "era",
        McpServerConfig {
            enabled: Some(true),
            transport: Some(Transport::Http),
            url: Some(url),
            auth: Some(Auth::Disabled(false)),
            protocol,
            connect_timeout_ms: Some(5000.0),
            ..Default::default()
        },
        None,
        Arc::new(Mutex::new(McpLogger::new("era", root, None).unwrap())),
    )
}

fn count(methods: &Mutex<Vec<String>>, method: &str) -> usize {
    methods
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| *entry == method)
        .count()
}

// era-protocol-setting.test.ts: the config accepts `protocol: "auto" | "legacy" | "2026-07-28"` and nothing else.
#[test]
fn the_protocol_setting_is_validated() {
    for (value, expected) in [
        ("auto", ProtocolSetting::Auto),
        ("legacy", ProtocolSetting::Legacy),
        ("2026-07-28", ProtocolSetting::Modern),
    ] {
        let raw =
            validate_raw(json!({"mcpServers":{"x":{"command":"node","protocol":value}}})).unwrap();
        assert_eq!(raw.mcp_servers.unwrap()["x"].protocol, Some(expected));
    }
    assert!(
        validate_raw(json!({"mcpServers":{"x":{"command":"node","protocol":"2025-06-18"}}}))
            .is_err()
    );
}

// era-protocol-setting.test.ts "legacy starts with initialize, as pi does": no discovery probe is sent.
#[tokio::test]
async fn protocol_legacy_starts_with_initialize() {
    let (url, methods, server) = peer(false).await;
    let root = tempfile::tempdir().unwrap();
    let connection = http_connection(url, Some(ProtocolSetting::Legacy), root.path());
    connection.connect().await.unwrap();
    assert_eq!(count(&methods, "server/discover"), 0);
    assert_eq!(
        methods.lock().unwrap().first().map(String::as_str),
        Some("initialize")
    );
    connection.dispose().await.unwrap();
    server.abort();
}

// era-protocol-setting.test.ts "2026-07-28 refuses a legacy server instead of falling back".
#[tokio::test]
async fn protocol_2026_07_28_refuses_a_legacy_server() {
    let (url, methods, server) = peer(false).await;
    let root = tempfile::tempdir().unwrap();
    let connection = http_connection(url, Some(ProtocolSetting::Modern), root.path());
    let error = connection
        .connect()
        .await
        .expect_err("a legacy server fails");
    assert!(
        error.message.contains("requires the 2026-07-28 revision"),
        "{}",
        error.message
    );
    assert_eq!(count(&methods, "initialize"), 0);
    connection.dispose().await.unwrap();
    server.abort();
}

// era-memory.test.ts "reconnects to a legacy server skip the discovery probe" (D-36).
#[tokio::test]
async fn a_renewed_connection_to_a_legacy_server_skips_the_probe() {
    let (url, methods, server) = peer(false).await;
    let root = tempfile::tempdir().unwrap();
    let connection = http_connection(url, None, root.path());
    connection.connect().await.unwrap();
    assert_eq!(count(&methods, "server/discover"), 1);
    connection.renew().await.unwrap();
    assert_eq!(connection.state(), ServerConnectionState::Connected);
    assert_eq!(count(&methods, "server/discover"), 1);
    assert_eq!(count(&methods, "initialize"), 2);
    connection.dispose().await.unwrap();
    server.abort();
}

// era-memory.test.ts: a remembered modern server is still spoken to in the modern revision after a renewal.
#[tokio::test]
async fn a_renewed_connection_to_a_modern_server_stays_modern() {
    let (url, methods, server) = peer(true).await;
    let root = tempfile::tempdir().unwrap();
    let connection = http_connection(url, None, root.path());
    connection.connect().await.unwrap();
    connection.renew().await.unwrap();
    assert!(maho_ext_mcp::modern::request::is_modern_mcp_client(
        &connection.client().unwrap()
    ));
    assert_eq!(count(&methods, "initialize"), 0);
    connection.dispose().await.unwrap();
    server.abort();
}

/// A legacy stdio peer that stays silent (reads and never answers) on its first start and answers normally on the
/// next; each start appends a line to the marker file.
#[test]
fn native_silent_once_stdio_peer() {
    let Ok(marker) = std::env::var("MHC_SILENT_ONCE_MARKER") else {
        return;
    };
    use std::io::{BufRead, Write};
    let first = !std::path::Path::new(&marker).exists();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&marker)
        .unwrap();
    writeln!(file, "start").unwrap();
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap_or(Value::Null);
        if first || request.get("id").is_none() {
            continue;
        }
        writeln!(file, "{}", request["method"].as_str().unwrap_or_default()).unwrap();
        let reply = if request["method"] == "initialize" {
            json!({"jsonrpc":"2.0","id":request["id"],"result":{"protocolVersion":"2025-11-25","capabilities":{},"serverInfo":{"name":"silent-once","version":"1"}}})
        } else if request["method"] == "server/discover" {
            json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32601,"message":"Method not found"}})
        } else {
            json!({"jsonrpc":"2.0","id":request["id"],"result":{}})
        };
        writeln!(output, "{reply}").unwrap();
        output.flush().unwrap();
    }
}

// D-35 (era-protocol-setting.test.ts "a legacy stdio server that stops answering after the discovery probe is
// restarted once without the probe"): the restart answers initialize, so the connect succeeds in time.
#[tokio::test]
async fn a_silent_legacy_stdio_server_is_restarted_once_without_the_probe() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("starts.log");
    let connection = ServerConnection::new(
        "silent-once",
        McpServerConfig {
            enabled: Some(true),
            transport: Some(Transport::Stdio),
            command: Some(
                std::env::current_exe()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            ),
            args: Some(vec![
                "--exact".into(),
                "era_memory::native_silent_once_stdio_peer".into(),
                "--nocapture".into(),
            ]),
            env: Some(std::collections::BTreeMap::from([(
                "MHC_SILENT_ONCE_MARKER".into(),
                marker.to_string_lossy().into_owned(),
            )])),
            connect_timeout_ms: Some(8000.0),
            ..Default::default()
        },
        None,
        Arc::new(Mutex::new(
            McpLogger::new("silent-once", root.path(), None).unwrap(),
        )),
    );
    let started = Instant::now();
    connection
        .connect()
        .await
        .expect("the restarted child answers");
    assert!(started.elapsed() < Duration::from_secs(8));
    let log = std::fs::read_to_string(&marker).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.iter().filter(|line| **line == "start").count(), 2);
    // The fresh child is spoken to without a probe.
    assert!(!lines.contains(&"server/discover"));
    assert!(lines.contains(&"initialize"));
    connection.dispose().await.unwrap();
}
