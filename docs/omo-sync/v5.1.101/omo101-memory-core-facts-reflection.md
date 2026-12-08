# omo v5.1.90..v5.1.101: memory-core facts and reflection

The scope is the corresponding files in
`git diff v5.1.90 v5.1.101 -- packages/memory-core`. Other memory-core
subdirectories are judged in their own slice ledgers and the track ledger.

| Upstream path | Verdict | Rust path or reason |
|---|---|---|
| `bunfig.toml` | n/a | Bun test preload only; the Rust crate does not run through Bun. |
| `knip.workspace.jsonc` | n/a | TypeScript unused-export configuration, not a Rust runtime contract. |
| `src/facts/person-routing.ts` | ported | `crates/omo/memory-core/src/facts/person_routing.rs` and `mutation_plan.rs`: retain explicitly connected aliases, preserve protected cards and use the canonical human path. The existing people-disabled privacy divergence remains. |
| `src/facts/extraction-person-aliases.test.ts` | ported | `crates/omo/memory-core/src/facts/extraction_apply_tests.rs`: Git-backed alias chains, separate batches, identity content, protected cards, distinct people and primary-human provenance. |
| `src/recall/bm25-persist.test.ts` | n/a | The upstream change reuses an expensive 220-note Bun test fixture. `crates/omo/memory-core/src/recall/bm25_persist_tests.rs` uses small isolated temporary fixtures instead. |
| `src/reflection/reservation.ts` | gap | Existing `CompleteOptions { promote_pending: false }` preserves pending work on failed completion, but upstream `deferPending` also leaves successful journal state untouched and returns the existing reflection park state. Rust has no park-file implementation. The reflection slice owns this prerequisite and its tests; host shutdown admission belongs to the host component. |
| `src/reflection/assets/dream-persona.md` | ported | `crates/omo/memory-core/src/reflection/assets/dream-persona.md`. |
| `src/reflection/assets/reflection-persona.md` | ported | `crates/omo/memory-core/src/reflection/assets/reflection-persona.md`. |

Rust execution and regression results are supplied by the PR's GitHub Actions
run; local cargo build, check, test, and clippy are intentionally not run.
