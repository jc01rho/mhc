//! `tools/task/execute-plan-review-contract.test.ts`

use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;

use crate::agents::{PlanArtifactReference, SkillInvocationState, interaction_policy_for_agent};
use crate::tools::task::plan_review_contract::{
    PLAN_REVIEW_DENY_MESSAGE, PlanReviewContractOutcome, PlanReviewTarget,
    build_plan_review_prompt, extract_plan_paths, physical_path, plan_review_contract_outcome,
    resolve_plan_review_target,
};

const PLAN_A: &str = ".omo/plans/alpha-plan.md";
const PLAN_B: &str = ".omo/plans/beta-plan.md";
const NO_PROJECT: &str = "/work/project";

fn canonical(path: &str) -> String {
    format!("Review the work plan at {path} for contradictions and blocking issues.")
}

/// Session fake mirroring the TS `resolverFor` state.
struct FakeState {
    requested: Vec<String>,
    artifact: bool,
    references: Vec<PlanArtifactReference>,
}

impl SkillInvocationState for FakeState {
    fn has_invoked(&self, _skill_name: &str) -> bool {
        false
    }

    fn has_user_requested(&self, skill_name: &str) -> bool {
        self.requested.iter().any(|name| name == skill_name)
    }

    fn has_plan_artifact(&self) -> bool {
        self.artifact
    }

    fn plan_artifact_references(&self) -> Vec<PlanArtifactReference> {
        self.references.clone()
    }
}

fn reference(path: &str, count: u64, last_touched_at: u64) -> PlanArtifactReference {
    PlanArtifactReference {
        path: path.to_string(),
        count,
        last_touched_at,
    }
}

fn session_with(references: Vec<PlanArtifactReference>) -> FakeState {
    FakeState {
        requested: vec!["ulw-plan".to_string()],
        artifact: true,
        references,
    }
}

fn open_session() -> FakeState {
    session_with(vec![reference(PLAN_A, 3, 2), reference(PLAN_B, 1, 1)])
}

fn empty_refs_session() -> FakeState {
    session_with(Vec::new())
}

/// A real project directory with the given plan files under `.omo/plans`, so explicit-path
/// resolution runs against the filesystem instead of the session's touched-plan bookkeeping.
struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Project {
    fn plan(&self, name: &str) -> PathBuf {
        self.root.join(".omo").join("plans").join(name)
    }
}

fn project_with_plans(names: &[&str]) -> Project {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = physical_path(dir.path()).expect("physical temp root");
    let plans = root.join(".omo").join("plans");
    std::fs::create_dir_all(&plans).expect("plans dir");
    for name in names {
        std::fs::write(plans.join(name), format!("# {name}\n")).expect("plan file");
    }
    Project { _dir: dir, root }
}

fn slash_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// The contract path for the plan-reviewer agent: the forced child prompt, or the denial message.
fn momus_contract_in(prompt: &str, state: &FakeState, cwd: &Path) -> Result<String, String> {
    assert!(interaction_policy_for_agent("plan-reviewer").is_some());
    match resolve_plan_review_target(prompt, state, cwd) {
        PlanReviewTarget::Path { path } => Ok(build_plan_review_prompt(&path)),
        PlanReviewTarget::Deny { message } => Err(message),
    }
}

fn momus_contract(prompt: &str, state: &FakeState) -> Result<String, String> {
    momus_contract_in(prompt, state, Path::new(NO_PROJECT))
}

// ---- explicit path (#10837, #11728) ----
// The upstream "directory alias canonicalizes the expected prompt" case checks its own test
// helper; here the expected prompts are built from `physical_path` directly.

#[test]
fn an_explicit_existing_plan_the_session_never_touched_is_reviewed_instead_of_the_touched_one() {
    let project = project_with_plans(&["untouched-plan.md"]);

    let result = momus_contract_in(
        ".omo/plans/untouched-plan.md",
        &open_session(),
        &project.root,
    );

    let physical = physical_path(&project.plan("untouched-plan.md")).expect("plan exists");
    assert_eq!(result, Ok(canonical(&physical.display().to_string())));
}

#[test]
fn an_explicit_plan_path_that_does_not_exist_is_refused_instead_of_swapped() {
    let project = project_with_plans(&[]);

    let result = momus_contract_in(
        "review .omo/plans/missing-plan.md",
        &open_session(),
        &project.root,
    );

    let message = result.expect_err("a missing plan is refused");
    assert!(message.contains(".omo/plans/missing-plan.md"), "{message}");
}

#[test]
fn an_explicit_existing_plan_outside_this_projects_plans_is_refused_instead_of_swapped() {
    let project = project_with_plans(&[]);
    let elsewhere = project_with_plans(&["foreign-plan.md"]);
    let foreign = slash_path(&elsewhere.plan("foreign-plan.md"));

    let result = momus_contract_in(&format!("review {foreign}"), &open_session(), &project.root);

    let message = result.expect_err("a foreign plan is refused");
    assert!(message.contains(&foreign), "{message}");
}

#[cfg(unix)]
#[test]
fn an_outside_plan_reached_through_a_directory_alias_inside_the_project_is_refused() {
    let project = project_with_plans(&[]);
    let elsewhere = project_with_plans(&["foreign-plan.md"]);
    let alias = project.root.join("FOREIG~1");
    std::os::unix::fs::symlink(&elsewhere.root, &alias).expect("directory alias");
    let foreign = slash_path(&alias.join(".omo").join("plans").join("foreign-plan.md"));

    let result = momus_contract_in(&format!("review {foreign}"), &open_session(), &project.root);

    let message = result.expect_err("an aliased foreign plan is refused");
    assert!(message.contains(&foreign), "{message}");
}

#[test]
fn an_explicit_path_to_a_plan_touched_in_another_worktree_reviews_the_recorded_plan() {
    let project = project_with_plans(&[]);
    let worktree = project_with_plans(&["worktree-plan.md"]);
    let recorded = worktree.plan("worktree-plan.md").display().to_string();
    let state = session_with(vec![reference(PLAN_A, 5, 2), reference(&recorded, 1, 1)]);

    let result = momus_contract_in(&format!("review {recorded}"), &state, &project.root);

    assert_eq!(result, Ok(canonical(&recorded)));
}

// ---- plan-review contract (plan-reviewer) ----

#[test]
fn chatty_no_path_prompt_uses_most_referenced_plan() {
    // given
    let state = open_session();

    // when
    let result = momus_contract(
        "please review my plan very carefully, it is really important and well thought out",
        &state,
    );

    // then
    assert_eq!(result, Ok(canonical(PLAN_A)));
}

#[test]
fn explicit_single_plan_path_beats_most_referenced_plan() {
    let state = open_session();

    let result = momus_contract(&format!("review {PLAN_B} please"), &state);

    assert_eq!(result, Ok(canonical(PLAN_B)));
}

#[test]
fn two_plan_paths_are_refused_instead_of_picking_one() {
    let state = open_session();

    let result = momus_contract(&format!("compare {PLAN_A} with {PLAN_B}"), &state);

    let message = result.expect_err("two paths are refused");
    assert!(
        message.contains(PLAN_A) && message.contains(PLAN_B),
        "{message}"
    );
}

#[test]
fn artifact_true_with_zero_references_and_no_path_denies() {
    let state = empty_refs_session();

    let result = momus_contract("review it", &state);

    assert_eq!(result, Err(PLAN_REVIEW_DENY_MESSAGE.to_string()));
}

#[test]
fn missing_resolver_fails_closed_into_deny_for_momus() {
    // A session without plan state (no resolver) never yields a child prompt.
    let outcome =
        plan_review_contract_outcome(None, "plan-reviewer", &format!("review {PLAN_A}"), "s1");

    assert!(
        matches!(outcome, Some(PlanReviewContractOutcome::Deny { .. })),
        "{outcome:?}"
    );
}

#[test]
fn skill_prepend_never_reaches_child_prompt() {
    let state = open_session();

    let result = momus_contract(&format!("SKILLBLOCK:: review {PLAN_A}"), &state);

    let prompt = result.expect("contract prompt");
    assert_eq!(prompt, canonical(PLAN_A));
    assert!(!prompt.contains("SKILLBLOCK"));
}

#[test]
fn prompt_substitution_depends_only_on_recorded_path() {
    let state = open_session();

    let result = momus_contract(
        &format!("review {PLAN_A} with openai/gpt-5.6-sol, round 2"),
        &state,
    );

    let prompt = result.expect("contract prompt");
    assert_eq!(prompt, canonical(PLAN_A));
    assert!(!prompt.contains("round 2"));
}

#[test]
fn batch_only_momus_item_prompt_is_forced() {
    let state = open_session();

    let plan_reviewer = momus_contract("check my plan thoroughly please", &state);
    let explore = plan_review_contract_outcome(None, "explore", "scan the repo", "s1");

    assert_eq!(plan_reviewer, Ok(canonical(PLAN_A)));
    assert_eq!(explore, None);
}

#[test]
fn a_caller_prefixed_path_resolving_to_no_recorded_or_existing_plan_is_refused() {
    let state = open_session();

    let result = momus_contract(
        "review ATTACKER_CONTROLLED:.omo/plans/alpha-plan.md now",
        &state,
    );

    assert!(result.is_err(), "{result:?}");
}

#[test]
fn a_single_traversal_path_escaping_the_project_is_refused() {
    let project = project_with_plans(&[]);

    let result = momus_contract_in(
        "review ../../secret/.omo/plans/gamma-plan.md",
        &open_session(),
        &project.root,
    );

    assert!(result.is_err(), "{result:?}");
}

#[test]
fn single_unrecorded_path_with_empty_references_denies_naming_the_path() {
    let state = empty_refs_session();

    let result = momus_contract("review /tmp/untrusted/.omo/plans/delta-plan.md", &state);

    let message = result.expect_err("an unrecorded path is refused");
    assert!(
        message.contains("/tmp/untrusted/.omo/plans/delta-plan.md"),
        "{message}"
    );
}

#[test]
fn explore_spawn_with_plan_path_is_passthrough() {
    let outcome = plan_review_contract_outcome(
        None,
        "explore",
        &format!("read {PLAN_A} and summarize"),
        "s1",
    );

    assert_eq!(outcome, None);
}

#[test]
fn equal_counts_break_ties_by_recency() {
    let state = session_with(vec![reference(PLAN_A, 2, 1), reference(PLAN_B, 2, 5)]);

    let result = momus_contract("review it", &state);

    assert_eq!(result, Ok(canonical(PLAN_B)));
}

#[test]
fn extract_plan_paths_normalizes_and_dedupes() {
    let paths = extract_plan_paths(
        r"see .omo\plans\alpha-plan.md and .omo/plans/alpha-plan.md and .omo/plans/beta-plan.md",
    );

    assert_eq!(paths, vec![PLAN_A.to_string(), PLAN_B.to_string()]);
}

#[test]
fn fake_state_reports_session_flags() {
    let state = open_session();

    assert!(state.has_user_requested("ulw-plan"));
    assert!(!state.has_user_requested("other"));
    assert!(state.has_plan_artifact());
    assert!(!state.has_invoked("ulw-plan"));
    assert_eq!(state.plan_artifact_references().len(), 2);
}
