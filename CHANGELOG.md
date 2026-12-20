# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- Remote web page, the chat: pictures. When a worker or the master looks at an image (a Read of a PNG, JPEG, WebP or GIF, a screenshot a tool returns, a picture in a message) the phone shows it inline instead of "[image]", and a tap opens it in an overlay (Escape or a tap closes it). The Mac makes the picture: it checks the first bytes (never the name or the claimed type; SVG and HEIC are refused), refuses a file over 8 MB or 40 million pixels before decoding, shrinks to at most 1024 px on the long side and encodes a small JPEG of at most 150,000 bytes (EXIF is gone, a GIF is its first frame), at most 640,000 bytes of pictures per feed answer, the newest first. A path in a tool result's text is read too, but only a file under the user's home folder (inside the worker's own folder anywhere, elsewhere only where no part of the path starts with a dot and it is not under Library), reached with no link on the way and opened without following one. Only a phone that may control gets pictures; a view-only phone keeps the note "[image]", because redaction reads text and cannot read pixels, and a screenshot can show what no text ever held. New optional feed fields `pic` (on a note) and `pics` (on a result); an older page ignores them and shows the note. The picture is built with `createElement` and a `data:` source, and the page's CSP is unchanged.
- Remote web page, the chat: a TodoWrite plan is a checklist card (done struck through with a green tick, the item in progress bold with a dot, the rest hollow; the last plan of the chat only, earlier ones stay one line); an AskUserQuestion is a read-only card with the question, its options and, once given, the answer only (it is answered in the dialog, never from the card); an API error is a red notice with its retry count; a turn that took 10 s or more ends with "Worked for 2m 14s"; an Agent call says its kind ("reviewer: Check the diff"). Everything is redacted like the rest of the feed. New optional feed fields `todos` and `ask` on tool items and `err` on notes; an older page ignores them.
- Remote web page, the chat: an edit shows what it changed. A call of Edit, MultiEdit or Write is followed by a card with the path, `+added −removed`, and the rows: green added and red removed lines on a gutter of real line numbers (taken from the hunks Claude Code saves with the result; a call whose result has none shows its own old and new text, without numbers), a `⋯` between regions, long lines scroll sideways inside the card, and after 14 rows the rest folds under "N more lines" (at most 200 rows, 20,000 characters and 240 characters a row; a cut says so). The whole patch is redacted before it is split into rows, so a secret cannot hide on a row boundary; a failed edit shows no card; the characters of a diff count in the feed's tail budget. New optional feed field `diff` on tool and result items; an older page ignores it.
- Remote web page, the chat: a tool call is one line with a drawn icon, a verb in the tense of its state and what it acted on (`Ran npm test`, `Read main.rs`, `Searched fn main`, `Tried to read x` when it failed, `Running …` while it runs), with the `cd dir &&` and `NAME=value` set-up of a command left out of the line (the whole input is inside when opened). Calls in a row fold into one run with a sentence: `Ran 3 commands and Read 2 files` (`1 failed` beside it when one did); tap to open the run, then a call. The feed's tool items carry two new fields, `cat` and `target`, that an older page ignores. The categories and wording follow Orca's tool lines (MIT, see `THIRD_PARTY_NOTICES`); the icons are drawn for the page.

### Fixed
- Remote web page, the chat: an answer that arrives twice (two asks with the same offset in flight together) no longer shows its items twice.
- Remote web page, the chat: what the harness wrote into a worker's transcript is no longer shown as if you had typed it. Task notifications, system reminders, the compaction summary, meta lines, the caveat and output of local commands, and the harness's own "No response requested." rows are left out; a slash command shows as one small note (`/compact`), a compaction as `Conversation compacted`, and a message another session sent to the worker (the master, for example) is labelled `from <name>` instead of `you`. A custom tag you typed yourself still shows. The tag list follows Orca's (MIT, see `THIRD_PARTY_NOTICES`). Redaction and the cuts are unchanged.

### Changed
- Remote web page: the look follows Orca's mobile client (MIT; values and the notice are in `THIRD_PARTY_NOTICES`). Neutral light and dark surfaces, a system UI font with mono kept for code, keys and the terminal, workers as rows with a letter tile and a state ring under a strip of three counts, a connection pill, a bottom bar with drawn icons and a tint-only selected tab, the chat with your words in a bubble, one rounded message box with **+**, text and send inside it, the dialog as an approval card, settings as grouped rows, revoke as a bottom sheet that the dimmed area or Esc closes without revoking, pairing screens with a tile and the three steps. All sizes are in `rem`, so the reader's text size reaches the whole page, and names and titles wrap instead of being cut; on a wide window the page is one centred column. The textarea placeholder is the one word *Message* (the worker's name is its accessible name), so a long name is never cut there. No behaviour of pairing, view only, the sealed channel, pictures, markdown tables or scrolling changed.

### Added
- Remote web page: pictures. The message box has a **+** (picker, camera roll on iOS Safari, paste and drop on desktop) for up to 4 pictures of at most 5 MB each (8 MB together). The page shrinks a photo to 2048 px and re-encodes it (EXIF gone); the Mac checks each file by its first bytes (PNG, JPEG, WebP, GIF; HEIC is refused with what to do), saves it under a private folder (0700, files 0600, a name it made) and puts the absolute paths in the message that goes through the guarded send. Control phones only, inside the sealed channel; a message the guard refuses leaves no file; saved pictures are removed after 24 hours and when remote stops.
- Remote web page: claude's words in the chat are rendered as markdown, GitHub tables included (alignment, wrapping cells, a sideways scroll inside the box on a narrow phone), code blocks, lists, quotes and http(s) links. A small parser builds DOM nodes; nothing from the transcript is parsed as HTML.
- Remote web page: the chat scrolls like a chat app: it opens on the newest line, a send always goes to the end and follows the answer, a reader who scrolled up is not pulled down (a **↓ Latest** button shows), and the page fits the visible area so the iOS keyboard does not cover the message box.
- Remote control from a phone's browser, on the same Wi-Fi, nothing to install on the phone or the Mac (the page and its terminal emulator are in the binary). Off until started: `Ctrl-] m` (then `s` or `v`) or `--remote-web`. It listens on the Mac's LAN address only; the pairing QR (one use, 2 minutes) is shown only in the panel; everything is sealed with a key only the QR carries; paired phones are listed with per-phone revoke and view-only or control; the status bar shows `◉ phone` while on. The phone page shows each worker's conversation from its transcript (redacted), answers permission and trust dialogs with buttons, and sends through the same guarded send the master uses. See docs/remote.

## [0.5.4] - 2026-12-19

### Changed
- The dashboard quick look is 70% of the window body in width and height (at least 80x24, never more than the body) instead of 4/5 capped at 102x38, so it grows with a big window; a window smaller than 80x24 gets the whole body.

## [0.5.3] - 2026-12-19

### Fixed
- Dashboard in a window under 100 columns: the board has the whole window and the master pane is hidden (a hint on the first row says `master hidden: prefix 1`; the status bar keeps the master's tab and state), `prefix 1` shows the master full width and `prefix Tab` brings the board back; from 100 columns the tabs and the split are as before.

## [0.5.2] - 2026-12-19

### Added
- Standalone: `Ctrl-] R`, then `y` no longer ends the panes. The window hands its pty master fds, child processes and pane state (screens, scrollback, unsent text, running turns) to a freshly started daemon and becomes its client (attach mode), so claude processes and their tool subprocesses keep their pids and keep working; every later restart is the window-only restart. If the handoff cannot be done (timeout, refusal, a daemon already running there) nothing is lost silently: it falls back to restarting everything and the banner says why (`panes not kept: ...`). `e` in the box is the old restart everything; `w` still waits for idle first. After `y` closing the terminal leaves the panes running (`master-agent attach` returns); a pane that ends after the handoff has its exit status read from the process table (unknown after a kill of the old window, shown as Needs you, not Done). Hooks and MCP calls that arrive during the ~100 ms gap wait or are sent again. Limits: the tool layer's in-memory state (events already told, the user-quote ledger) restarts empty; one handed-over daemon per `MASTER_AGENT_DIR`. See docs/restart.
- Attach mode: `Ctrl-] R`, then `y` restarts only the window. The new binary runs in the same terminal and attaches to the daemon that is still running: its panes, their claude processes and tool subprocesses, running turns, screens, scrollback and unsent text are untouched (nothing is cut, nothing is "continued"), and the window comes back with the same focus, fullscreen, column and divider. `e` in the same box restarts everything (the daemon too, every session resumes with `--resume`: the old restart) for when the daemon's own code has to change; the ctl action `layout restart` still means everything and the new `layout restart_window` is the window-only one. Standalone (plain `master-agent`): see the next entry. See docs/restart.
- A PR or MR a worker opens is recorded on the worker and told to the master. The worker's own `gh pr create|ready|edit|merge` or `glab mr create|update|merge|note` (in a Bash command or a REPL script, chained, wrapped in `sh -c`, after a `cd`) is read from its PostToolUse hook; only a PR that the command's own output names counts (a `…/pull/N` or `…/-/merge_requests/N` URL of any host, `pull request #N`, `merge request !N`). The number goes into the worker's `prs` in its focus, and `branch` and `worktree` of where the command ran are filled when they are empty (one set by hand stays), so the PR lane tells MERGED, CI_RED, CONFLICT, DIRTY and ROUTE for a worker that started in the main checkout and made its own worktree. The worker's RESULT starts with `PR #N <url> (draft|ready)` (`MR !N` for GitLab), inside the same 300-character limit. `master_status` prints a `WORKER` line with `prs=` for workers that have PRs on record.
- `focus` action `own` takes `pr` and `docs_pr` (PR or MR numbers: `12`, `#12`, `!12`), for a PR the hook missed.
- A window that attaches to a daemon of another version says so on the status bar (`daemon is 0.5.0, window is 0.5.1: restart everything to update the daemon`) and keeps working: the protocol is the same. The hello now carries the window's version; a protocol mismatch names both versions.
- The links a pane shows now reach the terminal you run master-agent in, as OSC 8 hyperlinks, so its own Cmd/Option-click (iTerm, kitty, WezTerm, Ghostty) opens them inside panes, the master pane and the quick look just as in a bare terminal. Before, the window dropped the target, so a link claude printed (the folder name and `PR #n` in its status line, its login URL) did nothing when you Option-clicked it. Every link cell is sent with the link's id and target (control characters removed, at most 2048 bytes, ST-terminated), a link wrapped over rows stays one link, and nothing about the layout changes. Inside tmux (3.4+) the links reach your terminal only if tmux is told it can take them: `set -as terminal-features ',xterm-256color:hyperlinks'` (match your TERM) in tmux.conf; tmux keeps the links either way. The window's own click-to-open of http(s) links is unchanged. `MASTER_AGENT_PROFILE=no-osc8` turns it off (it is also off in Terminal.app, which has no OSC 8).

### Changed
- Rules in the project notes come only from the user's words, never from a conversation summary (a summary once listed a permission the user never gave, and the master obeyed it for hours). Every master session now starts with `RULES_SOURCE` (a permission counts only from the RULE lines or the user's own message in this session; notes decisions and facts are information; a limit seen only in the summary is ignored and the user is asked once; the tools' limits and CLAUDE.md always apply), then the rules of that master whole, as written, with their dates, also after a compaction or a resume (before, only startup and `/clear` got a message and no rule was shown). `master_start` prints the same `RULE` lines. A rule is a `rule:` entry the master recorded, or a hand-written one (a `- rule: ...` line anywhere, or any line under a heading that names rules); rules are per master: a `rule:` entry of another focus that still exists stays in the file but is not listed to this master; hand-written rules, and entries of a focus that is gone (pruned, replaced, brought back from the archive), are listed to every master.
- `memory add` of a `rule` needs `user_quote`: the user's own words, copied from a prompt they typed to the master in this window (plus an optional `meaning`); the quote is what is recorded. Without it, or with words that only the conversation summary has, the add is refused. The master pane's prompt record no longer keeps the blocks that are not the user's typing (`<cross-session-message>`, `<side-sessions-event>`, `<ci-monitor-event>`, `<task-notification>`, `<pasted_content>`; an unclosed block drops the rest), so such text can neither become a rule nor serve as any other `user_quote`. `memory edit` that makes a rule line (a new one, or an old one changed) needs the same `user_quote`, and the new line must contain it. The prompt record is the daemon's, kept while it runs (a restart forgets it, so a quote needs a fresh prompt).
- `worker_start` (and a resume with a brief) puts the master's rules after the brief itself, as `RULE` lines, so a worker never has to infer them; a worker has no `memory` tool and a message of a session is never a rule.
- Rotation of `notes.md` no longer moves a `rule:` entry to `archive/`; rules that were archived before come back into the notes once (dates kept, no duplicates, the archive files untouched; `state/rules-migrated` marks it done).
- `memory`: `notes.md` has a size budget of 12,000 characters. Over it, `add` refuses (`TOO_LONG`) until the notes are rewritten shorter with `edit` (lock, rewrite, unlock); a rule the user just gave is always taken (the reply says `NOTES_LONG`), so the next add is the one that waits. Unlock measures again (`STILL_LONG` keeps adds refused) and refuses a rewrite that removed or changed a rule (`RULE_CHANGED`: `edit` puts the file back) unless `agreed` carries the user's words.
### Changed
- Attach mode: after an update, `master_status`'s `UPDATE` line, the status bar's "Updated to ..." line and `master-agent update` (when a daemon runs) say that `Ctrl-] R` restarts the window only and that the daemon's own code needs `Ctrl-] R` then `e` (restart everything). The standalone text is unchanged.
- `master-agent hook` and the MCP server wait up to 1.2 s for a socket that is not there yet (nothing is sent before it connects, so nothing is delivered twice) instead of dropping the event or failing at once; the hook still ends within its 2 s.

### Fixed
- Dashboard: the board is no longer drawn beside the home screen; it shows once a claude runs in the master pane and goes again when that claude exits and the home screen returns.
- claude in a pane printed no links at all (the folder name and `PR #n` of its status line, its login URL) unless something told it the terminal has links: the variables that say so (`TERM_PROGRAM`, `LC_TERMINAL`, ...) are not passed to a pane. When the window passes links on to your terminal (see Added), the panes of the master, workers and the daemon now get `FORCE_HYPERLINK=1` (a value you set yourself is kept; none in Terminal.app or with `MASTER_AGENT_PROFILE=no-osc8`).
- The first message of a new master session names the full tool (`mcp__master__master_start`, and `tools.mcp__master__master_start` from a REPL script) and says once that every master tool is `mcp__master__<name>`, so a claude that reaches its tools from a script no longer fails on `tools.master_start`; the instructions say the same.
- A click (a Shift-click when the program in the pane reads the mouse) on a `file:` link opens it in the file manager when it points at a folder of this machine, such as the folder name in claude's status line (`file:///path`, no host, as claude 2.1.353 prints it): `open <folder>` on macOS, `xdg-open` elsewhere. The path is percent-decoded and must be absolute with no `..`; a link to a file, a script, a symlink to a file, an application or other bundle (`Foo.app`, `.pkg`, `.prefPane`, ...), a folder on another machine, or a missing path is refused, and the status bar says why (`not opened file:///etc/hosts: it is a file, not a folder`). Web links open as before; `javascript:`, `data:` and the rest stay refused.

## [0.5.1] - 2026-12-19

### Fixed
- claude 2.1.353's folder-trust dialog ("Trust this folder?") is recognised whichever option the cursor is on: it was only seen while the cursor was on "No, exit", so a worker that had been moved down to "Yes, I trust this folder" read as idle while the dialog was still on screen.
- The home screen no longer redraws twice a second while nothing changes: the window read that steady writing as a pane repainting and kept calling it idle after its claude had exited, so "no claude" never showed.

## [0.5.0] - 2026-12-19

### Added
- A worker the master closes keeps a card in the dashboard's Done column. `worker_stop` now needs a `summary` (1-3 sentences: what the worker did and the result; `keep=true`, which only disowns a running pane, needs none): a stop without it is refused and says so, and the pane is left alone. The summary is kept with the worker's name, end time and how it ended in `focus/<id>/done.json` of the notes (so a window restart, a detach and a second window see the same; the newest 10 are kept, one per name), and the card shows its first line. A `job` worker's stop records its report as the summary. A click, Enter or Space on a Done card that has a summary opens an info box like an open item's: the whole summary, when and how it ended, `[ full ]` when a pane of that name still exists (`f`), `[ x ]`, Esc, any key or a click outside to close. Done still shows the 10 that ended last, panes that ended by themselves and stopped workers together. See docs/dashboard.

### Changed
- Dashboard: the board is always there, also with no worker, open item or ended worker, so it can be used at once (the grid still shows the master alone until a worker starts; `prefix c` hides the column).
- Dashboard: a click, Enter or Space on a worker's card (every lane) opens a quick look instead of the fullscreen: the session as a small live pane over the board. It has the keyboard (Esc too) and the mouse like any pane; the session is resized to it while it is open and back when it is dismissed. `[ full ]` makes it fullscreen, `[ x ]`, `prefix x` or a click outside dismiss it. `prefix z` on a card still goes fullscreen at once; item cards are unchanged.
- The master's instructions and the `worker_stop` tool say to pass a `summary` when it stops a worker.

### Fixed
- A worker that ended with status 0 (or was stopped on purpose) is a check mark and `(done)` in the status bar, the pane headers and the narrow tab bar, as on its card; it was a red cross and `(dead)` there. A crash stays a cross and `(dead)`.
- The status bar never draws half a session name (`✗bad(dea`) next to the key hint: sessions that do not fit whole are left out, so a gap stays before it.
- Links in a pane can be opened: a click on an OSC 8 link claude prints (its login URL, a PR URL) or on a plain `http(s)://` URL opens it in the browser (`open`, or `xdg-open`), also when the URL is wrapped over rows; when the program has the mouse (claude does) use Shift-click. The status bar says what was opened, since the text of a link can differ from its target. Only http and https open. Before, vt100 dropped the OSC 8 target (nothing else was ever written to the outer terminal for it) and a click on a URL only copied one character.

## [0.4.0] - 2026-12-18

### Added
- `master_status` keeps the report of the last restart as a `RESTORE` line (what came back, what did not) until the next restart, and has an `UPDATE` line while an update waits for the user's restart. The master's instructions say to tell the user about an update once and never to update or restart the window itself.
- `master-agent --restore [manifest]` brings every session back from the manifest a failed exec left, however old it is. See docs/restart.

### Changed
- The dashboard replaces the rail: the second arrangement is a board with five columns (Open items, Working, Needs you, Idle, Done) instead of one large pane with a card list. A card shows the worker's state, its last output line (or the dialog it asks) and the time since its last output; a click or Enter opens the worker fullscreen, `[ back ]` returns to the board. Done lists the 10 workers that ended last. Switch with `prefix l` or the `[ grid ]` / `[ dash ]` chip. A saved `arrange = "rail"` in `ui.toml` is read as the dashboard.
- `worker_view` takes `grid` or `dashboard`; `rail` is still accepted and means `dashboard` (it is no longer in the tool schema).

## [0.3.0] - 2026-12-18

### Added
- Resume the last work after a crash, a power loss, a SIGKILL or a clean quit: while a window runs it keeps one private state file per master folder up to date (same format as the restart manifest: the master's session and saved start command, each worker's name, folder, session, account, claims and whether its turn was cut; no terminal text and nothing typed; written whole, fsynced, 0600; a one-off command is never kept). The next home screen in that folder, when no window has the work and it is at most 14 days old, shows "Resume the last work · saved 2 h ago" as its first row (never automatic): it runs the saved command with `--resume`, resumes every worker that was alive, at a dialog or dead (not stopped) under its own session id and continues each cut turn once. See docs/restart.
- A new master session starts by calling `master_start`: when the master's `claude` starts (also one chosen on the home screen, whatever the saved command), and again after `/clear`, the window's SessionStart hook (added to that one claude with `--settings`, nothing is written to `~/.claude`) gives it a first message (SESSION, claude's `initialUserMessage`) that tells it to call `master_start` first; a claude that starts no turn from it (2.1.352 does not) is typed the same words once when its input box is idle and empty. Resume and compact keep their context and get none.
- Clickable status bar: the tabs (in every layout), quit, restart, help and back respond to a click.

### Changed
- State dots are clean coloured glyphs on the bar's own background (no block), one shared mapping for the status bar, pane headers and cards. A working session spins and one that asks you blinks; contrast is at least 3:1 on light and dark bars. `NO_COLOR=1` turns the colour off and `MASTER_AGENT_REDUCE_MOTION=1` the motion.
- Pop-ups have their own look: a reverse-video box with a rounded border and a bold title, cleared first.
- Quiet events: the notes the master wrote itself are no event, and MEMORY, USER_MSG and a duplicate STOPPED or NEEDS_USER no longer start a turn (they ride with the next event or the master's next turn).

### Fixed
- A deliberate Quit reaches a slow window: the quit frame is the last frame of the attach stream and the daemon waits for it to be written before it exits.
- Attaching in the middle of an escape sequence or a UTF-8 character no longer garbles the screen: the attach snapshot carries the unfinished end of the pane's output.
- The restart box reads the pane state of the moment it opens.
- The window's terminal no longer goes cooked while the window runs (what was typed was echoed under the input box and the prefix key did nothing): a panic on any thread other than the window's own used to run ratatui's panic hook, which switched raw mode off and left the alternate screen while the window went on. Only a panic of the window's own thread gives the terminal back now; a panic elsewhere is shown as a banner and written to `ui.log` (next to the control socket).
- Self-healing terminal: at a focus-in, a resize, a SIGCONT and once a second the window checks that the outer terminal is still raw (icanon, echo, isig, iexten, icrnl, ixon off). When something turned it cooked, the window puts raw mode back, repaints, shows "terminal had left raw mode (...): restored" and writes a line to `ui.log`.

## [0.2.0] - 2026-12-18

### Added
- Auto update from GitHub Releases, on by default: 20 seconds after the window starts, and every 6 hours, a release build looks for a newer release, downloads it, verifies it and puts it next to the old file by rename; the running window, its panes and its workers are not touched. A status-bar chip (`↻ v0.2.0` installed, `↑ v0.2.0` on offer) says when it is ready, and `Ctrl-] R` applies it. Checks before anything is replaced: sha256 (against the `.sha256` file and GitHub's digest), size, archive layout, Mach-O type, code signature and `--version`; any failure puts the previous binary back. A binary you built yourself or installed by Homebrew never replaces itself (it tells you the command). See [docs/update](docs/update/README.md).
- `master-agent update [--check | --rollback | auto on|off]` and the `Ctrl-] u` panel (restart now, check now, auto-update on/off, dismiss, copy the manual command). Turn updating off with `master-agent update auto off`, `MASTER_AGENT_NO_UPDATE=1` or `--no-auto-update`. The update check is a network call (GitHub API only, no identifier sent).
- The release workflow builds arm64 and x86_64 archives with a `.sha256` beside each, signs them ad hoc and checks the tag against the crate version. 0.1.0 cannot update itself: install 0.2.0 by hand once.

### Changed
- A restart (`prefix R`, or after an update) brings every session back: the master and each worker in the old pane order under its own session id, a cut turn continued once, focus, zoom, column and divider by name, wait-for-idle (`w`), one report; unsent drafts are warned about and never kept. See docs/restart.
- `master_start` lists only the focuses of the master's own folder: a new focus records its folder; an older one belongs where its master sessions ran, else to the folder holding the notes.

## [0.1.0]

First public release.

### Added
- One window with a master `claude` session and worker sessions in live panes; works in any terminal.
- Worker layouts: a grid of panes with a card strip for the overflow, or a rail (one large pane plus a card list); switch with `prefix l` or the status-bar chip; fullscreen with `prefix z`; dividers you can drag; a tab bar under 100 columns.
- MCP tools for the master (`master_start`, `master_status`, `worker_start`, `worker_send`, `worker_read`, `worker_stop`, `worker_view`, `memory`, `items`, `focus`, `events`, `notify_user`) and for workers (`report`, `ask_master`).
- Daemon with detach and re-attach (`prefix d`, `master-agent attach`); quit and in-place restart (`prefix q`, `prefix R`) that resume the master and its workers.
- Home screen with saved start commands, including accounts via `CLAUDE_CONFIG_DIR`; workers run under the master's account.
- Copy mode, clean transcript view, OSC 52 clipboard.
- Redaction of secrets in everything a worker's output sends to the master; `user_quote` gate on actions that need the user's own words; opt-in `--guard-master`.
- `master-agent doctor` to explain a master without tools.

### Known limits
- macOS only; Claude Code only. See [docs/ROADMAP.md](docs/ROADMAP.md).

[0.5.4]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.5.4
[0.5.3]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.5.3
[0.5.2]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.5.2
[0.5.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.5.1
[0.5.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.5.0
[0.4.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.4.0
[0.3.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.3.0
[0.2.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.2.0
[0.1.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.1.0
