# omo v5.1.101 memory-core sync engine

Comparison: `v5.1.90` (`51654f5f7f2b1423634463eda90f451108337397`) to
`v5.1.101` (`f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e`), restricted to
`packages/memory-core/src/sync/engine/**`.

This is an in-progress ledger, not a claim that the whole engine is ported.
The source diff contains 50 changed files; the recorded increments cover the
shared account/engine contract and safe working-file reads. The remaining
files and behavior are still under review.

| Upstream path | Rust path | Verdict | Evidence or remaining work |
| --- | --- | --- | --- |
| `ports.ts` | `crates/omo/memory-core/src/sync/engine/ports.rs` | partial | Adds `server_inconsistent` and the sealer's byte-budget methods. Their compatibility defaults match the current wire encoder; the batcher still needs to consume the budget. Account-side implementations are owned by the account track. |
| `engine-push-shape.test.ts` | `crates/omo/memory-core/src/sync/engine/open_tests.rs` | partial | Tests default UTF-8 record sizing and overflow. The upstream batching scenarios remain to be ported with the batcher. |
| `landing.ts` | `crates/omo/memory-core/src/sync/engine/landing.rs` | ported | Opens without following a leaf symlink or blocking on a FIFO on Unix, checks the opened descriptor, and retries interrupted operations. Rust retains its existing invalid-UTF-8 error behavior. |
| `landing.test.ts` | `crates/omo/memory-core/src/sync/engine/landing_tests.rs` | partial | Adds direct FIFO, symlink and socket read cases; the upstream injected-interruption cases still need an equivalent test at this boundary. |
| `local-capture.ts` | `crates/omo/memory-core/src/sync/engine/apply.rs` | partial | Capture uses the safe reader and skips filesystem refusals. The budget and held-item changes remain open. |
| `apply.ts` | `crates/omo/memory-core/src/sync/engine/apply.rs` | partial | Legacy adoption uses the safe reader; recorded render-path recovery remains open. |
| `legacy-cycle.ts` | `crates/omo/memory-core/src/sync/engine/legacy_cycle.rs` | ported | Filesystem refusals during legacy adoption skip that record instead of aborting the cycle; unrelated errors propagate. |
| `engine-capture-symlink.test.ts` | `crates/omo/memory-core/src/sync/engine/landing_tests.rs` | partial | The direct reader is covered; a capture-level FIFO replacement scenario is still required. |
| `engine-received-key-fifo.test.ts` | `crates/omo/memory-core/src/sync/engine/landing_tests.rs` | partial | The direct reader and existing landing FIFO checks are covered; the received-key end-to-end scenario remains open. |
