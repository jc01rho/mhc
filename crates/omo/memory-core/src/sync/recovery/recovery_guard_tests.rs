//! Source: packages/memory-core/src/sync/recovery/recover.ts and recover-membership.test.ts.

use super::{
    bridge::create_recovery_bridge, ports::*, recover::*, served_chain::load_served_chain,
    testing::*, write_hold::*,
};
use crate::sync::crypto::{
    anchor::{ChainAnchor, creator_anchor},
    entry::SyncAuthor,
    rejection::RejectionCounter,
    trust_pin::pin_trust_anchor,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct BridgeProbe<'a> {
    inner: &'a dyn RecoveryBridge,
    begins: AtomicUsize,
    misreport_credential: bool,
}

impl RecoveryBridge for BridgeProbe<'_> {
    fn prf_supported(&self) -> bool {
        self.inner.prf_supported()
    }
    fn enroll(&self, request: EnrollBridgeRequest) -> PortFuture<'_, EnrollBridgeResult> {
        self.inner.enroll(request)
    }
    fn recover_begin(&self, request: RecoverBeginRequest) -> PortFuture<'_, RecoverBeginResult> {
        self.begins.fetch_add(1, Ordering::SeqCst);
        self.inner.recover_begin(request)
    }
    fn recover_finish(&self, request: RecoverFinishRequest) -> PortFuture<'_, RecoverBridgeResult> {
        Box::pin(async move {
            let mut result = self.inner.recover_finish(request).await?;
            if self.misreport_credential
                && let Ok(recovered) = &mut result
            {
                recovered.credential_id = "different-credential".into();
            }
            Ok(result)
        })
    }
    fn recover_abort(&self, handle: &str) {
        self.inner.recover_abort(handle);
    }
    fn signal_removed<'a>(
        &'a self,
        rp_id: &'a str,
        credential_id: &'a str,
    ) -> PortFuture<'a, PlatformSignal> {
        self.inner.signal_removed(rp_id, credential_id)
    }
}

#[tokio::test]
async fn a_pinned_member_cannot_start_a_new_recovery() {
    let dir = tempfile::tempdir().expect("state");
    let member = device(11);
    let server = Server::new(&member, dir.path());
    let mut rejections = RejectionCounter::default();
    let state = load_served_chain(
        &server,
        ACCOUNT,
        &mut rejections,
        ChainAnchor::Bootstrap(creator_anchor(ACCOUNT.into(), &member)),
    )
    .await
    .expect("load")
    .expect("verified");
    pin_trust_anchor(dir.path(), ACCOUNT, state.pin().expect("pin")).expect("save pin");
    let inner = create_recovery_bridge(Arc::new(Authenticator::enrolled()), device(11));
    let bridge = BridgeProbe {
        inner: &inner,
        begins: AtomicUsize::new(0),
        misreport_credential: false,
    };

    let outcome = recover_on_fresh_device(RecoverInput {
        account: ACCOUNT,
        rp_id: RP,
        keyring: &member,
        bridge: Some(&bridge),
        transport: &server,
        rejections: &mut rejections,
        state_dir: dir.path(),
        acknowledge_unknown_credential: false,
        on_event: None,
    })
    .await
    .expect("recovery");
    assert_eq!(
        outcome,
        RecoverOutcome::Refused(RecoverRefusalReason::Local(
            RecoverLocalRefusal::AlreadyMember
        ))
    );
    assert_eq!(bridge.begins.load(Ordering::SeqCst), 0);
    assert_eq!(
        load_write_hold(dir.path(), ACCOUNT).expect("hold"),
        WriteHold::Released
    );
}

#[tokio::test]
async fn a_different_finished_credential_never_creates_a_hold_or_join() {
    let dir = tempfile::tempdir().expect("state");
    let member = device(11);
    let fresh = device(12);
    let server = Server::new(&member, dir.path());
    let inner = create_recovery_bridge(Arc::new(Authenticator::enrolled()), device(12));
    let bridge = BridgeProbe {
        inner: &inner,
        begins: AtomicUsize::new(0),
        misreport_credential: true,
    };
    let mut rejections = RejectionCounter::default();

    let outcome = recover_on_fresh_device(RecoverInput {
        account: ACCOUNT,
        rp_id: RP,
        keyring: &fresh,
        bridge: Some(&bridge),
        transport: &server,
        rejections: &mut rejections,
        state_dir: dir.path(),
        acknowledge_unknown_credential: false,
        on_event: None,
    })
    .await
    .expect("recovery");
    assert_eq!(
        outcome,
        RecoverOutcome::Refused(RecoverRefusalReason::Bridge(RecoverRefusal::KeyMismatch))
    );
    assert_eq!(bridge.begins.load(Ordering::SeqCst), 1);
    assert_eq!(
        load_write_hold(dir.path(), ACCOUNT).expect("hold"),
        WriteHold::Released
    );
    assert_eq!(server.rows.lock().expect("rows").len(), 1);
}

#[tokio::test]
async fn a_held_member_resumes_rotation_without_a_second_join() {
    let dir = tempfile::tempdir().expect("state");
    let member = device(11);
    let fresh = device(12);
    let mut server = Server::new(&member, dir.path());
    let fresh_principal = principal(&fresh);
    server.author = SyncAuthor::Device {
        id: fresh_principal.id,
        sealing_public_key: fresh_principal.sealing_public_key,
        signing_public_key: fresh_principal.signing_public_key,
    };
    server.refuse_rotation = true;
    let bridge = create_recovery_bridge(Arc::new(Authenticator::enrolled()), device(12));
    let mut rejections = RejectionCounter::default();
    let first = recover_on_fresh_device(RecoverInput {
        account: ACCOUNT,
        rp_id: RP,
        keyring: &fresh,
        bridge: Some(&bridge),
        transport: &server,
        rejections: &mut rejections,
        state_dir: dir.path(),
        acknowledge_unknown_credential: false,
        on_event: None,
    })
    .await
    .expect("first recovery");
    assert_eq!(
        first,
        RecoverOutcome::JoinedReadOnly {
            credential_id: "first".into(),
        }
    );
    assert!(matches!(
        load_write_hold(dir.path(), ACCOUNT).expect("hold"),
        WriteHold::Held { .. }
    ));

    server.refuse_rotation = false;
    let second = recover_on_fresh_device(RecoverInput {
        account: ACCOUNT,
        rp_id: RP,
        keyring: &fresh,
        bridge: Some(&bridge),
        transport: &server,
        rejections: &mut rejections,
        state_dir: dir.path(),
        acknowledge_unknown_credential: false,
        on_event: None,
    })
    .await
    .expect("resumed recovery");
    assert_eq!(
        second,
        RecoverOutcome::Recovered {
            epoch: 2,
            credential_id: "first".into(),
        }
    );
    assert_eq!(
        load_write_hold(dir.path(), ACCOUNT).expect("hold"),
        WriteHold::Released
    );
    assert_eq!(
        server
            .rows
            .lock()
            .expect("rows")
            .iter()
            .filter(|row| row["body"]["kind"] == "recovery-join")
            .count(),
        1
    );
}

#[tokio::test]
async fn a_held_member_cannot_resume_with_a_different_credential() {
    let dir = tempfile::tempdir().expect("state");
    let member = device(11);
    let fresh = device(12);
    let mut server = Server::new(&member, dir.path());
    let fresh_principal = principal(&fresh);
    server.author = SyncAuthor::Device {
        id: fresh_principal.id,
        sealing_public_key: fresh_principal.sealing_public_key,
        signing_public_key: fresh_principal.signing_public_key,
    };
    server.refuse_rotation = true;
    let bridge = create_recovery_bridge(Arc::new(Authenticator::enrolled()), device(12));
    let mut rejections = RejectionCounter::default();
    let first = recover_on_fresh_device(RecoverInput {
        account: ACCOUNT,
        rp_id: RP,
        keyring: &fresh,
        bridge: Some(&bridge),
        transport: &server,
        rejections: &mut rejections,
        state_dir: dir.path(),
        acknowledge_unknown_credential: false,
        on_event: None,
    })
    .await
    .expect("first recovery");
    assert_eq!(
        first,
        RecoverOutcome::JoinedReadOnly {
            credential_id: "first".into(),
        }
    );

    server.refuse_rotation = false;
    hold_writes(dir.path(), ACCOUNT, "other").expect("foreign hold");
    let second = recover_on_fresh_device(RecoverInput {
        account: ACCOUNT,
        rp_id: RP,
        keyring: &fresh,
        bridge: Some(&bridge),
        transport: &server,
        rejections: &mut rejections,
        state_dir: dir.path(),
        acknowledge_unknown_credential: true,
        on_event: None,
    })
    .await
    .expect("resumed recovery");
    assert_eq!(
        second,
        RecoverOutcome::Refused(RecoverRefusalReason::Bridge(RecoverRefusal::KeyMismatch))
    );
    assert_eq!(
        server
            .rows
            .lock()
            .expect("rows")
            .iter()
            .filter(|row| row["body"]["kind"] == "recovery-join")
            .count(),
        1,
        "a hold naming another credential must not append a second join"
    );
}

#[test]
fn recovery_bridge_decodes_each_new_refusal() {
    for (wire, expected) in [
        ("\"unavailable\"", RecoverRefusal::Unavailable),
        ("\"rp-mismatch\"", RecoverRefusal::RpMismatch),
        ("\"too-many-attempts\"", RecoverRefusal::TooManyAttempts),
    ] {
        assert_eq!(
            serde_json::from_str::<RecoverRefusal>(wire).expect("refusal"),
            expected
        );
    }
}
