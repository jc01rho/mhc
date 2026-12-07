//! omo packages/account-core/src/keychain-helper/location.ts: which helper copies exist, and
//! which of them pass the signature check.

use std::path::{Path, PathBuf};

use super::signature::SignatureVerdict;

/// The answer of a location search: one verified copy, none at all, or the copies it refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperLocation {
    Found { path: PathBuf },
    Missing,
    Invalid { rejected: Vec<PathBuf> },
}

/// The two candidates every store-inlining bundle tries first, relative to its own file (design 1,
/// shape A): "<two levels up>/bin/darwin/omo-keychain" (the omo-ai package, the compiled payload),
/// then "<two levels up>/omo-keychain" (the desktop runtime directory).
#[must_use]
pub fn bundle_candidates(module_file: &Path) -> Vec<PathBuf> {
    // dirname(dirname(dirname(fileURLToPath(moduleUrl)))): the file, its directory, then two up.
    let Some(root) = module_file
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
    else {
        return Vec::new();
    };
    vec![
        root.join("bin").join("darwin").join("omo-keychain"),
        root.join("omo-keychain"),
    ]
}

/// The architecture directory the desktop app's copies live under. Upstream reads `process.arch`, which
/// spells Apple Silicon `arm64`; a Rust caller passing `std::env::consts::ARCH` spells it `aarch64` and
/// Intel `x86_64`, so both spellings answer the same directory.
pub(crate) fn runtime_arch(arch: &str) -> &'static str {
    match arch {
        "arm64" | "aarch64" => "arm64",
        _ => "x64",
    }
}

/// Other signature-valid copies on this machine, tried after the bundle's own (addendum rows 9 and
/// 10): the desktop app's copies and a bun-global omo-ai install. These are macOS paths, so they are
/// joined with POSIX separators on every host.
#[must_use]
pub fn machine_candidates(home: &str, arch: &str) -> Vec<String> {
    let arch = runtime_arch(arch);
    vec![
        format!("/Applications/OmO.app/Contents/Resources/omo-runtime/darwin-{arch}/omo-keychain"),
        posix_join(&[
            home,
            "Applications",
            "OmO.app",
            "Contents",
            "Resources",
            "omo-runtime",
            &format!("darwin-{arch}"),
            "omo-keychain",
        ]),
        posix_join(&[
            home,
            ".bun",
            "install",
            "global",
            "node_modules",
            "omo-ai",
            "bin",
            "darwin",
            "omo-keychain",
        ]),
    ]
}

/// posix.join: every component after the first is joined with "/" and empty components fall away,
/// whatever the host separator is.
fn posix_join(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if out.is_empty() {
            out.push_str(part);
        } else if out.ends_with('/') {
            out.push_str(part.trim_start_matches('/'));
        } else {
            out.push('/');
            out.push_str(part.trim_start_matches('/'));
        }
    }
    out
}

/// The first candidate that exists AND passes the signature check. A missing candidate is skipped.
/// A present candidate that fails the check is never used and is reported; the search continues
/// only to other verified copies (addendum row 10). Never PATH, never an environment variable.
#[must_use]
pub fn locate_helper<P, F>(candidates: &[P], verify: F) -> HelperLocation
where
    P: AsRef<Path>,
    F: Fn(&Path) -> SignatureVerdict,
{
    let mut rejected = Vec::new();
    for path in candidates {
        let path = path.as_ref();
        match verify(path) {
            SignatureVerdict::Valid => {
                return HelperLocation::Found {
                    path: path.to_path_buf(),
                };
            }
            SignatureVerdict::Invalid => rejected.push(path.to_path_buf()),
            SignatureVerdict::Missing => {}
        }
    }
    if rejected.is_empty() {
        HelperLocation::Missing
    } else {
        HelperLocation::Invalid { rejected }
    }
}
