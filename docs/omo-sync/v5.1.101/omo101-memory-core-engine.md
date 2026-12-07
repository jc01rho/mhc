# omo v5.1.101 memory-core sync engine

Comparison: `v5.1.90` (`51654f5f7f2b1423634463eda90f451108337397`) to
`v5.1.101` (`f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e`), restricted to
`packages/memory-core/src/sync/engine/**`.

This is an in-progress ledger, not a claim that the whole engine is ported.
The source diff contains 50 changed files; the recorded increments cover the
shared account/engine contract, safe working-file reads, batch sizing, shutdown,
and part of held and offline status. Status integration and CI are pending.
The remaining files and behavior are still under review.

| Upstream path | Rust path | Verdict | Evidence or remaining work |
| --- | --- | --- | --- |
| `ports.ts` | `crates/omo/memory-core/src/sync/engine/ports.rs` | partial | Adds `server_inconsistent` and the sealer's byte-budget methods, now consumed by push. Account-side implementations are owned by the account track. |
| `batches.ts` | `crates/omo/memory-core/src/sync/engine/batches.rs`, `batches_tests.rs` | partial | Uses the supplied record cost and limit, including padded base64 lengths, and holds an oversized key and its later ops while batching other keys. Indexed outbox integration remains open. |
| `push.ts` | `crates/omo/memory-core/src/sync/engine/push.rs`, `engine_push_shape_tests.rs` | partial | Uses the sealer's budget and leaves held keys pending. Segmented outbox and ownership checks remain open. |
| `engine-push-shape.test.ts` | `crates/omo/memory-core/src/sync/engine/open_tests.rs`, `batches_tests.rs`, `engine_push_shape_tests.rs` | partial | Covers UTF-8 sizing, padding, overflow, held keys and the real push path's sealer budget. Indexed outbox scenarios remain open. |
| `landing.ts` | `crates/omo/memory-core/src/sync/engine/landing.rs` | ported | Opens without following a leaf symlink or blocking on a FIFO on Unix, checks the opened descriptor, and retries interrupted operations. Rust retains its existing invalid-UTF-8 error behavior. |
| `landing.test.ts` | `crates/omo/memory-core/src/sync/engine/landing_tests.rs` | partial | Adds direct FIFO, symlink and socket cases plus an injected interrupted read; individual injected open-error cases still need coverage. |
| `local-capture.ts` | `crates/omo/memory-core/src/sync/engine/apply.rs` | partial | Capture uses the safe reader and holds edits before journaling when the framed record exceeds the budget. Queued-op rewind/adoption and joining behavior remain open. |
| `apply.ts` | `crates/omo/memory-core/src/sync/engine/apply.rs` | partial | Legacy adoption uses the safe reader and held keys defer rendering through durable owed records. Recorded render-path recovery remains open. |
| `legacy-cycle.ts` | `crates/omo/memory-core/src/sync/engine/legacy_cycle.rs` | ported | Filesystem refusals during legacy adoption skip that record instead of aborting the cycle; unrelated errors propagate. |
| `engine-capture-symlink.test.ts` | `crates/omo/memory-core/src/sync/engine/landing_tests.rs` | partial | The direct reader is covered; a capture-level FIFO replacement scenario is still required. |
| `engine-received-key-fifo.test.ts` | `crates/omo/memory-core/src/sync/engine/landing_tests.rs` | partial | The direct reader and existing landing FIFO checks are covered; the received-key end-to-end scenario remains open. |
| `engine.ts` | `crates/omo/memory-core/src/sync/engine/engine.rs`, `error.rs` | partial | Adds ordered cycle admission, cancellation cleanup, stopped errors, optional final local flush, held status and optional offline counts. Cycle logging, detailed status tracking and per-refusal notifications remain open. The caller-facing warning level needs the component integration. |
| `engine-deps.ts` | `crates/omo/memory-core/src/sync/engine/engine_deps.rs` | partial | The default batch limit follows the sealer. The per-refusal callback remains open. |
| `held.ts` | `crates/omo/memory-core/src/sync/engine/held.rs` | partial | Tracks captured and stuck keys, persists their fingerprints and exposes held details; queued-op rewind and adoption remain open. |
| `journal.ts` | `crates/omo/memory-core/src/sync/engine/journal.rs`, `journal_tests.rs` | partial | Stores held and owed records and versions optional offline counts. Indexed outbox and recorded render-path recovery remain open. |
| `engine-offline-count.test.ts` | `crates/omo/memory-core/src/sync/engine/engine_offline_tests.rs`, `journal_tests.rs` | partial | Covers old-count migration, zero and nonzero catch-up counts, idle preservation and later online updates using two devices. Remaining upstream cases and CI are open. |
| `engine-oversized-item.test.ts` | `crates/omo/memory-core/src/sync/engine/engine_oversized_tests.rs`, `held_tests.rs` | partial | Covers held capture, other-key progress, paused status and a remote edit deferred while local work is held. Remaining upstream cases and CI are open. |
| `engine-oversized-legacy.test.ts` | `crates/omo/memory-core/src/sync/engine/engine_oversized_tests.rs` | partial | Covers preserving oversized queued ops as stuck while other keys push. Rewinding recoverable old queued ops remains open. |
| `open.ts` | `crates/omo/memory-core/src/sync/engine/open.rs` | partial | `close_with_flush` retains the existing `close` API and releases the lease after an unsuccessful stop. Clock injection and service-refusal callbacks remain open. |
| `engine-stop-flush.test.ts` | `crates/omo/memory-core/src/sync/engine/engine_stop_tests.rs` | partial | Covers missed notifications, pending debounce, no-op and no-flush shutdown, retry and journal retention on failure. Warning-level delivery remains dependent on the component integration. |
| `engine-harness-dispose.test.ts` | `crates/omo/memory-core/src/sync/engine/engine_stop_tests.rs`, `open_tests.rs` | partial | Covers admitted cycles, cancellation and post-stop refusal. Full harness disposal and directory cleanup remain open. |
| `engine-harness.test-support.ts` | `crates/omo/memory-core/src/sync/engine/engine_test_support.rs` | partial | Provides real temporary Git repositories and device stores with a controllable transport for shutdown tests; the rest of the upstream harness remains open. |
| `fake-crypto.test-support.ts` | `crates/omo/memory-core/src/sync/engine/engine_fake_server.rs` | partial | The local fake supplies per-record and batch costs for engine scenarios; it is not the production wire encoder. |
