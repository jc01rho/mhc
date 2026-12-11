//! Port of senpi packages/coding-agent/src/modes/interactive/session-control-server.ts (v2026.10.27-2).
//!
//! The terminal's control listener. Every connection must present the 32-byte secret first
//! (`authenticate_socket`, the handshake every RPC transport shares); a wrong secret is disconnected
//! before a single JSONL line is read. After that it is the RPC framing: one LF-terminated JSON
//! object per request, one response per request carrying its `id`, plus pushed feed events.
//!
//! The socket path is the endpoint's logical address on every platform (its secret lives beside it); on
//! win32 the listener binds the named pipe the host transport derives from that path and the secret
//! (senpi#4267), which is the address every client already connects to.
use futures::FutureExt as _;
use futures::future::BoxFuture;
use maho_rpc::socket_event_fanout::SocketEventSinkActor;
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

/// One authenticated connection. `transport` holds the connection's socket writer until the endpoint's
/// record writer takes it (`ControlAttachments::opened`), so every record leaves in one order.
#[derive(Clone)]
pub struct ControlConnection {
    pub id: u64,
    send: Arc<dyn Fn(Value) + Send + Sync>,
    pub transport: Arc<Mutex<Option<SocketEventSinkActor>>>,
    close: Arc<dyn Fn() + Send + Sync>,
}

impl ControlConnection {
    pub fn send(&self, record: Value) {
        (self.send)(record);
    }

    /// Ends the connection (senpi `transport.close`).
    pub fn close(&self) {
        (self.close)();
    }
}

/// A command frame: a JSON object with a string `type` (missing fields index as `null`).
pub type ControlCommand = Value;

pub trait ControlServerHandlers: Send + Sync + 'static {
    /// `None`: the command already answered on its own (through the endpoint's record writer).
    fn command(
        &self,
        connection: ControlConnection,
        command: ControlCommand,
    ) -> BoxFuture<'static, Option<Value>>;
    /// An authenticated connection is about to send its first line.
    fn opened(&self, _connection: &ControlConnection) {}
    /// Writes a command's answer; `false` sends it straight to the socket.
    fn respond(&self, _connection: &ControlConnection, _answer: &Value) -> bool {
        false
    }
    fn closed(&self, connection: &ControlConnection);
    fn listener_error(&self, error: String);
}

pub struct ControlServer {
    stop: tokio::sync::watch::Sender<bool>,
    accept: Mutex<Option<tokio::task::JoinHandle<()>>>,
    clients: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl ControlServer {
    pub async fn close(&self) {
        self.stop.send_replace(true);
        let accept = lock(&self.accept).take();
        if let Some(accept) = accept {
            accept.abort();
            drop(accept.await);
        }
        let clients = std::mem::take(&mut *lock(&self.clients));
        for client in clients {
            client.abort();
            drop(client.await);
        }
    }
}

#[cfg(unix)]
type ControlStream = tokio::net::UnixStream;
#[cfg(windows)]
type ControlStream = tokio::net::windows::named_pipe::NamedPipeServer;

#[cfg(unix)]
struct ControlListener(tokio::net::UnixListener);
#[cfg(unix)]
impl ControlListener {
    fn bind(socket_path: &str, secret: &[u8]) -> std::io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let address = maho_rpc::socket_transport::resolve_socket_transport_address(
            socket_path,
            "posix",
            Some(secret),
        )
        .map_err(std::io::Error::other)?;
        let listener = tokio::net::UnixListener::bind(&address)?;
        // A named pipe has no file to restrict: the secret, 0600 beside the logical path, is its gate.
        std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self(listener))
    }
    async fn accept(&mut self) -> std::io::Result<ControlStream> {
        Ok(self.0.accept().await?.0)
    }
}

#[cfg(windows)]
struct ControlListener {
    address: String,
    server: tokio::net::windows::named_pipe::NamedPipeServer,
}
#[cfg(windows)]
impl ControlListener {
    fn bind(socket_path: &str, secret: &[u8]) -> std::io::Result<Self> {
        let address = maho_rpc::socket_transport::resolve_socket_transport_address(
            socket_path,
            "win32",
            Some(secret),
        )
        .map_err(std::io::Error::other)?;
        let server = maho_rpc::host_lifecycle::win32_pipe::create_first_instance(&address)?;
        Ok(Self { address, server })
    }
    async fn accept(&mut self) -> std::io::Result<ControlStream> {
        self.server.connect().await?;
        let next = tokio::net::windows::named_pipe::ServerOptions::new()
            .reject_remote_clients(true)
            .create(&self.address)?;
        Ok(std::mem::replace(&mut self.server, next))
    }
}

pub async fn listen_control_socket(
    socket_path: &str,
    secret: [u8; maho_rpc::socket_transport::SOCKET_SECRET_BYTES],
    handlers: Arc<dyn ControlServerHandlers>,
) -> Result<ControlServer, String> {
    let mut listener =
        ControlListener::bind(socket_path, &secret).map_err(|error| error.to_string())?;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let clients = Arc::new(Mutex::new(Vec::new()));
    let tracked = clients.clone();
    let accept = tokio::spawn(async move {
        let mut next_connection = 0;
        loop {
            let mut stopped = stopped.clone();
            let stream = tokio::select! {
                stream = listener.accept() => stream,
                _ = stopped.wait_for(|stop| *stop) => return,
            };
            match stream {
                Ok(stream) => {
                    next_connection += 1;
                    let handlers = handlers.clone();
                    let id = next_connection;
                    let client = tokio::spawn(async move {
                        let mut stream = stream;
                        if maho_rpc::socket_transport::authenticate_socket(&mut stream, &secret)
                            .await
                            .is_err()
                        {
                            return;
                        }
                        accept_connection(stream, id, handlers).await;
                    });
                    let mut clients = lock(&tracked);
                    clients.retain(|client: &tokio::task::JoinHandle<()>| !client.is_finished());
                    clients.push(client);
                }
                Err(error) => handlers.listener_error(error.to_string()),
            }
        }
    });
    Ok(ControlServer {
        stop,
        accept: Mutex::new(Some(accept)),
        clients,
    })
}

async fn accept_connection(
    stream: ControlStream,
    id: u64,
    handlers: Arc<dyn ControlServerHandlers>,
) {
    #[cfg(unix)]
    let (mut read, write) = stream.into_split();
    #[cfg(windows)]
    let (mut read, write) = tokio::io::split(stream);
    let (closed_tx, mut closed_rx) = tokio::sync::watch::channel(false);
    let cut = closed_tx.clone();
    let actor = SocketEventSinkActor::new(
        write,
        maho_rpc::socket_event_fanout::DEFAULT_QUEUE_BYTES,
        maho_rpc::socket_event_fanout::DEFAULT_STALL_MS,
        Arc::default(),
        move |_| {
            cut.send_replace(true);
        },
    );
    let transport = Arc::new(Mutex::new(Some(actor)));
    let direct = transport.clone();
    let respond_handlers = handlers.clone();
    let connection_slot: Arc<Mutex<Option<ControlConnection>>> = Arc::default();
    let slot = connection_slot.clone();
    let close_signal = closed_tx.clone();
    let connection = ControlConnection {
        id,
        // Every record, answers and feed events alike, leaves through the endpoint's writer when it
        // has one, so this connection's output keeps one order.
        send: Arc::new(move |record: Value| {
            let connection = lock(&slot).clone();
            if let Some(connection) = connection
                && respond_handlers.respond(&connection, &record)
            {
                return;
            }
            if let Some(actor) = lock(&direct).as_ref()
                && let Ok(line) = maho_rpc::jsonl::serialize_json_line(&record)
            {
                drop(actor.enqueue(maho_rpc::socket_event_fanout::QueueEntry {
                    line,
                    key: None,
                    demoted_line: None,
                    on_written: None,
                }));
            }
        }),
        transport,
        close: Arc::new(move || {
            close_signal.send_replace(true);
        }),
    };
    *lock(&connection_slot) = Some(connection.clone());
    handlers.opened(&connection);
    let Ok(mut reader) =
        maho_rpc::jsonl::JsonlLineReader::new(maho_rpc::jsonl::MAX_RPC_LINE_CHARACTERS)
    else {
        return;
    };
    let mut chunk = vec![0u8; 8192];
    loop {
        use tokio::io::AsyncReadExt;
        let count = tokio::select! {
            count = read.read(&mut chunk) => count,
            _ = closed_rx.wait_for(|closed| *closed) => break,
        };
        let records = match count {
            Ok(0) | Err(_) => reader.finish(),
            Ok(count) => reader.push(&chunk[..count]),
        };
        for record in records {
            match record {
                maho_rpc::jsonl::LineRecord::Line(line) => {
                    let connection = connection.clone();
                    let handlers = handlers.clone();
                    tokio::spawn(async move { answer(connection, &line, handlers).await });
                }
                maho_rpc::jsonl::LineRecord::Oversized => {
                    connection.send(failure(None, "parse", "RPC line exceeds the size limit."))
                }
            }
        }
        if matches!(count, Ok(0) | Err(_)) {
            break;
        }
    }
    *lock(&connection_slot) = None;
    handlers.closed(&connection);
}

async fn answer(
    connection: ControlConnection,
    line: &str,
    handlers: Arc<dyn ControlServerHandlers>,
) {
    let Ok(parsed) = serde_json::from_str::<Value>(line) else {
        connection.send(failure(None, "parse", "Invalid JSON."));
        return;
    };
    let shape_error = maho_rpc::rpc_input_validation::rpc_command_shape_error(&parsed);
    let command = match parsed {
        command if shape_error.is_none() && command["type"].is_string() => command,
        _ => {
            connection.send(failure(
                None,
                "parse",
                shape_error.unwrap_or("RPC command needs a string `type`."),
            ));
            return;
        }
    };
    // `internal_error_answer` reads only the id and type, so capture them before the move.
    // A null/absent id stays absent: normal responses omit it rather than sending null.
    let mut error_reply = json!({
        "type": command["type"].as_str().unwrap_or_default(),
    });
    if let Some(id) = command.get("id").filter(|id| !id.is_null()) {
        error_reply["id"] = id.clone();
    }
    // A handler that throws still owes the request its answer, as on a host (senpi#6483,
    // senpi#6074): dropped, the client waited forever. Construction and polling run in
    // THIS task: the handler future is pinned and polled under `catch_unwind`, so a
    // panic at construction or after any await becomes `internal_error`, and dropping
    // this future (connection cancelled) drops the handler future with it — no detached
    // task can mutate state after the endpoint ends.
    let connection_for_handler = connection.clone();
    let command_for_handler = command.clone();
    let outcome = std::panic::AssertUnwindSafe(async move {
        handlers
            .command(connection_for_handler, command_for_handler)
            .await
    })
    .catch_unwind()
    .await;
    let answer = match outcome {
        Ok(result) => result,
        Err(panic) => Some(internal_error_answer(
            &error_reply,
            &panic_reason(panic.as_ref()),
        )),
    };
    if let Some(answer) = answer {
        connection.send(answer);
    }
}

/// The host's `internal_error` answer for a command whose handler failed unexpectedly:
/// `errorData.detail` carries the cause (senpi#6483).
fn internal_error_answer(command: &Value, detail: &str) -> Value {
    let mut answer = failure(
        command.get("id"),
        command["type"].as_str().unwrap_or_default(),
        RPC_ERROR_INTERNAL,
    );
    answer["errorCode"] = RPC_ERROR_INTERNAL.into();
    answer["errorData"] = json!({"detail": detail});
    answer
}

const RPC_ERROR_INTERNAL: &str = "internal_error";

fn panic_reason(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|reason| (*reason).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "command handler panicked".to_owned())
}

fn with_id(id: Option<&Value>, mut record: Map<String, Value>) -> Value {
    if let Some(id) = id {
        record.insert("id".into(), id.clone());
    }
    Value::Object(record)
}

pub fn failure(id: Option<&Value>, command: &str, error: &str) -> Value {
    let Value::Object(record) =
        json!({"type": "response", "command": command, "success": false, "error": error})
    else {
        return Value::Null;
    };
    with_id(id, record)
}

pub fn success(id: Option<&Value>, command: &str, data: Option<Value>) -> Value {
    let Value::Object(mut record) =
        json!({"type": "response", "command": command, "success": true})
    else {
        return Value::Null;
    };
    if let Some(data) = data {
        record.insert("data".into(), data);
    }
    with_id(id, record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_handler_is_answered_with_internal_error() {
        // senpi#6074/#6483: the answer is built from the command alone, so a handler failure
        // never leaves the client without a reply.
        let command = json!({"id": "thrown", "type": "steer", "message": "x"});
        let answer = internal_error_answer(&command, "custody refused");
        assert_eq!(answer["id"], "thrown");
        assert_eq!(answer["command"], "steer");
        assert_eq!(answer["success"], false);
        assert_eq!(answer["errorCode"], "internal_error");
        assert_eq!(answer["errorData"], json!({"detail": "custody refused"}));
        assert_eq!(panic_reason(&"nope"), "nope");
        assert_eq!(panic_reason(&42_i32), "command handler panicked");
    }

    struct PanicOnceHandlers {
        panicked: std::sync::atomic::AtomicBool,
    }

    impl ControlServerHandlers for PanicOnceHandlers {
        fn command(
            &self,
            _connection: ControlConnection,
            command: ControlCommand,
        ) -> BoxFuture<'static, Option<Value>> {
            if command["type"] == "steer"
                && !self
                    .panicked
                    .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                return Box::pin(async move {
                    tokio::task::yield_now().await;
                    panic!("custody refused");
                });
            }
            // Echo the request id the way the real dispatcher does (`success(id, ...)`).
            Box::pin(async move {
                Some(success(
                    command.get("id"),
                    command["type"].as_str().unwrap_or_default(),
                    None,
                ))
            })
        }

        fn closed(&self, _connection: &ControlConnection) {}

        fn listener_error(&self, _error: String) {}
    }

    fn test_connection(sent: Arc<Mutex<Vec<Value>>>) -> ControlConnection {
        ControlConnection {
            id: 1,
            send: Arc::new(move |record| {
                sent.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(record);
            }),
            transport: Arc::new(Mutex::new(None)),
            close: Arc::new(|| {}),
        }
    }

    #[tokio::test]
    async fn a_handler_panicking_after_an_await_is_answered_and_the_next_command_still_answers() {
        // senpi#6074/#6483 through the real `answer()` path (not just the reply builder):
        // the panicking steer is answered internal_error, and the following prompt answers
        // normally because the handler future was caught, not the connection dropped.
        let sent: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let handlers: Arc<dyn ControlServerHandlers> = Arc::new(PanicOnceHandlers {
            panicked: std::sync::atomic::AtomicBool::new(false),
        });
        let connection = test_connection(Arc::clone(&sent));

        answer(
            connection.clone(),
            r#"{"id":"thrown","type":"steer","message":"into a failing admission"}"#,
            Arc::clone(&handlers),
        )
        .await;
        answer(
            connection.clone(),
            r#"{"id":"next","type":"prompt","message":"still here"}"#,
            handlers,
        )
        .await;

        let sent = sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(sent[0]["id"], "thrown");
        assert_eq!(sent[0]["command"], "steer");
        assert_eq!(sent[0]["success"], false);
        assert_eq!(sent[0]["errorCode"], "internal_error");
        assert_eq!(sent[0]["errorData"]["detail"], "custody refused");
        assert_eq!(sent[1]["id"], "next");
        assert_eq!(sent[1]["success"], true);
    }

    #[tokio::test]
    async fn a_panicking_id_less_command_omits_the_id_key() {
        // LOW: a null/absent id must be omitted, not sent as JSON null.
        let sent: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let handlers: Arc<dyn ControlServerHandlers> = Arc::new(PanicOnceHandlers {
            panicked: std::sync::atomic::AtomicBool::new(false),
        });
        let connection = test_connection(Arc::clone(&sent));

        answer(
            connection,
            r#"{"type":"steer","message":"no id here"}"#,
            handlers,
        )
        .await;

        let sent = sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0]["errorCode"], "internal_error");
        assert!(
            !sent[0].as_object().expect("object").contains_key("id"),
            "{sent:?}"
        );
    }

    struct SyncPanicHandlers;

    impl ControlServerHandlers for SyncPanicHandlers {
        fn command(
            &self,
            _connection: ControlConnection,
            _command: ControlCommand,
        ) -> BoxFuture<'static, Option<Value>> {
            panic!("construction custody refused");
        }

        fn closed(&self, _connection: &ControlConnection) {}

        fn listener_error(&self, _error: String) {}
    }

    #[tokio::test]
    async fn a_handler_panicking_during_construction_is_answered_with_internal_error() {
        // MEDIUM 4: construction happens inside the same async block that is polled
        // under catch_unwind, so a synchronous panic before a future exists is answered.
        let sent: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let handlers: Arc<dyn ControlServerHandlers> = Arc::new(SyncPanicHandlers);
        let connection = test_connection(Arc::clone(&sent));

        answer(
            connection,
            r#"{"id":"sync","type":"steer","message":"boom on construction"}"#,
            handlers,
        )
        .await;

        let sent = sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0]["id"], "sync");
        assert_eq!(sent[0]["command"], "steer");
        assert_eq!(sent[0]["errorCode"], "internal_error");
        assert_eq!(
            sent[0]["errorData"]["detail"],
            "construction custody refused"
        );
    }

    #[test]
    fn answers_omit_an_absent_id_and_carry_data_only_when_given() {
        assert_eq!(
            failure(None, "parse", "Invalid JSON."),
            json!({"type":"response","command":"parse","success":false,"error":"Invalid JSON."})
        );
        assert_eq!(
            success(Some(&json!("7")), "wake", Some(json!({"admitted": []}))),
            json!({"id":"7","type":"response","command":"wake","success":true,"data":{"admitted":[]}})
        );
        assert_eq!(
            success(Some(&json!(3)), "set_session_name", None),
            json!({"id":3,"type":"response","command":"set_session_name","success":true})
        );
    }
}
