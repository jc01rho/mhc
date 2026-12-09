# omo v5.1.90..v5.1.101 senpi-task sync (core-updates, task part)

Range: oh-my-openagent `51654f5f7f` (v5.1.90) to `f266518aa6` (v5.1.101), `packages/senpi-task` only:
48 changed files, +1,253/-147, from 34 non-merge commits plus two merge-carried fixes (#11856 via
`a8c3331ba4`/`e37b66a641`, #10399 via `65d87c44b2`). Measured on the blobless mirror with
`git diff v5.1.90 v5.1.101 -- packages/senpi-task`; the commit column comes from
`git log v5.1.90..v5.1.101 -- <file>`.

Rust counterpart: `crates/omo/senpi-task`. This track edits only that crate and this ledger; any
wiring a change needs in another crate is listed under "Cross-crate follow-ups" for the
core-updates lead instead of being edited here.

Verdicts: `ported` (the fork now does what upstream does), `port` (open in this track, lands in
its next PR), `gap` (upstream extends a predecessor the fork never ported), `cross-crate` (the
fork's counterpart lives in another crate), `n/a` (no fork counterpart is meant to exist).

## Summary

| verdict | files |
|---|---:|
| ported | 14 |
| port | 13 |
| gap | 4 |
| cross-crate | 7 |
| n/a | 10 |
| total | 48 |

## Files

| # | upstream file (`packages/senpi-task/`) | commits | verdict | fork target / reason |
|---|---|---|---|---|
| 1 | `changes.md` | `32d7fc2002` | n/a | upstream changelog fragments; this ledger records the fork's verdicts |
| 2 | `package.json` | `1f1629d071`, `3f5c3e41fd`, `04ee170d32`, `6ed38b95d3`, `4b1b5d4f76`, `a1c27c74a4`, `af9a17f742` | n/a | senpi peer pin 2026.11.30-3 -> 2026.12.6; the fork's senpi pin lives in PINS.md and the senpi sync track, not in this crate |
| 3 | `src/category/builtins.ts` | `0df43d676d` | port | #16240 newer GA family members open a gate: `crates/omo/senpi-task/src/category/builtins.rs` `provider_serves_model` adds `newest_family_model_on_provider`, which lands with model-core PR #170; next PR of this track |
| 4 | `src/category/category-routing-policy.test.ts` | `3f81693ce8` | ported | #15919 per-lane Qwen rungs in `crates/omo/senpi-task/src/category/category_tests.rs` (routing policy table) |
| 5 | `src/category/fallback-chains.test.ts` | `3f81693ce8` | ported | #15919 in `crates/omo/senpi-task/src/category/chains_tests.rs` (mirrored fallback table) |
| 6 | `src/category/fallback-chains.ts` | `3f81693ce8` | ported | #15919 `crates/omo/senpi-task/src/category/fallback_chains.rs`: the unspecified-low `qwen3.8-max-preview` rung becomes `qwen3.8-max` at xhigh on the Qwen token plan lanes and high on the Alibaba token plan lanes; the engine catalog (`crates/maho-ai/data/models.json`) serves `qwen3.8-max` on both |
| 7 | `src/category/family-rungs.test.ts` | `0df43d676d` | port | #16240 category-resolution integration cases remain open: newer GA family member wins with and without the pinned member, a newer member opens the gate, exact-tier lanes do not cross tiers, and a user-pinned model remains literal. These exercise `category/resolver.rs` through `delegate-core::resolve_model_for_delegate_task`; model-core #170 alone does not implement delegate-core's family selection and `literalRungs` handling. Add and run the cases after the delegate-core dependency lands; its owner and PR are being confirmed. |
| 8 | `src/category/unspecified-low-chain.test.ts` | `3f81693ce8` | ported | #15919 `crates/omo/senpi-task/src/category/chains_tests.rs` `FULL_UNSPECIFIED_LOW` |
| 9 | `src/dag/recovery-nonblocking.test.ts` | `6cbc5b3afd` | gap | fixture isolation from a live pid 9001 plus a case for the node-control holder rule (`liveForeignHolder`, v5.1.85 run-lease). The fork's `crates/omo/senpi-task/src/dag/node_control_context.rs` `owned_record` checks only the run id, the open v5.1.90 rows 98-110; the in-range change carries no behaviour of its own |
| 10 | `src/lifecycle/__fixtures__/real-cold-revive.ts` | `2655969275` | n/a | #9766 keeps a real senpi child's TMPDIR inside the test root; the fork has no real-engine cold-revive fixture |
| 11 | `src/manager/__fixtures__/model-chain-engines.ts` | `229bac813e`, `2655969275` | n/a | #9766 keeps a real socket host's temp files inside the test root; no real-engine host fixture in the fork |
| 12 | `src/manager/interrupted-turn-blocker.test.ts` | `a8c3331ba4` | ported | #11856 lifecycle-row cases in `crates/omo/senpi-task/src/manager/interrupted_turn_tests.rs`. Not carried: the `sessionTailContinuationBlocker` half (senpi#3266 was never ported) and the "unknown custom row keeps the tail undecided" case, because the fork's reader skips every non-message row by design (pre-range) |
| 13 | `src/manager/interrupted-turn.ts` | `a8c3331ba4`, `e37b66a641` | ported | #11856 already holds: `crates/omo/senpi-task/src/manager/interrupted_turn.rs` `read_last_message_line` skips every non-message row, so the `session-lifecycle`, `work-custody` and `child-lifecycle` rows never hide the interrupted turn |
| 14 | `src/manager/manager.ts` | `3cd2086c56` | port | #12349 `ownedByLiveHost`: the predicate already exists inline in `crates/omo/senpi-task/src/manager/manager.rs`; next PR exposes it and routes it through the run-pause port |
| 15 | `src/manager/run-pause.ts` | `3cd2086c56` | port | #12349 a Stop never pauses a child another live host owns: `crates/omo/senpi-task/src/manager/run_pause.rs` `pause_task` handle-less branch; next PR (the port default keeps maho-omo-task compiling, its override is cross-crate) |
| 16 | `src/manager/start-failure.ts` | `ab3e24e6e3` | port | #11343 `model_context_too_small` start-failure wording; next PR together with the open_failed model refusal |
| 17 | `src/model-chain.ts` | `0df43d676d` | port | #16240 `crates/omo/senpi-task/src/model_chain.rs` `available_chain_candidates` prefers the newest GA family member; next PR, after model-core PR #170 |
| 18 | `src/pause/ports.ts` | `3cd2086c56` | cross-crate | #12349 `refused: owned_elsewhere` on the inherit receipt: the fork's parent-side receipt (`manager::run_pause::EngineInheritReceipt`) is read and built by maho-omo-task (`engine_run_pause.rs`, `run_pause_bridge.rs`); reported to the core-updates lead |
| 19 | `src/pause/registry.ts` | `3cd2086c56` | cross-crate | #12349 `owned_elsewhere` participant state and `ownerPid`: `PauseParticipant` literals live in maho-omo-task (`engine_run_pause.rs` x3, `dag_run_pause_source.rs`, `run_pause_bridge.rs`, `tests/pause_resume_runtime.rs`); reported |
| 20 | `src/pause/run-controller.ts` | `3cd2086c56` | cross-crate | #12349 resume keeps a live-owned child `owned_elsewhere` instead of lost: depends on the registry state above; reported |
| 21 | `src/runners/builtin-chain-thinking-level.test.ts` | `0df43d676d`, `3f81693ce8` | ported | #15919 rows in `crates/omo/senpi-task/src/category/chains_tests.rs` (`the_qwen_rung_runs_the_ga_model_at_each_lanes_highest_accepted_level`). The #16240 `zai/glm-5.4` row follows the family rungs (next PR); the real-catalog harness itself has no fork counterpart |
| 22 | `src/runners/explicit-pin.integration.test.ts` | `5b6f5f265d` | n/a | report-first / launch-first ordering around `START_REPORT_WINDOW_MS` (#10042): the fork's start returns after the launch settles and has no start-report window; real-engine harness |
| 23 | `src/runners/in-process-access-terminated-error.test.ts` | `6ed38b95d3` | n/a | senpi #7990 adds `scope: "turn"` to the engine's `retry_fallback_applied` event; an engine field from the senpi pin, not read by the fork's `manager/runtime_fallback_event.rs` |
| 24 | `src/runners/in-process/__fixtures__/bridge-run.ts` | `eb9f2c2270` | n/a | opens the lazy codemode bridge before the #9413 teardown checks; the fork has no in-process bridge teardown fixture |
| 25 | `src/runners/in-process/child-handle.ts` | `ab3e24e6e3` | port | #10879 `RunnerFailure.model_budget`; next PR |
| 26 | `src/runners/rpc-host-input-identity.test.ts` | `a94837f461`, `d9ec533e30`, `79fbb48c40` | n/a | #10399 slow-launch rows need a start that answers `starting` before the launch settles (#10042), which the fork does not have; the steering half is ported (`steering/pending-steering.ts` row) |
| 27 | `src/runners/rpc-host-open-refusal.test.ts` | `ab3e24e6e3` | port | #10879 three cases; next PR, through the manager's `FakeRunner` hook (the fork has no fake host world) |
| 28 | `src/runners/rpc-host/__fixtures__/fake-host-wire.ts` | `ab3e24e6e3` | port | #10879 per-model open refusal; next PR (replaced by a `FakeRunner` hook in the fork's manager tests) |
| 29 | `src/runners/rpc-host/__fixtures__/host-world.ts` | `ab3e24e6e3` | port | #10879 planner option; next PR (the fork's manager harness already takes a planner) |
| 30 | `src/runners/rpc-host/handle-liveness-reconnect.test.ts` | `99c08af5a6` | n/a | #11784 names the gate that never settled; a test-harness diagnostic for a reconnect case the fork's `runners/rpc_host/handle_liveness_tests.rs` does not carry |
| 31 | `src/runners/rpc-host/host-refusal.ts` | `47d90f238c`, `e3f00f9e3c`, `84a79fb950`, `13048621c1` | cross-crate | #16235 a refused challenge (`host_overloaded`, `host_unavailable`) is a refusal, not an identity failure, with one redial: the handshake lives in `crates/maho-rpc` (`socket_auth.rs`, `host_probe.rs`) and the opener assembly in `crates/maho-cli/src/cli/task_host.rs`; reported |
| 32 | `src/runners/rpc-host/open-session.ts` | `ab3e24e6e3` | port | #10879 an open refusal naming the requested model becomes `model_unavailable` and walks the chain; next PR |
| 33 | `src/runners/rpc-host/session-wire.ts` | `ab3e24e6e3` | port | #10879 `readModelRefusal` (start-budget wording, `model_unavailable` reason); next PR in `crates/omo/senpi-task/src/runners/rpc_host/session_open.rs` |
| 34 | `src/runners/rpc-host/socket-auth-refusal.test.ts` | `84a79fb950`, `050b696e07`, `13048621c1` | cross-crate | #16235 cases belong with the maho-rpc handshake; reported |
| 35 | `src/runners/rpc-host/socket-auth.ts` | `47d90f238c`, `13048621c1` | cross-crate | #16235 pre-admission refusal check; maho-rpc; reported |
| 36 | `src/runners/rpc-host/socket-client.ts` | `e3f00f9e3c`, `84a79fb950`, `13048621c1`, `5145427225` | cross-crate | #16235 overloaded redial and #15636 caller abort / spent budget: the socket client is maho-rpc's; reported |
| 37 | `src/state/start-failure.ts` | `ab3e24e6e3` | port | #10879 `model_context_too_small` reason; next PR |
| 38 | `src/steering/pending-steering-empty-drain.test.ts` | `65d87c44b2` | ported | #10399 `crates/omo/senpi-task/src/steering/engine_tests.rs`: a send right after `notify_started` over an empty queue steers the live child; a queue of pool assignments stays queued |
| 39 | `src/steering/pending-steering.ts` | `a94837f461`, `79fbb48c40` | ported | #10399 `crates/omo/senpi-task/src/steering/engine.rs` `notify_started`: only non-workpool entries are deliverable, so a launch over nothing deliverable sends nothing (the fork has no drain-ordering guard, so the queued-behind-nothing race cannot occur) |
| 40 | `src/tools/task/execute-plan-review-contract.test.ts` | `78274d5d30`, `b4036f2252`, `961631097f` | ported | #10837/#11728 `crates/omo/senpi-task/src/tools/task/execute_plan_review_contract_tests.rs`: explicit untouched plan reviewed, missing / outside / aliased (unix) / traversal plans refused, two paths refused, worktree-recorded plan kept. Not carried: the case that checks the test's own canonical() helper |
| 41 | `src/tools/task/execute-single.ts` | `961631097f` | ported | #10837 `crates/omo/senpi-task/src/tools/task/execute_single.rs` passes `ctx.cwd` |
| 42 | `src/tools/task/execute.ts` | `3610491d8e`, `961631097f`, `6750dfd80a` | ported | #10837 `crates/omo/senpi-task/src/tools/task/execute.rs` passes `ctx.cwd`; 6750dfd80a (#11628) was reverted by 3610491d8e and nets to zero between the tags |
| 43 | `src/tools/task/plan-review-contract.ts` | `78274d5d30`, `961631097f` | ported | #10837 `crates/omo/senpi-task/src/tools/task/plan_review_contract.rs`: an explicit path is the target or a denial, never swapped; two paths are denied. The cwd-less `plan_review_contract_outcome` (still called by maho-omo-task) resolves against the process working directory until that caller adopts `plan_review_contract_outcome_in` |
| 44 | `src/tools/task/spawn-policy.ts` | `961631097f` | ported | #10837 `crates/omo/senpi-task/src/tools/task/spawn_policy.rs` `evaluate_spawn_policy_in` and the defaulted `SpawnPolicyDeps::plan_review_contract_outcome_in`; `evaluate_spawn_policy` keeps its arity for maho-omo-task's DAG node policy |
| 45 | `src/tools/workpool.ts` | `961631097f` | gap | #10837 threads cwd into the workpool spawn policy, which the fork never ported: `manager/workpool_admission.rs` `authorize_spawn` ignores the agent and runs only session admission |
| 46 | `src/workpool/engine.ts` | `961631097f` | gap | same predecessor gap as `tools/workpool.ts`: `workpool/engine.rs` has no spawn-policy hook to receive a cwd |
| 47 | `src/workpool/types.ts` | `961631097f` | gap | `WorkpoolSpec.start` gains a required cwd only for the absent policy check; the fork's `ManagerStartSpec` already carries `cwd: Option<String>` |
| 48 | `src/workpool/worker-kernel-tools.test.ts` | `78274d5d30`, `961631097f` | n/a | fixture update for the required cwd above; the fork's worker kernel tool tests build `ManagerStartSpec` with defaults |

## Cross-crate follow-ups (for the core-updates lead)

1. **#10837 plan-review cwd.** `crates/omo/components/maho-omo-task/src/skill_invocation_tracker.rs`
   should override `SpawnPolicyDeps::plan_review_contract_outcome_in` and call
   `senpi_task::tools::task::plan_review_contract::plan_review_contract_outcome_in(.., cwd)`;
   `dag_engine.rs` `dag_node_spawn_policy` should call `evaluate_spawn_policy_in` with the
   component cwd (upstream `omo-senpi` `components/task/index.ts` passes `cwd`). Until then the
   cwd-less entry points resolve an explicit plan path against the process working directory.
2. **#12349 owned_elsewhere.** maho-omo-task's `ManagerRunPausePorts` overrides the run-pause
   port's live-owner check, and the `owned_elsewhere` participant state plus `owner_pid` need the
   six `PauseParticipant` literals in maho-omo-task updated in the same change.
3. **#16235 / #15636 RPC host handshake.** The refused-challenge classification
   (`auth_required` returned, `host_overloaded`/`host_unavailable` as a refusal with one redial
   inside the call budget) and the caller-abort / spent-budget checks belong to
   `crates/maho-rpc` (`socket_auth.rs`, `host_probe.rs`) and `crates/maho-cli/src/cli/task_host.rs`.

## Next PR of this track

#16240 newest GA family members (after model-core PR #170 merges), #10879/#11343 model refusal on
open_session, and the in-crate half of #12349.

For #16240, the category resolution path additionally depends on the upstream
`delegate-core` `model-selection.ts` changes for newest GA family selection and `literalRungs`.
The fork's `crates/omo/senpi-task/src/category/resolver.rs` calls
`delegate-core::resolve_model_for_delegate_task`, so neither the model-core helper nor the
category gate alone establishes the end-to-end behaviour. The delegate-core owner, PR, and
landing sequence after #170 are not yet confirmed. Keep the five category-resolution cases above
open until the delegate-core change is available and the integration tests pass against it.
