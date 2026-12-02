# senpi v2026.11.23..v2026.12.1-6 sync

Range: `47333c26cdba` (v2026.11.23, the engine omo v5.1.84 ships) to `95fd841bbee2` (v2026.12.1-6).

This round has not ported anything yet. It records the range as open scope with real counts, so the
next round starts from measurement instead of a guess.

## The range

`git log --no-merges v2026.11.23..v2026.12.1-6` is 2195 commits; the tree diff is 2974 files,
+129208/-36721.

| area | files changed |
|---|---:|
| `packages/coding-agent` | 2376 |
| `packages/senpi-codemode` | 174 |
| `packages/ai` | 134 |
| `.agents/skills` | 74 |
| `packages/agent` | 29 |
| `packages/machine-ops` | 17 |
| `packages/pty` | 15 |
| `packages/tui` | 14 |
| `.github/workflows` | 14 |
| `packages/session-backends` | 5 |
| `crates/senpi-pty` | 4 |

22 releases are in the range, listed in the count table below.

## Counts

| release | entries |
|---|---:|
| 2026.12.1-6 | 4 |
| 2026.12.1-5 | 2 |
| 2026.12.1-4 | 2 |
| 2026.12.1-3 | 7 |
| 2026.12.1-2 | 25 |
| 2026.12.1 | 29 |
| 2026.11.30-5 | 26 |
| 2026.11.30-4 | 46 |
| 2026.11.30-3 | 1 |
| 2026.11.30-2 | 2 |
| 2026.11.30 | 10 |
| 2026.11.29-4 | 8 |
| 2026.11.29-3 | 4 |
| 2026.11.29-2 | 6 |
| 2026.11.29 | 8 |
| 2026.11.28-2 | 33 |
| 2026.11.28-1 | 1 |
| 2026.11.28 | 20 |
| 2026.11.27 | 10 |
| 2026.11.26 | 2 |
| 2026.11.25 | 18 |
| 2026.11.24 | 4 |
| **total** | **268** |

By category: Changed 18, Fixed 185, Removed 1, Added 60, Breaking Changes 4.

## Breaking changes first

A round settles these four before anything else:

1. [2026.11.29-2] `SessionManager` body reads (`getEntries`, `getBranch`, `getFullBranch`, `getEntry`, `getLeafEntry`, `getChildren`, `getTree`, `buildSessionContext`, `buildContextEntries`, `buildSessionProjection`, `reduceHistory`, `createBranchedSession`) now return Promises and take `{ signal }`; new `entries()` streams them, and pending reads reject with `SessionDisposedError` when the session is disposed ([#7445](https://github.com/code-yeongyu/senpi/pull/7445))

2. [2026.11.29-2] Migration: `await` each read (an extension handler that reads becomes `async`), fold long histories with `for await (const entry of ctx.sessionManager.entries({ signal }))`, and catch `SessionDisposedError` in timers and watchers that read ([#7445](https://github.com/code-yeongyu/senpi/pull/7445))

3. [2026.11.29] A socket host refuses every non-exempt session command from a connection not attached to the session with `session_not_attached`; `SENPI_RPC_REQUIRE_ATTACH` is no longer read. `SENPI_RPC_ALLOW_UNATTACHED=1` serves them again until its removal after 2027-01-31; it is a migration aid, not a security boundary ([#7598](https://github.com/code-yeongyu/senpi/pull/7598))

4. [2026.11.29] An unattached caller of a gated session command gets `session_not_attached` whether or not the session exists; `unknown_session` is answered only after attaching. The exception is `unload_session` of a session sealed by output overflow, which refuses reattach and can only be unloaded ([#7598](https://github.com/code-yeongyu/senpi/pull/7598))

## Entries

| # | release | category | upstream PR | entry | verdict |
|---:|---|---|---|---|---|
| 1 | 2026.12.1-6 | Changed | #7990 | Behaviour change: a model fallback now ends with its turn. The new default `retry.fallbackRevertPolicy: "turn"` starts every turn on the chosen model; `"cooldo… | unmeasured |
| 2 | 2026.12.1-6 | Fixed | #7990 | A provider policy refusal no longer switches the session to a fallback model: the turn ends as `agent_end.failure.category: "policy_refusal"`, and the refused … | unmeasured |
| 3 | 2026.12.1-6 | Fixed | #7986 | `interrupt { background: "stop" }` stops and names the eval cells the interrupted turn detached, and the Chrome of a stopped cell's WebViews exits once no othe… | unmeasured |
| 4 | 2026.12.1-6 | Removed | #7990 | The refusal-pinned fallback and its release on compaction ([#7990](https://github.com/code-yeongyu/senpi/pull/7990)) | unmeasured |
| 5 | 2026.12.1-5 | Added | #7985 | RPC `abort` / `interrupt` with `intent: "stop"` take `keepQueued: true` (capability `stop_keep_person_queued`): the Stop pauses automatic work as before, while… | port: the Stop surface exists (crates/maho-interactive/src/session_control_rpc_commands.rs `intent == "stop"`, crates/maho-rpc/src/connection_handler.rs:2931, pause_command_validation.rs:15) but the new `keepQueued: true` option and the `stop_keep_person_queued` capability are absent (repo-wide grep for keepQueued/keep_queued: 0 hits) - target those three sites plus the capability list |
| 6 | 2026.12.1-5 | Fixed | #7776 #7973 #7976 | Re-lands [#7776](https://github.com/code-yeongyu/senpi/pull/7776) (reverted by [#7973](https://github.com/code-yeongyu/senpi/pull/7973)) without breaking the s… | unmeasured |
| 7 | 2026.12.1-4 | Fixed | #7981 | An MCP server with no tool catalog yet (for example one that needs `/mcp auth`) no longer logs `MCP server <unknown> has 0 exposed tools after includeTools/exc… | unmeasured |
| 8 | 2026.12.1-4 | Fixed | #7982 | A session opened with `open_session.persona` keeps its persona and folder across every reopen of its file (an unload, an idle park, a handoff, a fresh host, a … | unmeasured |
| 9 | 2026.12.1-3 | Added | #7953 | `open_session.persona.grants`: an IAM-style session policy. Present, only the listed grants hold; the engine withholds context files, skills, prompt templates … | unmeasured |
| 10 | 2026.12.1-3 | Added | #7974 | RPC `open_session` replies carry the session's `durableSessionId` beside the routing `sessionId` ([#7974](https://github.com/code-yeongyu/senpi/pull/7974)) | unmeasured |
| 11 | 2026.12.1-3 | Changed | #7776 | A restarted RPC host reopens only the retained sessions that were loaded when its predecessor ended and have work to resume, read from the records on disk with… | unmeasured |
| 12 | 2026.12.1-3 | Changed | #7776 | `list_sessions` lists every retained session parked on the endpoint (a restart's, the idle sweep's, an unload's) as a `dormant: true` row with its durable id a… | unmeasured |
| 13 | 2026.12.1-3 | Changed | #7973 | The two senpi#7776 entries above are reverted: a restarted RPC host again reopens every retained session that was loaded when its predecessor ended, `list_sess… | unmeasured |
| 14 | 2026.12.1-3 | Fixed | #7803 | `senpi host` JSON answers written to a pipe arrive whole instead of cut at the 64 KiB pipe buffer ([#7803](https://github.com/code-yeongyu/senpi/pull/7803)) | unmeasured |
| 15 | 2026.12.1-3 | Fixed | #7967 | A reopened session restores its RPC effect and client-admission receipts from the load's own pass instead of streaming the whole transcript twice more, and the… | unmeasured |
| 16 | 2026.12.1-2 | Added | #7084 | `/stop all` and the `stop_session` tool stop everything a session owns for good: the goal is cleared, every monitor (persistent ones included) and background s… | unmeasured |
| 17 | 2026.12.1-2 | Added | #7084 | Extension API: the `session_stop` event and `ctx.stopSession()`; each handler is bounded by the `session_shutdown` handler budget and a failing or hung one is … | unmeasured |
| 18 | 2026.12.1-2 | Added | #7084 | `/stop all` typed while a turn runs ends that turn first, so the turn cannot arm a monitor or spawn a child after the stop ([#7084](https://github.com/code-yeo… | unmeasured |
| 19 | 2026.12.1-2 | Added | #7463 | `@code-yeongyu/senpi/engine`: `LaunchOptions` and `engine.launch.interactive`, `print`, `rpc`, `hand` and `headless`; the endpoint selector and presenter input… | unmeasured |
| 20 | 2026.12.1-2 | Added | #7491 | `unload_session { children: "detach" }` answers `detached`: the child sessions open on the host that it left running (`[]` when none; absent on an unload that … | unmeasured |
| 21 | 2026.12.1-2 | Added | #7867 | RPC clients can see the session's live background work (detached eval cells and background bash sessions) with `list_background` and the opt-in `background_set… | unmeasured |
| 22 | 2026.12.1-2 | Added | #7870 | RPC: an `account_usage_limit` refusal carries `errorData.resetsAt` (epoch ms) when the provider stated when the limit resets ([#7870](https://github.com/code-y… | unmeasured |
| 23 | 2026.12.1-2 | Added | #7925 | `senpi host status --json` (and `status --all`) generation rows carry `host: { pid, osStart }`, the engine host child the generation's supervisor spawned, reco… | unmeasured |
| 24 | 2026.12.1-2 | Added | #7950 | `pi.registerSecretResolver({ prefix, resolve })` and `ctx.resolveSecretForFill`: a browser library in an eval cell fills a field by secret reference, and the r… | unmeasured |
| 25 | 2026.12.1-2 | Fixed | - | On Windows, `host stop --expected-generation` no longer accepts a reused process id after the generation record was rewritten, and refuses an answering host th… | unmeasured |
| 26 | 2026.12.1-2 | Fixed | - | An RPC host whose key deadline worker never starts now refuses startup instead of blocking forever on the internal key read ([#4853](https://github.com/code-ye… | unmeasured |
| 27 | 2026.12.1-2 | Fixed | - | `senpi host session` exits with the usage code for every `invalid_launch_profile: <detail>` refusal instead of a refusal or host error ([#3283](https://github.… | unmeasured |
| 28 | 2026.12.1-2 | Fixed | #7343 | `find_session` reads a 4 KiB first chunk of each session file header instead of 64 KiB, extending to the same limit only for a longer first line ([#7343](https… | unmeasured |
| 29 | 2026.12.1-2 | Fixed | #7397 | `senpi host session <durable id>` finds the same session files `find_session` does, including files directly in `sessions/`; `find_session`'s `unknown` is docu… | unmeasured |
| 30 | 2026.12.1-2 | Fixed | #7429 | A pending `senpi host handoff --when idle` is abandoned as `handover_blocked` (`idle_wait_expired`) after 10 minutes without an idle point, so a host whose ses… | unmeasured |
| 31 | 2026.12.1-2 | Fixed | #7429 | A host handoff orders omo dev builds (`0.0.0-omob...`) by their build epoch, so a later dev build is no longer refused `older_engine` ([#7429](https://github.c… | unmeasured |
| 32 | 2026.12.1-2 | Fixed | #7490 | A prompt's `clientMessageId` and an admitted delivery's `deliveryId` are one id per session: the same message under an admitted id is answered as that admissio… | unmeasured |
| 33 | 2026.12.1-2 | Fixed | - | External deliveries survive a session unload after a positive receipt, even if the first turn never wrote the brief. A receiver that cannot persist the deliver… | unmeasured |
| 34 | 2026.12.1-2 | Fixed | #7545 | An RPC host that starts slowly on a loaded machine is no longer stopped at the first deadline while it is still working. A startup phase the host is actively w… | unmeasured |
| 35 | 2026.12.1-2 | Fixed | #7569 | `host gc` and the budgeted gc pass collect endpoint directories that nothing names once nothing in them has changed for 14 days and no process they record is r… | unmeasured |
| 36 | 2026.12.1-2 | Fixed | #7930 | A host session's control-endpoint registration `dispose()` now resolves only after its inbox watch stopped writing into the inbox directory, so a registrant th… | unmeasured |
| 37 | 2026.12.1-2 | Fixed | #7934 | The Anthropic subscription auth lane takes its transient-retry wait from its boundary, so a test can answer the backoff without racing real timers against the … | unmeasured |
| 38 | 2026.12.1-2 | Fixed | #7937 | `senpi host status` and host gc no longer take an unrelated process for an endpoint's socket holder when lsof matches a recycled inode of an orphaned listener:… | unmeasured |
| 39 | 2026.12.1-2 | Fixed | #7939 | A stdio MCP server that speaks only the 2026-07-28 revision and answers discovery after the 2 s probe window now connects, even when it rejects `initialize` wi… | unmeasured |
| 40 | 2026.12.1-2 | Fixed | #7942 | An extension that uses an async `SessionManager` read without `await` (iterating `ctx.sessionManager.getBranch()`, calling `.filter` on it, reading `buildSessi… | unmeasured |
| 41 | 2026.12.1 | Added | #7085 | `open_session` takes `forkFrom` (a durable id, or a session file path inside this host's session folder) and opens a fork of that session: a new session with i… | unmeasured |
| 42 | 2026.12.1 | Added | #7283 | `get_state` reports whether a session owns work and the live counts for its wake sources ([#7283](https://github.com/code-yeongyu/senpi/pull/7283)). | unmeasured |
| 43 | 2026.12.1 | Added | #7307 | `get_protocol_info` on a multi-session host now includes `connectionId`, the asking connection's own id, so a client can recognise the `raisedBy` of questions … | unmeasured |
| 44 | 2026.12.1 | Added | #7593 | RPC: an opener can ask that only the run's designated answerer resolve its permission prompts and questions (`open_session.designatedAnswerer: true`, capabilit… | unmeasured |
| 45 | 2026.12.1 | Added | #7857 | MCP servers accept `protocol: "auto" \| "legacy" \| "2026-07-28"` to pin the protocol revision; `legacy` starts with `initialize`, as pi does ([#7857](https://gi… | unmeasured |
| 46 | 2026.12.1 | Added | #7858 | `senpi mcp add\|remove\|list\|login\|logout` manages MCP servers from a shell with pi's flags and exit codes; `list --json` exits 1 when an entry is invalid or a s… | unmeasured |
| 47 | 2026.12.1 | Added | #7858 | `/mcp login <server>` as another name for `/mcp auth <server>` ([#7858](https://github.com/code-yeongyu/senpi/pull/7858)) | unmeasured |
| 48 | 2026.12.1 | Added | #7858 | `mcp_list_resource_templates` lists the URI templates of connected MCP servers ([#7858](https://github.com/code-yeongyu/senpi/pull/7858)) | unmeasured |
| 49 | 2026.12.1 | Added | #7858 | MCP config reads pi's server keys (`timeout`, `description`, `type: "streamable-http"`, `oauth.scope`, `oauth.clientName`, `exposure: "deferred"`), and a proje… | unmeasured |
| 50 | 2026.12.1 | Added | #7879 | `read_extension_state`: an RPC client reads an extension's state without attaching to a session. It reaches only handlers registered with `pi.rpc.handle(name, … | unmeasured |
| 51 | 2026.12.1 | Added | #7889 | RPC session state (`get_state`, `open_session.state`, `get_snapshot.state`, the terminal control endpoint) carries `streamStartTimeoutMs`, the provider stream-… | unmeasured |
| 52 | 2026.12.1 | Added | #7901 | `OMO_ENGINE_ONLY_ENV` / `SENPI_ENGINE_ONLY_ENV`: a launch-provided, comma-separated list of environment names only the engine and its extensions may read; the … | unmeasured |
| 53 | 2026.12.1 | Added | #7912 | RPC `account_remove` and `senpi host session remove-account` answer `next`: the account that takes over for the session (`{ name }`), `null` when none remains,… | unmeasured |
| 54 | 2026.12.1 | Changed | #7856 | MCP: the default request timeout is 60 seconds; tool calls that report progress keep running up to ten times that, and stdio servers get 2 seconds to exit afte… | unmeasured |
| 55 | 2026.12.1 | Changed | #7857 | MCP servers see the application's name, title and package version as `clientInfo` instead of `senpi-mcp-client` `0.0.0` ([#7857](https://github.com/code-yeongy… | unmeasured |
| 56 | 2026.12.1 | Changed | #7857 | An MCP connection remembers whether its server is legacy or 2026-07-28, so reconnects to a legacy server skip the discovery probe ([#7857](https://github.com/c… | unmeasured |
| 57 | 2026.12.1 | Changed | #7858 | One unknown key or invalid MCP server entry no longer disables the whole config file: unknown keys are ignored with a diagnostic and only the bad entry is list… | unmeasured |
| 58 | 2026.12.1 | Changed | #7858 | MCP config refuses only a whole `env` or `headers` value starting with `!`; `$(` and `!` elsewhere are passed as written ([#7858](https://github.com/code-yeong… | unmeasured |
| 59 | 2026.12.1 | Changed | #7898 | `host ensure` names each startup phase and each step of 1 s or more on stderr as it completes, so a start its caller ends early still shows how far it got ([#7… | unmeasured |
| 60 | 2026.12.1 | Fixed | #7088 | A socket host started from one install of a build is replaced by another install of the same build once its own install is removed (`host ensure`, or an idle h… | unmeasured |
| 61 | 2026.12.1 | Fixed | #7454 | A host restart no longer re-runs sessions whose last turn ended on a provider error such as a 429 rate limit; those sessions stay paused with the reason `ended… | unmeasured |
| 62 | 2026.12.1 | Fixed | #7454 | A goal whose last turn ended on a provider error no longer asks the provider again as soon as its session reopens after a restart; it waits out the remaining r… | unmeasured |
| 63 | 2026.12.1 | Fixed | #7856 | MCP: a tool call that timed out is no longer sent to the server a second time ([#7856](https://github.com/code-yeongyu/senpi/pull/7856)) | unmeasured |
| 64 | 2026.12.1 | Fixed | #7856 | MCP: transient HTTP failures (connection refused, 408, 429, 503) are retried where the request cannot have run, and an HTTP server's notification stream is reo… | unmeasured |
| 65 | 2026.12.1 | Fixed | #7856 | MCP: a slow or busy legacy server no longer loses its running call to an unanswered health ping ([#7856](https://github.com/code-yeongyu/senpi/pull/7856)) | unmeasured |
| 66 | 2026.12.1 | Fixed | #7856 | MCP: on Windows, disconnecting a stdio server ends its whole process tree ([#7856](https://github.com/code-yeongyu/senpi/pull/7856)) | unmeasured |
| 67 | 2026.12.1 | Fixed | #7857 | A legacy stdio MCP server that stops answering after the discovery probe is restarted once without the probe instead of timing out ([#7857](https://github.com/… | unmeasured |
| 68 | 2026.12.1 | Fixed | #7857 | An MCP config entry with `type: "sse"`, a non-loopback `oauth.callbackUrl`, a cleartext non-loopback `oauth.authServerMetadataUrl`, or a literal `oauth.clientS… | unmeasured |
| 69 | 2026.12.1 | Fixed | #7858 | MCP resource templates were never collected into the server catalog ([#7858](https://github.com/code-yeongyu/senpi/pull/7858)) | unmeasured |
| 70 | 2026.11.30-5 | Added | - | `host stop --drain --instance <id> --if-idle` atomically refuses busy or attached generations before draining, with optional `--wait-ms` exit evidence ([#6819]… | unmeasured |
| 71 | 2026.11.30-5 | Added | #7854 | MCP URL-mode elicitation in both protocol eras: the URL opens in the browser only after the user chooses Open ([#7854](https://github.com/code-yeongyu/senpi/pu… | unmeasured |
| 72 | 2026.11.30-5 | Added | #7855 | MCP servers accept `oauth.clientSecret` (reference object recommended), `oauth.clientRegistration` (`auto`, `cimd`, `dcr`) and a per-server loopback `oauth.cal… | unmeasured |
| 73 | 2026.11.30-5 | Added | #7855 | MCP servers accept `oauth.authServerMetadataUrl`, an authorization server metadata document used instead of discovery for servers whose discovery is missing or… | unmeasured |
| 74 | 2026.11.30-5 | Added | #7855 | MCP OAuth adds `offline_access` to the requested scope where the authorization server offers it, so OpenID Connect style servers issue refresh tokens ([#7855](… | unmeasured |
| 75 | 2026.11.30-5 | Added | #7890 | Gateway follow-ups can start at a reserved turn number (`start_turn_epoch`), other runs skip reserved numbers (`pi.session.reserveTurnsThrough`), and a restart… | unmeasured |
| 76 | 2026.11.30-5 | Added | #7891 | `engine.models.list` marks each model `available` when its provider has configured auth and lists only those with `available: true`, so a caller can list exact… | unmeasured |
| 77 | 2026.11.30-5 | Added | #7900 | `senpi host session accounts <ref>` lists a session's connected provider accounts (never a credential), `senpi host session remove-account <ref> <provider> <na… | unmeasured |
| 78 | 2026.11.30-5 | Added | #7900 | RPC `account_remove` refusals carry `errorCode` `account_not_found`, `env_account` or `linked_signin` ([#7900](https://github.com/code-yeongyu/senpi/pull/7900)) | unmeasured |
| 79 | 2026.11.30-5 | Fixed | #6573 | A compact `open_session` that is cancelled while it runs no longer gets a second response when ending its route fails ([#6573](https://github.com/code-yeongyu/… | unmeasured |
| 80 | 2026.11.30-5 | Fixed | #6596 | A compact `open_session`, `subscribe_sessions` or `reset_stream` sent while the connection is recovering from an overflow no longer goes unanswered ([#6596](ht… | unmeasured |
| 81 | 2026.11.30-5 | Fixed | #7290 | Worker sessions acknowledge a refused grant answer with its own frame ID, as in-process sessions do ([#7290](https://github.com/code-yeongyu/senpi/pull/7290)). | unmeasured |
| 82 | 2026.11.30-5 | Fixed | #7332 | `release_session` without `interrupt` no longer ends a live background job: it refuses with the job's wake source named; with `interrupt` the answer names what… | unmeasured |
| 83 | 2026.11.30-5 | Fixed | #7834 | A credential refusal (401) no longer falls back to another model of the same provider; the original error is the turn's error ([#7834](https://github.com/code-… | unmeasured |
| 84 | 2026.11.30-5 | Fixed | #7854 | MCP elicitation prompts name the requesting server and offer Decline on legacy connections, honour defaults, titled and multi-select choices and field rules, a… | unmeasured |
| 85 | 2026.11.30-5 | Fixed | #7855 | MCP OAuth uses a configured client metadata URL only where the authorization server supports it and otherwise registers a client, instead of failing with inval… | unmeasured |
| 86 | 2026.11.30-5 | Fixed | #7855 | `/mcp auth-start` redirects to a real loopback listener instead of port 0, completes from the browser callback or `/mcp auth-complete`, and closes the listener… | unmeasured |
| 87 | 2026.11.30-5 | Fixed | #7855 | MCP OAuth always requests configured `oauth.scopes` (joined with a server's challenge scope) instead of using them only when the server lists no scopes ([#7855… | unmeasured |
| 88 | 2026.11.30-5 | Fixed | #7855 | MCP background connects no longer register a client with a port-0 redirect URI when a server answers 401; they report that sign-in is needed and leave registra… | unmeasured |
| 89 | 2026.11.30-5 | Fixed | #7855 | MCP HTTP servers with only non-credential headers (for example a tenant header) still offer OAuth sign-in on a 401 ([#7855](https://github.com/code-yeongyu/sen… | unmeasured |
| 90 | 2026.11.30-5 | Fixed | #7872 | A second OS user on the same computer can start an RPC host: the ensure-lock directory is per user and private, and a planted or foreign one is refused with `h… | unmeasured |
| 91 | 2026.11.30-5 | Fixed | #7874 | After a Bun global self-update, `senpi` starts again: the launcher repair execs the installed package's `bin` instead of a missing `dist/cli.js` ([#7874](https… | n/a: install.sh installs a native release payload behind a stable R/mhc launcher (no npm/bun global package), so a Bun self-update launcher repair has no home; dist/cli.js appears only as the lsp-daemon runtime asset (crates/maho-cli/src/senpi_install.rs:93) |
| 92 | 2026.11.30-5 | Fixed | #7875 | MCP OAuth refuses protected resource metadata that names another service, sends the metadata's resource exactly as written, follows the server's 401 challenge … | port: crates/builtins/maho-ext-mcp/src/auth: no check that protected-resource metadata names this service (grep get("resource") in auth/ = 0 hits) and the resource sent is normalize_resource_url(server_url) (auth/oauth.rs:71), not the metadata's exact value |
| 93 | 2026.11.30-5 | Fixed | #7877 | A modern (2026-07-28) MCP server that rejects an access token mid-session gets one locked token refresh and one resend instead of "use /mcp auth-start", and a … | ported: crates/builtins/maho-ext-mcp/src/modern/http_fetch.rs:108 on 401/insufficient_scope calls auth.force_refresh() once and resends once, then answers NeedsAuth |
| 94 | 2026.11.30-5 | Fixed | #7883 | MCP: on 2026-07-28 connections the configured `logLevel` is sent with every request when the server declares `logging`, and server log messages of operations t… | port: grep "logging" in crates/builtins/maho-ext-mcp/src/modern/*.rs = 0 hits, so the configured log level is never sent on a 2026-07-28 request; config logLevel only filters server notifications (connection.rs:598) |
| 95 | 2026.11.30-5 | Fixed | #7887 | A linked agent on macOS reports a missing, unreadable or stale Claude sign-in by its own code instead of a false "expired", and never waits on a Keychain promp… | ported: crates/builtins/maho-ext-anthropic-subscription/src/errors.rs:147 classifies "not logged in" (locked keychain) as LoginUnreadable, and failover.rs:783-791 keeps it out of shared auth blocks instead of reporting expired |
| 96 | 2026.11.30-4 | Added | #7814 | `senpi host stop --immediate` (and `host.stop({ immediate: true })`): an owner's stop that does not wait out a stalled host child ([#7814](https://github.com/c… | port: crates/maho-cli/src/cli/host_command.rs ParsedHostArgs has drain/force/wait_ms but no immediate flag, and crates/maho-rpc/src/host_stop.rs has no immediate stop |
| 97 | 2026.11.30-4 | Added | #7820 | `host ensure` answers `startup: { steps_ms, phases }` (where the start spent its time) and names any step or startup phase of 1 s or more on stderr ([#7820](ht… | port: grep steps_ms across crates/ = 0 hits; crates/maho-rpc/src/host_ensure.rs answers the ensure result without startup:{steps_ms,phases} |
| 98 | 2026.11.30-4 | Added | #7850 | RPC `person_inputs` connection role and `origin: "person"` on `prompt` / `steer` / `follow_up`: one connection can mark individual inputs as a person's, refuse… | port: crates/maho-rpc/src/connection_roles.rs knows only interactive_user/task_parent; grep person_inputs = 0 hits and no origin:"person" on prompt/steer/follow_up in maho-rpc (maho-core has InputOrigin::Person only for agent_session.rs:3270) |
| 99 | 2026.11.30-4 | Added | #7861 | RPC `abort` and `interrupt` take `keepQueued: true` (capability `abort_keep_queued`): the turn is aborted as before, and the input queued behind it starts the … | port: grep keepQueued/keep_queued across crates/ = 0 hits, so the abort_keep_queued capability and the keep-queued flag are absent from crates/maho-rpc/src/abort_grace.rs and connection_handler.rs |
| 100 | 2026.11.30-4 | Changed | #7813 | A host start reuses the runtime file digests of unchanged files instead of re-hashing its whole executable, about 350 ms faster for a compiled host ([#7813](ht… | port: crates/maho-rpc/src/runtime_build_id.rs re-hashes every runtime file at each host start; grep digest_cache/file_digest/mtime in that file = 0 hits, so unchanged files are not reused |
| 101 | 2026.11.30-4 | Changed | #7851 | MCP OAuth gains shared building blocks for reading a server's 401/403 challenge, discovering its authorization server with typed failures, and selecting the re… | ported: crates/builtins/maho-ext-mcp/src/auth/challenge.rs:21 parse_www_authenticate + step_up_required:104, auth/oauth_issuer.rs issuer validation and auth/oauth_errors.rs typed failures are the shared OAuth building blocks |
| 102 | 2026.11.30-4 | Fixed | #6545 | On the multi-session host, a host-level command whose handler fails unexpectedly is answered `success: false` with `errorCode: "internal_error"` and the cause … | port: grep "internal_error" in crates/maho-rpc = 0 hits; host command replies only carry named refusals (connection_handler.rs:2598 sets success:false with a specific error) |
| 103 | 2026.11.30-4 | Fixed | #7087 | A supervised RPC host authenticates a new client in bounded time while its sessions keep the engine busy: a spare, already-authenticated engine connection make… | port: no spare pre-authenticated engine connection exists: grep "spare" in crates/maho-rpc/src/*.rs matches only #[error(transparent)]; client auth is serialized in crates/maho-rpc/src/socket_auth.rs |
| 104 | 2026.11.30-4 | Fixed | #7229 | Startup no longer freezes input while a large cached MCP tool catalog loads; tool schemas compile on first use ([#7229](https://github.com/code-yeongyu/senpi/p… | port: crates/builtins/maho-ext-mcp/src/service.rs:686 still reads the catalog cache synchronously at start, and modern/tool_schema.rs compiles schemas during catalog build rather than on first use |
| 105 | 2026.11.30-4 | Fixed | #7242 | show_html_page reads local images bounded at the 10 MiB cap straight from the file descriptor instead of an unbounded whole-file read, and writes each page und… | port: crates/builtins/maho-ext-html-render/src/images.rs:198 reads each local image with tokio::fs::read (whole file) and only re-checks the 10 MiB cap afterwards; no bounded read from the file descriptor |
| 106 | 2026.11.30-4 | Fixed | - | Keep recently used skill sources under cache pressure and reread sources when the filesystem reports zero change time. | port: crates/maho-skills/src has no skill-source cache at all (grep cache/mtime/modified in that dir = 0 hits), so neither the under-pressure retention nor the zero-ctime reread exists |
| 107 | 2026.11.30-4 | Fixed | #7255 | Package resolution returns each selected skill root once, even when it contains several skills ([#7255](https://github.com/code-yeongyu/senpi/pull/7255)). | port: crates/maho-skills/src/root.rs resolves a single root path; grep "package" in crates/maho-skills/src = 0 hits, so there is no package resolution that could return a root once |
| 108 | 2026.11.30-4 | Fixed | #7262 | Preserve queued user messages when a session move loses its release reply or fails before export. Reclaim restores each message once ([#7262](https://github.co… | port: crates/maho-rpc/src/session_move_commands.rs move_session and session_relocation*.rs contain no queued-input handling (grep pending_input/queued/reclaim across them = 0 hits), so no reclaim path restores messages |
| 109 | 2026.11.30-4 | Fixed | #7271 | MCP shutdown no longer reports a pending startup catalog write as settled; it waits for background startup work within the configured disposal deadline ([#7271… | port: crates/builtins/maho-ext-mcp/src/service.rs:1700 dispose() calls deferred.clear() and deferred_registration.clear() without waiting for that background startup work |
| 110 | 2026.11.30-4 | Fixed | #7273 | When queued image-only inputs arrive out of order, the session removes the delivered image instead of the first image with empty text ([#7273](https://github.c… | port: crates/maho-core/src/agent_session.rs:21458 remove_queued_input picks the first entry whose message.text == text, so an out-of-order image-only input (empty text) removes the wrong queued image |
| 111 | 2026.11.30-4 | Fixed | #7286 | RPC clients can match a replacement announcement to the previous session using its durable ID and file ([#7286](https://github.com/code-yeongyu/senpi/pull/7286… | port: crates/maho-rpc/src/host_handoff_announcement.rs:52 builds RpcHostLifecycleEvent::HostSuperseded with only instanceId, generation and the successor socket; no previous durable session id or file |
| 112 | 2026.11.30-4 | Fixed | #7301 | `/login` with an API key now says whether the provider accepted the key, rejected it, or could not be checked; the key stays saved ([#7301](https://github.com/… | ported: crates/maho-core/src/verify_api_key.rs defines ApiKeyVerification Ok/Failed{Rejected,Unreachable,Unsupported} and verifies without storing, wired into the login reply at crates/maho-rpc/src/connection_handler.rs:1407 |
| 113 | 2026.11.30-4 | Fixed | #7306 | `--help` no longer shows stale extension flags after a same-size edit or a new extension made within one filesystem timestamp tick ([#7306](https://github.com/… | port: crates/maho-cli/src/cli/help_flags_cache.rs:56 keys the cache as "f:{mtime_millis}:{len}", so a same-size edit inside one timestamp tick still serves the stale extension flags |
| 114 | 2026.11.30-4 | Fixed | #7313 | A request retried after a provider timeout is no longer aborted by the retry watchdog while keep-alive bytes show the provider is alive; keep-alive-only silenc… | port: crates/maho-ai/src/utils/retry.rs classifies provider stream stalls from timeouts alone; grep keep-alive/keep_alive in crates/maho-ai/src = only pooled-client comments, no keep-alive-byte evidence |
| 115 | 2026.11.30-4 | Fixed | #7317 | MCP prompt commands now pick up prompts that arrive after a session attaches and use each prompt's current arguments; a prompt the server stopped offering says… | port: crates/builtins/maho-ext-mcp/src/prompts.rs:31-52 clones each prompt into its command handler and keys registration once, so late prompts and changed arguments use the registration-time snapshot |
| 116 | 2026.11.30-4 | Fixed | #7341 | `senpi host status --all` keeps naming a dead `tui` endpoint's session: registration records it in the endpoint directory, the dead row reads it under a pid + … | port: crates/maho-rpc/src/host_status_all.rs:104 builds the dead tui row with "session": null, so a dead endpoint never names the session its registration recorded |
| 117 | 2026.11.30-4 | Fixed | - | `senpi host ensure` no longer fails with EACCES when a second OS user takes the same endpoint's lock: each user gets `senpi-rpc-host-locks-<uid>` ([#6738](http… | port: crates/maho-rpc/src/host_ensure_lock.rs:20 puts every lock under a single shared temp_dir()/senpi-rpc-host-locks with no per-user/uid suffix |
| 118 | 2026.11.30-4 | Fixed | - | RPC hosts now share the 256 MiB tool-image quota for each durable session. The first image write after restart no longer blocks the host loop while measuring s… | port: crates/maho-rpc/src/tool_media_store.rs:84 keeps the 256 MiB quota in a process-local reserved() map and stored_bytes/directory_bytes walks the whole tree synchronously on the first write after a restart |
| 119 | 2026.11.30-4 | Fixed | - | Claude subscription account names shown when all accounts are blocked no longer affect model fallback decisions ([#4712](https://github.com/code-yeongyu/senpi/… | port: grep "all accounts"/accounts_blocked in crates/builtins/maho-ext-anthropic-subscription and crates/maho-core/src/retry_fallback = 0 hits, so nothing excludes the blocked-account display names from fallback decisions |
| 120 | 2026.11.30-4 | Fixed | #7384 | A retained session parked by the idle sweep now comes back with the model, thinking level and permission preset it ran under. A session moved to `ask` used to … | port: crates/maho-rpc/src/host_handover_parked_open.rs:62-69 parks creation_model and initial_thinking_level from the launch profile instead of the model/thinking/permission the session was running under |
| 121 | 2026.11.30-4 | Fixed | - | A split session's hand now lists and runs MCP tools that attach after its runtime was built ([#5747](https://github.com/code-yeongyu/senpi/issues/5747)) | n/a: mhc has no split-session "hand": grep for split_session/SessionSplit and a hand launch profile across crates/ = 0 hits, and MCP tools reach a session through the extension catalog (crates/builtins/maho-ext-mcp/src/catalog.rs) rather than a hand runtime's frozen tool list |
| 122 | 2026.11.30-4 | Fixed | #7398 | A parent's newer run pause raises a child's inherited hold in place without a `session_resumed`/`session_paused` pair, and each `session_notice` of an itemized… | port: crates/maho-core/src/run_holds.rs:94 inherit() releases the inherited hold with HoldReleaseCause::RunResume and re-adds it; there is no in-place raise path for a newer parent pause |
| 123 | 2026.11.30-4 | Fixed | #7434 | Install telemetry and the provider attribution headers now honor `DO_NOT_TRACK` and `OMO_DISABLE_TELEMETRY` like every other sender ([#7434](https://github.com… | port: crates/maho-telemetry/src/settings.rs:331 honors DO_NOT_TRACK, but grep OMO_DISABLE_TELEMETRY/SENPI_DISABLE_TELEMETRY across crates/ = 0 hits and no provider attribution-header sender exists to gate |
| 124 | 2026.11.30-4 | Fixed | #7499 | `senpi host status` no longer leaves a running host generation out of its report while a handoff is rewriting that generation's record ([#7499](https://github.… | port: crates/maho-rpc/src/host_generations.rs:216 read_generation_rows_with skips a record that fails to parse, so a generation mid-rewrite during a handoff drops out of the status report |
| 125 | 2026.11.30-4 | Fixed | #7812 | `host ensure` answers `host_stopping` at once for a generation still draining after a stop, instead of waiting up to 97 s under the ensure lock ([#7812](https:… | port: crates/maho-rpc/src/host_ensure.rs:50-63 waits a HostStopping generation out to the stop_wait_budget_ms deadline (host_ensure_stop.rs:336 = 95s + grace) before answering host_stopping |
| 126 | 2026.11.30-4 | Fixed | #7824 | A POSIX process-identity read (`ps`) is bounded at 5 s by default, so a hung `ps` can no longer hold an engine start or key publication forever ([#7824](https:… | port: crates/maho-tools/src/kernel_process_identity.rs:42 spawns ps with no timeout (grep ps_timeout/PS_TIMEOUT across crates/ = 0 hits; crates/maho-rpc/src/process_start_identity.rs reads /proc on Linux with no bound either) |
| 127 | 2026.11.30-4 | Fixed | - | The bundled `bun`/`bunx` shims, their directories and the generation record inside the agent dir are owner-only | n/a: mhc bundles no bun/bunx shims: install.sh ships a native binary payload and maho-codemode resolves bun from PATH (crates/maho-codemode/src/environments/js_installer.rs:51), so there is no shim directory to chmod owner-only |
| 128 | 2026.11.30-4 | Fixed | #7843 | RPC: a turn refused because no account can serve it answers `errorCode: "account_usage_limit"` ([#7843](https://github.com/code-yeongyu/senpi/pull/7843)) | port: grep account_usage_limit in crates/maho-rpc = 0 hits; the classification lives only in crates/maho-core/src/retry_fallback/usage_limit.rs:130, which the RPC error envelope never surfaces as errorCode |
| 129 | 2026.11.30-4 | Fixed | #7852 | MCP 2026-07-28 servers are no longer sent `ping`: the keep-alive probes with `server/discover`, and a quiet modern connection is no longer degraded and reconne… | port: crates/builtins/maho-ext-mcp/src/health.rs:213 sends "ping" as the keep-alive probe for every connection with no era check, so a 2026-07-28 server still gets ping instead of server/discover |
| 130 | 2026.11.30-4 | Fixed | #7852 | A modern MCP server whose `server/discover` result omits `serverInfo` connects ([#7852](https://github.com/code-yeongyu/senpi/pull/7852)) | port: crates/builtins/maho-ext-mcp/src/modern/era.rs:81-90 requires serverInfo with string name and version in the server/discover result, so a discover result without serverInfo is rejected |
| 131 | 2026.11.30-4 | Fixed | #7852 | Modern MCP errors keep the server's code and message (bounded and redacted) unless the operation already sent a form answer, and HTTP failures name their statu… | port: crates/builtins/maho-ext-mcp/src/modern/wire.rs:159 keeps the server's message verbatim with no bound or redaction (grep redact/truncate in modern/errors.rs = 0 hits) |
| 132 | 2026.11.30-4 | Fixed | #7852 | A `null` header-mirrored MCP tool argument omits its `Mcp-Param-*` header instead of failing, and a HeaderMismatch answer re-lists tools once and retries the c… | port: crates/builtins/maho-ext-mcp/src/modern/parameter_headers.rs:202 rejects a null header-mirrored argument as "must be a string", and grep HeaderMismatch shows only classification (modern/wire.rs:163), no re-list-and-retry |
| 133 | 2026.11.30-4 | Fixed | #7859 | MCP OAuth: a refresh after a 401 runs under the shared token lock and is skipped when another session already refreshed, so rotating refresh tokens are no long… | port: crates/builtins/maho-ext-mcp/src/auth/oauth_refresh.rs:109 force_refresh passes force=true, which skips the freshness check at line 155, so a 401 refresh always re-runs instead of being skipped when another session already refreshed |
| 134 | 2026.11.30-4 | Fixed | #7859 | MCP OAuth: tokens are refreshed a tenth of their lifetime before expiry (at most a minute) instead of five minutes early ([#7859](https://github.com/code-yeong… | port: crates/builtins/maho-ext-mcp/src/auth/oauth_provider.rs:9 sets REFRESH_LEEWAY_MS = 300000.0 (a flat five minutes), not a tenth of the token lifetime capped at one minute |
| 135 | 2026.11.30-4 | Fixed | #7859 | MCP OAuth: a refused refresh keeps the registered client unless the client itself was refused; other refusals ask for a new sign-in instead of retrying forever… | port: crates/builtins/maho-ext-mcp/src/auth/oauth_refresh.rs:176-178 clears the whole stored record with write_unlocked(None) on invalid_grant, dropping the registered client rather than keeping it unless the client itself was refused |
| 136 | 2026.11.30-4 | Fixed | #7859 | MCP OAuth: requests to the authorization server give up after 15 s ([#7859](https://github.com/code-yeongyu/senpi/pull/7859)) | unmeasured |
| 137 | 2026.11.30-4 | Fixed | #7859 | MCP OAuth: the sign-in callback ignores answers for other sign-ins and shows the server's reason when a sign-in is refused ([#7859](https://github.com/code-yeo… | unmeasured |
| 138 | 2026.11.30-4 | Fixed | #7859 | MCP OAuth: the authorization code is redeemed at the authorization server the sign-in started with, even if another session re-discovers meanwhile ([#7859](htt… | unmeasured |
| 139 | 2026.11.30-4 | Fixed | #7860 | MCP: structured tool results are no longer sent to the model twice; draft-07, draft-06 and 2019-09 tool schemas work on 2026-07-28 connections; recursive `$ref… | unmeasured |
| 140 | 2026.11.30-4 | Fixed | #7864 | Aborting a turn during a foreground `bash` command, `kill_bash`, and stopping the session now kill the command's whole descendant tree, including children that… | unmeasured |
| 141 | 2026.11.30-4 | Fixed | #7869 | A credential write (e.g. an API-key login) on an `auth.json` linked from another agent dir is refused with `linked_signin` instead of replacing the link with a… | unmeasured |
| 142 | 2026.11.30-3 | Fixed | #7838 | On macOS, an agent sharing another agent dir's sign-in can use its Claude CLI account: the owner's token is read from the Keychain, read only ([#7838](https://… | unmeasured |
| 143 | 2026.11.30-2 | Fixed | #7828 | MCP OAuth sign-in no longer fails as "authorization code was rejected or expired" when another connect starts an authorization while the user approves; a refus… | unmeasured |
| 144 | 2026.11.30-2 | Fixed | #7836 | Sessions no longer reload in a loop while an engine from before 2026.11.29 still runs: removing a generated default extension shim (`diff`, `files`, `prompt-ur… | unmeasured |
| 145 | 2026.11.30 | Added | #7809 | `@code-yeongyu/senpi/host-shutdown-reason`: an embedder's exit hook reads why the RPC host supervisor in its process ended its generation (`idle`, `owner_gone`… | unmeasured |
| 146 | 2026.11.30 | Changed | #7808 | Built-in default models follow the refreshed catalog: GitHub Copilot defaults to `gpt-6.2-sol`, Mistral to `mistral-medium-latest`, and Cloudflare Workers AI a… | unmeasured |
| 147 | 2026.11.30 | Fixed | #7780 | Opening a long session of short turns no longer keeps about the file's size in memory: every loaded entry is kept as a content-free skeleton and its content is… | unmeasured |
| 148 | 2026.11.30 | Fixed | #7788 | A long-lived session no longer keeps a record of every delivery it ever handled in memory: lifecycle restoration keeps only open work and a compact set of clos… | unmeasured |
| 149 | 2026.11.30 | Fixed | #7796 | Config reload follows a symlinked `models.json`, `settings.json[c]` or `keybindings.json` in the agent dir to its regular-file target, so a changed target or a… | unmeasured |
| 150 | 2026.11.30 | Fixed | #7801 | A bare `AgentSession.dispose()` now delivers `session_shutdown` to extensions before retiring them, so built-in timers such as the handoff hint's prompt-cache … | unmeasured |
| 151 | 2026.11.30 | Fixed | #7816 | A sign-in store whose `auth.json` links to another agent dir is never written, refreshed or signed out; a Claude subscription on it runs on the owner's current… | unmeasured |
| 152 | 2026.11.30 | Fixed | #7817 | `./path-identity-worker` is exported, so a binary embedding the engine can compile in the permission system's path identity worker ([#7817](https://github.com/… | unmeasured |
| 153 | 2026.11.30 | Fixed | - | Path permission rules fail closed when the path identity worker cannot start: a link into a denied directory is refused instead of matching by spelling only | unmeasured |
| 154 | 2026.11.30 | Fixed | - | A one-shot `--print` run that used a path rule exits after its answer instead of hanging on the path identity worker | unmeasured |
| 155 | 2026.11.29-4 | Added | - | `resources_discover` handlers may return `skillAllowList`: only skills with those names are listed, whatever their source, an extension-contributed skill inclu… | unmeasured |
| 156 | 2026.11.29-4 | Changed | #7772 | A loaded session keeps SHA-256 digests of its command list, loaded-surfaces inventory and tool-search documents instead of the serialized lists, about 0.1 MB l… | unmeasured |
| 157 | 2026.11.29-4 | Fixed | - | Under umask 0002 the agent dir is no longer created group-writable, so the RPC host no longer refuses it as a key root ([#6560](https://github.com/code-yeongyu… | unmeasured |
| 158 | 2026.11.29-4 | Fixed | #7487 | An extension compaction that a newer compaction supersedes now reports to its caller through `onError`, so the context-reduction handoff no longer stays in fli… | unmeasured |
| 159 | 2026.11.29-4 | Fixed | #7574 | No synchronous filesystem call on the rpc host thread reads a path a tool call or a session supplies: permission decisions, monitor registration, the occupancy… | unmeasured |
| 160 | 2026.11.29-4 | Fixed | - | A run a person started by sending a message through session control (`thread send` from a terminal, a connector) no longer resumes by itself after the host cra… | unmeasured |
| 161 | 2026.11.29-4 | Fixed | - | With `contextFiles.agentDirOnly` on, a Claude-subscription turn no longer loads Claude Code's own user settings (the user's CLAUDE.md, skills and settings) or … | unmeasured |
| 162 | 2026.11.29-4 | Fixed | #7782 | npm installs and compiled binaries load the global default extensions (`diff`, `files`, `prompt-url-widget`, `tps`) again; without an on-disk builtin module th… | unmeasured |
| 163 | 2026.11.29-3 | Added | #7702 | Multi-session hosts answer `retire_session { durableSessionId }`, which retires a session held only as a file without opening it (capability `retire_session`),… | unmeasured |
| 164 | 2026.11.29-3 | Fixed | #7557 | A tool call (a `monitor` or `bash` command, a read, a session open) naming a path under an unmounted automount such as macOS `/home` no longer blocks the rpc h… | unmeasured |
| 165 | 2026.11.29-3 | Fixed | #7717 | An RPC host whose event loop was starved no longer drops or downgrades clients that sent their handshake in time ([#7717](https://github.com/code-yeongyu/senpi… | unmeasured |
| 166 | 2026.11.29-3 | Fixed | #7762 | Opening a long session made of many short turns no longer keeps its whole history in memory: the history before the latest compaction is held as one small stub… | unmeasured |
| 167 | 2026.11.29-2 | Breaking Changes | #7445 | `SessionManager` body reads (`getEntries`, `getBranch`, `getFullBranch`, `getEntry`, `getLeafEntry`, `getChildren`, `getTree`, `buildSessionContext`, `buildCon… | unmeasured |
| 168 | 2026.11.29-2 | Breaking Changes | #7445 | Migration: `await` each read (an extension handler that reads becomes `async`), fold long histories with `for await (const entry of ctx.sessionManager.entries(… | unmeasured |
| 169 | 2026.11.29-2 | Fixed | #7445 | Opening a session no longer holds any entry body in memory: long strings stay in the session file and are read back asynchronously by byte range, so a resumed … | unmeasured |
| 170 | 2026.11.29-2 | Fixed | #7679 | A socket host's supervisor tells a child that is alive apart from one that answers: when its child stops answering new connections, new clients get `lifecycle:… | unmeasured |
| 171 | 2026.11.29-2 | Fixed | #7685 | A busy monitor watch is no longer paused after five wakes answered without a tool call: wakes are paced with a growing gap (up to the persistent-watch pace) an… | unmeasured |
| 172 | 2026.11.29-2 | Fixed | #7690 | After a restart, an interrupted run's resume directive no longer tells the model to continue: it reports what was cut off and applies the session's rules befor… | unmeasured |
| 173 | 2026.11.29 | Breaking Changes | #7598 | A socket host refuses every non-exempt session command from a connection not attached to the session with `session_not_attached`; `SENPI_RPC_REQUIRE_ATTACH` is… | ported: crates/maho-rpc/src/session_attachment_gate.rs, rpc_types.rs(RPC_ERROR_SESSION_NOT_ATTACHED), crates/maho-interactive/src/session_control_rpc_commands.rs |
| 174 | 2026.11.29 | Breaking Changes | #7598 | An unattached caller of a gated session command gets `session_not_attached` whether or not the session exists; `unknown_session` is answered only after attachi… | ported: crates/maho-rpc/src/session_attachment_gate.rs, crates/maho-interactive/src/session_control_rpc_commands.rs, crates/maho-server/src/server/errors.rs |
| 175 | 2026.11.29 | Changed | #7659 | Every `exports` entry of `@code-yeongyu/senpi` (and `main`) loads the bundle (`dist/bundle/<subpath>.js`); the package no longer ships the per-file JavaScript … | unmeasured |
| 176 | 2026.11.29 | Fixed | #7354 | A socket host answers the requests a peer sent before its FIN and then ends the connection, within 30 s, whatever the runtime does with the FIN; a long-running… | unmeasured |
| 177 | 2026.11.29 | Fixed | #7354 | A host whose listener closes outside shutdown logs it ([#7354](https://github.com/code-yeongyu/senpi/pull/7354)) | unmeasured |
| 178 | 2026.11.29 | Fixed | #7553 | `host ensure` no longer refuses forever to replace a registered host whose process is alive but whose socket accepts connections and then closes them unanswere… | unmeasured |
| 179 | 2026.11.29 | Fixed | #7680 | `senpi host status` reports the process that owns the endpoint, proven from the socket's answer or from who holds the socket open, instead of the generation a … | unmeasured |
| 180 | 2026.11.29 | Fixed | #7687 | Permission deny rules apply to every file and directory a `grep`, `find`, `glob` or `ls` walks, not only to the path it was called with ([#7687](https://github… | unmeasured |
| 181 | 2026.11.28-2 | Added | #7576 | Extension filesystem policies can prune entries from `find`, `ls` and `grep` walks (`excludesEntry`, `prunesBelow`), and `registerFilesystemPolicy` answers whe… | unmeasured |
| 182 | 2026.11.28-2 | Added | #7580 | `open_session.persistence: "none"` opens a session that lives in memory only: no transcript or record is written, its `list_sessions` row says `persistence: "n… | unmeasured |
| 183 | 2026.11.28-2 | Added | #7580 | A session opened with no tools (`persona.tools: []`) has its RPC `bash` refused with `tools_disabled`; hosts advertise `session_tools_none_enforced` ([#7580](h… | unmeasured |
| 184 | 2026.11.28-2 | Added | - | External admission receipts report the selected pending delivery's own position and blocking hold, including when a sender retries ([#7590](https://github.com/… | unmeasured |
| 185 | 2026.11.28-2 | Added | #7610 | `external_message_admitted` extension event: fires once per delivery from another session when it is admitted, before any turn takes it, with its `delivery_id`… | unmeasured |
| 186 | 2026.11.28-2 | Added | #7657 | New exports for embedding launchers, each at the compiled file they used to import by path: `./cli`, `./valid-cwd`, `./private-fd-startup-release`, `./session-… | unmeasured |
| 187 | 2026.11.28-2 | Added | #7657 | The release bundle emits an entry for every `exports` subpath of `@code-yeongyu/senpi` (`dist/bundle/<subpath>.js`, `.` as `index.js`), all sharing one module … | unmeasured |
| 188 | 2026.11.28-2 | Added | #7662 | `dist/bundle/runtime-manifest.json` (the `./runtime-manifest.json` export) lists `extensionModules`: the module specifiers the extension loader serves to exten… | unmeasured |
| 189 | 2026.11.28-2 | Added | #7665 | `contextFiles.agentDirOnly` (or `SENPI_CONTEXT_FILES_AGENT_DIR_ONLY=1`) keeps every instruction file from the home directory out of an engine run with its own … | unmeasured |
| 190 | 2026.11.28-2 | Added | #7666 | `contextFiles.agentDirOnly` also keeps the user's `~/.agents/skills` out, and `contextFiles.stopAt` also bounds the ancestor `.agents/skills` walk and the proj… | unmeasured |
| 191 | 2026.11.28-2 | Changed | #7652 | The npm package no longer ships README images or test goldens: 72.3 MB to 68.6 MB unpacked ([#7652](https://github.com/code-yeongyu/senpi/pull/7652)) | unmeasured |
| 192 | 2026.11.28-2 | Fixed | - | Follow-ups queued behind a failed provider request now start a new turn. Under a usage hold, a queued RPC or peer input fails explicitly (a fallback model serv… | unmeasured |
| 193 | 2026.11.28-2 | Fixed | - | A successor host no longer reopens a handed-over session that an explicit `close_session` already ended, nor reopens one from a stale read after the path was p… | unmeasured |
| 194 | 2026.11.28-2 | Fixed | #7498 | `/mcp reconnect` on an OAuth server whose refresh token was rotated away now always reports `needs_auth` with the `/mcp auth-start <server>` guidance. It no lo… | unmeasured |
| 195 | 2026.11.28-2 | Fixed | #7560 | A normal `senpi host stop` (and `stopHost` without `force`) no longer ends a draining host that still holds a session, which cut off an answer that was still s… | unmeasured |
| 196 | 2026.11.28-2 | Fixed | #7576 | A filesystem policy registered after the session's tools were built is refused with a warning instead of being recorded and never applied ([#7576](https://gith… | unmeasured |
| 197 | 2026.11.28-2 | Fixed | #7582 | RPC clients receive a queued prompt's response before the queue update announcing it and the user message delivering it ([#7582](https://github.com/code-yeongy… | unmeasured |
| 198 | 2026.11.28-2 | Fixed | #7608 | The first turn after an extension reload no longer parses the whole session file for the TTSR stream rules: they rebuild their state from the session's history… | unmeasured |
| 199 | 2026.11.28-2 | Fixed | #7626 | Handover and restart restore no longer stop at a parked transcript whose header id is not a valid session id: that session is kept parked and logged, and the o… | unmeasured |
| 200 | 2026.11.28-2 | Fixed | #7626 | Retirement refusals name the store or marker relative to the agent directory, and a failed `close_session` retirement answers a typed fault instead of raw erro… | unmeasured |
| 201 | 2026.11.28-2 | Fixed | #7630 | A file in the agent's `extensions` directory that starts with the generated-shim banner but re-exports a relative path is now treated as the user's own extensi… | unmeasured |
| 202 | 2026.11.28-2 | Fixed | #7634 | Held peer deliveries that a resume carries in one turn, folded or inside the Resume after a Stop, now all settle as emitted (`listAdmittedDeliveries`, `onEmitt… | unmeasured |
| 203 | 2026.11.28-2 | Fixed | #7634 | The 64-delivery held cap applies to every admission entry point: `pi.session.admitExternalMessage` throws `held_deliveries_full` and the terminal control endpo… | unmeasured |
| 204 | 2026.11.28-2 | Fixed | #7638 | The notice for a project setting ignored because the project is not trusted names the file relative to the project (`.senpi/settings.json`) instead of its abso… | unmeasured |
| 205 | 2026.11.28-2 | Fixed | #7595 #7638 | Correction to the 2026.11.28 note on settings that name an executable ([#7595](https://github.com/code-yeongyu/senpi/pull/7595)): project trust does not defaul… | unmeasured |
| 206 | 2026.11.28-2 | Fixed | #7647 | A session opened on the multi-session host now sees providers added to `models.json` while the host was idle, instead of failing its first turn with "No API ke… | unmeasured |
| 207 | 2026.11.28-2 | Fixed | #7650 | `/mcp reconnect` no longer acts quietly on a moving target when an MCP server's credentials keep being re-keyed during the reconnect: past three re-keys in a r… | unmeasured |
| 208 | 2026.11.28-2 | Fixed | #7655 | `/mcp reconnect` follows a credentials re-key that lands while it reconnects instead of reporting the retired connection (`is disabled`), and reports a server … | unmeasured |
| 209 | 2026.11.28-2 | Fixed | #7657 | An extension importing a library subpath of `@code-yeongyu/senpi` (`/engine`, `/engine-trust`, `/private-fds`, `/pending-input`, `/presenter-authority`, `/prom… | unmeasured |
| 210 | 2026.11.28-2 | Fixed | #7658 | The stdio RPC host no longer lets a stream event its JSON projection rejects escape the event flush: it answers `{ "type": "response", "command": "prompt", "su… | unmeasured |
| 211 | 2026.11.28-2 | Fixed | #7660 | The npm package ships the engine-socket conformance goldens again, which the desktop and outside parity tests read; README images stay out ([#7660](https://git… | unmeasured |
| 212 | 2026.11.28-2 | Fixed | #7663 | `/mcp reconnect` on a server whose credentials were current when it started now reports the connection that is current after a credentials re-key lands mid-rec… | unmeasured |
| 213 | 2026.11.28-2 | Fixed | #7670 | An engine start no longer leaves a new `<agent dir>/bundled-bun/<hash>` launcher pair behind for every earlier start: directories whose trust generation file i… | unmeasured |
| 214 | 2026.11.28-1 | Fixed | #7636 | Settings that name an executable or a command line stay ignored from an untrusted project after the settings are reloaded or the project trust is set again; be… | unmeasured |
| 215 | 2026.11.28 | Added | #7570 | `open_session.persona` (`appendSystemPrompt`, `tools`, `excludeTools`) gives a host session the instructions and tool policy `--append-system-prompt`, `--tools… | unmeasured |
| 216 | 2026.11.28 | Added | - | RPC hosts report why a session is paused, since when, and how many peer deliveries wait behind the hold ([#7583](https://github.com/code-yeongyu/senpi/issues/7… | unmeasured |
| 217 | 2026.11.28 | Changed | - | A paused session holds at most 64 peer deliveries; further ones are refused with `held_deliveries_full` and stay with their sender. An unattended resume delive… | unmeasured |
| 218 | 2026.11.28 | Fixed | #7559 | Two simultaneous starts of one existing session (`--session`, `--continue`, `--resume`, `--rebind`, or `--session-id` naming an existing session) no longer bot… | unmeasured |
| 219 | 2026.11.28 | Fixed | - | A session move that runs longer than 30 seconds keeps openers out until it finishes: the move lock is judged by the mover's process identity, not its age ([#39… | unmeasured |
| 220 | 2026.11.28 | Fixed | #7562 | On macOS, a find or grep started from the home directory (or `/`) no longer reads `~/Desktop`, `~/Documents`, `~/Downloads`, `~/Library`, `~/Movies`, `~/Music`… | unmeasured |
| 221 | 2026.11.28 | Fixed | #7563 | A result an extension's `tool_result` handler replaced now reaches the model on the Cursor exec path too, and images in those results are resized under the mod… | unmeasured |
| 222 | 2026.11.28 | Fixed | #7565 | A shared RPC host no longer keeps every cumulative partial of an in-flight message for late peers; retention per streaming session is linear in the message ins… | unmeasured |
| 223 | 2026.11.28 | Fixed | #7566 | A `--mode rpc` engine that has not finished startup within 10 s writes a stderr line naming its last completed startup phase every 10 s, so a client that sees … | unmeasured |
| 224 | 2026.11.28 | Fixed | #7568 | The RPC client refuses a host that challenges under a launch with no key record under the key root (`host_identity_unproven`, naming the record and `SENPI_RPC_… | unmeasured |
| 225 | 2026.11.28 | Fixed | #7568 | `senpi host status` reports `refusal` for a host that answered but could not be proven; handoff, handover, stop and drain answer such a host with a typed refus… | unmeasured |
| 226 | 2026.11.28 | Fixed | #7581 | Multi-session hosts no longer restore retired sessions automatically. Hosts advertise `session_retirement`; `close_session` with `retire: true` or `retireSessi… | unmeasured |
| 227 | 2026.11.28 | Fixed | - | A resumed session presents every held peer message to the model in admission order, including after restart, instead of presenting only the last one ([#7588](h… | unmeasured |
| 228 | 2026.11.28 | Fixed | - | A resend of a held peer delivery after a restart is answered `already_admitted` instead of being held and shown twice ([#7588](https://github.com/code-yeongyu/… | unmeasured |
| 229 | 2026.11.28 | Fixed | #7595 | Settings that name an executable or a command line (`shellPath`, `shellCommandPrefix`, `npmCommand`, `externalEditor`, CLI provider enable flags and executable… | unmeasured |
| 230 | 2026.11.28 | Fixed | #7599 | Shared RPC sessions now ignore default extension shims generated under another product name, and a generated shim always loads this installation's own builtin.… | unmeasured |
| 231 | 2026.11.28 | Fixed | - | A compacted session no longer keeps every lifecycle bookkeeping record in memory. Records written before the compaction window stay in the session file, and li… | unmeasured |
| 232 | 2026.11.28 | Fixed | #7602 | Restoring promoted MCP and extension tools after an extension reload no longer rereads the whole session file: the session keeps the promotions it has seen, so… | unmeasured |
| 233 | 2026.11.28 | Fixed | #7613 | Process start times read from `ps` (the terminal lease probe and orphan reaper on macOS, the RPC host's session-admission snapshot, every host identity probe) … | unmeasured |
| 234 | 2026.11.28 | Fixed | #7621 | A long-lived session no longer keeps the payload of every closed work-custody record in memory: the registry and the history fold keep only a closed record's i… | unmeasured |
| 235 | 2026.11.27 | Added | #7276 | `ctx.reportToolResult()` lets a tool run the session's `tool_result` handlers for work it already did, without running a tool: the event carries `parentToolCal… | unmeasured |
| 236 | 2026.11.27 | Added | #7460 | `@code-yeongyu/senpi/engine`: typed functions for the package, model, config, schedule, query and host lifecycle commands, plus `ENGINE_COMMANDS` metadata of t… | unmeasured |
| 237 | 2026.11.27 | Added | #7465 | A shared host decides each session's telemetry from the host's own setting AND every caller of that session: `open_session.telemetry`, `attach_session.telemetr… | unmeasured |
| 238 | 2026.11.27 | Added | #7465 | A worker session that does not confirm a revoked telemetry answer within 2 s is ended. If it is not seen to exit within a further 2 s, the host sends `host_tel… | unmeasured |
| 239 | 2026.11.27 | Added | #7494 | Interactive mode tells a terminal that supports the OSC 7577 Program Resume Protocol how to reopen the current session after the terminal restarts, and keeps t… | unmeasured |
| 240 | 2026.11.27 | Fixed | #7444 | A peer message the engine-turn cap keeps from starting a turn is answered `held` with `engineTurnCap` instead of `started`; `get_state` shows the cap, and `res… | unmeasured |
| 241 | 2026.11.27 | Fixed | #7481 | An external message admitted to an idle session is answered with the turn it starts, not the one before it, and a steer that names that turn is accepted before… | unmeasured |
| 242 | 2026.11.27 | Fixed | #7525 | A host supervisor whose host child had exited without the exit being observed (for example after a drain whose successor never took over) no longer holds the R… | unmeasured |
| 243 | 2026.11.27 | Fixed | #7527 | The todo widget no longer marks an item in progress while the session is idle: the active mark is drawn only while a turn is active or background work is live,… | unmeasured |
| 244 | 2026.11.27 | Fixed | #7527 | The todo widget and the herdr pane report now read one session liveness watcher, so a child known only from its task record keeps the todo item active, and a q… | unmeasured |
| 245 | 2026.11.26 | Fixed | #7453 | A supervised RPC host keeps its private hop socket in its own daemon directory instead of the shared temp directory, the hop reaper never removes a directory w… | unmeasured |
| 246 | 2026.11.26 | Fixed | #7461 | A message another session sends while a previous message's turn is still starting now joins that turn, so messages sent together reach an idle session in one t… | unmeasured |
| 247 | 2026.11.25 | Added | #7407 | RPC `get_auth_providers` rows carry `loginId`, and `logout` accepts `expectedLoginId`: a sign-out confirmed for one sign-in is refused with `errorCode: "stale_… | unmeasured |
| 248 | 2026.11.25 | Changed | #7378 | RPC tool-image persistence (`persistToolImage`) takes an optional directory-creation step, so the symlink re-check that runs right after a call directory is cr… | unmeasured |
| 249 | 2026.11.25 | Fixed | #5597 | A second Claude subscription account is no longer lost when an OmO session still running an older engine rewrites the Claude accounts: the next start re-links … | unmeasured |
| 250 | 2026.11.25 | Fixed | - | `verify_api_key` accepts the same optional `region` as `login_api_key`, so a Kimi Code key is checked on the host for its region instead of the catalog host ([… | unmeasured |
| 251 | 2026.11.25 | Fixed | #7133 | Sign in with ChatGPT started over RPC (`login_start`) no longer fails with "requires a device ID"; it gets this installation's device ID, as the TUI does ([#71… | unmeasured |
| 252 | 2026.11.25 | Fixed | #7212 | RPC subscribers receive the current terminal monitor and wake-source snapshots even if they subscribe after startup or attach to an already open session on a s… | unmeasured |
| 253 | 2026.11.25 | Fixed | #7214 | Claude re-sign-in requirements now reach clients as `sign_in_required` with the affected account labels, distinct from rejected credentials ([#7214](https://gi… | unmeasured |
| 254 | 2026.11.25 | Fixed | #7221 | Accounts whose OAuth refresh grant was explicitly refused now ask for a new sign-in instead of retrying every 15 minutes ([#7221](https://github.com/code-yeong… | unmeasured |
| 255 | 2026.11.25 | Fixed | #7263 | Starting two sessions in one process preserves both sessions' fallback log events during first-start cleanup, even when one session uses a symlink to the same … | unmeasured |
| 256 | 2026.11.25 | Fixed | #7279 | Synchronous credential writes no longer stall the event loop while a local asynchronous operation holds the same store lock ([#7279](https://github.com/code-ye… | unmeasured |
| 257 | 2026.11.25 | Fixed | #7295 | The main-model warning no longer flags unrelated words containing `qwen` or `minimax`, including labels with decomposed accents. Actual family models on custom… | unmeasured |
| 258 | 2026.11.25 | Fixed | #7333 | An abandoned or failed MCP OAuth sign-in on a new redirect URI no longer signs the existing MCP login out ([#7333](https://github.com/code-yeongyu/senpi/pull/7… | unmeasured |
| 259 | 2026.11.25 | Fixed | #7358 | A provider disabled in `models.json` stays disabled for every request, after any refresh, and when `models.json` later fails to load ([#7358](https://github.co… | unmeasured |
| 260 | 2026.11.25 | Fixed | - | DeepSeek DSML leakage now triggers a bounded resample, and a manual continue gets a fresh stream-rule correction budget ([#4621](https://github.com/code-yeongy… | unmeasured |
| 261 | 2026.11.25 | Fixed | #7396 | A client of the RPC host whose connection to the host process cannot be set up gets an `host_unavailable` refusal naming the cause, instead of a bare connectio… | unmeasured |
| 262 | 2026.11.25 | Fixed | #7404 | RPC `login_start` sends a device-code login's user code: a `device_code` event (`userCode`, `verificationUri`, `intervalSeconds`, `expiresInSeconds`) now prece… | unmeasured |
| 263 | 2026.11.25 | Fixed | #7411 | Switching the model from `/model` no longer clears the scrollback and replays the whole transcript, which flashed the screen (worst over a remote connection) a… | unmeasured |
| 264 | 2026.11.25 | Fixed | - | A client the RPC host supervisor refuses with `host_unavailable` no longer counts as an attached client, so it can no longer keep an otherwise idle host from e… | unmeasured |
| 265 | 2026.11.24 | Added | #7256 | `edit` and `write` results warn when a JS, TS or JSON file that parsed before the call no longer parses after it (or a newly written one does not parse), namin… | unmeasured |
| 266 | 2026.11.24 | Fixed | #7210 | Host status reports the measured memory footprint for each generation ([#7210](https://github.com/code-yeongyu/senpi/pull/7210)). | unmeasured |
| 267 | 2026.11.24 | Fixed | #7270 | A session opened with `open_session.context.approvals = "refuse"` (an agent-created thread nobody attaches to) refuses a tool call its permission preset would … | unmeasured |
| 268 | 2026.11.24 | Fixed | #7389 | An `open_session` that names only a session file no longer fails with "a filesystem step did not answer in time" on a loaded host: when the moved-path probe ti… | unmeasured |

## How a round closes a row

1. Read the upstream release note in `packages/coding-agent/CHANGELOG.md` and its diff.
2. Find the mhc counterpart by behaviour, not by file name. A TypeScript-only helper is `n/a` only
   with the reason written down.
3. Record `port`/`ported`/`n/a` here and add a parity fragment in the owning crate.
4. Move the `PINS.md` `senpi` row and `SENPI_CATALOG_PIN` to `95fd841bbee2` only when every row
   reads `port`, `ported` or `n/a`, and regenerate the model catalog in the same change.
