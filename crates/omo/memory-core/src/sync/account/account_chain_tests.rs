// Source: packages/memory-core/src/sync/account/account-chain.test.ts.
use super::tests::{options, service};
use super::{account_chain::*, http::*};
use crate::sync::{
    crypto::{
        anchor::{ChainAnchor, creator_anchor},
        rejection::RejectionCounter,
    },
    recovery::testing::{ACCOUNT, Server, device},
};
use serde_json::json;
use std::{cell::Cell, rc::Rc};

#[tokio::test]
async fn identical_disagreement_backs_off_but_changed_entries_are_checked_immediately() {
    let dir = tempfile::tempdir().expect("temp");
    let keyring = Rc::new(device(1));
    let server = Server::new(keyring.as_ref(), dir.path());
    let service = service(server.rows.lock().expect("rows").clone(), Some(1));
    let original_digest = service.rows.borrow()[0]["digest"].clone();
    let now = Rc::new(Cell::new(0));
    let clock = now.clone();
    let mut chain = open_account_chain_with_clock(
        ACCOUNT.into(),
        ChainAnchor::Bootstrap(creator_anchor(ACCOUNT.into(), keyring.as_ref())),
        keyring,
        create_account_http(options(service.clone())),
        RejectionCounter::default(),
        Some(Rc::new(move || clock.get())),
    )
    .await
    .expect("chain");
    assert_eq!(service.key_reads.get(), 1);

    now.set(1_000);
    assert!(matches!(
        chain.reach(1).await.expect("held"),
        ChainPosition::Pending(HeldReason::Inconsistent)
    ));
    assert_eq!(service.key_reads.get(), 1);

    now.set(DISAGREEMENT_BACKOFF_MS);
    chain.reach(1).await.expect("first retry");
    assert_eq!(service.key_reads.get(), 2);
    now.set(DISAGREEMENT_BACKOFF_MS * 2);
    chain.reach(1).await.expect("still held");
    assert_eq!(service.key_reads.get(), 2);
    now.set(DISAGREEMENT_BACKOFF_MS * 3);
    chain.reach(1).await.expect("second retry");
    assert_eq!(service.key_reads.get(), 3);

    for instant in [420_000, 900_000, 1_860_000] {
        now.set(instant);
        chain.reach(1).await.expect("later retry");
    }
    assert_eq!(service.key_reads.get(), 6);
    now.set(3_659_999);
    chain.reach(1).await.expect("within capped wait");
    assert_eq!(service.key_reads.get(), 6);
    now.set(3_660_000);
    chain.reach(1).await.expect("capped retry");
    assert_eq!(service.key_reads.get(), 7);

    now.set(3_660_001);
    service.rows.borrow_mut()[0]["digest"] = json!("changed");
    chain.reach(1).await.expect("changed entry");
    assert_eq!(service.key_reads.get(), 8);
    service.rows.borrow_mut()[0]["digest"] = original_digest;
    service.mismatch.set(None);
    assert!(matches!(
        chain.reach(1).await.expect("agreed entry"),
        ChainPosition::Keyring
    ));
    assert_eq!(service.key_reads.get(), 9);
}

#[tokio::test]
async fn a_gap_before_a_disagreeing_keyring_row_remains_a_sequence_gap() {
    use super::verifier::create_chain_verifier;
    use crate::sync::engine::ports::{EntryKind, PulledEntry, RefusalCode, Verdict, Verifier};

    let dir = tempfile::tempdir().expect("temp");
    let keyring = Rc::new(device(1));
    let server = Server::new(keyring.as_ref(), dir.path());
    let mut rows = server.rows.lock().expect("rows").clone();
    let mut later = rows[0].clone();
    later["seq"] = json!(3);
    later["digest"] = json!("entry-digest");
    rows.push(later);
    let service = service(rows, Some(3));
    let mut chain = open_account_chain_with_clock(
        ACCOUNT.into(),
        ChainAnchor::Bootstrap(creator_anchor(ACCOUNT.into(), keyring.as_ref())),
        keyring,
        create_account_http(options(service)),
        RejectionCounter::default(),
        Some(Rc::new(|| 0)),
    )
    .await
    .expect("chain");
    assert!(matches!(
        chain.reach(2).await.expect("gap"),
        ChainPosition::Unknown
    ));
    assert!(matches!(
        chain.reach(3).await.expect("disagreement"),
        ChainPosition::Pending(HeldReason::Inconsistent)
    ));

    let verifier = create_chain_verifier(
        Rc::new(tokio::sync::Mutex::new(chain)),
        vec![1; 16],
        RejectionCounter::default(),
    );
    let entry = |seq| PulledEntry {
        seq,
        kind: EntryKind::Keyring,
        batch_id: None,
        digest: String::new(),
        object_id: String::new(),
        author: String::new(),
    };
    assert_eq!(
        verifier.verify_entry(&entry(2), &[]).await.expect("gap"),
        Verdict::Refused(RefusalCode::SequenceGap)
    );
    assert_eq!(
        verifier
            .verify_entry(&entry(3), &[])
            .await
            .expect("disagreement"),
        Verdict::Refused(RefusalCode::ServerInconsistent)
    );
}

#[tokio::test]
async fn an_unreadable_row_remains_a_pending_sequence_gap() {
    let dir = tempfile::tempdir().expect("temp");
    let keyring = Rc::new(device(1));
    let server = Server::new(keyring.as_ref(), dir.path());
    let mut rows = server.rows.lock().expect("rows").clone();
    rows.push(json!({"seq":2,"kind":"unreadable"}));
    let mut chain = open_account_chain(
        ACCOUNT.into(),
        ChainAnchor::Bootstrap(creator_anchor(ACCOUNT.into(), keyring.as_ref())),
        keyring,
        create_account_http(options(service(rows, None))),
        RejectionCounter::default(),
    )
    .await
    .expect("chain");

    assert!(matches!(
        chain.reach(2).await.expect("unreadable"),
        ChainPosition::Pending(HeldReason::Unreadable)
    ));
}
