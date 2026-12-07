//! Source: packages/memory-core/src/sync/recovery/recover-membership.test.ts.

use super::*;
use crate::sync::{
    crypto::{
        anchor::{ChainAnchor, creator_anchor},
        rejection::RejectionCounter,
        signatures::sha256_b64,
        trust_pin::pin_trust_anchor,
    },
    keyring_port::DeviceKeyring,
    recovery::testing::{ACCOUNT, Server, device},
};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Inspected<'a> {
    source: &'a dyn RecoveryTransport,
    key_reads: AtomicUsize,
    broken_entries: bool,
}

impl RecoveryTransport for Inspected<'_> {
    fn list_keys(&self) -> PortFuture<'_, Value> {
        self.key_reads.fetch_add(1, Ordering::SeqCst);
        self.source.list_keys()
    }

    fn list_entries(&self) -> PortFuture<'_, Value> {
        if self.broken_entries {
            Box::pin(async { Ok(Value::Null) })
        } else {
            self.source.list_entries()
        }
    }

    fn list_recovery_wraps(&self) -> PortFuture<'_, Value> {
        self.source.list_recovery_wraps()
    }

    fn append_keys(&self, request: KeyringAppendRequest) -> PortFuture<'_, AppendResult> {
        self.source.append_keys(request)
    }

    fn recovery_join(&self, request: KeyringAppendRequest) -> PortFuture<'_, AppendResult> {
        self.source.recovery_join(request)
    }
}

async fn pin_member(state_dir: &Path, server: &Server, member: &dyn DeviceKeyring) {
    let mut rejections = RejectionCounter::default();
    let state = load_served_chain(
        server,
        ACCOUNT,
        &mut rejections,
        ChainAnchor::Bootstrap(creator_anchor(ACCOUNT.into(), member)),
    )
    .await
    .expect("read genesis")
    .expect("verified genesis");
    pin_trust_anchor(state_dir, ACCOUNT, state.pin().expect("pin candidate")).expect("pin");
}

#[tokio::test]
async fn status_checks_membership_once_and_hides_an_unavailable_chain() {
    let pinned = tempfile::tempdir().expect("pinned state");
    let fresh = tempfile::tempdir().expect("fresh state");
    let member = device(11);
    let member_id = member.principal().id;
    let server = Server::new(&member, pinned.path());
    pin_member(pinned.path(), &server, &member).await;
    let transport = Inspected {
        source: &server,
        key_reads: AtomicUsize::new(0),
        broken_entries: false,
    };

    let status = read_recovery_status(RecoveryStatusInput {
        transport: &transport,
        account: ACCOUNT,
        state_dir: pinned.path(),
        device_id: &member_id,
    })
    .await
    .expect("status");
    assert_eq!(
        status,
        Some(RecoveryStatus::Available {
            method: RecoveryMethod::Passkey,
            member: true,
        })
    );
    assert_eq!(transport.key_reads.load(Ordering::SeqCst), 1);

    let status = read_recovery_status(RecoveryStatusInput {
        transport: &server,
        account: ACCOUNT,
        state_dir: fresh.path(),
        device_id: &member_id,
    })
    .await
    .expect("status");
    assert_eq!(
        status,
        Some(RecoveryStatus::Available {
            method: RecoveryMethod::Passkey,
            member: false,
        })
    );

    let broken = Inspected {
        source: &server,
        key_reads: AtomicUsize::new(0),
        broken_entries: true,
    };
    assert_eq!(
        read_recovery_status(RecoveryStatusInput {
            transport: &broken,
            account: ACCOUNT,
            state_dir: pinned.path(),
            device_id: &member_id,
        })
        .await
        .expect("status"),
        None
    );
}

#[tokio::test]
async fn status_reports_conflicting_and_corrupt_pins() {
    let pinned = tempfile::tempdir().expect("pinned state");
    let member = device(11);
    let server = Server::new(&member, pinned.path());
    pin_member(pinned.path(), &server, &member).await;
    let other = device(12);
    let other_id = other.principal().id;
    let other_server = Server::new(&other, pinned.path());

    assert_eq!(
        read_recovery_status(RecoveryStatusInput {
            transport: &other_server,
            account: ACCOUNT,
            state_dir: pinned.path(),
            device_id: &other_id,
        })
        .await
        .expect("status"),
        Some(RecoveryStatus::Blocked {
            blocked: RecoveryStatusBlocker::PinConflict,
        })
    );

    let pin_file = pinned
        .path()
        .join("trust-anchor")
        .join(sha256_b64(ACCOUNT.as_bytes()))
        .join("pin.json");
    std::fs::write(pin_file, "{").expect("corrupt pin");
    assert_eq!(
        read_recovery_status(RecoveryStatusInput {
            transport: &server,
            account: ACCOUNT,
            state_dir: pinned.path(),
            device_id: &other_id,
        })
        .await
        .expect("status"),
        Some(RecoveryStatus::Blocked {
            blocked: RecoveryStatusBlocker::PinCorrupt,
        })
    );
}

struct KeyRows(Value);

impl RecoveryTransport for KeyRows {
    fn list_keys(&self) -> PortFuture<'_, Value> {
        Box::pin(async { Ok(self.0.clone()) })
    }
    fn list_entries(&self) -> PortFuture<'_, Value> {
        Box::pin(async { Ok(Value::Null) })
    }
    fn list_recovery_wraps(&self) -> PortFuture<'_, Value> {
        Box::pin(async { Ok(Value::Null) })
    }
    fn append_keys(&self, _request: KeyringAppendRequest) -> PortFuture<'_, AppendResult> {
        Box::pin(async { Ok(Err(super::super::ports::TransportRefusal::Refused)) })
    }
    fn recovery_join(&self, _request: KeyringAppendRequest) -> PortFuture<'_, AppendResult> {
        Box::pin(async { Ok(Err(super::super::ports::TransportRefusal::Refused)) })
    }
}

#[tokio::test]
async fn a_malformed_served_list_never_reports_a_pin_conflict() {
    let state = tempfile::tempdir().expect("pinned state");
    let member = device(11);
    let member_id = member.principal().id;
    let server = Server::new(&member, state.path());
    pin_member(state.path(), &server, &member).await;

    let shaped = KeyRowsWithEntries(
        json!([{"seq": 1, "digest": "foreign-genesis", "keyring_link": "link"}, null]),
        json!([]),
    );
    assert_eq!(
        read_recovery_status(RecoveryStatusInput {
            transport: &shaped,
            account: ACCOUNT,
            state_dir: state.path(),
            device_id: &member_id,
        })
        .await
        .expect("status"),
        None,
        "a hostile row must read as a transient failure, not a lasting pin conflict"
    );
}

struct KeyRowsWithEntries(Value, Value);

#[tokio::test]
async fn a_well_formed_foreign_genesis_reports_a_pin_conflict() {
    let state = tempfile::tempdir().expect("pinned state");
    let member = device(11);
    let member_id = member.principal().id;
    let server = Server::new(&member, state.path());
    pin_member(state.path(), &server, &member).await;

    let row = json!({"seq": 1, "digest": "foreign-genesis", "keyring_link": "link"});
    let shaped = KeyRowsWithEntries(
        json!([{"seq": 1, "digest": "foreign-genesis", "keyring_link": "link"}]),
        json!([row]),
    );
    assert_eq!(
        read_recovery_status(RecoveryStatusInput {
            transport: &shaped,
            account: ACCOUNT,
            state_dir: state.path(),
            device_id: &member_id,
        })
        .await
        .expect("status"),
        Some(RecoveryStatus::Blocked {
            blocked: RecoveryStatusBlocker::PinConflict,
        }),
        "an intact chain from another genesis is a pin conflict, not a transient failure"
    );
}

impl RecoveryTransport for KeyRowsWithEntries {
    fn list_keys(&self) -> PortFuture<'_, Value> {
        Box::pin(async { Ok(self.0.clone()) })
    }
    fn list_entries(&self) -> PortFuture<'_, Value> {
        Box::pin(async { Ok(self.1.clone()) })
    }
    fn list_recovery_wraps(&self) -> PortFuture<'_, Value> {
        Box::pin(async { Ok(Value::Null) })
    }
    fn append_keys(&self, _request: KeyringAppendRequest) -> PortFuture<'_, AppendResult> {
        Box::pin(async { Ok(Err(super::super::ports::TransportRefusal::Refused)) })
    }
    fn recovery_join(&self, _request: KeyringAppendRequest) -> PortFuture<'_, AppendResult> {
        Box::pin(async { Ok(Err(super::super::ports::TransportRefusal::Refused)) })
    }
}

#[tokio::test]
async fn local_transport_classifies_each_available_recovery_method() {
    let state = tempfile::tempdir().expect("fresh state");
    let passkey = json!({"body": {
        "kind": "recovery-key", "credential_id": "passkey", "enrollment_nonce": "nonce",
        "survivable": "synced"
    }});
    let phrase = json!({"body": {
        "kind": "recovery-key", "credential_id": "phrase", "enrollment_nonce": "nonce",
        "survivable": "phrase", "sealing_public_key": "seal", "signing_public_key": "sign"
    }});
    for (rows, method) in [
        (vec![], RecoveryMethod::None),
        (vec![passkey.clone()], RecoveryMethod::Passkey),
        (vec![phrase.clone()], RecoveryMethod::Phrase),
        (vec![passkey, phrase], RecoveryMethod::Both),
    ] {
        let transport = KeyRows(json!(rows));
        let status = read_recovery_status(RecoveryStatusInput {
            transport: &transport,
            account: ACCOUNT,
            state_dir: state.path(),
            device_id: "device",
        })
        .await
        .expect("status");
        assert_eq!(
            status,
            Some(RecoveryStatus::Available {
                method,
                member: false,
            })
        );
    }
}

#[test]
fn status_serializes_to_the_recovery_wire_shape() {
    assert_eq!(
        serde_json::to_value(RecoveryStatus::Available {
            method: RecoveryMethod::Both,
            member: true,
        })
        .expect("serialize status"),
        json!({"method": "both", "member": true})
    );
    assert_eq!(
        serde_json::to_value(RecoveryStatus::Blocked {
            blocked: RecoveryStatusBlocker::PinConflict,
        })
        .expect("serialize blocker"),
        json!({"blocked": "pin-conflict"})
    );
}
