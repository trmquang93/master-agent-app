# Roadmap

Master Agent runs on macOS with Claude Code as the master today; Codex CLI also runs as a worker since 0.14.0 (not as the master). This page says what comes next and, concretely, what in the code ties it to macOS and to Claude Code.

```
now        macOS + Claude Code master, Claude and Codex workers
next       Linux
then       Windows (WSL first, native later)
parallel   agent adapter layer -> Codex master, Gemini CLI, OpenCode, Aider
```

No dates. Order follows the effort listed below.

## Platforms

| Step | Scope | What blocks it today |
| --- | --- | --- |
| macOS (now) | everything | - |
| Linux | same binary, same panes | the Linux branches below are untested; CI on `ubuntu-latest` |
| Windows, WSL first | run the Linux build inside WSL | the Linux port |
| Windows, native | ConPTY panes, named pipes instead of a Unix socket | `portable-pty` already covers ConPTY; the daemon's Unix socket, `libc` calls and file modes (0600) need a Windows layer |

Where macOS and Linux differ in the code. Linux branches (`#[cfg(not(target_os = "macos"))]`) already exist for the first four rows, but nothing builds or tests them yet, so Linux is "written, not verified":

| Where | macOS | Linux branch | Left to do |
| --- | --- | --- | --- |
| `crates/ma-core/src/procenv.rs` | `sysctl(KERN_PROCARGS2)`: how a worker learns the master's `CLAUDE_CONFIG_DIR` | `/proc/<pid>/environ` | test; `ptrace_scope` / hardened `/proc` may hide it |
| `crates/ma-core/src/server.rs` | `getpeereid`, `LOCAL_PEERPID`, `proc_pidinfo` | `SO_PEERCRED`, `/proc/<pid>/stat` | test |
| `crates/ma-ui/src/clipboard.rs` | `pbcopy` | `wl-copy`, `xclip`, `xsel`; OSC 52 everywhere | test |
| `master-agent/src/restart.rs` | re-exec of `current_exe` | same (`exec`) | test |
| `scripts/ship-check.sh` | links the macOS Keychain into a fresh HOME | none | a Linux variant (claude's login file instead of the Keychain) |
| socket directory | `/tmp/master-agent-<uid>` | same | prefer `$XDG_RUNTIME_DIR` |
| CI | `macos-latest`, only on a release tag (and by hand: `gh workflow run CI`) | none | add `ubuntu-latest` |

## Other coding agents

Codex CLI works as a worker (0.14.0) and not yet as the master. Goal: a worker and the master can be Codex CLI, Gemini CLI, OpenCode or Aider, mixed in one window.

Plan: put what is Claude-specific behind one `Agent` trait (an adapter), keep the grid, daemon, notes and MCP tools agent-neutral, and ship one adapter per agent. Claude Code stays the reference adapter.

### Design principle: three primitives

An agent needs to give Master Agent only three things to work as a worker or master:

1. **Finish signal**: the worker is done with its turn.
2. **Decision signal**: the worker is waiting on a person (a permission, a question).
3. **MCP communication**: it can call the `report` and `ask_master` tools, and the master's tools.

The third is the most portable, so it comes first: a worker that calls `report` when done and `ask_master` when it needs a decision needs no per-agent parsing at all. The first two then act as a safety net for what the model forgot or what the agent shows on its own (native permission dialogs), with three tiers per agent, best first:

| Tier | Source of the signal | Reliability |
| --- | --- | --- |
| 1 | the agent's own hook or notify feature | exact; exists only in some agents |
| 2 | the worker calls the MCP tools | exact if the brief is followed; depends on the model |
| 3 | screen / PTY heuristics (output quiet and prompt visible, known dialog titles) | works for any CLI, fuzzy, breaks with UI changes |

Running workers in an auto-approve mode removes most native dialogs and makes tier 3 matter less. An agent with no MCP client (Aider, as far as we know) can still be started and read, but is limited to tier 3. Check each agent's current MCP and hook support before building its adapter; this page is not a promise about their features.

What is Claude-specific today, and what the adapter has to provide:

| Concern | Where in the code | Claude Code behaviour it relies on | Adapter must give |
| --- | --- | --- | --- |
| **Command line** | `crates/ma-master/src/worker_tools.rs` (`--session-id`, `--resume`, `--permission-mode`, `--model`, `--settings`) | claude's flags | argv for start, resume, model, permission mode |
| **MCP wiring** | `crates/ma-mcp/src/inject.rs`, `master-agent mcp`, the `claude` shim on `PATH` (`doctor.rs`) | inline `--mcp-config=<json>` (variadic flag, `=` form), `permissions.allow: ["mcp__master__*"]`, only the last `--settings` counts so user settings are merged | how to register an MCP server for that agent (flag, config file or env), and how to pre-approve its tools |
| **Hooks (state signal S1)** | `crates/ma-core/src/manager.rs` (hook list), `detect.rs`, `master-agent hook <event>` | Claude hooks `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolBatch`, `PermissionRequest`, `Notification`, `Stop`, `SessionStart`, `SessionEnd` with a JSON payload on stdin | a way to learn busy / idle / stopped: hooks if the agent has them, else screen or process signals only |
| **Screen detection (S3)** | `crates/ma-core/src/detect.rs` | claude's TUI: the `❯` prompt, `esc to interrupt`, the trust-folder and permission dialog titles | per-agent regexes for prompt, busy, dialogs (fixtures in `fixtures/screens/`) |
| **Session resume** | `crates/master-agent/src/restart.rs` (`with_resume`), `worker_start {resume}`, `ma-notes/src/sessions.rs` | session ids, `--resume <id>`, `--continue` | resume argv, or "not resumable" |
| **Transcripts** | `crates/ma-master/src/worker_transcript.rs`, `worker_files.rs`, `ma-notes/src/sessions.rs` | JSONL at `<config>/projects/<cwd-slug>/<id>.jsonl`, record shape of claude | where the agent's history lives and a parser to "turn text / history lines"; fallback: the screen |
| **Account handling** | `crates/ma-master/src/worker_tools.rs` (`CLAUDE_CONFIG_DIR`, `CLAUDE_CODE_USE_BEDROCK/VERTEX/FOUNDRY` carried to workers), `ma-core/src/procenv.rs`, `ma-core/src/server.rs`, home screen saved commands | a worker runs under the same `CLAUDE_CONFIG_DIR` as the master (unless started with `account`, see [worker-account.md](worker-account.md)), read from the master's MCP-call process because an alias sets it for claude only | which env vars or config dir define "the same account" for that agent |
| **Instructions to the master** | `instructions.md`, `crates/ma-docs` | delivered as MCP server instructions | same text through the agent's own channel (rules file, system prompt flag) |
| **Master guard** | `crates/ma-guard/src/master_guard.rs` | claude `permissions.deny` plus a `PreToolUse` hook on `Bash` | an equivalent, or "unsupported: guard off" |
| **Notes folder name** | `ma-notes`: `<project>/.claude/session-bridge-notes` | lives under `.claude/` | keep, or add a neutral path |

Agent-neutral already: the daemon and control socket, PTY panes and screen emulation, the grid / dashboard layout, copy mode, redaction, the `user_quote` gate, the notes files, the MCP tool surface.

Order of work:

1. Extract the `Agent` trait from the table above with Claude as the only implementation; no behaviour change, tests unchanged.
2. A "plain terminal agent" adapter: tier 3 only (screen-only state, no MCP, no hooks). It works for anything with a prompt and shows the limits.
3. Gemini CLI (reads MCP server config), then OpenCode, then Aider (no MCP: master can start and read it, workers cannot call `report`); Codex CLI shipped as a worker in 0.14.0, not yet as the master.
4. Mixed windows: a master of one kind with workers of another.

## Not planned

A desktop GUI, hosted agents or accounts, any telemetry. (The [phone app](../mobile/README.md) reaches your own Mac; the [relay](../relay/README.md) only passes sealed messages.)
