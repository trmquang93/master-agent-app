# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.22.0] - 2027-01-02

### Added
- Open items no longer pile up unnoticed. `items add` takes an optional `worker`; `worker_stop` then lists the open items linked to that worker (that field, or the worker's name in the text) as `ITEM_LINKED` lines, for the master to close or keep; a `job` worker that closes by itself sends the same lines with its `WORKER_STOPPED` event. `master_status` adds one `ITEMS_STALE` line, naming ids, when items with no due date are older than 3 days or more than 30 are open. Needs a window restart.

## [0.21.1] - 2027-01-02

### Fixed
- A cloud worker (`worker_start` with `cloud`) could never be started while the matching `workers.toml` rule set an `account` or `args`. Those are now left out for a cloud worker (it runs on the master's account) and the reply says so; passed in the call itself they are still refused. The rule's `model` now reaches the cloud session (it was dropped), the worker's status and pane tag name the rule, and resuming a cloud worker with another `account` is refused instead of ignored. Needs a window restart.
- Linux: text copied from the window was lost when the terminal closed (`xclip`, `xsel` and `wl-copy` now run in their own process group), and `wl-copy` is told the text is UTF-8. (#101)
- Linux: a restart after an update failed to start the new binary (`/proc/self/exe` reads `… (deleted)` once the file is replaced), so did the other places that run the program again.
- Linux: after a large paste the window could stop taking keys (the keyboard is now read with `poll(2)`).
- Two sessions that ended within a second of each other could keep swapping places in the Done column.

## [0.21.0] - 2027-01-01

### Fixed
- Phone app: a full-screen picture ran under the notch or the Dynamic Island. Fitted, the picture, its buttons and the thumbnail strip now stay inside the safe area (zoomed, the picture still uses the whole screen, and each of its edges can be dragged out from under the cutout). The markdown file viewer keeps its buttons and text clear of insets at the sides. Needs a new app build.

### Added
- `form_request`: the user fills a whole form of a Safari page at once. The hub reads the visible fields (label, type, options, current value; fields in a frame show that frame's origin), asks in one form on the Mac and the paired phone, and types the answers into the page. The values never reach the agent, results, logs or events; captcha and terms/consent boxes are never offered or ticked, and nothing is submitted while they wait. Submit or a button only when the request says so. Needs a hub and window restart, and a new phone app build to answer on the phone (an older app ignores the request; the Mac dialog works).
- Phone app: Remote Access offers a yearly plan (US$9.99 a year) beside the monthly one: in the same App Store subscription group on iPhone and iPad, and in Google Play on Android (Play Billing). The subscription sheet lists both plans with their price per period and the chosen plan's renewal terms, the app buys either one, and the relay accepts a pass from either product, from the App Store or from Google Play (purchase tokens checked with the Play Developer API). Both plans start with a 7-day free trial for new subscribers. Needs a new app build and a relay deploy (`PLAY_SERVICE_ACCOUNT`).
- Phone app: shortcuts for a hardware keyboard on iPad and iPhone (holding ⌘ on an iPad lists them): ⌘Return sends (Shift+Return too, Return stays a new line), ⌘. stops the turn, Esc or ⌘[ closes a sheet or goes back, ⌥⌘↑/↓ and ⌘1-9 change master, ⌃1-9 opens a worker, ⌘\ and ⇧⌘\ show or hide the Workers column and the masters, ⌘J goes to the next question, ⌘, opens Settings, ⌘D dictates, ⌘O attaches, ⌘/ lists commands. On a question, 1-9 or the arrows choose and Return confirms; Return does nothing before a choice is made, and Esc never answers. Needs a new app build.
- Phone app: coarse Firebase Analytics (app open, pairing, screen view, feature used, paywall view/start/result) through a fixed Rust whitelist and native sanitizer: no advertising id, no IDFV, no ad personalisation, no tracking. Debug builds send nothing unless allowed; Firebase config files are copied at build time from outside the repo and are not committed. See `mobile/store/analytics-privacy.md` and `mobile/PRIVACY.md`. Needs a new app build with the config.
- Phone app: the dictation model base URL is no longer a constant in source: build scripts read `MA_STT_BASE`, else `~/.config/master-agent/hub/stt.url`, and a build without it hides dictation. Changing a model pack now unpacks the new one instead of keeping the stale copy. Needs a new app build with the URL.

## [0.20.1] - 2027-01-01

### Fixed
- Phone app: a dialog no hook announces, like Claude Code 2.1.358's "Plugin recommendation" (it opens after a turn stops and no hook fires for it), was dumped on the card as the terminal's text with Up/Down/Enter/Esc, and Up/Down showed no change because the highlight marker was stripped from the text that was sent. Such a dialog is now read off the screen into a title, the box's text and its numbered choices as buttons, each answering the choice it names. Any dialog whose choices cannot be read out keeps the screen's `❯` marker in `body`, so Up/Down visibly move the highlight and Enter answers (the card's id stays the same while it moves). MCP elicitations are known from the new `Elicitation`/`ElicitationResult` hooks (the server's message is the title; the field rows plus Accept/Decline are buttons; field values are typed on the Mac), and Codex's `request_user_input` takes its wording and option descriptions from its `PreToolUse` hook. Needs a new app build and a window restart (new hook entries in the panes' settings).

## [0.20.0] - 2027-01-01

### Added
- Worker rules: `workers.toml` (next to `commands.toml`, or `$MASTER_AGENT_CONFIG`'s folder / `$XDG_CONFIG_HOME/master-agent/`) lets the user decide a worker's account, model, args and agent. `[types]` names task types with descriptions; each `[[rule]]` matches on `when` (type, days, hours including windows across midnight, skip_dates, folder) and sets `use` (account, model, args, agent); first match wins. `worker_start` takes an optional `type` (required when any rule uses types); the master labels the type only, and an account/model/args/agent that differs from the rule is refused unless the user's own words allow it. A rule's account counts as the user's consent for it; the reply, `master_status` and the pane tag name the rule; a resume keeps what it started with; a bad file is a clear error. New `worker_rules` tool shows the rules or sets the file (setting needs `user_quote`). See [docs/worker-rules.md](docs/worker-rules.md). Needs a window restart.

### Fixed
- A Codex master slept inside its turn (`clock.sleep` 60s) after `worker_start` or an event instead of ending the turn, so the next event waited until the sleep was over (about a minute late). Its manual now has a Codex-only ending-a-turn rule, and every event message, the `events` tool reply and `worker_start`'s reply tell it to end its turn and not wait with `sleep` or any timer; a Claude master's texts are unchanged. Needs a window restart.
- Opening a master in a folder that is not a git repository no longer refuses there: the window makes the project's notes folder (`.claude/session-bridge-notes`) and its `config.json` itself when a master opens, for Claude and Codex masters, so `master_start` and `worker_start` work in a new folder. The home folder and `/` still refuse, now in a pop-up the user sees in the window that says why (master-agent keeps a project's notes inside its folder) and what to do (open master-agent in a project folder, e.g. `mkdir ~/my-project && cd ~/my-project && master-agent`). Git repositories and worktrees are unchanged, and read-only paths (timers, `notes_existing`) create nothing. Needs a window restart.
- A window attaching to a daemon that was still opening its master pane got a reply without the master pane's id, so its keys did nothing (the home screen ignored Enter) until it was reopened: an attach now waits for the master pane before answering.

## [0.19.2] - 2026-12-31

### Fixed
- `secret_request` refused a one-time code or password inside an iframe WebKit hides behind a role (as on Apple's App Store Connect sign-in): the scripts that take the role off and put it back had a top-level `return`, which Safari's `doJavaScript` runs as nothing (it returns null), and the count it returns is a number the hub read as empty, so it never waited for WebKit to rebuild the accessibility tree and refused with "the address of the document that holds the field cannot be established". Both scripts now run as one expression and Safari's answer is read whatever its type; the frame is waited for before asking. Needs a hub restart.

### Changed
- The `secret_request` tool description says what to do when a page field cannot be reached or its document verified (the user enters the secret there themselves; `run_with_secret` for a command), instead of leaving the agent with a dead end. Needs a window restart.

## [0.19.1] - 2026-12-31

### Fixed
- A password or code asked for with `secret_request` could be filled into the Safari agent window of another session, which safari-mcp's own secret tool refused. The hub now refuses such a window before asking, and looks again before it types or presses. Needs a hub restart.
- A worker whose turn ended on an API error ("Server error mid-response" and the like) raised no event: claude runs its `StopFailure` hook then, not `Stop`, and the window did not listen for it. The master now gets a `STOPPED` that says so, the window shows a warning, and the pane is not busy. Nothing is typed into the worker. Needs a window restart.
- Prefix `R` then `y` in a plain window now keeps the panes running when another window of this Mac already has a daemon (it said "panes not kept: another daemon already runs here" and restarted everything). The second daemon keeps its own `daemon-<n>.json` and socket; the window says how to reattach (`MASTER_AGENT_DAEMON_SLOT=<n> master-agent attach`). Needs a window restart.
- After a restart, a cut turn of a worker that had background commands running is continued again: the "background command stopped" note claude adds on resume was taken for a new turn, so nothing was typed and nothing was reported. Needs a window restart.
- Phone app: a long command on the permission card jumped back to its top every second while Claude Code counted down inside the dialog ("will automatically block this request in …", "auto-continue in …"). It now stays where it was scrolled. Needs a new app build; the Mac side is unchanged.

## [0.19.0] - 2026-12-31

### Fixed
- A password or code asked for right after the hub started (or from a pane just opened) could be shown as asked by "a pane of" the window or by "a process in no known pane", and such a request was not counted or blocked for its pane: the hub now waits until the window has named the pane. Needs a hub restart.

### Added
- First run: with no worker yet, the dashboard's Workers column lists three sample prompts (`1`-`3` put one into the master's input box, unsent) and `t`, "Try it", which asks once and then has the master start two read-only-by-brief workers. The very first window (no `ui.toml`, commands file or saved work) of 120 columns or more starts on the dashboard without saving that as the layout (narrower ones keep the grid). Needs a window restart.

## [0.18.0] - 2026-12-31

### Added
- Codex CLI as the master: `master-agent -- codex ...` is recognised automatically, gets the window's `master-agent` Codex profile and `--no-daemon`, wakes by typing pending worker events into the idle pane when its input box is empty (a draft holds them; busy waits for the next Stop), gets the master manual and rules through `SessionStart.additionalContext`, and accepts a `user_quote` only from a prompt Codex's rollout attributes to a user-typed turn (`turn_trigger: "user"`). No resume after a restart and no guard in v1; see [docs/codex-master.md](docs/codex-master.md). Needs a window restart.
- master-agent's own MCP server now offers `secret_request` and `run_with_secret` to the master, to workers and to a claude or codex session that registered `master-agent mcp` by hand (outside a window only these two tools exist): ask the user for a password, token or code in a dialog on the Mac and the paired phone at the same time, right when a task needs it. Targets: a Safari page field of the page's own document (window, tab, selector or text, submit/click), the login Keychain (server, account), a file (mode 600, gitignored in a repository) or a shell command (`run_with_secret`, value in one environment variable, exit code only). The MCP server starts a hub when none runs; the value never reaches the MCP process, the model, a log or an event. The server instructions and tool descriptions tell the model to ask right then, not stop or ask in chat. A field inside an iframe or a shadow root (`frame`) and split one-time-code boxes (`boxes`) are filled too: the hub reads Safari's accessibility tree through a small native helper (`axfill.m`, compiled once with clang) and fills the field it lists, showing the holding document's real origin in the dialog (with a warning for another site) and checking it again before typing. Needs a window restart for the tools to appear, and a hub restart for frame filling.
- `worker_start` takes `args`: more flags for the worker's `claude` command (for example `["--effort", "medium"]`), kept when that worker is resumed. Flags the window manages or that would get around its gates are refused, as are Codex and cloud workers. Needs a window restart.

## [0.17.0] - 2026-12-31

### Added
- A hub that needs Accessibility for unlocking from the phone now asks macOS for it itself (the system's Accessibility prompt): when unlocking is turned on, when the hub starts with unlocking on, and when the phone asks to unlock while it is still missing, at most once per hub run. `hub status` and the phone's message say which setting to allow. Tests, debug builds and `hub demo` never prompt. Needs a hub restart.

### Changed
- `memory` rules: the master writes the rule line in its own words, and `user_quote` is consent only (checked by the gate, never written to `notes.md`). `memory add` of a rule needs `text` (its line) and `user_quote`; `memory edit` that makes or changes a rule line needs `user_quote`, and the `meaning` parameter is gone. Old `rule: <quote> (meaning: ...)` lines are still read as rules. Needs a window restart.

### Fixed
- The account box (`prefix a`) could show `Busy: .` and wait on `w` or `c` when a worker finished its turn between the box opening and Enter: Enter now checks the panes' current state, the busy question keeps the names it was asked about, and the switch goes on when they have ended meanwhile. Needs a window restart.
- The tests: a wait of the daemon tests no longer times out on a loaded machine (it now has the same 60 s as the window's waits). No change to the app.
- `master_status` showed a dead or gone worker of another focus with the `PANE_GONE` hint that suggests resuming or stopping it, though `worker_start` and `worker_stop` both refuse that worker; it now names the other focus and says its own master handles it. Needs a window restart.
- The reference file of a previous master conversation closed by an account switch now lists unanswered prompts (including turns that ended in an API or quota error), the scheduled prompts created by CronCreate that will not survive the switch, and no longer shows an error notice as its last finished answer; both lists stay bounded in size. Needs a window restart.
- The reference file of a worker closed by an account switch now records the git state of every worktree the worker claimed or its brief named (branch, merge or rebase in progress, status), not only its folder, and stays bounded in size. Needs a window restart.
- A worker started on another Claude account (`worker_start` with `account`) no longer gets stuck on claude's folder-trust question for a folder your own account already trusts: that exact folder is marked trusted in the other account's config before it starts. A folder your account does not trust still asks as before, and a missing, broken or symlinked config is left untouched. Needs a window restart.
- The reference file of a worker closed by an account switch now keeps the messages sent to it after its brief (`worker_send`), bounded and with secrets blanked. Needs a window restart.

## [0.16.1] - 2026-12-30

### Fixed
- The tests: the peers test of two windows' masters no longer times out on a slow CI runner — its fake `claude` started a second pane process for `auth status`, and two answered the same request. No change to the app.

## [0.16.0] - 2026-12-30

### Changed
- Phone app: Face ID or the fingerprint is asked only after you have done nothing in the app for 5 minutes (10 or 15 in **Settings** > **Security**; choosing a longer time takes the check), no longer for every session you open and every return to the app. Time in the background or with the app closed counts. **Unlock Mac** still asks every time. Needs an app update only.

### Fixed
- Phone app and hub page: a question of claude's question tool was shown as the raw terminal screen with only arrow keys. The question, every choice with its description, the other questions of the call and submit or cancel are now buttons; the app also takes a typed answer, up to 2000 characters (in a multiple choice, as many as the Mac's pane can show, which the app says before sending) and takes it out again. Needs a window restart on the Mac; an older app gets the buttons too (not the typed answer or going back to an earlier question).
- A saved command that signs in by a token or an API key was called "not logged in" (`worker_start` with `account`, the account box). It is now accepted, told apart by its config folder; the folder alone must hold the sign-in for a worker. Needs a window restart.
- Claude Code's grey hint or suggested prompt, with the cursor on its first letter, was taken for typed text. Needs a window restart.

### Added
- Phone app: while looking at a picture full screen, **Save** puts it in Photos on iPhone and iPad (asked only to add pictures) and in the gallery on Android, and says when it was saved, refused or could not be saved. Needs an app update only.
- Phone app: tap a file path in an answer (inline code such as `.local/reports/plan.md`, or a path written from the root) to open that file; markdown is rendered as the chat renders an answer, with a Share button to the system viewer. Keys, credentials, `.env` and the like stay on the Mac. Needs a window restart, a hub restart and an app update; with an older Mac the app says it needs an update.
- A worker can run on another Claude account than its master: ask for it by the name of a saved start command (`worker_start` with `account`, which needs your own words as `user_quote`: typed to the master, or saved as a rule, which counts until you take it back). It stays on that account when resumed and when the master switches accounts; the pane shows `@name`.
- The masters of different windows on one Mac see each other and send each other short messages (the `masters` tool; docs/masters.md). Needs a window restart.
- Phone app (iPhone, iPad): with a hardware keyboard, Shift+Return in the message box sends, as **Send** does; Return still makes a new line. Needs an app update only.
- Phone app: when Claude Code suggests the next prompt in its box, the chat shows it as a bubble marked **Double click to send**; a double tap sends exactly that text. Needs a window restart, a hub restart and an app update; with an older Mac there is no bubble.

## [0.15.1] - 2026-12-28

### Added
- Phone app: a picture opens full screen together with the other pictures of its turn: swipe left or right, or tap one in the strip of thumbnails at the bottom. The pictures you attached to a message are a set of their own. A swipe back from the edge now closes the picture and leaves the chat open. Needs an app update only.
- Phone app: **Rate Master Agent** in Settings, and the store's own rating prompt now and then; **Redeem code** for an offer code (iPhone, iPad). Needs an app update only.

### Changed
- Phone app: it uses the one relay it was built with. For a relay of your own, build the app from source with its address; the panel and `master-agent hub status` say so when a paired phone needs that. Needs a hub restart and an app update.
- A window accepts requests according to the pane the calling process runs in. Needs a window restart.

### Fixed
- The status bar now shows **a account** and **s side** with the other commands of the prefix key: a click, or `Ctrl-] a` / `Ctrl-] s`, opens the account list or moves the master pane to its next side. They were listed only in the help. Needs a window restart.
- A window could stop updating the phone and the browser after some very long lines of text. Needs a window restart.

## [0.15.0] - 2026-12-28

### Added
- Phone app: send videos and files (PDF, text and code, zip, audio and others) from the **+** button, up to 4 attachments a message. Claude gets them as files on the Mac and is given their paths. A video or file that the master or a worker shows or links appears as a card that plays or opens on the phone. At most 100 MB a file, 50 MB through Remote Access; over that the app says so. Needs a window restart, a hub restart and an app update; with an older Mac the app says it needs an update.
- Codex: a message from the phone, the browser or the master now goes through with text typed and not sent in its box. The window takes the text out, sends, and types it back (several lines, any language, long and wrapped). Codex sessions started before this update need a restart.
- Where typed text cannot be kept (a folded paste, an image or a mention, a menu or popup open, a text already stashed), the phone app and the browser say why and offer **Delete it and send**; nothing is deleted without that yes, and a box that changed since asks again. The master does the same with `discard_draft` and the user's words. Needs a window restart, a hub restart and an app update; an older app keeps the refusal.
- Phone app: a Home Screen widget (iOS 17 or later, Android) that shows whether your Mac is locked and offers **Unlock Mac** (opens the app: Face ID or fingerprint, as before) or **Lock Mac**. What it has not heard for 20 minutes it shows as unknown. Off until `master-agent hub unlock on`, which now also allows locking and saying whether the screen is locked. Needs a hub restart and an app update.

### Fixed
- Phone app: for an account with no 5-hour limit (Ultra) the usage ring and the master's card showed "–". They now show the weekly figure over all models, marked `wk` / `week`, and the Usage sheet says there is no 5-hour limit. Needs an app update only.
- Claude Code: a message from the phone over a slash command or an @ mention with its menu open could overwrite a text stashed with Ctrl+S, as the menu hides the note that tells of it. The window now looks under the menu first, and refuses where it cannot.
- A typed text that starts with blank lines is no longer taken for an empty box (the message was added to it and sent with it).

## [0.14.1] - 2026-12-27

### Changed
- The prompt for a secret says what is asked and why, on the Mac, iPhone and Android: a title such as "Type a password to run a command", then the asker's own words (which one, what it belongs to, what happens afterwards) in a marked box, then what the Mac will do. The request on `hub.sock` takes `belongs_to` and `after` beside `note`; safari-mcp has to send them. Needs a hub restart and an app update.

### Fixed
- Phone app: with text typed and not sent in the Mac's input box, only the first message went through; while claude worked on it every other one was refused. They now go into claude's queue one after the other and the text stays in the box, a slash command or a shell-mode (`!`) line included. A message can no longer be run as part of a shell-mode line, and keys typed at the Mac during a send wait for it. Needs a window restart.

## [0.14.0] - 2026-12-27

### Added
- Phone app: the account button by the master's model. It lists the saved commands with who each is signed in to (addresses masked), switches the master to one of them (with working panes it asks: wait, or cut them), and the window's resume question can be answered from the phone. Control devices only; needs a window restart and an app update. A question card on the phone now highlights the choice the Mac has selected (the resume question's is "No"), not always the first.
- Codex workers: `worker_start` with `agent: "codex"` runs the Codex CLI in a worker's pane, next to Claude ones. Done, questions and permission requests reach the master; they are answered from the window, the phone and the browser; a stop, a resume and a window restart keep the session. A worker shows `codex` and its permission mode (`read-only`, `ask`, `auto`, `full`). The default is `ask`; `codex_permissions` in `ui.toml` changes it, more than the default needs the user's words, and `/permissions` in the pane still works. The window writes only its own profile, `master-agent.config.toml` in Codex's folder, never `config.toml`. Needs a window restart.
- Resume on another account: when the master opens on another Claude account than the work ran on, the window asks once, for the master and every unfinished worker, **Resume on another account?**, naming the account (email masked) and about how many tokens are read again there. Only you can answer, in the window or from the phone or browser (no app update). **Yes** copies only those sessions' files to the new account's config folder (readable by you alone, never over a file) and resumes each as a new branch; the history is then shared with that account. **No** (the default), or a session that cannot be resumed, goes as before: reference files and new workers. Needs a window restart.

### Changed
- The hub runs only while a device is paired (app or browser, seen in the last 7 days). With none, nothing starts it: not `hub install` at login, a window or opening the panel. Asking for a pairing code starts it; if the code closes with nothing paired, or the last device is removed, it ends. **A request for a secret (`secret_request`) now needs a paired device**, also for the dialog on the Mac. Restart open windows after updating.
- macOS releases are signed with a Developer ID instead of ad hoc, so the Accessibility permission of a hub started at login (`hub install`) stays across updates. Once, on the first update to such a release: remove `master-agent` from System Settings > Privacy & Security > Accessibility and add it again.

## [0.13.1] - 2026-12-27

### Fixed
- Phone app and browser remote: a Bash permission question too long for its pane can be read whole and approved or refused. The Mac sends the command from claude's own permission hook, only when it is certain which request the dialog on screen is; otherwise it still says to answer on the Mac. Needs a window restart (no app update).

### Added
- `install.sh`: the latest release is installed with one line, `curl -fsSL https://master-agent-app.web.app | sh`. The README and the phone app's first screen show it, and that screen's steps are shorter.

## [0.13.0] - 2026-12-27

### Changed
- `worker_start` and a resume with a brief type the brief as written: the master's rules are no longer put after it. A worker follows the project's `CLAUDE.md` (and yours) as any claude session there does; a rule kept only in the master's notes that a worker needs has to be in the brief or in `CLAUDE.md`. The master's own `RULE` lines are unchanged. The manual and the `memory` tool say its rules are for managing workers, and that a rule about the project is suggested for the project's `CLAUDE.md` or `AGENTS.md`, written only with the user's yes.

### Fixed
- claude's "This session belongs to another account" question is read as a dialog; nothing is typed into it.
- **Quit** on a loaded Mac no longer shows "connection dropped" in a window that was behind on pane output: the window is given as long as it keeps reading. Needs a window restart.
- Phone app: a long chat no longer freezes while you scroll it (iOS could then kill the app). Every touch sample laid out the whole history again; text is now laid out once, and the iPhone asks for a frame once per touch event.
- Phone app: a big answer (one with a photo) on a slow link arrives, instead of the link being dropped after 40 s and the answer asked for again. The hub now sends a big message in parts. Needs the hub and the app of the same change.
- Phone app on an iPad: the chat shown beside a waiting question loads and follows what is said without a tap, and its answer buttons work there.
- A PR URL that only appears in text (a test fixture in a diff, test or grep output, a commit in `git log`, a file a worker wrote) is no longer recorded as the worker's PR. Only Bash and REPL calls are read, a URL counts alone on its line or after a label like `PR:`, and a commit's "Merge pull request #N" counts only for a command that names that number. Needs a window restart.
- A worker (a `job` too) that sends its report and then ends its turn with a few closing words wakes the master once, for the report. A turn with no report, or with more work after it, is still told. Needs a window restart.
- Phone app: a picture opened full screen was blurry, above all a screenshot with small text: the Mac sent a copy at most 1024 px long (1600 for a file an answer names). The chat still loads that light copy; opening it now loads the picture at its own size (lossless when that is under 1 MB). Needs the hub and the app of the same change.
- Only what you typed in the master's pane counts as your words (`user_quote`: rules, take-overs, `force`, dialog answers). Claude Code's own prompts there (a scheduled job or `/loop` wakeup, the continuation after a usage limit, a task's notification, another session's message) counted too. Needs a window restart.
- Only what you typed in a worker's pane reaches the master as your message. Claude Code's own prompts there (a background task's notification, a scheduled job, the continuation after a usage limit, another session's message) no longer do. Needs a window restart.

### Added
- One account per piece of work. When the master opens on another Claude account than the work ran on (`/login`, another saved command, a restart, "Resume the last work"), nothing is resumed: the old workers are closed, the master gets one `ACCOUNT` message with a reference file per worker (brief, last answer, folder, `git status`, transcript path) and starts new workers for what is unfinished. The same account: as before. The window asks `claude auth status` and keeps only hashes. Needs a window restart (prefix R, then e).
- `Ctrl-] a`: the account box. The saved commands with who each is signed in to; Enter opens the master again with another one.
- Phone app (iPhone): a notification that arrives while the app is open shows as a banner at the top, with the same words as on the lock screen; a tap opens its question or chat. None for the question or chat you are reading.
- **Cloud workers**: `worker_start` with `cloud: true` runs the worker as a session on claude.ai instead of on this machine, started from a clean clone of the pushed branch (unpushed work never leaves). Its pane follows the session, its result or question arrives as a `STOPPED` event, `worker_send` answers and `worker_stop` sends it a stop (the session stays on claude.ai). It needs the repository on github.com and reachable from your claude.ai account, a folder you already trust, and counts against the same plan usage. Results are read by a small mod loaded into the master's claude through the `RemoteTrigger` tool, which Claude Code documents for scheduled runs only: where that fails, the pane gives the claude.ai link instead. A window that was already open needs a restart.
- Phone app: a ring in a master's bar shows how much of the account's current 5-hour session is used; a tap lists it with the weekly limits, when each resets, which account it is and when it was read. The Mac asks claude itself (`claude -p /usage`, no model call); your status line and settings are not touched. Needs the hub and the app of this change, and open windows restarted; claude 2.1.273 or later.
- Phone app: a notification each time a master's turn ends and it waits for you ("<window> finished"). A tap opens that chat at the newest reply; it stays until the chat is read. Sealed like every notification. Turn its sound off with **The master calls or stops** in Settings. Needs the hub and the app of the same change; open windows need no restart.
- The notification of a finished turn says what the master reported and, when its reply has such a part, what it needs from you, as plain words (at most 300 characters, secrets redacted, sealed like the rest). Needs the new hub; the app before it shows the words after "The master stopped: read its reply ·", the new one alone. Open windows need no restart, except for the end of a reply over 4000 characters.

### Changed
- The master is told to run one task per worker: a brief with one task and goal, `worker_stop` when done, a new worker for new work (manual, `worker_start`, `worker_send`). Nothing is refused.
- `master_status` shows stopped workers as one `STOPPED_WORKERS` line (count and the five latest names) instead of one line each. Live, dead and gone workers are listed as before; `resume` by name still works.
- Phone app: each master in the Masters list is a large card: its state, how much of the session is used, the question it waits for, the latest line of its answer, and its workers one per row. A tap on the card opens the master, a tap on a row opens the worker. The answer line needs the hub and the app of the same change; with an older Mac the card shows what it has.
- Phone app on an iPad or a wide screen: the columns follow the window. Three from 1100 pt wide, two from 700 pt (the masters become a sidebar), one below. Resizing or turning the device keeps the pane, the draft, attached photos and the scroll place.
- Phone app: a code edit is folded in with the other calls around it (one row, with the lines added and removed) and shows its whole change only when you open it. While an open group is scrolled, its title stays at the top, and a tap there closes it.

## [0.12.1] - 2026-12-25

### Added
- Board: an open item's box has **Send to master** (`s`, or a click), as the phone app's: the item's id is typed into the master's input box, after what is there, and nothing is sent. Items linked to a worker of the window still open that worker.

### Fixed
- A worker's dialog you answer in its pane (folder trust, a question, a permission) is now told to the master (`ANSWERED`), so you no longer have to tell it yourself. A brief that waited behind the folder-trust dialog is typed by the window.
- Phone: a permission question with a choice that wraps onto a second line (the one that names your project's folder) shows its choices again. It showed the whole screen with arrow keys, and the card left and came back about once a second.

## [0.12.0] - 2026-12-25

### Added
- **`show_picture`**, a tool of the master and the workers: ask to see a picture and it is shown in the phone app's chat, and its file name is a link in the terminal (a click opens it in Preview). Windows that were already open get it after a restart.
- Phone app: **Unlock Mac** while the Mac's screen is locked: Face ID, then the hub types the password kept in the iPhone's Keychain. macOS only, off until `master-agent hub unlock on` at the Mac, needs Accessibility. Works through the relay too: the password is sealed end to end and the relay sees only ciphertext. See [docs/hub](docs/hub/README.md#lock-and-unlock-the-mac-from-the-phone-macos).
- **Reach your Mac from any network, without Tailscale.** The hub keeps a connection to the relay and the phone meets it there, sealed end to end; on the same Wi-Fi it still connects directly. A pairing code shown from now on carries it, with an **Anywhere** switch on the QR panel (`a`); phones paired before keep working as they did until they scan a new code. With the official relay it needs the **Remote Access** subscription in the iPhone app ($0.99 a month, 7 days free); pairing does not, and neither does the same Wi-Fi, Tailscale or a relay of your own. A Mac on mains power stays awake while remote access is on. See `docs/hub/protocol.md`, "Remote access". Needs a relay with rooms.
- Phone app: a notification is removed once its question is over or being read, a newer one for the same pane replaces the older, and forgetting a Mac removes that Mac's. Removing one while the app is closed needs the updated relay, and iOS may hold back or drop that silent push; opening the app tidies up.
- Phone app: a pill over the message box says the model and effort each session runs on; tapping it changes them for that session only (your default for new sessions stays). The pill appears once claude has answered in the session; your status line is not touched. Needs the Mac on the same version.
- Phone app: a long press on any shown text (messages, code, tables, tool output, question and master cards) selects it in place, with Copy and Select All.
- A password or code an agent needs is asked in a hidden-input dialog on the Mac and, at the same time, on a paired iPhone with control; the first answer wins and closes the other. The hub puts the value where it goes itself (a field of a page in Safari, the login keychain, a file, or one command) and nothing returns it. A page request says up front what happens next (the field's form button, or a named button); both screens show it, the hub does it after filling and says only whether the page moved, shows an error or asks for more. See `docs/hub/protocol.md`, "Secrets". Needs safari-mcp's matching change and this app build.
- When a worker is closed (`worker_stop`, or a `job` worker after its report), the master is told to clean up what it left, keeping uncommitted work and anything still in use.

### Changed
- Phone app and web page: the pictures of one turn sit in one row that scrolls sideways, each once; the photos you sent keep their own row on your side. No limit on how many are shown: a chat carries the newest ones and fetches the others as they scroll into view (only for a device that may control). `show_picture` takes any number of files. A turn full of screenshots no longer falls off the chat's page.
- Phone app: a master's card shows its folder, the home as `~`, cut at the start when long so the last folder stays. **Needs you** moved under the masters, lists the longest wait first, and shows the folders of masters that share a name.
- The hub: a session's line on the phone says what the session is doing (its question, the step it is on, its report or reply), read from the transcript, instead of the last line of its screen, which could be Claude Code's own update notice.
- One way to connect a phone or a browser: the hub. The web page is now the hub's page, paired once for every window (`Ctrl-] m`, `s`, then `w`; or `master-agent hub pair --web`), with the screens, wording and rules of the phone app: the same questions may be approved, view only is enforced on the Mac. It has **Needs you** under the masters, each master's folder, and the window's event messages as closed cards. After updating, `master-agent hub install` restarts a hub that is already running.
- A message from the phone (app or web page) to a working pane goes at once: claude reads it at its next step, not after the turn. It shows in the chat from the tap on Send. A dialog, a question, or text typed at the Mac in a working pane still refuses it.
- Phone app: the window's events in a master's chat are a card each, opened by a tap.
- Phone app: **Open items** is one line an item under Asks you, Waiting and Later, overdue and today first. With several masters a switcher at the top shows one or all, and the choice is kept.

### Removed
- The per-window browser remote: its pairing, its device list, the live terminal and key row on the phone, the `◉ phone` status and `docs/remote`. `--remote-web` and its companion flags are accepted and ignored, so a window restarted with them still starts. Pair the browser again.

### Fixed
- Phone app: a permission question with Claude Code's running countdown ("will automatically block this request in 1:59") can be answered. The countdown gave the question a new id every second, so every tap was refused as "the question changed".
- Phone app: the trust question of a git worktree ("Trust this repository?", Claude Code 2.1.357) is now seen and can be answered, under a header that says the same.
- Phone app: a window no longer vanishes from the phone while one of its panes shows a trust question (its choices have no numbers).
- Phone app: a message read in the middle of a turn shows in the chat (it was left out), and two messages sent close together no longer run into one.

### Security
- A permission question that was still being drawn could be offered to a phone as complete, without the line saying it is cut off, and approved (also in 0.10.0 and 0.11.0). A question is now offered and answered only once claude's frame is finished and it has stood for a quarter of a second; claude is asked to mark its frames (`CLAUDE_CODE_FORCE_SYNC_OUTPUT`, a value you set yourself wins).
- The web page's key covers every window of the Mac (it used to cover one window for one run), so the page is served over HTTPS only, through Tailscale (`master-agent hub https on`, port 8443, certificate included). Plain HTTP serves no page and no browser socket, and there is no HTTP link to fall back to. A browser outside your tailnet cannot use it: use the app.

## [0.11.0] - 2026-12-24

### Security
- The browser remote no longer approves a question it cannot show whole (part of it cut off or scrolled away, its choices unreadable, characters that are not seen): no choices are drawn and only Esc or Ctrl-C are taken, as in the phone app. The card's title and choices now come from the very question its buttons answer. (That a yes for one command cannot approve the command that replaced it was fixed in 0.9.3.)

### Added
- The master pane can sit on any side: left (as before), right, top or bottom. `Ctrl-]` then `s` takes the next one, `ui.toml` keeps it (`master = "top"`). The arrows after `Ctrl-]` move the keyboard that way on screen, with Shift they move the divider; dragging it works on every side. A window too low for top / bottom draws the master at the left.

### Changed
- The dashboard board has three columns: Open items, **Workers**, Done. Workers lists Needs you, Working and Idle in that order (an empty section is not drawn); a card shows the task, the current action, the project folder and the branch. Every worker is reachable without pages: each is a card of its own; cards shrink, then the column scrolls, with a scrollbar and how many are above and below. Under 79 columns the side columns are counts at the bottom that a click brings up.
- The board is drawn in 24-bit colour, mixed from the terminal's own background; 256-colour, 16-colour, no-colour and ASCII terminals get a plainer one.
- A worker card's time is the time in its state (it was the time since the last output). The task and the action come from claude's hooks, so a running daemon needs a restart (`Ctrl-] R`, then `e`) to report them.

### Fixed
- Events of a window are no longer typed into the home screen. When the master's claude ended while a worker's result was waiting, the window could type it into the home screen, whose Enter runs the highlighted command: a claude started that nobody asked for. The events now wait for the next claude, and a message sent to a pane on the home screen is refused.
- Phone app: a link in an answer shows its label, not the markdown; web addresses open in the browser.
- A picture file that claude's answer names (a link or a path) now comes with the answer and opens full screen, for a paired device that may control. The Mac reads it only from claude's own words, only when its bytes and the name it resolves to are an image, never a relative path that leaves the worker's folder, and nothing under Library, a dot folder or a photo library of the home folder unless it is in the worker's own folder. Up to 3 per answer, 8 MB each, sent scaled down.

## [0.10.0] - 2026-12-23

### Added
- Master Agent for iPhone and iPad (`mobile/`): see your masters and workers, answer their questions and send messages from the phone, over your own network. It opens without a Mac on a built-in demo (**Try the demo**, or scan the demo QR code). Face ID is asked when you open a session and when you come back to the app. Typing `/` lists commands and skills with fuzzy search; **Stop** shows while an agent works and does what Esc does on the Mac; tables in the chat are drawn as tables; an open item opens whole, with **Send to master**; pictures show in the chat and open full screen.
- The hub, the Mac side of the phone app: `master-agent hub` serves every window and the daemon on one port, one QR code carries every address (Wi-Fi, Tailscale or both), and a paired phone stays signed in across restarts (one key per phone, revoke from any window, forgotten after 7 days unused). View-only is enforced on the Mac, and an answer to a question that has changed is refused. `Ctrl-] m` then `a` shows the code; `hub install` starts it at login. See `docs/hub/`.
- Notifications for that app: when a pane begins to wait, the hub sends a note sealed with the phone's own key through a relay (`relay/`, a Cloudflare Worker that stores and logs nothing). Apple and Google see only that a master needs you. Nothing is sent until a phone asks for it; `MASTER_AGENT_RELAY=` turns it off. The relay's address comes from `~/.config/master-agent/hub/relay.url`, or is built into a release: a build of your own sends none.

### Security
- Releases are signed with a maintainer key held outside GitHub, and the updater refuses a release whose signature is missing or does not verify. Until now it trusted the `.sha256` published in the same release, so whoever took over the GitHub account could ship a binary. 0.9.3 and older update to this version as before; from this version on the signature is required ([SECURITY.md](SECURITY.md#release-signing)).
- Release archives are built and signed on the maintainer's Mac; the Release workflow is the test gate and leaves a draft. Its actions are pinned to commits, only the publishing job can write, and the history and dependencies are scanned (gitleaks, cargo audit).

## [0.9.3] - 2026-12-23

### Fixed
- A window whose terminal was gone (its tmux server killed, the pane or tab closed, an ssh dropped, the shell that ran it killed) could stay behind with its panes, one core busy, and `kill` did not end it: the terminal library reads a gone terminal forever. It now ends, and ends its panes (a window attached to a daemon only detaches; the daemon and its panes run on).
- Security: in 0.9.2 and earlier a phone answer could approve a dialog that had changed since the phone drew it, so a command the phone never showed. An answer was checked against the dialog's title and the text of the choice only, and a permission question reads "Do you want to proceed?" / "Yes" whatever the command: when the dialog on the Mac had changed since the phone drew it, the tap answered the new one. Every answer, key and byte from the phone now names the exact question it was shown (all of the dialog) and is refused, nothing typed, when another one stands there; the page shows the new question. A message from the phone can no longer be forced into a dialog, and a question that opens while a message is being typed is not confirmed by its Enter.
- The same for the master: `worker_keys` into a dialog, and a forced `worker_send` into one, also need `ask`, the ASK id that `worker_read` prints for the dialog it showed.

## [0.9.2] - 2026-12-23

### Changed
- The line the master's terminal shows when the window's events wake it reads `master-agent events` instead of Claude Code's `Stop hook feedback`. A master that was already running gets it when its claude starts again.

### Fixed
- A master started as a single-shot claude (`claude -p …`, also as a saved command of the home screen) hung before its first turn since 0.9.0: Claude Code runs a background hook in the foreground there. It gets no such hook now; its events are typed as before.
- Restart that keeps the panes running (`Ctrl-] R`, `y`): a pane that ended after the handoff could show as a crash (exit status -1) when the machine was loaded. The window, which is the parent of the ended child, now keeps it until the new daemon has read how it ended.
- The same restart was refused (`the output of … could not be paused`) and then restarted every pane, cutting the running turns: an ended pane made it fail every time, and a pane that was slow to read its input (a loaded machine) made it fail or hang. Ended panes are no longer in the way, a slow pane is waited for (up to about 40 s), and if it never catches up the window goes on as it was with every pane running and says `restart not done`.
- A test of the phone page's size limit failed now and then (the server may reset the connection while the test was still sending the frame it cuts off).

## [0.9.1] - 2026-12-23

### Fixed
- 0.9.0 was tagged and not released: a test that depended on timing failed in its release run. This release is 0.9.0 with that test fixed.

## [0.9.0] - 2026-12-22

### Changed
- The window's events wake the master's Claude Code instead of being typed into its input box: your draft stays where it is, and a busy master reads them between two tool calls instead of after its turn. It uses Claude Code's documented background hooks (`asyncRewake`): `master-agent wait-events` waits beside the master and hands the message over. An event counts as delivered only when Claude's own prompt hook brings it back; without that, or without such a hook, it is typed as before. In the terminal the master shows `Stop hook feedback` where the text of the events stood; the phone page shows the text. They stay data, never a `user_quote`. On by default; `wake_events = false` in `ui.toml` types them again. Messages between sessions (`worker_send`, briefs) and from the phone are typed as before. A master that was already running gets it when its claude starts again.

### Fixed
- Words you type after pasted text count again as a `user_quote`: Claude Code closes a paste with its id (`</pasted_content id="…">`), which the gate did not know, so everything after the paste was dropped with it and an approval typed there was refused. A paste now ends only at the exact closing tag with its own id. A tag you mention before a paste can no longer make the pasted text count.

## [0.8.1] - 2026-12-22

### Added
- A worker that waits for an answer reaches the master in time and says what it asks. Claude Code's `PermissionRequest` hook gives the event the tool with its command, file or question (`NEEDS_USER api permission Bash: cargo publish`; secrets redacted, cut at 300 characters); this also covers a question (AskUserQuestion), which has no known title on the screen. Folder trust, held messages and a claude without the hook are told from the screen as before. A busy master gets it as context after its running tool call (`PostToolBatch` hook), with the other pending events, instead of after its turn; one with a draft gets it with the prompt the user sends. Nothing is typed, it is no user message and never a `user_quote`, each event comes once, and the window answers nothing itself. Sessions that were already running get the new hooks when their claude starts again (`Ctrl-] R`, then `e`).
- The window notifies you on this Mac when a worker's dialog still stands after 20 s, once per dialog, with a limit of its own (5 in 5 minutes).

### Fixed
- A question in the middle of a turn (AskUserQuestion) counts as a dialog: before, the pane read as busy (later idle), so `worker_keys` and a queued `worker_send` could type into a worker's question without the user's words. They are now refused without `user_quote`, as at a trust or permission dialog, the board shows the worker under "Needs you", and events are never typed into a question of the master.
- Claude Code's warning before a first session in Bypass Permissions mode is seen as a dialog again (its options have no numbers any more): a worker that stood at it looked as if it were still starting.

## [0.8.0] - 2026-12-22

### Added
- Notifications on this Mac: `notify_user` also sends a macOS notification, so the master can call you while you look at another app; its result says whether it went out. The window sends one itself only when the master cannot: it has waited at a dialog for 20 s, or it died. One short redacted line, no repeats, at most 5 in 5 minutes. In iTerm2, Ghostty, WezTerm and kitty it goes through the terminal's own notification sequence and carries its name and icon; elsewhere, in tmux and with no window attached, through `osascript` (listed as Script Editor). iTerm2 needs "Send escape sequence-generated alerts" on. On by default, no server involved; `Ctrl-] b` sends a test and switches them, `MASTER_AGENT_NO_NOTIFY=1` turns them off for a run.

### Fixed
- A pane could lose one character (often a space) when the program's output was cut inside a UTF-8 character between two reads, so the rest of that line stood one column too far left.

## [0.7.0] - 2026-12-22

### Added
- Phone control over Tailscale: the phone page (prefix m) has a network choice, `[1]` Wi-Fi (as before, the default), `[2]` Tailscale, `[3]` both, kept until the window ends; `--remote-web-net lan|tailscale|both` sets it at start. Only the chosen addresses are listened on, never every interface, and nothing is exposed to the public internet. The QR uses the MagicDNS name (`[t]` switches to the 100.x address or the Wi-Fi one). Pairing and sealing are unchanged.
- Remote web page: pick skills and slash commands. The "/" button (or typing "/" into an empty composer) lists what the pane's Claude Code can run, with a search: built-in commands, custom commands, user, project and enabled plugin skills from the pane's config folder and project, and the skills its transcript lists. A choice goes into the composer as `/name `; sent, it runs as a command. A command that opens a menu takes the phone to the terminal view. Only names and short redacted descriptions reach the phone, and only one that may control.
- Remote web page, the chat: the whole conversation can be read from the phone. It still opens on the end; older turns load a page at a time (60 items / 100,000 characters) with "Load earlier turns" or by scrolling to the top, the place on screen stays put, and "Start of the conversation" marks the true beginning. It replaces the note "Earlier turns are in the terminal". When more new turns arrive than one answer holds (200 items, after a long disconnect), the chat starts over at the end instead of leaving a gap.

### Fixed
- Remote web page: a message can be sent while the pane's input box holds text (typed, or a suggestion accepted with the Right arrow). The box is set aside with Claude Code's own prompt stash (Ctrl+S), the message goes in as an ordinary prompt, and Claude Code puts the text back. Nothing is typed when a stash is already there or the key does not stash. The composer says that the Mac's box holds text. The master's own tools and events still refuse to send over a draft.

### Changed
- The status bar no longer lists the sessions: it is the menu of the prefix key, every entry clickable (`1 ○master`, `Tab next`, `z full`, `c col`, `[ copy`, `t log`, `p paste`, `] key`, `r revive`, `u update`, `m phone`, `d detach` in attach mode, `R restart`, `q quit`, `? help`, and the grid / dash chip as `l`). It never cuts an entry: a narrow window gets more rows (at most a third of its height). Keys are unchanged. Workers are still reached from their panes, cards and the board, `Tab next` / `Ctrl-] Tab` and `Ctrl-] 2-9`; the ones on the "+N more" row are named there, and one that waits for you while off screen (fullscreen, hidden column) is named in the shown pane's title (on a narrow window, at the end of the tab bar when its tab is scrolled away), clickable.

## [0.6.1] - 2026-12-21

0.6.0 was tagged but never published (its release run failed on a test that depended on time), so this release also has everything listed under 0.6.0.

### Added
- Pop-ups: a markdown table in an ended worker's summary or in the transcript is drawn as aligned columns (header separated, text wrapped inside its cell, no `**` or backtick markers in cells); other text is unchanged.
- Pop-ups: a box with more text than rows scrolls (wheel, arrows, page keys), so a tall table is not cut.

### Changed
- A press outside the topmost pop-up closes it, with any mouse button, and does nothing else: it answers and confirms nothing. This holds for Help, Quit, Restart (and its wait, cancelled as with Esc), Update, the phone and paired-devices panels, an item, an ended worker, the transcript (from the status bar, it covers the rest) and the quick look, also in copy mode.
- For contributors: the tests that depend on time take a clock or wait for the thing itself, and `scripts/release.sh`, the Release workflow and CI run one command (`scripts/test.sh`) that reruns a failed test alone once.

## [0.6.0] - 2026-12-21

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

[0.22.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.22.0
[0.21.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.21.1
[0.21.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.21.0
[0.20.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.20.1
[0.20.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.20.0
[0.19.2]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.19.2
[0.19.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.19.1
[0.19.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.19.0
[0.18.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.18.0
[0.17.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.17.0
[0.16.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.16.1
[0.16.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.16.0
[0.15.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.15.1
[0.15.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.15.0
[0.14.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.14.1
[0.14.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.14.0
[0.13.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.13.1
[0.13.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.13.0
[0.12.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.12.1
[0.12.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.12.0
[0.11.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.11.0
[0.10.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.10.0
[0.9.3]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.9.3
[0.9.2]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.9.2
[0.9.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.9.1
[0.9.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.9.0
[0.8.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.8.1
[0.8.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.8.0
[0.7.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.7.0
[0.6.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.6.1
[0.6.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.6.0
[0.5.4]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.5.4
[0.5.3]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.5.3
[0.5.2]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.5.2
[0.5.1]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.5.1
[0.5.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.5.0
[0.4.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.4.0
[0.3.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.3.0
[0.2.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.2.0
[0.1.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.1.0
