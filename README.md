<div align="center">

# Master Agent

**A Claude Code bot you can text.**

Always on, with memory, running on your own Mac.

Text it from your iPhone. It runs a team of Claude Code sessions, answers their questions when it can, and remembers the work.<br>
"Always on" means while your Mac is awake: a sleeping Mac answers nothing.

[![Release](https://img.shields.io/github/v/release/trmquang93/master-agent-app?color=5cc3d1&label=release)](https://github.com/trmquang93/master-agent-app/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-83cf7c)](LICENSE)
![Platform: macOS](https://img.shields.io/badge/platform-macOS-8d93a3)
![Made with Rust](https://img.shields.io/badge/made_with-Rust-e08f5e)

[Install](#install) · [Quick start](#quick-start) · [Free and paid](#free-and-paid) · [Dashboard](#the-dashboard) · [Phone and browser](#phone-and-browser) · [Features](#features) · [Keys](#keys) · [How it works](#how-it-works) · [FAQ](#faq)

</div>

```sh
curl -fsSL https://master-agent-app.web.app | sh    # macOS, with Claude Code logged in
cd your-project && master-agent
```

<div align="center">

**Safety:** permission prompts still wait for you, but workers run in Claude Code's bypass-permissions mode, so [most actions never prompt](#do-workers-ask-before-they-act).

<sub>Then text it: get <a href="https://apps.apple.com/app/id6851216797">Master Agent Remote</a> (free, iPhone and iPad) and pair it once with <code>Ctrl-]</code> <code>m</code>, then <code>s</code>. <a href="#install">Other ways to install</a>.</sub>

<img src="docs/assets/hero.png" alt="The Mac window with a worker's permission prompt open, next to the iPhone app asking to approve a command" width="900">

<sub>Screenshots on this page are the real window and the real phone screens, running on made-up demo data; what <code>claude</code> says and does is scripted.</sub>

</div>

## Why

Running several agents is easy. Knowing which one is waiting for you is not.

| What you get | |
| --- | --- |
| 🧭 **One place to talk** | Tell the master what you need. It starts each worker in its own pane and folder, with a brief. |
| 🙋 **It answers first** | A worker's question goes to the master. It answers what it can and asks you the rest. A dialog on a worker's screen it answers only with your own words. |
| 🧠 **Memory** | Open items, path claims and your rules are plain files in the project; a new master picks them up. |
| 🚦 **One column to watch** | A worker that stops at a question moves to **Needs you**. Open it, answer, go back. |
| 📱 **Answer from your phone** | See every window, read the chats, approve a command, on your Wi-Fi, Tailscale or from anywhere. |
| 🖥️ **Real sessions, not a wrapper** | Every worker is an ordinary Claude Code session. Click into any pane and type. |
| 🔁 **Survives a restart** | Detach, restart or update: the panes keep running, or the master and its workers come back with their sessions. |
| 🔒 **Hands off your config** | Nothing is written to `~/.claude`. Secrets are redacted in what workers send to the master. |

Master Agent only manages sessions. How you plan, approve and verify work stays in your own `CLAUDE.md` and skills.

## Free and paid

| | |
| --- | --- |
| **Free** | the Mac app (MIT), the iPhone, iPad and Android app, notifications, and the phone on the same Wi-Fi, over Tailscale or through [your own relay](relay/README.md) with an app [you build](mobile/README.md#your-own-relay) |
| **Paid** | **Remote Access** in the app (App Store on iPhone and iPad, Google Play on Android), to reach your Mac from any other network through the publisher's relay: $0.99 a month or $9.99 a year, 7 days free for new subscribers |
| **Not included** | Claude Code itself: every session uses your own Claude account, and a team uses more of it than one session |

While Remote Access is on and the Mac is plugged in, it is kept from sleeping.

## Features

<details>
<summary><b>Full feature table</b></summary>

| Area | What it does |
| --- | --- |
| **Team** | the master starts, briefs, reads, messages and stops workers; workers `report` back and `ask_master`; each has its own folder and model, and runs under the master's account (`CLAUDE_CONFIG_DIR`); after a change of [account](#another-account) the master starts new workers |
| **Events** | a worker that finishes, asks or dies wakes the master without touching the draft in its input box |
| **Views** | [dashboard](#the-dashboard) or [grid](#or-the-grid), quick look, fullscreen, master pane on any side, tab bar in narrow windows |
| **Terminal** | mouse, clickable links, copy mode with search, clean transcript, Shift+Enter, clipboard over SSH |
| **Memory** | focus, path claims, open items and your rules in plain files in the project; a new master picks them up |
| **Home screen** | saved start commands, one per account, and **Resume the last work** |
| **Safety** | secrets redacted, dialogs answered only with your own words, optional `--guard-master` (the master can only delegate) |
| **Attention** | [macOS notifications](#notifications), phone notifications, pictures an agent wants you to see |
| **Phone and browser** | [an iPhone and iPad app and a web page](#phone-and-browser), unlock the Mac, type a password an agent needs |
| **Upkeep** | [signed self-updates](#updating), detach and attach, restart without ending panes, `master-agent doctor` |

</details>

## Install

You need macOS and the [Claude Code](https://docs.claude.com/en/docs/claude-code) CLI (`claude`), logged in. Any terminal works, without tmux or Python. It is developed against Claude Code 2.1.x and used daily in iTerm2; other terminals are verified headless only.

**Prebuilt binary** (Apple silicon and Intel; it [updates itself](#updating) from then on):

```sh
curl -fsSL https://master-agent-app.web.app | sh
```

[install.sh](install.sh) puts the latest release into `~/.local/bin` and prints the next step.

<details>
<summary><b>By hand</b></summary>

```sh
V=v0.21.1; A=$(uname -m | sed s/arm64/aarch64/); N=master-agent-$V-$A-apple-darwin
curl -fsSL https://github.com/trmquang93/master-agent-app/releases/download/$V/$N.tar.gz | tar xz
mkdir -p ~/.local/bin && install -m 755 $N/master-agent ~/.local/bin/   # any directory on PATH
```

</details>

Releases after 0.9.3 are signed: to check an archive before installing it, see [release signing](SECURITY.md#release-signing).

**With Cargo** (needs a [Rust toolchain](https://rustup.rs)):

```sh
cargo install --git https://github.com/trmquang93/master-agent-app master-agent
```

<details>
<summary><b>From source</b></summary>

```sh
git clone https://github.com/trmquang93/master-agent-app
cd master-agent-app
cargo build --release
install -m 755 target/release/master-agent ~/.local/bin/
```

Use `install`, not `cp`: a `cp` over the running binary kills the re-exec of Restart.

</details>

## Quick start

```sh
cd your-project
master-agent                  # opens the window, starts the daemon if needed
```

1. **Pick a start command** on the home screen (for example `claude`, or `CLAUDE_CONFIG_DIR=~/.claude-work claude`), or pass one: `master-agent -- claude --model opus`.
2. **Ask the master for work:**
   > start two workers: one writes the parser tests in `./parser`, one reviews `./cli`
3. **Watch the board.** Press `Ctrl-]` then `l` to switch between grid and dashboard. Results come back to the master as events, so you stay in one place.

Detach with `Ctrl-] d` (the panes keep running) and come back with `master-agent attach`.

> [!TIP]
> The master shows no tools (status bar `MCP ✗`)? Run `master-agent doctor`: it says why.

## The dashboard

<p align="center"><img src="docs/assets/dashboard.png" alt="The dashboard: the master on the left, the board on the right" width="900"></p>

Every worker is a card in the wide **Workers** column, under the section of its state. A card shows the task and what the worker is doing now, or the question it asks.

| Column | Holds |
| --- | --- |
| 🔵 **Open items** | what is still open in this piece of work: waiting on you, waiting on something else, or for later |
| 🟣 **Workers** | 🔴 **Needs you** (a trust or permission dialog, or a crash), 🟠 **Working** (busy or starting), 🟢 **Idle** (waiting for a brief) |
| ⚪ **Done** | the 10 workers that ended last; one the master stops keeps a card with its summary, and a click opens it |

Click a card, or move with the arrow keys and press `Enter`, to open that worker in a **quick look**: a live pane over the board. Type your answer there. `[ full ]` makes it fullscreen, `[ x ]` or a click outside closes it. More in [docs/dashboard](docs/dashboard/README.md).

<p align="center"><img src="docs/assets/demo.webp" alt="Animation of the dashboard: a worker moves to Needs you, its quick look is opened and answered, and it goes back to work" width="900"></p>

### Or the grid

<p align="center"><img src="docs/assets/grid.png" alt="The grid: the master and four workers in live panes" width="900"></p>

Every worker live, side by side. More in [docs/grid](docs/grid/README.md).

## Phone and browser

<p align="center"><img src="docs/assets/phone.png" alt="The phone app on demo data: masters with Needs you, a master's workers, a chat with a permission question, open items" width="900"></p>

> **iPhone and iPad app:** [Master Agent Remote on the App Store](https://apps.apple.com/app/id6851216797), free. It needs master-agent 0.12.0 or later on the Mac.

One process on the Mac, the [hub](docs/hub/README.md), serves every window. Pair once:

1. In a window: `Ctrl-]` then `m`, then `s` (control) or `v` (view only).
2. Scan the code with the app, or press `w` for a link to open in a browser.

| On the phone | |
| --- | --- |
| **Needs you** | every waiting question of every master, longest wait first |
| **Chats** | the whole conversation: tool calls, diffs, checklists, tables, pictures |
| **Answer** | permission, trust and multiple-choice questions; a question the phone cannot show whole can only be cancelled there |
| **Send** | messages (read at once, even while claude works), photos, videos and files (100 MB; 50 MB over Remote Access), slash commands, **Stop** |
| **Model** | change model or effort for one session |
| **Open items** | across masters: asks you, waiting, later |
| **Notifications** | sealed with your phone's key; removed once the question is over (app only) |
| **Passwords and codes** | [typed on the phone or the Mac](#type-a-password-or-code-for-an-agent) when a tool asks; the agent never gets the value (app only) |
| **Unlock Mac** | [Face ID unlocks the Mac's screen](#unlock-the-mac); off until you turn it on (app only) |
| **No Mac at hand** | **Try the demo** shows the app on made-up data (app only) |

| Where the phone is | What it takes |
| --- | --- |
| Same Wi-Fi, or Tailscale | free |
| Any other network | the app's **Remote Access** subscription ($0.99 a month or $9.99 a year, 7 days free), or [your own relay](relay/README.md) with an app [you build](mobile/README.md#your-own-relay); sealed end to end |

The web page is HTTPS only and needs Tailscale: run `master-agent hub https on` once. `master-agent hub install` starts the hub at login while a device is paired; `master-agent hub remote off` keeps it on your own network. Lost a phone? `Ctrl-] m`, `d`, revoke it. Details and limits: [docs/hub](docs/hub/README.md), [app](mobile/README.md), [privacy](mobile/PRIVACY.md).

### Unlock the Mac

Your Mac has locked and you are not at it: tap **Unlock Mac** in the app, pass Face ID, and the Mac types your login password at its lock screen. **Off by default.**

| | |
|---|---|
| Needs | master-agent 0.12.0 or later, the iPhone or iPad app paired with control (not the web page) |
| Turn on, at the Mac | `master-agent hub unlock on` (off: `hub unlock off`) |
| Allow typing | System Settings > Privacy & Security > **Accessibility** |
| First tap | the app asks for the Mac's password and keeps it in the iPhone's Keychain; Face ID every time after |
| Where the password goes | sealed end to end to your Mac (a relay sees only ciphertext), typed, then wiped. The Mac stores and logs it nowhere |
| Limits | the Mac awake (display may sleep) and you logged in: not after a restart, a logout or during sleep. 10 s between tries; 3 refused passwords stop it |
| Widget | add **Lock or unlock** to the Home Screen: it shows Locked or Unlocked and one button. Unlock opens the app for Face ID; Lock works from the widget. Needs the hub and app from the same release |
| After an update | the permission stays: releases are signed with a Developer ID. With `hub install`, the first update from 0.13.1 or older needs it once more: remove `master-agent` from Accessibility and add it again |

> [!WARNING]
> Any program running as you can read the hub's keys. With unlocking on, it could pose as the hub and **receive your Mac password at your next tap**. Leave it off on a Mac that runs software you do not trust. A lost phone: revoke it (`Ctrl-] m`, `d`).

### Type a password or code for an agent

An agent needs a password, one-time code or token: a hidden-input box opens on the Mac and, at the same time, on your phone. The first answer wins. The hub puts the value where it goes; the agent only hears how it went.

| | |
|---|---|
| Needs | master-agent 0.12.0 or later with a paired device (the [hub](docs/hub/README.md#when-it-runs) runs only then), and a tool that asks: [safari-mcp](https://github.com/trmquang93/safari-mcp) (installed separately from that repository; the npm package of the same name is another project) |
| On the phone | the iPhone or iPad app paired with control (not the web page). No phone: the Mac box alone works |
| Where the value can go | a field of an https page in Safari, the login Keychain, a file (mode 600, never one git would commit), or one command you read whole first |
| What is stored | the hub keeps and logs nothing; the value stays only where you sent it |
| Limits | one line, up to 4096 bytes; one request at a time; repeated refused or unanswered requests are blocked for a while |

> [!WARNING]
> This keeps the value out of the agent's answers and chat, but it is **not a sandbox**: a program running as you can read a filled field or a written file. A command you approve gets the value and can send it anywhere.

## Keys

<details>
<summary>Keyboard and mouse (prefix <code>Ctrl-]</code>)</summary>

The prefix is `Ctrl-]` (change it with `--prefix` or `MASTER_AGENT_PREFIX`), then:

| Key | Does |
| --- | --- |
| `Tab` / `o` | next pane |
| `1`-`9` | pane by number (1 = master) |
| `z` | fullscreen the focused pane (again: back); a click on `[ full ]` in a pane header does the same |
| `x` | dismiss the dashboard's quick look (Enter, Space or a click on a card opens it; its keys go to the session) |
| `l` | switch grid / dashboard (or click the `[ grid ]` / `[ dash ]` chip, bottom right) |
| `s` | move the master pane: left, right, top, bottom |
| `←` `→` `↑` `↓` | the keyboard that way on screen; with Shift, move the divider |
| `c` | show / hide the worker column |
| `[` | copy mode (`j k h l`, `v` `V`, `y`, `/` search, `q`) |
| `t` | clean transcript of the focused session |
| `b` | notifications on this Mac: turn off / on, send a test |
| `m` | phone or browser: pairing code, paired devices |
| `u` | update: check now, restart to apply, auto-update on / off |
| `d` | detach (attach mode) |
| `a` | account: the saved commands with who each is signed in to; Enter opens the master again with another one (asks whether to resume the sessions there, see below) |
| `R`, then `y` | restart the app, asks first. `y`: the new binary runs in this terminal and the panes keep running (turns, unsent text, tool processes; standalone hands them to a daemon, so closing the terminal then leaves them running); `e`: restart everything, the master and workers resume their sessions |
| `q`, then `y` | quit: ends the master and every worker (sessions stay on disk) |
| `?` | help |

**Mouse:** click focuses, wheel scrolls, drag selects and copies, drag a divider to resize. A click on a link (an OSC 8 link the program printed, or a plain `http(s)://` URL, also one wrapped over rows) opens it in the browser, and the status bar says what was opened; when the program reads the mouse (claude does) hold Shift for it. Only http and https open. The status bar is the menu of the prefix key: every entry is clickable, and it wraps onto more rows in a narrow window. Under 100 columns the window becomes a tab bar.

</details>

## How it works

```mermaid
flowchart TB
    You([You]) <--> M["Master<br/>claude session"]
    M -- "MCP tools:<br/>start, send, read, stop" --> D[["Daemon<br/>panes + control socket"]]
    D -- "events" --> M
    D <-- "report, ask_master,<br/>hooks" --> A["Worker<br/>claude session"]
    D <--> B["Worker<br/>claude session"]
    D <--> N[("Notes<br/>in your project")]
    H["Hub<br/>one pairing"] <--> D
    P([Phone app<br/>or browser]) <-- "sealed, direct<br/>or via relay" --> H
```

1. `master-agent` runs a daemon that owns the pseudo-terminals of every pane and a control socket (`/tmp/master-agent-<uid>/`).
2. The master pane runs your own `claude` command through a shim on `PATH`; the shim adds an inline `--mcp-config` and `--settings` (hooks), so nothing is written to `~/.claude`.
3. The MCP server (`master-agent mcp`) turns the master's tool calls into daemon requests: start a worker pane, type into it, read its screen or transcript (secrets redacted), stop it.
4. Claude Code hooks (`master-agent hook <event>`) tell the daemon when a worker stops, asks or ends; that arrives at the master as a message starting with `[master-agent events`, which is data, never the user. The message wakes the master through a background hook, so a draft in its input box stays and a busy master reads it between two tool calls (the terminal shows `master-agent events`); if Claude Code does not confirm it, it is typed into the pane. `wake_events = false` in `ui.toml` always types it. A worker that waits at a dialog does not wait for the end of the master's turn: what it asks is added to the turn as context after the running tool call.
5. Notes (focus, claims, open items, memory) are plain files under `.claude/session-bridge-notes` in the project, so a restart or a new master picks up where the last one stopped. The notes hold the master's rules too: every master session, also after a compaction, starts with the rules it was given (never from the conversation summary), and rotation never archives one. `notes.md` keeps a size budget: over it the master must rewrite it shorter before adding more, and a rewrite may not drop a rule without the user's agreement.

### Another account

A session belongs to the Claude account that started it. When the master opens on another account than the work ran on (`/login`, another saved command, `Ctrl-] a`, a restart, "Resume the last work"), the window asks once, for the master and every unfinished worker: **Resume on another account?** It names the account (email masked) and about how many tokens are read again there. Only you can answer: in the window, or from the phone or browser (two buttons, no app update).

| Answer | What happens |
| --- | --- |
| **Yes** | Each old pane is closed. Only those sessions' files are copied to the new account's config folder (readable by you alone, never over a file; the originals stay). claude resumes each as a new branch (`--resume <old> --fork-session --session-id <new>`), the window answers claude's two "This session belongs to another account" questions, and notes, focus and claims move to the new id. A worker is then told to check its files and jobs and continue. |
| **No** (the default) | Nothing is copied. The old workers are closed, and the master gets one `ACCOUNT` message with a reference file for each (`<notes>/refs/`) and starts new workers for what is unfinished. |

- A session that cannot be resumed goes the **No** way, with a notice.
- Folder trust on the new account stays your question.
- The history, and what was read into it, is shared with the new account. Its earlier thinking cannot be used by another organization, and paths claude saved for long tool output still point into the old config folder.
- Finished workers are not resumed. On the same account everything is resumed as before.
- The window asks `claude auth status` and keeps only hashes of the answer and the config folder; it reads no credential.
- A worker started on an account of its own (below) is not part of this: it is not asked about, not closed and not moved.

### A worker on another account

Ask the master for it by the name of a saved command: *"start a worker on `claude-work` to run the review"* (`worker_start` with `account: "claude-work"`). Workers started without it run on the master's account, as before.

- It takes your own words: without them the start is refused. Ask for that worker, or give a standing instruction (*"when this account is out of quota use the other one"*): the master saves it as a rule (its line in the master's words, quoting your words as consent, never stored in the file), and it counts after restarts and in new sessions until you take it back. A resume needs none.
- A master whose own account is out of quota cannot act: move the window to another account (above) or wait. It does not see how much is left.

- Only the config folder that command signs in from is carried over (`CLAUDE_CONFIG_DIR`). Nothing is copied between accounts, and the command's flags and other variables are not applied. A token or API key kept in that folder's own settings works; a command that sets it itself (in the alias or in front of it) is refused. Two sign-ins without an email are told apart by folder and method only, so keep each in a folder of its own.
- The account must be logged in. Folder trust and any other dialog there are yours to answer, in the worker's pane.
- The worker stays on that account: a resume (also after a restart) asks claude that the folder still signs in to it, and refuses otherwise. When the master moves to another account, it keeps running.
- `master_status` shows `acct=<name>`; the pane and its card show `@<name>`.
- The brief, and what the master reads of the worker, cross between the two accounts.
- Claude workers in the window only (not Codex, not `cloud`). No automatic switching on usage limits. Design: [docs/worker-account.md](docs/worker-account.md).

## Notifications

You can look at another app: a macOS notification calls you back. It is on from the start, and no server is involved.

| Sent by | When |
| --- | --- |
| the master (`notify_user`) | it needs your decision, is blocked, or finished something you wait for; it decides |
| the window | the master cannot call you itself: it has waited at a dialog for 20 seconds, or it died |
| the window, for a worker | the worker has waited at a dialog for 20 seconds; the text says what it asks |

The title is the focus (or the project folder), the text one line of at most 140 characters with secrets redacted. The same text goes out once in 5 minutes, and at most 5 from each sender. The master's tool result says whether it went out and which way; a failure stops nothing.

`Ctrl-] b` sends a test, says which way they go, and turns them off or on (`notify = false` in `ui.toml`); `MASTER_AGENT_NO_NOTIFY=1` turns them off for one run. A debug build (`cargo run`, `cargo test`) sends none.

Each one goes one way, never two:

| The window is in | Sent through | Listed as |
| --- | --- | --- |
| iTerm2, Ghostty, WezTerm, kitty | the terminal's own notification sequence | the terminal |
| any other terminal, tmux, screen or Zellij; or no window is attached, or it does not answer | `osascript` | Script Editor (a click opens that app) |

If a test does not show:
- iTerm2: Settings > Profiles > Terminal: "Notification Center alerts" must be on, and "Send escape sequence-generated alerts" in its Filter Alerts.
- Terminals often show none while their window is in front.
- Allow the terminal (or Script Editor) in System Settings > Notifications, and check that no Focus mode is on.

"sent" means that the terminal or macOS was given it; neither says whether it was shown.

## Updating

Release builds update themselves: 20 seconds after the window starts, and every 6 hours, the window looks for a newer release on GitHub, checks it (the [maintainer's signature](SECURITY.md#release-signing), sha256, archive, CPU, code signature, `--version`) and puts it next to the old one. Nothing running is touched: a chip `↻ v0.2.0` in the status bar says it is ready, and `Ctrl-] R` applies it (the master and every worker come back). `Ctrl-] u` opens the update panel; `master-agent update` checks by hand, `master-agent update --rollback` goes back one version. Turn it off with `MASTER_AGENT_NO_UPDATE=1`, `--no-auto-update`, or `master-agent update auto off`. A binary you built yourself, or installed by Homebrew, never replaces itself (it tells you the command). See [docs/update](docs/update/README.md).

The first release with the updater has to be installed by hand once (0.1.0 cannot update itself).

## FAQ

<details>
<summary><b>Does it change my Claude config?</b></summary>

No. It writes nothing to `~/.claude`. Its own files: `~/.config/master-agent/` (saved commands, layout), the socket directory, and the project notes in `<project>/.claude/session-bridge-notes`.

</details>

<details>
<summary><b>Which account do workers use?</b></summary>

The one of the master's `claude` (`CLAUDE_CONFIG_DIR`), also when it is set only by an alias, unless you ask for [another saved one for a worker](#a-worker-on-another-account). When the master moves to another account (`Ctrl-] a`, `/login`, another saved command), the window asks whether to resume the sessions there or to start new workers from reference files: see [Another account](#another-account).

</details>

### Do workers ask before they act?

Mostly no. A worker starts in Claude Code's `bypassPermissions` mode, so it runs commands and edits files without asking. What still waits for you: the folder trust dialog, a worker's multiple-choice question, the [few actions Claude Code never auto-approves](https://code.claude.com/docs/en/permission-modes#actions-no-mode-auto-approves), and anything matching an `ask` rule in your Claude settings (`deny` rules block as usual). To be asked before a command, such as a deploy, add an `ask` rule for it. The master runs in the mode of your own start command.

<details>
<summary><b>Can the master edit my files?</b></summary>

By default yes: it is a normal Claude Code session. `master-agent --guard-master` (or `MASTER_AGENT_GUARD_MASTER=1`) denies the edit tools and Bash writes outside temp dirs and git writes, so it can only delegate.

</details>

<details>
<summary><b>Does it send data anywhere?</b></summary>

The update check, and what you pair. If you pair the phone app, the [hub](docs/hub/README.md) uses a [relay](relay/README.md): to send a note sealed with your phone's key when something waits for you (notifications on), and to pass on the sealed connection when the phone is away from your network (remote access, which a new pairing code turns on; `a` on the QR panel turns it off). The update check asks `api.github.com` for the latest release (GitHub sees your IP and `User-Agent: master-agent/<version>`; nothing else is sent) and downloads it from `github.com` when there is one. [Turn it off](#updating) if you do not want that. A build you compiled yourself never does it. The `claude` sessions it hosts talk to Anthropic as they always do.

</details>

<details>
<summary><b>Does it work with Codex CLI, Gemini CLI, OpenCode, Aider?</b></summary>

Codex CLI as a worker: yes, since v0.14.0 (`worker_start` with `agent: "codex"`). Codex CLI as the master: v1, `master-agent -- codex ...` (no resume after a window restart and no guard; see [docs/codex-master.md](docs/codex-master.md)). Gemini CLI, OpenCode and Aider: not yet; see the [roadmap](docs/ROADMAP.md).

</details>

<details>
<summary><b>Linux / Windows?</b></summary>

Not yet; see the [roadmap](docs/ROADMAP.md).

</details>

<details>
<summary><b>A pane shows a trust or permission dialog.</b></summary>

Answer it in the pane or from your phone. On the dashboard the worker is under **Needs you**: open its card.

</details>

## Documentation

| Page | About |
| --- | --- |
| [Dashboard](docs/dashboard/README.md) · [Grid](docs/grid/README.md) · [Home screen](docs/home/README.md) | the window, its layouts, keys and mouse |
| [Restart](docs/restart/README.md) · [Update](docs/update/README.md) | how sessions come back, how releases are checked |
| [Worker rules](docs/worker-rules.md) | workers.toml: pick a worker's account, model, args and agent by task type, time, date or folder |
| [Hub](docs/hub/README.md) · [Phone app](mobile/README.md) | one pairing for every window, its [protocol](docs/hub/protocol.md), the iPhone, iPad and Android app |
| [Relay](relay/README.md) · [Security](SECURITY.md) | what passes outside your network, release signing |
| [MCP tools](docs/p6/tools.md) · [Master's instructions](instructions.md) | what the master and the workers can call, and what the master is told |
| [Roadmap](docs/ROADMAP.md) · [Changelog](CHANGELOG.md) | Linux, Windows and other agents; what changed |

## Contributing

Issues and pull requests are welcome: start with [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems as described in [SECURITY.md](SECURITY.md).

Looking for the earlier Claude Code *skill* version? It is at [trmquang93/master-agent](https://github.com/trmquang93/master-agent) and is no longer maintained.

---

<div align="center">
<sub><a href="LICENSE">MIT</a> · Master Agent is an independent project, not affiliated with or endorsed by Anthropic. "Claude" and "Claude Code" are trademarks of Anthropic.</sub>
</div>
