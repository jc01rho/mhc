//! omo `packages/account-core/src/keychain-helper/location.ts`.

use std::io;
use std::path::{Path, PathBuf};

use super::signature::SignatureVerdict;

#[derive(Debug, Eq, PartialEq)]
pub enum HelperLocation {
    Found(PathBuf),
    Missing,
    Invalid(Vec<PathBuf>),
}

pub fn bundle_candidates(module_path: &Path) -> Option<[PathBuf; 2]> {
    let root = module_path.parent()?.parent()?.parent()?;
    Some([
        root.join("bin").join("darwin").join("omo-keychain"),
        root.join("omo-keychain"),
    ])
}

pub fn machine_candidates(home: &Path, arch: &str) -> [PathBuf; 3] {
    let runtime = if matches!(arch, "arm64" | "aarch64") {
        "darwin-arm64"
    } else {
        "darwin-x64"
    };
    let app = Path::new("OmO.app")
        .join("Contents")
        .join("Resources")
        .join("omo-runtime")
        .join(runtime)
        .join("omo-keychain");
    [
        Path::new("/Applications").join(&app),
        home.join("Applications").join(&app),
        home.join(".bun")
            .join("install")
            .join("global")
            .join("node_modules")
            .join("omo-ai")
            .join("bin")
            .join("darwin")
            .join("omo-keychain"),
    ]
}

pub fn locate_helper(
    candidates: &[PathBuf],
    verify: &dyn Fn(&Path) -> io::Result<SignatureVerdict>,
) -> io::Result<HelperLocation> {
    let mut rejected = Vec::new();
    for path in candidates {
        match verify(path)? {
            SignatureVerdict::Valid => return Ok(HelperLocation::Found(path.clone())),
            SignatureVerdict::Invalid => rejected.push(path.clone()),
            SignatureVerdict::Missing => {}
        }
    }
    if rejected.is_empty() {
        Ok(HelperLocation::Missing)
    } else {
        Ok(HelperLocation::Invalid(rejected))
    }
}
