//! `tools/task/spawn-policy.ts`: single composition point for every subagent_type spawn
//! restriction, used by both the single and batch spawn paths: the plan gate first (invocation
//! guard), then the plan-review prompt contract.

use std::path::Path;

use crate::manager::TaskManager;

/// Outcome of the plan-review prompt contract for one spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanReviewContractOutcome {
    Deny { message: String },
    Prompt { prompt: String },
}

/// The gate/contract seams the policy composes (`invocationGateDenial`, `planReviewContractOutcome`).
/// Both hooks default to "no restriction", mirroring the TS deps object that wires neither hook.
pub trait SpawnPolicyDeps {
    fn invocation_gate_denial(&self, _subagent_type: &str, _session_id: &str) -> Option<String> {
        None
    }

    fn plan_review_contract_outcome(
        &self,
        _subagent_type: &str,
        _caller_prompt: &str,
        _session_id: &str,
    ) -> Option<PlanReviewContractOutcome> {
        None
    }

    /// The contract for a spawn whose explicit plan path resolves against `cwd` (#10837). A
    /// policy without a cwd-aware contract keeps answering through `plan_review_contract_outcome`.
    fn plan_review_contract_outcome_in(
        &self,
        subagent_type: &str,
        caller_prompt: &str,
        session_id: &str,
        _cwd: &Path,
    ) -> Option<PlanReviewContractOutcome> {
        self.plan_review_contract_outcome(subagent_type, caller_prompt, session_id)
    }
}

/// The manager itself carries no spawn-policy seams: it is used directly as `policy` in tests
/// that never exercise plan-gated agents, mirroring the TS fakes that pass no
/// `invocationGateDenial` / `planReviewContractOutcome` hooks.
impl SpawnPolicyDeps for TaskManager {
    fn invocation_gate_denial(&self, _subagent_type: &str, _session_id: &str) -> Option<String> {
        None
    }

    fn plan_review_contract_outcome(
        &self,
        _subagent_type: &str,
        _caller_prompt: &str,
        _session_id: &str,
    ) -> Option<PlanReviewContractOutcome> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnPolicyVerdict {
    Allow,
    Deny { message: String },
    Force { prompt: String },
}

pub fn evaluate_spawn_policy(
    deps: &dyn SpawnPolicyDeps,
    subagent_type: &str,
    caller_prompt: &str,
    session_id: &str,
) -> SpawnPolicyVerdict {
    verdict(
        deps.invocation_gate_denial(subagent_type, session_id),
        || deps.plan_review_contract_outcome(subagent_type, caller_prompt, session_id),
    )
}

/// `evaluateSpawnPolicy(deps, subagentType, callerPrompt, sessionId, cwd)` (#10837): the task
/// tool's spawns resolve an explicit plan path against their own working directory.
pub fn evaluate_spawn_policy_in(
    deps: &dyn SpawnPolicyDeps,
    subagent_type: &str,
    caller_prompt: &str,
    session_id: &str,
    cwd: &Path,
) -> SpawnPolicyVerdict {
    verdict(
        deps.invocation_gate_denial(subagent_type, session_id),
        || deps.plan_review_contract_outcome_in(subagent_type, caller_prompt, session_id, cwd),
    )
}

fn verdict(
    denial: Option<String>,
    contract: impl FnOnce() -> Option<PlanReviewContractOutcome>,
) -> SpawnPolicyVerdict {
    if let Some(message) = denial {
        return SpawnPolicyVerdict::Deny { message };
    }
    match contract() {
        Some(PlanReviewContractOutcome::Deny { message }) => SpawnPolicyVerdict::Deny { message },
        Some(PlanReviewContractOutcome::Prompt { prompt }) => SpawnPolicyVerdict::Force { prompt },
        None => SpawnPolicyVerdict::Allow,
    }
}
