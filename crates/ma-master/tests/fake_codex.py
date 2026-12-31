#!/usr/bin/env python3
"""Stand-in for Codex 0.179.0: its TUI as drawn on the real screens (fixtures/codex), its hooks as read from the profile named with
-p, its rollout file, and the app-server call that names hook hashes. Everything is logged so tests can check what really arrived.

Env: CODEX_HOME / HOME   where the profile and the sessions are
     FAKE_LOG            jsonl, one line per submitted message
     FAKE_ENV_DUMP       a file that gets {env, argv, cwd} at start
     FAKE_MODE           idle (default) | trust (the folder-trust dialog first) | approve (each turn asks to run a command)
     FAKE_WORK_S         seconds a turn takes (default 1)
     FAKE_ANSWER         the final message of a turn
     FAKE_APPROVED       a file that gets what the dialog was answered with (yes | no)
     FAKE_NO_EDITOR      Ctrl+G does nothing (as with a popup open, or the key rebound)
     FAKE_DEAF_ENTER     Enter is not taken"""
import fcntl
import json
import os
import re
import shlex
import select
import signal
import struct
import subprocess
import sys
import termios
import time
import tty

HOME = os.environ.get("CODEX_HOME") or os.path.join(os.path.expanduser("~"), ".codex")
if "--version" in sys.argv:
    print("codex-cli 0.179.0")
    sys.exit(0)

if sys.argv[1:] == ["app-server"]:
    events = re.findall(r"\[\[hooks\.(\w+)\]\]", open(os.path.join(HOME, "config.toml")).read())
    for line in sys.stdin:
        ask = json.loads(line)
        if ask.get("method") == "initialize":
            print(json.dumps({"id": ask["id"], "result": {}}), flush=True)
        elif ask.get("method") == "hooks/list":
            hooks = [{"eventName": e[0].lower() + e[1:], "currentHash": "sha256:fake-" + e} for e in events]
            print(json.dumps({"id": ask["id"], "result": {"data": [{"hooks": hooks}]}}), flush=True)
    sys.exit(0)

args = sys.argv[1:]
resume = args[:1] == ["resume"]
profile = os.path.join(os.path.realpath(HOME), args[args.index("-p") + 1] + ".config.toml")
SID = args[-1] if resume and not args[-1].startswith("-") else "01900000-0000-7000-8000-%012d" % os.getpid()
config = open(profile).read()
HOOKS = {}
for event, command in re.findall(r'\[\[hooks\.(\w+)\.hooks\]\][^\[]*?command = ("(?:[^"\\]|\\.)*"|\'[^\']*\'|""".*?""")', config, re.S):
    text = command[3:-3] if command.startswith('"""') else command[1:-1] if command[0] == "'" else json.loads(command)
    key = "%s:%s:0:0" % (profile, re.sub(r"(?<!^)(?=[A-Z])", "_", event).lower())
    if key in config:  # untrusted hooks do not run
        HOOKS[event] = text
if os.environ.get("FAKE_ENV_DUMP"):
    with open(os.environ["FAKE_ENV_DUMP"], "w") as f:
        json.dump({"env": dict(os.environ), "argv": sys.argv, "cwd": os.getcwd()}, f)
ROLLOUT = os.path.join(HOME, "sessions", "rollout-%s.jsonl" % SID)
os.makedirs(os.path.dirname(ROLLOUT), exist_ok=True)
WORK = float(os.environ.get("FAKE_WORK_S", "1"))
MODE = os.environ.get("FAKE_MODE", "idle")
# who started each turn (`task_started.turn_attribution.turn_trigger`): "user" for a typed prompt, e.g. "goal" for automation
TRIGGER = os.environ.get("FAKE_TRIGGER", "user")
TURN = {"n": 0, "id": ""}
fd = sys.stdin.fileno()
tty.setraw(fd)


def now():
    t = time.time()
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(t)) + ".%03dZ" % (int(t * 1000) % 1000)


def record(kind, payload):
    with open(ROLLOUT, "a") as f:
        f.write(json.dumps({"timestamp": now(), "type": kind, "payload": payload}) + "\n")


def item(it, turn_id="t"):
    record("event_msg", {"type": "item_completed", "turn_id": turn_id, "item": it})


def hook(event, **extra):
    if event not in HOOKS:
        return
    payload = {"session_id": SID, "transcript_path": ROLLOUT, "cwd": os.getcwd(), "hook_event_name": event, **extra}
    subprocess.run(HOOKS[event], shell=True, input=json.dumps(payload).encode(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


# the real one draws its box before it has read its settings, and takes nothing then
state = {"mode": "splash", "busy_until": 0.0, "last": [], "pick": 0, "dirty": True, "started": False, "loaded": time.time() + 0.8}
draft = b""
COMMAND = "printf 'one\\n' > out.txt"


def draw():
    r, c, _, _ = struct.unpack("HHHH", fcntl.ioctl(1, termios.TIOCGWINSZ, b"\0" * 8))
    rows, cols = r or 24, c or 80
    out = ["\x1b[?2026h\x1b[2J"]

    def put(row, text, sgr=""):
        if 1 <= row <= rows:
            out.append("\x1b[%d;1H%s%s\x1b[0m" % (row, sgr, text if "\x1b" in text else text[: max(cols - 1, 1)]))

    cursor = None
    if state["mode"] in ("trust", "approve"):
        lines = ["", "  Folder access", "  " + os.getcwd(), "", "  Trust this folder? Codex can read, edit, and run files here.", "",
                 "› 1. Trust and continue", "  2. Back to Agent Command Center", "", "  enter continue · esc back · ⌃c quit"] \
            if state["mode"] == "trust" else \
            ["", "  Would you like to run the following command?", "", "  Reason: writes a file", "", "  $ " + COMMAND, "",
             *["%s %s" % ("›" if state["pick"] == i else " ", o) for i, o in enumerate(("1. Yes, proceed (y)", "2. No, and tell Codex what to do differently (esc)"))],
             "", "  Press enter to confirm or esc to cancel"]
        for i, line in enumerate(lines):
            put(2 + i, line)
    else:
        put(1, "  >_ OpenAI Codex (v0.179.0)")
        put(2, "     " + os.getcwd())
        for i, line in enumerate(state["last"]):
            put(4 + i, line)
        text = draft.decode("utf-8", "replace").replace("\r", "\n")
        # a long paste is folded into one coloured element
        folded = len(text) > 1000
        width = max(cols - 6, 10)
        wrapped = [line[i: i + width] for line in text.split("\n") for i in range(0, max(len(line), 1), width)]
        shown = ["\x1b[36m[Pasted Content %d chars]\x1b[39m" % len(text)] if folded else wrapped
        top = rows - len(shown) - 4
        if time.time() < state["busy_until"]:
            put(top - 2, "• Working (3s • esc to interrupt)")
        put(top, "─" * cols)
        if draft:
            for i, line in enumerate(shown):
                put(top + 1 + i, ("› " if i == 0 else "  ") + line)
            cursor = (top + len(shown), 3 + len(shown[-1]))
        else:
            put(top + 1, "› ")
            out.append("\x1b[2mAsk Codex to do anything\x1b[0m")
            cursor = (top + 1, 3)
        put(top + len(shown) + 1, "─" * cols)
        if state["mode"] == "splash":
            put(top + len(shown) + 2, "  ? for shortcuts")
        else:
            put(top + len(shown) + 2, "  GPT-fake medium · " + os.getcwd())
            put(top + len(shown) + 3, "  ← for agents · ? for shortcuts")
    if cursor:
        out.append("\x1b[%d;%dH" % cursor)
    out.append("\x1b[?2026l")
    sys.stdout.write("".join(out))
    sys.stdout.flush()


def turn_context():
    sandbox = {"read-only": "read-only", "danger-full-access": "danger-full-access"}.get(args[args.index("-s") + 1], "workspace-write") if "-s" in args else "workspace-write"
    record("turn_context", {"model": args[args.index("-m") + 1] if "-m" in args else "gpt-fake", "effort": "medium", "approval_policy": "never" if "never" in args else "on-request",
                            "approvals_reviewer": "auto_review" if "--approve-for-me" in args else "user", "sandbox_policy": {"type": sandbox}})


def submit():
    global draft
    text = draft.decode("utf-8", "replace").replace("\r", "\n")
    with open(os.environ["FAKE_LOG"], "a", encoding="utf-8") as f:
        f.write(json.dumps({"text": text, "nbytes": len(draft), "sid": SID}, ensure_ascii=False) + "\n")
    draft = b""
    state["last"] = ["› " + text.split("\n")[0][:70]]
    state["busy_until"] = time.time() + 60
    draw()  # like the real one: it shows work at once, its hooks run behind that
    if not state["started"]:  # Codex says the session started with its first prompt
        state["started"] = True
        hook("SessionStart", source="resume" if resume else "startup")
    TURN["n"] += 1
    TURN["id"] = "turn-%d-%d" % (os.getpid(), TURN["n"])
    record("event_msg", {"type": "task_started", "turn_id": TURN["id"],
                         "turn_attribution": {"turn_id": TURN["id"], "turn_trigger": TRIGGER, "parent_turn_id": None, "initiating_agent_path": None, "root_turn_id": TURN["id"]}})
    turn_context()
    hook("UserPromptSubmit", prompt=text, turn_id=TURN["id"])
    item({"type": "UserMessage", "id": "u%f" % time.time(), "content": [{"type": "text", "text": text}]}, TURN["id"])
    state["busy_until"] = time.time() + WORK
    if MODE == "approve":
        state["mode"], state["busy_until"] = "approve", 0.0
        hook("PreToolUse", tool_name="Bash", tool_input={"command": COMMAND})
        hook("PermissionRequest", tool_name="Bash", tool_input={"command": COMMAND, "description": "writes a file"})


def finish_turn():
    state["busy_until"] = 0.0
    answer = os.environ.get("FAKE_ANSWER") or "all done"
    state["last"].append("• " + answer.split("\n")[0])
    item({"type": "AgentMessage", "id": "a%f" % time.time(), "content": [{"type": "Text", "text": answer}], "phase": "final_answer"})
    record("event_msg", {"type": "task_complete", "turn_id": "t", "last_agent_message": answer})
    hook("Stop", last_assistant_message=answer, stop_hook_active=False)


def answer(yes):
    state["mode"] = "idle"
    if os.environ.get("FAKE_APPROVED"):
        with open(os.environ["FAKE_APPROVED"], "w") as f:
            f.write("yes" if yes else "no")
    if yes:
        hook("PostToolUse", tool_name="Bash", tool_input={"command": COMMAND})
        state["busy_until"] = time.time() + WORK
    else:  # declined: the turn is interrupted, and there is no Stop
        state["last"].append("■ Conversation interrupted")
        record("event_msg", {"type": "turn_aborted", "reason": "interrupted"})
        hook("Interrupt")


def external_editor():
    """Ctrl+G: the draft goes to $VISUAL in a file; what it leaves there, its end trimmed, is the draft."""
    global draft
    if os.environ.get("FAKE_NO_EDITOR"):
        return
    folder = os.path.join(HOME, "editor")
    os.makedirs(folder, exist_ok=True)
    path = os.path.join(folder, "draft.md")
    with open(path, "wb") as f:
        f.write(draft.replace(b"\r", b"\n"))
    command = os.environ.get("VISUAL") or os.environ.get("EDITOR")
    if command and subprocess.run(shlex.split(command) + [path]).returncode == 0:
        with open(path, "rb") as f:
            draft = f.read().decode("utf-8", "replace").rstrip().replace("\n", "\r").encode()
    else:
        state["last"].append("■ Failed to open editor")


def on_bytes(data, final=False):
    global draft
    pending = state.pop("pending_in", b"") + data
    while pending:
        if pending.startswith(b"\x1b[200~"):
            state["pasting"], pending = True, pending[6:]
        elif pending.startswith(b"\x1b[201~"):
            state["pasting"], pending = False, pending[6:]
        elif not final and any(m.startswith(pending) for m in (b"\x1b[200~", b"\x1b[201~", b"\x1b[3~")) and len(pending) < 6:
            state["pending_in"] = pending
            break
        elif pending.startswith(b"\x1b[3~"):  # Delete, with the cursor at the end: nothing to delete
            pending = pending[4:]
        elif state["mode"] == "approve" and pending[:3] in (b"\x1b[A", b"\x1b[B"):
            state["pick"], pending = int(pending[2:3] == b"B"), pending[3:]
        else:
            ch, pending = pending[:1], pending[1:]
            pasting = state.get("pasting")
            if state["mode"] == "splash":
                continue
            if state["mode"] == "trust":
                if ch == b"\r" and not pasting:
                    state["mode"] = "idle"
                continue
            if state["mode"] == "approve":
                if not pasting and ch == b"\r":
                    answer(state["pick"] == 0)
                elif not pasting and ch == b"y":
                    answer(True)
                elif not pasting and ch == b"\x1b" and not pending:
                    answer(False)
                continue
            if ch == b"\x1b" and not pasting:
                if time.time() < state["busy_until"]:
                    state["busy_until"] = 0.0
                    record("event_msg", {"type": "turn_aborted", "reason": "interrupted"})
                    hook("Interrupt")
                continue
            if ch in (b"\r", b"\n") and not pasting:
                if draft.strip() and not os.environ.get("FAKE_DEAF_ENTER"):
                    submit()
            elif ch == b"\x07" and not pasting:
                external_editor()
            elif ch == b"\x7f" and not pasting:
                draft = draft.decode("utf-8", "replace")[:-1].encode()
            elif ch == b"\x15" and not pasting:
                draft = b""
            else:
                draft += ch
    state["dirty"] = True


signal.signal(signal.SIGWINCH, lambda *a: state.__setitem__("dirty", True))
sys.stdout.write("\x1b[?2004h")
draw()
while True:
    try:
        ready, _, _ = select.select([fd], [], [], 0.05)
    except InterruptedError:
        ready = []
    if ready:
        data = os.read(fd, 65536)
        if not data:
            break
        on_bytes(data)
    elif state.get("pending_in"):
        on_bytes(b"", final=True)
    if state["mode"] == "splash" and time.time() >= state["loaded"]:
        state["mode"], state["dirty"] = "trust" if MODE == "trust" else "idle", True
    if state["busy_until"] and time.time() >= state["busy_until"]:
        finish_turn()
        state["dirty"] = True
    if state["dirty"]:
        state["dirty"] = False
        draw()
