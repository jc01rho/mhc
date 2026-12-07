#![cfg(unix)]

use crate::handshake_support::{Prove, fake_owner, private_state_dir};
use device_service_core::application_topic::{
    SendApplicationTopicMessage, SendApplicationTopicResult, send_application_topic_message,
};
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn application_topic_send_reports_accepted_refused_and_uncertain_outcomes() {
    for (device, expected) in [
        (
            "peer",
            SendApplicationTopicResult::Accepted {
                seq: 7,
                inbox_path: "/remote/inbox/chat.jsonl".into(),
            },
        ),
        (
            "refused",
            SendApplicationTopicResult::Refused {
                code: "inbox_unavailable".into(),
                reason: "no inbox".into(),
            },
        ),
        (
            "uncertain",
            SendApplicationTopicResult::Uncertain {
                reason: "timeout: late".into(),
            },
        ),
        (
            "missing",
            SendApplicationTopicResult::Refused {
                code: "peer_not_found".into(),
                reason: "no such device".into(),
            },
        ),
        (
            "close",
            SendApplicationTopicResult::Uncertain {
                reason: "the connection closed before the result".into(),
            },
        ),
    ] {
        let (_dir, state_dir, token) = private_state_dir();
        let owner = fake_owner(&state_dir, token, Prove::ThisBootToken, "0.1.57");
        let outcome = send_application_topic_message(
            SendApplicationTopicMessage {
                device,
                topic: "chat",
                body: json!({ "text": "hi" }),
            },
            Some(&state_dir),
            "5.1.101",
        )
        .await
        .expect("send");
        assert_eq!(outcome, expected);
        tokio::time::timeout(Duration::from_secs(5), owner)
            .await
            .expect("owner stopped")
            .expect("owner task");
    }
}

#[tokio::test]
async fn application_topic_send_rejects_invalid_topic_before_connecting() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let result = send_application_topic_message(
        SendApplicationTopicMessage {
            device: "peer",
            topic: "../escape",
            body: json!("message"),
        },
        Some(dir.path()),
        "5.1.101",
    )
    .await
    .expect("send");
    assert!(matches!(
        result,
        SendApplicationTopicResult::Refused { code, .. } if code == "invalid_topic"
    ));
}
