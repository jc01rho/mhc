//! The part of omo `test-support.ts` that needs no session: the synthetic grant, a signing key
//! that is a real Ed25519 PKCS#8 document, the refusal a service answers with, and the machine
//! identity a test pins. The time is a number a test passes in, never read.

use std::sync::{Mutex, MutexGuard, PoisonError};

use account_core::machine_reconcile::{BoxError, MachineIdentity, TextFuture};
use account_core::protocol::{ApiRefusal, Credentials, DeviceRef, Grant, RefusalContext, Token};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::SigningKey;

pub const API: &str = "https://service.invalid";
pub const DEVICE_ID: &str = "device-1";
pub const ACCOUNT_ID: &str = "acct_42";
pub const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const OTHER_DIGEST: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
/// `Date.parse("2030-01-01T00:00:00Z")`.
pub const NOW_MS: i64 = 1_893_456_000_000;
pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

const SEED: [u8; 32] = [7; 32];
const ED25519_PKCS8_V1_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

pub fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn signing_key() -> SigningKey {
    SigningKey::from_bytes(&SEED)
}

/// What `generateDeviceKeys()` stores: the PKCS#8 DER Node exports for an Ed25519 key, base64.
pub fn signing_private_key() -> String {
    let mut der = ED25519_PKCS8_V1_PREFIX.to_vec();
    der.extend_from_slice(&SEED);
    STANDARD.encode(der)
}

pub fn credentials(device_name: &str) -> Credentials {
    Credentials {
        grant: Grant {
            token: Token {
                access_token: "synthetic-access-token".to_owned(),
                access_token_expires_at: "2000-01-01T00:00:00Z".to_owned(),
                refresh_token: "synthetic-refresh-token".to_owned(),
            },
            device: DeviceRef {
                id: DEVICE_ID.to_owned(),
                name: device_name.to_owned(),
            },
            offline_grant: Some("synthetic-offline-grant".to_owned()),
            owner: None,
            writer_floor: None,
            fresh_authorization_proof: None,
        },
        signing_private_key: signing_private_key(),
        sealing_private_key: "synthetic-sealing-private".to_owned(),
        refresh_state: None,
        credential_generation: None,
        account_id: Some(ACCOUNT_ID.to_owned()),
        refresh_attempt: None,
    }
}

pub fn refusal(code: &str, status: u16) -> BoxError {
    Box::new(ApiRefusal::new(
        code,
        status,
        None,
        None,
        RefusalContext::default(),
    ))
}

pub fn machine(digest: Option<&'static str>) -> MachineIdentity {
    MachineIdentity {
        digest: Box::new(move || -> TextFuture {
            Box::pin(async move { Ok(digest.map(str::to_owned)) })
        }),
        name: Box::new(|| "build-box".to_owned()),
        budget_ms: None,
    }
}
