//! Source: packages/memory-core/src/tools/observed-versions.ts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::memfs::{ValidateMemoryPathOptions, validate_memory_path};
use super::patch_parser::PatchOperation;
use super::tool_errors::MemoryToolError;

/// The files and lexical aliases observed by the calling session.
#[derive(Debug, Clone, Default)]
pub struct MemoryReadObservations {
    pub versions: BTreeMap<PathBuf, String>,
    pub aliases: BTreeMap<PathBuf, PathBuf>,
}

/// Hash the bytes read by a session before a later memory write.
pub fn memory_content_version(bytes: &[u8]) -> String {
    crate::support::sha256::sha256_hex(bytes)
}

fn missing_target(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::IsADirectory
    )
}

/// Resolves `path` even when its tail no longer exists: the deepest readable ancestor is
/// canonicalized and the remaining components are re-appended.
fn resolved_path(path: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = path.canonicalize() {
        return Some(canonical);
    }
    let mut pending: Vec<std::ffi::OsString> = Vec::new();
    if let Some(name) = path.file_name() {
        pending.push(name.to_os_string());
    }
    let mut ancestor = path.parent();
    while let Some(directory) = ancestor {
        if let Ok(canonical) = directory.canonicalize() {
            let mut resolved = canonical;
            for component in pending.iter().rev() {
                resolved.push(component);
            }
            return Some(resolved);
        }
        if let Some(name) = directory.file_name() {
            pending.push(name.to_os_string());
        }
        ancestor = directory.parent();
    }
    None
}

fn observed_version<'a>(
    observations: &'a MemoryReadObservations,
    path: &Path,
) -> Option<(&'a String, Option<&'a PathBuf>)> {
    if let Some(expected) = observations.versions.get(path) {
        return Some((expected, observations.aliases.get(path)));
    }
    if let Some(canonical) = observations.aliases.get(path)
        && let Some(expected) = observations.versions.get(canonical)
    {
        return Some((expected, Some(canonical)));
    }
    let resolved = resolved_path(path)?;
    if let Some(expected) = observations.versions.get(&resolved) {
        return Some((expected, observations.aliases.get(path)));
    }
    observations
        .aliases
        .iter()
        .find(|(_, canonical)| **canonical == resolved)
        .and_then(|(alias, _)| observations.versions.get(alias))
        .map(|expected| (expected, None))
}

fn alias_conflict(path: &Path, canonical: &Path) -> Result<bool, MemoryToolError> {
    let current = match path.canonicalize() {
        Ok(current) => current,
        Err(error) if missing_target(&error) => return Ok(true),
        Err(error) => {
            return Err(MemoryToolError::new(format!(
                "memory: failed to resolve {}: {error}",
                path.display()
            )));
        }
    };
    if current != canonical {
        return Ok(true);
    }
    match fs::metadata(canonical) {
        Ok(metadata) => Ok(!metadata.is_file()),
        Err(error) if missing_target(&error) => Ok(true),
        Err(error) => Err(MemoryToolError::new(format!(
            "memory: failed to inspect {}: {error}",
            canonical.display()
        ))),
    }
}

pub(crate) fn stale_read(
    path: &Path,
    observations: &MemoryReadObservations,
) -> Result<Option<MemoryToolError>, MemoryToolError> {
    if observations.versions.is_empty() {
        return Ok(None);
    }
    let Some((expected, alias)) = observed_version(observations, path) else {
        return Ok(None);
    };
    if let Some(canonical) = alias
        && alias_conflict(path, canonical)?
    {
        return Ok(Some(MemoryToolError::stale_read(
            path.to_path_buf(),
            expected.clone(),
            None,
        )));
    }
    let actual = match fs::read(path) {
        Ok(bytes) => Some(memory_content_version(&bytes)),
        Err(error) if missing_target(&error) => None,
        Err(error) => {
            return Err(MemoryToolError::new(format!(
                "memory: failed to read {}: {error}",
                path.display()
            )));
        }
    };
    if actual.as_ref() == Some(expected) {
        return Ok(None);
    }
    Ok(Some(MemoryToolError::stale_read(
        path.to_path_buf(),
        expected.clone(),
        actual,
    )))
}

pub(crate) fn check_patch_versions(
    root: &Path,
    operations: &[PatchOperation],
    observations: &MemoryReadObservations,
) -> Result<(), MemoryToolError> {
    if observations.versions.is_empty() {
        return Ok(());
    }
    let mut paths = BTreeSet::new();
    let mut collect = |input: &str, field_name: &str| -> Result<(), MemoryToolError> {
        let path = validate_memory_path(
            root,
            input,
            ValidateMemoryPathOptions {
                tool_path: true,
                field_name,
            },
        )
        .map_err(|error| {
            let detail = error.0.strip_prefix("memory path: ").unwrap_or(&error.0);
            let detail = detail.replace("The memory tool", "The memory_apply_patch tool");
            MemoryToolError::new(format!("memory_apply_patch: {detail}"))
        })?;
        paths.insert(path);
        Ok(())
    };
    for operation in operations {
        match operation {
            PatchOperation::Add { target_path, .. } => collect(target_path, "Add File path")?,
            PatchOperation::Delete { target_path } => collect(target_path, "Delete File path")?,
            PatchOperation::Update {
                source_path,
                target_path,
                ..
            } => {
                collect(source_path, "Update File path")?;
                collect(target_path, "Move to path")?;
            }
        }
    }
    for path in paths {
        if let Some(conflict) = stale_read(&path, observations)? {
            return Err(conflict);
        }
    }
    Ok(())
}

pub(crate) fn check_directory_versions(
    root: &Path,
    directory: &Path,
    regular_files: &BTreeSet<PathBuf>,
    observations: &MemoryReadObservations,
) -> Result<(), MemoryToolError> {
    if observations.versions.is_empty() {
        return Ok(());
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|error| MemoryToolError::new(format!("memory: {error}")))?;
    let canonical_directory = directory
        .canonicalize()
        .map_err(|error| MemoryToolError::new(format!("memory: {error}")))?;
    for (path, expected) in &observations.versions {
        let alias = observations.aliases.get(path);
        let relative = path
            .strip_prefix(directory)
            .or_else(|_| path.strip_prefix(&canonical_directory))
            .ok();
        let inside = relative.is_some()
            || alias.is_some_and(|canonical| {
                canonical.starts_with(directory) || canonical.starts_with(&canonical_directory)
            });
        if !inside {
            continue;
        }
        let matches = match alias {
            Some(canonical) => {
                let within_root = canonical.starts_with(&canonical_root);
                within_root && !alias_conflict(path, canonical)?
            }
            None => {
                relative.is_some_and(|relative| regular_files.contains(&directory.join(relative)))
            }
        };
        if !matches {
            return Err(MemoryToolError::stale_read(
                path.clone(),
                expected.clone(),
                None,
            ));
        }
        if let Some(conflict) = stale_read(path, observations)? {
            return Err(conflict);
        }
    }
    Ok(())
}

/// The git subcommand an argv actually runs, ignoring global options and their values.
pub(crate) fn git_subcommand(argv: &[String]) -> Option<&str> {
    let mut args = argv.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if arg == "--" {
            return None;
        }
        if matches!(
            arg,
            "-c" | "-C" | "--git-dir" | "--work-tree" | "--namespace"
        ) {
            args.next();
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        return Some(arg);
    }
    None
}

pub(crate) fn runs_git_subcommand(argv: &[String], subcommand: &str) -> bool {
    git_subcommand(argv) == Some(subcommand)
}
