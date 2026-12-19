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
     FAKE_ANIMATE=1  repaint twice a second while a turn runs (a silent busy pane is healed to idle after 2 s)
     FAKE_QUERIES=1  send DA1, XTVERSION, kitty and CPR queries at start
     FAKE_SOURCE=x   the "source" of the SessionStart hook (default: resume with --resume / --continue, else startup)
     FAKE_IGNORE_INITIAL=1  a SessionStart hook's initialUserMessage starts no turn (what the real 2.1.352 does when interactive)
     FAKE_HOOKS=1    run the hooks of the --settings JSON argument like claude does (stdin JSON payload)
     FAKE_TRANSCRIPT a file that grows on every submit (the transcript)
     FAKE_EXIT_CODE  status of /exit (default 0)
     FAKE_ARGV       a file that gets the argument list (json, one line) of every start; --resume / --session-id X sets the session id
     FAKE_WINCH      a file that gets one line (rows cols) per SIGWINCH
     FAKE_SESSIONS   a folder of started sessions: `--resume X` of an unknown X prints "No conversation found with session ID" and exits 1. Also switches
                     the transcript on (~/.claude/projects/fake/<session id>.jsonl unless FAKE_TRANSCRIPT): a user record with a uuid per submit, an
                     assistant end_turn record when the turn ends (a turn cut by SIGTERM has none)
     FAKE_BUSY_FOOTER=1 while a turn runs, "esc to interrupt" opens the footer line (a narrow pane would cut it off and read as idle)
     FAKE_LINKS=1    lines of links under the header: an OSC 8 link, an OSC 8 file: link to the cwd and one to /etc/hosts, a plain URL, and one URL claude-style (an OSC 8 per row, the same id and the whole URI on each)
     FAKE_MOUSE=1    ask for mouse reports (1003 + 1006) like claude does
     FAKE_IMAGES=1   like claude with an image path in the prompt: every absolute path to a png / jpg / gif / webp in a submitted message is opened and described
                     ({"images": [{path, bytes, kind, size}]} on that message's FAKE_LOG line; the transcript record gets an image block; the answer says what it saw)
     FAKE_CFG_DIR    a folder with <basename of the cwd>.json = {"mode": ..., "work_s": ...}: one fake claude per folder behaves differently"""
import fcntl
import json
import re
import os
import select
import signal
import struct
import subprocess
import sys
import termios
import time
import tty
import uuid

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
    except OSError:
        pass
SID = "00000000-0000-4000-8000-%012d" % os.getpid()
for _flag in ("--resume", "--session-id"):  # like claude: the session id it was told to use (a restart resumes the same one)
    if _flag in sys.argv[:-1]:
        SID = sys.argv[sys.argv.index(_flag) + 1]
TRANSCRIPT = os.environ.get("FAKE_TRANSCRIPT") or (os.path.join(os.path.expanduser("~"), ".claude", "projects", "fake", SID + ".jsonl") if os.environ.get("FAKE_SESSIONS") else "")
if TRANSCRIPT:
    os.makedirs(os.path.dirname(TRANSCRIPT), exist_ok=True)
if os.environ.get("FAKE_ARGV"):  # one json line per start: what the window launched this claude with
    with open(os.environ["FAKE_ARGV"], "a") as _f:
        _f.write(json.dumps(sys.argv[1:]) + "\n")
if os.environ.get("FAKE_SESSIONS"):  # a session exists once it was started; --resume of one that does not is what claude refuses
    os.makedirs(os.environ["FAKE_SESSIONS"], exist_ok=True)
    _known = os.path.join(os.environ["FAKE_SESSIONS"], SID)
    if "--resume" in sys.argv[:-1] and not os.path.exists(_known):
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


def size():
    r, c, _, _ = struct.unpack("HHHH", fcntl.ioctl(1, termios.TIOCGWINSZ, b"\0" * 8))
    return r or 24, c or 80


def hook(event, **extra):
    """Run the hooks of the --settings JSON. A SessionStart hook's stdout may carry hookSpecificOutput.initialUserMessage: like claude,
    that is the first message of the session (submitted once the input box is up). Returns it, or None."""
    first = None
    for group in HOOKS.get(event, []):
        for h in group.get("hooks", []):
            payload = {"session_id": SID, "transcript_path": TRANSCRIPT, "cwd": os.getcwd(),
                       "hook_event_name": event, **extra}
            if event == "SessionStart":
                try:
                    out = subprocess.run(h["command"], shell=True, input=json.dumps(payload).encode(), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=10).stdout
                    first = first or json.loads(out.decode() or "{}").get("hookSpecificOutput", {}).get("initialUserMessage")
                except (OSError, ValueError, subprocess.SubprocessError):
                    pass
                continue
            p = subprocess.Popen(h["command"], shell=True, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                p.stdin.write(json.dumps(payload).encode())
                p.stdin.close()
            except OSError:
                pass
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
    if state["mode"] == "permission":
        top = rows - 11
        put(top, "─" * cols)
        put(top + 1, " Bash command")
        put(top + 2, " " + state.get("perm_text", "")[:60])
        put(top + 4, " Do you want to proceed?")
        for i, o in enumerate(PERM_OPTS):
            put(top + 5 + i, " " + ("❯ " if state["choice"] == i else "  ") + "%d. %s" % (i + 1, o))
        put(top + 10, " tab to amend · ctrl+x r to report unwanted prompt · esc to cancel")
        out.append("\x1b[?2026l")
        sys.stdout.write("".join(out))
        sys.stdout.flush()
        return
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


def submit():
    global draft
    raw = draft
    draft = b""
    text = raw.decode("utf-8", "replace").replace("\r", "\n")
    images = []
    if os.environ.get("FAKE_IMAGES"):
        images = [describe_image(m.group(1).replace("\\ ", " ")) for m in IMAGE_PATH.finditer(text)]
        state["pending_images"] = images
    entry = {"text": text, "nbytes": len(raw), "sid": SID}
    if images:
        entry["images"] = images
    with open(os.environ["FAKE_LOG"], "a", encoding="utf-8") as f:
        f.write(json.dumps(entry, ensure_ascii=False) + "\n")
    if TRANSCRIPT:
        content = text
        if images:  # the path becomes a chip and the picture a block of the message, as claude records a pasted image
            shown = text
            for n, im in enumerate(images, 1):
                shown = shown.replace(im["path"].replace(" ", "\\ "), "[Image #%d]" % n)
            content = [{"type": "text", "text": shown}] + [{"type": "image", "source": {"type": "base64", "media_type": "image/" + im.get("kind", "png")}} for im in images]
        with open(TRANSCRIPT, "a") as f:
            f.write(json.dumps({"type": "user", "uuid": str(uuid.uuid4()), "len": len(raw), "message": {"role": "user", "content": content}}) + "\n")
    if text.strip() == "/exit":
        hook("SessionEnd")
        sys.exit(int(os.environ.get("FAKE_EXIT_CODE", "0")))
    hook("UserPromptSubmit", prompt=text[:50])
    state["last"] = ["❯ " + text.split("\n")[0][:80]]
    state["busy_until"] = time.time() + WORK
    state["pending_answer"] = len(text.split("\n"))
    state["note"] = ""
    if MODE == "permission":  # the turn works for a moment, then the tool call needs the user's yes (the dialog opens when the work time is up)
        state["perm_pending"] = text.split("\n")[0]


def answer_permission():
    c = state["choice"]
    if os.environ.get("FAKE_LOG"):
        with open(os.environ["FAKE_LOG"], "a", encoding="utf-8") as f:
            f.write(json.dumps({"dialog": "permission", "choice": c + 1}) + "\n")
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
    if TRANSCRIPT and (os.environ.get("FAKE_SESSIONS") or os.environ.get("FAKE_TOOLS")):
        with open(TRANSCRIPT, "a") as f:
            if os.environ.get("FAKE_TOOLS"):  # a turn as claude writes it: some words and a tool call, the tool's result, then the answer
                tid = "toolu_" + uuid.uuid4().hex[:12]
                f.write(json.dumps({"type": "assistant", "uuid": str(uuid.uuid4()), "message": {"role": "assistant", "stop_reason": "tool_use", "content": [{"type": "thinking", "thinking": "plan"}, {"type": "text", "text": "Let me look at the folder."}, {"type": "tool_use", "id": tid, "name": "Bash", "input": {"command": "ls -la src", "description": "list the sources"}}]}}) + "\n")
                f.write(json.dumps({"type": "user", "uuid": str(uuid.uuid4()), "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tid, "content": "total 8\nmain.rs\nlib.rs\nAPI_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789"}]}}) + "\n")
            f.write(json.dumps({"type": "assistant", "uuid": str(uuid.uuid4()), "message": {"role": "assistant", "stop_reason": "end_turn", "content": [{"type": "text", "text": "done" + (" (I see: " + "; ".join(seen) + ")" if seen else "")}]}}) + "\n")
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
        elif not final and any(m.startswith(pending) for m in (b"\x1b[200~", b"\x1b[201~", b"\x1b[B", b"\x1b[A")) and len(pending) < 6:
            state["pending_in"] = pending
            break
        elif pending.startswith(b"\x1b\r") and not state.get("pasting") and state["mode"] != "trust":  # Shift/Alt+Enter: a newline in the draft
            draft += b"\r"
            pending = pending[2:]
        elif pending.startswith(b"\x1b[B") or pending.startswith(b"\x1b[A"):
            if state["mode"] == "trust":
                state["choice"] = 1 if pending[2:3] == b"B" else 0
            elif state["mode"] == "permission":
                state["choice"] = min(len(PERM_OPTS) - 1, state["choice"] + 1) if pending[2:3] == b"B" else max(0, state["choice"] - 1)
            pending = pending[3:]
        else:
            ch, pending = pending[:1], pending[1:]
            pasting = state.get("pasting")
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
if MODE != "trust":
    session_start()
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
    if state["busy_until"] and time.time() >= state["busy_until"]:
        if state.get("perm_pending"):
            state.update(mode="permission", choice=0, busy_until=0.0, perm_text=state.pop("perm_pending"), dirty=True)
        else:
            finish_turn()
        state["dirty"] = True
    elif ANIMATE and state["busy_until"] and time.time() - state.get("anim", 0.0) >= 0.5:  # like claude's spinner: a busy claude keeps painting
        state["anim"] = time.time()
        state["dirty"] = True
    if state["dirty"]:
        state["dirty"] = False
        draw()
