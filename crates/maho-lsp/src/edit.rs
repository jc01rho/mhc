//! Applying a `WorkspaceEdit` to disk.
//!
//! A workspace edit comes from a language server, so it is untrusted input: text edits must land
//! inside the document they name, and every path a `changes`/`documentChanges` entry would touch
//! must resolve inside an authorized workspace root before anything on disk changes.
use crate::client::uri_to_path;
use crate::types::TextEdit;
use serde::Serialize;
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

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

/// Applies `edits` (positions in UTF-16 columns) to `content`, last edit first.
///
/// Rejects edits whose range does not exist in `content` instead of padding the
/// document, so one out-of-range position cannot allocate unbounded memory.
pub fn apply_text_edits(content: &str, edits: &[TextEdit]) -> Result<String, String> {
    let mut lines: Vec<String> = content.split('\n').map(str::to_owned).collect();
    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    sorted.sort_by(|a, b| {
        (b.range.start.line, b.range.start.character)
            .cmp(&(a.range.start.line, a.range.start.character))
    });
    for edit in sorted {
        let (start, end) = (&edit.range.start, &edit.range.end);
        // A reversed range on one line would splice the text between the two columns in twice.
        if (end.line, end.character) < (start.line, start.character) {
            return Err(format!(
                "edit range {}:{}..{}:{} ends before it starts",
                start.line, start.character, end.line, end.character
            ));
        }
        let (start_line, end_line) = (start.line as usize, end.line as usize);
        let out_of_range = |line: usize| {
            format!(
                "edit range line {line} is outside the document ({} lines)",
                lines.len()
            )
        };
        if start_line >= lines.len() {
            return Err(out_of_range(start_line));
        }
        if end_line >= lines.len() {
            return Err(out_of_range(end_line));
        }
        let first = lines[start_line].clone();
        let last = lines[end_line].clone();
        let prefix = &first[..utf16_byte_index(&first, edit.range.start.character)];
        let suffix = &last[utf16_byte_index(&last, edit.range.end.character)..];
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

fn apply_to_file(path: &Path, edits: &[TextEdit]) -> Result<usize, String> {
    let content = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let updated = apply_text_edits(&content, edits)?;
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
    canonical_target(&canonical_target(new.parent()?)?.join(link))
}

/// Whether a rename keeps every resolution inside `roots` (no roots = no restriction).
fn rename_stays_inside(old: &Path, new: &Path, roots: &[PathBuf]) -> bool {
    if roots.is_empty() {
        return true;
    }
    resolution_after_rename(old, new).is_some_and(|target| inside_any(&target, roots))
}

fn outside_workspace(path: &Path) -> String {
    format!("{}: outside the authorized workspace", path.display())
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
    for change in edit
        .get("documentChanges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let field = |key: &str| change.get(key).and_then(Value::as_str).map(uri_to_path);
        match change.get("kind").and_then(Value::as_str) {
            None => {
                let uri = change
                    .get("textDocument")
                    .and_then(|doc| doc.get("uri"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                touched.push(uri_to_path(uri));
            }
            Some("create") | Some("delete") => touched.extend(field("uri")),
            Some("rename") => {
                if let (Some(old), Some(new)) = (field("oldUri"), field("newUri")) {
                    touched.push(old.clone());
                    touched.push(new.clone());
                    renames.push((old, new));
                }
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
            outside.push(outside_workspace(new));
        }
    }
    outside.dedup();
    outside
}

/// Applies `changes` and `documentChanges` (text edits, create, rename, delete).
///
/// When `roots` is non-empty every touched path must resolve inside one of them, so a
/// server-supplied edit cannot reach outside the authorized workspace. Containment is checked for
/// the whole edit first (a rejected edit mutates nothing) and again immediately before each
/// mutation, because an earlier operation in the same edit can move a symlink that a later one
/// writes through.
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
    let outside = unauthorized(edit, roots);
    if !outside.is_empty() {
        result.success = false;
        result.errors = outside;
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
        for (uri, edits) in changes {
            let path = uri_to_path(uri);
            if refuse_outside(&path, &mut result) {
                continue;
            }
            let outcome = apply_to_file(&path, &parse_edits(Some(edits)));
            record(path, outcome, &mut result);
        }
    }
    for change in edit
        .get("documentChanges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let uri_of = |key: &str| {
            change
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        match change.get("kind").and_then(Value::as_str) {
            None => {
                let uri = change
                    .get("textDocument")
                    .and_then(|doc| doc.get("uri"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let path = uri_to_path(uri);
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
                if refuse_outside(&old, &mut result) {
                    continue;
                }
                if !rename_stays_inside(&old, &new, roots) {
                    result.success = false;
                    result.errors.push(outside_workspace(&new));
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
    fn out_of_range_edits_are_rejected_without_padding() {
        let error = apply_text_edits("a\nb", &[edit((0, 0), (u32::MAX, 0), "x")])
            .expect_err("out-of-range edit must fail");
        assert!(error.contains("outside the document"), "{error}");
        let error = apply_text_edits("a\nb", &[edit((7, 0), (7, 0), "x")])
            .expect_err("out-of-range edit must fail");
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
    fn a_file_with_an_out_of_range_edit_is_left_unchanged() {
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
}
