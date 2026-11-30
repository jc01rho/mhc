# Upstream wave port: Indosaram/mhc `986a1849e`, crate by crate

The 2026-11-29 merge of `upstream/main` (`986a1849e`) had 405 conflicts because upstream ported the
Momentum96 PR stack (waves 1-5: P3 tools core split and machine-ops, P4 kill-guard, P5 terminal
background work, P6 codemode and MCP, P7 agent durable store and execution ledger, P8 store-first core
sessions, P9 RPC host daemon, P10 task/team-core/thread tools/cold wake) over areas the fork had already
ported from omo v5.1.83-84. PR #133 kept the fork tree and recorded `upstream/main` as the second parent;
the wave implementations are ported in slices onto the track branch `task/upstream-merge-20261129`.

Rules for every slice: where both sides ported the same thing, the fork's newer port wins and only the
upstream-only part lands on top; upstream's public API names are kept, because the later slices bring
upstream code that calls them; a crate outside the slice gets only the call-site edits it needs to compile.

| slice | crates |
|---|---|
| 1 | `maho-machine-ops`, `maho-agent` |
| 2 | `maho-core` |
| 3 | `maho-tools`, `maho-ext-api`, `maho-ext-host`, `maho-codemode` |
| 4 | `maho-rpc` |
| 5 | `memory-core`, `senpi-task`, `team-core` |
| 6 | `maho-omo-gateway` and the omo components |

## Slice 1: `maho-machine-ops` and `maho-agent`

### `maho-agent`

- **Upstream-only, taken as is:** `conformance/`, `durable/`, `egress/`, `execution/` (all but
  `chain_count.rs`), `transport/`, `testing/`, `public_entry.rs`, `proxy_event_reducer.rs`,
  `read_folders.rs`, `step_commit.rs`, `stream_keepalive.rs`, `harness/execution/tool_host_call.rs`,
  `tests/*_s06.rs`, `parity.d/59870.md`, `parity.d/59911.md`, and every file only upstream changed
  (`Cargo.toml`, `proxy.rs`, `tool_arguments.rs`, `tool_name_alias.rs`, the harness runtime and execution
  files, `tests/main.rs`, `tests/agent_loop.rs`, ...).
- **Changed on both sides, three-way merged onto upstream:** `agent.rs`, `agent_loop.rs`, `types.rs`,
  `lib.rs`, `harness/context.rs`, `harness/env/nodejs.rs`, `harness/compaction/compaction.rs`,
  `harness/runtime/lane.rs`, `harness/runtime/drive/{generation,structural}.rs` and four harness tests.
  - `Agent::run_claimed_queue` keeps upstream's `Result<(), AgentLoopError>` and the fork's reset of the
    parked follow-ups (omo#14428).
  - `Agent::run_with_lifecycle`: upstream returned early when the loop failed with `Err`; it is an
    `if/else` now, so the fork's follow-up parking also runs after a loop error (that run also ends in an
    error-stop assistant message).
  - `with_session_cwd` takes upstream's `Option<&str>`; the fork's callers compile unchanged.
  - The `list_dir` race keeps the fork's `to_file_error(..).code == NotFound` test.
  - The fork's test that ran `run_agent_loop` without using its result now unwraps the new `Result`.
- **Fork kept over upstream:** `execution/chain_count.rs` is the fork's port (safe-integer bound,
  `3.0` accepted as `3`, `NotAChainCount`, `MalformedChainCount`) at upstream's path; upstream's
  `ChainCountError` and `ChainCountLimitError::reason()` were not taken, and the chain count case of
  `tests/execution_s06.rs` asserts the fork's error types.
- **Outside the slice:** `maho-ai` gains `StreamOptions.on_transport_activity` and
  `OnTransportActivity` (upstream's shape; the loop's keep-alive reads it, no provider calls it yet, as
  upstream); five `maho-core` `AgentContext` literals get `system_prompt_stable_prefix: None`, as upstream
  wrote them; `maho-rpc` imports the chain count from the crate root.

### `maho-machine-ops`

Both sides created this crate. Upstream's is the whole `packages/machine-ops` at senpi `v2026.11.19-5`
(files, policy, process, info, conformance suite) and is what `maho-tools` and `maho-rpc` call in the
later slices, so it is taken whole. The fork's was the file and policy part plus senpi#7158 (`v2026.11.23`),
which upstream lacks: upstream's `canonicalize_filesystem_path` resolves on `spawn_blocking` under a
deadline, so a wedged automount still keeps a blocking-pool thread forever (senpi#7157).

- **Fork-only, rewired onto upstream:** `files/{mount_table,automount_trigger,automount_realpath}.rs`; the
  trigger branches of senpi#7158 in `policy/filesystem.rs` (`canonicalize_filesystem_path`) and
  `files/mutation_queue.rs` (the queue key); `real_path.rs` (`spawn_path_in`, the confinement of
  `rpc/machine-op/real-path.ts` with its automount branch); `node_path.rs` as a private helper.
- **Fork-only, dropped:** `cancel.rs` (upstream's `AbortSignal`/`CancelSignal`), `files/path_lock.rs`
  (upstream's full `mutation_queue.rs`), `tests/files.rs` (upstream's `tests/conformance/files.rs`),
  `parity.d/5179.md` (upstream's `9830.md`).
- **Tests on upstream's API:** `tests/automount_trigger.rs`, `tests/automount_trigger_unix.rs` (unix only),
  `tests/path_escape.rs` (the escape matrix; the two deadline cases that used the fork-only
  `canonicalize_filesystem_path_with` seam now test `realpath_without_open_strict` directly).
- **`maho-pty`:** upstream's two test fixes (a ready handshake instead of `sleep 0.2`).

### Left for later slices

- `Agent::new` now defaults the prepared tool pipeline with an in-memory batch store; upstream's
  `maho-core` wiring of it (`create_prepared_tool_host`, the cursor exec bridge, the execution scope getter,
  the stream keep-alive setting) comes with slice 2.
- Upstream's `maho-rpc/src/machine_op/real_path.rs` (slice 4) lacks the senpi#7158 automount branch: call
  `maho_machine_ops::spawn_path_in` or port that branch there.
