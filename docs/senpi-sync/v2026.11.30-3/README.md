# senpi v2026.11.23..v2026.11.30-3 sync

Range: `47333c26cdba` (v2026.11.23) to `4d7fe5928e` (v2026.11.30-3).

This round is a **first pass** over 14 releases, not a complete sweep. It ports the defects that break a
running session today and records the rest with real counts so the next round starts from measurement.

## The range

`git log --no-merges v2026.11.23..v2026.11.30-3` is 825 commits across 14 releases (11.24, 11.25, 11.26,
11.27, 11.28, 11.28-1, 11.28-2, 11.29, 11.29-2, 11.29-3, 11.29-4, 11.30, 11.30-2, 11.30-3). Non-merge
commits per area:

| area | commits |
|---|---:|
| `packages/coding-agent` | 550 |
| `packages/senpi-codemode` | 70 |
| `packages/ai` | 57 |
| `packages/agent` | 35 |
| `packages/tui` | 33 |
| `packages/server` | 28 |
| `packages/pty` | 16 |
| `packages/session-backends` | 15 |
| `packages/evals` | 15 |
| `packages/telemetry` | 14 |
| `packages/realm-registry` | 14 |
| `changes` (changelog only) | 284 |
| `scripts` | 90 |

## Verdicts this round

| upstream PR | verdict | mhc location or reason |
|---|---|---|
| #7836 `33fe0361b0`, #7830 | port | `crates/builtins/maho-ext-config-reload/src/generated_shim_filter.rs`: a *removed* global-default shim is dropped from the watch list like a rewritten one. The seed step writes it back on the next start, so another session's removal (an engine from before senpi#7782 deletes the shim as dead) turned into a reload loop. The removed-id set is duplicated here because this crate cannot depend on `maho-cli`, which is how upstream splits it too. Tests: `a_removed_default_shim_is_dropped`, `a_removed_non_default_extension_is_still_watched`, `an_existing_default_named_extension_still_passes_through`, `a_removed_default_shim_outside_extensions_is_never_dropped`. |
| #7836 follow-up `0540a8d686` | n/a | Breaks a builtin-index import cycle the upstream shim filter introduced. The Rust port holds the id list in the consuming crate, so no cycle exists to break. |
| #7792 `a300d81289` | n/a | Declares `zod` where TS script tests import it. Rust has no such script-test surface. |
| #7790 `295ce4cad8` | n/a | Records deleted test contracts from a TS test-audit train. |
| #7256 `c705881ce4` | port | `crates/maho-tools/src/syntax_check.rs` with `edit.rs` and `write.rs`: after an edit or write lands, a JS/TS/JSON file that no longer parses yields a warning naming the break, never a failure. |
| #7685 `7e25daa69c`, #7682 | port | `crates/builtins/maho-ext-terminal/src/monitor_wake_streak.rs`: a busy line-only monitor watch is PACED, never muted. The first `wakeBudget` wakes since the last tool call or user input go at the base rate; each later one waits twice the previous gap, capped at the persistent-watch pace. A completion resets the streak; a quiet spell longer than twice the current gap ends it. |
| #7687 `3112414723` | port | `crates/builtins/maho-ext-permission-system/src/walk_entry_policy.rs` plus the walk filter in `crates/maho-tools/src/filesystem_policy.rs`: deny rules now reach every entry a search or listing walks, judged as walked, resolved through symlinks, relative to the cwd and by canonical identity (lowercased on a case-folding volume). `FilesystemPolicy` is a struct here, so senpi's optional `prunesBelow`/`excludesEntry` members became `Option` fields (`WalkPruneCheck`, `WalkEntryCheck`), which leaves a policy check-only as before. Fail closed: until `session_start` attaches the service both answer `true`, so a walk lists nothing. Divergence, also in `parity.d/7687.md`: grep and find filter results instead of pruning inside the walk, so the vendored engine still reads a denied file but nothing from it reaches the output, and the result cap is applied after filtering so denied files cannot consume page slots. A tool running in a separate child process still goes only through the root check. Tests: 8 in `tests/walk_entry_policy.rs`, 4 in `crates/maho-tools/tests/policy.rs`. |
| #7702 `16d400c3ae` | gap | `retire_session { durableSessionId }` retires a session this host holds **only as a file**, without opening it, and writes a retirement marker into `<agentDir>/retired-sessions/<id>.json`; from then on `find_session` reports the retirement and `open_session` refuses it with `session_retired`. A session an engine holds is refused with `session_live`, pointing at `close_session { retire: true }` — upstream releases no holds and calls no teardown. The prerequisite store, `core/session-retirement.ts` (senpi#7577, senpi#7622), is not ported: `crates/` has no `session_retirement`, `SessionRetirement`, `session_retired` or `record_retirement`. So this needs the store ported first, together with `open_session` refusing a retired session and `find_session` reporting it, before the method itself. Registering it is cheap once that exists: `crates/maho-rpc/src/multi_session_host.rs` answers `find_session` beside the typed command parse, and reuses `find_session_file` in `host_session_find.rs`. Method classes have no Rust counterpart at all (`host_session_find.rs`: every connection that may send a host command may send this one), so upstream's one extra table row has nothing to read it. |
| #7780 `7162a7c9ca` | port | `crates/maho-core/src/session_entry_file.rs` `visit_session_entry_pages` plus two helpers in `session_manager.rs`: after a compaction trims a session, the trimmed-history reads page the file in bounded line runs instead of parsing the whole file. A single-entry lookup stops at the page that holds its entry. |
| #7837 `797cc271b2`, `75397b7516`, `6992931245` | gap | A linked Claude CLI account reads the owner's token from the macOS Keychain, and a Keychain this session may not open is its own error (`claude_keychain_unreadable`) rather than "not signed in". The reader is a `security find-generic-password -w` call against service `Claude Code-credentials-<first 8 hex of sha256 of the NFC config dir>`, 5 s timeout, exit 36 (`errSecInteractionNotAllowed`) or a locked-keychain stderr mapped to the unreadable error and every other failure to absent. The fork has no linked-sign-in seat at all (upstream #7815 introduces it), so this is a slice of its own, not a hotfix: `crates/builtins/maho-ext-anthropic-subscription/` would gain a `claude_cli_keychain.rs` beside the existing `claude_cli_account_dir.rs` and `config_dir_credentials.rs`, and `auth_lane.rs`'s linked path would fall back to it. |
| #7815 `a08966814d` | gap | A sign-in store linked from another agent dir is read-only: no write, refresh or sign-out, and a Claude CLI slot runs on the owner's current token. The whole linked-store concept is absent from the fork; it needs its own track. |
| #7827 `016f8251e8`, `a722a50ac5` | gap | An MCP OAuth sign-in redeems its code with its own PKCE verifier, client and callback port, and the server's refusal is reported. The fork's MCP OAuth path would need to be read against this before it can be called either way. |
| #7806 `8d5d1a6d3d` | gap | Publishes the supervisor's planned shutdown reason to the embedder. No Rust counterpart yet. |
| #7775 `c770c5ea2e`, `3b94a84a7b`, `1bfec8e990` | ported | The fork keeps an open session small a different way: long strings move into its resident string store, and the paged reader above covers the trimmed-history reads. A content-free skeleton per entry is not ported; the memory outcome is reached by other means. |
| #7746 `e9041b713d`, `af5364b46e`, `6e534ac00a` | ported | Same reasoning; the live window keeps its shape and the trimmed history is read per entry by the pager. |
| #7784 `44cc7d8ae4` | gap | The lifecycle fold keeps only live custody and a hash per closed ticket. Needs a read of the fork's lifecycle bookkeeping first. |
| #7770 `105aac9ef4`, `6f75973fd5` | gap | An idle JS kernel with nothing alive retires itself, and a session keeps fixed-size digests of its command list and loaded surfaces. |
| #7768 `08a2554d9c` | gap | A run started through a session-control delivery stays held after a host restart. |
| #7791 `a4e302b140`, `ea5d71f1af`, `f31af94652`, `4cd23284d4` | golden | Model catalog refresh. `crates/maho-ai/data/models.json` regenerates from the pinned catalog commit; see `docs/senpi-sync/v2026.11.23/catalog.md` and `docs/divergences.md` CAT-1. |
| #7782-era `5b35fb8e6f`, `0e0c36f0dc` | gap | Global default extensions load in-process, or from the bundle on an npm install. The fork registers builtins statically, so there is no module-on-disk decision to make. |
| `2eb7a9ea32` | ported | A symlinked config file is followed so a changed target reloads. |
| `ae9c194c26` | gap | Idle verdicts taken at the sweep's tick with only the orphan check waiting on the filesystem. |
| `08a2554d9c`, `1e65cf466d`, `f666d62756` | gap | Disposer and `session_shutdown` ordering under the shutdown budget. |
| `d6b4a34ca9` | gap | Under `agentDirOnly` a Claude-subscription launch loads neither the user's Claude settings nor the home AGENTS.md. |
| `f507caed11` | gap | One skill allow-list gate from `resources_discover` applied to every skill source. |
| `a08966814d`-era `993c4f334f`, `b290438825`, `482227df58`, `f835361862`, `9594c27982`, `26379a68e5` | gap | Path identity worker lifecycle, per-call fold-case flag and fail-closed path rules. These ride on the linked-store and path-identity work above. |

## Open scope

`packages/coding-agent` alone carries 550 non-merge commits in this range. This round judged the rows
above; the rest is open and is not claimed as ported. The next round should split it by subsystem
(session lifecycle, extension host, permission, auth, codemode, tui) rather than by release.
