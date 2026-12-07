# omo v5.1.101 memory-core sync engine

Comparison: `v5.1.90` (`51654f5f7f2b1423634463eda90f451108337397`) to
`v5.1.101` (`f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e`), restricted to
`packages/memory-core/src/sync/engine/**`.

This is an in-progress ledger, not a claim that the whole engine is ported.
The source diff contains 50 changed files; this first increment supplies the
shared account/engine contract. The remaining files and behavior are still
under review and must be recorded in subsequent increments.

| Upstream path | Rust path | Verdict | Evidence or remaining work |
| --- | --- | --- | --- |
| `ports.ts` | `crates/omo/memory-core/src/sync/engine/ports.rs` | partial | Adds `server_inconsistent` and the sealer's byte-budget methods. The defaults are checked against the real binary encoder and receiver; the batcher still needs to consume the budget. Account-side implementations are owned by the account track. |
| `engine-push-shape.test.ts` | `crates/omo/memory-core/src/sync/engine/ports_tests.rs` | partial | Compares UTF-8 record sizing and the size boundary with the real encoder and receiver. The upstream batching scenarios remain to be ported with the batcher. |

Downgrade risk: once `server_inconsistent` is written to a journal, an older
build that does not recognize this variant rejects that state rather than
silently mapping it to another refusal. This increment does not migrate old
readers; the account integration must account for mixed-version operation.
