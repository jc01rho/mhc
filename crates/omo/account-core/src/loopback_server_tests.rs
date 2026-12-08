use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use futures::executor::block_on;

use super::*;

fn start(
    timeout: Duration,
) -> (
    CallbackServer,
    futures::channel::oneshot::Receiver<Result<String, LoginError>>,
) {
    let (answer, received) = First::<Result<String, LoginError>>::new();
    let server = CallbackServer::start("state".to_string(), Arc::clone(&answer), timeout)
        .expect("a callback server");
    (server, received)
}

#[test]
fn the_deadline_settles_the_answer_as_cancelled() {
    let (server, received) = start(Duration::from_millis(20));
    let settled = block_on(received).expect("an answer");
    let error = settled.expect_err("a timed-out sign-in");
    assert_eq!(error.to_string(), "Browser sign-in cancelled or timed out.");
    drop(server);
}

#[test]
fn dropping_the_server_closes_the_listener() {
    let (server, _received) = start(Duration::from_secs(600));
    let address = server.address;
    assert!(TcpStream::connect(address).is_ok());
    drop(server);
    assert!(TcpStream::connect(address).is_err());
}

#[test]
fn the_server_announces_a_loopback_origin_on_a_real_port() {
    let (server, _received) = start(Duration::from_secs(600));
    assert!(server.origin().starts_with("http://127.0.0.1:"));
    assert!(server.address.port() > 0);
    assert!(!server.accepted());
}
