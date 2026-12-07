use std::sync::Arc;
use std::time::Duration;

use account_core::keychain_helper::approval_cache::{
    ApprovalAnswer, ItemAttributes, process_approval_cache,
};
use account_core::keychain_helper::process_state::keychain_process_state;
use tokio::sync::{Barrier, oneshot};

#[tokio::test]
async fn process_callers_share_the_approval_cache() {
    let first = process_approval_cache();
    let second = process_approval_cache();
    first.discard();
    let attributes = ItemAttributes {
        cdat: 1.0,
        mdat: 2.0,
    };
    let flight = first.approve(move || async move {
        Ok(ApprovalAnswer::Approved {
            value: "shared".to_owned(),
            attributes,
        })
    });
    tokio::time::timeout(Duration::from_secs(5), flight.wait())
        .await
        .expect("approval timed out")
        .expect("approval");
    assert_eq!(second.consume(attributes).as_deref(), Some("shared"));
    second.discard();
    assert_eq!(first.consume(attributes), None);
}

#[tokio::test]
async fn concurrent_prompt_reservations_have_one_winner() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("prompt.lock");
    let barrier = Arc::new(Barrier::new(3));
    let start_first = Arc::clone(&barrier);
    let first_path = path.clone();
    let first = tokio::spawn(async move {
        start_first.wait().await;
        keychain_process_state()
            .held_prompt_locks
            .lock()
            .expect("prompt locks")
            .insert(first_path)
    });
    let start_second = Arc::clone(&barrier);
    let second_path = path.clone();
    let second = tokio::spawn(async move {
        start_second.wait().await;
        keychain_process_state()
            .held_prompt_locks
            .lock()
            .expect("prompt locks")
            .insert(second_path)
    });
    barrier.wait().await;
    let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(first, second)
    })
    .await
    .expect("reservations timed out");
    assert_ne!(first.expect("first task"), second.expect("second task"));
    assert!(
        keychain_process_state()
            .held_prompt_locks
            .lock()
            .expect("prompt locks")
            .remove(&path)
    );
}

#[tokio::test]
async fn process_secrets_queue_serializes_callers() {
    let state = keychain_process_state();
    let first = state.secrets_queue.lock().await;
    let (started_tx, started_rx) = oneshot::channel();
    let (acquired_tx, acquired_rx) = oneshot::channel();
    let second = tokio::spawn(async move {
        started_tx.send(()).expect("started receiver");
        let _guard = keychain_process_state().secrets_queue.lock().await;
        acquired_tx.send(()).expect("acquired receiver");
    });
    tokio::time::timeout(Duration::from_secs(5), started_rx)
        .await
        .expect("second caller did not start")
        .expect("started sender");
    assert!(state.secrets_queue.try_lock().is_err());
    drop(first);
    tokio::time::timeout(Duration::from_secs(5), acquired_rx)
        .await
        .expect("second caller did not acquire")
        .expect("acquired sender");
    second.await.expect("second caller");
}
