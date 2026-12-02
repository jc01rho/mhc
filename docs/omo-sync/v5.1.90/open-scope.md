# omo v5.1.84..v5.1.90 open scope

Measured inventory of the range `8dbccd12842f` (v5.1.84) .. `51654f5f7f` (v5.1.90), taken from the
upstream `CHANGELOG.md` sections for v5.1.85, v5.1.86, v5.1.87, v5.1.88, v5.1.89 and v5.1.90.

The first pass (PR #137) ported four defects. Every entry below is still open until a round records a
verdict, so `verdict` stays `unmeasured` rather than guessing. A verdict moves to `port` (with the
mhc location), `ported` (behaviour already present, naming where) or `n/a` (with the reason) when a
round checks it.

## Counts

| release | entries |
|---|---:|
| 5.1.90 | 2 |
| 5.1.89 | 2 |
| 5.1.88 | 67 |
| 5.1.87 | 12 |
| 5.1.86 | 6 |
| 5.1.85 | 84 |
| **total** | **173** |

By category: Fixed 103, Changed 42, Added 27, Security 1.

## Entries

| # | release | category | upstream entry | verdict |
|---:|---|---|---|---|
| 1 | 5.1.90 | Fixed | A linked Claude sign-in on macOS now works for agents that share it: the engine reads the owner's Claude Code login from the macOS Keychain (read-only) when th… | ported: crates/builtins/maho-ext-anthropic-subscription/src/claude_cli_account_dir.rs (shared Claude root read-only), crates/maho-core/src/config.rs SAFETY-DIVERGENCE (CLAUDE_ACCOUNT_ROOT reuses the owner's Keychain-keyed login) |
| 2 | 5.1.90 | Fixed | The bundled browser engine works again after the browser extension's automatic update to protocol 2.0: omowright 0.3.13 pins the matching browser CLI and upgra… | ported: assets/omo-latest/manifest.json browserRuntime pins omowright v0.3.13 (4335cea0c5); runtime is build-materialized by assets/omo-latest/stage-omowright-runtime.mjs |
| 3 | 5.1.89 | Fixed | Sessions no longer reload every ~20 seconds when an omo engine from before 5.1.88 runs on the same computer (for example another omo still open, or mid-upgrade… | ported: crates/builtins/maho-ext-config-reload/src/generated_shim_filter.rs, src/log.rs (GeneratedShimChangeSuppressed), crates/maho-core/src/generated_shim_banner.rs |
| 4 | 5.1.89 | Fixed | The compiled `omo` binary now ships the engine's path identity worker, so permission path rules resolve links in a separate, killable worker instead of failing… | ported (behaviour): crates/builtins/maho-ext-permission-system/src/external_spellings.rs resolves links by a kernel-style component walk in-process, tests/canonical_identity.rs covers it; mhc ships no separate killable worker process |
| 5 | 5.1.88 | Fixed | A fresh terminal session's first `thread_create` starts the shared thread host when none is running, through the same engine `host ensure` the session wake use… | port: crates/omo/components/maho-omo-gateway/src/thread/control/create.rs never calls host ensure (no EnsureHost/ensure_host reference under thread/control); ensure lives in crates/maho-rpc/src/host_ensure.rs and is driven by maho-cli/task_host.rs, maho-interactive only |
| 6 | 5.1.88 | Fixed | omo SDK: `devices.list` opens only the device service connection, so the SDK root no longer loads the cross-device send path (relay transport, thread control, … | n/a: mhc ships no JS SDK root bundle whose module graph could pull the cross-device send path; the SDK surface is the Rust contract crates/omo/omo-sdk-contract (calls.rs `devices.list`, principal_matrix/account.rs) with each call routed explicitly |
| 7 | 5.1.88 | Fixed | SDK parity gate: a scenario whose answer names a path under its fixture no longer reads as unstable on Windows; the fixture's directory is redacted in the answ… | n/a: mhc has no JS SDK parity-gate scenario runner (tools/parity-audit.mjs greps zero scenario/fixture/redact handling); the Windows fixture-path redaction belongs to the upstream SDK scenario harness mhc does not ship |
| 8 | 5.1.88 | Fixed | `omo sync recover` now asks again when you type a valid recovery phrase that this account never enrolled, up to three times in the same run, instead of ending … | port: no `sync recover` verb in mhc (crates/maho-cli/src/cli/help.txt lists only `sync status`; crates/omo/components/maho-omo-remote/src has only sync_status.rs); the engine half exists in crates/omo/memory-core/src/sync/recovery, the re-ask UX does not |
| 9 | 5.1.88 | Fixed | On Windows, the omo SDK (`createOmoSdk`), the thread SDK and `omo thread` work again without an explicit principal: a script now runs as its Windows account, i… | unmeasured |
| 10 | 5.1.88 | Fixed | Memory sync no longer re-asks the sync service, reloads its item store and rewrites its notice on every cycle while it waits for you to decide which account a … | ported: crates/omo/components/maho-omo-memory/src/sync_runner.rs deferred passes (deferred_retry 15s doubling to a 5 min cap), sync_session_deferred.rs, sync_status_surface.rs (notice only on transition/recovery) |
| 11 | 5.1.88 | Fixed | `omo sync recover` now names the cause and the command to run next for every refusal instead of a raw reason code, carries the trust-pin next step, and says wh… | port: same missing `sync recover` verb as row 8; refusal-cause naming has no CLI surface in mhc yet |
| 12 | 5.1.88 | Fixed | Memory sync no longer deletes older parked copies of an account's memory when that account is parked again: each copy is kept in the repository's git directory… | unmeasured |
| 13 | 5.1.88 | Fixed | An interrupted facts apply whose files were never touched now re-plans and commits its facts after another memory commit lands, instead of ending as a dirty re… | ported: crates/omo/components/maho-omo-memory/src/facts_applied_reconcile.rs (applied-batch envelopes re-applied through the retrying idempotent apply, ParentDirty retried on the next maintenance pass) |
| 14 | 5.1.88 | Fixed | A reflection that finishes while the memory repository has uncommitted changes now keeps its validated result and merges it once the repository is clean, inste… | port: mhc still ends such a run as a failure - crates/omo/components/maho-omo-memory/src/worker/runner_results.rs maps ReflectionOutcome::ParentDirty|MergeConflict to "integration_failed", facts_run_finalize.rs records FactsFailureReason::ParentDirty and facts_failure_cause.rs labels it; no keep-and-merge-once-clean path exists |
| 15 | 5.1.88 | Fixed | A device whose memory recovery ended read-only no longer sends anything to the sync account and no longer turns memory sync on; running `omo sync recover` agai… | ported: crates/omo/memory-core/src/sync/recovery/recover.rs (hold_writes stays held on the JoinedReadOnly path, release_write_hold only on full recovery; JoinedReadOnly event in recovery/ports.rs) |
| 16 | 5.1.88 | Fixed | omo now honors a `HOME` set after startup when it resolves the home directory, so test runs and launchers that move `HOME` no longer read or write the real hom… | ported: crates/maho-core/src/config.rs home_dir() reads `HOME`/`USERPROFILE` on every call (no startup cache) |
| 17 | 5.1.88 | Fixed | Switching the memory sync to another account now commits the swap of the two accounts' memories, so memory tool writes are no longer refused as a dirty reposit… | unmeasured |
| 18 | 5.1.88 | Fixed | A `thread_send` to a session on the same device that is paused under a hold a message cannot release (a Stop or an interrupted run) now answers `queued` waitin… | ported: crates/omo/components/maho-omo-gateway/src/thread/adapter.rs (ExternalAdmissionKind::Queued/Held), thread/backlog.rs, thread/control/prompt_start.rs |
| 19 | 5.1.88 | Fixed | A session that only writes files no LSP server handles (including files an eval cell writes) no longer starts the shared LSP daemon and leaves it running after… | ported: crates/maho-lsp/src/daemon.rs connect_shared starts the shared daemon only after an LspClient for a handled file exists (ensure_daemon is reached through that client) |
| 20 | 5.1.88 | Fixed | The `oh-my-opencode` launcher now passes its package root to the platform binary as a plain path with no trailing separator on every platform; on Windows it us… | n/a: mhc ships no `oh-my-opencode` JS launcher; native installs use install.sh / install.ps1 plus tools/package-native.mjs |
| 21 | 5.1.88 | Fixed | When a memory write is stopped by a leftover git lock file of unknown origin, the message no longer says a previous memory writer could not be proven dead. It … | ported: crates/omo/memory-core/src/git/repo_lock_sweep.rs keep_all message ("Stranded git locks kept because a git command or session may still be using them ... Confirm no repository users before /memory unlock.") names possible users instead of claiming a previous memory writer could not be proven dead; unlock requires a proven-dead owner |
| 22 | 5.1.88 | Fixed | The LSP daemon now exits as soon as the last engine process using it is gone (closed, crashed or killed) instead of lingering up to 30 minutes; engines running… | port: crates/omo/lsp-daemon/src/daemon_server.rs still uses DEFAULT_IDLE_SHUTDOWN_MS = 30 min in idle_loop; ownership.rs reclaims dead owners only at startup, not on owner death |
| 23 | 5.1.88 | Fixed | An engine run with its own agent directory and `OMO_CONTEXT_FILES_AGENT_DIR_ONLY=1` (or `contextFiles.agentDirOnly`) now runs its own LSP daemon under that age… | port: no `agentDirOnly` / `OMO_CONTEXT_FILES_AGENT_DIR_ONLY` anywhere in Rust (repo-wide grep: doc rows only); the per-agent-dir LSP daemon scope is absent, target crates/maho-context-files + crates/maho-lsp/src/daemon.rs socket selection |
| 24 | 5.1.88 | Fixed | An engine run with its own agent directory and `OMO_CONTEXT_FILES_AGENT_DIR_ONLY=1` (or `contextFiles.agentDirOnly: true` in the agent directory's `settings.js… | port: same missing `agentDirOnly` setting as row 23 |
| 25 | 5.1.88 | Fixed | A memory repository left dirty no longer blocks memory writes and parks reflection for hours. A memory write whose commit fails now puts back what it wrote ins… | ported: crates/omo/components/maho-omo-memory/src/facts_batch_apply.rs (rollback runs before Unchanged), owner_memory.rs (a failed write restores the edited files) |
| 26 | 5.1.88 | Fixed | On Windows, a thread host whose pipe record is there but cannot be read whole (another process holds it, or the host is still writing it) is listed as not answ… | unmeasured |
| 27 | 5.1.88 | Fixed | A lock or memory run recorded by an older omo under an unusual `TZ` (any POSIX offset up to 24:59:59, e.g. `TZ=XYZ-15`) is no longer read as a reused process w… | port: crates/omo/memory-core/src/locks/process_identity.rs compares the `ps-lstart:` text byte-for-byte (formats C-locale local time only to stay compatible with older builds), so an identity recorded under a different TZ still mismatches; no POSIX-offset-tolerant read (offsets up to 24:59:59) exists |
| 28 | 5.1.88 | Fixed | thread: a person's `omo thread send` to a thread on another device answers by the `clientMessageId` it sent; an id the receiving engine names instead is ignore… | ported: crates/omo/components/maho-omo-gateway/src/thread/remote/remote_ops.rs matches an admitted delivery by the sender's `clientMessageId` on its user entry (entry_client_message_id_of), thread/run_context.rs stamps it when absent |
| 29 | 5.1.88 | Fixed | Cancelling a workflow run now stops an in-process child that is mid-turn inside the cancel: its model request is aborted, a running tool is stopped, and its se… | ported: crates/omo/senpi-task/src/dag/scheduler.rs cancel_run -> perform_cancellation cancels every attached task through cancel_task(context, task_id, reason) before marking nodes Cancelled, so a mid-turn child is stopped by the run's cancel |
| 30 | 5.1.88 | Fixed | `thread_send`, `omo thread send` and the thread SDK refuse a message to a thread whose host did not answer the listing in time: the answer is `host_unavailable… | ported: crates/omo/components/maho-omo-gateway/src/thread/address/{refusals,on_device,probe,holder,bare}.rs, thread/component.rs (host_unavailable when no host answer) |
| 31 | 5.1.88 | Fixed | A thread addressed by its bare id is no longer taken by a stale session file on this device when the account listing names another device that holds the sessio… | unmeasured |
| 32 | 5.1.88 | Fixed | The memory guard's re-check of a listing or search started above the memory folder no longer depends on whether the host reports the end of the call before its… | ported: crates/omo/components/maho-omo-memory/src/guard.rs PendingAncestorCheck/recheck - an ancestor enumeration is re-listed once its RESULT exists (keyed by tool_call_id, bounded by MAX_PENDING_ANCESTOR_CHECKS), not on the call's end event |
| 33 | 5.1.88 | Fixed | A thread message the receiving engine keeps behind its engine-turn cap (senpi#7138: it answers `held` with the cap instead of starting a turn) is now answered … | unmeasured |
| 34 | 5.1.88 | Fixed | A `thread_send` to a closed thread on another device that was answered queued, waiting on a wake the other device never ran, no longer stays queued forever: at… | ported: crates/omo/components/maho-omo-gateway/src/thread/backlog.rs refuse_expired_queued + test queued_rows_past_their_lifetime_leave_the_lane_and_are_refused_expired (queued rows past their lifetime leave the lane as reason=expired instead of parking forever) |
| 35 | 5.1.88 | Fixed | The device service now uses the state directory from the environment you supply, and its test guard checks Unix socket paths without rejecting unrelated socket… | ported: crates/omo/device-service-core/src/state_dir.rs, local_api/client.rs (state_dir supplied by the caller), local_api/access.rs (insecure_state_dir refusal) |
| 36 | 5.1.88 | Fixed | Thread tools classify each lost-answer reason one way. A reason that says an answer from another device was lost after the request left this device (`request_g… | ported: crates/omo/components/maho-omo-gateway/src/thread/remote/outcome.rs (single reply_lost/request_gone classification table), thread/attachment_fence.rs |
| 37 | 5.1.88 | Fixed | Memory: `system/` no longer drifts past the `compile_warn_tokens` advisory on a long-lived identity (#15054). Reflection runs now receive the system token esti… | ported: crates/omo/components/maho-omo-memory/src/status.rs (advisory vs compile_warn_tokens), worker/reflection_spawn_input.rs (system token estimate passed into the reflection budget) |
| 38 | 5.1.88 | Fixed | `ThreadSdk.send` and `thread_send` can reach a running thread after its old route disappears, even when the device no longer lists a primary engine or the prim… | unmeasured |
| 39 | 5.1.88 | Fixed | A reflection merge that stops after it staged the run in the shared memory repository (a refused commit hook, a git process killed in a hook, or a lock another… | unmeasured |
| 40 | 5.1.88 | Changed | On Linux, the omo SDK's terminal check now admits Alacritty, kitty, GNOME Terminal and xterm installed from the distribution's packages, so `omo sync ownership… | unmeasured |
| 41 | 5.1.88 | Changed | The `coding-agent-sessions` skill is now a typed TypeScript SDK on Bun (`scripts/sdk.ts`), also served as a command line and an MCP server (`scripts/cli.ts`); … | unmeasured |
| 42 | 5.1.88 | Changed | Internal: the memory worker's run reconciliation is split into one module per responsibility (the pass over run directories, the per-ledger resume/settle decis… | unmeasured |
| 43 | 5.1.88 | Changed | Removed unused exports from shared-skills and the core packages. No behavior change. ([#15548](https://github.com/code-yeongyu/oh-my-openagent/pull/15548)) | unmeasured |
| 44 | 5.1.88 | Changed | Split memory-core's `GitMemoryRepo` (`git/repo.ts`) into files for repository init, the commit path, path restore, worktrees and merges, and the git command ru… | unmeasured |
| 45 | 5.1.88 | Changed | Memory: a listing or search that starts above the memory folders (for example in your home folder or `~/.omo`) now runs and leaves other memory identities' fol… | unmeasured |
| 46 | 5.1.88 | Changed | Removed unused exports and dead modules from omo-opencode, including a duplicate copy of the Claude Code MCP env-var expander. No behavior change. ([#15534](ht… | unmeasured |
| 47 | 5.1.88 | Changed | Removed unused exports from boulder-state, rules-engine, hashline-core and comment-checker-core, and the omo-opencode re-exports that only forwarded them. No b… | unmeasured |
| 48 | 5.1.88 | Changed | The Codex `ulw-loop` component no longer exports its internal subcommand list; dispatch is unchanged. ([#15516](https://github.com/code-yeongyu/oh-my-openagent… | unmeasured |
| 49 | 5.1.88 | Changed | Removed the unused `opencode-skill-loader/loader` re-export from the OpenCode plugin; the loader lives in `@oh-my-opencode/skills-loader-core`. No behavior cha… | unmeasured |
| 50 | 5.1.88 | Changed | Removed an unused re-export of `shellEscapeForDoubleQuotedCommand` from the OpenCode plugin's shared shell helpers; callers import it from `@oh-my-opencode/uti… | unmeasured |
| 51 | 5.1.88 | Changed | omo reads session history through senpi's asynchronous session reads, so an open session no longer has to keep every entry body in memory for omo's memory, kib… | unmeasured |
| 52 | 5.1.88 | Changed | The Codex installer tests install the repository's own plugin once per file; the legacy-daemon and autonomy cases install the lightweight fixture repo, so they… | unmeasured |
| 53 | 5.1.88 | Changed | The omo SDK root (#15031): the thread core now ships in its own runtime file, `runtime/omo-sdk/threads.js`, which the root loads on the first thread call. A sc… | unmeasured |
| 54 | 5.1.88 | Changed | A thread tool that refuses a field it does not take now names the call that works (#15073): the refusal keeps its code and message, and its `next_action` and `… | unmeasured |
| 55 | 5.1.88 | Changed | The SDK's principal matrix covers the five rows revision 22 of the security design adds: the send idempotency and turn-guard rules, account.devices, account.sh… | unmeasured |
| 56 | 5.1.88 | Added | Sessions of threads started through the omo-harness skill (agy, Claude Agent SDK, Codex app-server and exec, omp, omo) are a source, each linked to the native … | unmeasured |
| 57 | 5.1.88 | Added | `transcript.read` returns the first or last part of one transcript (32 KiB by default) instead of the whole file; given a row's `path` it reads nothing else (#… | unmeasured |
| 58 | 5.1.88 | Added | The omo SDK's terminal check can read macOS: it identifies who holds the terminal by each process's verified code signature, through libproc and Security.frame… | unmeasured |
| 59 | 5.1.88 | Added | Memory that sync cannot place in an account can now be uploaded to the signed-in account: the omo SDK root answers `sync.ownership.use`, and `omo sync ownershi… | unmeasured |
| 60 | 5.1.88 | Added | memory: `project(target, { hub, scope })` from `@oh-my-opencode/memory-core/remote-projection` projects a named scope of the committed memory onto a remote tar… | unmeasured |
| 61 | 5.1.88 | Added | The omo SDK enrolls a machine as a device of the account: `devices.enroll({ target, onUserCode })` takes any target with the unified box dialect core (`name`, … | unmeasured |
| 62 | 5.1.88 | Added | Memory that sync cannot place in an account can be listed and set aside again: the omo SDK root answers `sync.ownership.list` and `sync.ownership.setAside`, an… | unmeasured |
| 63 | 5.1.88 | Added | The omo SDK root answers `sync.status` and `sync.disable`; `omo sync status [--json]` and `omo sync disable` print those answers. Both calls honour `signal` an… | unmeasured |
| 64 | 5.1.88 | Added | The omo SDK has one terminal check for the calls that may show a secret on a terminal: it admits a terminal only when the caller is in the foreground of its ow… | unmeasured |
| 65 | 5.1.88 | Added | thread: a store-extension session op can declare `outbound: true` and answer `{ delivery_id, destination }`; when it sends outside the account, the calling thr… | unmeasured |
| 66 | 5.1.88 | Added | thread: `thread_close` takes `mine` and refuses a thread the calling session did not open with `not_creator`, closing nothing; `thread_create` takes `metadata`… | unmeasured |
| 67 | 5.1.88 | Added | thread: a thread knows who opened it. `thread_create` answers `created_by` (null when no session made the call), `thread_list` rows and `thread_read` show `cre… | unmeasured |
| 68 | 5.1.88 | Added | The computer-use protocol defines `presence.cursorTrace` as a read-only method for the session host. It specifies how a renderer reports drawn cursor frames; t… | unmeasured |
| 69 | 5.1.88 | Added | The thread SDK runtime (`runtime/thread-sdk/sdk.js`) exports `attachRpcSession`. It attaches a raw single-session pi-RPC stream to one session on a running sha… | unmeasured |
| 70 | 5.1.88 | Added | Computer use: the agent cursor now has one look and one motion planner (IS row 52). The overlay renderers on each desktop will draw from this shared table; non… | unmeasured |
| 71 | 5.1.88 | Added | The omo SDK root (#14950): `createOmoSdk()` now answers every call of the SDK's typed root, extended from the shipped surface without changing it. A call whose… | unmeasured |
| 72 | 5.1.87 | Fixed | No user-visible change: formatting of the memory store's git launcher, which kept the repository's format check red (#15479 follow-up). ([#15484](https://githu… | unmeasured |
| 73 | 5.1.87 | Fixed | The memory store is now owner-only whatever the process umask: new notes, the repository's git files and objects, and its hooks are no longer readable by other… | unmeasured |
| 74 | 5.1.87 | Fixed | Task children on the task host keep opening when omo's agent dir is not the engine's own, as with a plain senpi running the omo plugin and `OMO_CODING_AGENT_DI… | unmeasured |
| 75 | 5.1.87 | Fixed | The memory repository now stays small on its own. Maintenance folds sync transfer packs once a repository holds 16 of them instead of waiting for 64, expires o… | unmeasured |
| 76 | 5.1.87 | Fixed | A long-lived memory repository's `.git` no longer grows without bound. Each sync round leaves a transfer pack behind, and nothing ever merged them, so two host… | unmeasured |
| 77 | 5.1.87 | Fixed | The OpenCode update check now recognizes its install when the package manager places `oh-my-opencode` inside `oh-my-openagent`'s own `node_modules`, so "restar… | unmeasured |
| 78 | 5.1.87 | Changed | omo now runs on senpi 2026.11.28-2 (from 2026.11.23); the bundled plugin and the service-auth table are regenerated for it. What changes through the engine: | unmeasured |
| 79 | 5.1.87 | Changed | `omo` now reaches the senpi engine only through its published package exports, never through files inside the engine's install, so a future engine release that… | unmeasured |
| 80 | 5.1.87 | Changed | A stream event that the engine cannot serialize no longer crashes an `omo --mode rpc` session silently. The client receives a failed `prompt` response with `er… | unmeasured |
| 81 | 5.1.87 | Changed | `oh-my-openagent` is now a small wrapper package that depends on the exact same version of `oh-my-opencode` and runs it, instead of a second full copy of it. I… | unmeasured |
| 82 | 5.1.87 | Changed | The `oh-my-openagent` / `oh-my-opencode` npm packages are 12 MB smaller (55.8 MB to 43.8 MB unpacked, 5,976 to 4,357 files): they ship one copy of the bundled … | unmeasured |
| 83 | 5.1.87 | Changed | Releases move the get.omo.dev installer channel as soon as omo-ai is ready, instead of waiting for npm to finish processing the large wrapper packages (up to ~… | unmeasured |
| 84 | 5.1.86 | Fixed | The built-in `github` skill now ships the current version of its vendored `surface` library (clearer error descriptions, narrower error handling, and values re… | unmeasured |
| 85 | 5.1.86 | Fixed | 5.1.85 was stamped but never published to npm: its release check found the Remote SDK bundle stale, because the release step did not rebuild that bundle after … | unmeasured |
| 86 | 5.1.86 | Fixed | The onboarding apply request no longer surfaces the onboarding runtime's import error when that runtime cannot load at apply time; it answers `unavailable` wit… | unmeasured |
| 87 | 5.1.86 | Fixed | When the desktop's thread import or its onboarding "understanding" step fails, the reason it shows no longer carries an absolute path or an error's raw text. A… | unmeasured |
| 88 | 5.1.86 | Changed | The SDK parity gate reads the merge base fail-closed: a path the merge base lacks reads as absent, and any other git failure fails the check instead of skippin… | unmeasured |
| 89 | 5.1.86 | Changed | The macOS live QA pool may use a host with a logged-in console user (R-S4-1): the guest it starts there is a headless clone with clipboard bridging off (`run -… | unmeasured |
| 90 | 5.1.85 | Fixed | On Windows, a thread host that is gone lists its sessions inactive and answers `host_unavailable:<socket>` in the row's error note, as on macOS and Linux, inst… | unmeasured |
| 91 | 5.1.85 | Fixed | thread: the Windows dial boundary is stated where it is enforced. A Windows dial reaches the pipe named from the secret in `<socket>.secret`, which only a proc… | unmeasured |
| 92 | 5.1.85 | Fixed | On macOS and FreeBSD without `bun:ffi`, a memory reflection launcher or memory run whose process id an unrelated program took over is now recognized as gone ev… | unmeasured |
| 93 | 5.1.85 | Fixed | thread: on Windows, a host that sends no challenge is served again; the key-record lookup added for hosts that do not authenticate is POSIX-only, like the chal… | unmeasured |
| 94 | 5.1.85 | Fixed | Onboarding failure reasons no longer carry an absolute path or an error's raw text into the onboarding context, the onboarding tools' results or the onboarding… | unmeasured |
| 95 | 5.1.85 | Fixed | `omo thread send` to a thread on another device whose session is held (a paused goal, a person's Stop) now answers `queued` waiting on that hold, instead of `i… | unmeasured |
| 96 | 5.1.85 | Fixed | A delivery queued for a session whose engine waits on its own paused or blocked goal (or a stalled turn) is now delivered: the wake carrier opens the session a… | unmeasured |
| 97 | 5.1.85 | Fixed | A workflow run whose host process was killed (a crash, a reboot, a terminal restart) no longer stays shown as running after the session reopens. The reopened s… | unmeasured |
| 98 | 5.1.85 | Fixed | A session never takes over, pauses, stops, retries or cancels a workflow run that another live process is still running (including one still shutting down; a u… | unmeasured |
| 99 | 5.1.85 | Fixed | Sending a message that revives a finished node of a failed workflow run now takes that run over for this session until the revived node finishes: another proce… | unmeasured |
| 100 | 5.1.85 | Fixed | A retry or amend of a workflow run is refused ("still runs <node>") while a node revived by a send is still running, and works once that node finishes; a reviv… | unmeasured |
| 101 | 5.1.85 | Fixed | Automatic recovery never resumes a run the user stopped, even when the Stop lands while recovery is already looking at the run; a Resume resumes exactly the St… | unmeasured |
| 102 | 5.1.85 | Fixed | Cancelling a workflow run stops every child the run owns, including a finished node's child that resumed on its own and a child of a node an amendment removed.… | unmeasured |
| 103 | 5.1.85 | Fixed | While a cancelled or settled run still owns a running child, the run reports that its stop is owed, in the tool and the status widget. Until a repeated cancel … | unmeasured |
| 104 | 5.1.85 | Fixed | A finished child that starts work on its own after its node moved to a newer attempt, its node was removed, or its run is being cancelled or has ended, is stop… | unmeasured |
| 105 | 5.1.85 | Fixed | A message sent with task_send to a workflow child that is no longer its node's current attempt, whose node was removed, or whose run was cancelled is now refus… | unmeasured |
| 106 | 5.1.85 | Fixed | A re-run, retried, amended, recovered or messaged node never adopts, reuses, revives or runs beside a child left over from an earlier attempt (#11381, #9993). … | unmeasured |
| 107 | 5.1.85 | Fixed | Cancelling a failed workflow run while one of its nodes is revived by a message now stops that revived child. The run stays failed, and the node records how th… | unmeasured |
| 108 | 5.1.85 | Fixed | While you have stopped a workflow run, a finished node whose child starts work on its own is held instead of running. The node shows that a trigger was held (h… | unmeasured |
| 109 | 5.1.85 | Fixed | In a large workflow run, children that finish while later nodes are still being admitted are folded right away, and their dependents start, where finished chil… | unmeasured |
| 110 | 5.1.85 | Fixed | A workflow node whose child finishes and then resumes on its own is followed again: the node returns to running and folds the resumed turn's outcome, where the… | unmeasured |
| 111 | 5.1.85 | Fixed | A subagent whose turn ends on a provider usage limit no longer stays shown as running: the turn settles in bounded time, the next model of its chain is tried, … | unmeasured |
| 112 | 5.1.85 | Fixed | A child task whose turn ends while its own background work is still running (a detached eval cell, a background command, a monitor, its own children) is no lon… | unmeasured |
| 113 | 5.1.85 | Fixed | A background child no longer stays shown as running forever after a follow-up it refused: the finished run is restored when a warm revival prompt is refused, w… | unmeasured |
| 114 | 5.1.85 | Fixed | After a session reopens, a workflow node whose child could not be revived at once - no free child slot yet, or its task host not answering yet - no longer fail… | unmeasured |
| 115 | 5.1.85 | Fixed | Thread lists and reads show a session's reported hold and distinct waiting delivery count instead of plain idle. A host that misses the listing deadline leaves… | unmeasured |
| 116 | 5.1.85 | Fixed | A launch of omo with an isolated agent directory (for example a test or QA run of a local build beside the device's shared host) no longer rewrites the device-… | unmeasured |
| 117 | 5.1.85 | Fixed | A live lock owner no longer reads as dead when two processes disagree about the timezone or locale: on darwin/freebsd without `bun:ffi`, the `ps -o lstart=` st… | unmeasured |
| 118 | 5.1.85 | Fixed | OmO Native no longer asks the first-run telemetry consent question in an RPC session. On 5.1.84 the question was asked whenever a session's UI had a `confirm`,… | unmeasured |
| 119 | 5.1.85 | Fixed | The memory filesystem policy (the hard guard against reading another memory identity) now reaches senpi's file tools. It was registered when a session bound, a… | unmeasured |
| 120 | 5.1.85 | Fixed | thread client: refuse a dial whose key record is missing, or whose host does not authenticate while a key record names its endpoint. A host that challenges und… | unmeasured |
| 121 | 5.1.85 | Fixed | `omo setup` no longer repeats a malformed credential or config file's contents in its notices. When OpenCode's `auth.json`, the engine's `models.json`, an Open… | unmeasured |
| 122 | 5.1.85 | Fixed | A `thread_send` the target took into its steering queue no longer reads in the TUI as if it had arrived: the row says `steer queued for turn N: delivers at its… | unmeasured |
| 123 | 5.1.85 | Fixed | A send's answer now leads with its delivery state: the thread tool's result text and `omo thread send --json` put `kind`, `delivery` and `effective_mode` first… | unmeasured |
| 124 | 5.1.85 | Fixed | The memory-sync account-switch test no longer fails on Windows: its non-sync file used a name with `:`, which NTFS reads as an alternate data stream. Test fixt… | unmeasured |
| 125 | 5.1.85 | Fixed | The omo-ai/remote type declarations resolve when they are built on Windows: their module specifiers always use `/`. ([#15210](https://github.com/code-yeongyu/o… | unmeasured |
| 126 | 5.1.85 | Fixed | The SDK-proof, replay-owner and Linux session harness tests pass on Windows: paths are compared with the platform separator, case names use `/`, and leftover p… | unmeasured |
| 127 | 5.1.85 | Fixed | The github skill's attestations test expects the Windows file name the skill writes (`sha256-<hex>.jsonl`, since `:` is not allowed in a Windows file name). ([… | unmeasured |
| 128 | 5.1.85 | Fixed | PR screenshot uploads documented by the `github` skill run as one in-page script that returns only the user-attachments URL, so no token, cookie or form field … | unmeasured |
| 129 | 5.1.85 | Fixed | `auth.status` in the `github` skill reports `injected` for a token provider passed to `createClient({ token })` instead of claiming the gh login. ([#15060](htt… | unmeasured |
| 130 | 5.1.85 | Fixed | `thread_list` reports a host's engine version only from its `engineVersion` field: a null, non-string or over-128-character value leaves the row without `engin… | unmeasured |
| 131 | 5.1.85 | Fixed | Computer use v3: the review follow-ups of rows 16-19. A refused stop-marker commit leaves no temp file behind; an artifact extension cannot leave the artifact … | unmeasured |
| 132 | 5.1.85 | Fixed | Every example in the `browser` skill parses and accounts for the names it uses: each name is declared in its document's examples, is a platform global, or is l… | unmeasured |
| 133 | 5.1.85 | Fixed | Memory sync says why the service refused it (#12123). Settings -> Memory -> Sync across devices showed "The service refused this sync request." for every refus… | unmeasured |
| 134 | 5.1.85 | Fixed | `omo sync enable` on Linux and Windows can now create a recovery phrase for the first device whenever the service accepts phrase keys for the account. The hidd… | unmeasured |
| 135 | 5.1.85 | Fixed | `omo sync recover` now turns memory sync on for the recovered device. Before this fix, a recovered fresh device reported sync as on, but the service refused ev… | unmeasured |
| 136 | 5.1.85 | Fixed | When the OmO sync service requires a newer client (HTTP 426 `client_update_required`), memory sync now says "Update OmO on this device to keep syncing; sync is… | unmeasured |
| 137 | 5.1.85 | Fixed | Memory sync: signing out of one OmO account and into another on the same computer no longer leaves memory sync stuck. Every push on the new account used to fai… | unmeasured |
| 138 | 5.1.85 | Fixed | A memory edit reaches your other signed-in devices sooner. The device that made the edit now sends it 300 ms after the commit instead of 2 s, and skips a check… | unmeasured |
| 139 | 5.1.85 | Fixed | Memory sync: after an account switch, cleaning up the old sync journal no longer drops which account the journal belongs to, so the next sync on that device ke… | unmeasured |
| 140 | 5.1.85 | Fixed | The Codex plugin cache no longer drops linked dependencies when `CODEX_HOME` itself sits under a `node_modules/.bin` directory, and a dependency link whose tar… | unmeasured |
| 141 | 5.1.85 | Fixed | Recovery refuses on a device that is already part of the account's memory sync, so it can no longer rotate the account's other devices out. `omo sync recover` … | unmeasured |
| 142 | 5.1.85 | Fixed | Computer use v3: background input names the window or process it is for, and a call that asks for background delivery without a window is refused `BackgroundUn… | unmeasured |
| 143 | 5.1.85 | Fixed | `omo sync` ties the account it records, every pin write and every request it sends (the device listing of `omo sync status` included) to the exact sign-in it s… | unmeasured |
| 144 | 5.1.85 | Changed | `task_send` now resolves a task among the calling session's own tasks (the task's parent or root session), as `task_cancel` does. Without `all_scope`, a task o… | unmeasured |
| 145 | 5.1.85 | Changed | thread: a host that does not authenticate (an engine older than 2026.10.24-3, which publishes no key record; code-yeongyu/senpi#3795) is still served in this r… | unmeasured |
| 146 | 5.1.85 | Changed | Computer-use conformance fixtures: every case pins the `resumeToken` placeholder `per-process-random` instead of a literal token, and a protocol test keeps it … | unmeasured |
| 147 | 5.1.85 | Changed | When another device lists no engine of its own (`no_primary_endpoint`), the thread tools now give the steps that fix it in order: run `omo host ensure` on that… | unmeasured |
| 148 | 5.1.85 | Changed | The remote session and device-service tests' session-key and endpoint-key fixtures are now obviously fake values (`FAKE_session_key_test1`, `FAKE_endpoint_key_… | unmeasured |
| 149 | 5.1.85 | Changed | The SDK parity gate accepts a declared form for a scenario whose outcome a pull request changes on purpose: one `SDK-Parity-Changed: <scenario-id> <kind>` line… | unmeasured |
| 150 | 5.1.85 | Changed | The programming, ulw-execute and ulw-loop skills now hand off pushes, pull requests, CI waits and merges to the `github` skill after a commit made with the `gi… | unmeasured |
| 151 | 5.1.85 | Changed | The Codex copy of the `ulw-loop` skill names the `git` skill where it said `git-master`, matching the Senpi copy after the rename in #15050. `git-master` still… | unmeasured |
| 152 | 5.1.85 | Changed | config.status reports diagnostics by kind and count and files by scope. ([#15203](https://github.com/code-yeongyu/oh-my-openagent/pull/15203)) | unmeasured |
| 153 | 5.1.85 | Changed | `task_cancel` now cancels only tasks of the calling session (the task's parent or root session), the same rule `task_send` uses. A task outside the caller's ow… | unmeasured |
| 154 | 5.1.85 | Changed | The device service bootstrap that every interactive omo start runs in the background now goes through the internal `omo __device-service-bootstrap --json` entr… | unmeasured |
| 155 | 5.1.85 | Changed | Computer use v3 tests: the fake backend's scenarios can carry the consent view a host hands the engine, and the exec cases that ran without one now state it ex… | unmeasured |
| 156 | 5.1.85 | Changed | The browser skill's bundled runtime is omowright 0.3.10 (was 0.3.4, #15088). No API change. | unmeasured |
| 157 | 5.1.85 | Changed | Memory sync sends a small edit to the sync service in one request instead of three when the service supports it, so it reaches your other devices about 2 s soo… | unmeasured |
| 158 | 5.1.85 | Changed | A device's second and later memory edits in a row reach the sync service with one request fewer: the device keeps the record of what it just sent instead of re… | unmeasured |
| 159 | 5.1.85 | Changed | The memory-sync commands load their implementation on first use instead of at startup, which makes the main extension bundle about 25 KB smaller (#11911). ([#1… | unmeasured |
| 160 | 5.1.85 | Changed | Internal: the Windows backend's comment on its posted key route now states what the Alt flag means, that the Alt key's own messages always carry it, and the on… | unmeasured |
| 161 | 5.1.85 | Changed | Computer-use engine crates: duplicate split imports of the core error types are folded into one import per module (the fake backend's desktop and scripting tes… | unmeasured |
| 162 | 5.1.85 | Added | Computer use v3: the SP-M probe for macOS private symbols (`crates/omo-computer-backend-macos/probes/probe-sp-m.ts`) and its ledger `macos-spi.tsv`, one row pe… | unmeasured |
| 163 | 5.1.85 | Added | Computer use: a probe ledger records what a GitHub-hosted macOS 15 and 26 runner allows for a binary we build ourselves. Accessibility reads, window capture, a… | unmeasured |
| 164 | 5.1.85 | Added | **Computer use v3 on macOS: window capture and displays.** The macOS backend lists windows from its own window-server enumerator, keyed by window number, proce… | unmeasured |
| 165 | 5.1.85 | Added | **Computer use v3 on macOS: the accessibility backend.** macOS windows are read and driven through accessibility with one batched attribute read per element, u… | unmeasured |
| 166 | 5.1.85 | Added | Computer use: the eight-signal disturbance sentinel for macOS (`script/qa/computer/sentinel/`, workflow `computer-sentinel-macos.yml`) records whether an agent… | unmeasured |
| 167 | 5.1.85 | Added | The `github` skill ships as a built-in. It is the route for any GitHub work (pull requests, waiting for CI, issues, Actions runs and logs, releases, search, re… | unmeasured |
| 168 | 5.1.85 | Added | Computer use v3: the settle primitive lands - one event-fed, deadline-bounded settle with a single constant table, the loading-indicator wait, waitFor predicat… | unmeasured |
| 169 | 5.1.85 | Added | Computer use v3: frames, coordinate basis, display epochs and the display list land; a call against an old display epoch refuses. The conformance replay driver… | unmeasured |
| 170 | 5.1.85 | Added | Computer use v3: the takeover gate and the session state. Input waits while the user works in the target window, the screen is locked or the machine sleeps, an… | unmeasured |
| 171 | 5.1.85 | Added | Computer use v3: consent, the foreground lease and the window reservation. A human grant opens a single-holder foreground lease; background input is the defaul… | unmeasured |
| 172 | 5.1.85 | Added | The `omo-relay` skill teaches thread work across devices from a js eval cell: listing threads and devices, naming a thread on another device, create, read, sen… | unmeasured |
| 173 | 5.1.85 | Security | Installs resolve `seroval` 1.6.12 instead of 1.5.4 (GHSA-p6vx-979v-rg4c, critical): `@opentui/solid`, `@opentui/core` and `@opentui/keymap` move to `^0.9.9`, w… | unmeasured |

## How a round closes a row

1. Run `git log --no-merges v5.1.84..v5.1.90 -- <area>` for the area the entry names.
2. Read the upstream diff, then find the mhc counterpart by behaviour, not by file name.
3. Record `port`/`ported`/`n/a` with the mhc path in this table, and add a parity fragment in the
   crate that owns the behaviour.
4. Move the `PINS.md` `oh-my-openagent` row to `51654f5f7f` only when every row here reads
   `port`, `ported` or `n/a`.
