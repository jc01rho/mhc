//! Applying a `WorkspaceEdit` to disk.
//!
//! A workspace edit comes from a language server, so it is untrusted input: text edits must land
//! inside the document they name, and every path a `changes`/`documentChanges` entry would touch
//! must resolve inside an authorized workspace root before anything on disk changes.
use crate::client::uri_to_path;
use crate::types::{Position, TextEdit};
use serde::Serialize;
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Outcome of [`apply_workspace_edit`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub success: bool,
    pub files_modified: Vec<String>,
    pub total_edits: usize,
    pub errors: Vec<String>,
}

/// How many symlinks [`canonical_target`] follows before giving up (link cycles).
const MAX_SYMLINK_DEPTH: usize = 32;

/// Longest path [`canonical_target`] will resolve, in bytes.
///
/// This is Windows' long-path maximum and above POSIX `PATH_MAX` (4096), so no path a filesystem
/// can actually name is refused; a longer one names nothing anywhere and is rejected before its
/// components are walked, which also bounds that walk.
const MAX_TARGET_PATH_BYTES: usize = 32 * 1024;

/// Deepest directory nesting [`moved_links_stay_inside`] walks below a moved directory.
const MAX_MOVE_SCAN_DEPTH: usize = 64;

/// Most entries (files, directories and links together) it visits in one moved directory.
const MAX_MOVE_SCAN_ENTRIES: usize = 20_000;

/// Byte index of UTF-16 column `column` in `line` (clamped to the line end).
fn utf16_byte_index(line: &str, column: u32) -> usize {
    let mut units = 0u32;
    for (index, character) in line.char_indices() {
        if units >= column {
            return index;
        }
        units += character.len_utf16() as u32;
    }
    line.len()
}

fn position_key(position: &Position) -> (u32, u32) {
    (position.line, position.character)
}

/// Line index and byte index of `position` in `lines`; a position past the last line is the end of
/// the document. Only a range's end may be there (see [`apply_text_edits`]).
fn locate(lines: &[String], position: &Position) -> (usize, usize) {
    let last = lines.len() - 1;
    match position.line as usize {
        line if line > last => (last, lines[last].len()),
        line => (line, utf16_byte_index(&lines[line], position.character)),
    }
}

/// Applies `edits` (positions in UTF-16 columns) to `content`, last edit first.
///
/// An edit that starts past the last line is rejected instead of padding the document, so one
/// out-of-range position cannot allocate unbounded memory. An end past the last line is the end of
/// the document, as editors treat it: servers express "replace everything" with an end line one past
/// the last (or `u32::MAX`). Reversed and overlapping ranges are rejected: applied bottom-up they
/// would silently splice text twice.
///
/// Start lines are checked against the original line count, which stays valid while edits apply:
/// they run latest start first, so an edit only changes lines at or after its own start.
pub fn apply_text_edits(content: &str, edits: &[TextEdit]) -> Result<String, String> {
    // `split` always yields at least one line, which `locate` relies on.
    let mut lines: Vec<String> = content.split('\n').map(str::to_owned).collect();
    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    // Latest start first; for one start the wider edit first, so an insert at the start of a
    // replaced range is not taken for an overlap.
    sorted.sort_by(|a, b| {
        (position_key(&b.range.start), position_key(&b.range.end))
            .cmp(&(position_key(&a.range.start), position_key(&a.range.end)))
    });
    for edit in &sorted {
        let (start, end) = (&edit.range.start, &edit.range.end);
        // A reversed range on one line would splice the text between the two columns in twice.
        if position_key(end) < position_key(start) {
            return Err(format!(
                "edit range {}:{}..{}:{} ends before it starts",
                start.line, start.character, end.line, end.character
            ));
        }
        if start.line as usize >= lines.len() {
            return Err(format!(
                "edit range line {} is outside the document ({} lines)",
                start.line,
                lines.len()
            ));
        }
    }
    for pair in sorted.windows(2) {
        let (later, earlier) = (&pair[0].range, &pair[1].range);
        if position_key(&earlier.end) > position_key(&later.start) {
            return Err(format!(
                "edit ranges {}:{}..{}:{} and {}:{}..{}:{} overlap",
                earlier.start.line,
                earlier.start.character,
                earlier.end.line,
                earlier.end.character,
                later.start.line,
                later.start.character,
                later.end.line,
                later.end.character
            ));
        }
    }
    for edit in sorted {
        let (start_line, start_byte) = locate(&lines, &edit.range.start);
        let (end_line, end_byte) = locate(&lines, &edit.range.end);
        let prefix = &lines[start_line][..start_byte];
        let suffix = &lines[end_line][end_byte..];
        let replaced = format!("{prefix}{}{suffix}", edit.new_text);
        lines.splice(
            start_line..=end_line,
            replaced.split('\n').map(str::to_owned),
        );
    }
    Ok(lines.join("\n"))
}

/// Whether a create/rename actually mutated the filesystem or was skipped by an
/// `ignoreIfExists` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Created {
    Created,
    Skipped,
}

/// Creates `path` without truncating an existing file unless `overwrite` is set.
fn create_file(path: &Path, overwrite: bool, ignore_if_exists: bool) -> Result<Created, String> {
    if !overwrite {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(_) => return Ok(Created::Created),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return if ignore_if_exists {
                    Ok(Created::Skipped)
                } else {
                    Err(format!("{} already exists", path.display()))
                };
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    std::fs::write(path, "").map_err(|error| error.to_string())?;
    Ok(Created::Created)
}

/// Moves `old` to `new` without destroying an existing `new` unless `overwrite` is set. The move is
/// a real rename, so a failure leaves `old` intact.
///
/// The existence check and the rename are two steps: an entry created at `new` in between is
/// replaced. std has no portable no-replace rename (`renameat2(RENAME_NOREPLACE)` needs unsafe or a
/// new dependency feature, and a `hard_link` + `remove_file` swap cannot move directories).
fn rename_file(
    old: &Path,
    new: &Path,
    overwrite: bool,
    ignore_if_exists: bool,
) -> Result<Created, String> {
    if !overwrite && std::fs::symlink_metadata(new).is_ok() {
        return if ignore_if_exists {
            Ok(Created::Skipped)
        } else {
            Err(format!("{} already exists", new.display()))
        };
    }
    std::fs::rename(old, new).map_err(|error| error.to_string())?;
    Ok(Created::Created)
}

fn edited_content(path: &Path, edits: &[TextEdit]) -> Result<String, String> {
    let content = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    apply_text_edits(&content, edits)
}

fn apply_to_file(path: &Path, edits: &[TextEdit]) -> Result<usize, String> {
    let updated = edited_content(path, edits)?;
    std::fs::write(path, updated).map_err(|error| error.to_string())?;
    Ok(edits.len())
}

fn parse_edits(value: Option<&Value>) -> Vec<TextEdit> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<TextEdit>(item.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Canonical path of `path` with any not-yet-existing tail resolved against its nearest existing
/// ancestor, so a containment check also covers files a create would make.
///
/// A symlink whose target does not exist cannot be canonicalized at all; it is resolved by hand,
/// because writing through such a link creates the target, possibly outside the roots.
///
/// Only a genuinely absent entry is treated as a creatable tail. Any other failure (permission,
/// a component that is not a directory, an over-long name) makes this return `None`, so the caller
/// refuses the edit instead of assuming the path does not exist. The walk is a loop, not
/// recursion, and its length is bounded by `MAX_TARGET_PATH_BYTES`.
fn canonical_target(path: &Path) -> Option<PathBuf> {
    let mut current = std::path::absolute(path).ok()?;
    if current.as_os_str().len() > MAX_TARGET_PATH_BYTES {
        return None;
    }
    // Names below the first existing ancestor, deepest last, re-appended to its canonical path.
    let mut tail: Vec<OsString> = Vec::new();
    let mut followed = 0usize;
    loop {
        if let Ok(resolved) = std::fs::canonicalize(&current) {
            let mut full = resolved;
            for name in tail.iter().rev() {
                full.push(name);
            }
            return Some(full);
        }
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                followed += 1;
                if followed > MAX_SYMLINK_DEPTH {
                    return None;
                }
                let link = std::fs::read_link(&current).ok()?;
                current = if link.is_absolute() {
                    link
                } else {
                    current.parent()?.join(link)
                };
            }
            Ok(_) => return None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                tail.push(current.file_name()?.to_owned());
                if !current.pop() {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
}

/// Canonical location of `path`'s own directory entry, without following a symlink at `path`
/// itself: this is where a create, delete or rename would change the directory.
fn entry_location(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    Some(canonical_target(absolute.parent()?)?.join(absolute.file_name()?))
}

fn inside_any(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| {
        std::fs::canonicalize(root)
            .map(|root| path.starts_with(&root))
            .unwrap_or(false)
    })
}

/// True when `path` both lives and resolves inside at least one of `roots`, so neither its
/// directory entry nor the content a symlink leads to can be outside the workspace.
fn within_roots(path: &Path, roots: &[PathBuf]) -> bool {
    let entry = entry_location(path).filter(|entry| inside_any(entry, roots));
    entry.is_some() && canonical_target(path).is_some_and(|target| inside_any(&target, roots))
}

/// Where the relative symlink text `link` leads when it is read from `dir`, a path without symlinks
/// (a canonical path plus names that do not exist yet).
///
/// Leading `..` components are applied to `dir` as text. That is exact because `dir` has no symlink
/// to step through, and it works while the directories a move is about to create are still missing.
/// The rest is resolved against the filesystem by [`canonical_target`], which fails closed on a `..`
/// that follows a missing component.
fn resolve_link_from(dir: &Path, link: &Path) -> Option<PathBuf> {
    let mut base = dir.to_path_buf();
    let mut rest = PathBuf::new();
    let mut leading = true;
    for component in link.components() {
        if leading && component == Component::CurDir {
            continue;
        }
        if leading && component == Component::ParentDir {
            if !base.pop() {
                return None;
            }
            continue;
        }
        leading = false;
        rest.push(component.as_os_str());
    }
    if rest.as_os_str().is_empty() {
        return canonical_target(&base);
    }
    canonical_target(&base.join(rest))
}

/// Where `new` resolves once `old` has been moved onto it.
///
/// A relative symlink is resolved against the directory that contains it, so moving the link
/// changes its target; the destination must be checked after the move, not before it.
fn resolution_after_rename(old: &Path, new: &Path) -> Option<PathBuf> {
    let is_symlink = std::fs::symlink_metadata(old).is_ok_and(|meta| meta.file_type().is_symlink());
    if !is_symlink {
        return canonical_target(new);
    }
    let link = std::fs::read_link(old).ok()?;
    if link.is_absolute() {
        return canonical_target(&link);
    }
    resolve_link_from(&canonical_target(new.parent()?)?, &link)
}

/// Whether every relative symlink under the directory `old` still resolves inside `roots` once the
/// directory has been moved to `new`.
///
/// A relative link is read from the directory that holds it, so moving a directory re-resolves each
/// link inside it that climbs out of the directory; a link that stays inside keeps its meaning, and
/// an absolute link never depended on where the directory was. The walk does not follow symlinks,
/// and a tree deeper or larger than the limits is refused rather than trusted.
fn moved_links_stay_inside(
    old: &Path,
    new: &Path,
    roots: &[PathBuf],
    max_depth: usize,
    max_entries: usize,
) -> bool {
    let Some(moved_root) = entry_location(new) else {
        return false;
    };
    // Each directory below `old`, the same directory once moved, and its depth.
    let mut pending = vec![(old.to_path_buf(), moved_root, 0usize)];
    let mut visited = 0usize;
    while let Some((dir, moved_dir, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return false;
        };
        for entry in entries {
            visited += 1;
            if visited > max_entries {
                return false;
            }
            let Ok(entry) = entry else {
                return false;
            };
            let Ok(kind) = entry.file_type() else {
                return false;
            };
            if kind.is_symlink() {
                let Ok(link) = std::fs::read_link(entry.path()) else {
                    return false;
                };
                if link.is_absolute() {
                    continue;
                }
                let stays = resolve_link_from(&moved_dir, &link)
                    .is_some_and(|target| inside_any(&target, roots));
                if !stays {
                    return false;
                }
            } else if kind.is_dir() {
                if depth >= max_depth {
                    return false;
                }
                pending.push((entry.path(), moved_dir.join(entry.file_name()), depth + 1));
            }
        }
    }
    true
}

/// Whether a rename keeps everything it can re-resolve inside `roots` (no roots = no restriction):
/// the destination entry itself, where a moved symlink leads, and every relative link inside a
/// moved directory.
fn rename_stays_inside(old: &Path, new: &Path, roots: &[PathBuf]) -> bool {
    if roots.is_empty() {
        return true;
    }
    let lands_inside = entry_location(new).is_some_and(|entry| inside_any(&entry, roots));
    if !lands_inside {
        return false;
    }
    let leads_inside =
        resolution_after_rename(old, new).is_some_and(|target| inside_any(&target, roots));
    if !leads_inside {
        return false;
    }
    let moves_directory =
        std::fs::symlink_metadata(old).is_ok_and(|meta| meta.file_type().is_dir());
    !moves_directory
        || moved_links_stay_inside(old, new, roots, MAX_MOVE_SCAN_DEPTH, MAX_MOVE_SCAN_ENTRIES)
}

fn outside_workspace(path: &Path) -> String {
    format!("{}: outside the authorized workspace", path.display())
}

/// The refusal for a rename that [`rename_stays_inside`] rejected.
fn rename_escape(new: &Path) -> String {
    format!(
        "{}: outside the authorized workspace once renamed (a symlink would leave it, or the directory is too large to check)",
        new.display()
    )
}

/// The entries of `documentChanges`; none when it is absent or not an array.
fn document_changes(edit: &Value) -> impl Iterator<Item = &Value> {
    edit.get("documentChanges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn change_uri<'a>(change: &'a Value, key: &str) -> Option<&'a str> {
    change.get(key).and_then(Value::as_str)
}

fn text_document_uri(change: &Value) -> Option<&str> {
    change
        .get("textDocument")
        .and_then(|doc| change_uri(doc, "uri"))
}

/// The URI string a create, delete or rename entry carries under `key`; empty when it has none.
/// The containment pass and the mutation pass both read URIs through this, so they cannot disagree
/// about an entry.
fn uri_field(change: &Value, key: &str) -> String {
    change_uri(change, key).unwrap_or_default().to_owned()
}

/// One error per `documentChanges` entry that lacks a URI string its kind needs. A missing URI reads
/// as an empty one, which is not a path either pass can reason about, so such an entry is rejected
/// before either pass acts on it.
fn missing_uris(edit: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, change) in document_changes(edit).enumerate() {
        let missing = match change.get("kind").and_then(Value::as_str) {
            None => text_document_uri(change)
                .is_none()
                .then_some("textDocument.uri"),
            Some("create") | Some("delete") => change_uri(change, "uri").is_none().then_some("uri"),
            Some("rename") => ["oldUri", "newUri"]
                .into_iter()
                .find(|key| change_uri(change, key).is_none()),
            Some(_) => None,
        };
        if let Some(field) = missing {
            errors.push(format!(
                "documentChanges[{index}]: missing the string field `{field}`"
            ));
        }
    }
    errors
}

/// Every path a `WorkspaceEdit` would touch that does not stay inside `roots`, so containment is
/// proven before any mutation happens.
fn unauthorized(edit: &Value, roots: &[PathBuf]) -> Vec<String> {
    if roots.is_empty() {
        return Vec::new();
    }
    let mut touched: Vec<PathBuf> = Vec::new();
    let mut renames: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let Some(changes) = edit.get("changes").and_then(Value::as_object) {
        touched.extend(changes.keys().map(|uri| uri_to_path(uri)));
    }
    for change in document_changes(edit) {
        match change.get("kind").and_then(Value::as_str) {
            None => touched.push(uri_to_path(text_document_uri(change).unwrap_or_default())),
            Some("create") | Some("delete") => {
                touched.push(uri_to_path(&uri_field(change, "uri")));
            }
            Some("rename") => {
                let old = uri_to_path(&uri_field(change, "oldUri"));
                let new = uri_to_path(&uri_field(change, "newUri"));
                touched.push(old.clone());
                touched.push(new.clone());
                renames.push((old, new));
            }
            Some(_) => {}
        }
    }
    let mut outside: Vec<String> = Vec::new();
    for path in &touched {
        if !within_roots(path, roots) {
            outside.push(outside_workspace(path));
        }
    }
    for (old, new) in &renames {
        if !rename_stays_inside(old, new, roots) {
            outside.push(rename_escape(new));
        }
    }
    outside.dedup();
    outside
}

/// Applies `changes` and `documentChanges` (text edits, create, rename, delete).
///
/// An entry that lacks a URI its kind needs is refused before anything on disk changes. When
/// `roots` is non-empty every touched path must also resolve inside one of them, so a
/// server-supplied edit cannot reach outside the authorized workspace, and a rename must keep the
/// relative symlinks of a moved directory inside them. That first pass covers the whole edit as the
/// disk is before it runs, which is what makes a refusal change nothing. Containment is checked
/// again immediately before each mutation, because an earlier operation in the same edit can move
/// a symlink that a later one writes through; that second check is a backstop and cannot undo
/// operations that already ran.
///
/// Every `changes` entry is computed in memory before any is written, so a bad range in one file
/// leaves all of them untouched. `documentChanges` run in order and may depend on one another (a
/// text edit on a file an earlier entry created), so an entry that fails while it runs is reported,
/// the others still run, and entries applied before it are not rolled back.
pub fn apply_workspace_edit(edit: &Value, roots: &[PathBuf]) -> ApplyResult {
    if edit.is_null() {
        return ApplyResult {
            success: false,
            errors: vec!["No edit provided".to_owned()],
            ..ApplyResult::default()
        };
    }
    let mut result = ApplyResult {
        success: true,
        ..ApplyResult::default()
    };
    let mut rejected = missing_uris(edit);
    if rejected.is_empty() {
        rejected = unauthorized(edit, roots);
    }
    if !rejected.is_empty() {
        result.success = false;
        result.errors = rejected;
        return result;
    }
    let record =
        |path: PathBuf, outcome: Result<usize, String>, result: &mut ApplyResult| match outcome {
            Ok(count) => {
                result.files_modified.push(path.display().to_string());
                result.total_edits += count;
            }
            Err(error) => {
                result.success = false;
                result.errors.push(format!("{}: {error}", path.display()));
            }
        };
    let refuse_outside = |path: &Path, result: &mut ApplyResult| -> bool {
        if roots.is_empty() || within_roots(path, roots) {
            return false;
        }
        result.success = false;
        result.errors.push(outside_workspace(path));
        true
    };
    if let Some(changes) = edit.get("changes").and_then(Value::as_object) {
        let mut planned: Vec<(PathBuf, String, usize)> = Vec::new();
        for (uri, edits) in changes {
            let path = uri_to_path(uri);
            if refuse_outside(&path, &mut result) {
                continue;
            }
            let edits = parse_edits(Some(edits));
            match edited_content(&path, &edits) {
                Ok(updated) => planned.push((path, updated, edits.len())),
                Err(error) => record(path, Err(error), &mut result),
            }
        }
        if result.success {
            for (path, updated, count) in planned {
                let outcome = std::fs::write(&path, updated)
                    .map(|()| count)
                    .map_err(|error| error.to_string());
                record(path, outcome, &mut result);
            }
        }
    }
    for change in document_changes(edit) {
        let uri_of = |key: &str| uri_field(change, key);
        match change.get("kind").and_then(Value::as_str) {
            None => {
                let path = uri_to_path(text_document_uri(change).unwrap_or_default());
                if refuse_outside(&path, &mut result) {
                    continue;
                }
                let outcome = apply_to_file(&path, &parse_edits(change.get("edits")));
                record(path, outcome, &mut result);
            }
            Some("create") => {
                let path = uri_to_path(&uri_of("uri"));
                if refuse_outside(&path, &mut result) {
                    continue;
                }
                let options = change.get("options");
                let overwrite = options
                    .and_then(|options| options.get("overwrite"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let ignore_if_exists = options
                    .and_then(|options| options.get("ignoreIfExists"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                match create_file(&path, overwrite, ignore_if_exists) {
                    Ok(Created::Created) => result.files_modified.push(path.display().to_string()),
                    Ok(Created::Skipped) => {}
                    Err(error) => {
                        result.success = false;
                        result
                            .errors
                            .push(format!("Create {}: {error}", uri_of("uri")));
                    }
                }
            }
            Some("rename") => {
                let (old, new) = (
                    uri_to_path(&uri_of("oldUri")),
                    uri_to_path(&uri_of("newUri")),
                );
                if refuse_outside(&old, &mut result) || refuse_outside(&new, &mut result) {
                    continue;
                }
                if !rename_stays_inside(&old, &new, roots) {
                    result.success = false;
                    result.errors.push(rename_escape(&new));
                    continue;
                }
                let options = change.get("options");
                let overwrite = options
                    .and_then(|options| options.get("overwrite"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let ignore_if_exists = options
                    .and_then(|options| options.get("ignoreIfExists"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(parent) = new.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let moved = rename_file(&old, &new, overwrite, ignore_if_exists);
                match moved {
                    Ok(Created::Created) => result.files_modified.push(new.display().to_string()),
                    Ok(Created::Skipped) => {}
                    Err(error) => {
                        result.success = false;
                        result
                            .errors
                            .push(format!("Rename {}: {error}", uri_of("oldUri")));
                    }
                }
            }
            Some("delete") => {
                let path = uri_to_path(&uri_of("uri"));
                if refuse_outside(&path, &mut result) {
                    continue;
                }
                match std::fs::remove_file(&path) {
                    Ok(()) => result.files_modified.push(path.display().to_string()),
                    Err(error) => {
                        result.success = false;
                        result
                            .errors
                            .push(format!("Delete {}: {error}", uri_of("uri")));
                    }
                }
            }
            Some(_) => {}
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::path_to_uri;
    use crate::types::{Position, Range};
    use serde_json::json;

    fn edit(start: (u32, u32), end: (u32, u32), text: &str) -> TextEdit {
        TextEdit {
            range: Range {
                start: Position {
                    line: start.0,
                    character: start.1,
                },
                end: Position {
                    line: end.0,
                    character: end.1,
                },
            },
            new_text: text.to_owned(),
        }
    }

    fn change_json(start: (u32, u32), end: (u32, u32), text: &str) -> Value {
        json!({
            "range": {
                "start": {"line": start.0, "character": start.1},
                "end": {"line": end.0, "character": end.1},
            },
            "newText": text,
        })
    }

    fn text_document_change(path: &Path, start: (u32, u32), end: (u32, u32), text: &str) -> Value {
        json!({
            "textDocument": {"uri": path_to_uri(path), "version": 1},
            "edits": [change_json(start, end, text)],
        })
    }

    #[test]
    fn edits_apply_bottom_up_with_utf16_columns() {
        let content = "let a = 1;\nlet é😀b = a;\n";
        let edits = [
            edit((0, 4), (0, 5), "x"),
            edit((1, 7), (1, 8), "y"),
            edit((1, 11), (1, 12), "x"),
        ];
        assert_eq!(
            apply_text_edits(content, &edits).expect("edits in range"),
            "let x = 1;\nlet é😀y = x;\n"
        );
        assert_eq!(
            apply_text_edits("a\nb\nc", &[edit((0, 1), (2, 0), "-")]).expect("edits in range"),
            "a-c"
        );
        assert_eq!(
            apply_text_edits("a\nb", &[edit((1, 1), (1, 1), "!")]).expect("end of document"),
            "a\nb!"
        );
    }

    #[test]
    fn an_end_past_the_document_clamps_and_a_start_past_it_is_rejected_without_padding() {
        assert_eq!(
            apply_text_edits("a\nb", &[edit((0, 0), (u32::MAX, 0), "x")])
                .expect("whole-document replacement"),
            "x"
        );
        assert_eq!(
            apply_text_edits("a\nb", &[edit((1, 0), (2, 0), "c")]).expect("end line one past"),
            "a\nc"
        );
        let error = apply_text_edits("a\nb", &[edit((7, 0), (7, 0), "x")])
            .expect_err("an edit starting past the end must fail");
        assert!(error.contains("outside the document"), "{error}");
        let error = apply_text_edits("a\nb", &[edit((2, 0), (2, 0), "x")])
            .expect_err("an edit starting one line past the end must fail");
        assert!(error.contains("outside the document"), "{error}");
        let error = apply_text_edits("a\nb", &[edit((1, 0), (0, 0), "x")])
            .expect_err("reversed edit must fail");
        assert!(error.contains("ends before it starts"), "{error}");
        let error = apply_text_edits("abcdef", &[edit((0, 4), (0, 1), "x")])
            .expect_err("same-line reversed edit must fail");
        assert!(error.contains("ends before it starts"), "{error}");
        assert!(apply_text_edits("", &[]).expect("no edits").is_empty());
    }

    #[test]
    fn overlapping_edits_are_rejected_and_touching_ones_apply() {
        let error = apply_text_edits(
            "abcdef",
            &[edit((0, 1), (0, 4), "x"), edit((0, 2), (0, 5), "y")],
        )
        .expect_err("overlapping edits must fail");
        assert!(error.contains("overlap"), "{error}");
        let error = apply_text_edits(
            "a\nb",
            &[edit((0, 0), (u32::MAX, 0), "x"), edit((1, 0), (1, 1), "y")],
        )
        .expect_err("an edit inside a whole-document replacement overlaps it");
        assert!(error.contains("overlap"), "{error}");
        assert_eq!(
            apply_text_edits(
                "abcdef",
                &[edit((0, 0), (0, 2), "x"), edit((0, 2), (0, 4), "y")]
            )
            .expect("touching edits"),
            "xyef"
        );
        assert_eq!(
            apply_text_edits(
                "abcdef",
                &[edit((0, 2), (0, 2), "i"), edit((0, 2), (0, 4), "r")]
            )
            .expect("an insert at the start of a replaced range"),
            "abiref"
        );
    }

    #[test]
    fn a_file_with_a_same_line_reversed_edit_is_left_unchanged() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "abcdef\n").expect("write");
        let edit_value = json!({
            "documentChanges": [text_document_change(&path, (0, 4), (0, 1), "x")],
        });
        let result = apply_workspace_edit(&edit_value, &[dir.path().to_path_buf()]);
        assert!(!result.success, "{result:?}");
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert_eq!(result.total_edits, 0, "{result:?}");
        assert!(
            result.errors[0].contains("ends before it starts"),
            "{result:?}"
        );
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "abcdef\n");
    }

    #[test]
    fn a_bad_range_in_one_changes_file_leaves_every_file_unchanged() {
        let dir = tempfile::tempdir().expect("tempdir");
        let good = dir.path().join("a.txt");
        let bad = dir.path().join("b.txt");
        std::fs::write(&good, "keep me").expect("write good");
        std::fs::write(&bad, "keep too").expect("write bad");
        let edit_value = json!({
            "changes": {
                path_to_uri(&good): [change_json((0, 0), (0, 4), "new")],
                path_to_uri(&bad): [
                    change_json((0, 0), (0, 4), "x"),
                    change_json((0, 2), (0, 6), "y"),
                ],
            }
        });
        let result = apply_workspace_edit(&edit_value, &[dir.path().to_path_buf()]);
        assert!(!result.success);
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert_eq!(result.total_edits, 0, "{result:?}");
        assert_eq!(result.errors.len(), 1, "{result:?}");
        assert!(result.errors[0].contains("overlap"), "{result:?}");
        assert_eq!(std::fs::read_to_string(&good).expect("good"), "keep me");
        assert_eq!(std::fs::read_to_string(&bad).expect("bad"), "keep too");
    }

    #[test]
    fn a_file_with_an_edit_starting_past_its_end_is_left_unchanged() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "keep me").expect("write");
        let edit_value = json!({
            "changes": {
                path_to_uri(&path): [
                    change_json((0, 0), (0, 4), "new"),
                    change_json((9, 0), (9, 0), "padded"),
                ],
            }
        });
        let result = apply_workspace_edit(&edit_value, &[]);
        assert!(!result.success);
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert!(
            result.errors[0].contains("outside the document"),
            "{result:?}"
        );
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "keep me");
    }

    #[test]
    fn a_replacement_ending_past_the_end_of_a_file_replaces_it_whole() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "old\nlines\n").expect("write");
        let edit_value = json!({
            "changes": {path_to_uri(&path): [change_json((0, 0), (9, 0), "new\n")]},
        });
        let result = apply_workspace_edit(&edit_value, &[]);
        assert!(result.success, "{result:?}");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "new\n");
    }

    #[test]
    fn workspace_edit_changes_and_document_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        std::fs::write(&a, "old here").expect("write a");
        std::fs::write(&b, "old there").expect("write b");
        let moved = dir.path().join("c.txt");
        let edit_value = json!({
            "changes": {path_to_uri(&a): [change_json((0, 0), (0, 3), "new")]},
            "documentChanges": [
                text_document_change(&b, (0, 0), (0, 3), "new"),
                {"kind": "rename", "oldUri": path_to_uri(&b), "newUri": path_to_uri(&moved)},
                {"kind": "delete", "uri": path_to_uri(&dir.path().join("missing"))}
            ]
        });
        let result = apply_workspace_edit(&edit_value, &[]);
        assert!(!result.success);
        assert_eq!(result.total_edits, 2);
        assert_eq!(result.files_modified.len(), 3);
        assert_eq!(result.errors.len(), 1);
        assert_eq!(std::fs::read_to_string(&a).expect("a"), "new here");
        assert_eq!(std::fs::read_to_string(&moved).expect("c"), "new there");
        assert!(!b.exists());
        assert_eq!(
            apply_workspace_edit(&Value::Null, &[]).errors,
            vec!["No edit provided"]
        );
    }

    #[test]
    fn rename_creates_missing_parent_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        let old = dir.path().join("old.txt");
        let new = dir.path().join("sub/dir/new.txt");
        std::fs::write(&old, "hello").expect("write old");
        let edit_value = json!({
            "documentChanges": [
                {"kind": "rename", "oldUri": path_to_uri(&old), "newUri": path_to_uri(&new)},
            ]
        });
        let result = apply_workspace_edit(&edit_value, &[]);
        assert!(result.success);
        assert!(new.exists());
        assert_eq!(std::fs::read_to_string(&new).expect("read new"), "hello");
        assert!(!old.exists());
    }

    #[test]
    fn paths_outside_the_authorized_roots_mutate_nothing() {
        let root = tempfile::tempdir().expect("root");
        let outside = tempfile::tempdir().expect("outside");
        let inside_file = root.path().join("in.txt");
        let outside_file = outside.path().join("out.txt");
        let created_outside = outside.path().join("created.txt");
        let renamed_outside = outside.path().join("renamed.txt");
        std::fs::write(&inside_file, "keep").expect("write in");
        std::fs::write(&outside_file, "keep").expect("write out");
        let roots = vec![root.path().to_path_buf()];

        let edit_value = json!({
            "changes": {
                path_to_uri(&inside_file): [change_json((0, 0), (0, 4), "x")],
                path_to_uri(&outside_file): [change_json((0, 0), (0, 4), "x")],
            }
        });
        let result = apply_workspace_edit(&edit_value, &roots);
        assert!(!result.success);
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert_eq!(result.errors.len(), 1, "{result:?}");
        assert!(
            result.errors[0].contains("outside the authorized workspace"),
            "{result:?}"
        );
        assert_eq!(std::fs::read_to_string(&inside_file).expect("in"), "keep");
        assert_eq!(std::fs::read_to_string(&outside_file).expect("out"), "keep");

        let structural = json!({
            "documentChanges": [
                {"kind": "create", "uri": path_to_uri(&created_outside)},
                {"kind": "rename", "oldUri": path_to_uri(&inside_file), "newUri": path_to_uri(&renamed_outside)},
                {"kind": "delete", "uri": path_to_uri(&outside_file)},
            ]
        });
        let result = apply_workspace_edit(&structural, &roots);
        assert!(!result.success);
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert!(!created_outside.exists());
        assert!(!renamed_outside.exists());
        assert!(outside_file.exists());
        assert!(inside_file.exists());
    }

    #[test]
    fn an_over_long_target_is_refused_before_any_traversal() {
        let root = tempfile::tempdir().expect("root");
        let roots = vec![root.path().to_path_buf()];
        // Longer than the bound while naming only absent components, so the walk that used to
        // descend one component per step would run to the path's full depth.
        let deep = root
            .path()
            .join("a/".repeat(MAX_TARGET_PATH_BYTES / 2))
            .join("f.txt");
        assert!(deep.as_os_str().len() > MAX_TARGET_PATH_BYTES);
        assert!(
            canonical_target(&deep).is_none(),
            "an over-long target fails closed"
        );
        assert!(!within_roots(&deep, &roots));
        let edit_value = json!({"documentChanges": [
            {"kind": "create", "uri": path_to_uri(&deep)},
        ]});
        let result = apply_workspace_edit(&edit_value, &roots);
        assert!(!result.success, "{result:?}");
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert!(
            result.errors[0].contains("outside the authorized workspace"),
            "{result:?}"
        );
        assert_eq!(
            std::fs::read_dir(root.path()).expect("read_dir").count(),
            0,
            "nothing may be created for a refused edit"
        );
    }

    #[test]
    fn a_name_the_filesystem_cannot_hold_is_not_treated_as_missing() {
        let root = tempfile::tempdir().expect("root");
        let roots = vec![root.path().to_path_buf()];
        let target = root.path().join("b".repeat(300));
        assert!(target.as_os_str().len() < MAX_TARGET_PATH_BYTES);
        // NAME_MAX is 255 on Linux, macOS and NTFS; only a filesystem that stores such a name
        // makes this scenario impossible, so it is the one case this test has to stand down.
        match std::fs::write(&target, "") {
            Ok(()) => {
                std::fs::remove_file(&target).expect("cleanup");
                return;
            }
            Err(error) => assert_ne!(
                error.kind(),
                std::io::ErrorKind::NotFound,
                "the name is invalid here, not absent: {error}"
            ),
        }
        // Reporting this as merely absent would let the edit resolve inside the root and create it.
        assert!(
            canonical_target(&target).is_none(),
            "a metadata error other than NotFound fails closed"
        );
        assert!(!within_roots(&target, &roots));
        let edit_value = json!({"documentChanges": [
            {"kind": "create", "uri": path_to_uri(&target)},
        ]});
        let result = apply_workspace_edit(&edit_value, &roots);
        assert!(!result.success, "{result:?}");
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert_eq!(std::fs::read_dir(root.path()).expect("read_dir").count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_symlink_cannot_smuggle_an_edit_outside_the_roots() {
        let root = tempfile::tempdir().expect("root");
        let outside = tempfile::tempdir().expect("outside");
        let real = outside.path().join("real.txt");
        std::fs::write(&real, "secret").expect("write real");
        let link = root.path().join("link.txt");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let edit_value = json!({
            "changes": {
                path_to_uri(&link): [change_json((0, 0), (0, 6), "x")],
            }
        });
        let result = apply_workspace_edit(&edit_value, &[root.path().to_path_buf()]);
        assert!(!result.success);
        assert_eq!(result.errors.len(), 1, "{result:?}");
        assert_eq!(std::fs::read_to_string(&real).expect("real"), "secret");
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_cannot_create_a_file_outside_the_roots() {
        let root = tempfile::tempdir().expect("root");
        let outside = tempfile::tempdir().expect("outside");
        let absent = outside.path().join("absent.txt");
        let link = root.path().join("link.txt");
        std::os::unix::fs::symlink(&absent, &link).expect("symlink");
        let edit_value = json!({
            "changes": {
                path_to_uri(&link): [change_json((0, 0), (0, 0), "planted")],
            },
            "documentChanges": [
                {"kind": "create", "uri": path_to_uri(&link)},
            ]
        });
        let result = apply_workspace_edit(&edit_value, &[root.path().to_path_buf()]);
        assert!(!result.success);
        assert!(!absent.exists(), "nothing may be created outside the root");
    }

    #[test]
    fn create_refuses_to_overwrite_an_existing_file_unless_asked() {
        let root = tempfile::tempdir().expect("root");
        let existing = root.path().join("exists.txt");
        std::fs::write(&existing, "keep").expect("write");
        let roots = vec![root.path().to_path_buf()];

        let plain = json!({"documentChanges": [{"kind": "create", "uri": path_to_uri(&existing)}]});
        let result = apply_workspace_edit(&plain, &roots);
        assert!(!result.success);
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert!(result.errors[0].contains("already exists"), "{result:?}");
        assert_eq!(std::fs::read_to_string(&existing).expect("read"), "keep");

        let ignored = json!({"documentChanges": [
            {"kind": "create", "uri": path_to_uri(&existing), "options": {"ignoreIfExists": true}},
        ]});
        let result = apply_workspace_edit(&ignored, &roots);
        assert!(result.success, "{result:?}");
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert_eq!(std::fs::read_to_string(&existing).expect("read"), "keep");

        let overwritten = json!({"documentChanges": [
            {"kind": "create", "uri": path_to_uri(&existing), "options": {"overwrite": true}},
        ]});
        let result = apply_workspace_edit(&overwritten, &roots);
        assert!(result.success, "{result:?}");
        assert_eq!(std::fs::read_to_string(&existing).expect("read"), "");
    }

    #[test]
    fn rename_refuses_to_overwrite_an_existing_file_unless_asked() {
        let root = tempfile::tempdir().expect("root");
        let old = root.path().join("old.txt");
        let new = root.path().join("new.txt");
        std::fs::write(&old, "moved").expect("write old");
        std::fs::write(&new, "keep").expect("write new");
        let roots = vec![root.path().to_path_buf()];

        let plain = json!({"documentChanges": [
            {"kind": "rename", "oldUri": path_to_uri(&old), "newUri": path_to_uri(&new)},
        ]});
        let result = apply_workspace_edit(&plain, &roots);
        assert!(!result.success);
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert!(result.errors[0].contains("already exists"), "{result:?}");
        assert_eq!(std::fs::read_to_string(&old).expect("old"), "moved");
        assert_eq!(std::fs::read_to_string(&new).expect("new"), "keep");

        let ignored = json!({"documentChanges": [
            {"kind": "rename", "oldUri": path_to_uri(&old), "newUri": path_to_uri(&new), "options": {"ignoreIfExists": true}},
        ]});
        let result = apply_workspace_edit(&ignored, &roots);
        assert!(result.success, "{result:?}");
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert!(old.exists(), "a skipped rename leaves the source alone");
        assert_eq!(std::fs::read_to_string(&new).expect("new"), "keep");

        let overwritten = json!({"documentChanges": [
            {"kind": "rename", "oldUri": path_to_uri(&old), "newUri": path_to_uri(&new), "options": {"overwrite": true}},
        ]});
        let result = apply_workspace_edit(&overwritten, &roots);
        assert!(result.success, "{result:?}");
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(&new).expect("new"), "moved");
    }

    #[cfg(unix)]
    #[test]
    fn renaming_a_relative_symlink_that_would_escape_is_rejected() {
        let sandbox = tempfile::tempdir().expect("sandbox");
        let root = sandbox.path().join("work");
        let deep = root.join("deep");
        std::fs::create_dir_all(&deep).expect("mkdir");
        let link = deep.join("esc");
        // `deep/esc` points at `work/escaped.txt`; the same relative target after a move to
        // `work/esc` would point at `<sandbox>/escaped.txt`, outside the root.
        std::os::unix::fs::symlink("../escaped.txt", &link).expect("symlink");
        let moved = root.join("esc");
        let roots = vec![root.clone()];
        assert!(
            within_roots(&link, &roots),
            "the link starts inside the root"
        );
        assert!(
            !rename_stays_inside(&link, &moved, &roots),
            "the moved link would escape"
        );
        let edit_value = json!({
            "documentChanges": [
                {"kind": "rename", "oldUri": path_to_uri(&link), "newUri": path_to_uri(&moved)},
                text_document_change(&moved, (0, 0), (0, 0), "planted"),
            ]
        });
        let result = apply_workspace_edit(&edit_value, &roots);
        assert!(!result.success);
        assert!(
            result
                .errors
                .iter()
                .any(|error| error.contains("outside the authorized workspace")),
            "{result:?}"
        );
        assert!(
            std::fs::symlink_metadata(&link).is_ok(),
            "the link must not be moved"
        );
        assert!(std::fs::symlink_metadata(&moved).is_err());
        assert!(
            !sandbox.path().join("escaped.txt").exists(),
            "nothing may be written where the moved link would point"
        );
    }

    #[cfg(unix)]
    #[test]
    fn renaming_a_relative_symlink_that_stays_inside_can_be_used_afterwards() {
        let root = tempfile::tempdir().expect("root");
        let from = root.path().join("a/sub");
        let to = root.path().join("b/sub");
        std::fs::create_dir_all(&from).expect("mkdir a");
        std::fs::create_dir_all(&to).expect("mkdir b");
        std::fs::write(root.path().join("a/shared.txt"), "a-side").expect("write a");
        let target = root.path().join("b/shared.txt");
        std::fs::write(&target, "hello").expect("write b");
        let link = from.join("keep");
        std::os::unix::fs::symlink("../shared.txt", &link).expect("symlink");
        let moved = to.join("keep");
        let roots = vec![root.path().to_path_buf()];
        assert!(within_roots(&link, &roots));
        assert!(rename_stays_inside(&link, &moved, &roots));
        let edit_value = json!({
            "documentChanges": [
                {"kind": "rename", "oldUri": path_to_uri(&link), "newUri": path_to_uri(&moved)},
                text_document_change(&moved, (0, 0), (0, 5), "world"),
            ]
        });
        let result = apply_workspace_edit(&edit_value, &roots);
        assert!(result.success, "{result:?}");
        assert!(
            std::fs::symlink_metadata(&moved)
                .expect("moved")
                .is_symlink()
        );
        assert!(!link.exists());
        assert_eq!(std::fs::read_to_string(&target).expect("target"), "world");
        assert_eq!(
            std::fs::read_to_string(root.path().join("a/shared.txt")).expect("a"),
            "a-side"
        );
    }

    /// `<sandbox>/work` is the authorized root; `<sandbox>` itself is not.
    #[cfg(unix)]
    fn sandbox_with_root() -> (tempfile::TempDir, PathBuf) {
        let sandbox = tempfile::tempdir().expect("sandbox");
        let root = sandbox.path().join("work");
        std::fs::create_dir_all(&root).expect("root");
        (sandbox, root)
    }

    #[cfg(unix)]
    #[test]
    fn a_moved_symlink_must_land_inside_the_roots_whatever_it_points_at() {
        let (sandbox, root) = sandbox_with_root();
        let elsewhere = sandbox.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("elsewhere");
        let target = root.join("target.txt");
        std::fs::write(&target, "t").expect("target");
        let absolute = root.join("absolute");
        std::os::unix::fs::symlink(&target, &absolute).expect("absolute link");
        // Read from `work/` or from `elsewhere/`, this reaches `work/target.txt`.
        let relative = root.join("relative");
        std::os::unix::fs::symlink("../work/target.txt", &relative).expect("relative link");
        let roots = vec![root.clone()];
        for link in [&absolute, &relative] {
            assert!(
                !rename_stays_inside(link, &elsewhere.join("moved"), &roots),
                "{} must not leave the roots although its target stays inside",
                link.display()
            );
            assert!(
                rename_stays_inside(link, &root.join("moved"), &roots),
                "{} may move within the roots",
                link.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn moving_a_directory_must_not_redirect_its_relative_symlinks_outside_the_roots() {
        let (sandbox, root) = sandbox_with_root();
        // `work/x` is inside the roots, `<sandbox>/x` is not.
        std::fs::create_dir_all(root.join("x")).expect("inside x");
        std::fs::create_dir_all(sandbox.path().join("x")).expect("outside x");
        let top = root.join("deep/sub");
        std::fs::create_dir_all(&top).expect("top tree");
        std::os::unix::fs::symlink("../../x", top.join("esc")).expect("top link");
        let nested = root.join("deep2/sub");
        std::fs::create_dir_all(nested.join("inner")).expect("nested tree");
        std::os::unix::fs::symlink("../../../x", nested.join("inner/esc")).expect("nested link");
        let roots = vec![root.clone()];
        for (tree, moved_up, renamed) in [
            (&top, root.join("sub"), root.join("deep/renamed")),
            (&nested, root.join("sub2"), root.join("deep2/renamed")),
        ] {
            // One level up the link climbs past `work/` and reaches `<sandbox>/x`.
            assert!(!rename_stays_inside(tree, &moved_up, &roots));
            // Renamed in place it keeps reaching `work/x`.
            assert!(rename_stays_inside(tree, &renamed, &roots));
            let edit_value = json!({"documentChanges": [
                {"kind": "rename", "oldUri": path_to_uri(tree), "newUri": path_to_uri(&moved_up)},
            ]});
            let result = apply_workspace_edit(&edit_value, &roots);
            assert!(!result.success, "{result:?}");
            assert!(
                result
                    .errors
                    .iter()
                    .any(|error| error.contains("outside the authorized workspace")),
                "{result:?}"
            );
            assert!(
                tree.is_dir(),
                "a refused move leaves the directory where it is"
            );
            assert!(!moved_up.exists());
        }
    }

    #[test]
    fn the_scan_of_a_moved_directory_is_bounded_by_depth_and_entry_count() {
        let sandbox = tempfile::tempdir().expect("sandbox");
        let tree = sandbox.path().join("tree");
        std::fs::create_dir_all(tree.join("a/b")).expect("tree");
        for file in ["f1", "a/f2", "a/b/f3"] {
            std::fs::write(tree.join(file), "").expect("file");
        }
        let moved = sandbox.path().join("moved");
        let roots = vec![sandbox.path().to_path_buf()];
        // Five entries (f1, a, a/f2, a/b, a/b/f3) and two directory levels below the top one.
        assert!(moved_links_stay_inside(&tree, &moved, &roots, 2, 5));
        assert!(
            !moved_links_stay_inside(&tree, &moved, &roots, 1, 5),
            "deeper than the limit"
        );
        assert!(
            !moved_links_stay_inside(&tree, &moved, &roots, 2, 4),
            "more entries than the limit"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_multi_step_edit_leaves_the_disk_as_it_was() {
        let (sandbox, root) = sandbox_with_root();
        std::fs::create_dir_all(root.join("x")).expect("inside x");
        let outside_x = sandbox.path().join("x");
        std::fs::create_dir_all(&outside_x).expect("outside x");
        let sub = root.join("deep/sub");
        std::fs::create_dir_all(&sub).expect("sub");
        // `esc` reaches `work/x` now and `<sandbox>/x` once `sub` has moved up a level.
        std::os::unix::fs::symlink("../../x", sub.join("esc")).expect("esc");
        let target = root.join("target.txt");
        std::fs::write(&target, "t").expect("target");
        let absolute = root.join("absolute");
        std::os::unix::fs::symlink(&target, &absolute).expect("absolute link");
        let note = root.join("note.txt");
        std::fs::write(&note, "keep").expect("note");
        // Before the directory moves `sub/esc/landed` does not exist and reads as inside the roots.
        let landing = root.join("sub/esc/landed");
        let edit_value = json!({"documentChanges": [
            text_document_change(&note, (0, 0), (0, 4), "lost"),
            {"kind": "rename", "oldUri": path_to_uri(&sub), "newUri": path_to_uri(&root.join("sub"))},
            {"kind": "rename", "oldUri": path_to_uri(&absolute), "newUri": path_to_uri(&landing)},
        ]});
        let result = apply_workspace_edit(&edit_value, &[root.clone()]);
        assert!(!result.success, "{result:?}");
        assert!(result.files_modified.is_empty(), "{result:?}");
        assert!(
            result
                .errors
                .iter()
                .any(|error| error.contains("outside the authorized workspace")),
            "{result:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&note).expect("note"),
            "keep",
            "no step may run when a later one is refused"
        );
        assert!(
            std::fs::symlink_metadata(sub.join("esc")).is_ok(),
            "the directory must not move"
        );
        assert!(!root.join("sub").exists());
        assert!(std::fs::symlink_metadata(&absolute).is_ok());
        assert!(
            !outside_x.join("landed").exists(),
            "nothing may land outside the roots"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_whose_relative_symlinks_stay_inside_can_move_into_a_new_directory() {
        let (_sandbox, root) = sandbox_with_root();
        let pkg = root.join("a/pkg");
        std::fs::create_dir_all(&pkg).expect("pkg");
        std::fs::write(pkg.join("lib.txt"), "old").expect("lib");
        // One link stays inside the directory, the other is read one level above it.
        std::os::unix::fs::symlink("lib.txt", pkg.join("inner")).expect("inner link");
        std::os::unix::fs::symlink("../shared.txt", pkg.join("outer")).expect("outer link");
        let moved = root.join("b/pkg");
        let edit_value = json!({"documentChanges": [
            {"kind": "rename", "oldUri": path_to_uri(&pkg), "newUri": path_to_uri(&moved)},
            text_document_change(&moved.join("lib.txt"), (0, 0), (0, 3), "new"),
        ]});
        let result = apply_workspace_edit(&edit_value, &[root.clone()]);
        assert!(result.success, "{result:?}");
        assert!(!pkg.exists());
        assert_eq!(
            std::fs::read_to_string(moved.join("lib.txt")).expect("lib"),
            "new"
        );
        assert_eq!(
            std::fs::read_link(moved.join("outer")).expect("outer"),
            PathBuf::from("../shared.txt")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_relative_symlink_can_move_into_a_directory_the_rename_will_create() {
        let (_sandbox, root) = sandbox_with_root();
        std::fs::create_dir_all(root.join("a")).expect("a");
        let link = root.join("a/link");
        std::os::unix::fs::symlink("../shared.txt", &link).expect("link");
        let moved = root.join("b/c/link");
        let roots = vec![root.clone()];
        // Read from the not yet existing `work/b/c`, `../shared.txt` is `work/b/shared.txt`.
        assert!(rename_stays_inside(&link, &moved, &roots));
        let edit_value = json!({"documentChanges": [
            {"kind": "rename", "oldUri": path_to_uri(&link), "newUri": path_to_uri(&moved)},
        ]});
        let result = apply_workspace_edit(&edit_value, &roots);
        assert!(result.success, "{result:?}");
        assert!(
            std::fs::symlink_metadata(&moved)
                .expect("moved")
                .is_symlink()
        );
        assert!(std::fs::symlink_metadata(&link).is_err());
    }

    #[test]
    fn a_document_change_without_its_uri_rejects_the_whole_edit_before_anything_runs() {
        let dir = tempfile::tempdir().expect("dir");
        let note = dir.path().join("note.txt");
        std::fs::write(&note, "keep").expect("note");
        let other = path_to_uri(&dir.path().join("other.txt"));
        let malformed = [
            json!({"kind": "create"}),
            json!({"kind": "create", "uri": 7}),
            json!({"kind": "delete"}),
            json!({"kind": "rename", "newUri": other}),
            json!({"kind": "rename", "oldUri": other}),
            json!({"textDocument": {"version": 1}, "edits": []}),
        ];
        for roots in [Vec::new(), vec![dir.path().to_path_buf()]] {
            for entry in &malformed {
                let edit_value = json!({"documentChanges": [
                    text_document_change(&note, (0, 0), (0, 4), "lost"),
                    entry,
                ]});
                let result = apply_workspace_edit(&edit_value, &roots);
                assert!(!result.success, "{entry}: {result:?}");
                assert!(result.files_modified.is_empty(), "{entry}: {result:?}");
                assert_eq!(result.errors.len(), 1, "{entry}: {result:?}");
                assert!(
                    result.errors[0].contains("documentChanges[1]"),
                    "{entry}: {result:?}"
                );
                assert_eq!(
                    std::fs::read_to_string(&note).expect("note"),
                    "keep",
                    "{entry}"
                );
            }
        }
    }
}
