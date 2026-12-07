use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use account_core::loopback::OpenBrowser;

use crate::http::{FakeApi, Request, Response};
use crate::support::{grant, loopback_options, opened, parse_authorize, run_loopback};

fn flipped(character: char) -> char {
    if character == 'A' { 'B' } else { 'A' }
}

fn with_first_character_flipped(state: &str) -> String {
    let mut characters: Vec<char> = state.chars().collect();
    if let Some(first) = characters.first_mut() {
        *first = flipped(*first);
    }
    characters.into_iter().collect()
}

fn with_last_character_flipped(state: &str) -> String {
    let mut characters: Vec<char> = state.chars().collect();
    if let Some(last) = characters.last_mut() {
        *last = flipped(*last);
    }
    characters.into_iter().collect()
}

// Rust has no spy on the listener, so the bind address and the ephemeral port are read from the redirect URI the
// server announced: that URI is built from the address the listener actually bound.
fn real_loopback_callback_enforces(property: &'static str) {
    let api = FakeApi::start(|_: &Request| Response::json(200, &grant()));
    let open: OpenBrowser = Arc::new(move |url: &str| {
        let authorize = parse_authorize(url);
        if property == "bind-address" {
            assert_eq!(authorize.redirect.host_str(), Some("127.0.0.1"));
        }
        if property == "ephemeral-port" {
            assert!(authorize.redirect.port().is_some_and(|port| port > 0));
        }
        let status = |state: &str| {
            authorize
                .get(&[("code", "one-use-code"), ("state", state)], &[])
                .status
        };
        assert_eq!(status("short"), 400);
        if property == "state-mismatch-position" {
            let state = authorize.state.as_str();
            let mismatches = [
                with_first_character_flipped(state),
                with_last_character_flipped(state),
                format!("{state}A"),
            ];
            for mismatch in &mismatches {
                assert_eq!(status(mismatch), 400);
            }
        }
        assert_eq!(status(authorize.state.as_str()), 200);
        if property == "single-use" {
            assert_eq!(status(authorize.state.as_str()), 400);
        }
        opened(true)
    });
    let (result, session) = run_loopback(&api, &loopback_options("https://signin.omo.dev", open));
    result.expect("the browser sign-in");
    assert_eq!(session.saved().len(), 1);
}

#[test]
fn real_loopback_callback_enforces_bind_address() {
    real_loopback_callback_enforces("bind-address");
}

#[test]
fn real_loopback_callback_enforces_ephemeral_port() {
    real_loopback_callback_enforces("ephemeral-port");
}

#[test]
fn real_loopback_callback_enforces_single_use() {
    real_loopback_callback_enforces("single-use");
}

#[test]
fn real_loopback_callback_enforces_state_mismatch_position() {
    real_loopback_callback_enforces("state-mismatch-position");
}

fn rejects_an_unsafe_accounts_override(accounts: &str) {
    let api = FakeApi::start(|_: &Request| Response::json(200, &grant()));
    let was_opened = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&was_opened);
    let open: OpenBrowser = Arc::new(move |_: &str| {
        flag.store(true, Ordering::SeqCst);
        opened(false)
    });
    let (result, session) = run_loopback(&api, &loopback_options(accounts, open));
    assert!(result.is_err());
    assert!(!was_opened.load(Ordering::SeqCst));
    assert!(session.saved().is_empty());
}

#[test]
fn loopback_rejects_unsafe_accounts_override_http_example_com() {
    rejects_an_unsafe_accounts_override("http://example.com");
}

#[test]
fn loopback_rejects_unsafe_accounts_override_javascript() {
    rejects_an_unsafe_accounts_override("javascript:alert(1)");
}

#[test]
fn loopback_rejects_unsafe_accounts_override_file() {
    rejects_an_unsafe_accounts_override("file:///tmp/test");
}

#[test]
fn loopback_rejects_unsafe_accounts_override_localhost() {
    rejects_an_unsafe_accounts_override("http://localhost:8080");
}
