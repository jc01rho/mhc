// Upstream: packages/memory-core/src/sync/engine/ports.ts and engine-push-shape.test.ts.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

use super::*;
use crate::sync::crypto::build::{BuildBatchInput, SyncPayloadRecord, build_batch};
use crate::sync::crypto::vendor::sync_format::{
    frame::parse_frame,
    object_types::ObjectKind,
    stream::{parse_records, stream_open},
};
use crate::sync::keyring_port::{
    DeviceKeyMaterial, DeviceKeyringError, DeviceKeyringImpl, create_device_keyring,
};

struct DefaultSealer;

impl Sealer for DefaultSealer {
    fn seal<'a>(&'a self, _: &'a str, _: u64, _: &'a BatchPayload) -> PortFuture<'a, SealedBatch> {
        Box::pin(async { Err(super::super::error::EngineError::Network) })
    }
}

fn keyring() -> Result<DeviceKeyringImpl, DeviceKeyringError> {
    let signing_prefix: &[u8] = &[
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    let sealing_prefix: &[u8] = &[
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04,
        0x20,
    ];
    let material = DeviceKeyMaterial {
        signing_private_pkcs8: URL_SAFE_NO_PAD.encode([signing_prefix, &[7u8; 32]].concat()),
        sealing_private_pkcs8: URL_SAFE_NO_PAD.encode([sealing_prefix, &[9u8; 32]].concat()),
    };
    create_device_keyring("fixture".into(), &material)
}

fn encoded_record(
    keyring: &DeviceKeyringImpl,
    key: &str,
    body: &[u8],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let records = [SyncPayloadRecord {
        r#type: 1,
        space_id: vec![3; 16],
        item_key: key.into(),
        body: body.to_vec(),
    }];
    Ok(build_batch(&BuildBatchInput {
        account: "framing-test",
        kind: ObjectKind::Ops,
        epoch: 1,
        epoch_key: &[4; 32],
        keyring,
        peers: &[],
        batch_id: &[5; 16],
        salt: &[6; 32],
        created_at: 1,
        chunk: None,
        records: &records,
    })?)
}

fn plaintext(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    let frame = parse_frame(bytes)?;
    stream_open(&frame, &[4; 32])
}

#[test]
fn default_record_cost_matches_the_real_binary_encoder() -> Result<(), Box<dyn std::error::Error>> {
    let keyring = keyring()?;
    let cases: [(&str, &[u8]); 3] = [
        ("plain.md", b"body"),
        ("quote\"slash\\line\n.md", b"\0\xff"),
        ("\u{d55c}.md", b""),
    ];
    for (key, body) in cases {
        let encoded = encoded_record(&keyring, key, body)?;
        let payload = plaintext(&encoded).map_err(|reason| format!("open failed: {reason}"))?;
        assert_eq!(payload.len(), DefaultSealer.record_bytes(key, body.len()));
        let records =
            parse_records(&payload).map_err(|reason| format!("parse failed: {reason}"))?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].item_key, key);
        assert_eq!(records[0].body.as_slice(), body);
    }
    assert_eq!(DefaultSealer.record_bytes("a", usize::MAX), usize::MAX);
    Ok(())
}

#[test]
fn default_limit_matches_the_real_receiver_boundary() -> Result<(), Box<dyn std::error::Error>> {
    let keyring = keyring()?;
    let key = "boundary.md";
    let limit = DefaultSealer.limit_bytes();
    let body_bytes = limit - DefaultSealer.record_bytes(key, 0);
    let at_limit = encoded_record(&keyring, key, &vec![0; body_bytes])?;
    assert_eq!(
        plaintext(&at_limit)
            .map_err(|reason| format!("open failed: {reason}"))?
            .len(),
        limit
    );
    let over_limit = encoded_record(&keyring, key, &vec![0; body_bytes + 1])?;
    assert_eq!(plaintext(&over_limit).err(), Some("payload_too_large"));
    Ok(())
}

#[test]
fn inconsistent_server_refusal_round_trips_through_the_journal_format()
-> Result<(), Box<dyn std::error::Error>> {
    let code = RefusalCode::ServerInconsistent;
    let encoded = serde_json::to_string(&code)?;
    assert_eq!(encoded, "\"server_inconsistent\"");
    assert_eq!(code.as_str(), "server_inconsistent");
    assert_eq!(serde_json::from_str::<RefusalCode>(&encoded)?, code);
    Ok(())
}
