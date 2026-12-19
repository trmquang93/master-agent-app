#!/usr/bin/env python3
# Hosts the real standalone window (the TUI, not headless serve) in a PTY and keeps it up; writes what it printed to <out>.
# After the window is up it types the prefix key and "m" (the phone panel), which shows the pairing QR and its URL as text.
# usage: tui_host.py <bin> <repo> <out> <seconds>
import os, pty, sys, time, select, fcntl, termios, struct
binp, repo, out, secs = sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4])
pid, fd = pty.fork()
if pid == 0:
    env = dict(os.environ, TERM='xterm-256color', COLORTERM='truecolor', MASTER_AGENT_DIR='/tmp/rw-tui-%d' % os.getpid(), FAKE_LOG=out + '.fake')
    os.makedirs(env['MASTER_AGENT_DIR'], exist_ok=True)
    os.execve(binp, [binp, '--remote-web', '127.0.0.1:0', '--no-auto-update', '--', 'python3', repo + '/tests/fake_claude.py'], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', 48, 140, 0, 0))
buf = b''; end = time.time() + secs; opened = False
while time.time() < end:
    r, _, _ = select.select([fd], [], [], 0.2)
    if r:
        try: d = os.read(fd, 65536)
        except OSError: break
        if not d: break
        buf += d
        # what a real terminal answers: the TUI sends DA1 as the end marker of its queries and waits for it
        if b'\x1b[c' in d:
            os.write(fd, b'\x1b[?62;4c')
        if b'\x1b[?u' in d:
            os.write(fd, b'\x1b[?0u')
        open(out, 'wb').write(buf)
    if not opened and b'prefix: Ctrl-]' in buf:
        time.sleep(0.5); os.write(fd, b'\x1d'); time.sleep(0.2); os.write(fd, b'm'); opened = True
os.kill(pid, 15)
