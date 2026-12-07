//! omo `test-support.ts`, as far as it applies without a session or a keystore: the synthetic
//! grant, a signing key that is a real Ed25519 PKCS#8 document, the hermetic temporary home, the
//! child-process environment, the injected clock, a fake service on a loopback socket, and the
//! few wire fixtures the sign-in tests share. `memorySecrets` needs the keystore module.
//!
//! Rust forbids process-environment writes, so there is no `NO_PROXY` override to hold: the fake
//! service is reached through a raw loopback socket that never consults a proxy, and a client
//! under test that reads proxy variables is built with an explicit no-proxy setting.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use account_core::machine_reconcile::{
    BoxError, MachineIdentity, ServiceFuture, ServiceRequest, TextFuture,
};
use account_core::protocol::{
    ApiRefusal, Credentials, DeviceCode, DeviceRef, Grant, Limit, RefusalContext, RequestFailure,
    SignInError, Token, WireRefusal,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};

pub const API: &str = "https://service.invalid";
pub const DEVICE_ID: &str = "device-1";
pub const ACCOUNT_ID: &str = "acct_42";
pub const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const OTHER_DIGEST: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
/// `Date.parse("2030-01-01T00:00:00Z")`.
pub const NOW_MS: i64 = 1_893_456_000_000;
pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

const SEED: [u8; 32] = [7; 32];
const ED25519_PKCS8_V1_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

pub fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn signing_key() -> SigningKey {
    SigningKey::from_bytes(&SEED)
}

/// What `generateDeviceKeys()` stores: the PKCS#8 DER Node exports for an Ed25519 key, base64.
pub fn signing_private_key() -> String {
    let mut der = ED25519_PKCS8_V1_PREFIX.to_vec();
    der.extend_from_slice(&SEED);
    STANDARD.encode(der)
}

pub fn grant(device_name: &str) -> Grant {
    Grant {
        token: Token {
            access_token: "synthetic-access-token".to_owned(),
            access_token_expires_at: "2000-01-01T00:00:00Z".to_owned(),
            refresh_token: "synthetic-refresh-token".to_owned(),
        },
        device: DeviceRef {
            id: DEVICE_ID.to_owned(),
            name: device_name.to_owned(),
        },
        offline_grant: Some("synthetic-offline-grant".to_owned()),
        owner: None,
        writer_floor: None,
        fresh_authorization_proof: None,
    }
}

pub fn credentials(device_name: &str) -> Credentials {
    Credentials {
        grant: grant(device_name),
        signing_private_key: signing_private_key(),
        sealing_private_key: "synthetic-sealing-private".to_owned(),
        refresh_state: None,
        credential_generation: None,
        account_id: Some(ACCOUNT_ID.to_owned()),
        refresh_attempt: None,
    }
}

pub fn refusal(code: &str, status: u16) -> BoxError {
    Box::new(ApiRefusal::new(
        code,
        status,
        None,
        None,
        RefusalContext::default(),
    ))
}

pub fn machine(digest: Option<&'static str>) -> MachineIdentity {
    MachineIdentity {
        digest: Box::new(move || -> TextFuture {
            Box::pin(async move { Ok(digest.map(str::to_owned)) })
        }),
        name: Box::new(|| "build-box".to_owned()),
        budget_ms: None,
    }
}

/// The device-code reply `minted` stands for: valid on the wire, expiring five minutes after
/// `NOW_MS`.
pub fn minted() -> DeviceCode {
    DeviceCode {
        device_code: format!("dc.{}", "a".repeat(43)),
        user_code: "BCDF-GHJK".to_owned(),
        matching_code: "482 913".to_owned(),
        verification_uri: "https://signin.omo.dev/device?code=BCDF-GHJK".to_owned(),
        expires_at: "2030-01-01T00:05:00.000Z".to_owned(),
        interval_seconds: 5,
    }
}

pub fn limit_detail() -> Limit {
    Limit {
        reason: "device_limit".to_owned(),
        management_token: "synthetic-management".to_owned(),
        used: 2,
        limit: 2,
    }
}

/// A device list naming no device of this sign-in, so the post-refresh device fix-up (#13651)
/// sends nothing more.
pub fn no_own_device(request: &FakeRequest) -> Option<FakeResponse> {
    (request.path == "/v1/devices")
        .then(|| FakeResponse::json(200, &json!({ "devices": [], "browsers": [] })))
}

/// Every home a test took, with whether its test is still running. A test that times out is
/// abandoned, not stopped: its call can still write into its home after the home was removed,
/// and a recursive mkdir recreates the directory (the leftovers omo's #15803 run found). The
/// teardown removes each such home once more.
static HOMES: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

/// A fresh `omo-login-test-*` directory, removed when the test lets go of it.
pub struct TemporaryHome {
    dir: tempfile::TempDir,
}

impl TemporaryHome {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for TemporaryHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.dir.path());
        for (path, live) in locked(&HOMES).iter_mut() {
            if path.as_path() == self.dir.path() {
                *live = false;
            }
        }
    }
}

pub fn temporary_home() -> TemporaryHome {
    let dir = tempfile::Builder::new()
        .prefix("omo-login-test-")
        .tempdir()
        .expect("a temporary home");
    locked(&HOMES).push((dir.path().to_path_buf(), true));
    TemporaryHome { dir }
}

/// What the test temp root's teardown does: removes every home whose test has finished and that
/// a late write brought back, and says how many it found.
pub fn remove_registered_homes() -> usize {
    let mut found = 0;
    locked(&HOMES).retain(|(path, live)| {
        if *live {
            return true;
        }
        if path.exists() && fs::remove_dir_all(path).is_ok() {
            found += 1;
        }
        false
    });
    found
}

const WINDOWS_SYSTEM_KEYS: [&str; 5] =
    ["SystemRoot", "SystemDrive", "WINDIR", "PATHEXT", "ComSpec"];

/// A refresh child gets no secret and no inherited environment, only the variables an
/// OS-started process always has. On Windows that includes the ones the system's own libraries
/// (Winsock, the crypto providers) read; a child without them took over eight seconds on a CI
/// runner (omo #16323).
pub fn child_env(home: &Path) -> Vec<(String, String)> {
    let home_text = home.to_string_lossy().into_owned();
    let mut env: Vec<(String, String)> = Vec::new();
    if let Ok(path) = std::env::var("PATH") {
        env.push(("PATH".to_owned(), path));
    }
    env.push(("HOME".to_owned(), home_text.clone()));
    env.push(("USERPROFILE".to_owned(), home_text));
    if cfg!(windows) {
        for key in WINDOWS_SYSTEM_KEYS {
            if let Ok(value) = std::env::var(key) {
                env.push((key.to_owned(), value));
            }
        }
    }
    env
}

/// A clock a test moves by sleeping: `sleep` records the delay and advances `now` by it, and
/// nothing really waits.
pub struct Clock {
    now_ms: i64,
    pub delays: Vec<i64>,
}

pub fn clock() -> Clock {
    Clock {
        now_ms: NOW_MS,
        delays: Vec::new(),
    }
}

impl Clock {
    pub fn now(&self) -> i64 {
        self.now_ms
    }

    pub fn sleep(&mut self, ms: i64) {
        self.delays.push(ms);
        self.now_ms += ms;
    }
}

#[derive(Clone)]
pub struct FakeRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl FakeRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

pub struct FakeResponse {
    status: u16,
    body: Option<String>,
}

impl FakeResponse {
    pub fn json(status: u16, body: &Value) -> Self {
        Self {
            status,
            body: Some(body.to_string()),
        }
    }

    pub fn no_content() -> Self {
        Self {
            status: 204,
            body: None,
        }
    }

    pub fn refused(code: &str, detail: Option<Value>, status: u16) -> Self {
        Self::json(
            status,
            &json!({ "error": {
                "code": code,
                "message": "synthetic refusal",
                "retryable": false,
                "requestId": "test",
                "detail": detail,
            } }),
        )
    }
}

type Handler = dyn Fn(FakeRequest) -> FakeResponse + Send + Sync;

/// A service on a loopback port, answering each request with the handler a test gives it. It
/// stops, and its port is released, when the test lets go of it.
pub struct FakeApi {
    origin: String,
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    acceptor: Option<JoinHandle<()>>,
}

impl FakeApi {
    pub fn start(handler: impl Fn(FakeRequest) -> FakeResponse + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let address = listener.local_addr().expect("the bound address");
        let stop = Arc::new(AtomicBool::new(false));
        let handler: Arc<Handler> = Arc::new(handler);
        let stopping = Arc::clone(&stop);
        let acceptor = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stopping.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else {
                    continue;
                };
                let handler = Arc::clone(&handler);
                std::thread::spawn(move || {
                    let _ = answer(stream, handler.as_ref());
                });
            }
        });
        Self {
            origin: format!("http://{address}"),
            address,
            stop,
            acceptor: Some(acceptor),
        }
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }
}

impl Drop for FakeApi {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let woken = TcpStream::connect(self.address).is_ok();
        if let Some(acceptor) = self.acceptor.take().filter(|_| woken) {
            let _ = acceptor.join();
        }
    }
}

fn answer(stream: TcpStream, handler: &Handler) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut headers = Vec::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end();
        let Some((name, value)) = line.split_once(':') else {
            break;
        };
        let (name, value) = (name.trim().to_ascii_lowercase(), value.trim().to_owned());
        if name == "content-length" {
            length = value.parse().unwrap_or(0);
        }
        headers.push((name, value));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let response = handler(FakeRequest {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    });
    let body = response.body.unwrap_or_default();
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 {} -\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        response.status,
        body.len()
    )?;
    stream.flush()
}

/// `requestApi` for a test: the request goes over a plain loopback socket, a 204 is `null`, a
/// 2xx body is its JSON, and an error envelope becomes the typed refusal the sign-in code reads.
fn call(origin: &str, request: &ServiceRequest) -> Result<Value, BoxError> {
    let address = origin
        .strip_prefix("http://")
        .ok_or("a test origin is plain http on loopback")?;
    let mut stream = TcpStream::connect(address)?;
    let body = request.body.as_deref().unwrap_or_default();
    let mut text = format!(
        "{} {} HTTP/1.1\r\nhost: {address}\r\nconnection: close\r\ncontent-length: {}\r\n",
        request.method.as_str(),
        request.path,
        body.len()
    );
    for (name, value) in &request.headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str("\r\n");
    text.push_str(body);
    stream.write_all(text.as_bytes())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let (head, reply) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|status| status.parse().ok())
        .ok_or("the service sent no status line")?;
    if status == 204 {
        return Ok(Value::Null);
    }
    let parsed: Result<Value, _> = serde_json::from_str(reply);
    if (200..300).contains(&status) {
        return parsed.map_err(|_| {
            RequestFailure {
                not_sent: false,
                response_status: Some(status),
            }
            .into()
        });
    }
    let invalid = || SignInError::new("The service returned an invalid error response.", false);
    let envelope = parsed.map_err(|_| invalid())?;
    let error = envelope.get("error").ok_or_else(invalid)?;
    let code = error
        .get("code")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    Err(ApiRefusal::new(
        code,
        status,
        None,
        None,
        RefusalContext {
            wire: Some(WireRefusal {
                code: code.to_owned(),
                detail: error.get("detail").cloned(),
            }),
            ..RefusalContext::default()
        },
    )
    .into())
}

/// The request step of a fix-up or a settle, over the loopback socket of `origin`.
pub fn over_http(origin: &str) -> Box<dyn Fn(ServiceRequest) -> ServiceFuture + Send + Sync> {
    let origin = origin.to_owned();
    Box::new(move |request: ServiceRequest| -> ServiceFuture {
        let origin = origin.clone();
        Box::pin(async move { call(&origin, &request) })
    })
}
