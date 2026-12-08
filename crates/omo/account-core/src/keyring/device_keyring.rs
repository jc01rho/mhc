//! omo `packages/account-core/src/keyring/keyring.ts`: the device's Ed25519 + X25519 pairs and
//! its random device id, kept as one JSON record in the OS key store.
//!
//! The private halves exist only inside the keystore record and the keyring this module hands
//! back; they are never logged and never returned as text.

use std::fmt;

use memory_core::sync::keyring_port::{
    DeviceKeyMaterial, DeviceKeyringError, DeviceKeyringImpl, create_device_keyring,
    generate_device_key_material,
};
use serde::Serialize;
use serde_json::Value;

use super::keystore::{KeyStore, KeyStoreError};

const UNREADABLE_RECORD: &str = "omo account keys: the stored device key record is unreadable. Run `omo account keys init` on a fresh keystore entry.";

#[derive(Debug)]
pub enum DeviceKeysError {
    Store(KeyStoreError),
    /// The stored record is not a device key record; its bytes are never echoed.
    Unreadable,
    Keyring(DeviceKeyringError),
}

impl fmt::Display for DeviceKeysError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => fmt::Display::fmt(error, f),
            Self::Unreadable => f.write_str(UNREADABLE_RECORD),
            Self::Keyring(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl std::error::Error for DeviceKeysError {}

impl From<KeyStoreError> for DeviceKeysError {
    fn from(error: KeyStoreError) -> Self {
        Self::Store(error)
    }
}

impl From<DeviceKeyringError> for DeviceKeysError {
    fn from(error: DeviceKeyringError) -> Self {
        Self::Keyring(error)
    }
}

/// `StoredDeviceKeys`. No `Debug`: the record carries the private keys.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredDeviceKeys {
    version: u8,
    device_id: String,
    signing: String,
    sealing: String,
}

/// Generates the device's Ed25519 + X25519 pairs and a fresh random device id, and stores all
/// three in the OS keystore. Idempotent: an existing record is reused untouched, so a repeated
/// `omo account keys init` never rotates keys or renames the principal out from under a synced
/// account.
pub fn initialize_device_keyring(
    store: &dyn KeyStore,
) -> Result<DeviceKeyringImpl, DeviceKeysError> {
    if let Some(existing) = load_device_keyring(store)? {
        return Ok(existing);
    }
    let generated = generate_device_key_material()?;
    let record = StoredDeviceKeys {
        version: 1,
        device_id: random_uuid().map_err(|_| DeviceKeyringError::KeyGeneration)?,
        signing: generated.material.signing_private_pkcs8,
        sealing: generated.material.sealing_private_pkcs8,
    };
    let text = serde_json::to_string(&record).map_err(|_| DeviceKeyringError::KeyGeneration)?;
    store.write(&text)?;
    Ok(create_device_keyring(
        record.device_id,
        &DeviceKeyMaterial {
            signing_private_pkcs8: record.signing,
            sealing_private_pkcs8: record.sealing,
        },
    )?)
}

/// Reopens the stored device keyring, or `None` when none exists. A corrupt record fails
/// without ever echoing the stored bytes into the error.
pub fn load_device_keyring(
    store: &dyn KeyStore,
) -> Result<Option<DeviceKeyringImpl>, DeviceKeysError> {
    let Some(raw) = store.read()? else {
        return Ok(None);
    };
    let (device_id, signing, sealing) = parse_record(&raw).ok_or(DeviceKeysError::Unreadable)?;
    Ok(Some(create_device_keyring(
        device_id,
        &DeviceKeyMaterial {
            signing_private_pkcs8: signing,
            sealing_private_pkcs8: sealing,
        },
    )?))
}

/// The record's `deviceId`, `signing` and `sealing`: strings, the id non-empty, both keys
/// decoding to at least one byte.
fn parse_record(raw: &str) -> Option<(String, String, String)> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let device_id = parsed
        .get("deviceId")?
        .as_str()
        .filter(|id| !id.is_empty())?;
    let signing = parsed.get("signing")?.as_str()?;
    let sealing = parsed.get("sealing")?.as_str()?;
    if base64url_decoded_len(signing) == 0 || base64url_decoded_len(sealing) == 0 {
        return None;
    }
    Some((device_id.to_owned(), signing.to_owned(), sealing.to_owned()))
}

/// The byte length `Buffer.from(text, "base64url")` yields: characters outside the base64
/// alphabets are skipped, and each remaining one carries 6 bits.
fn base64url_decoded_len(text: &str) -> usize {
    let digits = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '/'))
        .count();
    digits * 6 / 8
}

/// `randomUUID()`: a version 4 UUID.
fn random_uuid() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}
