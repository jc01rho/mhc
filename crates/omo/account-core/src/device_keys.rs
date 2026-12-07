//! omo `packages/account-core/src/device-keys.ts`: device signing and sealing key generation.

use aws_lc_rs::{
    agreement,
    rand::{SecureRandom, SystemRandom},
    signature::{Ed25519KeyPair, KeyPair},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};

use crate::protocol::SignInError;

const X25519_PKCS8_PREFIX: &[u8] = &[
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20,
];

/// The pair a device registers. Deliberately not `Clone` or `PartialEq`: the private half would
/// be duplicated in memory and compared in variable time. The secrets still live in `String`s
/// because the wire contract carries them as base64 text.
pub struct DeviceKeys {
    pub public: DevicePublicKeys,
    pub private: DevicePrivateKeys,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePublicKeys {
    pub signing_key: String,
    pub sealing_key: String,
}

pub struct DevicePrivateKeys {
    pub signing_private_key: String,
    pub sealing_private_key: String,
}

pub fn generate_device_keys() -> Result<DeviceKeys, SignInError> {
    // Upstream `throw new SignInError("Unable to generate device keys.")` leaves `retryable` at
    // its default, `false`.
    let error = || SignInError::new("Unable to generate device keys.", false);
    let rng = SystemRandom::new();
    let signing_der = Ed25519KeyPair::generate_pkcs8v1(&rng).map_err(|_| error())?;
    let signing = Ed25519KeyPair::from_pkcs8(signing_der.as_ref()).map_err(|_| error())?;
    let mut scalar = [0u8; 32];
    rng.fill(&mut scalar).map_err(|_| error())?;
    let sealing = agreement::PrivateKey::from_private_key(&agreement::X25519, &scalar)
        .map_err(|_| error())?;
    let sealing_public = sealing.compute_public_key().map_err(|_| error())?;
    Ok(DeviceKeys {
        public: DevicePublicKeys {
            signing_key: URL_SAFE_NO_PAD.encode(signing.public_key().as_ref()),
            sealing_key: URL_SAFE_NO_PAD.encode(sealing_public.as_ref()),
        },
        private: DevicePrivateKeys {
            signing_private_key: STANDARD.encode(signing_der.as_ref()),
            sealing_private_key: STANDARD.encode([X25519_PKCS8_PREFIX, &scalar].concat()),
        },
    })
}
