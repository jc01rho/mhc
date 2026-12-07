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
  applies, `.git` excluded case-insensitively); `eval` (a code cell reaches the filesystem and the
  network without a tool call to read); `bash_input` and `powershell` (typed input arrives one
  keystroke at a time, and PowerShell has its own grammar); and any shell command outside the
  program allowlist below.
- The shell policy is an allowlist, not a list of refused programs. A pipeline segment may run one of
  `cat head tail wc ls find grep rg sort uniq cut tr jq diff stat file du date echo printf true false
  pwd test [ basename dirname realpath readlink tree which exit return`, or `cd`/`pushd`/`popd`, or
  `git`, or a shell through `-c` only. Everything else (`gh`, `xargs`, `find -exec`, interpreters,
  `cp`/`mv`/`sed -i`, `cargo`/`npm`, wrappers such as `env`/`sudo`/`timeout`/`nice`, a helper named by
  expansion) is refused by name, and a command word that carries `$`, a backtick or a glob is refused
  before its name is read.
- `add`/`commit` are allowed only when the effective directory is a directory that exists right now
  inside the worktree: the guard tracks `cd`, `pushd`/`popd` and `git -C` chains per command, resets the
  tracked directory in subshells and pipelines, and forgets it on `cd -`, on a variable, on a glob and
  on a path that does not exist (the real shell would stay where it was). A path merely mentioned in the
  text anchors nothing.
- `$MEMORY_DIR` is expanded only as a whole word; any other expansion makes the directory unknown.
  Shell assignments are refused outright, so a child cannot shadow the name.
- The shell reader unwraps `sh -c` and command substitution (quoted, unquoted and inside an unquoted
  here-document body) three levels deep; deeper is refused. Redirections may only target `/dev/null`,
  a file-descriptor duplicate or a `/dev` stream, since any other target is a file write outside the
  `edit`/`write` path check. An unterminated here-document and a here-document with no delimiter are
  refused, and `$((…))` is read as arithmetic rather than as a here-document.
- A listed program keeps its own escape hatches closed: `find -exec`/`-execdir`/`-ok`/`-okdir`/
  `-delete`/`-fprint`/`-fls`, `sort`/`tree` `-o`/`--output`/`--compress-program`/`-T`, `rg --pre`,
  `uniq` with a second operand, `date -s`/`-f`, and on the git read side `--output`, `--ext-diff`,
  `--open-files-in-pager` and `help` options.
- Reads stay open, so the fork can still inspect the parent context and the transcript payload.

## Limits

This is a soft boundary, like the memory guard: shell text is read, not sandboxed. The program
allowlist closes the earlier denylist's blind spots (a wrapper, an interpreter, `xargs`, a variable
program word), and the remaining exposure is a read-only program that itself runs a pager, a
`core.fsmonitor` hook or a `PAGER` command: `git` config is limited to `user.name`/`user.email`/
`commit.gpgsign` and shell assignments are refused, but the environment a tool inherits is not
rewritten. Keep `reflection.sandbox` on where bwrap or sandbox-exec exists.
