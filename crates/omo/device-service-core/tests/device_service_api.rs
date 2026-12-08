#![cfg(unix)]

use crate::handshake_support::{Prove, fake_owner, options, private_state_dir};
use device_service_core::local_api::connect_local_api;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

#[tokio::test]
async fn status_includes_sign_in_reason_only_for_compatible_services() {
    for (version, asks_reason) in [
        ("0.1.0", false),
        ("0.1.30", false),
        ("0.1.31-rc.1", false),
        ("0.1.31", true),
        ("0.1.56", true),
        ("1.0.0", true),
    ] {
        let (_dir, state_dir, token) = private_state_dir();
        let owner = fake_owner(&state_dir, token, Prove::ThisBootToken, version);
        let client = connect_local_api(options(&state_dir))
            .await
            .expect("connect");
        let status = client.status().await.expect("status");
        assert_eq!(
            status
                .get("detail")
                .and_then(|detail| detail.get("sign_in_reason"))
                .and_then(Value::as_str),
            asks_reason.then_some("credential_expired"),
            "service version {version}"
        );
        client.close().await;
        tokio::time::timeout(Duration::from_secs(5), owner)
            .await
            .expect("owner stopped")
            .expect("owner task");
    }
}

#[tokio::test]
async fn registered_endpoints_can_be_listed_and_one_withdrawn() {
    let (_dir, state_dir, token) = private_state_dir();
    let owner = fake_owner(&state_dir, token, Prove::ThisBootToken, "0.1.35");
    let client = connect_local_api(options(&state_dir))
        .await
        .expect("connect");
    for path in ["/work/agent", "/home/user/agent", "/tmp/profile/agent"] {
        client
            .register_endpoint(Path::new(path))
            .await
            .expect("register");
    }
    client
        .unregister_endpoint(Path::new("/tmp/profile/agent"))
        .await
        .expect("unregister");
    assert_eq!(
        client.registered_endpoints().await.expect("list"),
        vec!["/home/user/agent", "/work/agent"]
    );
    client.close().await;
    tokio::time::timeout(Duration::from_secs(5), owner)
        .await
        .expect("owner stopped")
        .expect("owner task");
}

#[tokio::test]
async fn registered_endpoints_surfaces_unknown_type_on_older_services() {
    let (_dir, state_dir, token) = private_state_dir();
    let owner = fake_owner(&state_dir, token, Prove::ThisBootToken, "0.1.34");
    let client = connect_local_api(options(&state_dir))
        .await
        .expect("connect");
    let error = client
        .registered_endpoints()
        .await
        .expect_err("unsupported");
    assert_eq!(error.code, "unknown_type");
    client.close().await;
    let seen = tokio::time::timeout(Duration::from_secs(5), owner)
        .await
        .expect("owner stopped")
        .expect("owner task");
    assert_eq!(
        seen.iter()
            .filter(|request| request["type"] == "endpoints.list")
            .count(),
        1
    );
}
