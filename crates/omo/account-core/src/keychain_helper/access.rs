//! omo `packages/account-core/src/keychain-helper/access.ts`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::location::{HelperLocation, locate_helper};
use super::pin::{PinResult, pin_verified_copy};
use super::signature::{SignatureVerdict, Verifier, process_signature_checker};
use super::test_preload::guard_helper_under_test;

pub type SharedVerifier = Arc<Verifier>;
pub type PinFn = dyn Fn(&Path, &SharedVerifier) -> PinResult + Send + Sync;

pub fn process_verifier() -> SharedVerifier {
    Arc::new(|path: &Path| process_signature_checker().verify(path))
}

#[derive(Clone)]
pub struct HelperAccessOptions {
    pub port: String,
    pub verify: Option<SharedVerifier>,
    pub pin: Option<Arc<PinFn>>,
    pub injected_spawner: bool,
}

impl HelperAccessOptions {
    pub fn new(port: impl Into<String>) -> Self {
        Self {
            port: port.into(),
            verify: None,
            pin: None,
            injected_spawner: false,
        }
    }
}

pub enum HelperAccess {
    Ready(HelperHandle),
    Missing,
    Invalid { rejected: Vec<PathBuf> },
    Unavailable { reason: String },
}

pub struct HelperHandle {
    pinned: PathBuf,
    verify: SharedVerifier,
}

impl HelperHandle {
    pub fn verified_path(&self) -> io::Result<&Path> {
        match (self.verify)(&self.pinned) {
            Ok(SignatureVerdict::Valid) => Ok(&self.pinned),
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "OmO's keychain helper changed on disk and failed its signature check; it was not run.",
            )),
            Err(error) => Err(io::Error::other(format!(
                "OmO's keychain helper could not be checked before it ran: {error}"
            ))),
        }
    }
}

pub fn resolve_helper_access(
    candidates: &[PathBuf],
    options: HelperAccessOptions,
) -> io::Result<HelperAccess> {
    guard_helper_under_test(&options.port, options.injected_spawner)?;
    let verify = options.verify.unwrap_or_else(process_verifier);
    let source = match locate_helper(candidates, &*verify) {
        Ok(HelperLocation::Found(path)) => path,
        Ok(HelperLocation::Missing) => return Ok(HelperAccess::Missing),
        Ok(HelperLocation::Invalid(rejected)) => return Ok(HelperAccess::Invalid { rejected }),
        Err(error) => {
            return Ok(HelperAccess::Unavailable {
                reason: error.to_string(),
            });
        }
    };
    let pin = match &options.pin {
        Some(pin) => pin(&source, &verify),
        None => pin_verified_copy(&source, &*verify, None),
    };
    match pin {
        PinResult::Pinned(path) => Ok(HelperAccess::Ready(HelperHandle {
            pinned: path,
            verify,
        })),
        PinResult::Invalid => Ok(HelperAccess::Invalid {
            rejected: vec![source],
        }),
        PinResult::Unavailable(reason) => Ok(HelperAccess::Unavailable { reason }),
    }
}
