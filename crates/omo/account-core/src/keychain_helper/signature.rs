//! omo `packages/account-core/src/keychain-helper/signature.ts`.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const KEYCHAIN_HELPER_REQUIREMENT: &str = concat!(
    "identifier \"com.mengmota.omo-keychain-helper\" and anchor apple generic ",
    "and certificate 1[field.1.2.840.113635.100.6.2.6] ",
    "and certificate leaf[field.1.2.840.113635.100.6.1.13] ",
    "and certificate leaf[subject.OU] = \"523JNR86LZ\""
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureVerdict {
    Valid,
    Invalid,
    Missing,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct FileIdentity {
    path: PathBuf,
    size: u64,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    modified: (i64, i64),
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
    #[cfg(not(unix))]
    created: Option<std::time::SystemTime>,
}

impl FileIdentity {
    fn read(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            path: path.to_path_buf(),
            size: metadata.len(),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(not(unix))]
            modified: metadata.modified().ok(),
            #[cfg(not(unix))]
            created: metadata.created().ok(),
        })
    }
}

pub type Verifier = dyn Fn(&Path) -> io::Result<SignatureVerdict> + Send + Sync;

type RequirementCheck = dyn Fn(&Path, &str) -> io::Result<bool> + Send + Sync;

/// A signature verdict is cached only for the exact file identity that was checked.
pub struct SignatureChecker {
    check: Box<RequirementCheck>,
    requirement: String,
    verdicts: Mutex<HashMap<FileIdentity, SignatureVerdict>>,
}

impl SignatureChecker {
    pub fn new(
        check: impl Fn(&Path, &str) -> io::Result<bool> + Send + Sync + 'static,
        requirement: impl Into<String>,
    ) -> Self {
        Self {
            check: Box::new(check),
            requirement: requirement.into(),
            verdicts: Mutex::new(HashMap::new()),
        }
    }

    pub fn system() -> Self {
        Self::new(verify_with_codesign, KEYCHAIN_HELPER_REQUIREMENT)
    }

    pub fn verify(&self, path: &Path) -> io::Result<SignatureVerdict> {
        let Some(before) = FileIdentity::read(path) else {
            return Ok(SignatureVerdict::Missing);
        };
        if let Some(verdict) = self
            .verdicts
            .lock()
            .map_err(|_| io::Error::other("signature verdict cache poisoned"))?
            .get(&before)
            .copied()
        {
            return Ok(verdict);
        }
        let valid = (self.check)(path, &self.requirement)?;
        if FileIdentity::read(path).as_ref() != Some(&before) {
            return Ok(SignatureVerdict::Invalid);
        }
        let verdict = if valid {
            SignatureVerdict::Valid
        } else {
            SignatureVerdict::Invalid
        };
        self.verdicts
            .lock()
            .map_err(|_| io::Error::other("signature verdict cache poisoned"))?
            .insert(before, verdict);
        Ok(verdict)
    }
}

pub fn process_signature_checker() -> &'static SignatureChecker {
    static CHECKER: OnceLock<SignatureChecker> = OnceLock::new();
    CHECKER.get_or_init(SignatureChecker::system)
}

#[cfg(target_os = "macos")]
fn verify_with_codesign(path: &Path, requirement: &str) -> io::Result<bool> {
    use std::process::{Command, Stdio};

    let status = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(format!("-R={requirement}"))
        .arg(path)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    Ok(status.success())
}

#[cfg(not(target_os = "macos"))]
fn verify_with_codesign(_path: &Path, _requirement: &str) -> io::Result<bool> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "keychain helper signature verification requires macOS",
    ))
}
