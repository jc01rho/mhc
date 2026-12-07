# account-core keychain helper: the omo v5.1.101 port

Source: oh-my-openagent `v5.1.101`, `packages/account-core/src/keychain-helper/`. Every non-test TS
file of that directory has a Rust module here; each module keeps its upstream file's name in
snake_case and its item order.

| TS path | Rust path | TS tests | Rust tests | status | N/A reason |
|---|---|---:|---:|---|---|
| access.ts | src/keychain_helper/access.rs | 0 | 0 | done |  |
| approval-cache.ts | src/keychain_helper/approval_cache.rs | 0 | 0 | done |  |
| client.ts | src/keychain_helper/client.rs | 0 | 0 | done |  |
| creator-handoff.ts | src/keychain_helper/creator_handoff.rs | 0 | 0 | done |  |
| darwin-backend.ts | src/keychain_helper/darwin_backend.rs | 0 | 0 | done |  |
| darwin-read.ts | src/keychain_helper/darwin_read.rs | 0 | 0 | done |  |
| darwin-store.ts | src/keychain_helper/darwin_store.rs | 0 | 0 | done |  |
| dedicated-store.ts | src/keychain_helper/dedicated_store.rs | 0 | 0 | done |  |
| dedicated-switch.ts | src/keychain_helper/dedicated_switch.rs | 0 | 0 | done |  |
| location.ts | src/keychain_helper/location.rs | 0 | 0 | done |  |
| migration.ts | src/keychain_helper/migration.rs | 0 | 0 | done |  |
| owner-marker.ts | src/keychain_helper/owner_marker.rs | 0 | 0 | done |  |
| pin.ts | src/keychain_helper/pin.rs | 0 | 0 | done |  |
| process-state.ts | src/keychain_helper/process_state.rs | 0 | 0 | done |  |
| prompt-lock.ts | src/keychain_helper/prompt_lock.rs | 0 | 0 | done |  |
| recovery.ts | src/keychain_helper/recovery.rs | 0 | 0 | done |  |
| runtime-capabilities.ts | src/keychain_helper/runtime_capabilities.rs | 0 | 0 | done |  |
| secrets-gate.ts | src/keychain_helper/secrets_gate.rs | 0 | 0 | done |  |
| signature.ts | src/keychain_helper/signature.rs | 0 | 0 | done |  |
| store-binding.ts | src/keychain_helper/store_binding.rs | 0 | 0 | done |  |
| test-preload.ts | src/keychain_helper/test_preload.rs | 0 | 0 | done |  |
| dedicated-fake.test-support.ts | src/keychain_helper/test_preload.rs | 0 | 0 | partial | the fake keychain child process is not ported; the scripted helper in tests/keychain_recovery.rs covers the same answers |
| fake-keychain.test-support.ts | src/keychain_helper/test_preload.rs | 0 | 0 | partial | the fake keychain child process is not ported; the scripted helper in tests/keychain_recovery.rs covers the same answers |
| process-copy.test-support.ts | src/keychain_helper/test_preload.rs | 0 | 0 | partial | it builds the process-copy fixture for the macOS spawn suites, which are open |
| location.test.ts | tests/keychain_location.rs | 5 | 6 | done |  |
| recovery.test.ts | tests/keychain_recovery.rs | 13 | 14 | done |  |
| approval-cache.test.ts | tests/keychain_runtime.rs | 7 | 4 | partial | three cases build the module for Node in a subprocess to prove the default clock needs no Bun-only sleep; the port's clock is a trait with a std::thread::sleep implementation, so a second runtime cannot exist |
| runtime-capabilities.test.ts | tests/keychain_runtime.rs | 2 | 1 | partial | the second case writes the capabilities file beside a fake runtime binary; declares_keychain_handoff covers the parsing it exercises and the directory read is a two-line fs::read_to_string |

## Divergences kept

Four safety additions go beyond upstream. Each one closes a way the same code could serve or hide the wrong
credential, and each is pinned by a test in `tests/keychain_runtime.rs` or `tests/keychain_recovery.rs`:

- **A cached approval is bound to its item.** Upstream keys the cached `approve` answer on `cdat`/`mdat` only, so two
  items created and modified in the same second are indistinguishable and a read of the second item is served the
  first item's secret. `consume`, `approve` and `after_own_write` take the item name; a mismatch drops the entry.
- **A retired copy that survives is reported.** Upstream reports `delete-old` as not applied and says nothing more, so
  a caller cannot tell "nothing to clean up" from "an old credential is still there". `RecoveryOutcome::uncleared`
  names each surviving copy, and the session notices it.
- **`after_own_write` stops waiting on a future stamp.** Upstream loops until the clock passes the written `mdat`,
  holding the session lock for the whole skew. Once the remaining wait would pass five seconds the entry is dropped
  and the lock released, so the total wait stays under that ceiling.
- **`ItemAttributes` is Unix epoch seconds.** A helper reporting CFAbsoluteTime (~9.78e8 s earlier) would make the
  same-second write defence always true and silently disable it, so the attribute fields say which clock they use and
  the defence is pinned at real epoch magnitudes as well as at small numbers.

## What the port covers

- `client.ts`: the wire protocol (`HelperVerb`, `HelperCall`, `HelperReply`), the closed `error`
  set, the `int 0..=7` slot range, the session-lease hand-over, and `call_helper` over the framed
  one-line channel.
- `darwin-backend.ts` / `darwin-store.ts` / `store-binding.ts`: the locked-section store view, the
  `Secrets` trait the sections use, the process-wide approval cache, the pending-migration answer,
  and the binding that keeps one helper per key.
- `location.ts` / `signature.ts` / `pin.ts` / `owner-marker.ts`: which copies count, one verdict per
  unchanged file identity, the content-addressed read-only copy, and the owner-marker probe with
  its `itemNotFound` (44) answer.
- `recovery.ts` / `migration.ts`: the 3.4 table and stage -> retire -> promote, including the
  eight-slot retire and an older helper's single `.old` (RULING-73).
- `dedicated-store.ts` / `dedicated-switch.ts` / `darwin-read.ts` / `secrets-gate.ts`: OmO's own
  keychain (#13116), the enable/disable copy steps, and the read paths that refuse while it is
  active.
- `runtime-capabilities.ts` / `creator-handoff.ts` / `prompt-lock.ts` / `process-state.ts` /
  `test-preload.ts`: what a built runtime declares (RULING-74), the `OMO_KEYCHAIN_HANDOFF` hand-off
  to a desktop runtime, the prompt-lock file, and the helper's process state.

## Open

| TS path | why it stays open |
|---|---|
| session-helper.test.ts, session-relogin.test.ts, session-dev-contracts.test.ts | they drive a real macOS login keychain through `Session`, which this crate does not have yet (todo 143 keeps it open). Their behaviour is reached here through the `Secrets` trait and the recovery/migration suites. |
| access-pinned.test.ts, access.test.ts | the pin and access suites chmod a TMPDIR and spawn a helper; `pin.rs` carries the pure copy/sweep logic and `resolve_helper_access` the resolution, but the spawn cases need the macOS helper binary. |
| acl-denial.test.ts, dedicated-routing.test.ts, dedicated-switch.test.ts, darwin-read-attach.test.ts, store-binding-injected.test.ts, store-binding-retry.test.ts, creator-handoff.test.ts, process-state.test.ts, test-preload.test.ts | these run against the fake keychain process or a spawned helper child; the port replaces that harness with the scripted helper in `tests/keychain_recovery.rs`, and the process-level cases stay open until the helper child is wired. |
