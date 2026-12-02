# omo v5.1.84..v5.1.90 sync

Range: oh-my-openagent `8dbccd12842f` (v5.1.84) to `51654f5f7f` (v5.1.90).

This round is a **first pass**, not a complete sweep of the range. It ports the defects that break a
running session or a shipped artifact today, and records the rest of the range as open scope with real
counts so the next round starts from measurement instead of a guess.

## The range

`git log --no-merges v5.1.84..v5.1.90` is 2027 commits; `--merges` is 1127. Most of them are CI,
release stamping, docs and test-audit work with no Rust counterpart. The areas that carry behavior:

| area | non-merge commits |
|---|---:|
| `packages/omo-senpi` | 781 |
| `packages/senpi-task` | 265 |
| `packages/omo-native` | 243 |
| `packages/memory-core` | 130 |
| `packages/omo-codex` | 27 |
| `packages/thread-address-core` | 2 |
| `changes` (changelog only) | 296 |

v5.1.85 is not a tag on this history: the releases are 5.1.84, 5.1.86, 5.1.87, 5.1.88, 5.1.89, 5.1.90.
The 5.1.85 work is inside the same span.

## Verdicts this round

| upstream PR | verdict | mhc location or reason |
|---|---|---|
| #15259 `02e34a48cb` | port | `crates/omo/components/maho-omo-telemetry/src/omo_native_notice.rs`: the first-run consent question is asked only when `ctx.mode == ExtensionMode::Tui`. An RPC session binds a real UI whose confirm is forwarded to a client that cannot answer while `open_session` is still pending, so asking there held the open forever (#15213, #15196); print/json sessions have a no-op confirm that answers `false`, which recorded a decline nobody gave. Tests: `an_rpc_session_asks_nothing_and_writes_no_marker`, `a_print_session_asks_nothing_and_records_no_decline`. |
| #15257 `3cdc85a2fa` | port | `crates/omo/components/maho-omo-memory/src/{policy_guard,index,wiring}.rs`. Registration moved from `after_bind` to `MemoryComponent::register` at extension load, driven by a `BoundContextResolver` that reads the active session's context on every call (`active_session: Mutex<Option<String>>` plus the existing `sessions` map, mirroring upstream's `activeSession.current`). The three holes this closed: memory was open before the first bind, open for a resume-conflict session that never binds, and after a shutdown the previous session's frozen policy kept being enforced until the next bind replaced it. `MemoryPolicyRegistration::Unbound` is gone; unbound now denies both areas under the memory root and allows everything outside, including the memory root itself. Roots are cached by `(identity_paths.root, durable_root)` so a rebind recomputes them. Tests: `unbound_policy_denies_both_memory_areas_and_allows_everything_outside`, `registration_without_the_policy_api_is_unsupported_bound_or_not`, `policy_registered_before_bind_denies_memory_then_carves_out_the_bound_identity` (before bind, after bind, after shutdown), `rebinding_to_another_identity_moves_the_carve_out`, `bound_context_follows_the_active_session_binding`. |
| #15341 `667df55ed9` | ported | No code change was needed. Upstream's bug was Node's JS `realpathSync`, which keeps names like `RUNNER~1`; the fork already uses `std::fs::canonicalize`, which on Windows is the native resolution that expands short names, and the host canonicalises request paths with the same call. Two tests now pin it: `unbound_areas_contain_targets_under_the_canonical_memory_root` and `unbound_areas_under_a_symlinked_memory_root_match_canonical_targets` (unix). |
| #15343 `c18142c344`, #15348 `8a8cc0fc75`, #15344 `60229c6729`, #15476 `7da51df9f5`, #15460 `f94dd64dfe`, #15461 `4e0eb720e5`, #15511 `85c86ee71b`, #15512 `b838f04810` | n/a | CI matrix shape, release proof contract and lint ratchet on the upstream repo's own workflows. mhc runs its own `.github/workflows/ci.yml` and its own shards; there is nothing to port, and this repo's CI surface is out of scope for a port track by standing rule. |
| #15507 `bd77fa4217`, #15534 `fa4727c923` | n/a | Dead-export sweeps (`knip`) over TS package entry points. A Rust crate has no equivalent unused-export surface. |
| #15518 `c32947c191`, #15517 `53204a170d`, #15152 `a20b090857`, #15458 `891d68cc18`, #15493 `6a9b720512`, #15398 `c9a3134f8d`, #15396 `88c0460dc6`, #15465 `e4c9a9afd8`, #15466 `072a8f3216`, #15397 `97bba5523e`, #15403 `959fbeeae8`, #15380 `641700784e` | n/a | npm publish, release stamping and SDK golden version masking. mhc releases through `.github/workflows/release.yml` and `tools/package-native.mjs`; the npm surface does not exist here. |
| #15089 `351ae73882` | ported | The omowright pin this PR carries is `0.3.13`, which this branch pins in `PINS.md`-adjacent artifacts, `assets/omo-latest/manifest.json`, `PROVENANCE.md`, `MIT-SKILLS.md`, `README.md` and `tools/package-native.mjs`. |
| #15088 `351ae73882` parent | n/a | The upstream `omowright 0.3.5` bump is superseded by the 0.3.13 pin above. |

## Open scope

The behavior-carrying part of the range that this round did not judge, by area, with the counts above.
Each row is a candidate ledger for the next round; none of it is claimed as ported.

| area | open | why it is not closed |
|---|---:|---|
| `packages/omo-senpi` | 781 | The largest surface: components, skills, tools and the extension host. Needs area ledgers, not one sweep. |
| `packages/senpi-task` | 265 | Task supervisor, DAG scheduling, category dispatch. Partly touched this round (`host_prewarm_intent` already present). |
| `packages/omo-native` | 243 | The native host/session client. Overlaps the `maho-omo-remote` surface another track owns. |
| `packages/memory-core` | 130 | Only the filesystem-policy defect was closed this round. |
| `packages/omo-codex` | 27 | Codex compatibility surface; mhc has no Codex port. |

## Open scope

Every changelog entry of the range that is still unjudged, one row each, lives in
[open-scope.md](open-scope.md). That file is the measurement this round deferred; a later round moves
each row to `port`, `ported` or `n/a` and only then moves the `PINS.md` `oh-my-openagent` row to
`51654f5f7f`.
