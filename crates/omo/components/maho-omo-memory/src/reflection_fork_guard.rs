//! Execution-stage fence for a fork-mode reflection child.
//!
//! A fork reflection (`-p --fork <parent>`) must keep the parent's system prompt, tool list and
//! cwd byte-for-byte so the provider cache hits, which means it inherits every parent tool and runs
//! in the parent's working tree. Nothing in the spawn can narrow that without breaking the prefix,
//! and the OS path sandbox that contains a quick reflection is off (or unavailable) on many hosts.
//! The child therefore enforces its limits when a tool call executes: the parent's own task
//! (commit, rebase, push, `gh pr create`) was continued from the forked context by reflection runs
//! 90 and 92 on a host with `reflection.sandbox = "off"`.
//!
//! The fence is armed by [`REFLECTION_FORK_ROOT_ENV`] (set to the reflection worktree by the fork
//! spawn) together with the reflection sentinel. It refuses effect and spawner tools, MCP tools
//! outside the read-only allowlist, `edit`/`write` outside the worktree, and shell commands that run
//! `gh`, a `gh-*` helper, or a git subcommand other than reads, `add` and `commit` aimed at the
//! worktree. Commands issued by an `eval` cell reach it as nested `bash` calls, so they are read the
//! same way. Like the memory guard it is a soft boundary: shell text is read, not sandboxed.
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

/// Set by the fork spawn to the reflection worktree; with the reflection sentinel it arms the fence.
pub const REFLECTION_FORK_ROOT_ENV: &str = "MAHO_MEMORY_REFLECTION_FORK";
/// Typed code every refusal carries.
pub const REFLECTION_FORK_DENIED_CODE: &str = "reflection_fork_denied";
const REFLECTION_SENTINEL_ENV: &str = "SENPI_MEMORY_REFLECTION";
/// Tools that write or act outside the memory worktree, or that spawn a child which would rebuild
/// its own unguarded builtins.
const EFFECT_TOOLS: &[&str] = &[
    "apply_patch",
    "lsp_rename",
    "lsp_format",
    "ast_grep_replace",
    "generate_image",
    "computer",
    "task",
    "dag",
    "workflow",
    "workpool",
];
const EFFECT_TOOL_PREFIXES: &[&str] = &["task_", "team_"];
const SHELL_TOOLS: &[&str] = &["bash", "powershell", "monitor", "bash_input"];
/// Calls that start a process without going through the `bash` tool the fence can read.
const SPAWN_MARKERS: &[&str] = &["Bun.$", "Bun.spawn", "child_process"];
/// Words that only prefix the command they run.
const WRAPPERS: &[&str] = &[
    "{", "}", "!", "if", "then", "else", "elif", "do", "while", "until", "time", "env", "command",
    "exec", "nohup", "sudo", "builtin",
];
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash"];
/// Git subcommands that only read.
const GIT_READ_ONLY: &[&str] = &[
    "status",
    "diff",
    "log",
    "show",
    "rev-parse",
    "rev-list",
    "ls-files",
    "ls-tree",
    "cat-file",
    "check-ignore",
    "blame",
    "grep",
    "shortlog",
    "describe",
    "diff-tree",
    "show-ref",
    "name-rev",
    "merge-base",
    "for-each-ref",
    "version",
    "help",
];
/// How deep `sh -c` / `eval` text is unwrapped.
const MAX_SHELL_DEPTH: usize = 3;

/// The reflection worktree when this process is a fork-mode reflection child.
pub fn fork_root(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if env.get(REFLECTION_SENTINEL_ENV).map(String::as_str) != Some("1") {
        return None;
    }
    let root = PathBuf::from(env.get(REFLECTION_FORK_ROOT_ENV)?);
    root.is_absolute().then_some(root)
}

fn normalize(name: &str) -> String {
    name.trim().to_lowercase().replace('-', "_")
}

fn denied(root: &Path, what: &str) -> String {
    format!(
        "{REFLECTION_FORK_DENIED_CODE}: {what} refused; this is a fork-mode memory reflection child that inherits the parent's tools but may only edit files and run git add/commit inside {}",
        root.display()
    )
}

/// The refusal for one tool call of a fork reflection child, `None` when it may proceed.
pub fn reflection_fork_block(root: &Path, tool_name: &str, input: &Value) -> Option<String> {
    let name = normalize(tool_name);
    if EFFECT_TOOLS.contains(&name.as_str())
        || EFFECT_TOOL_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
    {
        return Some(denied(
            root,
            &format!("{tool_name} (an effect tool outside the memory worktree)"),
        ));
    }
    if name.starts_with("mcp_")
        && !crate::write_policy::mcp_call_allowed(
            &crate::write_policy::MEMORY_WRITE_DENY_READ_ONLY_MCP_TOOLS,
            tool_name.trim(),
            input,
        )
    {
        return Some(denied(
            root,
            &format!("{tool_name} (MCP tool outside the read-only allowlist)"),
        ));
    }
    match name.as_str() {
        "edit" | "write" => {
            let path = input.get("path").and_then(Value::as_str)?;
            (!path_confined(root, path)).then(|| denied(root, &format!("{tool_name} on {path}")))
        }
        "eval" => {
            let code = input.get("code").and_then(Value::as_str)?;
            SPAWN_MARKERS
                .iter()
                .any(|marker| code.contains(marker))
                .then(|| {
                    denied(
                        root,
                        "eval code that starts a process directly (run commands through tool.bash so the fence can read them)",
                    )
                })
        }
        _ if SHELL_TOOLS.contains(&name.as_str()) || name.ends_with("_bash") => {
            let text = input
                .get("command")
                .or_else(|| input.get("input"))
                .and_then(Value::as_str)?;
            shell_block(root, text, 0).map(|what| denied(root, &what))
        }
        _ => None,
    }
}

/// Lexically normalizes `path`, then resolves symlinks through its deepest existing ancestor.
fn canonical_lenient(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normal.pop();
            }
            Component::CurDir => {}
            other => normal.push(other.as_os_str()),
        }
    }
    let mut tail: Vec<&OsStr> = Vec::new();
    let mut base = normal.as_path();
    loop {
        if let Ok(real) = base.canonicalize() {
            return tail.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name);
                base = parent;
            }
            _ => return normal.clone(),
        }
    }
}

/// `raw` (relative to the process cwd) resolves inside `root`, and not into its git admin entry.
fn path_confined(root: &Path, raw: &str) -> bool {
    if raw.starts_with('~') {
        return false;
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let resolved = canonical_lenient(&cwd.join(raw));
    let root = canonical_lenient(root);
    match resolved.strip_prefix(&root) {
        Ok(rest) => rest.components().next() != Some(Component::Normal(OsStr::new(".git"))),
        Err(_) => false,
    }
}

fn basename(word: &str) -> &str {
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}

fn shell_block(root: &Path, command: &str, depth: usize) -> Option<String> {
    shell_segments(command)
        .iter()
        .find_map(|words| segment_block(root, command, words, depth))
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn segment_block(root: &Path, full: &str, words: &[String], depth: usize) -> Option<String> {
    let mut rest = words;
    let mut after_wrapper = false;
    while let Some(first) = rest.first() {
        let wrapper = WRAPPERS.contains(&first.as_str());
        if !(wrapper || is_assignment(first) || (after_wrapper && first.starts_with('-'))) {
            break;
        }
        after_wrapper = wrapper || (after_wrapper && first.starts_with('-'));
        rest = &rest[1..];
    }
    let program_word = rest.first()?;
    let args = &rest[1..];
    let program = basename(program_word)
        .trim_end_matches(".exe")
        .to_lowercase();
    if program == "gh" || program.starts_with("gh-") {
        return Some(format!(
            "{program} (the GitHub CLI and its helpers publish outside the memory worktree)"
        ));
    }
    if SHELLS.contains(&program.as_str()) || program == "eval" {
        if let Some(helper) = args
            .iter()
            .map(|arg| basename(arg))
            .find(|name| name.starts_with("gh-"))
        {
            return Some(format!(
                "{helper} (a gh helper publishes outside the memory worktree)"
            ));
        }
        if depth >= MAX_SHELL_DEPTH {
            return None;
        }
        if program == "eval" {
            return shell_block(root, &args.join(" "), depth + 1);
        }
        let at = args
            .iter()
            .position(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains('c'))?;
        return shell_block(root, args.get(at + 1)?, depth + 1);
    }
    if program == "git" {
        return git_block(root, full, args);
    }
    None
}

fn git_block(root: &Path, full: &str, args: &[String]) -> Option<String> {
    let mut dir: Option<&str> = None;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        match arg.as_str() {
            "-C" => {
                dir = args.get(index + 1).map(String::as_str);
                index += 2;
            }
            "-c" => index += 2,
            flag if flag.starts_with("--git-dir") || flag.starts_with("--work-tree") => {
                return Some(format!(
                    "git {flag} (redirects git away from the memory worktree)"
                ));
            }
            flag if flag.starts_with('-') => index += 1,
            _ => break,
        }
    }
    let subcommand = args.get(index)?.as_str();
    if GIT_READ_ONLY.contains(&subcommand) {
        return None;
    }
    if subcommand != "add" && subcommand != "commit" {
        return Some(format!(
            "git {subcommand} (only reads, add and commit are allowed)"
        ));
    }
    let root_text = root.to_string_lossy();
    let anchored = match dir {
        Some(dir) => dir.contains("MEMORY_DIR") || path_confined(root, dir),
        None => full.contains(&*root_text) || full.contains("MEMORY_DIR"),
    };
    (!anchored).then(|| {
        format!(
            "git {subcommand} outside the memory worktree (run it as `git -C {root_text} {subcommand} ...`)"
        )
    })
}

fn end_word(words: &mut Vec<String>, word: &mut String, in_word: &mut bool) {
    if *in_word {
        words.push(std::mem::take(word));
        *in_word = false;
    }
}

fn end_segment(segments: &mut Vec<Vec<String>>, words: &mut Vec<String>) {
    if !words.is_empty() {
        segments.push(std::mem::take(words));
    }
}

/// Splits shell text into simple commands of words. Quotes group words, `;` `|` `&` parentheses and
/// backticks end a command, `#` comments and here-document bodies are dropped.
fn shell_segments(command: &str) -> Vec<Vec<String>> {
    let chars: Vec<char> = command.chars().collect();
    let mut segments: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut heredocs: Vec<String> = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        index += 1;
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    word.push(c);
                }
                continue;
            }
            Some(open) => {
                if c == open {
                    quote = None;
                } else if c == '\\' && index < chars.len() {
                    word.push(chars[index]);
                    index += 1;
                } else {
                    word.push(c);
                }
                continue;
            }
            None => {}
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                in_word = true;
            }
            '\\' => {
                if index < chars.len() {
                    let next = chars[index];
                    index += 1;
                    if next != '\n' {
                        word.push(next);
                        in_word = true;
                    }
                }
            }
            '\n' => {
                end_word(&mut words, &mut word, &mut in_word);
                end_segment(&mut segments, &mut words);
                for delimiter in std::mem::take(&mut heredocs) {
                    while index < chars.len() {
                        let line_end = chars[index..]
                            .iter()
                            .position(|ch| *ch == '\n')
                            .map_or(chars.len(), |offset| index + offset);
                        let line: String = chars[index..line_end].iter().collect();
                        index = (line_end + 1).min(chars.len());
                        if line.trim() == delimiter {
                            break;
                        }
                    }
                }
            }
            ';' | '|' | '&' | '(' | ')' | '`' => {
                end_word(&mut words, &mut word, &mut in_word);
                end_segment(&mut segments, &mut words);
            }
            '#' if !in_word => {
                while index < chars.len() && chars[index] != '\n' {
                    index += 1;
                }
            }
            '<' if chars.get(index) == Some(&'<') && chars.get(index + 1) != Some(&'<') => {
                index += 1;
                if chars.get(index) == Some(&'-') {
                    index += 1;
                }
                while chars.get(index).is_some_and(|ch| *ch == ' ' || *ch == '\t') {
                    index += 1;
                }
                let mut delimiter = String::new();
                while let Some(&ch) = chars.get(index) {
                    if ch.is_whitespace() || matches!(ch, ';' | '|' | '&' | '(' | ')' | '<' | '>') {
                        break;
                    }
                    index += 1;
                    if ch != '\'' && ch != '"' && ch != '\\' {
                        delimiter.push(ch);
                    }
                }
                if !delimiter.is_empty() {
                    heredocs.push(delimiter);
                }
                end_word(&mut words, &mut word, &mut in_word);
            }
            c if c.is_whitespace() => end_word(&mut words, &mut word, &mut in_word),
            c => {
                word.push(c);
                in_word = true;
            }
        }
    }
    end_word(&mut words, &mut word, &mut in_word);
    end_segment(&mut segments, &mut words);
    segments
}

/// Refuses the calls [`reflection_fork_block`] names before they execute.
pub fn register_reflection_fork_guard(api: &mut maho_ext_api::ExtensionApi, root: PathBuf) {
    api.on(
        maho_ext_api::EventKind::ToolCall,
        Arc::new(move |event, _context| {
            let reason = match event {
                maho_ext_api::ExtensionEvent::ToolCall(call) => {
                    reflection_fork_block(&root, &call.tool_name, &call.input)
                }
                _ => None,
            };
            Box::pin(async move {
                Ok(match reason {
                    Some(reason) => {
                        maho_ext_api::EventResult::ToolCall(maho_ext_api::ToolCallEventResult {
                            block: Some(true),
                            reason: Some(reason),
                            terminate: None,
                        })
                    }
                    None => maho_ext_api::EventResult::None,
                })
            })
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn root() -> &'static Path {
        Path::new("/work/memory/run-1")
    }

    fn blocked(tool: &str, input: Value) -> bool {
        reflection_fork_block(root(), tool, &input).is_some()
    }

    fn bash_blocked(command: &str) -> bool {
        blocked("bash", json!({ "command": command }))
    }

    #[test]
    fn fence_needs_the_reflection_sentinel_and_an_absolute_root() {
        let env = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        };
        let armed = env(&[
            ("SENPI_MEMORY_REFLECTION", "1"),
            (REFLECTION_FORK_ROOT_ENV, "/work/memory/run-1"),
        ]);
        assert_eq!(fork_root(&armed), Some(PathBuf::from("/work/memory/run-1")));
        assert_eq!(
            fork_root(&env(&[(REFLECTION_FORK_ROOT_ENV, "/work/memory/run-1")])),
            None
        );
        assert_eq!(fork_root(&env(&[("SENPI_MEMORY_REFLECTION", "1")])), None);
        assert_eq!(
            fork_root(&env(&[
                ("SENPI_MEMORY_REFLECTION", "1"),
                (REFLECTION_FORK_ROOT_ENV, "relative/run"),
            ])),
            None
        );
        assert_eq!(
            fork_root(&env(&[
                ("SENPI_MEMORY_REFLECTION", "true"),
                (REFLECTION_FORK_ROOT_ENV, "/work/memory/run-1"),
            ])),
            None
        );
    }

    #[test]
    fn commands_that_publish_the_parent_task_are_refused() {
        for command in [
            "git push -u origin task/omo101-memory-data",
            "git fetch -q origin main && git rebase origin/main",
            "git -C /work/repo commit -m x",
            "cd /work/repo && git commit -m x",
            "git add -A",
            "git commit --amend",
            "git checkout -b other",
            "git reset --hard origin/main",
            "git worktree add ../other",
            "git --git-dir=/work/repo/.git status",
            "GIT_MASTER=1 git push",
            "gh pr create -R jc01rho/mhc",
            "env GH_TOKEN=x gh pr list",
            "echo done | gh api user",
            "scripts/gh-verify.sh",
            "bash scripts/gh-verify.sh",
            "bash -c 'git push'",
            "sh -c \"gh pr merge 1\"",
            "eval \"gh pr merge 1\"",
        ] {
            assert!(bash_blocked(command), "{command}");
        }
    }

    #[test]
    fn nested_and_background_shell_tools_are_read_the_same_way() {
        assert!(blocked("bash_input", json!({ "input": "git push\n" })));
        assert!(blocked("powershell", json!({ "command": "gh pr list" })));
        assert!(blocked(
            "monitor",
            json!({ "command": "git rebase origin/main" })
        ));
        assert!(!blocked("bash_input", json!({ "input": "ls\n" })));
    }

    #[test]
    fn reflection_work_inside_the_worktree_is_allowed() {
        for command in [
            "cd /work/memory/run-1 && git add -A && git commit -m 'note'",
            "git -C /work/memory/run-1 commit -m x",
            "git -C \"$MEMORY_DIR\" commit -m x",
            "cd \"$MEMORY_DIR\" && git add notes/a.md",
            "git status --short",
            "git diff HEAD~1",
            "git log --oneline -3",
            "git -C /anywhere show HEAD",
            "ls /work/memory/run-1/notes && cat notes/a.md | head -5",
            "grep -rn gh notes",
            "cd /work/memory/run-1 && git commit -m \"fix: avoid git push; gh pr create\"",
            "cd /work/memory/run-1 && git commit -F - <<'EOF'\nfeat: x\ngit push is mentioned here\ngh pr create too\nEOF\ngit status",
            "# gh pr create\nls",
        ] {
            assert!(!bash_blocked(command), "{command}");
        }
    }

    #[test]
    fn here_document_bodies_do_not_hide_later_commands() {
        assert!(bash_blocked("cat <<EOF\nnote\nEOF\ngit push origin main"));
    }

    #[test]
    fn file_writes_outside_the_worktree_are_refused() {
        for path in [
            "/work/repo/src/lib.rs",
            "/work/memory/run-1/../repo/x",
            "/work/memory/run-1x/a.md",
            "/work/memory/run-1/.git",
            "/work/memory/run-1/.git/config",
            "~/notes.md",
        ] {
            assert!(blocked("edit", json!({ "path": path })), "edit {path}");
            assert!(blocked("write", json!({ "path": path })), "write {path}");
        }
        for path in [
            "/work/memory/run-1/notes/a.md",
            "/work/memory/run-1/system/persona.md",
        ] {
            assert!(!blocked("edit", json!({ "path": path })), "edit {path}");
            assert!(!blocked("write", json!({ "path": path })), "write {path}");
        }
        assert!(!blocked("read", json!({ "path": "/work/repo/src/lib.rs" })));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_worktree_does_not_confine_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let through_link = root.join("link").join("x.md");
        let inside = root.join("notes").join("x.md");
        assert!(reflection_fork_block(&root, "write", &json!({ "path": through_link })).is_some());
        assert!(reflection_fork_block(&root, "write", &json!({ "path": inside })).is_none());
    }

    #[test]
    fn effect_tools_spawners_and_direct_process_starts_are_refused() {
        for tool in [
            "apply_patch",
            "task",
            "task_send",
            "team_create",
            "dag",
            "workflow",
            "workpool",
            "generate_image",
            "computer",
            "lsp_rename",
            "ast_grep_replace",
            "mcp_filesystem_write_file",
        ] {
            assert!(blocked(tool, json!({})), "{tool}");
        }
        assert!(!blocked("mcp_context7_query-docs", json!({})));
        for code in [
            "await Bun.spawn(['git','push']).exited",
            "await Bun.$`git push`",
            "require('node:child_process').execSync('git push')",
        ] {
            assert!(blocked("eval", json!({ "code": code })), "{code}");
        }
        assert!(!blocked(
            "eval",
            json!({ "code": "await tool.bash({ command: 'git status' })" })
        ));
    }

    #[test]
    fn registering_the_fence_hooks_tool_calls() {
        let dir = tempfile::tempdir().unwrap();
        let mut api = maho_ext_api::ExtensionApi::new(
            maho_ext_api::LoadedExtension::new("memory", dir.path().into(), Default::default()),
            Default::default(),
            Default::default(),
            Default::default(),
        );
        register_reflection_fork_guard(&mut api, PathBuf::from("/work/memory/run-1"));
        assert!(
            api.registered
                .handlers
                .contains_key(&maho_ext_api::EventKind::ToolCall)
        );
    }
}
