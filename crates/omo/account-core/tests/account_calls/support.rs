use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use account_core::protocol::{
    ApiRefusal, RefusalContext, RequestFailure, ServiceRefusal, WireRefusal, service_refusal,
};
use account_core::service_session::{ServiceRequest, ServiceSession};
use memory_core::sync::contract_version::{SYNC_CAPABILITIES, SYNC_CONTRACT_VERSION};
use serde_json::{Value, json};

const IO_BOUND: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Value>,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Option<Value>,
}

impl Reply {
    pub fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Some(body),
        }
    }

    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: None,
        }
    }

    /// The service's error envelope (`test-support.ts` `refusal`).
    pub fn refusal(code: &str, detail: Option<Value>, status: u16) -> Self {
        let mut error = json!({
            "code": code,
            "message": "synthetic refusal",
            "retryable": false,
            "requestId": "test",
        });
        if let Some(detail) = detail {
            error["detail"] = detail;
        }
        Self::json(status, json!({ "error": error }))
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

/// An account service on loopback (`test-support.ts` `fakeApi`): one request per connection, recorded in the
/// order it arrived.
pub struct FakeService {
    origin: String,
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeService {
    pub fn start(handler: impl Fn(&Seen) -> Reply + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("loopback address");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let seen = Arc::clone(&seen);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(stream) = stream {
                        serve(&stream, &handler, &seen);
                    }
                }
            })
        };
        Self {
            origin: format!("http://{addr}"),
            addr,
            seen,
            stop,
            thread: Some(thread),
        }
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().expect("seen lock").clone()
    }

    pub fn session(&self, access_token: &str) -> HttpSession {
        HttpSession {
            origin: self.origin.clone(),
            access_token: access_token.to_string(),
        }
    }
}

impl Drop for FakeService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // The accept loop blocks until a connection arrives; this one wakes it to see the stop flag.
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(stream: &TcpStream, handler: &dyn Fn(&Seen) -> Reply, seen: &Mutex<Vec<Seen>>) {
    if stream.set_read_timeout(Some(IO_BOUND)).is_err() {
        return;
    }
    let Some(request) = read_request(stream) else {
        return;
    };
    let reply = handler(&request);
    seen.lock().expect("seen lock").push(request);
    write_reply(stream, &reply);
}

fn read_request(stream: &TcpStream) -> Option<Seen> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':')?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    let body = if body.is_empty() {
        None
    } else {
        Some(serde_json::from_slice(&body).ok()?)
    };
    Some(Seen {
        method,
        path,
        headers,
        body,
    })
}

fn write_reply(mut stream: &TcpStream, reply: &Reply) {
    let body = reply
        .body
        .as_ref()
        .map(Value::to_string)
        .unwrap_or_default();
    let mut head = format!(
        "HTTP/1.1 {} Fake\r\nconnection: close\r\ncontent-length: {}\r\n",
        reply.status,
        body.len()
    );
    if reply.body.is_some() {
        head.push_str("content-type: application/json\r\n");
    }
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

/// A session over real HTTP to the fake service, answering as `protocol-request.ts` `requestApi` does: the body
/// for a 2xx, `null` for a 204, a typed refusal for the service's error envelope.
pub struct HttpSession {
    origin: String,
    access_token: String,
}

#[derive(Debug)]
pub enum SessionFailure {
    Refused(Box<ApiRefusal>),
    Request(RequestFailure),
    Cancelled,
}

impl ServiceSession for HttpSession {
    type Error = SessionFailure;

    fn access_token(&self) -> Result<String, SessionFailure> {
        Ok(self.access_token.clone())
    }

    fn request(&self, path: &str, init: ServiceRequest<'_>) -> Result<Value, SessionFailure> {
        if init.cancelled() {
            return Err(SessionFailure::Cancelled);
        }
        exchange(&self.origin, path, &init)
    }

    fn refusal_of(&self, error: &SessionFailure) -> Option<ServiceRefusal> {
        match error {
            SessionFailure::Refused(refusal) => service_refusal(refusal.as_ref()),
            SessionFailure::Request(failure) => service_refusal(failure),
            SessionFailure::Cancelled => None,
        }
    }
}

fn failed(not_sent: bool, response_status: Option<u16>) -> SessionFailure {
    SessionFailure::Request(RequestFailure {
        not_sent,
        response_status,
    })
}

fn exchange(origin: &str, path: &str, init: &ServiceRequest<'_>) -> Result<Value, SessionFailure> {
    let host = origin.trim_start_matches("http://");
    let mut stream = TcpStream::connect(host).map_err(|_| failed(true, None))?;
    stream
        .set_read_timeout(Some(IO_BOUND))
        .map_err(|_| failed(true, None))?;
    let body = init.body.clone().unwrap_or_default();
    let mut head = format!(
        "{} {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\ncontent-length: {}\r\n",
        init.method.as_str(),
        body.len()
    );
    for (name, value) in &init.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .map_err(|_| failed(true, None))?;
    stream
        .write_all(body.as_bytes())
        .map_err(|_| failed(true, None))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|_| failed(false, None))?;
    let text = String::from_utf8_lossy(&raw);
    let (head, payload) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| failed(false, None))?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .ok_or_else(|| failed(false, None))?;
    let retry_after = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("retry-after"))
        .map(|(_, value)| value.trim().to_string());
    if status == 204 {
        return Ok(Value::Null);
    }
    let value: Value = serde_json::from_str(payload).map_err(|_| failed(false, Some(status)))?;
    if (200..300).contains(&status) {
        return Ok(value);
    }
    let error = &value["error"];
    let code = error["code"]
        .as_str()
        .filter(|code| !code.is_empty())
        .ok_or_else(|| failed(false, Some(status)))?;
    let context = RefusalContext {
        wire: Some(WireRefusal {
            code: code.to_string(),
            detail: error.get("detail").cloned(),
        }),
        ..RefusalContext::default()
    };
    Err(SessionFailure::Refused(Box::new(ApiRefusal::new(
        code,
        status,
        None,
        retry_after,
        context,
    ))))
}

/// Every request carried this sign-in's bearer and the sync contract headers together, and a JSON body its
/// content type.
pub fn assert_contract(seen: &[Seen], access_token: &str) {
    assert!(!seen.is_empty(), "no request reached the fake service");
    let bearer = format!("Bearer {access_token}");
    for request in seen {
        let at = format!("{} {}", request.method, request.path);
        assert_eq!(
            request.header("authorization"),
            Some(bearer.as_str()),
            "{at}"
        );
        assert_eq!(
            request.header("omo-contract-version"),
            Some(SYNC_CONTRACT_VERSION),
            "{at}"
        );
        assert_eq!(
            request.header("omo-sync-capabilities"),
            Some(SYNC_CAPABILITIES),
            "{at}"
        );
        if request.body.is_some() {
            assert_eq!(
                request.header("content-type"),
                Some("application/json"),
                "{at}"
            );
        }
    }
}

pub fn calls(seen: &[Seen]) -> Vec<(&str, &str)> {
    seen.iter()
        .map(|request| (request.method.as_str(), request.path.as_str()))
        .collect()
}
