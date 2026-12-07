//! omo `packages/account-core/src/calls/custody-owner-only.ts`: the verified owner-only pass the log
//! remembers, so a directory and its log are protected once instead of on every write.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

pub const OWNER_ONLY_MARKER: &str = ".owner-only";
pub const OWNER_ONLY_MARKER_MAX_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const OWNER_ONLY_FAILED: &str = ".owner-only-failed";
const OWNER_ONLY_FAILED_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerOnlyKind {
    Dir,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerOnlyEntry {
    pub path: PathBuf,
    pub kind: OwnerOnlyKind,
}

/// Who a verified pass protected the entries for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerOnlyVerified {
    pub sid: String,
    pub account: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerOnlyError {
    pub message: String,
}

/// The platform's verified owner-only pass: applies the protection to every entry and reads it back.
pub type OwnerOnlyPass =
    Arc<dyn Fn(&[OwnerOnlyEntry]) -> Result<OwnerOnlyVerified, OwnerOnlyError> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Marker {
    dir: String,
    sid: String,
    account: String,
    at: String,
}

pub struct CustodyOwnerOnly {
    pass: OwnerOnlyPass,
    account: Arc<dyn Fn() -> String + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    warn: Warn,
    warned: Mutex<HashSet<PathBuf>>,
}

pub type Warn = Arc<dyn Fn(&str) + Send + Sync>;

impl CustodyOwnerOnly {
    /// The pass and the clock; the account is the `DOMAIN\user` a Windows pass reports.
    pub fn new(pass: OwnerOnlyPass, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self {
            pass,
            account: Arc::new(windows_account),
            now,
            warn: Arc::new(|line| eprintln!("{line}")),
            warned: Mutex::new(HashSet::new()),
        }
    }

    pub fn with_account(mut self, account: impl Fn() -> String + Send + Sync + 'static) -> Self {
        self.account = Arc::new(account);
        self
    }

    pub fn with_warning(mut self, warn: Warn) -> Self {
        self.warn = warn;
        self
    }

    /// Protects the directory and its log unless a current marker says it already is; never fails a call.
    pub fn ensure(&self, dir: &Path, file: Option<&Path>) {
        if self.current(dir) {
            return;
        }
        if self.fresh(dir, OWNER_ONLY_FAILED, OWNER_ONLY_FAILED_MAX_AGE_MS) {
            self.warn_once(dir);
            return;
        }
        let mut entries = vec![OwnerOnlyEntry {
            path: dir.to_path_buf(),
            kind: OwnerOnlyKind::Dir,
        }];
        if let Some(file) = file
            && identity_of(file).is_some()
        {
            entries.push(OwnerOnlyEntry {
                path: file.to_path_buf(),
                kind: OwnerOnlyKind::File,
            });
        }
        match (self.pass)(&entries) {
            Ok(verified) => {
                let Some(id) = identity_of(dir) else {
                    return;
                };
                let marker = Marker {
                    dir: id,
                    sid: verified.sid,
                    account: verified.account,
                    at: super::custody_log::timestamp((self.now)()),
                };
                let _ = write_marker(dir, OWNER_ONLY_MARKER, &marker);
                let _ = std::fs::remove_file(dir.join(OWNER_ONLY_FAILED));
            }
            Err(_) => {
                if let Some(id) = identity_of(dir) {
                    let failure = Marker {
                        dir: id,
                        sid: String::new(),
                        account: (self.account)(),
                        at: super::custody_log::timestamp((self.now)()),
                    };
                    let _ = write_marker(dir, OWNER_ONLY_FAILED, &failure);
                }
                self.warn_once(dir);
            }
        }
    }

    /// Drops the marker so the next `ensure` verifies again, after an append failed.
    pub fn forget(&self, dir: &Path) {
        let _ = std::fs::remove_file(dir.join(OWNER_ONLY_MARKER));
        let _ = std::fs::remove_file(dir.join(OWNER_ONLY_FAILED));
    }

    fn current(&self, dir: &Path) -> bool {
        let Some(marker) = read_marker(dir, OWNER_ONLY_MARKER) else {
            return false;
        };
        self.matches(dir, &marker, OWNER_ONLY_MARKER_MAX_AGE_MS)
    }

    fn fresh(&self, dir: &Path, name: &str, max_age: i64) -> bool {
        let Some(marker) = read_marker(dir, name) else {
            return false;
        };
        self.matches(dir, &marker, max_age)
    }

    fn matches(&self, dir: &Path, marker: &Marker, max_age: i64) -> bool {
        let Some(at) = chrono::DateTime::parse_from_rfc3339(&marker.at)
            .ok()
            .map(|at| at.timestamp_millis())
        else {
            return false;
        };
        let age = (self.now)() - at;
        identity_of(dir).is_some_and(|id| id == marker.dir)
            && marker.account.eq_ignore_ascii_case(&(self.account)())
            && (0..max_age).contains(&age)
    }

    fn warn_once(&self, dir: &Path) {
        let first = self
            .warned
            .lock()
            .map(|mut warned| warned.insert(dir.to_path_buf()))
            .unwrap_or(false);
        if first {
            (self.warn)(&format!(
                "omo: {} could not be made readable by this account only; the custody log is written there as before.",
                dir.display()
            ));
        }
    }
}

fn windows_account() -> String {
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    format!("{domain}\\{user}")
}

/// Reports that no verified owner-only pass protects a directory, once per directory.
pub type UnprotectedWarning = Arc<dyn Fn(&Path) + Send + Sync>;

/// A warning sink with its own memory of which directories it already named.
pub fn once_per_directory_to(write: Arc<dyn Fn(&str) + Send + Sync>) -> UnprotectedWarning {
    let warned: Arc<Mutex<HashSet<PathBuf>>> = Arc::new(Mutex::new(HashSet::new()));
    Arc::new(move |directory: &Path| {
        let first = warned
            .lock()
            .map(|mut warned| warned.insert(directory.to_path_buf()))
            .unwrap_or(false);
        if first {
            write(&format!(
                "omo: {} could not be made readable by this account only; the custody log is written there as before.",
                directory.display()
            ));
        }
    })
}

/// A warning sink that writes this process's standard error.
pub fn once_per_directory() -> UnprotectedWarning {
    once_per_directory_to(Arc::new(|line: &str| eprintln!("{line}")))
}

/// This process's single warning sink for a directory with no verified owner-only pass.
pub fn warn_unprotected(directory: &Path) {
    static WARNED: std::sync::OnceLock<UnprotectedWarning> = std::sync::OnceLock::new();
    (WARNED.get_or_init(once_per_directory))(directory);
}

/// The directory's `dev:ino:birth` identity: a recreated directory never matches an old marker.
fn identity_of(path: &Path) -> Option<String> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    let birth = metadata
        .created()
        .ok()
        .and_then(|created| created.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!("{}:{}:{birth}", metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        Some(format!("0:0:{birth}"))
    }
}

fn plain_entry(path: &Path, kind: OwnerOnlyKind) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if metadata.file_type().is_symlink() {
        return false;
    }
    match kind {
        OwnerOnlyKind::File => metadata.is_file(),
        OwnerOnlyKind::Dir => {
            if !metadata.is_dir() {
                return false;
            }
            let Some(name) = path.file_name() else {
                return false;
            };
            let (Ok(real), Ok(parent)) = (
                std::fs::canonicalize(path),
                path.parent()
                    .map_or(Ok(PathBuf::new()), std::fs::canonicalize),
            ) else {
                return false;
            };
            real == parent.join(name)
        }
    }
}

fn read_marker(dir: &Path, name: &str) -> Option<Marker> {
    if !plain_entry(dir, OwnerOnlyKind::Dir) {
        return None;
    }
    let path = dir.join(name);
    if !plain_entry(&path, OwnerOnlyKind::File) {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let marker: Marker = serde_json::from_str(&text).ok()?;
    (!marker.dir.is_empty() && !marker.account.is_empty() && !marker.at.is_empty())
        .then_some(marker)
}

fn write_marker(dir: &Path, name: &str, marker: &Marker) -> std::io::Result<()> {
    let path = dir.join(name);
    let body = serde_json::to_string(marker).unwrap_or_default();
    super::custody_log::write_private(&path, format!("{body}\n").as_bytes())
}
