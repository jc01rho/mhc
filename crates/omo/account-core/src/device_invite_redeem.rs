//! omo `packages/account-core/src/device-invite-redeem.ts` (#14368, #15784): the new machine's
//! half of a device invite. Its device keys wait in an owner-only file between the step that
//! reports the public key and the step that redeems the invite minted for it; the redeem proves
//! possession of that key.
//!
//! The protection seam is device-service-core's `protect_owner_only`: one pass over the dir and
//! its file (on POSIX each entry is checked as itself and as this uid's, then made 0700/0600; on
//! Windows one verified exact-DACL pass). It replaces upstream's two seams (`secure` per entry
//! and the Windows `pass`), which the native port does not keep apart.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use device_service_core::local_api::LocalApiError;
use device_service_core::local_api::access::{EntryKind, make_dir};
use device_service_core::local_api::proof::mint_id;
use device_service_core::owner_only::{OwnerOnlyEntry, OwnerOnlyVerified, protect_owner_only};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::account_home::account_home;
use crate::device_invite::{
    RedeemClaims, epoch_seconds, invite_redeem_transcript, new_jti, sha256_hex,
    sign_with_device_key,
};
use crate::device_keys::{DeviceKeys, DevicePrivateKeys, DevicePublicKeys};
use crate::protocol::{DeviceTokenGrant, Grant, JsonRequest, SignInError, json_request};

/// A verified owner-only pass over several entries at once (`OwnerOnlyPass`).
pub type OwnerOnlyPass =
    dyn Fn(&[OwnerOnlyEntry<'_>]) -> Result<OwnerOnlyVerified, LocalApiError> + Send + Sync;

#[derive(Debug)]
pub enum PendingKeysError {
    /// The dir or the file could not be made owner-only, or the staged file could not be named.
    Protection(Box<LocalApiError>),
    Io(std::io::Error),
    /// The file is not JSON (upstream's `JSON.parse` throws).
    Json(serde_json::Error),
}

impl std::fmt::Display for PendingKeysError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Protection(error) => error.fmt(f),
            Self::Io(error) => error.fmt(f),
            Self::Json(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for PendingKeysError {}

impl From<LocalApiError> for PendingKeysError {
    fn from(error: LocalApiError) -> Self {
        Self::Protection(Box::new(error))
    }
}

impl From<std::io::Error> for PendingKeysError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for PendingKeysError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// `keysSchema`: the stored JSON, `{"public":{...},"private":{...}}` with nonempty strings.
#[derive(Serialize, Deserialize)]
struct StoredKeys {
    public: StoredPublic,
    private: StoredPrivate,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredPublic {
    signing_key: String,
    sealing_key: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredPrivate {
    signing_private_key: String,
    sealing_private_key: String,
}

impl StoredKeys {
    fn of(keys: &DeviceKeys) -> Self {
        Self {
            public: StoredPublic {
                signing_key: keys.public.signing_key.clone(),
                sealing_key: keys.public.sealing_key.clone(),
            },
            private: StoredPrivate {
                signing_private_key: keys.private.signing_private_key.clone(),
                sealing_private_key: keys.private.sealing_private_key.clone(),
            },
        }
    }

    fn into_keys(self) -> Option<DeviceKeys> {
        let all_set = [
            &self.public.signing_key,
            &self.public.sealing_key,
            &self.private.signing_private_key,
            &self.private.sealing_private_key,
        ]
        .iter()
        .all(|value| !value.is_empty());
        all_set.then_some(DeviceKeys {
            public: DevicePublicKeys {
                signing_key: self.public.signing_key,
                sealing_key: self.public.sealing_key,
            },
            private: DevicePrivateKeys {
                signing_private_key: self.private.signing_private_key,
                sealing_private_key: self.private.sealing_private_key,
            },
        })
    }
}

/// One pending key set per account origin, in the account home, readable by its owner only.
pub struct PendingInviteKeys {
    dir: PathBuf,
    path: PathBuf,
    pass: Box<OwnerOnlyPass>,
}

/// The pending key file for `api` in the account home, protected by the platform's owner-only
/// pass.
pub fn pending_invite_keys_file(api: &str) -> PendingInviteKeys {
    pending_invite_keys_file_in(
        api,
        Path::new(&account_home()),
        Box::new(protect_owner_only),
    )
}

/// `pendingInviteKeysFile(api, home, ...)` with the home and the protection pass named.
pub fn pending_invite_keys_file_in(
    api: &str,
    home: &Path,
    pass: Box<OwnerOnlyPass>,
) -> PendingInviteKeys {
    let dir = home.join(".omo").join("device-invite");
    let path = dir.join(format!("{}.json", &sha256_hex(api)[..32]));
    PendingInviteKeys { dir, path, pass }
}

impl PendingInviteKeys {
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn protect(&self, file: &Path) -> Result<OwnerOnlyVerified, LocalApiError> {
        (self.pass)(&[
            OwnerOnlyEntry {
                path: &self.dir,
                kind: EntryKind::Dir,
            },
            OwnerOnlyEntry {
                path: file,
                kind: EntryKind::File,
            },
        ])
    }

    /// The dir and the still-empty staged file pass the protection before any key byte is
    /// written, then the file is renamed into place; a failed protection leaves no file behind.
    pub fn write(&self, keys: &DeviceKeys) -> Result<(), PendingKeysError> {
        make_dir(&self.dir)?;
        let content = serde_json::to_string(&StoredKeys::of(keys))?;
        let name = self
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let temp = self
            .path
            .with_file_name(format!("{name}.{}.tmp", mint_id()?));
        create_new_private(&temp)?;
        let written = self
            .protect(&temp)
            .map_err(PendingKeysError::from)
            .and_then(|_| std::fs::write(&temp, &content).map_err(PendingKeysError::from))
            .and_then(|()| std::fs::rename(&temp, &self.path).map_err(PendingKeysError::from));
        if written.is_err() {
            let _cleanup = std::fs::remove_file(&temp);
        }
        written
    }

    /// The waiting keys, or `None` when there are none or they are not a key set. A file an
    /// older build wrote carries only what it inherited: it is re-secured in place before its
    /// keys are read, and one that cannot be secured (another owner, a link) is removed, so the
    /// keys step runs again.
    pub fn read(&self) -> Result<Option<DeviceKeys>, PendingKeysError> {
        if std::fs::symlink_metadata(&self.path).is_err() {
            return Ok(None);
        }
        if self.protect(&self.path).is_err() {
            remove_if_present(&self.path)?;
            return Ok(None);
        }
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let value: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&bytes))?;
        Ok(serde_json::from_value::<StoredKeys>(value)
            .ok()
            .and_then(StoredKeys::into_keys))
    }

    pub fn remove(&self) -> Result<(), PendingKeysError> {
        remove_if_present(&self.path).map_err(PendingKeysError::from)
    }
}

/// `rm(path, { force: true })`: a missing entry is not an error.
fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn create_new_private(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map(drop)
}

/// What a redeem sends beside the invite: the keys the invite names and, when known, the
/// machine digest.
pub struct InviteRedeem<'a> {
    pub invite: &'a str,
    pub issuer: &'a str,
    pub keys: &'a DeviceKeys,
    pub machine_digest: Option<&'a str>,
    /// Milliseconds since the epoch.
    pub now: i64,
}

#[derive(Debug)]
pub enum RedeemError<E> {
    /// The proof could not be made: a transcript line that is not printable ASCII, an unusable
    /// signing key, or no randomness for the jti.
    Proof(String),
    /// The request failed or the service refused it.
    Request(E),
    /// The service answered with something that is not a device grant.
    Reply(SignInError),
}

impl<E: std::fmt::Display> std::fmt::Display for RedeemError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Proof(message) => f.write_str(message),
            Self::Request(error) => error.fmt(f),
            Self::Reply(error) => error.fmt(f),
        }
    }
}

impl<E: std::fmt::Debug + std::fmt::Display> std::error::Error for RedeemError<E> {}

/// `POST /v1/device-invites/redeem`: no bearer; the proof under the invited key is the
/// authority. `request` is the session's request (`Pick<Session, "request">`): it sends the
/// path and body and answers the reply's JSON. The grant drops `replacedDeviceId`.
pub fn redeem_device_invite<E>(
    request: impl FnOnce(&str, JsonRequest) -> Result<serde_json::Value, E>,
    redeem: &InviteRedeem<'_>,
) -> Result<Grant, RedeemError<E>> {
    let iat = epoch_seconds(redeem.now);
    let jti = new_jti().map_err(|error| RedeemError::Proof(error.to_string()))?;
    let public = &redeem.keys.public;
    let transcript = invite_redeem_transcript(
        redeem.issuer,
        &RedeemClaims {
            invite: redeem.invite.to_owned(),
            iat,
            jti: jti.clone(),
            machine_digest: redeem.machine_digest.map(str::to_owned),
            signing_key: public.signing_key.clone(),
            sealing_key: public.sealing_key.clone(),
        },
    )
    .map_err(RedeemError::Proof)?;
    let proof = sign_with_device_key(&redeem.keys.private.signing_private_key, &transcript)
        .map_err(RedeemError::Proof)?;
    let mut body = json!({
        "invite": redeem.invite,
        "signingKey": public.signing_key,
        "sealingKey": public.sealing_key,
        "iat": iat,
        "jti": jti,
        "proof": proof,
    });
    if let (Some(digest), Some(fields)) = (redeem.machine_digest, body.as_object_mut()) {
        fields.insert("machineDigest".to_owned(), json!(digest));
    }
    let reply =
        request("/v1/device-invites/redeem", json_request(&body)).map_err(RedeemError::Request)?;
    serde_json::from_value::<DeviceTokenGrant>(reply)
        .ok()
        .filter(|grant| grant.validate().is_ok())
        .map(|grant| grant.grant)
        .ok_or_else(|| {
            RedeemError::Reply(SignInError::new(
                "The service returned an invalid response.",
                false,
            ))
        })
}
