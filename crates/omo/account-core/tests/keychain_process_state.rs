use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use account_core::keychain_helper::approval_cache::{
    ApprovalAnswer, ItemAttributes, process_approval_cache,
};
use account_core::keychain_helper::process_state::keychain_process_state;
use tokio::sync::oneshot;

#[tokio::test]
async fn process_callers_share_the_approval_cache() {
    let first = process_approval_cache();
    let second = process_approval_cache();
    first.discard();
    let attributes = ItemAttributes {
        cdat: 1.0,
        mdat: 2.0,
    };
    let flight = first.approve("shared".to_owned(), move || async move {
        Ok(ApprovalAnswer::Approved {
            value: "shared".to_owned(),
            attributes,
        })
    });
    tokio::time::timeout(Duration::from_secs(5), flight.wait())
        .await
        .expect("approval timed out")
        .expect("approval");
    assert_eq!(
        second.consume("shared", attributes).as_deref(),
        Some("shared")
    );
    second.discard();
    assert_eq!(first.consume("shared", attributes), None);
}

#[tokio::test]
async fn process_secrets_queue_serializes_callers() {
    // This pins that both call sites resolve the same process-wide record, so one owner of the queue blocks the other;
    // a per-copy state (one per loaded extension) would let both hold it at once and this would fail.
    let state = keychain_process_state();
    let first = state.secrets_queue.lock().await;
    let acquired = Arc::new(AtomicBool::new(false));
    let second_acquired = Arc::clone(&acquired);
    let (started_tx, started_rx) = oneshot::channel();
    let (acquired_tx, acquired_rx) = oneshot::channel();
    let second = tokio::spawn(async move {
        started_tx.send(()).expect("started receiver");
        let _guard = keychain_process_state().secrets_queue.lock().await;
        second_acquired.store(true, Ordering::SeqCst);
        acquired_tx.send(()).expect("acquired receiver");
    });
    tokio::time::timeout(Duration::from_secs(5), started_rx)
        .await
        .expect("second caller did not start")
        .expect("started sender");
    assert!(!acquired.load(Ordering::SeqCst));
    drop(first);
    tokio::time::timeout(Duration::from_secs(5), acquired_rx)
        .await
        .expect("second caller did not acquire")
        .expect("acquired sender");
    assert!(acquired.load(Ordering::SeqCst));
    second.await.expect("second caller");
}
