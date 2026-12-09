//! Content-Length framed JSON-RPC 2.0 over an async byte stream (LSP base protocol).
use crate::types::Diagnostic;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// Largest accepted frame body.
pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// Largest accepted set of frame header lines, so a peer cannot exhaust memory by sending
/// header lines that never end.
pub const MAX_HEADER_BYTES: usize = 8 * 1024;

/// Reads one frame body. `Ok(None)` at a clean end of stream.
pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut length: Option<usize> = None;
    let mut saw_header = false;
    let mut budget = MAX_HEADER_BYTES;
    loop {
        let mut line = String::new();
        // Reading one byte past the budget proves the headers are over the limit.
        let read = (&mut *reader)
            .take(budget as u64 + 1)
            .read_line(&mut line)
            .await?;
        if read > budget {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "frame headers too large",
            ));
        }
        if read > 0 && !line.ends_with('\n') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "stream ended inside a frame header",
            ));
        }
        budget -= read;
        if read == 0 {
            return if saw_header {
                Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "stream ended inside a frame header",
                ))
            } else {
                Ok(None)
            };
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if !saw_header {
                continue;
            }
            break;
        }
        saw_header = true;
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok();
        }
    }
    let length = length.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame without Content-Length",
        )
    })?;
    if length > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    Ok(Some(body))
}

/// Header + body for one message.
pub fn encode_frame(body: &[u8]) -> Vec<u8> {
    let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    frame.extend_from_slice(body);
    frame
}

/// Writes one frame and flushes.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    body: &[u8],
) -> std::io::Result<()> {
    writer.write_all(&encode_frame(body)).await?;
    writer.flush().await
}

/// JSON-RPC error object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcFailure {
    pub code: i64,
    pub message: String,
}

/// Why a request produced no result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestError {
    Rpc(RpcFailure),
    Closed,
    Timeout,
}

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<Result<Value, RpcFailure>>>>>;

/// A live JSON-RPC peer. Server-initiated requests get the minimal client answers; published
/// diagnostics are stored per URI.
pub struct Connection {
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
    pending: Pending,
    next_id: AtomicI64,
    closed: Arc<AtomicBool>,
    /// Fires when the reader sees EOF: the peer will never drain, so a blocked write is cancelled.
    eof: Arc<tokio::sync::Notify>,
    /// Fires on [`Connection::close`]: stops before the next frame, never inside the current one.
    closing: Arc<tokio::sync::Notify>,
    diagnostics: Arc<Mutex<HashMap<String, Vec<Diagnostic>>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Connection {
    /// Starts reader and writer tasks on the current tokio runtime.
    pub fn start<R, W>(reader: R, writer: W) -> Arc<Self>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::start_buffered(BufReader::new(reader), writer)
    }

    /// Like [`Connection::start`] for a reader that may already hold buffered bytes.
    pub fn start_buffered<R, W>(mut reader: BufReader<R>, mut writer: W) -> Arc<Self>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (outgoing, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
        let connection = Arc::new(Self {
            outgoing: outgoing.clone(),
            pending: Arc::default(),
            next_id: AtomicI64::new(1),
            closed: Arc::new(AtomicBool::new(false)),
            eof: Arc::new(tokio::sync::Notify::new()),
            closing: Arc::new(tokio::sync::Notify::new()),
            diagnostics: Arc::default(),
        });
        let closed = Arc::clone(&connection.closed);
        let pending = Arc::clone(&connection.pending);
        let eof = Arc::clone(&connection.eof);
        let closing = Arc::clone(&connection.closing);
        tokio::spawn(async move {
            // Queued messages are written first (best effort). A graceful `close` stops only
            // between frames, so a frame already in flight still completes; reader EOF also
            // cancels a write the peer will never drain, so this task cannot park forever.
            let mut interrupted = false;
            let mut draining = false;
            loop {
                let body = tokio::select! {
                    biased;
                    () = eof.notified() => None,
                    // `close` refuses new frames but keeps the queued ones, so the loop ends once
                    // the queue is empty even while the peer keeps sending server requests.
                    () = closing.notified(), if !draining => {
                        draining = true;
                        queue.close();
                        continue;
                    }
                    body = queue.recv() => body,
                };
                let Some(body) = body else { break };
                let written = tokio::select! {
                    biased;
                    written = write_frame(&mut writer, &body) => written.is_ok(),
                    () = eof.notified() => {
                        interrupted = true;
                        false
                    }
                };
                if !written {
                    break;
                }
            }
            // After a cancelled write the writer may still hold unsent bytes, and flushing them
            // would block again; dropping it closes the write half without that flush. A write
            // that ran to completion is flushed, so its whole frame reaches the peer.
            if !interrupted {
                let _flushed = writer.shutdown().await;
            }
            drop(writer);
            closed.store(true, Ordering::SeqCst);
            lock(&pending).clear();
        });
        let closed = Arc::clone(&connection.closed);
        let pending = Arc::clone(&connection.pending);
        let diagnostics = Arc::clone(&connection.diagnostics);
        let eof = Arc::clone(&connection.eof);
        tokio::spawn(async move {
            while let Ok(Some(body)) = read_frame(&mut reader).await {
                let Ok(message) = serde_json::from_slice::<Value>(&body) else {
                    continue;
                };
                dispatch(message, &pending, &diagnostics, &outgoing);
            }
            // The peer is gone: close the write half and wake every waiting request with `Closed`
            // instead of leaving them parked until their timeouts fire.
            eof.notify_one();
            closed.store(true, Ordering::SeqCst);
            lock(&pending).clear();
        });
        connection
    }

    /// Stops writing once the frame in flight (if any) has been written and flushed, then closes the
    /// write half. Messages already queued are written best-effort in the meantime.
    ///
    /// This never truncates a frame that was already being written: a peer that drains it receives
    /// the whole message before EOF. Only reader EOF aborts a blocked write.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.closing.notify_one();
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst) || self.outgoing.is_closed()
    }

    /// Sends a request and waits up to `timeout` for its response.
    pub async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, RequestError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        {
            // Both closing paths set `closed` before they take this lock to clear `pending`, so
            // checking it under the same lock means the request either sees the connection closed
            // here or is registered before the clear and woken by it.
            let mut pending = lock(&self.pending);
            if self.is_closed() {
                return Err(RequestError::Closed);
            }
            pending.insert(id, sender);
        }
        let mut message = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if let Some(params) = params {
            message["params"] = params;
        }
        if self
            .outgoing
            .send(message.to_string().into_bytes())
            .is_err()
        {
            lock(&self.pending).remove(&id);
            return Err(RequestError::Closed);
        }
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(failure))) => Err(RequestError::Rpc(failure)),
            Ok(Err(_)) => Err(RequestError::Closed),
            Err(_) => {
                lock(&self.pending).remove(&id);
                Err(RequestError::Timeout)
            }
        }
    }

    /// Sends a notification. Returns `false` when the connection is closed.
    pub fn notify(&self, method: &str, params: Option<Value>) -> bool {
        if self.is_closed() {
            return false;
        }
        let mut message = json!({"jsonrpc": "2.0", "method": method});
        if let Some(params) = params {
            message["params"] = params;
        }
        self.outgoing.send(message.to_string().into_bytes()).is_ok()
    }

    /// Last diagnostics the server published for `uri`.
    pub fn stored_diagnostics(&self, uri: &str) -> Vec<Diagnostic> {
        lock(&self.diagnostics)
            .get(uri)
            .cloned()
            .unwrap_or_default()
    }

    pub fn clear_diagnostics(&self) {
        lock(&self.diagnostics).clear();
    }
}

fn dispatch(
    message: Value,
    pending: &Pending,
    diagnostics: &Mutex<HashMap<String, Vec<Diagnostic>>>,
    outgoing: &mpsc::UnboundedSender<Vec<u8>>,
) {
    let method = message.get("method").and_then(Value::as_str);
    let id = message.get("id").cloned().filter(|id| !id.is_null());
    match (method, id) {
        (None, Some(id)) => {
            let Some(id) = id.as_i64() else { return };
            let Some(sender) = lock(pending).remove(&id) else {
                return;
            };
            let outcome = match message.get("error") {
                Some(error) => Err(RpcFailure {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                }),
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _delivered = sender.send(outcome);
        }
        (Some(method), Some(id)) => {
            let reply = match server_request_result(method, message.get("params")) {
                Some(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                None => {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("Unhandled method {method}")}})
                }
            };
            let _queued = outgoing.send(reply.to_string().into_bytes());
        }
        (Some("textDocument/publishDiagnostics"), None) => {
            let Some(params) = message.get("params") else {
                return;
            };
            let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                return;
            };
            let items = params
                .get("diagnostics")
                .and_then(|value| serde_json::from_value::<Vec<Diagnostic>>(value.clone()).ok())
                .unwrap_or_default();
            lock(diagnostics).insert(uri.to_owned(), items);
        }
        _ => {}
    }
}

/// Answers for the server→client requests a minimal client supports; `None` = method not found.
pub fn server_request_result(method: &str, params: Option<&Value>) -> Option<Value> {
    match method {
        "workspace/configuration" => {
            let items = params
                .and_then(|params| params.get("items"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Some(Value::Array(
                items
                    .iter()
                    .map(|item| {
                        if item.get("section").and_then(Value::as_str) == Some("json") {
                            json!({"validate": {"enable": true}})
                        } else {
                            json!({})
                        }
                    })
                    .collect(),
            ))
        }
        "client/registerCapability"
        | "client/unregisterCapability"
        | "window/workDoneProgress/create" => Some(Value::Null),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_round_trip_and_tolerate_extra_headers() {
        let mut bytes =
            b"Content-Type: application/vscode-jsonrpc\r\nContent-Length: 2\r\n\r\n{}".to_vec();
        bytes.extend(encode_frame(b"[1]"));
        let mut reader = BufReader::new(bytes.as_slice());
        assert_eq!(
            read_frame(&mut reader).await.expect("frame 1"),
            Some(b"{}".to_vec())
        );
        assert_eq!(
            read_frame(&mut reader).await.expect("frame 2"),
            Some(b"[1]".to_vec())
        );
        assert_eq!(read_frame(&mut reader).await.expect("eof"), None);
    }

    #[tokio::test]
    async fn request_response_and_server_requests() {
        let (client_side, server_side) = tokio::io::duplex(1 << 16);
        let (client_read, client_write) = tokio::io::split(client_side);
        let connection = Connection::start(client_read, client_write);
        let (server_read, mut server_write) = tokio::io::split(server_side);
        let server = tokio::spawn(async move {
            let mut reader = BufReader::new(server_read);
            let request: Value = serde_json::from_slice(
                &read_frame(&mut reader).await.expect("read").expect("frame"),
            )
            .expect("json");
            let ask = json!({"jsonrpc":"2.0","id":"s1","method":"workspace/configuration","params":{"items":[{"section":"json"},{}]}});
            write_frame(&mut server_write, ask.to_string().as_bytes())
                .await
                .expect("ask");
            let answer: Value = serde_json::from_slice(
                &read_frame(&mut reader).await.expect("read").expect("frame"),
            )
            .expect("json");
            let publish = json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///a","diagnostics":[{"range":{"start":{"line":0,"character":1},"end":{"line":0,"character":2}},"message":"m","severity":1}]}});
            write_frame(&mut server_write, publish.to_string().as_bytes())
                .await
                .expect("publish");
            let reply =
                json!({"jsonrpc":"2.0","id":request["id"],"result":{"echo":request["params"]}});
            write_frame(&mut server_write, reply.to_string().as_bytes())
                .await
                .expect("reply");
            answer
        });
        let result = connection
            .request("x/echo", Some(json!(5)), Duration::from_secs(5))
            .await
            .expect("result");
        assert_eq!(result, json!({"echo": 5}));
        let answer = server.await.expect("server");
        assert_eq!(answer["id"], "s1");
        assert_eq!(answer["result"], json!([{"validate":{"enable":true}}, {}]));
        assert_eq!(connection.stored_diagnostics("file:///a").len(), 1);
    }

    #[tokio::test]
    async fn request_timeout_is_reported() {
        let (client_side, _server_side) = tokio::io::duplex(1024);
        let (read, write) = tokio::io::split(client_side);
        let connection = Connection::start(read, write);
        // The timeout itself is the behavior under test: the peer never answers.
        assert_eq!(
            connection
                .request("slow", None, Duration::from_millis(20))
                .await,
            Err(RequestError::Timeout)
        );
        assert!(!connection.is_closed());
    }

    #[tokio::test]
    async fn headers_up_to_the_limit_are_read_and_larger_ones_rejected() {
        let frame_with_header_bytes = |total: usize| {
            let fixed = "Content-Length: 2\r\nX: \r\n\r\n".len();
            let padding = "p".repeat(total - fixed);
            format!("Content-Length: 2\r\nX: {padding}\r\n\r\n{{}}").into_bytes()
        };
        let at_limit = frame_with_header_bytes(MAX_HEADER_BYTES);
        let mut reader = BufReader::new(at_limit.as_slice());
        assert_eq!(
            read_frame(&mut reader).await.expect("header at the limit"),
            Some(b"{}".to_vec())
        );

        let over_limit = frame_with_header_bytes(MAX_HEADER_BYTES + 1);
        let mut reader = BufReader::new(over_limit.as_slice());
        let error = read_frame(&mut reader)
            .await
            .expect_err("header over the limit");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

        // A header line that never ends is cut off at the limit instead of buffered whole.
        let endless = vec![b'a'; 1 << 20];
        let mut reader = BufReader::new(endless.as_slice());
        let error = read_frame(&mut reader).await.expect_err("endless header");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

        let truncated = b"Content-Length: 2".to_vec();
        let mut reader = BufReader::new(truncated.as_slice());
        let error = read_frame(&mut reader).await.expect_err("cut-off header");
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn eof_wakes_a_pending_request_and_closes_the_writer() {
        // Separate pipes per direction, so the test sees the client's write half close on its own.
        let (client_in, mut server_out) = tokio::io::duplex(1 << 16);
        let (client_out, server_in) = tokio::io::duplex(1 << 16);
        let connection = Connection::start(client_in, client_out);
        let (received_tx, received_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut reader = BufReader::new(server_in);
            let request: Value = serde_json::from_slice(
                &read_frame(&mut reader).await.expect("read").expect("frame"),
            )
            .expect("json");
            let _sent = received_tx.send(request);
            // Peer hangs up without answering.
            server_out.shutdown().await.expect("shutdown");
            drop(server_out);
            read_frame(&mut reader).await
        });
        let waiting = connection.request("never/answered", None, Duration::from_secs(30));
        let outcome = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("EOF must wake the pending request well before its own timeout");
        assert_eq!(outcome, Err(RequestError::Closed));
        let request = received_rx.await.expect("request reached the peer");
        assert_eq!(request["method"], "never/answered");
        assert!(connection.is_closed());
        let after_eof = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("the client must close its write half after EOF")
            .expect("server task");
        assert_eq!(after_eof.expect("clean end of stream"), None);
        assert_eq!(
            connection.request("x", None, Duration::from_secs(1)).await,
            Err(RequestError::Closed)
        );
    }

    #[tokio::test]
    async fn eof_closes_the_writer_even_while_a_write_is_backpressured() {
        const PIPE: usize = 64;
        let (client_in, mut server_out) = tokio::io::duplex(PIPE);
        // The peer never drains this pipe past a short prefix, so the request frame stays blocked.
        let (client_out, mut server_in) = tokio::io::duplex(PIPE);
        let connection = Connection::start(client_in, client_out);
        let large = json!("x".repeat(64 * 1024));
        let waiting = tokio::spawn({
            let connection = Arc::clone(&connection);
            async move {
                connection
                    .request("big/request", Some(large), Duration::from_secs(30))
                    .await
            }
        });

        // Reading a prefix proves the writer is inside this frame; the rest cannot fit the pipe.
        let mut prefix = [0u8; 16];
        tokio::time::timeout(Duration::from_secs(5), server_in.read_exact(&mut prefix))
            .await
            .expect("the writer must start the frame")
            .expect("prefix");
        assert!(prefix.starts_with(b"Content-Length: "));
        // Fill the reverse pipe, which the client never reads: the next write there completes
        // only when the client drops its write half, without draining the blocked frame.
        // This write cannot pend (the pipe is empty and takes exactly `PIPE` bytes), so it needs no
        // timeout; the write after it is the one that waits.
        server_in
            .write_all(&[0u8; PIPE])
            .await
            .expect("fill reverse pipe");

        server_out.shutdown().await.expect("shutdown");
        let outcome = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("EOF must wake the pending request")
            .expect("request task");
        assert_eq!(outcome, Err(RequestError::Closed));
        let dropped = tokio::time::timeout(Duration::from_secs(5), server_in.write_all(b"x"))
            .await
            .expect("the blocked writer must be dropped after EOF");
        assert_eq!(
            dropped.expect_err("write half closed").kind(),
            std::io::ErrorKind::BrokenPipe
        );
        assert!(connection.is_closed());
    }

    #[tokio::test]
    async fn close_finishes_an_in_flight_frame_before_eof() {
        const PIPE: usize = 64;
        // Held until the end: dropping it would close the client's reader and turn this into an EOF.
        let (client_in, _server_out) = tokio::io::duplex(PIPE);
        // A write half the peer drains only after `close` has been called.
        let (client_out, mut server_in) = tokio::io::duplex(PIPE);
        let connection = Connection::start(client_in, client_out);
        let large = json!("y".repeat(64 * 1024));
        let waiting = tokio::spawn({
            let connection = Arc::clone(&connection);
            async move {
                connection
                    .request("big/request", Some(large), Duration::from_secs(30))
                    .await
            }
        });

        // Reading a prefix proves this frame is already being written and is backpressured.
        let mut prefix = [0u8; 16];
        tokio::time::timeout(Duration::from_secs(5), server_in.read_exact(&mut prefix))
            .await
            .expect("the writer must start the frame")
            .expect("prefix");
        assert!(prefix.starts_with(b"Content-Length: "));
        connection.close();

        // Draining the peer lets the in-flight write finish; EOF follows only after it does.
        // The consumed prefix is the start of the frame, so parsing has to begin with it.
        let mut received = prefix.to_vec();
        let mut chunk = [0u8; PIPE];
        loop {
            let read = tokio::time::timeout(Duration::from_secs(5), server_in.read(&mut chunk))
                .await
                .expect("the frame must complete after a graceful close")
                .expect("read");
            if read == 0 {
                break;
            }
            received.extend_from_slice(&chunk[..read]);
        }
        assert!(received.len() > PIPE, "the frame was larger than the pipe");
        let mut reader = BufReader::new(received.as_slice());
        let body = read_frame(&mut reader)
            .await
            .expect("complete frame before EOF")
            .expect("frame");
        let request: Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(request["method"], "big/request");
        assert_eq!(
            read_frame(&mut reader).await.expect("clean end"),
            None,
            "the whole frame and no partial bytes precede EOF"
        );
        let outcome = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("a closed writer wakes the pending request")
            .expect("request task");
        assert_eq!(outcome, Err(RequestError::Closed));
    }
}
