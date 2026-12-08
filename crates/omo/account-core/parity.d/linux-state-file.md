# account-core Linux state file: the omo v5.1.101 port

Source: oh-my-openagent `v5.1.101`, `packages/account-core/src/{state-file-store,linux-store-route,secret-service-lock}.ts`.
These are the three files that put the shared sign-in on a Linux machine with no Secret Service into
a private file instead of a keyring, and the probe that decides which of the two holds it. Every TS
file of that trio has a Rust module here, each keeping its upstream file's name in snake_case and its
item order.

| TS path | Rust path | TS tests | Rust tests | status | N/A reason |
|---|---|---:|---:|---|---|
| state-file-store.ts | src/state_file_store.rs | 0 | 7 | done |  |
| linux-store-route.ts | src/linux_store_route.rs | 0 | 6 | done |  |
| secret-service-lock.ts | src/secret_service_lock.rs | 0 | 1 | done |  |

Neither upstream file has a TS test; the Rust tests are in `tests/linux_state_file.rs` and run against
a temporary directory and a fake keyring, so no real Secret Service, keyring or D-Bus is touched. The
one probe test exercises the two answers that decide the store (`parse_locked_reply`,
`classify_probe_failure`); `probe_secret_service_lock` itself spawns `gdbus` and is not run in CI,
because a hosted runner has no session bus and its answer would be an environment reading rather than
a contract.

## What the port covers

- `state-file-store.ts`: `~/.omo/account-state/<name>`, created 0700 and written 0600 whatever the
  umask, through a temp file that is `fsync`ed, renamed, and followed by a directory `fsync`, with a
  temp file. A read opens with `O_NOFOLLOW`
  (`O_NONBLOCK` too, so a FIFO cannot hang it) and judges the open descriptor, so the file cannot be
  swapped between the check and the read.
- The refusals are the upstream seven (`dir-not-a-directory`, `dir-other-owner`, `dir-open`, `symlink`,
  `not-a-file`, `other-owner`, `open`). A refused file reads as signed out and is never written to: the
  file is the credential, so a wider mode means it may already be someone else's.
- A `clear` unlinks the symlink itself rather than its target.
- `linux-store-route.ts`: the route's `target`, `migrate`, `read`, `write` and `clear`. `Absent` sends
  the sign-in to the file; `Unknown` keeps an existing file in use and otherwise asks libsecret once
  per process with a notice; `Locked` keeps an existing file but does not create a fallback. A file moves into the keyring only
  over `Empty` or `Older`, and is deleted only after that move reported success.
- `secret-service-lock.ts`: `Locked`/`Unlocked`/`Absent`/`Unknown`, the `(<true>,)` parse, and the two
  stderr answers that alone mean no Secret Service (no session bus, or a bus where the name is neither
  owned nor activatable). Every other failure stays `Unknown`, so a keyring that may hold the sign-in
  is never bypassed. A locked collection is asked to unlock without a prompt first; a prompt object is
  neither run nor dismissed, and a second `Locked` read keeps it `Locked`.

## Recorded divergences

- Everything is synchronous (no promises). The upstream `withCredentialLock` wrapper around the writes
  is `credential-lock.ts`, ported separately (#183); this store exposes the same
  `text`/`read`/`read_authoritative`/`write`/`clear` seam the lock wraps, and its own reads never
  coalesce, so `read_authoritative` is the same read.
- Without the credential lock, temporary files belonging to other writes cannot safely be identified as
  crash leftovers. They are retained, including after sign-out, until lock-protected cleanup is added.
  Concurrent updates are not serialized and may overwrite each other.
- When a locked keyring coexists with an existing state file, the file stays in use rather than touching
  the keyring and potentially triggering an unlock prompt.
- A keyring call that fails can no longer end a read or a sign-out. Upstream's probe only ever answers a
  state, and its route throws where the OS store throws; here a probe that fails is read as `Unknown`
  (so an existing file stays in use), a migration that fails leaves the file as the sign-in, and a
  sign-out whose keyring comparison or file read fails still removes the item and leaves that file
  alone. A failed keyring call then costs the keyring side of the answer, never the person's sign-in.
  Tested in `tests/linux_state_file.rs` with a keyring that fails on demand (#226 review).
- Upstream's `SealedStore<T>` interface (`prepare`, `underLock`, `migrationPending`, `storage`) belongs
  to `keystore.ts`, which composes the OS store, the keychain helper and this file route. That file is
  open scope below; `linux_store_route::LinuxKeyring` is the seam it binds to.
- `log` and `failure` are injected (`StateFileStoreOptions`) because upstream reads `console.log` and
  the sign-in error class; the crate has no console, and the caller owns the sentence it shows.
- `run_bounded_with_stderr` was added to `bounded_command.rs`: the probe classifies the child's own
  stderr, and the existing `run_bounded` discards it.
- The probe runs `gdbus` with `LC_ALL=C` so the "Error connecting:" prefix it matches is the English one
  on every locale. Upstream reads a localized message through the same string match, which would miss
  the "no session bus" answer under a non-English locale and leave the sign-in in the keyring path.

## Open scope in the same upstream area

| TS path | status | why it is open |
|---|---|---|
| keystore.ts | not ported | It binds the OS store, the keychain helper and this file route behind `SealedStore<Credentials>`, and its writes take `withCredentialLock`, which lives in `credential-lock.ts` (PR #183, not merged as of this ledger). Porting it before that lands would either duplicate the lock or pin an unreviewed API. |
