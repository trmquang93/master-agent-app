#!/usr/bin/env python3
"""Stand-in for the interactive claude TUI, built from the real 2.1.348 screens captured in P0 (fixtures/screens).
Bracketed paste on; a "❯<NBSP>" input box (dim placeholder when empty, cursor after the draft); Enter submits;
"esc to interrupt" in the bottom line while it works; Esc interrupts WITHOUT a Stop hook (as the real one);
/exit quits. Everything is logged so tests can check what really arrived.

Env: FAKE_LOG        jsonl, one line per submitted message: {"text": ..., "nbytes": N}
     FAKE_RAW        every byte read from stdin, appended (proves nothing was typed into a dialog)
     FAKE_MODE       idle (default) | trust (the folder-trust dialog first) | permission (every message works FAKE_WORK_S, then opens the numbered "Do you want to proceed?" dialog;
                     arrows move, a digit or Enter answers, Esc is "No"; the answer is one line {"dialog": "permission", "choice": N} in FAKE_LOG)
     FAKE_WORK_S     seconds a turn takes (default 1)
     FAKE_MORE=x     a line under the permission dialog's choices (claude's "↑ 38 more lines")
     FAKE_STALL=s    with FAKE_MORE: the frame is flushed without that line and stalls s seconds before the rest
     FAKE_CUT=rows   the permission dialog for FAKE_TOOL is taller than the pane, as claude draws it: the last `rows` lines of the command in its │ box,
                     a dashed rule, the question, the choices and "↑ N more lines" (FAKE_CUT_SHOWS=x: the box shows the end of x, not of what the hook says)
     FAKE_NEXT=cmd   a second permission dialog, for cmd, as soon as the first is answered
     FAKE_UNREAD=1   instead of the input box, a screen the detector cannot name
     FAKE_ANIMATE=1  repaint twice a second while a turn runs (a silent busy pane is healed to idle after 2 s)
     FAKE_QUERIES=1  send DA1, XTVERSION, kitty and CPR queries at start
     FAKE_HOOK_OUT   a file that gets what the UserPromptSubmit hooks printed (claude adds it to the prompt)
     FAKE_SOURCE=x   the "source" of the SessionStart hook (default: resume with --resume / --continue, else startup)
     FAKE_IGNORE_INITIAL=1  a SessionStart hook's initialUserMessage starts no turn (what the real 2.1.352 does when interactive)
     FAKE_HOOKS=1    run the hooks of the --settings JSON argument like claude does (stdin JSON payload)
     FAKE_TRANSCRIPT a file that grows on every submit (the transcript)
     FAKE_REPLY=md   the words that end a turn (needs FAKE_TRANSCRIPT; default "done")
     FAKE_EXIT_CODE  status of /exit (default 0)
     FAKE_ARGV       a file that gets the argument list (json, one line) of every start; --resume / --session-id X sets the session id
     FAKE_WINCH      a file that gets one line (rows cols) per SIGWINCH
     FAKE_SESSIONS   a folder of started sessions: `--resume X` of an unknown X prints "No conversation found with session ID" and exits 1. Also switches
                     the transcript on (~/.claude/projects/fake/<session id>.jsonl unless FAKE_TRANSCRIPT): a user record with a uuid per submit, an
                     assistant end_turn record when the turn ends (a turn cut by SIGTERM has none)
     FAKE_RELAY=dir   a request the test drops into dir/<pane id>.req is sent over the window's socket from this process (the window takes some
                     requests only from a pane's own processes); the answer is dir/<pane id>.reply
    FAKE_BUSY_FOOTER=1 while a turn runs, "esc to interrupt" opens the footer line (a narrow pane would cut it off and read as idle)
     `auth status`   answers from $CLAUDE_CONFIG_DIR/fake-account.json (else ~/.claude/fake-account.json), like claude does about its sign-in;
                     without the file: an account named after the folder
     FAKE_MODE=owner the question of a session started by another account (the captured 2.1.358 screen): input is logged and ignored
     FAKE_PER_ACCOUNT=dir (with FAKE_SESSIONS; dir holds every config folder of the test) sessions live under $CLAUDE_CONFIG_DIR/projects/<folder>/ like claude's, with a session-owner record and
                     token usage; `--resume X --fork-session --session-id Y` needs X there, and asks its two questions when X ran under another
                     organization (2.1.358). A file refuse-fork-<folder> in the config dir makes such a fork fail at once; branch-to-<folder>
                     holds the id a fork ends on instead of the one given
     FAKE_LINKS=1    lines of links under the header: an OSC 8 link, an OSC 8 file: link to the cwd and one to /etc/hosts, a plain URL, and one URL claude-style (an OSC 8 per row, the same id and the whole URI on each)
     FAKE_MOUSE=1    ask for mouse reports (1003 + 1006) like claude does
     FAKE_IMAGES=1   like claude with an image path in the prompt: every absolute path to a png / jpg / gif / webp in a submitted message is opened and described
                     ({"images": [{path, bytes, kind, size}]} on that message's FAKE_LOG line; the transcript record gets an image block; the answer says what it saw)
     FAKE_TOOL=cmd   a turn runs a Bash tool call of cmd (the PreToolUse hook; in permission mode the PermissionRequest hook and the dialog show it)
     FAKE_MODEL=x    the model it starts on (a value of MODELS below, default "sonnet"): answers in the transcript name it and the effort.
                     "/model" opens claude's menu (2.1.358): Up/Down, "More models", Left/Right for the effort, "s" for this session only (written
                     into the transcript as claude writes it), Enter to save as the default (logged as {"saved_default": name}; a change logs
                     {"model", "effort"})
     FAKE_CONFIRM=1  a choice asks "Switch model?" before it applies
     FAKE_CFG_DIR    a folder with <basename of the cwd>.json = {"mode": ..., "work_s": ..., "tool": ...}: one fake claude per folder behaves differently"""
import fcntl
import json
import re
import os
import select
import signal
import socket
import struct
import subprocess
import sys
import termios
import threading
import time
import tty
import uuid

# as the real claude (2.1.358), which does not tell its hooks which executable runs them; and never the real one the tests may run under
os.environ.pop("CLAUDE_CODE_EXECPATH", None)
if sys.argv[1:] == ["--version"]:
    print(os.environ.get("FAKE_VERSION", "2.1.358") + " (Claude Code)")
    sys.exit(0)
# the account of the CLAUDE_CONFIG_DIR it is asked under: its fake-account.json, else one named after the folder
if ["auth", "status"] in (sys.argv[1:3], sys.argv[-2:]):
    _dir = os.environ.get("CLAUDE_CONFIG_DIR") or os.path.join(os.path.expanduser("~"), ".claude")
    try:
        with open(os.path.join(_dir, "fake-account.json")) as _f:
            _who = json.load(_f)
    except (OSError, ValueError):
        _name = os.path.basename(os.environ.get("CLAUDE_CONFIG_DIR", "")).lstrip(".") or "default"
        _who = {"loggedIn": True, "email": _name + "@example.com", "subscriptionType": "pro", "orgName": None}
    _who.setdefault("configDirectory", _dir)
    print(json.dumps(_who))
    sys.exit(0 if _who.get("loggedIn") else 1)
if sys.argv[1:3] == ["-p", "/usage"]:  # the report of the account's limits, as claude 2.1.358 gives it
    if os.environ.get("FAKE_USAGE_LOG"):
        with open(os.environ["FAKE_USAGE_LOG"], "a") as _f:
            _f.write(json.dumps(sys.argv[1:]) + "\n")
    percent = 42 if os.environ.get("CLAUDE_CONFIG_DIR") else 86
    limit = {"kind": "session", "group": "session", "percent": percent, "resets_at": "2030-01-01T12:00:00+00:00", "scope": None, "severity": "warning"}
    report = None if os.environ.get("FAKE_NO_LIMITS") else {"limits": [limit]}
    print(json.dumps({"type": "assistant", "usage_report": {"rate_limits": report}}), flush=True)
    sys.exit(0)

if "--input-format" in sys.argv:  # stream-JSON mode: only the `initialize` request, which lists the models of the account
    sys.stdin.readline()
    effort = ["low", "medium", "high", "xhigh", "max"]
    models = [{"value": "default", "resolvedModel": "claude-fake-sonnet-2", "displayName": "Default (recommended)", "description": "Sonnet Fake 2", "supportedEffortLevels": effort},
              {"value": "opus", "resolvedModel": "claude-fake-opus-2", "displayName": "Opus Fake 2", "description": "big", "supportedEffortLevels": effort},
              {"value": "sonnet", "resolvedModel": "claude-fake-sonnet-2", "displayName": "Sonnet Fake 2", "description": "daily", "supportedEffortLevels": effort},
              {"value": "claude-fake-haiku-1", "resolvedModel": "claude-fake-haiku-1", "displayName": "Haiku Fake 1", "description": "small", "overflow": True}]
    print(json.dumps({"type": "control_response", "response": {"subtype": "success", "response": {"models": models}}}), flush=True)
    sys.exit(0)

fd = sys.stdin.fileno()
tty.setraw(fd)
MODE = os.environ.get("FAKE_MODE", "idle")
WORK = float(os.environ.get("FAKE_WORK_S", "1"))
ANIMATE = bool(os.environ.get("FAKE_ANIMATE"))  # while a turn runs, repaint twice a second (the PTY is never silent, as with claude's spinner)
if os.environ.get("FAKE_CFG_DIR"):
    try:
        with open(os.path.join(os.environ["FAKE_CFG_DIR"], os.path.basename(os.getcwd()) + ".json")) as _f:
            _cfg = json.load(_f)
        MODE, WORK = _cfg.get("mode", MODE), float(_cfg.get("work_s", WORK))
        os.environ.update({"FAKE_TOOL": _cfg["tool"]} if "tool" in _cfg else {})
    except OSError:
        pass
SID = "00000000-0000-4000-8000-%012d" % os.getpid()
for _flag in ("--resume", "--session-id"):  # like claude: the session id it was told to use (a restart resumes the same one)
    if _flag in sys.argv[:-1]:
        SID = sys.argv[sys.argv.index(_flag) + 1]
TRANSCRIPT = os.environ.get("FAKE_TRANSCRIPT") or (os.path.join(os.path.expanduser("~"), ".claude", "projects", "fake", SID + ".jsonl") if os.environ.get("FAKE_SESSIONS") else "")
if os.environ.get("FAKE_ARGV"):  # one json line per start: what the window launched this claude with
    with open(os.environ["FAKE_ARGV"], "a") as _f:
        _f.write(json.dumps(sys.argv[1:]) + "\n")
PER_ACCOUNT = bool(os.environ.get("FAKE_PER_ACCOUNT") and os.environ.get("FAKE_SESSIONS"))
CONFIG = os.environ.get("CLAUDE_CONFIG_DIR") or os.path.join(os.path.expanduser("~"), ".claude")
SLUG = re.sub(r"[^A-Za-z0-9]", "-", os.getcwd())
OWNER_RECORD = None  # the organization this claude writes into its session, per account
FORKED_FROM = None  # (--fork-session) the records of the old session, its organization
if PER_ACCOUNT:
    # never a real account's folder: the tests' own folders only
    if not os.path.realpath(CONFIG).startswith(os.path.realpath(os.environ["FAKE_PER_ACCOUNT"]) + os.sep):
        sys.exit("fake claude: CLAUDE_CONFIG_DIR %s is outside the test's folder" % CONFIG)
    try:  # a claude that ends a fork on another id than the one it was given
        with open(os.path.join(CONFIG, "branch-to-" + os.path.basename(os.getcwd()))) as _f:
            SID = _f.read().strip() if "--fork-session" in sys.argv else SID
    except OSError:
        pass
    TRANSCRIPT = os.path.join(CONFIG, "projects", SLUG, SID + ".jsonl")
    try:
        with open(os.path.join(CONFIG, "fake-account.json")) as _f:
            OWNER_RECORD = json.load(_f).get("orgId")
    except (OSError, ValueError):
        pass
    if "--fork-session" in sys.argv:
        _old = sys.argv[sys.argv.index("--resume") + 1]
        _path = os.path.join(CONFIG, "projects", SLUG, _old + ".jsonl")
        if os.path.exists(os.path.join(CONFIG, "refuse-fork-" + os.path.basename(os.getcwd()))) or not os.path.exists(_path):
            sys.stdout.write("No conversation found with session ID: %s\r\n" % _old)
            sys.stdout.flush()
            sys.exit(1)
        with open(_path) as _f:
            FORKED_FROM = [json.loads(l) for l in _f]
if TRANSCRIPT:
    os.makedirs(os.path.dirname(TRANSCRIPT), exist_ok=True)
# where prompts are written down: the transcript, else (a claude always has one) a file of its own, which nothing else reads
PROMPTS = TRANSCRIPT or (os.environ["FAKE_LOG"] + ".prompts" if os.environ.get("FAKE_HOOKS") else "")
if os.environ.get("FAKE_SESSIONS"):  # a session exists once it was started; --resume of one that does not is what claude refuses
    os.makedirs(os.environ["FAKE_SESSIONS"], exist_ok=True)
    _known = os.path.join(os.environ["FAKE_SESSIONS"], SID)
    if "--resume" in sys.argv[:-1] and not os.path.exists(_known) and "--fork-session" not in sys.argv:
        sys.stdout.write("No conversation found with session ID: %s\r\n" % SID)
        sys.stdout.flush()
        sys.exit(1)
    open(_known, "a").close()
NBSP = " "
# the source claude reports in its SessionStart hook: FAKE_SOURCE, else resume for --resume / --continue, else startup
SOURCE = os.environ.get("FAKE_SOURCE") or ("resume" if "--resume" in sys.argv or "--continue" in sys.argv else "startup")
HOOKS = {}
if os.environ.get("FAKE_HOOKS") and "--settings" in sys.argv:
    HOOKS = json.loads(sys.argv[sys.argv.index("--settings") + 1]).get("hooks", {})

EFFORTS = ["low", "medium", "high", "xhigh", "max"]
EFFORT_NAMES = {"low": "Low", "medium": "Medium", "high": "High", "xhigh": "xHigh", "max": "Max"}
# (value, id, name in the menu, has effort): the first five are the menu's short list, the rest sit under "More models"
MODELS = [("default", "claude-fake-sonnet-2", "Default (recommended)", True), ("opus", "claude-fake-opus-2", "Opus Fake 2", True),
          ("sonnet", "claude-fake-sonnet-2", "Sonnet Fake 2", True), ("claude-fake-haiku-1", "claude-fake-haiku-1", "Haiku Fake 1", False)]
SHORT = 3
model = {"at": next((i for i, m in enumerate(MODELS) if m[0] == os.environ.get("FAKE_MODEL", "sonnet")), 2), "effort": "high"}
menu = {"at": 0, "open": False, "effort": "high"}  # "at" counts the "More models" row


def menu_rows():
    """The rows of the menu as they stand: a model's index, or None for "More models"."""
    return list(range(SHORT)) + [None] + (list(range(SHORT, len(MODELS))) if menu["open"] else [])


def stamp():
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime()) + ".%03dZ" % (int(time.time() * 1000) % 1000)


def answer(entry):
    """A transcript record of an answer, with the model and effort it was made with, as claude files them."""
    m = MODELS[model["at"]]
    if PER_ACCOUNT:
        entry["message"]["usage"] = {"input_tokens": 2, "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 500, "output_tokens": 10}
    entry["timestamp"] = stamp()
    entry["message"]["model"] = m[1]
    if m[3]:
        entry["effort"] = entry["perTurnEffort"] = model["effort"]
    return json.dumps(entry) + "\n"


def command_said(text):
    """What a local command wrote down."""
    if TRANSCRIPT:
        with open(TRANSCRIPT, "a", encoding="utf-8") as f:
            f.write(json.dumps({"type": "user", "rowSource": "local", "timestamp": stamp(), "uuid": str(uuid.uuid4()),
                                "message": {"role": "user", "content": "<local-command-stdout>%s</local-command-stdout>" % text}}) + "\n")


def note(entry):
    with open(os.environ["FAKE_LOG"], "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")


def apply_model():
    changed = menu["effort"] != model["effort"]
    model["at"], model["effort"] = menu_rows()[menu["at"]], menu["effort"]
    state["mode"] = "idle"
    state["last"].append("  ⎿  Set model to %s for this session only" % MODELS[model["at"]][2])
    note({"model": MODELS[model["at"]][1], "effort": model["effort"] if MODELS[model["at"]][3] else None})
    # the effort is named only when it was changed in the menu
    command_said("Set model to `%s` for this session only%s" % (MODELS[model["at"]][2], " with `%s` effort" % model["effort"] if changed and MODELS[model["at"]][3] else ""))


def menu_key(key):
    rows = menu_rows()
    if key in (b"A", b"B"):
        menu["at"] = (menu["at"] + (1 if key == b"B" else -1)) % len(rows)
    elif key in (b"C", b"D"):
        i = EFFORTS.index(menu["effort"]) + (1 if key == b"C" else -1)
        menu["effort"] = EFFORTS[min(max(i, 0), len(EFFORTS) - 1)]
    elif key == b"\x1b":
        state["mode"] = "idle"
        state["last"].append("  ⎿  Kept model as %s" % MODELS[model["at"]][2])
        command_said("Kept model as `%s`" % MODELS[model["at"]][2])
    elif key == b"\r" and rows[menu["at"]] is None:
        menu["open"] = not menu["open"]
    elif key == b"\r":
        state["mode"] = "idle"
        note({"saved_default": MODELS[rows[menu["at"]]][2]})
    elif key == b"s" and rows[menu["at"]] is not None:
        if os.environ.get("FAKE_CONFIRM"):
            state.update(mode="confirm", choice=0)
        else:
            apply_model()


def size():
    r, c, _, _ = struct.unpack("HHHH", fcntl.ioctl(1, termios.TIOCGWINSZ, b"\0" * 8))
    return r or 24, c or 80


wakes = []  # (the line it shows, what it had to say) of background hooks (asyncRewake) that exited 2: the next message once no turn runs, the input box is not touched


def background_hook(event, h, payload):
    p = subprocess.run(h["command"], shell=True, input=json.dumps(payload).encode(), stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if p.returncode == 2:
        summary = h.get("rewakeSummary", "Stop hook feedback")
        wakes.append((summary, "<task-notification>\n<summary>%s</summary>\n</task-notification>\n<system-reminder>\n"
                      'Stop hook blocking error from command "%s": %s\n\n</system-reminder>' % (summary, event, p.stderr.decode("utf-8", "replace"))))


def take_wake():
    global draft, stash
    kept = draft, stash
    summary, text = wakes.pop(0)
    draft, stash = text.encode(), b""
    submit(woken=summary)
    draft, stash = kept
    state["dirty"] = True


def hook(event, **extra):
    """Run the hooks of the --settings JSON. A SessionStart hook's stdout may carry hookSpecificOutput.initialUserMessage: like claude,
    that is the first message of the session (submitted once the input box is up). Returns it, or None."""
    first = None
    for group in HOOKS.get(event, []):
        for h in group.get("hooks", []):
            payload = {"session_id": SID, "transcript_path": PROMPTS if event == "UserPromptSubmit" else TRANSCRIPT, "cwd": os.getcwd(),
                       "hook_event_name": event, **extra}
            if h.get("asyncRewake"):  # in the background, like claude's
                threading.Thread(target=background_hook, args=(event, h, payload), daemon=True).start()
                continue
            if event == "SessionStart":
                try:
                    out = subprocess.run(h["command"], shell=True, input=json.dumps(payload).encode(), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=10).stdout
                    first = first or json.loads(out.decode() or "{}").get("hookSpecificOutput", {}).get("initialUserMessage")
                except (OSError, ValueError, subprocess.SubprocessError):
                    pass
                continue
            said = os.environ.get("FAKE_HOOK_OUT") if event == "UserPromptSubmit" else None
            p = subprocess.Popen(h["command"], shell=True, stdin=subprocess.PIPE, stdout=open(said, "ab") if said else subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                p.stdin.write(json.dumps(payload).encode())
                p.stdin.close()
            except OSError:
                pass
            if event == "UserPromptSubmit":
                p.wait()  # claude waits for it, before it writes the prompt down
    return first


def session_start():
    """SessionStart hooks; a first message they gave is submitted like a prompt."""
    global draft
    msg = hook("SessionStart", source=SOURCE)
    if msg and not os.environ.get("FAKE_IGNORE_INITIAL"):  # claude 2.1.352 reads the key and starts no turn from it (interactive)
        draft = msg.encode()
        submit()


def log_raw(data):
    if os.environ.get("FAKE_RAW"):
        with open(os.environ["FAKE_RAW"], "ab") as f:
            f.write(data)


PERM_OPTS = ["Yes", "Yes, and always allow access to " + os.getcwd() + " from this project", "Yes, and switch to auto mode · auto mode handles these prompts for you", "No"]
_orgs = [r.get("organizationUuid") for r in FORKED_FROM or [] if r.get("type") == "session-owner"]
if _orgs and _orgs[-1] != OWNER_RECORD:
    MODE = "owner1"
state = {"mode": MODE if MODE in ("trust", "owner", "owner1") else "idle", "choice": 0, "busy_until": 0.0, "last": [], "note": "", "dirty": True}
draft = b""
stash = b""  # Ctrl+S: the prompt set aside (FAKE_NO_STASH: the key does nothing)


def draw():
    rows, cols = size()
    out = ["\x1b[?2026h\x1b[2J"]

    def put(r, text, sgr=""):
        if 1 <= r <= rows:
            out.append("\x1b[%d;1H%s%s\x1b[0m" % (r, sgr, text[: max(cols - 1, 1)]))

    if state["mode"] == "trust":
        put(1, "─" * cols)
        put(2, " Accessing workspace:")
        put(4, " " + os.getcwd())
        put(6, " Quick safety check: Is this a project you created or one you trust?")
        put(8, " Claude Code'll be able to read, edit, and execute files here.")
        put(10, " " + ("❯ " if state["choice"] == 0 else "  ") + "No, exit")
        put(11, " " + ("❯ " if state["choice"] == 1 else "  ") + "Yes, I trust this folder")
        put(13, " enter to confirm · esc to cancel")
        out.append("\x1b[?2026l")
        sys.stdout.write("".join(out))
        sys.stdout.flush()
        return
    if state["mode"] in ("owner1", "owner2"):
        first = state["mode"] == "owner1"
        title = "This session belongs to another account" if first else "Copy this session to user@example.com?"
        options = ["Exit Claude Code", "Change login", "Copy to user@example.com and continue"] if first else ["Continue", "Go Back"]
        lines = ["▔" * (cols - 1), "  " + title, "", "  Started as    another account" if first else "  Continuing this conversation in a new account shares its history.", ""]
        lines += ["  %s %s" % ("❯" if state["choice"] == i else " ", o) for i, o in enumerate(options)]
        lines += ["", "  enter to confirm · n to exit"]
        for i, l in enumerate(lines):
            put(rows - len(lines) + i, l)
        out.append("\x1b[?2026l")
        sys.stdout.write("".join(out))
        sys.stdout.flush()
        return
    if state["mode"] == "owner":
        with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "fixtures", "screens", "owner_dialog.txt"), encoding="utf-8") as f:
            screen = f.read().rstrip("\n").split("\n")
        for i, l in enumerate(screen[-rows:]):
            put(i + 1, l)
        out.append("\x1b[?2026l")
        sys.stdout.write("".join(out))
        sys.stdout.flush()
        return
    put(1, " ▐▛███▛█   Claude Code v2.1.348 (fake)")
    put(2, "▝▜██████▀  Sonnet 5.5 with high effort")
    put(3, " ▝▝   ▝▝   " + os.getcwd())
    if os.environ.get("FAKE_LINKS"):
        osc = lambda uri, label: "\x1b]8;id=k1;%s\x07%s\x1b]8;;\x07" % (uri, label)
        out.append("\x1b[5;1H  docs: " + osc("https://example.com/docs", "the docs") + " and more")
        out.append("\x1b[6;1H  folder: " + osc("file://" + os.getcwd(), "the folder") + " and a " + osc("file:///etc/hosts", "file link"))
        out.append("\x1b[7;1H  plain https://example.com/plain/path?x=1, ok")
        out.append("\x1b[9;1H" + osc("https://example.com/long/hard/wrapped/url", "https://example.com/long/hard/"))
        out.append("\x1b[10;1H" + osc("https://example.com/long/hard/wrapped/url", "wrapped/url"))
    r = 12 if os.environ.get("FAKE_LINKS") else 5
    for line in state["last"]:
        put(r, line)
        r += 1
    if state["mode"] in ("model", "confirm"):  # the menu takes the input box's place
        lines = []
        if state["mode"] == "confirm":
            lines = ["  Switch model?", "  Your next response will be slower and use more tokens", "",
                     "  %s 1. Yes, switch" % ("❯" if state["choice"] == 0 else " "), "  %s 2. No, go back" % ("❯" if state["choice"] == 1 else " "), "", "  enter to confirm · n to cancel"]
        else:
            lines = ["▔" * cols, "  Select model", "  Your pick is the default for new sessions. For other models, use --model.", ""]
            number = 0
            for i, m in enumerate(menu_rows()):
                mark = "❯" if i == menu["at"] else " "
                if m is None:
                    lines.append("  %s %s   More models" % (mark, "▾" if menu["open"] else "▸"))
                else:
                    number += 1
                    lines.append("  %s %d.  %-24s about it" % (mark, number, MODELS[m][2] + (" ✔" if m == model["at"] else "")))
            on = menu_rows()[menu["at"]]
            if on is None:
                lines += ["", "  ↑/↓ to navigate · enter to expand · esc to cancel"]
            else:
                if MODELS[on][3]:
                    lines += ["", "  ● %s effort ←/→ to adjust" % EFFORT_NAMES[menu["effort"]]]
                lines += ["", "  ↑/↓ to navigate · s to use this session only · enter to save · esc to cancel"]
        top = max(rows - len(lines), 4)
        for i, l in enumerate(lines):
            put(top + i, l)
        out.append("\x1b[?2026l")
        sys.stdout.write("".join(out))
        sys.stdout.flush()
        return
    if state["mode"] == "permission" and os.environ.get("FAKE_CUT"):
        command = os.environ.get("FAKE_CUT_SHOWS") or os.environ["FAKE_TOOL"]
        width = cols - 6
        drawn = [l[i:i + width] for l in command.split("\n") for i in range(0, max(len(l), 1), width)]
        shown = drawn[-int(os.environ["FAKE_CUT"]):]
        lines = [" │ " + l for l in shown] + ["╌" * (cols - 1), "", " Do you want to proceed?"]
        lines += [" " + ("❯ " if state["choice"] == i else "  ") + "%d. %s" % (i + 1, o[: cols - 8]) for i, o in enumerate(PERM_OPTS)]
        lines += [" ↑ %d more lines" % (len(drawn) - len(shown) + 5), " tab to amend · ctrl+x r to report unwanted prompt · esc to cancel"]
        del out[1:]  # a dialog taller than the pane leaves nothing else on it
        for i, l in enumerate(lines):
            put(rows - len(lines) + 1 + i, l)
        out.append("\x1b[?2026l")
        sys.stdout.write("".join(out))
        sys.stdout.flush()
        return
    if state["mode"] == "permission":
        top = rows - 11
        put(top, "─" * cols)
        put(top + 1, " Bash command")
        put(top + 2, " " + state.get("perm_text", "")[:60])
        put(top + 4, " Do you want to proceed?")
        for i, o in enumerate(PERM_OPTS):
            put(top + 5 + i, " " + ("❯ " if state["choice"] == i else "  ") + "%d. %s" % (i + 1, o))
        if os.environ.get("FAKE_MORE"):  # a dialog too tall for the pane: claude says how much is scrolled away
            if os.environ.get("FAKE_STALL"):  # the frame arrives in two pieces, the first ending before that line
                sys.stdout.write("".join(out))
                sys.stdout.flush()
                del out[:]
                time.sleep(float(os.environ["FAKE_STALL"]))
            put(top + 9, " " + os.environ["FAKE_MORE"])
        put(top + 10, " tab to amend · ctrl+x r to report unwanted prompt · esc to cancel")
        out.append("\x1b[?2026l")
        sys.stdout.write("".join(out))
        sys.stdout.flush()
        return
    if os.environ.get("FAKE_UNREAD"):
        put(rows - 6, "─" * cols)
        put(rows - 4, " Would you like to go on?")
        put(rows - 3, " ❯ 1. Yes")
        put(rows - 2, "   2. No")
        put(rows - 1, " ctrl+g to edit")
        out.append("\x1b[?2026l")
        sys.stdout.write("".join(out))
        sys.stdout.flush()
        return
    text = draft.decode("utf-8", "replace")
    shell = text.startswith("!")  # shell mode: "!" takes the marker's place
    if shell:
        text = text[1:]
    if len(draft) > 2000:
        shown = ["[Pasted text +%d lines]" % (text.count("\r") + text.count("\n") + 1)]
    else:
        shown = text.replace("\r", "\n").split("\n")
    n = len(shown)
    top = rows - (n + 5)
    busy = time.time() < state["busy_until"]
    if busy:  # (a row of its own above the notes' one, as the real claude)
        put(top - 2, "✶ Working… (3s · esc to interrupt)")
    elif state["note"]:
        put(top - 1, state["note"], "\x1b[2m")
    if stash:
        put(top - 1, "draft stashed".rjust(cols - 2))
    hides = os.environ.get("FAKE_MENU")  # "stays": no space closes it
    if hides and draft.startswith(b"/") and (hides == "stays" or not draft.endswith(b" ")):  # a menu takes the line of the notes
        put(top - 1, "  ❯ /model      Switch model", "")
    put(top, "─" * cols)
    for i, l in enumerate(shown):
        if i == 0 and not draft:
            put(top + 1, "❯" + NBSP, "")
            out.append('\x1b[2mTry "edit <filepath> to…"\x1b[0m')
        else:
            put(top + 1 + i, (("!" + " " if shell else "❯" + NBSP) if i == 0 else "  ") + l)
    put(top + n + 1, "─" * cols)
    put(top + n + 2, "  ➜  proj  ⎇ main  ◆ Sonnet 5.5  ⚡high")
    put(top + n + 3, "  v2.1.348  ◇ Concise")
    if busy and os.environ.get("FAKE_BUSY_FOOTER"):  # a narrow pane cuts the end of the line: say it first
        put(top + n + 4, "  ⏵⏵ esc to interrupt · bypass permissions on (shift+tab to cycle) · ← for agents")
    else:
        put(top + n + 4, "  ⏵⏵ bypass permissions on (shift+tab to cycle)" + (" · esc to interrupt" if busy else "") + " · ← for agents")
    if draft:
        out.append("\x1b[%d;%dH" % (top + n, 3 + len(shown[-1])))
    else:
        out.append("\x1b[%d;3H" % (top + 1))
    out.append("\x1b[?2026l")
    sys.stdout.write("".join(out))
    sys.stdout.flush()


IMAGE_PATH = re.compile(r"(/(?:\\ |[^\s\\])+\.(?:png|jpe?g|gif|webp))", re.I)


def describe_image(path):
    """What the file at an image path is, from its own bytes: kind, size in bytes and, for a png or a gif, its pixels."""
    try:
        with open(path, "rb") as f:
            data = f.read()
    except OSError as e:
        return {"path": path, "error": str(e)}
    kind, size = "unknown", None
    if data.startswith(b"\x89PNG\r\n\x1a\n"):
        kind, size = "png", list(struct.unpack(">II", data[16:24]))
    elif data[:6] in (b"GIF87a", b"GIF89a"):
        kind, size = "gif", list(struct.unpack("<HH", data[6:10]))
    elif data.startswith(b"\xff\xd8\xff"):
        kind = "jpeg"
    elif data[:4] == b"RIFF" and data[8:12] == b"WEBP":
        kind = "webp"
    return {"path": path, "bytes": len(data), "kind": kind, "size": size, "mode": oct(os.stat(path).st_mode & 0o777)}


def submit(woken=None):
    global draft, stash
    raw = draft
    # the real claude puts stashed plain text back after a submit; a slash command or a shell line stays stashed until Ctrl+S
    draft = b""
    if not stash.startswith((b"/", b"!")):
        draft, stash = stash, b""
    text = raw.decode("utf-8", "replace").replace("\r", "\n")
    if text == "/model":  # a local command: no turn, no hook
        menu.update(at=menu_rows().index(model["at"]) if model["at"] in menu_rows() else 0, effort=model["effort"])
        state["mode"] = "model"
        return
    images = []
    if os.environ.get("FAKE_IMAGES"):
        images = [describe_image(m.group(1).replace("\\ ", " ")) for m in IMAGE_PATH.finditer(text)]
        state["pending_images"] = images
    entry = {"text": text, "nbytes": len(raw), "sid": SID}
    if images:
        entry["images"] = images
    with open(os.environ["FAKE_LOG"], "a", encoding="utf-8") as f:
        f.write(json.dumps(entry, ensure_ascii=False) + "\n")
    record = None
    if PROMPTS:
        content = text
        if images:  # the path becomes a chip and the picture a block of the message, as claude records a pasted image
            shown = text
            for n, im in enumerate(images, 1):
                shown = shown.replace(im["path"].replace(" ", "\\ "), "[Image #%d]" % n)
            content = [{"type": "text", "text": shown}] + [{"type": "image", "source": {"type": "base64", "media_type": "image/" + im.get("kind", "png")}} for im in images]
        record = {"type": "user", "uuid": str(uuid.uuid4()), "len": len(raw), "origin": {"kind": "task-notification" if woken else "human"}, "message": {"role": "user", "content": content}}
    if text.strip() == "/exit":
        hook("SessionEnd")
        sys.exit(int(os.environ.get("FAKE_EXIT_CODE", "0")))
    hook("UserPromptSubmit", prompt=text if woken else text[:50])
    time.sleep(float(os.environ.get("FAKE_REDRAW_S", "0")))  # the hook tells of the submit before the box is drawn again
    if record:
        with open(PROMPTS, "a") as f:
            if PER_ACCOUNT:
                f.write(json.dumps({"type": "session-owner", "organizationUuid": OWNER_RECORD, "sessionId": SID}) + "\n")
            f.write(json.dumps(record) + "\n")
            if PER_ACCOUNT:  # claude writes its first answer while the turn still runs
                f.write(answer({"type": "assistant", "uuid": str(uuid.uuid4()), "message": {"role": "assistant", "stop_reason": "tool_use", "content": [{"type": "text", "text": "working"}]}}))
    state["last"] = ["⏺ " + woken if woken else "❯ " + text.split("\n")[0][:80]]
    state["busy_until"] = time.time() + WORK
    state["pending_answer"] = 1 if woken else len(text.split("\n"))
    state["note"] = ""
    if MODE == "permission":  # the turn works for a moment, then the tool call needs the user's yes (the dialog opens when the work time is up)
        state["perm_pending"] = text.split("\n")[0]
    elif os.environ.get("FAKE_TOOL"):
        state["tool_at"] = time.time() + 0.5  # after the UserPromptSubmit hook has landed (hooks run side by side)


def answer_permission():
    c = state["choice"]
    if os.environ.get("FAKE_LOG"):
        with open(os.environ["FAKE_LOG"], "a", encoding="utf-8") as f:
            f.write(json.dumps({"dialog": "permission", "choice": c + 1}) + "\n")
    if os.environ.get("FAKE_NEXT") and not state.get("nexted"):  # a queued second tool call: its dialog takes the first one's place
        state.update(mode="permission", choice=0, nexted=True, perm_text=os.environ["FAKE_NEXT"], dirty=True)
        return
    state["mode"] = "idle"
    if c < len(PERM_OPTS) - 1:
        state["busy_until"] = time.time() + WORK
    else:
        state["last"].append("⎿  Interrupted · What should Claude do instead?")


def finish_turn():
    state["busy_until"] = 0.0
    state["last"].append("⏺ answered %d lines" % state.pop("pending_answer", 1))
    seen = [("%s %s %dB" % (im["kind"], "x".join(map(str, im["size"])) if im.get("size") else "?", im["bytes"])) for im in state.pop("pending_images", []) if "bytes" in im]
    if seen:
        state["last"].append("⏺ I see: " + "; ".join(seen))
    if TRANSCRIPT and any(os.environ.get(k) for k in ("FAKE_SESSIONS", "FAKE_TOOLS", "FAKE_MODEL", "FAKE_REPLY")):
        with open(TRANSCRIPT, "a") as f:
            if os.environ.get("FAKE_TOOLS"):  # a turn as claude writes it: some words and a tool call, the tool's result, then the answer
                tid = "toolu_" + uuid.uuid4().hex[:12]
                f.write(answer({"type": "assistant", "uuid": str(uuid.uuid4()), "message": {"role": "assistant", "stop_reason": "tool_use", "content": [{"type": "thinking", "thinking": "plan"}, {"type": "text", "text": "Let me look at the folder."}, {"type": "tool_use", "id": tid, "name": "Bash", "input": {"command": "ls -la src", "description": "list the sources"}}]}}))
                f.write(json.dumps({"type": "user", "uuid": str(uuid.uuid4()), "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tid, "content": "total 8\nmain.rs\nlib.rs\nAPI_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789"}]}}) + "\n")
            f.write(answer({"type": "assistant", "uuid": str(uuid.uuid4()), "message": {"role": "assistant", "stop_reason": "end_turn", "content": [{"type": "text", "text": os.environ.get("FAKE_REPLY") or "done" + (" (I see: " + "; ".join(seen) + ")" if seen else "")}]}}))
    hook("Stop")


def on_bytes(data, final=False):
    global draft, stash
    if data:
        log_raw(data)
    pending = state.setdefault("pending_in", b"") + data
    state["pending_in"] = b""
    while pending:
        if pending.startswith(b"\x1b[200~"):
            state["pasting"], pending = True, pending[6:]
        elif pending.startswith(b"\x1b[201~"):
            state["pasting"], pending = False, pending[6:]
        elif not final and any(m.startswith(pending) for m in (b"\x1b[200~", b"\x1b[201~", b"\x1b[B", b"\x1b[A", b"\x1b[C", b"\x1b[D", b"\x1b[3~")) and len(pending) < 6:
            state["pending_in"] = pending
            break
        elif pending.startswith(b"\x1b[3~") and not state.get("pasting"):  # Delete, with the cursor at the end: nothing to delete
            pending = pending[4:]
        elif pending.startswith(b"\x1b\r") and not state.get("pasting") and state["mode"] != "trust":  # Shift/Alt+Enter: a newline in the draft
            draft += b"\r"
            pending = pending[2:]
        elif pending[:2] == b"\x1b[" and pending[2:3] in (b"A", b"B", b"C", b"D"):
            if state["mode"] == "model":
                menu_key(pending[2:3])
            elif state["mode"] == "confirm":
                state["choice"] = 1 if pending[2:3] == b"B" else 0
            elif state["mode"] == "trust":
                state["choice"] = 1 if pending[2:3] == b"B" else 0
            elif state["mode"] in ("owner1", "owner2"):
                state["choice"] = min(2 if state["mode"] == "owner1" else 1, max(0, state["choice"] + (1 if pending[2:3] == b"B" else -1)))
            elif state["mode"] == "permission":
                state["choice"] = min(len(PERM_OPTS) - 1, state["choice"] + 1) if pending[2:3] == b"B" else max(0, state["choice"] - 1)
            pending = pending[3:]
        else:
            ch, pending = pending[:1], pending[1:]
            pasting = state.get("pasting")
            if state["mode"] == "model":
                if not pasting:
                    menu_key(ch)
                continue
            if state["mode"] == "confirm":
                if ch == b"\r" and state["choice"] == 0:
                    apply_model()
                elif ch in (b"\r", b"\x1b", b"n"):
                    state["mode"] = "idle"
                continue
            if state["mode"] == "owner":
                continue
            if state["mode"] in ("owner1", "owner2"):
                # what reached the question: each answer, and anything else typed at it
                note({"sid": SID, "dialog": state["mode"], **({"choice": state["choice"]} if ch == b"\r" and not pasting else {"typed": ch.decode("latin-1")})})
                if ch == b"\r" and not pasting:
                    if state["mode"] == "owner1":
                        if state["choice"] == 0:
                            sys.exit(0)
                        if state["choice"] == 2:
                            state.update(mode="owner2", choice=1)  # the highlight is on "Go Back"
                    elif state["choice"] == 0:
                        state["mode"] = "idle"
                        session_start()
                    else:
                        state.update(mode="owner1", choice=0)
                continue
            if state["mode"] == "trust":
                if ch == b"\r" and not pasting:
                    if state["choice"] == 0:
                        sys.exit(1)
                    state["mode"] = "idle"
                    session_start()
                continue
            if state["mode"] == "permission":
                if ch == b"\x1b" and not pasting:
                    state["choice"] = len(PERM_OPTS) - 1
                    answer_permission()
                elif ch.isdigit() and 1 <= int(ch) <= len(PERM_OPTS):
                    state["choice"] = int(ch) - 1
                    answer_permission()
                elif ch == b"\r" and not pasting:
                    answer_permission()
                continue
            busy = time.time() < state["busy_until"]
            if ch == b"\x1b" and not pasting:
                if busy:  # the real claude sends no Stop when interrupted (P0)
                    state["busy_until"] = 0.0
                    state["last"].append("⎿  Interrupted · What should Claude do instead?")
                continue
            if ch in (b"\r", b"\n") and not pasting:
                if draft.strip():
                    submit()
            elif ch == b"\x13" and not pasting:
                if not os.environ.get("FAKE_NO_STASH"):
                    time.sleep(float(os.environ.get("FAKE_STASH_S", "0")))  # a claude slow to redraw
                    draft, stash = stash if not draft else b"", draft or b""
            elif ch == b"\x7f" and not pasting:
                if not os.environ.get("FAKE_NO_DELETE"):
                    draft = draft.decode("utf-8", "replace")[:-1].encode()
            elif ch == b"\x15" and not pasting:
                draft = b""
            elif pasting and ch == b"\r":
                draft += b"\r"
            else:
                draft += ch
    state["dirty"] = True


def on_winch(*_):
    state["dirty"] = True
    if os.environ.get("FAKE_WINCH"):  # one line per resize: tests count the SIGWINCHes a pane gets
        with open(os.environ["FAKE_WINCH"], "a") as f:
            f.write("%d %d\n" % size())


signal.signal(signal.SIGWINCH, on_winch)
if os.environ.get("FAKE_QUERIES"):
    sys.stdout.write("\x1b[c\x1b[>0q\x1b[?u\x1b[6n")
sys.stdout.write("\x1b[?2004h")
if os.environ.get("FAKE_MOUSE"):  # claude asks for every mouse event (1003) in SGR form (1006)
    sys.stdout.write("\x1b[?1003h\x1b[?1006h")
if MODE not in ("trust", "owner", "owner1"):
    session_start()
draw()
def relay():
    d, pane = os.environ.get("FAKE_RELAY"), os.environ.get("MASTER_AGENT_PANE")
    if not d or not pane:
        return
    req = os.path.join(d, pane + ".req")
    try:
        with open(req, "rb") as f:
            line = f.read()
    except OSError:
        return
    os.remove(req)
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(10)
        s.connect(os.environ["MASTER_AGENT_SOCK"])
        s.sendall(line + b"\n")
        reply = s.makefile("rb").readline()
    with open(req + ".tmp", "wb") as f:
        f.write(reply)
    os.rename(req + ".tmp", os.path.join(d, pane + ".reply"))


while True:
    relay()
    timeout = 0.05
    try:
        ready, _, _ = select.select([fd], [], [], timeout)
    except InterruptedError:
        ready = []
    if ready:
        data = os.read(fd, 65536)
        if not data:
            break
        on_bytes(data)
    elif state.get("pending_in"):  # a lone ESC: no more bytes came
        on_bytes(b"", final=True)
    if wakes and state["mode"] == "idle" and not state["busy_until"]:
        take_wake()
    if state.get("tool_at") and time.time() >= state["tool_at"]:
        del state["tool_at"]
        hook("PreToolUse", tool_name="Bash", tool_input={"command": os.environ["FAKE_TOOL"]})
    if state["busy_until"] and time.time() >= state["busy_until"]:
        if state.get("perm_pending"):
            state.update(mode="permission", choice=0, busy_until=0.0, perm_text=state.pop("perm_pending"), dirty=True)
            if os.environ.get("FAKE_TOOL"):
                state["perm_text"] = os.environ["FAKE_TOOL"]
                hook("PermissionRequest", tool_name="Bash", tool_input={"command": os.environ["FAKE_TOOL"]})
        else:
            finish_turn()
        state["dirty"] = True
    elif ANIMATE and state["busy_until"] and time.time() - state.get("anim", 0.0) >= 0.5:  # like claude's spinner: a busy claude keeps painting
        state["anim"] = time.time()
        state["dirty"] = True
    if state["dirty"]:
        state["dirty"] = False
        draw()
