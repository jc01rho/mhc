//! Execution-stage fence for a fork-mode reflection child.
//!
//! A fork reflection (`-p --fork <parent>`) keeps the parent's system prompt, tool list and cwd
//! byte-for-byte so the provider cache hits, so it inherits every parent tool and runs in the
//! parent's working tree. The OS path sandbox that contains a quick reflection is off (or
//! unavailable) on many hosts, so the child enforces its limits when a tool call executes.
//!
//! The fence is armed by [`REFLECTION_FORK_ROOT_ENV`] (the reflection worktree, set by the fork
//! spawn) together with the reflection sentinel. It refuses effect and spawner tools, MCP tools
//! outside the read-only allowlist, `edit`/`write` outside the worktree, and shell commands that run
//! `gh`, a `gh-*` helper, or a git subcommand other than reads and `add`/`commit` aimed at the
//! worktree. Commands issued by an `eval` cell arrive as nested `bash` calls and are read the same
//! way. Like the memory guard it is a soft boundary: shell text is read, not sandboxed, and anything
//! it cannot read with confidence (deep nesting, unknown directories) is refused.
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
const SPAWN_MARKERS: &[&str] = &["Bun.$", "Bun.spawn", "child_process"];
const KEYWORDS: &[&str] = &[
    "{", "}", "!", "if", "then", "else", "elif", "do", "while", "until",
];
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash"];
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
const GIT_REDIRECT_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
];
const GIT_SAFE_CONFIG_KEYS: &[&str] = &["user.name", "user.email", "commit.gpgsign"];
const MAX_SHELL_DEPTH: usize = 3;
const UNKNOWN_DIR: &str = "?";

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
            let text = shell_input_text(input)?;
            shell_block(root, &text, 0).map(|what| denied(root, &what))
        }
        _ => None,
    }
}

/// Everything a shell tool call would feed a shell: the command, the typed input and key names.
fn shell_input_text(input: &Value) -> Option<String> {
    let mut parts: Vec<String> = ["command", "input"]
        .iter()
        .filter_map(|key| input.get(*key).and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    if let Some(keys) = input.get("keys").and_then(Value::as_array) {
        parts.extend(keys.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// Resolves `path` the way the OS does: components are walked in order, each existing prefix is
/// canonicalized (so a symlink is followed before a later `..` applies), the rest is kept lexical.
fn canonical_lenient(path: &Path) -> PathBuf {
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                current.pop();
            }
            Component::CurDir => {}
            Component::Normal(part) => {
                current.push(part);
                if let Ok(real) = current.canonicalize() {
                    current = real;
                }
            }
            other => current.push(other.as_os_str()),
        }
    }
    current
}

fn is_git_admin(part: &OsStr) -> bool {
    part.to_str()
        .is_some_and(|text| text.eq_ignore_ascii_case(".git"))
}

/// `raw` (relative to the process cwd) resolves inside `root`, and not into its git admin entry.
fn path_confined(root: &Path, raw: &str) -> bool {
    if raw.starts_with('~') {
        return false;
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let resolved = canonical_lenient(&cwd.join(raw));
    match resolved.strip_prefix(canonical_lenient(root)) {
        Ok(rest) => !rest.components().next().is_some_and(
            |component| matches!(component, Component::Normal(part) if is_git_admin(part)),
        ),
        Err(_) => false,
    }
}

fn dir_confined(root: &Path, dir: &Path) -> bool {
    canonical_lenient(dir)
        .strip_prefix(canonical_lenient(root))
        .is_ok()
}

fn basename(word: &str) -> &str {
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// A directory argument with `$MEMORY_DIR` filled in, or `None` when it cannot be known.
fn expand_dir(root: &Path, raw: &str) -> Option<String> {
    let root_text = root.to_string_lossy();
    let text = raw
        .replacen("${MEMORY_DIR}", &root_text, 1)
        .replacen("$MEMORY_DIR", &root_text, 1);
    (!(text.contains('$') || text.contains('~') || text.contains('`') || text == "-"))
        .then_some(text)
}

fn joined_dir(root: &Path, base: &Path, raw: &str) -> PathBuf {
    match expand_dir(root, raw) {
        Some(text) => base.join(text),
        None => PathBuf::from(UNKNOWN_DIR),
    }
}

fn shell_block(root: &Path, command: &str, depth: usize) -> Option<String> {
    if depth > MAX_SHELL_DEPTH {
        return Some("shell text nested more than three levels deep".to_owned());
    }
    let parsed = parse_shell(command);
    if let Some(found) = parsed
        .nested
        .iter()
        .find_map(|inner| shell_block(root, inner, depth + 1))
    {
        return Some(found);
    }
    let initial = std::env::current_dir().unwrap_or_default();
    let mut dir = initial.clone();
    for segment in &parsed.segments {
        if segment.reset {
            dir = initial.clone();
        }
        if let Some(found) = segment_block(root, &segment.words, &mut dir, depth) {
            return Some(found);
        }
    }
    None
}

fn skip_flags<'a>(mut words: &'a [String], with_value: &[&str]) -> &'a [String] {
    while let Some(first) = words.first() {
        if !first.starts_with('-') || first == "-" {
            break;
        }
        let width = if with_value.contains(&first.as_str()) {
            2
        } else {
            1
        };
        words = words.get(width..).unwrap_or(&[]);
    }
    words
}

/// Drops the words that only prefix the command they run.
fn strip_prefix_words(mut rest: &[String]) -> Result<&[String], String> {
    while let Some(first) = rest.first() {
        if is_assignment(first) {
            rest = &rest[1..];
            continue;
        }
        let lowered = basename(first).to_lowercase();
        let name = lowered.trim_end_matches(".exe");
        if KEYWORDS.contains(&first.as_str())
            || matches!(name, "command" | "builtin" | "nohup" | "exec" | "time")
        {
            rest = skip_flags(&rest[1..], &[]);
            continue;
        }
        match name {
            "env" => {
                let args = &rest[1..];
                let mut index = 0;
                while let Some(arg) = args.get(index) {
                    if arg.starts_with("-C") || arg.starts_with("--chdir") {
                        return Err("env -C (changes the working directory)".to_owned());
                    }
                    if matches!(arg.as_str(), "-u" | "-S" | "--unset" | "--split-string") {
                        index += 2;
                    } else if arg.starts_with('-') || is_assignment(arg) {
                        index += 1;
                    } else {
                        break;
                    }
                }
                rest = args.get(index..).unwrap_or(&[]);
            }
            "sudo" => {
                rest = skip_flags(
                    &rest[1..],
                    &["-u", "-g", "-h", "-p", "-C", "-U", "-r", "-t", "-D"],
                );
            }
            "timeout" => {
                rest = skip_flags(&rest[1..], &["-s", "-k", "--signal", "--kill-after"]);
                rest = rest.get(1..).unwrap_or(&[]);
            }
            _ => return Ok(rest),
        }
    }
    Ok(rest)
}

fn segment_block(root: &Path, words: &[String], dir: &mut PathBuf, depth: usize) -> Option<String> {
    let rest = match strip_prefix_words(words) {
        Ok(rest) => rest,
        Err(reason) => return Some(reason),
    };
    if let Some(var) = words.iter().find_map(|word| {
        GIT_REDIRECT_VARS
            .iter()
            .find(|var| word.starts_with(&format!("{var}=")))
    }) {
        return Some(format!(
            "{var} (redirects git away from the memory worktree)"
        ));
    }
    let program_word = rest.first()?;
    let args = &rest[1..];
    let lowered = basename(program_word).to_lowercase();
    let program = lowered.trim_end_matches(".exe");
    match program {
        "gh" => Some("gh (the GitHub CLI publishes outside the memory worktree)".to_owned()),
        _ if program.starts_with("gh-") => Some(format!(
            "{program} (a gh helper publishes outside the memory worktree)"
        )),
        "cd" | "pushd" => {
            *dir = match args
                .iter()
                .find(|arg| arg.as_str() == "-" || !arg.starts_with('-'))
            {
                Some(raw) => joined_dir(root, dir, raw),
                None => PathBuf::from(UNKNOWN_DIR),
            };
            None
        }
        "popd" => {
            *dir = PathBuf::from(UNKNOWN_DIR);
            None
        }
        "eval" => shell_block(root, &args.join(" "), depth + 1),
        _ if SHELLS.contains(&program) => shell_operand_block(root, args, depth),
        "git" => git_block(root, dir, args),
        _ => None,
    }
}

fn shell_operand_block(root: &Path, args: &[String], depth: usize) -> Option<String> {
    let mut has_command = false;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if arg == "--" {
            index += 1;
            break;
        }
        if arg == "-o" || arg == "+o" {
            index += 2;
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            has_command |= !arg.starts_with("--") && arg.contains('c');
            index += 1;
            continue;
        }
        break;
    }
    let operand = args.get(index)?;
    if has_command {
        return shell_block(root, operand, depth + 1);
    }
    basename(operand).starts_with("gh-").then(|| {
        format!(
            "{} (a gh helper publishes outside the memory worktree)",
            basename(operand)
        )
    })
}

fn git_block(root: &Path, dir: &Path, args: &[String]) -> Option<String> {
    let mut effective = dir.to_path_buf();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        let arg = arg.as_str();
        if arg == "-C" {
            let next = args.get(index + 1)?;
            effective = joined_dir(root, &effective, next);
            index += 2;
        } else if arg == "-c" {
            let key = args.get(index + 1)?.split('=').next().unwrap_or_default();
            if !GIT_SAFE_CONFIG_KEYS.contains(&key.to_lowercase().as_str()) {
                return Some(format!(
                    "git -c {key} (config can run commands or alias git)"
                ));
            }
            index += 2;
        } else if arg.starts_with("--git-dir")
            || arg.starts_with("--work-tree")
            || arg.starts_with("--config-env")
            || arg.starts_with("--namespace")
            || arg.starts_with("--super-prefix")
            || arg.starts_with("--attr-source")
            || (arg.starts_with("-C") && arg.len() > 2)
        {
            return Some(format!("git {arg} (redirects or reconfigures git)"));
        } else if arg.starts_with('-') {
            index += 1;
        } else {
            break;
        }
    }
    let subcommand = args.get(index)?.as_str();
    if GIT_READ_ONLY.contains(&subcommand) {
        return args[index + 1..]
            .iter()
            .any(|arg| arg.starts_with("--output"))
            .then(|| format!("git {subcommand} --output (writes a file anywhere)"));
    }
    if subcommand != "add" && subcommand != "commit" {
        return Some(format!(
            "git {subcommand} (only reads, add and commit are allowed)"
        ));
    }
    (!dir_confined(root, &effective)).then(|| {
        format!(
            "git {subcommand} outside the memory worktree (cd into {} or use git -C {} first)",
            root.display(),
            root.display()
        )
    })
}

struct Segment {
    words: Vec<String>,
    /// The segment runs in a subshell or pipeline, so earlier `cd` state does not carry in.
    reset: bool,
}

struct Parsed {
    segments: Vec<Segment>,
    /// Command substitutions found inside double quotes.
    nested: Vec<String>,
}

struct Lexer {
    segments: Vec<Segment>,
    words: Vec<String>,
    word: String,
    in_word: bool,
    skip_next: bool,
    pending_reset: bool,
}

impl Lexer {
    fn end_word(&mut self) {
        if !self.in_word {
            return;
        }
        let word = std::mem::take(&mut self.word);
        self.in_word = false;
        if std::mem::take(&mut self.skip_next) {
            return;
        }
        self.words.push(word);
    }

    fn end_redirect_word(&mut self) {
        if self.in_word && !self.word.is_empty() && self.word.chars().all(|c| c.is_ascii_digit()) {
            self.word.clear();
            self.in_word = false;
        } else {
            self.end_word();
        }
    }

    fn end_segment(&mut self, reset: bool) {
        self.end_word();
        self.skip_next = false;
        if self.words.is_empty() {
            self.pending_reset |= reset;
            return;
        }
        self.segments.push(Segment {
            words: std::mem::take(&mut self.words),
            reset: std::mem::take(&mut self.pending_reset),
        });
        self.pending_reset = reset;
    }
}

/// The closing index of the `$(` whose `(` is at `open`, counting nested parentheses.
fn matching_paren(chars: &[char], open: usize) -> usize {
    let mut depth = 0usize;
    for (offset, ch) in chars[open..].iter().enumerate() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return open + offset;
                }
            }
            _ => {}
        }
    }
    chars.len()
}

/// Splits shell text into simple commands of words. Quotes group words; `;` `&&` `||` newlines end a
/// command; `|`, a lone `&`, parentheses and backticks end one and mark the next as a new shell;
/// redirection targets, here-string words, comments and here-document bodies are dropped; command
/// substitutions inside double quotes are returned for a second pass.
fn parse_shell(command: &str) -> Parsed {
    let chars: Vec<char> = command.chars().collect();
    let mut lexer = Lexer {
        segments: Vec::new(),
        words: Vec::new(),
        word: String::new(),
        in_word: false,
        skip_next: false,
        pending_reset: false,
    };
    let mut nested: Vec<String> = Vec::new();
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
                    lexer.word.push(c);
                }
                continue;
            }
            Some(open) => {
                if c == open {
                    quote = None;
                } else if c == '\\' && index < chars.len() {
                    lexer.word.push(chars[index]);
                    index += 1;
                } else if c == '$' && chars.get(index) == Some(&'(') {
                    let close = matching_paren(&chars, index);
                    nested.push(chars[index + 1..close.min(chars.len())].iter().collect());
                    index = (close + 1).min(chars.len());
                } else if c == '`' {
                    let close = chars[index..]
                        .iter()
                        .position(|ch| *ch == '`')
                        .map_or(chars.len(), |offset| index + offset);
                    nested.push(chars[index..close].iter().collect());
                    index = (close + 1).min(chars.len());
                } else {
                    lexer.word.push(c);
                }
                continue;
            }
            None => {}
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                lexer.in_word = true;
            }
            '\\' => {
                if index < chars.len() {
                    let next = chars[index];
                    index += 1;
                    if next != '\n' {
                        lexer.word.push(next);
                        lexer.in_word = true;
                    }
                }
            }
            '\n' => {
                lexer.end_segment(false);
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
            ';' => lexer.end_segment(false),
            '&' | '|' => {
                if c == '&' && chars.get(index) == Some(&'>') {
                    index += 1;
                    if chars.get(index) == Some(&'>') {
                        index += 1;
                    }
                    lexer.end_word();
                    lexer.skip_next = true;
                    continue;
                }
                let doubled = chars.get(index) == Some(&c);
                if doubled {
                    index += 1;
                }
                lexer.end_segment(!doubled);
            }
            '(' | ')' | '`' => lexer.end_segment(true),
            '#' if !lexer.in_word => {
                while index < chars.len() && chars[index] != '\n' {
                    index += 1;
                }
            }
            '<' | '>' => {
                if c == '<' && chars.get(index) == Some(&'<') {
                    index += 1;
                    if chars.get(index) == Some(&'<') {
                        index += 1;
                        lexer.end_redirect_word();
                        lexer.skip_next = true;
                        continue;
                    }
                    if chars.get(index) == Some(&'-') {
                        index += 1;
                    }
                    while chars.get(index).is_some_and(|ch| *ch == ' ' || *ch == '\t') {
                        index += 1;
                    }
                    let mut delimiter = String::new();
                    while let Some(&ch) = chars.get(index) {
                        if ch.is_whitespace()
                            || matches!(ch, ';' | '|' | '&' | '(' | ')' | '<' | '>')
                        {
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
                    lexer.end_word();
                    continue;
                }
                lexer.end_redirect_word();
                if chars.get(index) == Some(&c) || chars.get(index) == Some(&'&') {
                    index += 1;
                }
                lexer.skip_next = true;
            }
            c if c.is_whitespace() => lexer.end_word(),
            c => {
                lexer.word.push(c);
                lexer.in_word = true;
            }
        }
    }
    lexer.end_segment(false);
    Parsed {
        segments: lexer.segments,
        nested,
    }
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
            "GH.EXE pr list",
            "/usr/bin/GIT.EXE push",
        ] {
            assert!(bash_blocked(command), "{command}");
        }
    }

    #[test]
    fn nested_and_background_shell_tools_are_read_the_same_way() {
        assert!(blocked("bash_input", json!({ "input": "git push\n" })));
        assert!(blocked(
            "bash_input",
            json!({ "keys": ["git push", "enter"] })
        ));
        assert!(blocked("powershell", json!({ "command": "gh pr list" })));
        assert!(blocked(
            "monitor",
            json!({ "command": "git rebase origin/main" })
        ));
        assert!(!blocked("bash_input", json!({ "input": "ls\n" })));
        assert!(!blocked("bash_input", json!({ "keys": ["ctrl+c"] })));
    }

    #[test]
    fn reflection_work_inside_the_worktree_is_allowed() {
        for command in [
            "cd /work/memory/run-1 && git add -A && git commit -m 'note'",
            "git -C /work/memory/run-1 commit -m x",
            "git -C \"$MEMORY_DIR\" commit -m x",
            "cd \"$MEMORY_DIR\" && git add notes/a.md",
            "cd /work/memory/run-1 && cd notes && git commit -m x",
            "git -C /work/memory/run-1 -C notes commit -m x",
            "cd /work/memory/run-1 || exit 1; git commit -m x",
            "(cd /work/memory/run-1 && git commit -m x)",
            "cd /work/memory/run-1 && git commit -m x 2>&1 | tail -3",
            "cd /work/memory/run-1 && git -c user.name=x commit -m y",
            "git status --short",
            "git status>/dev/null",
            "git diff HEAD~1",
            "git log --oneline -3",
            "git -C /anywhere show HEAD",
            "ls /work/memory/run-1/notes && cat notes/a.md | head -5",
            "grep -rn gh notes",
            "bash -c 'cat notes/gh-notes.md'",
            "eval \"cat notes/gh-issue.md\"",
            "eval ls",
            "cd /work/memory/run-1 && git commit -m \"fix: avoid git push; gh pr create\"",
            "cd /work/memory/run-1 && git commit -F - <<'EOF'\nfeat: x\ngit push is mentioned here\ngh pr create too\nEOF\ngit status",
            "# gh pr create\nls",
        ] {
            assert!(!bash_blocked(command), "{command}");
        }
    }

    #[test]
    fn a_later_directory_change_or_a_mentioned_path_does_not_anchor_a_commit() {
        for command in [
            "cd /work/memory/run-1 && git commit -m mem && cd /work/repo && git add -A && git commit -m parent",
            "git commit -m \"see /work/memory/run-1\"",
            "cd /work/memory/run-1x && git commit -m x",
            "git -C \"$MEMORY_DIR/../repo\" commit -m x",
            "git -C /work/memory/run-1 -C ../../repo commit -m x",
            "(cd /work/memory/run-1 && git status); git commit -m x",
            "cd /work/memory/run-1 | git commit -m x",
            "cd - && git commit -m x",
            "cd \"$OTHER\" && git commit -m x",
        ] {
            assert!(bash_blocked(command), "{command}");
        }
    }

    #[test]
    fn here_documents_and_here_strings_do_not_hide_later_commands() {
        assert!(bash_blocked("cat <<EOF\nnote\nEOF\ngit push origin main"));
        assert!(bash_blocked("grep foo <<< bar\ngit push origin main"));
    }

    #[test]
    fn command_substitution_inside_quotes_is_read() {
        for command in [
            "PR_URL=\"$(gh pr create --title x)\"",
            "OUT=\"$(git push -u origin x 2>&1)\"",
            "echo \"`git rebase origin/main`\"",
            "x=$(gh pr list)",
        ] {
            assert!(bash_blocked(command), "{command}");
        }
        assert!(!bash_blocked("echo \"$(git status)\""));
    }

    #[test]
    fn shell_options_and_nesting_cannot_hide_the_command() {
        for command in [
            "bash -c -e 'git push'",
            "bash -c -- 'gh pr create'",
            "bash -lc 'git push'",
            "eval eval eval eval eval ls",
        ] {
            assert!(bash_blocked(command), "{command}");
        }
    }

    #[test]
    fn git_redirection_variables_and_options_are_refused() {
        for command in [
            "GIT_DIR=/work/repo/.git git -C /work/memory/run-1 commit -m x",
            "export GIT_WORK_TREE=/work/repo; git status",
            "env GIT_WORK_TREE=/work/repo git status",
            "git -C/work/repo commit -m x",
            "git --config-env status push",
            "git -c alias.status='!git push' status",
            "git -c core.fsmonitor=x status",
            "git log --output=/tmp/out",
        ] {
            assert!(bash_blocked(command), "{command}");
        }
    }

    #[test]
    fn wrappers_and_redirections_do_not_hide_the_program() {
        for command in [
            "env -u GITHUB_TOKEN gh pr list",
            "sudo -u deploy git push",
            "timeout 60 gh pr checks 1",
            "env -C /work/repo git commit -m x",
            ">/dev/null git push",
            "2>/dev/null gh pr create",
            "git>/dev/null push",
        ] {
            assert!(bash_blocked(command), "{command}");
        }
    }

    #[test]
    fn file_writes_outside_the_worktree_are_refused() {
        for path in [
            "/work/repo/src/lib.rs",
            "/work/memory/run-1/../repo/x",
            "/work/memory/run-1x/a.md",
            "/work/memory/run-1/.git",
            "/work/memory/run-1/.git/config",
            "/work/memory/run-1/.GIT/config",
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
        let climbing = root.join("link").join("..").join("x.md");
        let inside = root.join("notes").join("x.md");
        assert!(reflection_fork_block(&root, "write", &json!({ "path": through_link })).is_some());
        assert!(reflection_fork_block(&root, "write", &json!({ "path": climbing })).is_some());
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
