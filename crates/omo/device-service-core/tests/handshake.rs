#![cfg(unix)]

use crate::handshake_support::{Prove, fake_owner, options, private_state_dir};
use device_service_core::local_api::access::{
    EntryKind, SOCKET_FILE, TOKEN_FILE, posix_secure_file,
};
use device_service_core::local_api::connect_local_api;
use device_service_core::local_api::transport::is_service_not_running;
use std::os::unix::fs::PermissionsExt;
use tokio::net::UnixListener;

#[tokio::test]
async fn a_proven_owner_is_authenticated_before_any_request() {
    let (_dir, state_dir, token) = private_state_dir();
    let owner = fake_owner(&state_dir, token, Prove::ThisBootToken, "0.0.0-test");
    let client = connect_local_api(options(&state_dir))
        .await
        .expect("connect");
    assert_eq!(client.service_version(), "0.0.0-test");
    assert!(client.has_capability("devices"));
    assert_eq!(client.status().await.expect("status")["state"], "connected");
    client.close().await;
    let seen = owner.await.expect("owner");
    let types: Vec<&str> = seen
        .iter()
        .filter_map(|line| line["type"].as_str())
        .collect();
    assert_eq!(types, vec!["hello", "authenticate", "status.get"]);
    assert_eq!(seen[0]["v"], 1);
    assert_eq!(seen[0]["client"]["name"], "omo");
}

#[tokio::test]
async fn an_owner_proving_a_stale_token_is_refused_and_gets_no_request() {
    let (_dir, state_dir, token) = private_state_dir();
    let owner = fake_owner(&state_dir, token, Prove::StaleToken, "0.0.0-test");
    let error = connect_local_api(options(&state_dir))
        .await
        .err()
        .expect("a stale proof is refused");
    assert_eq!(error.code, "server_proof_invalid");
    let seen = owner.await.expect("owner");
    assert_eq!(seen.len(), 1, "the client sent nothing but its hello");
}

#[tokio::test]
async fn an_insecure_state_dir_is_refused_before_connecting() {
    let (_dir, state_dir, _token) = private_state_dir();
    let missing = connect_local_api(options(&state_dir))
        .await
        .err()
        .expect("no socket");
    assert_eq!(missing.code, "insecure_state_dir");
    assert!(is_service_not_running(&missing));

    let _listener = UnixListener::bind(state_dir.join(SOCKET_FILE)).expect("bind");
    posix_secure_file(&state_dir.join(SOCKET_FILE), EntryKind::Socket).expect("socket");
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let open = connect_local_api(options(&state_dir))
        .await
        .err()
        .expect("open dir");
    assert_eq!(open.code, "insecure_state_dir");
    assert!(!is_service_not_running(&open));

    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    let token = state_dir.join(TOKEN_FILE);
    let real = state_dir.join("real-token");
    std::fs::rename(&token, &real).expect("move");
    std::os::unix::fs::symlink(&real, &token).expect("symlink");
    let linked = connect_local_api(options(&state_dir))
        .await
        .err()
        .expect("symlinked token");
    assert_eq!(linked.code, "insecure_state_dir");
}
