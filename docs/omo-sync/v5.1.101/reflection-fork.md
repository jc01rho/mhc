# Reflection fork side effects (omo v5.1.101)

A fork-mode memory reflection ran the parent task's `git commit`, `git rebase`, `git push` and
`gh pr create` from the parent working tree. This ledger records the cause, the comparison with the
omo v5.1.101 source, and the divergence that fixes it.

## Evidence

Two reflection runs forked a data-work session and acted on its pending task instead of only writing
memory:

| run | session cwd | side effects after the fork point |
|---|---|---|
| reflection-run-90 | parent working tree | `git fetch`, `git rebase origin/main`, `git push -u`, `gh pr create` (opened jc01rho/mhc#164), `gh pr checks --watch` |
| reflection-run-92 | parent working tree | `scripts/gh-verify.sh`, `git commit`, `git push -u` of a parent task branch |

Both session files record `cwd` = the parent's repository and `forkedFromLeafId` = the parent's last
turn. The host's reflection settings had `sandbox: "off"` and no `bwrap`, so nothing contained the child.
Run 90's own memory commit was valid and merged, and run 92 recorded `no_changes`; the publishing came
from the inherited parent context.

## Cause

`prepare_reflection_fork_spawn` builds `-p --fork <parent>` with the parent's cwd and passes no
`--tools`, `--system-prompt` or `--no-*` flag. That is deliberate: the provider cache key is the exact
system prompt, tool list and cwd, and `fork_preserves_parent_prefix_identity` pins it. The child
therefore holds every parent tool, including shells and `eval`, in the parent's working tree.

## omo v5.1.101 comparison

| source | finding |
|---|---|
| `worker/spawn-payload.ts` `prepareReflectionForkSpawn` | same argv: no `--tools`, no `--system-prompt`, `cwd: input.parentCwd`; comment states the prefix must not change |
| `worker/reflection-spawn-input.ts`, `worker/runner-execution.ts` | `parentCwd = options.cwd` for the fork route; nothing else narrows the child |
| `worker/senpi-command.ts` | launcher resolution only |
| `SENPI_MEMORY_REFLECTION` consumers (`index.ts`, `recall-*`, `kibitzer/hooks.ts`, `claim-receipt`) | all of them only switch the memory component off in the child |
| `sandbox-platform.ts`, `spawn-supervisor.ts` | the only containment: a bwrap/seatbelt path sandbox applied to every child's spawn args, with `--ro-bind / /` plus the worktree, git common dir and run dirs writable. It applies to the fork child too, but only when `reflection.sandbox` is not `off` and the host has bwrap or sandbox-exec |

Upstream therefore has no per-call guard; a fork child on a host without the OS sandbox is unconfined
there as well.

## Divergence (this change)

The fork child enforces its limits when a tool call executes, so the cached prefix is untouched:

- `prepare_reflection_fork_spawn` sets `MAHO_MEMORY_REFLECTION_FORK` to the reflection worktree. The
  quick (non-fork) spawn does not set it.
- `reflection_fork_guard` (new, `maho-omo-memory`) registers a `tool_call` guard from
  `MemoryComponent::register` before the memory-child early return, only when the reflection sentinel
  and that variable are both present.
- The guard refuses: effect and spawner tools (`apply_patch`, `task*`, `team_*`, `dag`, `workflow`,
  `workpool`, `computer`, `generate_image`, `lsp_rename`, `lsp_format`, `ast_grep_replace`); MCP tools
  outside the read-only allowlist; `edit`/`write` outside the worktree (symlinks followed before `..`
  applies, `.git` excluded case-insensitively); `eval` code that starts a process without `tool.bash`;
  and shell text that runs `gh`, a `gh-*` helper, or any git subcommand except reads and `add`/`commit`.
  Commands issued from an `eval` cell arrive as nested `bash` calls and are read the same way, as are
  `bash_input` text and keys.
- `add`/`commit` are allowed only when the effective directory is the worktree: the guard tracks `cd`,
  `pushd`, `git -C` chains and `$MEMORY_DIR` per command, resets the tracked directory in subshells,
  pipelines and after `)`, and treats an unknown directory (`cd -`, other variables) as outside.
  A path merely mentioned in the text anchors nothing.
- The shell reader unwraps `sh -c`/`eval` and command substitution inside double quotes (three levels
  deep; deeper is refused), skips `env`/`sudo`/`timeout` options, drops redirection targets, here-strings
  and here-document bodies, and refuses `GIT_DIR`/`GIT_WORK_TREE`/`GIT_COMMON_DIR`/`GIT_INDEX_FILE`
  assignments, `env -C`, git config other than `user.name`/`user.email`/`commit.gpgsign`, and `git ... --output`.
- Reads stay open, so the fork can still inspect the parent context and the transcript payload.

## Limits

This is a soft boundary, like the memory guard: shell text is read, not sandboxed. A command that
launches another program which publishes by itself is not recognized unless it is `gh`, a `gh-*`
helper, or git. Keep `reflection.sandbox` on where bwrap or sandbox-exec exists.
