//! Port of `packages/machine-ops/src/policy/filesystem.ts`.

use crate::errors::{MachineOpError, OpErrorCode};
use crate::files::automount_realpath::AutomountRealpath;
use crate::files::automount_trigger::{
    automount_trigger_path, realpath_under_automount, record_in_process_call,
};
use crate::files::bounded_realpath::{
    is_missing_path_error, symlink_loop_error, with_resolution_deadline,
};
use crate::files::realpath_without_open::realpath_without_open_strict;
use crate::node_path::resolve;
use crate::types::OpFuture;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FilesystemOperation {
    Read,
    Enumerate,
    Write,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesystemPolicyRequest {
    pub operation: FilesystemOperation,
    pub canonical_path: PathBuf,
    pub tool_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesystemPolicyDecision {
    Allow,
    Deny { reason: String },
}

pub type FilesystemPolicyChecker = Arc<
    dyn Fn(FilesystemPolicyRequest) -> OpFuture<'static, FilesystemPolicyDecision> + Send + Sync,
>;

#[derive(Clone)]
pub struct FilesystemPolicy {
    pub check: FilesystemPolicyChecker,
    pub denied_roots: Option<Vec<PathBuf>>,
}

pub fn compose_filesystem_policies(
    policies: Vec<FilesystemPolicy>,
) -> Option<FilesystemPolicyChecker> {
    if policies.is_empty() {
        return None;
    }
    let policies = Arc::new(policies);
    Some(Arc::new(move |request| {
        let policies = Arc::clone(&policies);
        Box::pin(async move {
            for policy in policies.iter() {
                let decision = (policy.check)(request.clone()).await?;
                if matches!(decision, FilesystemPolicyDecision::Deny { .. }) {
                    return Ok(decision);
                }
            }
            Ok(FilesystemPolicyDecision::Allow)
        })
    }))
}

fn canonicalize_missing(path: &Path, depth: usize) -> std::io::Result<PathBuf> {
    if depth > 40 {
        return Err(symlink_loop_error());
    }
    match std::fs::canonicalize(path) {
        Ok(path) => return Ok(path),
        Err(error) if is_missing_path_error(&error) => {}
        Err(error) => return Err(error),
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => {
            let target = std::fs::read_link(path)?;
            return canonicalize_missing(
                &path.parent().unwrap_or(Path::new("/")).join(target),
                depth + 1,
            );
        }
        Ok(_) => {}
        Err(error) if is_missing_path_error(&error) => {}
        Err(error) => return Err(error),
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => Ok(canonicalize_missing(parent, depth)?.join(name)),
        _ => Ok(path.to_path_buf()),
    }
}

/// The deadline bounds the caller but not the abandoned call, which keeps a thread of the shared blocking pool
/// until the mount answers (senpi#7157), so a path under an automount trigger that has not mounted is resolved
/// on a dedicated thread instead: a working automounter mounts it and the policy sees where its symlinks really
/// lead; one that does not answer leaves the path unknown, and it is refused.
pub async fn canonicalize_filesystem_path(path: &Path) -> Result<PathBuf, MachineOpError> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let absolute_path = resolve(Path::new(""), &path);
    if automount_trigger_path(&absolute_path).await.is_some() {
        return canonicalize_under_automount(&absolute_path).await;
    }
    record_in_process_call(&path);
    let target = path.clone();
    let task = tokio::task::spawn_blocking(move || canonicalize_missing(&target, 0));
    match with_resolution_deadline(task).await {
        Some(Ok(Ok(resolved))) => Ok(resolved),
        Some(Ok(Err(error))) => Err(MachineOpError::from_io(
            &error,
            Some("realpath"),
            Some(&path),
        )),
        Some(Err(join_error)) => Err(MachineOpError::new(
            crate::errors::OpErrorCode::IoError,
            join_error.to_string(),
        )),
        None => realpath_without_open_strict(&path)
            .map_err(|error| MachineOpError::from_io(&error, Some("realpath"), Some(&path))),
    }
}

async fn canonicalize_under_automount(absolute_path: &Path) -> Result<PathBuf, MachineOpError> {
    match realpath_under_automount(absolute_path).await {
        AutomountRealpath::Resolved(path) => Ok(path),
        AutomountRealpath::Failed { code } => {
            let op_code = match code.as_str() {
                "ENOENT" | "ENOTDIR" => OpErrorCode::NotFound,
                "EACCES" | "EPERM" => OpErrorCode::PermissionDenied,
                _ => OpErrorCode::IoError,
            };
            Err(MachineOpError::with_fs_code(
                op_code,
                format!("{code}: cannot resolve {}", absolute_path.display()),
                code,
            ))
        }
        AutomountRealpath::Unanswered => Err(MachineOpError::new(
            OpErrorCode::PolicyDenied,
            format!(
                "{} is under an automount that did not answer, so where it leads is unknown; refused",
                absolute_path.display()
            ),
        )),
    }
}
