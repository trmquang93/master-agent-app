# Codex CLI as the master (v1)

`master-agent -- codex ...` starts a Codex pane as the window's master. Any command whose program is named `codex` is recognised on
its own: the window writes its own `master-agent` Codex profile (`$CODEX_HOME/master-agent.config.toml`: hooks, the `master` MCP
server and the trust hashes) and adds `-p master-agent --no-daemon` when the command does not name them. The user's `config.toml`
is not changed.

## How events reach the master

Codex 0.179.0 has no `asyncRewake` equivalent: a finished background hook does not start a turn. So the window uses the same
fallback path as an older Claude master:

| State of the Codex pane | What happens |
| --- | --- |
| idle, input box empty | the pending events are typed as one `[master-agent events…]` envelope (recorded in the prompt ledger first) |
| idle, draft in the box | the events wait; a badge says so; the draft is never typed over |
| busy (working or running a hook) | the events wait for the next Stop; a `NEEDS_USER` also rides the next `PostToolUse` as `additionalContext` or the next prompt's hook output |
| session start | the hook's `additionalContext` carries `instructions.md` and the rules (`RULES_SOURCE`); Codex's SessionStart schema has no `initialUserMessage`, so a SESSION envelope, if needed, is typed after the grace period |

## `user_quote`

A prompt counts as the user's only when Codex's rollout proves the user typed it:

- `event_msg.task_started.turn_attribution.turn_trigger` is `"user"`, with `parent_turn_id` and `initiating_agent_path` null, and
- a `UserMessage` item of that same `turn_id` has exactly the submitted prompt's words.

Probe against Codex 0.179.0 (temporary `CODEX_HOME`, headless TUI):

- a prompt typed in the pane: `turn_trigger` `"user"`;
- a goal/automation turn already present in a local rollout: `"goal"`;
- `codex queue --thread <id> --message` cannot reach a `--no-daemon` TUI (it queues in the local daemon or needs `--remote`).

Text the window types into the pane (event envelopes, nudges) and everything from the `[master-agent events` line on is refused by
the prompt ledger, whatever the rollout says. Not independently verified: any other way of submitting a prompt into the same pane
that Codex attributes to `"user"` would pass as the user's; if you know of one in your setup, do not rely on `user_quote` for it.

## v1 limits

- **No resume after a window restart**: Ctrl-] R starts the master command again as given; Codex opens a new session (the window
  resumes only `claude` masters).
- **Guard off**: the Claude master's permission deny/PreToolUse Bash guard has no Codex equivalent here; Codex uses its own
  sandbox/approval settings from the command line and its own config.
- **Stop long-poll wake not built**: the probe showed a synchronous Stop hook does not block the TUI (typing works, Enter queues the
  message until the hook returns) and an exit-2 Stop continuation starts a new turn under the same `turn_id` with `Stop` re-fired
  (`stop_hook_active: true`), but this is left for a later phase.
- **Instructions**: the manual arrives in `SessionStart.additionalContext`, not as MCP server instructions (whether Codex forwards
  MCP `instructions` was not verified).

## Opt-in real-Codex check

Headless PTY, temporary home, local mock model (no account, no network):

```
MA_REAL_CODEX=$(which codex) cargo test -p master-agent --test codex_master -- --ignored --nocapture
```
