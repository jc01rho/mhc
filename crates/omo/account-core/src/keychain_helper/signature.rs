//! omo `packages/account-core/src/keychain-helper/signature.ts`: the designated requirement and the
//! one verdict cache of this process.
//!
//! Upstream checks the helper with bun:ffi against the Security framework, falling back to
//! `/usr/bin/codesign --verify --strict -R=<DR>`. The framework calls are macOS-only FFI and the
//! workspace forbids `unsafe`, so this port keeps the one executable path: `codesign` with the same
//! designated requirement. The verdict cache, its file identity and the answer values are upstream's.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

pub const KEYCHAIN_HELPER_REQUIREMENT: &str = "identifier \"com.mengmota.omo-keychain-helper\" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] and certificate leaf[field.1.2.840.113635.100.6.1.13] and certificate leaf[subject.OU] = \"523JNR86LZ\"";

/// The three answers a signature check gives; `Missing` is a path that is not a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureVerdict {
    Valid,
    Invalid,
    Missing,
}

/// Checks one file against a designated requirement. Injected in tests; production uses
/// `verify_with_security_framework`.
pub type RequirementCheck = fn(&str, &str) -> bool;

/// Which backend verification uses. Upstream answers `ffi` when the Security framework loads;
/// this port always has the `codesign` process, which is upstream's own fallback.
#[must_use]
pub fn signature_backend() -> &'static str {
    "codesign"
}

fn verify_with_codesign(path: &str, requirement: &str) -> bool {
    Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", &format!("-R={requirement}"), path])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// `/usr/bin/codesign --verify --strict -R=<DR>`, the fallback upstream uses when the framework
/// cannot be loaded.
#[must_use]
pub fn verify_with_security_framework(path: &str, requirement: &str) -> bool {
    verify_with_codesign(path, requirement)
}

/// `path\0dev\0ino\0size\0mtimeMs\0ctimeMs`, or `None` for anything that is not a file.
fn file_identity(path: &Path) -> Option<String> {
    let info = std::fs::metadata(path).ok()?;
    if !info.is_file() {
        return None;
    }
    let mtime = info
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64() * 1_000.0);
    let ctime = info
        .created()
        .ok()
        .or_else(|| info.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64() * 1_000.0);
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt as _;
        (info.dev(), info.ino())
    };
    #[cfg(not(unix))]
    let (dev, ino) = (0_u64, 0_u64);
    Some(format!(
        "{}\0{dev}\0{ino}\0{}\0{}\0{}",
        path.display(),
        info.len(),
        mtime.round() as i64,
        ctime.round() as i64
    ))
}

/// One verdict per file identity (dev, inode, size, mtime, ctime) per process (design 1,
/// "Checking the helper"): a replaced or rewritten file is checked again, an unchanged one is not.
/// The file is measured before AND after the check, and a verdict is stored only when both agree,
/// so it is never recorded under the identity of a file that changed while it was being checked
/// (that answers `Invalid`).
#[derive(Debug)]
pub struct SignatureChecker {
    verdicts: Mutex<HashMap<String, SignatureVerdict>>,
    check: RequirementCheck,
    requirement: String,
}

impl SignatureChecker {
    #[must_use]
    pub fn new(check: RequirementCheck, requirement: impl Into<String>) -> Self {
        Self {
            verdicts: Mutex::new(HashMap::new()),
            check,
            requirement: requirement.into(),
        }
    }

    #[must_use]
    pub fn check(&self, path: &str) -> SignatureVerdict {
        let Some(before) = file_identity(Path::new(path)) else {
            return SignatureVerdict::Missing;
        };
        if let Some(known) = self
            .verdicts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&before)
            .copied()
        {
            return known;
        }
        let passed = (self.check)(path, &self.requirement);
        if file_identity(Path::new(path)).as_deref() != Some(before.as_str()) {
            return SignatureVerdict::Invalid;
        }
        let verdict = if passed {
            SignatureVerdict::Valid
        } else {
            SignatureVerdict::Invalid
        };
        self.verdicts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(before, verdict);
        verdict
    }
}

impl Default for SignatureChecker {
    fn default() -> Self {
        Self::new(verify_with_security_framework, KEYCHAIN_HELPER_REQUIREMENT)
    }
}

/// The one checker of this process: its verdict cache is shared by every resolution and every spawn.
pub fn process_signature_checker() -> &'static SignatureChecker {
    static CHECKER: std::sync::OnceLock<SignatureChecker> = std::sync::OnceLock::new();
    CHECKER.get_or_init(SignatureChecker::default)
}
