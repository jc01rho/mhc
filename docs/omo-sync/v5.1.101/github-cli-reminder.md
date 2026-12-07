# GitHub skill bundle and gh CLI reminder (omo v5.1.101)

Upstream `f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e` (v5.1.101) replaces the `gh` CLI habit with a
built-in `github` skill and appends a reminder when an agent still shells out to `gh`. This ledger
records what was ported and what deliberately was not.

## Upstream sources

| upstream path | mhc counterpart |
|---|---|
| `packages/shared-skills/skills/github/**` (188 files) | `assets/omo-latest/skills/github/**` (120 files) |
| `packages/omo-senpi/src/components/github-cli-reminder/detect.ts` | `crates/omo/components/maho-omo-github-cli-reminder/src/detect.rs` |
| `packages/omo-senpi/src/components/github-cli-reminder/index.ts` | `crates/omo/components/maho-omo-github-cli-reminder/src/index.rs` |
| `packages/omo-senpi/src/components/github-cli-reminder/index.test.ts` (13 cases) | `crates/omo/components/maho-omo-github-cli-reminder/tests/index.rs` |
| `packages/omo-config-core/src/schema/github-cli-reminder.ts` | not in this track, see [Config key](#config-key) |

## Skill bundle

`assets/omo-latest/manifest.json` carries the 120 entries with bytes and sha256, and
`selection`, `skills`, `targetNames` and `contentBinding` move from 28/28/28/848 to 29/29/29/968.
`README.md` states 29 skills and `MIT-SKILLS.md` gains the SUL-1.0 paragraph.

The 120 files are the upstream set minus its tests and npm packaging file: upstream declares more
files than this bundle ships, and `scripts/tests/` (test and fixture files) plus `.npmignore` are the
only things dropped. Ported skills ship no upstream tests (the `visual-qa` and `ast-grep` bundles
are the precedent), so the file set matches upstream declaration for declaration.

One byte difference is deliberate: `SKILL.md` line 3 named the `git` skill, which this repository
does not ship (it is `git-master`). The reference was rewritten so `tools/check-skill-refs.mjs`
reports 0 unresolved references, and the manifest sha256 records the rewritten bytes.

## `github-cli-reminder` component

`detect.rs` keeps the upstream decision procedure: `argv_runs_gh` skips env assignments, shell
keywords and wrappers, descends into `bash -c`-style scripts up to three levels, and treats a line
under `skills/github/` as the skill itself rather than a `gh` call. The shell parsing is the
claim-receipt crate's `shell_segments` and `cell_command_lines`, which is the same pair upstream
imports, so a `gh` inside a commit message, a grep pattern or a print never counts.

`index.rs` appends `GITHUB_CLI_REMINDER` to a `bash`, `powershell` or `eval` result once per agent
run, keyed by session id and cleared on `agent_start` and `session_shutdown`, which is the upstream
`Set` of session ids.

The 13 upstream cases map one to one: seven `lineRunsGh` positives, six negatives, and the seven
component cases (bash reminder, eval reminder, eval print, once per run, another session, disabled,
non-shell). `tests/support/mod.rs` is the git-master harness with a settable session id, so the
per-session behaviour is exercised rather than assumed.

## Dependencies

`detect.rs` uses `regex`: every pattern there is anchored or a character class (`^[A-Za-z_]…=`, a
path segment, `^-[a-z]*c$`), so a linear engine is the right one. `index.rs` needs `fancy-regex` for
exactly one pattern, `(?:^|[^\w.-])gh(?:\.exe)?(?![\w.-])`: the trailing negative lookahead is how
upstream avoids matching `gh` inside `ghost`, `ghttp` or `x.gh`, and the `regex` crate has no
lookahead. The lookahead is a single character class over one position, so the backtracking stays
bounded; this is not a nested-quantifier pattern and carries no ReDoS path.

`tempfile` and `tokio` are `[dev-dependencies]` only (the settings-fallback test builds a temporary
project directory and awaits the event dispatch), so neither ships in the component.

## Carried upstream scripts

`skills/github/scripts/**` (108 TypeScript files) is a byte copy of upstream. That includes
`scripts/src/sealed-box.ts`, `salsa20.ts`, `poly1305.ts` and `blake2b.ts`, which handle GitHub
tokens. Nothing in this repository has reviewed that code; it is trusted the way the rest of the
byte copy is trusted, and `MIT-SKILLS.md` says so. `references/waiting.md` is likewise upstream's
text, so its `monitor` example still interpolates a commit SHA into a shell string; it is carried
unchanged rather than edited, because the whole subtree claims byte identity apart from `SKILL.md`.

## Verification

Local checks in this track: `cargo fmt --all --check`, `bun tools/check-skill-refs.mjs --repo-root .`
(0 unresolved), `bun tools/license-audit.mjs`, `bun tools/package-native.mjs --self-test` (122/122)
and `bun tools/check-pins.mjs`. Compilation and the 13 integration cases run in CI
(`cargo build -p maho-cli --locked`, `cargo clippy --workspace --all-targets -D warnings`, and the
`test` shards), which is this repository's rule: no local cargo build.

## Config key

`isGithubCliReminderEnabled` reads `config.github_cli_reminder?.enabled` with a `true` default. The
typed schema key lands with the config-core track (PR #204), and until the loader knows the key it
drops it from the merged config. `default_load_enabled` therefore reads the merged config first and
the raw layers second, so `enabled: false` already works in both worlds; nothing in this track
duplicates the schema.
