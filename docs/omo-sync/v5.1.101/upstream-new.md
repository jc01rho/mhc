# Upstream mhc fixes after 2026-12-04 (Indosaram/mhc v2026.12.05)

Range: upstream `5ad262450`..`9e9bfaa3a` (tag `v2026.12.05`), 7 non-merge commits. Policy: the
upstream repository is a feature source only, so each fix is re-applied onto the fork tree as a new
commit; nothing is merged or cherry-picked.

| upstream | subject | verdict |
|---|---|---|
| `9e9bfaa3a` | fix(usage): render a cache-hit rate that rounds to 100 as <100% | ported: crates/maho-core/src/usage_totals.rs, crates/maho-interactive/src/components/footer.rs, crates/maho-side-panel/src/sections.rs, crates/builtins/maho-ext-builtin-loose/src/tps.rs, crates/maho-cli/src/experimental/micro/tui.rs |
| `32412d3e5` | fix(ai): read cache_creation_tokens as cache writes on openai-completions | ported: crates/maho-ai/src/api/openai_completions.rs |
| `7a269bd8a` | docs(host): list the full host surface and record the ported rows | n/a: documents the upstream host ledger rows; the fork keeps its own host ledgers |
| `3650b8bbf` | test(task): await the child's exec before cancelling it | ported: crates/maho-task/tests/control.rs |
| `560310d73` | fix(host): classify a crashed child exit instead of reporting success | ported: crates/maho-rpc/src/host_lifecycle.rs; the two `idle_window_before_first_client_*` tests in the same hunk exercise `IdleExitDecider::with_first_client_window`, which the fork does not have, so they are not carried |
| `7cfb9b59c` | fix(title): settle the session title inside the run and budget for reasoning | ported: crates/maho-core/src/session_title_generator.rs (title request through the agent stream function, reasoning level and mandatory-reasoning retry, truncated reply surfaces as an error), crates/maho-core/src/agent_session.rs (`session_title_base_options`, `session_title_retry_policy`, dispose drops the pending title). The fork already settled the title inside the run (`pending_session_title_prompt`, settled after `finish_provider_turn_retrying`, cleared on refusal and user abort), so upstream's separate `session_title_pending` field and its `agent_end` settle call are not carried |
| `ea9214d7b` | docs(readme): make English default README, align MIT provenance, and refresh branding | n/a: upstream README and MIT-only branding; the fork keeps omo (SUL-1.0) and its own README |
