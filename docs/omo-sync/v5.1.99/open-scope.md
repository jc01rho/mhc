# omo v5.1.90..v5.1.99 open scope

Measured on a local blobless mirror of code-yeongyu/oh-my-openagent
(`51654f5f7f` v5.1.90 → `f335d92414` v5.1.99): 2,023 commits, 2,160 files
(M 1314, A 670, R 121, D 55).

## Verdicts

| area | files | verdict | notes |
|---|---:|---|---|
| packages/account-core | 158 (all added) | port | new crate `crates/omo/account-core`; first slice done (device-name, protocol errors) |
| packages/memory-core | 134 | port | update existing `crates/omo/memory-core` |
| packages/shared-skills | 135 | port | skill markdown/hooks; check overlap with `assets/omo-latest` |
| packages/mcp-client-core | 41 | port | new crate; fork has only mcp-stdio-core today |
| packages/senpi-task | 40 | port | update `crates/omo/senpi-task` |
| packages/device-service-core | 19 | port | update `crates/omo/device-service-core` |
| packages/omo-config-core | 14 | port | update `crates/omo/omo-config-core` |
| packages/omo-senpi | 774 | n/a | engine wrapper; fork does not port omo-senpi |
| packages/omo-native | 326 | n/a | native host glue; fork has its own |
| script/ | 260 | n/a | release/CI scripts |
| packages/omo-codex, omo-opencode | 117 | n/a | other-agent adapters, not in fork |
| .github, docs, binaries | ~100 | n/a | CI/docs/platform binaries |

Also still open from the previous round: `docs/omo-sync/v5.1.90/open-scope.md` carries 70
`port` rows for v5.1.85..v5.1.90 that were not ported in the first pass.

## Per-release commit/file counts

| release span | commits | files |
|---|---:|---:|
| v5.1.90→v5.1.91 | 1,872 | 1,941 |
| v5.1.91→v5.1.92 | 36 | 150 |
| v5.1.92→v5.1.93 | 6 | 126 |
| v5.1.93→v5.1.94 | 7 | 114 |
| v5.1.94→v5.1.95 | 104 | 432 |
| v5.1.95→v5.1.96 | 7 | 118 |
| v5.1.96→v5.1.97 | 111 | 354 |
| v5.1.97→v5.1.98 | 4 | 336 |
| v5.1.98→v5.1.99 | 4 | 110 |
