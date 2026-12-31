#!/usr/bin/env python3
"""Stand-in for the interactive claude TUI, built from the real 2.1.348 screens captured in P0 (fixtures/screens).
Bracketed paste on; a "❯<NBSP>" input box (dim placeholder when empty, cursor after the draft); Enter submits;
"esc to interrupt" in the bottom line while it works; Esc interrupts WITHOUT a Stop hook (as the real one);
/exit quits. Everything is logged so tests can check what really arrived.

Env: FAKE_LOG        jsonl, one line per submitted message: {"text": ..., "nbytes": N}
     FAKE_RAW        every byte read from stdin, appended (proves nothing was typed into a dialog)
     FAKE_MODE       idle (default) | trust (the folder-trust dialog first) | question (each turn asks an AskUserQuestion; Enter answers it)
     FAKE_WORK_S     seconds a turn takes (default 1)
     FAKE_AFTER_ANSWER_S  a question answered with Enter leaves the turn running this long (default: it ends at once)
     FAKE_QUERIES=1  send DA1, XTVERSION, kitty and CPR queries at start
     FAKE_SOURCE=x   the "source" of the SessionStart hook (default startup; startup and clear make the window ask for master_start)
     FAKE_WAKE       what a background hook (asyncRewake) that exits 2 does: "batch" (default) wakes claude, mid-turn after FAKE_BATCH_S (default 0.3)
                     as between two tool calls; "lost" nothing; logged like a submitted message, with "woken": true
     FAKE_HOOKS=1    run the hooks of the --settings JSON argument like claude does (stdin JSON payload)
     FAKE_TRANSCRIPT the transcript (default ~/.claude/projects/fake/<session id>.jsonl, the id from --session-id/--resume):
                     a user record on every submit, an assistant end_turn record (FAKE_ANSWER) when the turn ends
     FAKE_TOOLS      comma-separated tool names: before that record, an assistant tool_use record for each
     FAKE_ENV_DUMP   a file that gets {env, argv, cwd} at start
     FAKE_DRAFT_FILE when this file exists its content is typed into the input box (no Enter) and the file removed
     FAKE_EXIT_CODE  status of /exit (default 0)
     FAKE_APPCURSOR=1 ask for application cursor keys (DECCKM) at start, as claude does: arrows then arrive as ESC O A/B
     FAKE_START_S    seconds the screen stays blank before the first draw and typed input is dropped (a resumed session loading)
     FAKE_SESSIONS   a folder of started sessions: `--resume X` of an unknown X prints "No conversation found with session ID" and exits 1"""
import fcntl
import json
import os
import select
import signal
import struct
import subprocess
import sys
import termios
import threading
import time
import tty
import uuid

os.environ.pop("CLAUDE_CODE_EXECPATH", None)  # the hooks must never ask the real claude the tests may run under who it is

# `auth status`, as claude answers it: a token in the environment signs in whatever the config folder holds, else its fake-account.json
if sys.argv[-2:] == ["auth", "status"]:
    _dir = os.environ.get("CLAUDE_CONFIG_DIR") or os.path.join(os.path.expanduser("~"), ".claude")
    _who = {"loggedIn": False}
    if os.environ.get("CLAUDE_CODE_OAUTH_TOKEN"):
        _who = {"loggedIn": True, "orgId": "org-token", "email": "token@example.com"}
    elif os.path.exists(os.path.join(_dir, "fake-account.json")):
        with open(os.path.join(_dir, "fake-account.json")) as _f:
            _who = json.load(_f)
    _who["configDirectory"] = _dir
    print(json.dumps(_who))
    sys.exit(0 if _who["loggedIn"] else 1)

fd = sys.stdin.fileno()
tty.setraw(fd)
MODE = os.environ.get("FAKE_MODE", "idle")
WORK = float(os.environ.get("FAKE_WORK_S", "1"))
SID = "00000000-0000-4000-8000-%012d" % os.getpid()
for _flag in ("--session-id", "--resume"):  # like claude: the session id is the one the skill passed
    if _flag in sys.argv:
        SID = sys.argv[sys.argv.index(_flag) + 1]
if os.environ.get("FAKE_SESSIONS"):  # a session exists once it was started; --resume of one that does not is what claude refuses
    os.makedirs(os.environ["FAKE_SESSIONS"], exist_ok=True)
    _known = os.path.join(os.environ["FAKE_SESSIONS"], SID)
    if "--resume" in sys.argv[:-1] and not os.path.exists(_known):
        sys.stdout.write("No conversation found with session ID: %s\r\n" % SID)
        sys.stdout.flush()
        sys.exit(1)
    open(_known, "a").close()

TRANSCRIPT = os.environ.get("FAKE_TRANSCRIPT") or os.path.join(os.path.expanduser("~"), ".claude", "projects", "fake", SID + ".jsonl")
os.makedirs(os.path.dirname(TRANSCRIPT), exist_ok=True)
if os.environ.get("FAKE_ENV_DUMP"):
    with open(os.environ["FAKE_ENV_DUMP"], "w") as _f:
        json.dump({"env": dict(os.environ), "argv": sys.argv, "cwd": os.getcwd()}, _f)
NBSP = " "
HOOKS = {}
if os.environ.get("FAKE_HOOKS") and "--settings" in sys.argv:
    HOOKS = json.loads(sys.argv[sys.argv.index("--settings") + 1]).get("hooks", {})


def size():
    r, c, _, _ = struct.unpack("HHHH", fcntl.ioctl(1, termios.TIOCGWINSZ, b"\0" * 8))
    return r or 24, c or 80


def hook(event, **extra):
    for group in HOOKS.get(event, []):
        for h in group.get("hooks", []):
            wakes = h.get("asyncRewake")
            p = subprocess.Popen(h["command"], shell=True, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE if wakes else subprocess.DEVNULL)
            if wakes:
                threading.Thread(target=wait_wake, args=(event, p, h.get("rewakeSummary", "Stop hook feedback")), daemon=True).start()
            payload = {"session_id": SID, "transcript_path": TRANSCRIPT, "cwd": os.getcwd(),
                       "hook_event_name": event, **extra}
            try:
                p.stdin.write(json.dumps(payload).encode())
                p.stdin.close()
            except OSError:
                pass
            if event == "UserPromptSubmit" and not wakes:
                p.wait()  # claude waits for it, before it writes the prompt down


wakes = []  # (time, text, the line it shows) of background hooks that exited 2
quick = 0  # of them, in a row, those that ended soon after they started: like claude, the 9th wakes nobody
kept = []  # and its words come with the next prompt


def wait_wake(event, p, summary):
    global quick
    started = time.time()
    err = p.stderr.read().decode("utf-8", "replace")
    if p.wait() == 2 and os.environ.get("FAKE_WAKE") != "lost":
        quick = quick + 1 if time.time() - started < 4 else 0
        (kept if quick > 8 else wakes).append((time.time(), "<task-notification>\n<summary>%s</summary>\n</task-notification>\n<system-reminder>\n"
                      'Stop hook blocking error from command "%s": %s\n\n</system-reminder>' % (summary, event, err), summary))


def take_wake():
    """Between two tool calls, or at once when idle: the input box is not touched."""
    busy = state["busy_until"] > 0
    if not wakes or state["mode"] != "idle" or (busy and time.time() - wakes[0][0] < float(os.environ.get("FAKE_BATCH_S", "0.3"))):
        return
    _, text, summary = wakes.pop(0)
    with open(os.environ["FAKE_LOG"], "a", encoding="utf-8") as f:
        f.write(json.dumps({"text": text, "nbytes": 0, "sid": SID, "woken": True, "busy": busy, "draft": draft.decode("utf-8", "replace")}, ensure_ascii=False) + "\n")
    hook("UserPromptSubmit", prompt=text)
    state["last"].append("⏺ " + summary)
    if not busy:
        state["busy_until"] = time.time() + WORK
        state["text"] = text
    state["dirty"] = True


def log_raw(data):
    if os.environ.get("FAKE_RAW"):
        with open(os.environ["FAKE_RAW"], "ab") as f:
            f.write(data)


state = {"mode": "trust" if MODE == "trust" else "idle", "choice": 0, "busy_until": 0.0, "last": [], "note": "", "dirty": True}
draft = b""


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
    if state["mode"] == "question":
        for i, line in enumerate(["─" * cols, "  Ask · Database", "", "  Which database?", "", "  ❯ 1. Postgres", "    2. SQLite", "",
                                  "  ↑/↓ to navigate · enter to select · esc to cancel"]):
            put(4 + i, line)
        out.append("\x1b[?2026l")
        sys.stdout.write("".join(out))
        sys.stdout.flush()
        return
    put(1, " ▐▛███▛█   Claude Code v2.1.348 (fake)")
    put(2, "▝▜██████▀  Sonnet 5.5 with high effort")
    put(3, " ▝▝   ▝▝   " + os.getcwd())
    r = 5
    for line in state["last"]:
        put(r, line)
        r += 1
    text = draft.decode("utf-8", "replace")
    if len(draft) > 2000:
        shown = ["[Pasted text +%d lines]" % (text.count("\r") + text.count("\n") + 1)]
    else:
        shown = text.replace("\r", "\n").split("\n")
    n = len(shown)
    top = rows - (n + 5)
    busy = time.time() < state["busy_until"]
    if busy:
        put(top - 1, "✶ Working… (3s · esc to interrupt)")
    elif state["note"]:
        put(top - 1, state["note"], "\x1b[2m")
    put(top, "─" * cols)
    for i, l in enumerate(shown):
        if i == 0 and not draft:
            put(top + 1, "❯" + NBSP, "")
            out.append('\x1b[2mTry "edit <filepath> to…"\x1b[0m')
        else:
            put(top + 1 + i, ("❯" + NBSP if i == 0 else "  ") + l)
    put(top + n + 1, "─" * cols)
    put(top + n + 2, "  ➜  proj  ⎇ main  ◆ Sonnet 5.5  ⚡high")
    put(top + n + 3, "  v2.1.348  ◇ Concise")
    put(top + n + 4, "  ⏵⏵ bypass permissions on (shift+tab to cycle)" + (" · esc to interrupt" if busy else "") + " · ← for agents")
    if draft:
        out.append("\x1b[%d;%dH" % (top + n, 3 + len(shown[-1])))
    else:
        out.append("\x1b[%d;3H" % (top + 1))
    out.append("\x1b[?2026l")
    sys.stdout.write("".join(out))
    sys.stdout.flush()


def submit():
    global draft
    raw = draft
    draft = b""
    text = raw.decode("utf-8", "replace").replace("\r", "\n")
    with open(os.environ["FAKE_LOG"], "a", encoding="utf-8") as f:
        f.write(json.dumps({"text": text, "nbytes": len(raw), "sid": SID}, ensure_ascii=False) + "\n")
    state["text"] = text
    wakes.extend(kept)
    kept.clear()
    if text.strip() == "/exit":
        hook("SessionEnd")
        sys.exit(int(os.environ.get("FAKE_EXIT_CODE", "0")))
    hook("UserPromptSubmit", prompt=text if os.environ.get("FAKE_FULL_PROMPT") else text[:50])  # the real claude gives the whole prompt
    with open(TRANSCRIPT, "a") as f:
        f.write(json.dumps({"type": "user", "uuid": str(uuid.uuid4()), "origin": {"kind": "human"}, "message": {"role": "user", "content": text}}) + "\n")
    state["last"] = ["❯ " + text.split("\n")[0][:80]]
    state["busy_until"] = time.time() + WORK
    state["pending_answer"] = len(text.split("\n"))
    state["note"] = ""
    if MODE == "question":
        state["mode"], state["busy_until"] = "question", 0.0
        hook("PermissionRequest", tool_name="AskUserQuestion", tool_input={"questions": [{"question": "Which database?", "options": [{"label": "Postgres"}, {"label": "SQLite"}]}]})


def finish_turn():
    state["busy_until"] = 0.0
    state["last"].append("⏺ answered %d lines" % state.pop("pending_answer", 1))
    answer = os.environ.get("FAKE_ANSWER") or "answer to: " + state.get("text", "").split("\n")[0][:60]
    if os.environ.get("FAKE_API_ERROR"):  # the real claude: the error as its last row, then StopFailure and no Stop
        error = "API Error: Server error mid-response. The response above may be incomplete."
        state["last"].append("⏺ " + error)
        with open(TRANSCRIPT, "a") as f:
            f.write(json.dumps({"type": "assistant", "isApiErrorMessage": True, "error": "server_error", "message": {
                "role": "assistant", "model": "<synthetic>", "stop_reason": "stop_sequence", "content": [{"type": "text", "text": error}]}}) + "\n")
        return hook("StopFailure", error="server_error", last_assistant_message=error)
    with open(TRANSCRIPT, "a") as f:
        for name in filter(None, os.environ.get("FAKE_TOOLS", "").split(",")):
            f.write(json.dumps({"type": "assistant", "message": {"role": "assistant", "stop_reason": "tool_use",
                                                                 "content": [{"type": "tool_use", "name": name, "input": {}}]}}) + "\n")
        f.write(json.dumps({"type": "assistant", "message": {"role": "assistant", "stop_reason": "end_turn",
                                                              "content": [{"type": "text", "text": answer}]}}) + "\n")
    hook("Stop")


def on_bytes(data, final=False):
    global draft
    if data:
        log_raw(data)
    pending = state.setdefault("pending_in", b"") + data
    state["pending_in"] = b""
    while pending:
        if pending.startswith(b"\x1b[200~"):
            state["pasting"], pending = True, pending[6:]
        elif pending.startswith(b"\x1b[201~"):
            state["pasting"], pending = False, pending[6:]
        elif not final and any(m.startswith(pending) for m in (b"\x1b[200~", b"\x1b[201~", b"\x1b[B", b"\x1b[A", b"\x1bOB", b"\x1bOA")) and len(pending) < 6:
            state["pending_in"] = pending
            break
        elif pending[:3] in (b"\x1b[B", b"\x1b[A", b"\x1bOB", b"\x1bOA"):
            if state["mode"] == "trust":
                state["choice"] = 1 if pending[2:3] == b"B" else 0
            pending = pending[3:]
        else:
            ch, pending = pending[:1], pending[1:]
            pasting = state.get("pasting")
            if state["mode"] == "trust":
                if ch == b"\r" and not pasting:
                    if state["choice"] == 0:
                        sys.exit(1)
                    state["mode"] = "idle"
                    hook("SessionStart", source=os.environ.get("FAKE_SOURCE", "startup"))
                continue
            if state["mode"] == "question":
                if ch == b"\r" and not pasting:
                    state["mode"] = "idle"
                    if os.environ.get("FAKE_AFTER_ANSWER_S"):  # the answered turn goes on, as claude's does after an approval
                        state["busy_until"] = time.time() + float(os.environ["FAKE_AFTER_ANSWER_S"])
                    else:
                        finish_turn()
                elif ch == b"\x1b" and not pasting and not pending:  # declined: the turn is interrupted, so no Stop
                    state["mode"] = "idle"
                    state["last"].append("⎿  Interrupted · What should Claude do instead?")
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
            elif ch == b"\x15" and not pasting:
                draft = b""
            elif pasting and ch == b"\r":
                draft += b"\r"
            else:
                draft += ch
    state["dirty"] = True


signal.signal(signal.SIGWINCH, lambda *a: state.__setitem__("dirty", True))
if os.environ.get("FAKE_QUERIES"):
    sys.stdout.write("\x1b[c\x1b[>0q\x1b[?u\x1b[6n")
sys.stdout.write("\x1b[?2004h")
if os.environ.get("FAKE_APPCURSOR"):
    sys.stdout.write("\x1b[?1h")
if MODE != "trust":
    hook("SessionStart", source=os.environ.get("FAKE_SOURCE", "startup"))
_until = time.time() + float(os.environ.get("FAKE_START_S", "0"))
while time.time() < _until:  # still loading: input typed now is lost, as in the real claude
    if select.select([fd], [], [], 0.05)[0]:
        os.read(fd, 65536)
draw()
while True:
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
    if os.environ.get("FAKE_DRAFT_FILE") and os.path.exists(os.environ["FAKE_DRAFT_FILE"]):  # the user typed something
        with open(os.environ["FAKE_DRAFT_FILE"], "rb") as _f:
            draft = _f.read()
        os.remove(os.environ["FAKE_DRAFT_FILE"])
        state["dirty"] = True
    take_wake()
    if state["busy_until"] and time.time() >= state["busy_until"]:
        finish_turn()
        state["dirty"] = True
    if state["dirty"]:
        state["dirty"] = False
        draw()
