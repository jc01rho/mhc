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

pub(crate) fn stale_read(
    path: &Path,
    observations: &MemoryReadObservations,
) -> Result<Option<MemoryToolError>, MemoryToolError> {
    if observations.versions.is_empty() {
        return Ok(None);
    }
    let expected = if let Some(expected) = observations.versions.get(path) {
        Some(expected)
    } else {
        match path.canonicalize() {
            Ok(canonical) => observations.versions.get(&canonical),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                None
            }
            Err(error) => {
                return Err(MemoryToolError::new(format!(
                    "memory: failed to resolve {}: {error}",
                    path.display()
                )));
            }
        }
    };
    let Some(expected) = expected else {
        return Ok(None);
    };
    let actual = match fs::read(path) {
        Ok(bytes) => Some(memory_content_version(&bytes)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            None
        }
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
        let relative = path
            .strip_prefix(directory)
            .or_else(|_| path.strip_prefix(&canonical_directory));
        let Ok(relative) = relative else {
            continue;
        };
        let matches = if let Some(canonical) = observations.aliases.get(path) {
            match path.canonicalize() {
                Ok(actual) => {
                    if actual != *canonical || !actual.starts_with(&canonical_root) {
                        false
                    } else {
                        match fs::metadata(&actual) {
                            Ok(metadata) => metadata.is_file(),
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    ErrorKind::NotFound | ErrorKind::NotADirectory
                                ) =>
                            {
                                false
                            }
                            Err(error) => {
                                return Err(MemoryToolError::new(format!(
                                    "memory: failed to inspect {}: {error}",
                                    actual.display()
                                )));
                            }
                        }
                    }
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
                {
                    false
                }
                Err(error) => {
                    return Err(MemoryToolError::new(format!(
                        "memory: failed to resolve {}: {error}",
                        path.display()
                    )));
                }
            }
        } else {
            regular_files.contains(&directory.join(relative))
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
