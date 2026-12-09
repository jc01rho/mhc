# omo v5.1.101 #10837 task consumer wiring (core-updates, maho-omo-task part)

Upstream: oh-my-openagent `961631097f` "review the explicit plan path instead of swapping it
(#10837)", merged by `923f6f2da7`, released in v5.1.101 (`f266518aa6`). Measured on the blobless
mirror with `git show 961631097f --stat` and `git show v5.1.101:packages/omo-senpi/src/components/task/index.ts`.

The executor half lives in `crates/omo/senpi-task` and is tracked by `omo101-core-updates-task.md`
(PR #192: `SpawnPolicyDeps::plan_review_contract_outcome_in` and `evaluate_spawn_policy_in`, both
taking the spawn's cwd as `&Path`, defaulted so a policy that knows only the cwd-less methods keeps
answering). This ledger covers the consumer half. It edits only
`crates/omo/components/maho-omo-task` and this file; the executor ledger's "Cross-crate follow-ups"
item 1 is closed here.

## What upstream changed for a consumer

1. `evaluateSpawnPolicy(deps, subagentType, prompt, sessionId, cwd)`: an explicit plan path in the
   prompt resolves against the spawn's own working directory (real path, symlink escapes refused).
2. `components/task/index.ts` `nodeSpawnPolicy` passes the component `cwd` for DAG nodes.
3. `tools/workpool.ts` `setSpawnPolicy((agent, parent, cwd))` and `workpool/engine.ts` `checkPolicy`:
   `create` checks with the caller's cwd and applies a forced prompt before admission, and the
   dispatcher's `authorize` (every dispatch, resume included) checks with
   `pool.worker_spec.start.cwd`.

## Seams

| # | upstream seam | fork path | verdict |
|---|---|---|---|
| 1 | spawn policy of the task tool (`ctx.cwd`) | the executor passes `ctx.cwd` into `evaluate_spawn_policy_in`; `skill_invocation_tracker.rs` answers with `plan_review_contract_outcome_in` against that cwd | ported |
| 2 | DAG `nodeSpawnPolicy(.., cwd)` | `dag_engine.rs` `dag_node_spawn_policy(policy, cwd)` reads the runtime cwd when the node spawns; `component.rs` supplies it | ported |
| 3 | workpool `create` (caller cwd, forced prompt before `admission.resolve`) | `workpool_backend.rs` applies the policy from the admission once and passes the enforced agent into `resolve`, the kernel-tool capture and `engine.create`, so the stored agent is the enforced one | ported, see divergences |
| 4 | workpool dispatch and resume (`pool.worker_spec.start.cwd`) | `workpool_admission.rs` `PolicyRequest::authorize` asks the policy again before the wrapped request authorizes | ported, see divergences |
| 5 | `WorkpoolSpec.start.cwd` required | the fork's `ManagerStartSpec.cwd` is already `Option<String>`; a plan-review pool without one is refused (fail closed) | n/a |
| 6 | tracker initialization order | `component.rs` creates the tracker before composing the workpool engine and publishes it on `TaskRuntimeContext`; `workpool_admission::from_engine` copies it once, so `maho-cli`'s `recover()` already runs under the policy | ported |

## Divergences

- **The policy rides the admission, not the engine.** Upstream sets it on the engine
  (`setSpawnPolicy`); the fork's `WorkpoolEngine` has no such hook yet (executor ledger rows 45-47
  are `gap`). The production engine is composed by `maho-cli` (`from_engine(&component.engine)`,
  `recover()` before `bind_eval_workpools`, with `NativeWorkpoolBackend` and `TaskEngine` written as
  struct literals), so the consumer seam has to exist when `from_engine` returns and may not change
  those signatures. `from_engine` therefore returns `SpawnPolicyAdmission` around the manager
  admission once the component has published its tracker, and the admission exposes that policy
  through a defaulted `WorkpoolAdmission::spawn_policy` hook so the backend applies the same one the
  engine will. The hook lands with the executor part 2; until then this branch does not compile.
- **Dispatch compares plan files, not prompts.** The stored agent was enforced when the pool was
  created. Dispatch re-runs the policy and, when it forces a prompt, accepts it only if that prompt
  names the same canonical plan file as the stored one (`canonicalize(cwd/path)` on both); a plan
  that was removed, swapped, or linked out of the project is refused, and so is a stored prompt
  that names no plan at all (a pool created before this change).
- **Recovered pools wait for the session replay.** `maho-cli` recovers every pool while registering,
  before the session start replays the tracker. A pool whose agent reads session state (an
  invocation condition or a plan-review interaction policy) is held while its session has not been
  replayed: the turn is not admitted, the item stays queued, and the session's attach after the
  replay schedules the pool again, where the policy decides on restored state. Without the hold
  such an item would be refused fail closed and stay failed for good. Pools of other agents,
  including every category pool, dispatch exactly as before.

## Tests

| behavior | test (`crates/omo/components/maho-omo-task/tests/`) |
|---|---|
| creation refused | `spawn_policy_consumers.rs`: `tool_create_refuses_a_plan_gated_agent_before_kernel_tools_resolve`, `tool_create_refuses_a_plan_that_does_not_exist_in_the_cwd`, `tool_create_keeps_a_legacy_policy_effective`, `enforcement_needs_a_cwd_only_for_agents_that_resolve_a_plan_path` |
| resume refused | `resumed_dispatch_refuses_a_plan_that_disappeared_meanwhile`, `resumed_dispatch_refuses_a_session_that_never_asked_for_plan_review`, `resumed_dispatch_refuses_a_stored_prompt_that_names_no_plan` |
| valid cwd admitted | `tool_create_resolves_kernel_tools_and_stores_the_policy_enforced_agent`, `resumed_dispatch_admits_the_plan_in_the_pools_own_cwd`, `resumed_dispatch_accepts_the_same_plan_named_through_an_alias`, `dag_node_policy_reads_the_component_cwd_when_the_node_spawns` |
| symlink escape refused (unix) | `tool_create_refuses_a_plan_symlinked_out_of_the_project`, `resumed_dispatch_refuses_a_plan_symlinked_out_of_the_project` |
| cwd-less methods keep delegating | `dag_node_policy_keeps_a_legacy_policy_effective`, `legacy_policy_refuses_a_dispatch_through_the_cwd_aware_seam`, `tool_create_keeps_a_legacy_policy_effective` |
| replay hold for recovered pools | `a_recovered_plan_pool_waits_for_the_session_replay_instead_of_failing`, `a_governed_pool_waits_for_the_session_replay_and_is_forwarded_after`, `a_plain_subagent_pool_never_waits_for_the_replay`; `skill_invocation_tracker.rs`: `replay_marks_a_session_until_it_shuts_down` |
| initialization order | `registered_component_composes_the_workpool_admission_over_its_tracker` |
| forwarding of the admission's other methods | `the_policy_aware_admission_forwards_what_it_does_not_decide` |

Verification: `rustfmt --edition 2024` and `cargo fmt --all --check` locally; build, clippy and the
test shards run on GitHub Actions only.
