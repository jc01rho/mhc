//! Port of omo-senpi `components/github-cli-reminder/detect.ts` at omo
//! `f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e` (v5.1.101): whether a tool call runs the `gh`
//! executable itself.
//!
//! The shell parsing is the claim-receipt crate's ([`shell_segments`] and [`cell_command_lines`]),
//! exactly as upstream imports `shellSegments` and `cellCommandLines` from that component, so a
//! mention of `gh` inside an argument, a commit message or a grep pattern never counts.

use std::sync::LazyLock;

use maho_ext_api::JsonValue;
use maho_omo_claim_receipt::{cell_command_lines, shell_segments};
use regex::Regex;

const MAX_DEPTH: usize = 3;

static ASSIGNMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").expect("valid env-assignment regex"));

/// A line that runs the github skill's own scripts (its CLI, SDK or MCP) is the skill at work, not
/// a gh habit.
static GITHUB_SKILL_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\\/])skills[\\/]github[\\/]").expect("valid skill path regex")
});

/// `bash -lc '<script>'`: the script is the argument after a flag whose letters end in `c`.
static SHELL_COMMAND_FLAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^-[a-z]*c$").expect("valid shell flag regex"));

fn is_shell_tool(tool_name: &str) -> bool {
    matches!(tool_name, "bash" | "powershell")
}

fn is_shell_keyword(word: &str) -> bool {
    matches!(
        word,
        "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "!" | "{" | "}"
    )
}

fn is_wrapper(exe: &str) -> bool {
    matches!(
        exe,
        "env" | "time" | "nohup" | "command" | "exec" | "sudo" | "nice" | "timeout"
    )
}

fn is_shell(exe: &str) -> bool {
    matches!(exe, "bash" | "sh" | "zsh")
}

/// Upstream `basename`: everything after the last `/` or `\`.
fn basename(path: &str) -> &str {
    let slash = path.rfind('/');
    let backslash = path.rfind('\\');
    match (slash, backslash) {
        (None, None) => path,
        (Some(slash), None) => &path[slash + 1..],
        (None, Some(backslash)) => &path[backslash + 1..],
        (Some(slash), Some(backslash)) => &path[slash.max(backslash) + 1..],
    }
}

/// `timeout 30 gh ...` carries a duration after its flags; the other wrappers go straight to the
/// command.
fn skip_wrapper<'a>(exe: &str, argv: &'a [String]) -> &'a [String] {
    let mut rest = &argv[1..];
    while let Some((first, tail)) = rest.split_first()
        && first.starts_with('-')
    {
        rest = tail;
    }
    if exe == "timeout" && !rest.is_empty() {
        &rest[1..]
    } else {
        rest
    }
}

/// Upstream `argvRunsGh`: the first word that is neither an assignment, a shell keyword nor a
/// wrapper decides the answer; a shell decides it by the script after its `-c` flag.
fn argv_runs_gh(argv: &[String], depth: usize) -> bool {
    let mut rest = argv;
    while let Some((word, tail)) = rest.split_first() {
        if ASSIGNMENT.is_match(word) || is_shell_keyword(word) {
            rest = tail;
            continue;
        }
        let exe = basename(word);
        if is_wrapper(exe) {
            rest = skip_wrapper(exe, rest);
            continue;
        }
        if is_shell(exe) {
            let flag = rest
                .iter()
                .enumerate()
                .find(|(index, arg)| *index > 0 && SHELL_COMMAND_FLAG.is_match(arg));
            let Some((index, _)) = flag else {
                return false;
            };
            let Some(script) = rest.get(index + 1) else {
                return false;
            };
            return depth < MAX_DEPTH && line_runs_gh_at(script, depth + 1);
        }
        return exe == "gh" || exe == "gh.exe";
    }
    false
}

/// Whether a shell command line runs the `gh` executable itself in any segment; a mention of `gh`
/// never counts.
#[must_use]
pub fn line_runs_gh(line: &str) -> bool {
    line_runs_gh_at(line, 0)
}

fn line_runs_gh_at(line: &str, depth: usize) -> bool {
    if GITHUB_SKILL_PATH.is_match(line) {
        return false;
    }
    shell_segments(line)
        .iter()
        .any(|argv| argv_runs_gh(argv, depth))
}

/// Whether a bash/powershell command or an eval cell's shell strings ran `gh`.
#[must_use]
pub fn tool_call_runs_gh(tool_name: &str, input: &JsonValue) -> bool {
    if is_shell_tool(tool_name) {
        return input
            .get("command")
            .and_then(JsonValue::as_str)
            .is_some_and(line_runs_gh);
    }
    if tool_name == "eval"
        && let Some(code) = input.get("code").and_then(JsonValue::as_str)
    {
        return cell_command_lines(code)
            .iter()
            .any(|entry| entry.lines.iter().any(|line| line_runs_gh(line)));
    }
    false
}
