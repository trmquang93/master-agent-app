# A worker on another account than its master

`worker_start account=<saved command>` runs one Claude worker on the account that saved start command of the home screen is signed in to.

## How the master's own account is found

A worker with no `account` runs under the master's `CLAUDE_CONFIG_DIR`. An alias sets it for claude only, so the window does not have it: on every master tool call the window reads it from the environment of the process that called (the `master-agent mcp` server claude started, which inherits claude's). macOS reads it with `sysctl`, Linux from `/proc/<pid>/environ`.

**When that environment cannot be read, nothing fails and nothing is said.** The window keeps the account it read last; if it never read one, the worker starts under the window's own `CLAUDE_CONFIG_DIR` (`~/.claude` when it has none), which may not be the master's account. A worker started that way records that folder and resumes under it.

On Linux (checked on kernel 6.18):

| Hardening | Effect on the master's environment |
| --- | --- |
| `hidepid=1` / `hidepid=2` on `/proc` | none: it hides other users' processes only |
| `kernel.yama.ptrace_scope` 1 to 3 | none: reading `environ` is a `PTRACE_MODE_READ` access, Yama restricts `PTRACE_MODE_ATTACH` only (from the kernel source; the test machine had no Yama) |
| the MCP server is not dumpable (`prctl(PR_SET_DUMPABLE, 0)`; also a `master-agent` binary its user may execute but not read, or one with file capabilities) | unreadable (`EACCES`), unless the window has `CAP_SYS_PTRACE` or `CAP_PERFMON` |

A normal install is none of the last row. Elsewhere an unreadable environment counts as follows: a caller is not taken for a process outside every window, and the hub treats it as a pane (it may not manage paired devices).

## Consent

A `worker_start` that names an `account` needs `user_quote`. Without it nothing changes: no record, no claim, no command asked. Two things are accepted:

| The words | Accepted while |
| --- | --- |
| typed in the master pane (same gate as `force`) | among the last 20 prompts and the window has not restarted; compaction does not matter |
| saved as a rule from them (`memory add`, or a rule line made by `memory edit`) | the rule line stands unchanged: after a restart, a compaction, in a new master session |

A standing instruction ("when this account is out of quota use the other one") is for the second row: the master saves it at once, with `every_master` so that a master of another focus holds it too. Without `every_master` it is that focus's rule, as every rule is. The rule line is the master's own wording; the user's quote is consent only and is not written to `notes.md`.

- Which words of a rule are the user's is kept in `state/rule-words.jsonl`, written only when the gate accepted them. A line added by an editor, a worker or a summary is not in it, so it is no consent; neither is the master's wording of the rule, events, worker text or tool results. A rule saved before this change is not in it either: say it once more.
- Revoked: the line removed or changed (`memory edit`, or by hand). The record is dropped and the words are cut from the remembered prompts. Putting the line back by hand does not restore it; saying it again does.
- The gate checks who said the words, not what they mean.
- A process of the same user that edits `state/` on purpose can forge this, as it can run claude on that account itself.

A resume needs no quote. The account was agreed at the start, is on the record and cannot change, and a window restart or "Resume the last work" brings the worker back with no master to quote anybody. A resume that names `account` anyway needs the quote like any call that names one. `worker_send` to a running worker of another account needs none either.

## When the master's own account is out of quota

| The master | |
| --- | --- |
| cannot | take a turn, so it starts and answers nothing until the limit resets or you move the window to another account. A rule does not change that |
| cannot | see how much quota is left: no tool of its reports it |
| can, before that | start workers on the other account, when you say so or a rule of yours does |
| can, afterwards | go on: after "Resume on another account?" or the reset. The rule still counts |

Workers on an account of their own go on running meanwhile; what they report waits for the master. Nothing switches by itself.

## Start

1. The window reads `commands.toml`, finds the command by name and asks it `auth status` through the user's shell, as the account box does. That gives the account and its `configDirectory`. No credential is read or stored.
2. The worker's environment is the usual one with `CLAUDE_CONFIG_DIR` set to that folder (unset for `~/.claude`), without the master's sign-in variables (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`, `CLAUDE_CODE_OAUTH_TOKEN`, the Bedrock / Vertex / Foundry switches), plus `MASTER_AGENT_ACCOUNT=<name>` for the window to show.
3. The claude the worker will run is asked `auth status` with that environment. Another account than step 1's: refused. So a command that signs in by more than its folder never runs a worker on the wrong account.
4. All of it happens before anything of an earlier worker of the name is removed.
5. Folder trust: when the user's own (master's) account already trusts the worker's folder (in its `.claude.json`, for that folder, a folder above it or the main checkout of its worktree), that exact folder is marked trusted in the worker's account config before launch, so claude does not stop at the folder-trust question while the user is away. Only that one folder entry is added (`hasTrustDialogAccepted`): no parent or sibling folder, nothing else copied. Nothing else in the target config changes, and a config that is missing, broken or a symlink is left as it is. A folder the master's account does not trust still asks as before. The config contents are never logged.

## Record and resume

`workers/<name>/meta.json` holds `own_account` (the name), `account` (the folder) and `who` (hashes). A resume, from a tool, a window restart or "Resume the last work", runs under the recorded folder after step 3 is repeated; the saved command is not read again, so renaming or removing it changes nothing. A resume cannot change the account.

## The master moves to another account

A worker with `own_account` is never "of the old account": it is not asked about, not copied, not closed, and an account switch does not wait for or cut its turn. When the `ACCOUNT` message is sent for other reasons it lists it as `ACCOUNT_KEPT`. A window restart still ends and resumes it like any worker.

## Where

| Part | File |
| --- | --- |
| Rules of the feature | `crates/ma-master/src/worker_account.rs` |
| Words that count, rules | `ma-master/src/account_words.rs`, `every_master` of the `memory` tool |
| Saved command to account | `saved_account` in `crates/master-agent/src/account.rs` |
| Shown in the window | pane state `account` (`ma-core/src/pane.rs`), tag `@name` (`ma-ui/src/app.rs`) |
| Tests | `ma-master/tests/worker_account.rs`, `account_rules.rs`, `a_worker_on_another_account_…` in `master-agent/tests/daemon.rs` |

## Not covered

- Codex and cloud workers.
- The phone app shows no account tag.
- Usage and limits shown by the window are still those of the window's account.
