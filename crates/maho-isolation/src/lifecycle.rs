//! Prepare → run → capture → merge-back or keep → cleanup for one task. Ported from the MIT
//! oh-my-pi task isolation (`task/worktree.ts` `ensureIsolation`, `captureIsolationBaseline`,
//! `captureDeltaPatch`, `commitToBranch`; `task/isolation-runner.ts` `runIsolatedSubprocess`,
//! `mergeIsolatedChanges`, `retainIsolationWorkspace`), adapted: the baseline and the result are
//! snapshot trees written through a temporary index, so the delta is one `git diff` between two
//! trees; the plain (non-git) path is NEW (spec §4).
use crate::backend::{self, BackendKind};
use crate::owner;
use crate::settings::{IsolationSettings, MergeMode};
use crate::tree::{self, EntryMeta, Manifest};
use maho_git::{ApplyOptions, Git};
use std::path::{Path, PathBuf};

/// Name of the materialised directory inside an isolation's base directory.
pub const MERGED_DIR: &str = "m";
/// Branch prefix of `merge: branch` commits.
pub const BRANCH_PREFIX: &str = "mhc/task/";

/// What the work is compared against.
#[derive(Clone, Debug)]
pub enum Baseline {
    /// Snapshot tree of the isolation right after it was made, and its `HEAD`.
    Git { tree: String, head: String },
    /// Manifest of the copy right after it was made.
    Plain(Manifest),
}

/// A prepared isolation.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub id: String,
    /// Repository root (or directory) the isolation was made from.
    pub source: PathBuf,
    /// `t<digest>` directory holding the owner marker and `m`.
    pub base: PathBuf,
    pub merged: PathBuf,
    /// Where the child runs (same relative position as the task's cwd).
    pub cwd: PathBuf,
    pub kind: BackendKind,
    pub settings: IsolationSettings,
    pub baseline: Baseline,
    /// Directory for patch artifacts.
    pub patches: PathBuf,
    pub fallback: Option<String>,
}

/// FNV-1a over the source root and task id: a stable short directory name.
pub fn segment(source: &Path, id: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in source
        .to_string_lossy()
        .bytes()
        .chain([0])
        .chain(id.bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("t{:09x}", hash & 0xf_ffff_ffff)
}

/// Resolved `path`, without the Windows verbatim `\\?\` prefix `canonicalize` adds there: git
/// cannot create files under a verbatim path (`worktree add`, the scratch index lock).
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .map(maho_core::paths::strip_verbatim_prefix)
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Makes the isolation for task `id` started from `cwd` under the isolation root `wt`.
///
/// # Errors
/// The source cannot be isolated or any step failed (nothing is left behind).
pub fn prepare(
    wt: &Path,
    id: &str,
    cwd: &Path,
    settings: &IsolationSettings,
) -> Result<Prepared, String> {
    let cwd = canonical(cwd);
    let probe = Git::new(&cwd);
    let is_git = probe.is_repository();
    let source = if is_git {
        canonical(&probe.repo_root().map_err(|e| e.to_string())?)
    } else {
        cwd.clone()
    };
    let wt = canonical(&{
        std::fs::create_dir_all(wt).map_err(|e| format!("create {}: {e}", wt.display()))?;
        wt.to_path_buf()
    });
    if wt.starts_with(&source) {
        return Err(format!(
            "the isolation directory {} is inside {}; set MAHO_WORKTREE_DIR to a path outside the workspace",
            wt.display(),
            source.display()
        ));
    }
    let (requested, resolve_fallback) = backend::resolve(&settings.backend, &source, is_git)?;
    let base = wt.join(segment(&source, id));
    let merged = base.join(MERGED_DIR);
    // A leftover of an earlier run of the same id goes first.
    if base.exists() {
        if let Some(previous) = owner::read_owner(&base) {
            backend::stop(
                BackendKind::from_label(&previous.backend).unwrap_or(BackendKind::Copy),
                &previous.source,
                &merged,
            );
        }
        tree::remove_existing(&base).map_err(|e| format!("clear {}: {e}", base.display()))?;
    }
    std::fs::create_dir_all(&base).map_err(|e| format!("create {}: {e}", base.display()))?;
    let mut kind = requested;
    let mut fallback = resolve_fallback;
    let result = (|| {
        owner::write_owner(&base, id, &source, requested.as_str())
            .map_err(|e| format!("write owner marker: {e}"))?;
        let (used, start_fallback) =
            backend::start_with_fallback(requested, &source, &merged, is_git)?;
        if used != requested {
            kind = used;
            fallback = start_fallback;
            owner::write_owner(&base, id, &source, used.as_str())
                .map_err(|e| format!("write owner marker: {e}"))?;
        }
        let baseline = if is_git {
            let git = Git::new(&merged);
            let tree = git
                .snapshot_tree(&base.join("scratch"))
                .map_err(|e| e.to_string())?;
            Baseline::Git {
                tree,
                head: git.head().unwrap_or_default(),
            }
        } else {
            Baseline::Plain(
                tree::manifest(&merged).map_err(|e| format!("scan {}: {e}", merged.display()))?,
            )
        };
        Ok(baseline)
    })();
    let baseline = match result {
        Ok(baseline) => baseline,
        Err(error) => {
            backend::stop(kind, &source, &merged);
            let _ = tree::remove_existing(&base);
            return Err(error);
        }
    };
    let rel = cwd
        .strip_prefix(&source)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    Ok(Prepared {
        id: id.to_owned(),
        cwd: merged.join(rel),
        source,
        base,
        merged,
        kind,
        settings: settings.clone(),
        baseline,
        patches: wt.join("patches"),
        fallback,
    })
}

fn count_files(patch: &str) -> usize {
    patch
        .lines()
        .filter(|line| line.starts_with("diff --git "))
        .count()
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Moves the isolation out of its deterministic slot so a later run cannot wipe it; returns where
/// it now is.
fn retain(prepared: &Prepared) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let name = format!(
        "{}.retained-{stamp:x}-{:x}",
        prepared
            .base
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        std::process::id()
    );
    let target = prepared.base.with_file_name(name);
    if std::fs::create_dir_all(&target).is_err() {
        return prepared.merged.clone();
    }
    let new_merged = target.join(MERGED_DIR);
    let moved = match prepared.kind {
        BackendKind::Worktree => {
            let from = prepared.merged.to_string_lossy().into_owned();
            let to = new_merged.to_string_lossy().into_owned();
            Git::new(&prepared.source)
                .run(&["worktree", "move", &from, &to])
                .is_ok()
        }
        BackendKind::Copy => std::fs::rename(&prepared.merged, &new_merged).is_ok(),
        // A cloned tree (and a btrfs snapshot subvolume) is a plain directory a rename moves; a
        // mounted overlay, a ZFS clone mountpoint or a ProjFS root stays where it is.
        BackendKind::Cow(cow) if cow.clones_tree() || cow == crate::iso::BackendKind::Btrfs => {
            std::fs::rename(&prepared.merged, &new_merged).is_ok()
        }
        BackendKind::Cow(_) => false,
    };
    if !moved {
        let _ = std::fs::remove_dir(&target);
        return prepared.merged.clone();
    }
    let _ = std::fs::rename(
        prepared.base.join(owner::OWNER_FILE),
        target.join(owner::OWNER_FILE),
    );
    let _ = tree::remove_existing(&prepared.base);
    new_merged
}

fn cleanup(prepared: &Prepared) {
    backend::stop(prepared.kind, &prepared.source, &prepared.merged);
    let _ = tree::remove_existing(&prepared.base);
}

fn patch_path(prepared: &Prepared) -> PathBuf {
    let segment = prepared
        .base
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let safe: String = prepared
        .id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    prepared.patches.join(format!("{segment}-{safe}.patch"))
}

fn write_patch(prepared: &Prepared, patch: &[u8]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(&prepared.patches)
        .map_err(|e| format!("create {}: {e}", prepared.patches.display()))?;
    let path = patch_path(prepared);
    std::fs::write(&path, patch).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

/// Captures, integrates (or keeps) and cleans up after the child ended; returns the result note.
pub fn finish(prepared: &Prepared, succeeded: bool) -> String {
    let mut note = String::from("Isolation");
    note.push_str(&format!(" ({})", prepared.kind.as_str()));
    if let Some(reason) = &prepared.fallback {
        note.push_str(&format!(", fell back: {reason}"));
    }
    note.push_str(": ");
    if !succeeded {
        cleanup(prepared);
        note.push_str("the task did not succeed; its isolated changes were discarded.");
        return note;
    }
    let outcome = match &prepared.baseline {
        Baseline::Git { tree, head } => finish_git(prepared, tree, head),
        Baseline::Plain(manifest) => finish_plain(prepared, manifest),
    };
    match outcome {
        Ok((text, keep)) => {
            if keep {
                let at = retain(prepared);
                note.push_str(&format!(
                    "{text} The isolated workspace is kept at {}.",
                    at.display()
                ));
            } else {
                cleanup(prepared);
                note.push_str(&text);
            }
        }
        Err(error) => {
            let at = retain(prepared);
            note.push_str(&format!(
                "capturing or applying the changes failed ({error}); the isolated workspace is kept at {}. Some changes may already have been applied.",
                at.display()
            ));
        }
    }
    note
}

/// `(note, keep the isolation)`.
type Outcome = Result<(String, bool), String>;

fn finish_git(prepared: &Prepared, base_tree: &str, head: &str) -> Outcome {
    let isolated = Git::new(&prepared.merged);
    let current = isolated
        .snapshot_tree(&prepared.base.join("scratch"))
        .map_err(|e| e.to_string())?;
    if current == base_tree {
        return Ok(("no changes.".into(), false));
    }
    let patch = isolated
        .diff_trees(base_tree, &current)
        .map_err(|e| e.to_string())?;
    if patch.is_empty() {
        return Ok(("no changes.".into(), false));
    }
    let files = count_files(&String::from_utf8_lossy(&patch));
    let path = write_patch(prepared, &patch)?;
    let parent = Git::new(&prepared.source);
    if prepared.settings.merge == MergeMode::Branch && !head.is_empty() {
        return finish_branch(prepared, &patch, head, files, &path);
    }
    if !prepared.settings.apply {
        return Ok((
            format!(
                "{} changed; not applied (task.isolation.apply is off). Patch: {}",
                plural(files, "file", "files"),
                path.display()
            ),
            false,
        ));
    }
    let check = |reverse| {
        parent
            .apply(
                &patch,
                ApplyOptions {
                    check: true,
                    reverse,
                    ..ApplyOptions::default()
                },
            )
            .is_ok()
    };
    let forward = check(false);
    if !forward && check(true) {
        return Ok((
            "the changes are already present in the workspace; nothing to apply.".into(),
            false,
        ));
    }
    if forward && parent.apply(&patch, ApplyOptions::default()).is_ok() {
        return Ok((
            format!(
                "applied {} to {} (patch kept at {}).",
                plural(files, "changed file", "changed files"),
                prepared.source.display(),
                path.display()
            ),
            false,
        ));
    }
    Ok((
        format!(
            "the changes ({}) do not apply cleanly to {}; they were not applied. Patch: {}",
            plural(files, "file", "files"),
            prepared.source.display(),
            path.display()
        ),
        false,
    ))
}

fn finish_branch(
    prepared: &Prepared,
    patch: &[u8],
    head: &str,
    files: usize,
    path: &Path,
) -> Outcome {
    let parent = Git::new(&prepared.source);
    let scratch = prepared.base.join("scratch");
    let tree = parent
        .patched_tree(head, patch, &scratch)
        .map_err(|e| format!("build the branch tree: {e}"))?;
    let message = format!("Changes from isolated task {}", prepared.id);
    let commit = parent
        .commit_tree(&tree, head, &message)
        .map_err(|e| e.to_string())?;
    let branch = format!("{BRANCH_PREFIX}{}", prepared.id);
    parent
        .run(&["branch", "-f", &branch, &commit])
        .map_err(|e| format!("create branch {branch}: {e}"))?;
    if !prepared.settings.apply {
        return Ok((
            format!(
                "{} committed on branch `{branch}`; not merged (task.isolation.apply is off). Patch: {}",
                plural(files, "changed file", "changed files"),
                path.display()
            ),
            false,
        ));
    }
    let git_path = |name| -> Result<PathBuf, String> {
        let raw = parent
            .run(&["rev-parse", "--git-path", name])
            .map_err(|error| error.to_string())?;
        let path = std::str::from_utf8(&raw)
            .map_err(|error| error.to_string())?
            .strip_suffix('\n')
            .ok_or("invalid git path")?;
        Ok(prepared.source.join(path))
    };
    let sequencer = git_path("sequencer")?;
    let pick = git_path("CHERRY_PICK_HEAD")?;
    let absent = |path: &Path| {
        std::fs::symlink_metadata(path)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    };
    if !absent(&pick) || !absent(&sequencer) {
        return Ok((
            format!(
                "branch `{branch}` not merged: workspace has an active or inaccessible cherry-pick/sequencer. Patch: {}",
                path.display()
            ),
            false,
        ));
    }
    match parent.run_committing(&["cherry-pick", "--no-edit", &commit]) {
        Ok(_) => {
            let _ = parent.run(&["branch", "-D", &branch]);
            Ok((
                format!(
                    "committed {} and cherry-picked it onto {} ({}).",
                    plural(files, "changed file", "changed files"),
                    prepared.source.display(),
                    parent
                        .line(&["rev-parse", "--short", "HEAD"])
                        .unwrap_or_default()
                ),
                false,
            ))
        }
        Err(error) => {
            if absent(&sequencer)
                && parent
                    .line(&["rev-parse", "--verify", "CHERRY_PICK_HEAD"])
                    .is_ok_and(|head| head == commit)
            {
                parent.run(&["cherry-pick", "--abort"]).map_err(|error| {
                    format!("abort conflicted cherry-pick of {commit}: {error}")
                })?;
            }
            Ok((
                format!(
                    "branch `{branch}` could not be merged ({error}); it is kept for manual resolution. Patch: {}",
                    path.display()
                ),
                false,
            ))
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Change {
    Added(String),
    Modified(String),
    Removed(String),
}

fn same_content(a: &Path, b: &Path) -> bool {
    match (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) {
        (Ok(ma), Ok(mb)) if ma.file_type().is_symlink() && mb.file_type().is_symlink() => {
            std::fs::read_link(a).ok() == std::fs::read_link(b).ok()
        }
        (Ok(ma), Ok(mb)) if ma.is_file() && mb.is_file() => {
            ma.len() == mb.len() && std::fs::read(a).ok() == std::fs::read(b).ok()
        }
        _ => false,
    }
}

fn plain_changes(prepared: &Prepared, manifest: &Manifest) -> Result<Vec<Change>, String> {
    let now = tree::manifest(&prepared.merged)
        .map_err(|e| format!("scan {}: {e}", prepared.merged.display()))?;
    let mut changes = Vec::new();
    for (rel, meta) in &now {
        match manifest.get(rel) {
            None => changes.push(Change::Added(rel.clone())),
            Some(before) if before != meta => {
                if !same_content(&prepared.source.join(rel), &prepared.merged.join(rel)) {
                    changes.push(Change::Modified(rel.clone()));
                }
            }
            Some(_) => {}
        }
    }
    for rel in manifest.keys() {
        if !now.contains_key(rel) {
            changes.push(Change::Removed(rel.clone()));
        }
    }
    Ok(changes)
}

fn open_regular(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(
        &mut options,
        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
    );
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(file)
}

fn text_of(path: &Path) -> Option<String> {
    use std::io::Read;
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if metadata.is_symlink() {
        return std::fs::read_link(path)
            .ok()?
            .into_os_string()
            .into_string()
            .ok();
    }
    if !metadata.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    open_regular(path).ok()?.read_to_end(&mut bytes).ok()?;
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn plain_patch(prepared: &Prepared, changes: &[Change]) -> String {
    let mut out = String::new();
    for change in changes {
        let (rel, old, new) = match change {
            Change::Added(rel) => (rel, None, Some(prepared.merged.join(rel))),
            Change::Modified(rel) => (
                rel,
                Some(prepared.source.join(rel)),
                Some(prepared.merged.join(rel)),
            ),
            Change::Removed(rel) => (rel, Some(prepared.source.join(rel)), None),
        };
        let old_text = old.as_deref().map_or(Some(String::new()), text_of);
        let new_text = new.as_deref().map_or(Some(String::new()), text_of);
        let (Some(old_text), Some(new_text)) = (old_text, new_text) else {
            out.push_str(&format!("Binary files a/{rel} and b/{rel} differ\n"));
            continue;
        };
        let a = if old.is_some() {
            format!("a/{rel}")
        } else {
            "/dev/null".into()
        };
        let b = if new.is_some() {
            format!("b/{rel}")
        } else {
            "/dev/null".into()
        };
        let diff = similar::TextDiff::from_lines(&old_text, &new_text);
        out.push_str(&format!("diff --git a/{rel} b/{rel}\n"));
        out.push_str(
            &diff
                .unified_diff()
                .context_radius(3)
                .header(&a, &b)
                .to_string(),
        );
    }
    out
}

fn install_entry(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::symlink_metadata(src)?.is_symlink() {
        return tree::copy_symlink(src, dst);
    }
    let mut source = open_regular(src)?;
    let metadata = source.metadata()?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // Open `dst` itself: a dangling link there must refuse the write, not create its target.
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(
        &mut options,
        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
    );
    let mut destination = options.open(dst)?;
    std::io::copy(&mut source, &mut destination)?;
    if let Ok(mtime) = metadata.modified() {
        let _ = destination.set_modified(mtime);
    }
    destination.set_permissions(metadata.permissions())
}

/// A Windows directory symlink: `remove_file` cannot delete it and a rename cannot replace it.
fn is_directory_symlink(path: &Path) -> bool {
    #[cfg(windows)]
    {
        std::fs::symlink_metadata(path).is_ok_and(|metadata| {
            std::os::windows::fs::FileTypeExt::is_symlink_dir(&metadata.file_type())
        })
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

fn directory_in_the_way() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::IsADirectory, "is a directory")
}

/// Removes the file or symlink at `path`; a real directory is refused, never emptied.
fn remove_entry(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        return Err(directory_in_the_way());
    }
    if is_directory_symlink(path) {
        std::fs::remove_dir(path)
    } else {
        std::fs::remove_file(path)
    }
}

fn replace_entry(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    #[cfg(unix)]
    let builder = {
        let mut builder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    let mut staging = None;
    for _ in 0..64 {
        let candidate = parent.join(format!(
            ".mhc-isolation-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        match builder.create(&candidate) {
            Ok(()) => {
                staging = Some(candidate);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    let staging = staging.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not create an isolation staging directory",
        )
    })?;
    let staged = staging.join("entry");
    let result = install_entry(src, &staged).and_then(|()| {
        // A rename replaces a file or a file symlink by itself. A real directory must stay, and
        // Windows cannot rename onto a directory symlink, so that one goes once the copy is staged.
        match std::fs::symlink_metadata(dst) {
            Ok(metadata) if metadata.is_dir() => return Err(directory_in_the_way()),
            Ok(_) if is_directory_symlink(dst) => std::fs::remove_dir(dst)?,
            _ => {}
        }
        std::fs::rename(&staged, dst)
    });
    let cleanup_entry = tree::remove_existing(&staged);
    let cleanup_dir = std::fs::remove_dir(&staging);
    let cleanup = match (cleanup_entry, cleanup_dir) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(entry), Err(directory)) => Err(std::io::Error::other(format!(
            "{entry}; removing directory: {directory}"
        ))),
    };
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(std::io::Error::other(format!(
            "replacement completed, but cleanup of {} failed: {error}",
            staging.display()
        ))),
        (Err(error), Err(cleanup)) => Err(std::io::Error::other(format!(
            "{error}; could not remove staging directory {}: {cleanup}",
            staging.display()
        ))),
    }
}

fn finish_plain(prepared: &Prepared, manifest: &Manifest) -> Outcome {
    let changes = plain_changes(prepared, manifest)?;
    if changes.is_empty() {
        return Ok(("no changes.".into(), false));
    }
    let path = write_patch(prepared, plain_patch(prepared, &changes).as_bytes())?;
    let files = changes.len();
    if !prepared.settings.apply {
        return Ok((
            format!(
                "{} changed; not applied (task.isolation.apply is off). Patch: {}",
                plural(files, "file", "files"),
                path.display()
            ),
            true,
        ));
    }
    let conflicts: Vec<&str> = changes
        .iter()
        .filter_map(|change| {
            let (rel, expect_absent) = match change {
                Change::Added(rel) => (rel, true),
                Change::Modified(rel) | Change::Removed(rel) => (rel, false),
            };
            let target = prepared.source.join(rel);
            let unchanged = if expect_absent {
                std::fs::symlink_metadata(&target)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            } else {
                EntryMeta::of(&target).as_ref() == manifest.get(rel)
            };
            (!unchanged).then_some(rel.as_str())
        })
        .collect();
    if !conflicts.is_empty() {
        return Ok((
            format!(
                "the workspace changed meanwhile ({}); nothing was applied. Patch: {}.",
                conflicts.join(", "),
                path.display()
            ),
            true,
        ));
    }
    for change in &changes {
        match change {
            Change::Added(rel) => {
                let target = prepared.source.join(rel);
                install_entry(&prepared.merged.join(rel), &target)
                    .map_err(|e| format!("write {rel}: {e}"))?;
            }
            Change::Modified(rel) => {
                replace_entry(&prepared.merged.join(rel), &prepared.source.join(rel))
                    .map_err(|e| format!("replace {rel}: {e}"))?;
            }
            Change::Removed(rel) => {
                remove_entry(&prepared.source.join(rel))
                    .map_err(|e| format!("remove {rel}: {e}"))?;
            }
        }
    }
    Ok((
        format!(
            "applied {} to {} (patch kept at {}).",
            plural(files, "changed file", "changed files"),
            prepared.source.display(),
            path.display()
        ),
        false,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link)
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link)
        }
    }

    fn dir_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link)
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link)
        }
    }

    #[test]
    fn install_does_not_follow_an_existing_destination_symlink() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let protected = temp.path().join("protected");
        let destination = temp.path().join("destination");
        std::fs::write(&source, "replacement").expect("source");
        std::fs::write(&protected, "untouched").expect("protected");
        file_symlink(&protected, &destination).expect("symlink");
        assert!(install_entry(&source, &destination).is_err());
        assert_eq!(
            std::fs::read_to_string(protected).expect("protected"),
            "untouched"
        );
    }

    #[test]
    fn install_does_not_create_through_a_dangling_destination_symlink() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let outside = temp.path().join("outside");
        let destination = temp.path().join("destination");
        std::fs::write(&source, "replacement").expect("source");
        file_symlink(&outside, &destination).expect("symlink");
        assert!(install_entry(&source, &destination).is_err());
        assert!(!outside.exists(), "the write went through the link");
        assert!(
            std::fs::symlink_metadata(&destination)
                .expect("link")
                .is_symlink()
        );
    }

    #[test]
    fn failed_replacement_preserves_the_original_and_removes_staging() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        std::fs::create_dir(&source).expect("source directory");
        std::fs::write(&destination, "original").expect("destination");
        assert!(replace_entry(&source, &destination).is_err());
        assert_eq!(
            std::fs::read_to_string(&destination).expect("original"),
            "original"
        );
        assert_eq!(std::fs::read_dir(temp.path()).expect("entries").count(), 2);
    }

    #[test]
    fn failed_rename_preserves_the_existing_directory_and_removes_staging() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        std::fs::write(&source, "replacement").expect("source");
        std::fs::create_dir(&destination).expect("destination directory");
        assert!(replace_entry(&source, &destination).is_err());
        assert!(destination.is_dir());
        assert_eq!(std::fs::read_dir(temp.path()).expect("entries").count(), 2);
    }

    #[test]
    fn replacement_installs_a_regular_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        std::fs::write(&source, "replacement").expect("source");
        std::fs::write(&destination, "original").expect("destination");
        replace_entry(&source, &destination).expect("replace");
        assert_eq!(
            std::fs::read_to_string(destination).expect("destination"),
            "replacement"
        );
        assert_eq!(std::fs::read_dir(temp.path()).expect("entries").count(), 2);
    }

    #[test]
    fn replacement_does_not_follow_the_destination_symlink() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let protected = temp.path().join("protected");
        let destination = temp.path().join("destination");
        std::fs::write(&source, "replacement").expect("source");
        std::fs::write(&protected, "untouched").expect("protected");
        file_symlink(&protected, &destination).expect("symlink");
        replace_entry(&source, &destination).expect("replace");
        assert_eq!(
            std::fs::read_to_string(destination).expect("destination"),
            "replacement"
        );
        assert_eq!(
            std::fs::read_to_string(protected).expect("protected"),
            "untouched"
        );
    }

    #[cfg(unix)]
    #[test]
    fn replacement_preserves_the_source_symlink() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        std::os::unix::fs::symlink("new-target", &source).expect("source link");
        std::fs::write(&destination, "original").expect("destination");
        replace_entry(&source, &destination).expect("replace");
        assert_eq!(
            std::fs::read_link(destination).expect("link"),
            PathBuf::from("new-target")
        );
    }

    #[test]
    fn replacement_does_not_follow_a_destination_directory_symlink() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("source");
        let real = temp.path().join("real");
        let destination = temp.path().join("destination");
        std::fs::write(&source, "replacement").expect("source");
        std::fs::create_dir(&real).expect("real");
        std::fs::write(real.join("inner.txt"), "kept").expect("inner");
        dir_symlink(&real, &destination).expect("symlink");
        replace_entry(&source, &destination).expect("replace");
        assert!(
            std::fs::symlink_metadata(&destination)
                .expect("destination")
                .is_file()
        );
        assert_eq!(
            std::fs::read_to_string(&destination).expect("destination"),
            "replacement"
        );
        assert_eq!(
            std::fs::read_to_string(real.join("inner.txt")).expect("inner"),
            "kept"
        );
        assert_eq!(std::fs::read_dir(temp.path()).expect("entries").count(), 3);
    }

    #[test]
    fn remove_entry_refuses_a_directory() {
        let temp = tempfile::tempdir().expect("tempdir");
        let directory = temp.path().join("directory");
        std::fs::create_dir(&directory).expect("directory");
        std::fs::write(directory.join("inner.txt"), "kept").expect("inner");
        assert!(remove_entry(&directory).is_err());
        assert_eq!(
            std::fs::read_to_string(directory.join("inner.txt")).expect("inner"),
            "kept"
        );
    }

    #[test]
    fn remove_entry_unlinks_a_directory_symlink_and_not_its_target() {
        let temp = tempfile::tempdir().expect("tempdir");
        let real = temp.path().join("real");
        let link = temp.path().join("link");
        std::fs::create_dir(&real).expect("real");
        std::fs::write(real.join("inner.txt"), "kept").expect("inner");
        dir_symlink(&real, &link).expect("symlink");
        remove_entry(&link).expect("remove");
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert_eq!(
            std::fs::read_to_string(real.join("inner.txt")).expect("inner"),
            "kept"
        );
    }
}
