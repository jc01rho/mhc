//! The callback server inside omo `packages/account-core/src/loopback.ts` (`authorize`): HTTP on 127.0.0.1 that
//! takes the browser's redirect only when it is a plain GET of `/callback` that carries this sign-in's `state` once
//! and a `code` once, and only the first time.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use url::Url;

use crate::login_session::{First, Gate, LoginError, lock};
use crate::protocol::SignInError;

const MAX_HEAD_BYTES: usize = 16 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) type Answer = Arc<First<Result<String, LoginError>>>;

pub(crate) fn cancelled() -> LoginError {
    Box::new(SignInError::new(
        "Browser sign-in cancelled or timed out.",
        false,
    ))
}

fn callback_unavailable() -> LoginError {
    Box::new(SignInError::new(
        "Unable to start the sign-in callback.",
        false,
    ))
}

struct Shared {
    state: String,
    host: String,
    origin: String,
    accepted: AtomicBool,
    stopped: AtomicBool,
    answer: Answer,
    connections: Mutex<Vec<TcpStream>>,
}

/// A running callback server. Dropping it stops the timer, wakes and ends the accept loop, and closes every
/// connection still open, as `closeAllConnections()` and `close()` do.
pub(crate) struct CallbackServer {
    shared: Arc<Shared>,
    address: SocketAddr,
    accept: Option<JoinHandle<()>>,
    deadline: Arc<Gate>,
}

impl CallbackServer {
    /// Listens on an ephemeral port of 127.0.0.1. The first valid callback settles `answer` with its code; after
    /// `timeout` the sign-in is settled as cancelled.
    pub(crate) fn start(
        state: String,
        answer: Answer,
        timeout: Duration,
    ) -> Result<Self, LoginError> {
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| callback_unavailable())?;
        let address = listener.local_addr().map_err(|_| callback_unavailable())?;
        let shared = Arc::new(Shared {
            state,
            host: address.to_string(),
            origin: format!("http://{address}"),
            accepted: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            answer,
            connections: Mutex::new(Vec::new()),
        });
        let accepting = Arc::clone(&shared);
        let accept = thread::spawn(move || accept_loop(&listener, &accepting));
        let deadline = Arc::new(Gate::default());
        let (timer, expiring) = (Arc::clone(&deadline), Arc::clone(&shared));
        thread::spawn(move || {
            if timer.timed_out(timeout) {
                expiring.answer.settle(Err(cancelled()));
            }
        });
        Ok(Self {
            shared,
            address,
            accept: Some(accept),
            deadline,
        })
    }

    pub(crate) fn origin(&self) -> &str {
        &self.shared.origin
    }

    /// Whether a valid callback was taken, so an opener that reports failure afterwards is not a failed sign-in.
    pub(crate) fn accepted(&self) -> bool {
        self.shared.accepted.load(Ordering::SeqCst)
    }
}

impl Drop for CallbackServer {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        self.deadline.open();
        let _ = TcpStream::connect(self.address);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
        for connection in lock(&self.shared.connections).drain(..) {
            let _ = connection.shutdown(Shutdown::Both);
        }
    }
}

fn accept_loop(listener: &TcpListener, shared: &Arc<Shared>) {
    for incoming in listener.incoming() {
        if shared.stopped.load(Ordering::SeqCst) {
            break;
        }
        match incoming {
            Ok(stream) => serve(stream, shared),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionAborted | ErrorKind::Interrupted
                ) => {}
            Err(_) => {
                shared.answer.settle(Err(callback_unavailable()));
                break;
            }
        }
    }
}

fn serve(stream: TcpStream, shared: &Arc<Shared>) {
    if let Ok(tracked) = stream.try_clone() {
        lock(&shared.connections).push(tracked);
    }
    let shared = Arc::clone(shared);
    thread::spawn(move || handle(stream, &shared));
}

fn handle(mut stream: TcpStream, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    if let Some(request) = read_request(&mut stream) {
        let reply = reply_to(&request, shared);
        let _ = write_reply(&mut stream, &reply);
        if let Some(code) = reply.code {
            shared.answer.settle(Ok(code));
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.as_str() == name)
            .map(|(_, value)| value.as_str())
    }
}

struct Reply {
    status: u16,
    body: &'static str,
    code: Option<String>,
}

impl Reply {
    fn plain(status: u16, body: &'static str) -> Self {
        Self {
            status,
            body,
            code: None,
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            return parse_head(buffer.get(..end)?);
        }
        if buffer.len() > MAX_HEAD_BYTES {
            return None;
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(chunk.get(..read)?);
    }
}

fn parse_head(head: &[u8]) -> Option<Request> {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split("\r\n");
    let mut start = lines.next()?.split(' ');
    let (method, target, version) = (start.next()?, start.next()?, start.next()?);
    if start.next().is_some() || !version.starts_with("HTTP/") {
        return None;
    }
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    Some(Request {
        method: method.to_string(),
        target: target.to_string(),
        headers,
    })
}

fn reply_to(request: &Request, shared: &Shared) -> Reply {
    let Some(callback) = callback_url(request, shared) else {
        return Reply::plain(404, "Not found");
    };
    match authorized_code(&callback, shared) {
        Some(code) => Reply {
            status: 200,
            body: "Return to the terminal to finish signing in.",
            code: Some(code),
        },
        None => Reply::plain(400, "Invalid sign-in response"),
    }
}

/// The request's URL when it is a GET of this server's own `/callback`: the right Host, no proxy headers, and a
/// target that stays on this origin.
fn callback_url(request: &Request, shared: &Shared) -> Option<Url> {
    if request.method != "GET" || request.header("host") != Some(shared.host.as_str()) {
        return None;
    }
    let forwarded = request.headers.iter().any(|(name, value)| {
        (name == "forwarded" || name == "x-forwarded-for") && !value.is_empty()
    });
    if forwarded {
        return None;
    }
    let base = Url::parse(&shared.origin).ok()?;
    let url = base.join(&request.target).ok()?;
    (url.origin() == base.origin() && url.path() == "/callback").then_some(url)
}

/// The `code` of a callback that carries exactly one matching `state` and exactly one nonempty `code`, taken at
/// most once.
fn authorized_code(callback: &Url, shared: &Shared) -> Option<String> {
    let mut states = Vec::new();
    let mut codes = Vec::new();
    for (name, value) in callback.query_pairs() {
        match &*name {
            "state" => states.push(value.into_owned()),
            "code" => codes.push(value.into_owned()),
            _ => {}
        }
    }
    let ([supplied], [code]) = (states.as_slice(), codes.as_slice()) else {
        return None;
    };
    if shared.accepted.load(Ordering::SeqCst)
        || code.is_empty()
        || !same_bytes(supplied.as_bytes(), shared.state.as_bytes())
    {
        return None;
    }
    if shared.accepted.swap(true, Ordering::SeqCst) {
        return None;
    }
    Some(code.clone())
}

/// `timingSafeEqual` for values already known to be the same length.
fn same_bytes(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

fn write_reply(stream: &mut TcpStream, reply: &Reply) -> std::io::Result<()> {
    let reason = match reply.status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let head = format!(
        "HTTP/1.1 {} {reason}\r\ncache-control: no-store\r\nreferrer-policy: no-referrer\r\n\
         content-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        reply.status,
        reply.body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(reply.body.as_bytes())?;
    stream.flush()
}

#[cfg(test)]
#[path = "loopback_server_tests.rs"]
mod tests;
