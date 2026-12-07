//! omo `packages/account-core/src/keychain-helper/pin.ts`.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use sha2::{Digest, Sha256};

use super::signature::{SignatureVerdict, Verifier};

const STABLE_DIR: &str = "omo-keychain-stable";
const LEGACY_PREFIX: &str = "omo-keychain-";
const DIGEST_CHARS: usize = 32;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PinResult {
    Pinned(PathBuf),
    Invalid,
    Unavailable(String),
}

static PINNED: LazyLock<Mutex<HashMap<String, PinResult>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn sweep_dead_pin_dirs(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(pid) = name
            .strip_prefix(LEGACY_PREFIX)
            .and_then(|suffix| suffix.split_once('-'))
            .and_then(|(pid, suffix)| (!suffix.is_empty()).then_some(pid))
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == 0 || pid == std::process::id() || process_is_alive(pid) {
            continue;
        }
        if fs::remove_dir_all(entry.path()).is_ok() {
            removed.push(name);
        }
    }
    removed
}

#[cfg(unix)]
fn process_is_alive(pid: u32) -> bool {
    let Ok(raw) = i32::try_from(pid) else {
        return true;
    };
    match nix::sys::signal::kill(nix::unistd::Pid::from_raw(raw), None) {
        Ok(()) => true,
        Err(error) => error == nix::errno::Errno::EPERM,
    }
}

#[cfg(not(unix))]
fn process_is_alive(_pid: u32) -> bool {
    true
}

fn default_pin_dir() -> io::Result<PathBuf> {
    let root = std::env::temp_dir();
    let _swept = sweep_dead_pin_dirs(&root);
    let dir = root.join(STABLE_DIR);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn source_identity(source: &Path) -> io::Result<String> {
    let metadata = fs::metadata(source)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(format!(
            "{}\0{}\0{}\0{}\0{}\0{}",
            source.display(),
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.ctime()
        ))
    }
    #[cfg(not(unix))]
    {
        Ok(format!(
            "{}\0{}\0{:?}",
            source.display(),
            metadata.len(),
            metadata.modified().ok()
        ))
    }
}

fn file_verdict(path: &Path, verify: &Verifier) -> io::Result<SignatureVerdict> {
    if !fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return Ok(SignatureVerdict::Missing);
    }
    verify(path)
}

fn remove_best_effort(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!(
            "omo: the keychain helper copy {} could not be removed ({error})",
            path.display()
        );
    }
}

fn forget(identity: &str) {
    if let Ok(mut cache) = PINNED.lock() {
        cache.remove(identity);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn copy_and_verify(source: &Path, verify: &Verifier, dir: &Path) -> io::Result<PinResult> {
    let bytes = fs::read(source)?;
    let mut digest = hex(&Sha256::digest(&bytes));
    digest.truncate(DIGEST_CHARS);
    let name = source
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "helper has no filename"))?;
    let target = dir.join(format!("{digest}-{}", name.to_string_lossy()));
    if file_verdict(&target, verify)? == SignatureVerdict::Valid {
        return Ok(PinResult::Pinned(target));
    }

    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let nonce: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
    let temporary = dir.join(format!(
        ".{digest}-{}-{}-{nonce}.partial",
        name.to_string_lossy(),
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = (|| {
        file.write_all(&bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o500))?;
        }
        #[cfg(not(unix))]
        {
            let mut permissions = file.metadata()?.permissions();
            permissions.set_readonly(true);
            file.set_permissions(permissions)?;
        }
        Ok::<(), io::Error>(())
    })();
    drop(file);
    if let Err(error) = written {
        remove_best_effort(&temporary);
        return Err(error);
    }
    let verdict = match verify(&temporary) {
        Ok(verdict) => verdict,
        Err(error) => {
            remove_best_effort(&temporary);
            return Err(error);
        }
    };
    if verdict != SignatureVerdict::Valid {
        remove_best_effort(&temporary);
        return Ok(PinResult::Invalid);
    }
    if let Err(error) = fs::rename(&temporary, &target) {
        remove_best_effort(&temporary);
        if file_verdict(&target, verify)? == SignatureVerdict::Valid {
            return Ok(PinResult::Pinned(target));
        }
        return Err(error);
    }
    Ok(PinResult::Pinned(target))
}

pub fn pin_verified_copy(source: &Path, verify: &Verifier, dir: Option<&Path>) -> PinResult {
    let dir = match dir.map_or_else(default_pin_dir, |dir| Ok(dir.to_path_buf())) {
        Ok(dir) => dir,
        Err(error) => return PinResult::Unavailable(error.to_string()),
    };
    let identity = match source_identity(source) {
        Ok(identity) => format!("{}\0{identity}", dir.display()),
        Err(error) => return PinResult::Unavailable(error.to_string()),
    };
    let known = PINNED
        .lock()
        .ok()
        .and_then(|cache| cache.get(&identity).cloned());
    if let Some(known) = known {
        match known {
            PinResult::Pinned(path) => match verify(&path) {
                Ok(SignatureVerdict::Valid) => return PinResult::Pinned(path),
                Ok(_) => {}
                Err(error) => {
                    forget(&identity);
                    remove_best_effort(&path);
                    return PinResult::Unavailable(error.to_string());
                }
            },
            other => return other,
        }
    }
    let created = copy_and_verify(source, verify, &dir)
        .unwrap_or_else(|error| PinResult::Unavailable(error.to_string()));
    if let Ok(mut cache) = PINNED.lock() {
        if matches!(created, PinResult::Pinned(_)) {
            cache.insert(identity, created.clone());
        } else {
            cache.remove(&identity);
        }
    }
    created
}
