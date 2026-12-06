# omo v5.1.90..v5.1.99 sync

Range: oh-my-openagent `51654f5f7f` (v5.1.90) to `f335d92414` (v5.1.99).

All counts below are measured on a local blobless mirror
(`git clone --bare --filter=blob:none`), not the GitHub compare API: the API silently caps at
250 commits / 300 files, which is how an earlier report understated this range by ~7x.

## The range (measured)

- `git rev-list --count v5.1.90..v5.1.99` = **2,023 commits** (`--first-parent` = 233 merged PRs).
- `git diff --name-status v5.1.90 v5.1.99` = **2,160 files**: 1,314 modified, 670 added,
  121 renamed, 55 deleted.
- v5.1.90 is an ancestor of v5.1.91, so the tags are one lineage; no rebase artifact.
- Per release: 90→91 is 1,872 commits / 1,941 files (the big account-core introduction),
  91→92 36/150, 92→93 6/126, 93→94 7/114, 94→95 104/432, 95→96 7/118, 96→97 111/354,
  97→98 4/336, 98→99 4/110.

## Dependency closure (computed before splitting tracks)

The fork-mapped packages and what they import at v5.1.99:

| package | changed files 90→99 | +lines/-lines | imports outside itself |
|---|---:|---:|---|
| account-core | 158 (all new) | +18,878/-0 | device-service-core, memory-core, team-core, utils |
| memory-core | 134 | +4,727/-659 | utils |
| shared-skills | 135 | +6,258/-1,320 | none |
| mcp-client-core | 41 | +2,720/-795 | claude-code-compat-core, utils |
| senpi-task | 40 | +869/-119 | skills-loader-core, delegate-core, isolation-core, memory-core, model-core, omo-config-core, team-core, utils |
| device-service-core | 19 | +764/-35 | utils |
| omo-config-core | 14 | +184/-16 | none |

Closure result: every dependency of the seven packages already exists in the fork
(`crates/omo/{device-service-core,memory-core,team-core,utils,claude-code-compat-core,delegate-core,isolation-core,model-core,omo-config-core}`),
except `skills-loader-core` (senpi-task) which maps to the fork's existing skills loading, and
**account-core** and **mcp-client-core**, which are genuinely new packages with no Rust
counterpart. So the only new-crate work is account-core and mcp-client-core; everything else
is updates to existing crates. No out-of-scope prerequisite blocks the build graph.

Non-fork packages in the range (not ported): omo-senpi 774 files, omo-native 326, script 260,
omo-codex 62, omo-opencode 55, .github 44, docs 25, and the platform binaries.

## Track plan (serial merge order: omo → senpi → mhc reimplementation)

1. **account-core** (new crate `crates/omo/account-core`, 77 non-test source files,
   ~366 KB): sign-in, device registration, credential/keychain storage. First slice ports
   `device-name.ts` + `protocol.ts` error/platform types (parity.d/14044.md).
2. **mcp-client-core** (new crate): MCP client transport.
3. **memory-core / shared-skills / senpi-task / device-service-core / omo-config-core**
   updates to existing crates.
4. senpi v2026.12.1-6→v2026.12.5 (145 commits, +6,690/-1,802) after the omo tracks.
5. Upstream mhc feature candidates (18 commits) reimplemented per feature, never merged.

## Traceability policy (reviewer requirement)

- Every ported row in a `parity.d` fragment and every `docs/omo-sync` verdict records the
  upstream commit SHA(s) it came from, so the next sync can compute the remaining range and
  bisect regressions per upstream commit.
- Tracks merge strictly in the order above, one PR at a time, so conflicts are resolved once
  instead of per-track.
- PINS.md's omo row stays at v5.1.84 until the `port` rows are actually ported; the row means
  "latest upstream whose behaviour has been ported", not "latest released".
