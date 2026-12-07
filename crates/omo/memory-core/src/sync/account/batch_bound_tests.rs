// Source: packages/memory-core/src/sync/account/batch-bound.test.ts.
use super::tests::{options, service};
use super::{account_chain::*, http::*};
use crate::sync::{
    crypto::{
        anchor::{ChainAnchor, creator_anchor},
        rejection::RejectionCounter,
    },
    keyring_port::DeviceKeyring,
    recovery::testing::{ACCOUNT, Server, device},
};
use std::rc::Rc;

#[tokio::test]
async fn sealer_frame_budget_matches_the_authenticated_receiver_limit() {
    use super::sealer::create_chain_sealer;
    use crate::sync::{
        crypto::{
            open::{BatchBinding, OpenOutcome, open_batch},
            signatures::sha256_b64,
            vendor::sync_format::object_types::ObjectKind,
        },
        engine::ports::{BatchPayload, PayloadItem, Sealer},
    };
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

    let dir = tempfile::tempdir().expect("temp");
    let keyring = Rc::new(device(1));
    let server = Server::new(keyring.as_ref(), dir.path());
    let service = service(server.rows.lock().expect("rows").clone(), None);
    let chain = Rc::new(tokio::sync::Mutex::new(
        open_account_chain(
            ACCOUNT.into(),
            ChainAnchor::Bootstrap(creator_anchor(ACCOUNT.into(), keyring.as_ref())),
            keyring.clone(),
            create_account_http(options(service)),
            RejectionCounter::default(),
        )
        .await
        .expect("chain"),
    ));
    let sealer = create_chain_sealer(chain, keyring.clone(), vec![1; 16], None, Rc::new(|| 0));
    let key = "notes/boundary.md";
    let body_at_limit = sealer
        .limit_bytes()
        .checked_sub(sealer.record_bytes(key, 0))
        .expect("record framing fits");
    let principal = keyring.principal();
    let public_keys = keyring.public_keys();
    let batch_id = URL_SAFE_NO_PAD.encode([3; 16]);

    for over in [0, 1] {
        let payload = BatchPayload {
            items: vec![PayloadItem {
                key: key.into(),
                ops: vec![0; body_at_limit + over],
            }],
        };
        let sealed = sealer.seal(&batch_id, 1, &payload).await.expect("seal");
        let digest = sha256_b64(&sealed.bytes);
        let opened = open_batch(
            &sealed.bytes,
            &BatchBinding {
                account: ACCOUNT,
                epoch: sealed.epoch,
                author_id: &principal.id,
                signing_public_key: &public_keys.signing,
                digest: &digest,
                kind: ObjectKind::Ops,
                chunk: None,
            },
            &[9; 32],
            &mut RejectionCounter::default(),
        );
        if over == 0 {
            assert!(matches!(opened, OpenOutcome::Opened { .. }));
        } else {
            assert!(matches!(
                opened,
                OpenOutcome::Rejected {
                    reason: "payload_too_large"
                }
            ));
        }
    }
}
