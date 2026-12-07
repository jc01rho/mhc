use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::Duration;

use serde_json::json;
use tokio::sync::oneshot;

use super::{Pending, PendingRequest, Shared};

#[test]
fn cancelled_request_releases_waiter_and_ignores_its_late_answer() {
    let (sender, mut receiver) = oneshot::channel();
    let mut waiting = HashMap::new();
    waiting.insert("1".to_owned(), sender);
    let shared = Shared {
        writer: tokio::sync::Mutex::new(None),
        pending: Mutex::new(Pending {
            waiting,
            ..Pending::default()
        }),
        subscribers: Mutex::new(Vec::new()),
        next_id: AtomicU64::new(2),
        ended: AtomicBool::new(false),
        oversized: AtomicU64::new(0),
        request_timeout: Duration::from_secs(30),
    };
    {
        let _request = PendingRequest {
            shared: &shared,
            id: "1".into(),
        };
    }
    assert!(matches!(
        receiver.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    assert!(
        shared
            .settle(&json!({ "id": "1", "ok": true, "data": {} }))
            .is_ok()
    );
    assert!(
        shared
            .settle(&json!({ "id": "1", "ok": true, "data": {} }))
            .is_err()
    );
}
