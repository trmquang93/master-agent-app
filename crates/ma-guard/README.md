# ma-guard

Pure logic for the gates of the tool layer (phase 6.4). No server wiring: lanes C/D plug it in through the small seams below.
Tests: `cargo test -p ma-guard`; real claude (opt-in): `cargo test -p ma-guard --test real_claude -- --ignored --nocapture`.

| Module | What | Seam |
| --- | --- | --- |
| `quote` | `user_quote` gate: a quote counts only if it is a (normalized, >= 12 chars, or a whole short prompt) substring of a prompt the USER typed in the master pane. TUI-typed text and event envelopes never count | trait `PromptLedger` (`MemLedger` implements it), `QuoteGate::require(pane, args, "what")` |
| `redact` | the skill's redaction rules, same order and output (`redact_skill`, differential-tested against the Python function), plus GitLab/npm/Stripe/Google keys, JWT, PGP blocks, bare key body lines (`redact`); `excerpt(text, 300)` for events | `Redacting<L: ToolLayer>` wraps a layer |
| `master_guard` + `bash` | opt-in master guard: `permissions.deny` Edit/Write/NotebookEdit + PreToolUse Bash hook (`<exe> guard-bash`) that denies file writes outside /tmp and git writes | `finish_args(args)`, `hook_main()` |

## Wiring (what the other lanes add; nothing here edits their files)

**Lane A (`crates/master-agent/src/main.rs`, `Cargo.toml`: add `ma-guard = { path = "../ma-guard" }`)**
1. Subcommand: `Cmd::GuardBash` (doc: "PreToolUse hook of --guard-master") with `Some(Cmd::GuardBash) => std::process::exit(ma_guard::master_guard::hook_main()),`
2. Flag: on the `Cli` that starts the window, `#[arg(long, env = "MASTER_AGENT_GUARD_MASTER")] guard_master: bool`, and at startup `if cli.guard_master { std::env::set_var(ma_guard::master_guard::ENV_VAR, "1") }` (the shim and `spawn_master` read the variable; the master pane's env is the daemon's).
3. The two master-only call sites wrap what `inject_args` returns:
   - `claude_shim`: `Ok(exe) => ma_guard::finish_args(ma_mcp::inject::inject_args(args, hooks.as_deref(), &exe)),`
   - `spawn_master`: `let rest = ma_guard::finish_args(ma_mcp::inject::inject_args(&argv[1..], Some(&m.hook_settings()), &m.cfg.exe));`

   (Not inside `merge_settings`: the worker spawner calls the same function and workers are never guarded.)

**Lane C/D (the layer that answers the tools, in `ma-master`)**
```rust
let ledger = ma_guard::MemLedger::new();               // one per daemon
let gate = ma_guard::QuoteGate::new(ledger.clone());
// on_hook, role Master, event "UserPromptSubmit":      ledger.record_submitted(ctx.pane, prompt, typed); // typed: does the transcript say the user typed it
// before the TUI types an envelope/nudge into the master pane (send path): ledger.record_tui_text(pane, &text);   // BEFORE typing
// take-over / force / any_focus / move another focus's worker:               gate.require(ctx.pane, args, "take over the focus")?  // -> ToolOut::err
// router: Router::new()....route(&[..], Arc::new(ma_guard::Redacting::new(layer).skip(&["memory"])))   // memory = the user's own notes
// event text: ma_guard::excerpt(&text, ma_guard::redact::EVENT_TEXT_CHARS)
```
