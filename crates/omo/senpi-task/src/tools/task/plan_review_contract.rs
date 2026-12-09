//! `tools/task/plan-review-contract.ts`: the plan-review prompt contract for one-shot review
//! agents (plan-reviewer). The child receives EXACTLY one canonical sentence carrying one
//! `.omo/plans/*.md` path. Target precedence (#10837):
//! - one explicit path in the caller prompt is the target, whether or not the session touched
//!   it. It must be a plan the session recorded, or an existing file directly inside the
//!   project's `.omo/plans`; anything else is denied - an explicit path is never swapped for
//!   another plan.
//! - more than one explicit path is denied: the contract reviews exactly one plan.
//! - no explicit path falls back to the session's most-referenced plan artifact (count desc,
//!   recency tie-break); with no recorded plan either, the spawn is denied.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::agents::{PlanArtifactReference, SkillInvocationState, interaction_policy_for_agent};
use crate::tools::task::invocation_gate::{SkillInvocationResolver, with_session_skill_state};
pub use crate::tools::task::spawn_policy::PlanReviewContractOutcome;

static PLAN_PATH_GLOBAL: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?i)[^\s"'`()\[\]]*\.omo[\\/]plans[\\/][^\s"'`()\[\]/\\]+\.md"#).ok()
});

pub const PLAN_REVIEW_DENY_MESSAGE: &str = "plan-reviewer requires exactly one .omo/plans/*.md path: include the plan path in the prompt, or touch the plan file in this session first.";

pub fn extract_plan_paths(text: &str) -> Vec<String> {
    let Some(pattern) = PLAN_PATH_GLOBAL.as_ref() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for found in pattern.find_iter(text) {
        let normalized = found.as_str().replace('\\', "/");
        if seen.insert(normalized.clone()) {
            paths.push(normalized);
        }
    }
    paths
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanReviewTarget {
    Path { path: String },
    Deny { message: String },
}

pub fn resolve_plan_review_target(
    caller_prompt: &str,
    state: &dyn SkillInvocationState,
    cwd: &Path,
) -> PlanReviewTarget {
    let references = state.plan_artifact_references();
    let explicit = extract_plan_paths(caller_prompt);
    if explicit.len() > 1 {
        return PlanReviewTarget::Deny {
            message: format!(
                "plan-reviewer reviews exactly one plan, but the prompt names {}: {}. Pass a single .omo/plans/*.md path.",
                explicit.len(),
                explicit.join(", ")
            ),
        };
    }
    if let Some(only) = explicit.first() {
        return resolve_explicit_plan(only, &references, cwd);
    }
    if let Some(most_referenced) = top_reference(&references) {
        return PlanReviewTarget::Path {
            path: most_referenced.path.clone(),
        };
    }
    PlanReviewTarget::Deny {
        message: PLAN_REVIEW_DENY_MESSAGE.to_string(),
    }
}

/// The caller's token never reaches the child verbatim: the prompt carries either the RECORDED
/// path of a plan this session touched (worktree plans included) that resolves to the same file,
/// or the physical path of an existing file whose parent is the project's real `.omo/plans`
/// directory. Caller prefixes, `..` segments, symlink escapes and paths outside the project are
/// refused.
fn resolve_explicit_plan(
    candidate: &str,
    references: &[PlanArtifactReference],
    cwd: &Path,
) -> PlanReviewTarget {
    let wanted = resolve_lexically(cwd, candidate);
    let wanted_real = physical_path(&wanted);
    let recorded = references.iter().find(|reference| {
        let recorded_path = resolve_lexically(cwd, &reference.path);
        recorded_path == wanted
            || (wanted_real.is_some() && physical_path(&recorded_path) == wanted_real)
    });
    if let Some(recorded) = recorded {
        return PlanReviewTarget::Path {
            path: recorded.path.clone(),
        };
    }
    let project_plans = physical_path(&cwd.join(".omo").join("plans"));
    let inside_project_plans = |real: &PathBuf| {
        project_plans
            .as_deref()
            .is_some_and(|plans| real.parent() == Some(plans))
            && real.is_file()
    };
    if let Some(real) = wanted_real.filter(inside_project_plans) {
        return PlanReviewTarget::Path {
            path: real.display().to_string(),
        };
    }
    let shown = if Path::new(candidate).is_absolute() {
        candidate.to_string()
    } else {
        format!("{candidate} (resolved against {})", cwd.display())
    };
    PlanReviewTarget::Deny {
        message: format!(
            "plan-reviewer cannot review {shown}: it is not an existing plan file directly inside this project's .omo/plans directory and no plan touched in this session resolves to it. Pass the path of an existing plan."
        ),
    }
}

/// `path.resolve(cwd, path)`: joins, then folds `.` and `..` lexically without touching the disk.
fn resolve_lexically(cwd: &Path, path: &str) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in cwd.join(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    resolved
}

/// `realpathSync.native`: the physical path, spelled without Windows' verbatim `\\?\` prefix.
pub(crate) fn physical_path(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path)
        .ok()
        .map(without_verbatim_prefix)
}

#[cfg(windows)]
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    let plain = path
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .filter(|rest| !rest.starts_with(r"UNC\"))
        .map(PathBuf::from);
    plain.unwrap_or(path)
}

#[cfg(not(windows))]
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

pub fn build_plan_review_prompt(path: &str) -> String {
    format!("Review the work plan at {path} for contradictions and blocking issues.")
}

/// Resolves the plan-review contract outcome directly from a `SkillInvocationState`, without
/// going through a session-keyed resolver. `None` when `subagent_type` carries no plan-review
/// contract (passthrough), otherwise the forced prompt or the denial.
pub fn resolve_plan_review_contract(
    subagent_type: &str,
    caller_prompt: &str,
    state: &dyn SkillInvocationState,
    cwd: &Path,
) -> Option<PlanReviewContractOutcome> {
    interaction_policy_for_agent(subagent_type)?;
    Some(contract_outcome(resolve_plan_review_target(
        caller_prompt,
        state,
        cwd,
    )))
}

/// Returns `None` when the target agent carries no plan-review contract (passthrough), otherwise
/// the forced prompt or the denial. A missing resolver fails CLOSED into the empty state, which
/// yields the deny branch for contract agents. The only agent carrying an interaction policy
/// (plan-reviewer) is the plan-review contract agent. A caller that has no spawn cwd resolves an
/// explicit plan path against the process working directory.
pub fn plan_review_contract_outcome(
    resolver: Option<&SkillInvocationResolver>,
    subagent_type: &str,
    caller_prompt: &str,
    session_id: &str,
) -> Option<PlanReviewContractOutcome> {
    let process_cwd = std::env::current_dir().unwrap_or_default();
    plan_review_contract_outcome_in(
        resolver,
        subagent_type,
        caller_prompt,
        session_id,
        &process_cwd,
    )
}

/// `planReviewContractOutcome(deps, subagentType, callerPrompt, sessionId, cwd)`: an explicit plan
/// path resolves against the spawn's working directory (#10837).
pub fn plan_review_contract_outcome_in(
    resolver: Option<&SkillInvocationResolver>,
    subagent_type: &str,
    caller_prompt: &str,
    session_id: &str,
    cwd: &Path,
) -> Option<PlanReviewContractOutcome> {
    interaction_policy_for_agent(subagent_type)?;
    let target = with_session_skill_state(resolver, session_id, |state| {
        resolve_plan_review_target(caller_prompt, state, cwd)
    });
    Some(contract_outcome(target))
}

fn contract_outcome(target: PlanReviewTarget) -> PlanReviewContractOutcome {
    match target {
        PlanReviewTarget::Deny { message } => PlanReviewContractOutcome::Deny { message },
        PlanReviewTarget::Path { path } => PlanReviewContractOutcome::Prompt {
            prompt: build_plan_review_prompt(&path),
        },
    }
}

fn top_reference(references: &[PlanArtifactReference]) -> Option<&PlanArtifactReference> {
    let mut top: Option<&PlanArtifactReference> = None;
    for reference in references {
        let replace = top.is_none_or(|current| {
            reference.count > current.count
                || (reference.count == current.count
                    && reference.last_touched_at > current.last_touched_at)
        });
        if replace {
            top = Some(reference);
        }
    }
    top
}
