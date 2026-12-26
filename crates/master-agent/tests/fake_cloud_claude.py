#!/usr/bin/env python3
"""A stand-in for `claude --cloud` (create, in a terminal, with the folder-trust question) and `claude -p --cloud <id>` (follow-up)."""
import json, os, subprocess, sys, termios, time, tty

SID = "session_01TESTabcdefgh12345"
argv = sys.argv[1:]


def note(**kw):
    with open(os.environ["FAKE_LOG"], "a") as f:
        f.write(json.dumps(kw) + "\n")


if "-p" in argv:
    text = sys.stdin.read()
    note(send=text, argv=argv)
    fail = os.path.exists(os.environ["FAKE_LOG"] + ".fail")
    print(json.dumps({"ok": not fail, "session_id": SID, **({"error": "session is archived"} if fail else {})}))
    sys.exit(1 if fail else 0)


def git(*a):
    return subprocess.run(["git", *a], capture_output=True, text=True).stdout


note(create=argv, cwd=os.getcwd(), files=sorted(os.listdir(".")), history=git("log", "--all", "--format=%s"), status=git("status", "--porcelain"))


def ask(cursor):
    rows = ["No, exit", "Yes, I trust this folder"]
    sys.stdout.write("\x1b[2J\x1b[H Trust this folder?\r\n\r\n " + os.getcwd() + "\r\n\r\n")
    for i, r in enumerate(rows):
        sys.stdout.write((" ❯ " if i == cursor else "   ") + r + "\r\n")
    sys.stdout.write("\r\n enter to confirm · esc to cancel\r\n")
    sys.stdout.flush()


old = termios.tcgetattr(0)
tty.setraw(0)
if os.path.exists(os.environ["FAKE_LOG"] + ".upload"):
    sys.stdout.write("\x1b[2J\x1b[H Upload this repository to Anthropic?\r\n\r\n ❯ No, don't start the session\r\n   Yes, upload it and don't ask again for this repository\r\n")
    sys.stdout.flush()
    note(pressed=os.read(0, 64).decode("latin-1"))
    sys.exit(1)
cursor, buf = 0, b""
ask(cursor)
while True:
    buf += os.read(0, 64)
    if b"\x1b[B" in buf or b"\x1bOB" in buf:
        cursor, buf = 1, b""
        ask(cursor)
    if b"\r" in buf:
        break
termios.tcsetattr(0, termios.TCSADRAIN, old)
if cursor != 1:
    sys.exit(1)
note(trusted=True)
print("\x1b[2J\x1b[HCreated cloud session: x\r\nView: https://claude.ai/code/%s?from=cli&m=0\r\nResume with: claude --teleport %s\r\n" % (SID, SID))
