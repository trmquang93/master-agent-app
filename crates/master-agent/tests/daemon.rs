//! P5: the daemon owns the panes, `master-agent attach` is a window on it. Every test drives the real binaries: a daemon process, and a
//! UI process inside its own PTY (whose output feeds a vt100 "outer terminal" the test reads).
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};
use base64::Engine;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::num::NonZeroU16;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "../../ma-update/tests/common/mod.rs"]
mod fake;

const BIN: &str = env!("CARGO_BIN_EXE_master-agent");
const PREFIX: &[u8] = b"\x1d";

fn fake_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake_claude.py").canonicalize().unwrap()
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap()
}

/// One test's world: a private socket dir (MASTER_AGENT_DIR), so nothing touches a real daemon.
struct World {
    dir: PathBuf,
    wrapper: PathBuf,
}

impl World {
    fn new(name: &str) -> World {
        // per process: copies of the suite (another checkout, another run) can run side by side without killing each other's daemons
        let dir = PathBuf::from(format!("/tmp/ma-d-{}-{name}", std::process::id()));
        // a leftover daemon of an earlier run of this test would answer instead of a fresh one
        if let Ok(s) = std::fs::read_to_string(dir.join("daemon.json")) {
            if let Some(pid) = serde_json::from_str::<Value>(&s).ok().and_then(|v| v["pid"].as_i64()) {
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wrapper = dir.join("claude");
        std::fs::write(&wrapper, format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display())).unwrap();
        std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let shell = dir.join("myshell"); // $SHELL of the home screen's commands: records them instead of running anything
        std::fs::write(&shell, format!("#!/bin/sh\necho \"$* | $PWD\" >> {}/runs.txt\n", dir.display())).unwrap();
        std::fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        World { dir, wrapper }
    }

    fn base_env(&self) -> Vec<(String, String)> {
        vec![
            ("PATH".into(), std::env::var("PATH").unwrap()),
            ("HOME".into(), std::env::var("HOME").unwrap()),
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
            ("LANG".into(), "en_US.UTF-8".into()),
            ("MASTER_AGENT_DIR".into(), self.dir.display().to_string()),
            ("MASTER_AGENT_CONFIG".into(), self.dir.join("commands.toml").display().to_string()), // never the user's own commands file
            ("SHELL".into(), self.dir.join("myshell").display().to_string()),
            ("FAKE_LOG".into(), self.dir.join("master.log").display().to_string()),
            ("FAKE_RAW".into(), self.dir.join("master.raw").display().to_string()),
            ("FAKE_HOOKS".into(), "1".into()),
            ("MASTER_AGENT_NO_NOTIFY".into(), "1".into()), // never a real notification on the Mac that runs the tests
            ("MASTER_AGENT_NO_ONBOARD".into(), "1".into()),
        ]
    }

    /// a UI process in its own PTY: `master-agent attach [-- wrapper]`
    fn attach(&self, cols: u16, rows: u16, with_master_cmd: bool) -> Win {
        self.attach_cmd(cols, rows, with_master_cmd.then(|| self.wrapper.clone()))
    }

    fn attach_cmd(&self, cols: u16, rows: u16, master: Option<PathBuf>) -> Win {
        self.attach_env(cols, rows, master, &[])
    }

    /// extra: more variables for the window (and so for the daemon it starts and the panes in it)
    fn attach_env(&self, cols: u16, rows: u16, master: Option<PathBuf>, extra: &[(&str, &str)]) -> Win {
        let pty = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut cmd = CommandBuilder::new(BIN);
        cmd.arg("attach");
        if let Some(m) = &master {
            cmd.args(["--", m.to_str().unwrap()]);
        }
        cmd.cwd(&self.dir);
        cmd.env_clear();
        for (k, v) in self.base_env() {
            cmd.env(k, v);
        }
        for (k, v) in extra {
            cmd.env(k, v);
        }
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let term = Arc::new(Mutex::new(vt100::Parser::new(nz(rows), nz(cols), 0)));
        let out = Arc::new(Mutex::new(Vec::new()));
        let (t2, o2) = (term.clone(), out.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                o2.lock().unwrap().extend_from_slice(&buf[..n]);
                t2.lock().unwrap().process(&buf[..n]);
            }
        });
        let writer = pty.master.take_writer().unwrap();
        Win { master: Some(pty.master), writer: Some(writer), term, out, child }
    }

    fn state(&self) -> Value {
        for _ in 0..100 {
            if let Ok(s) = std::fs::read_to_string(self.dir.join("daemon.json")) {
                if let Ok(v) = serde_json::from_str(&s) {
                    return v;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("no daemon.json in {}", self.dir.display());
    }

    fn ctl(&self) -> Ctl {
        let st = self.state();
        let s = UnixStream::connect(st["sock"].as_str().unwrap()).unwrap();
        let mut c = Ctl { r: BufReader::new(s.try_clone().unwrap()), w: s, hook_settings: String::new(), dir: self.dir.clone() };
        let r = c.call(json!({"op": "hello", "proto": 1, "token": st["token"]}));
        assert_eq!(r["ok"], true, "{r}");
        c.hook_settings = r["hook_settings"].as_str().unwrap().to_string();
        c
    }

    fn daemon_pid(&self) -> i32 {
        self.state()["pid"].as_i64().unwrap() as i32
    }

    /// the daemon's pid, or None when it is gone
    fn daemon_alive(&self) -> bool {
        unsafe { libc::kill(self.daemon_pid(), 0) == 0 }
    }

}

impl Drop for World {
    fn drop(&mut self) {
        // end the daemon (its panes die with it), then the files
        if let Ok(s) = std::fs::read_to_string(self.dir.join("daemon.json")) {
            if let Some(pid) = serde_json::from_str::<Value>(&s).ok().and_then(|v| v["pid"].as_i64()) {
                unsafe { libc::kill(pid as i32, libc::SIGTERM) };
                std::thread::sleep(Duration::from_millis(300));
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Win {
    master: Option<Box<dyn MasterPty + Send>>,
    writer: Option<Box<dyn Write + Send>>,
    term: Arc<Mutex<vt100::Parser>>,
    /// every byte the window wrote to its terminal
    out: Arc<Mutex<Vec<u8>>>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
}

impl Win {
    fn text(&self) -> String {
        self.term.lock().unwrap().screen().contents()
    }

    fn wait(&self, what: &str, pred: impl Fn(&str) -> bool) -> String {
        // a deadline a loaded machine cannot reach: the wait ends as soon as the screen shows it
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let t = self.text();
            if pred(&t) {
                return t;
            }
            if Instant::now() > end {
                panic!("timeout waiting for {what}; outer screen:\n{t}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait_for(&self, needle: &str) -> String {
        self.wait(&format!("{needle:?}"), |t| t.contains(needle))
    }

    fn send(&mut self, bytes: &[u8]) {
        let w = self.writer.as_mut().expect("the pty is closed");
        w.write_all(bytes).unwrap();
        w.flush().unwrap();
    }

    /// The outer terminal's line discipline, read on the master side of the window's pty: (icanon, echo, isig, iexten, icrnl, ixon) all off = raw.
    fn raw(&self) -> bool {
        use std::os::fd::AsRawFd;
        let fd = self.master.as_ref().unwrap().as_raw_fd().expect("the pty master has a descriptor");
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::tcgetattr(fd, &mut t) }, 0);
        t.c_lflag & (libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN) == 0 && t.c_iflag & (libc::ICRNL | libc::IXON) == 0
    }

    fn resize(&self, cols: u16, rows: u16) {
        self.master.as_ref().unwrap().resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        self.term.lock().unwrap().screen_mut().set_size(nz(rows), nz(cols));
    }

    fn exited(&mut self, secs: u64) -> Option<u32> {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if let Ok(Some(st)) = self.child.try_wait() {
                return Some(st.exit_code());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }

    /// prefix, then the key, as one write (the window reads them together)
    fn prefixed(&mut self, key: &[u8]) {
        self.send(PREFIX);
        std::thread::sleep(Duration::from_millis(100));
        self.send(key);
    }

    /// the terminal goes away without a word, like a dropped ssh: the kernel hangs the session up (SIGHUP to the window
    /// process; the reader thread of this harness holds a dup of the pty master, so closing it would not do that here)
    fn hang_up(&mut self) {
        if let Some(pid) = self.child.process_id() {
            unsafe { libc::kill(pid as i32, libc::SIGHUP) };
        }
    }
}

impl Drop for Win {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

struct Ctl {
    r: BufReader<UnixStream>,
    w: UnixStream,
    hook_settings: String,
    dir: PathBuf,
}

impl Ctl {
    fn call(&mut self, mut req: Value) -> Value {
        req["id"] = json!(1);
        writeln!(self.w, "{req}").unwrap();
        let mut line = String::new();
        self.r.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    /// The window gives one focus request 2 s to show, which a debug build on a loaded machine can overrun ("did not focus"): ask again.
    fn focus(&mut self, pane: u64) {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let r = self.call(json!({"op": "layout", "action": "focus", "pane": pane}));
            if r["ok"] == true {
                return;
            }
            assert!(Instant::now() < end, "focus {pane}: {r}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn worker(&mut self, name: &str, mode: &str) -> u64 {
        let env = json!({"PATH": std::env::var("PATH").unwrap(), "HOME": std::env::var("HOME").unwrap(), "FAKE_MODE": mode,
            "FAKE_LOG": self.dir.join(format!("{name}.log")), "FAKE_RAW": self.dir.join(format!("{name}.raw")), "FAKE_HOOKS": "1"});
        let r = self.call(json!({"op": "spawn", "name": name, "cwd": self.dir, "env": env,
            "argv": ["python3", "-I", fake_path(), "--settings", self.hook_settings]}));
        assert_eq!(r["ok"], true, "{r}");
        r["pane"].as_u64().unwrap()
    }

    fn log_pane(&mut self) -> u64 {
        let r = self.call(json!({"op": "spawn", "name": "log", "cwd": self.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", "seq 1 300; sleep 120"]}));
        assert_eq!(r["ok"], true, "{r}");
        r["pane"].as_u64().unwrap()
    }

    fn state(&mut self, pane: u64) -> Value {
        self.call(json!({"op": "state", "pane": pane}))
    }

    fn list(&mut self) -> Vec<Value> {
        self.call(json!({"op": "list"}))["panes"].as_array().cloned().unwrap_or_default()
    }

    fn until(&mut self, what: &str, mut pred: impl FnMut(&mut Ctl) -> bool) {
        // a deadline a loaded machine cannot reach: the wait ends as soon as the state says so
        let end = Instant::now() + Duration::from_secs(60);
        while !pred(self) {
            assert!(Instant::now() < end, "timeout waiting for {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Make a snapshot independent of timing: "idle 12s" -> "idle Ns", keeping the width.
fn norm(t: &str) -> String {
    let chars: Vec<char> = t.chars().collect();
    let (mut out, mut i) = (String::new(), 0);
    while i < chars.len() {
        if chars[i].is_ascii_digit() && (i == 0 || chars[i - 1] == ' ') {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j < chars.len() && matches!(chars[j], 's' | 'm' | 'h') && (j + 1 == chars.len() || !chars[j + 1].is_alphanumeric()) {
                out.push('N');
                out.push(chars[j]);
                out.extend(std::iter::repeat(' ').take(j - i - 1));
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn raw(w: &World, name: &str) -> Vec<u8> {
    std::fs::read(w.dir.join(format!("{name}.raw"))).unwrap_or_default()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// A row of the right column is exactly `n` (a bare number is also inside pids, temp paths and ages: ".../ma-d-22993-same" has a "299").
fn log_row(t: &str, n: &str) -> bool {
    t.lines().any(|l| l.rsplit('│').next().is_some_and(|r| r.trim() == n))
}

/// A window with a master (fake claude), a worker and a log pane with scrollback, attached.
fn busy_world(name: &str) -> (World, Win) {
    let w = World::new(name);
    let win = w.attach(160, 40, true); // starts the daemon: the master is the fake claude
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    c.worker("ana", "idle");
    c.log_pane();
    win.wait("three panes", |t| t.contains("ana") && log_row(t, "300"));
    // drawn is not yet sized: the window resizes a pane it had sized before only 50 ms after the layout that moved it, so ana could still have
    // the whole column here (a test that takes a size now as its baseline would take that one)
    c.until("the three panes at their laid-out sizes", |c| {
        let info = c.call(json!({"op": "layout", "action": "info"}));
        let (laid, list) = (info["panes"].as_array().cloned().unwrap_or_default(), c.list());
        laid.len() == 3 && laid.iter().all(|p| list.iter().any(|l| l["pane"] == p["pane"] && l["size"] == json!([p["content"]["h"], p["content"]["w"]])))
    });
    (w, win)
}

#[test]
fn attach_starts_the_daemon_and_detach_leaves_it_running() {
    let w = World::new("autostart");
    assert!(!w.dir.join("daemon.json").exists());
    let mut win = w.attach(140, 36, true);
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    let panes = c.list();
    assert_eq!(panes.len(), 1, "{panes:?}");
    assert_eq!(panes[0]["name"], "master");
    // keys typed in the window reach the master pane in the daemon
    win.send(b"x1 y2");
    let end = Instant::now() + Duration::from_secs(10);
    while !contains(&raw(&w, "master"), b"x1 y2") && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(contains(&raw(&w, "master"), b"x1 y2"), "typed keys reached the pane through the daemon");
    let pid = w.daemon_pid();
    win.prefixed(b"d");
    assert_eq!(win.exited(10), Some(0), "detach ends the window with status 0");
    std::thread::sleep(Duration::from_millis(500));
    assert!(w.daemon_alive(), "the daemon outlives the window");
    assert_eq!(w.daemon_pid(), pid);
    assert_eq!(c.list()[0]["proc"], "alive", "the master keeps running");
}

#[test]
fn reattach_shows_the_same_screens_incl_scrollback() {
    let (w, mut win) = busy_world("same");
    win.send(b"draft text"); // a half-typed message sits in the master's input box
    win.wait_for("draft text");
    win.wait("all idle", |t| t.contains("○ master") && t.contains("○ ana"));
    std::thread::sleep(Duration::from_millis(1200));
    let trim = |s: String| s.lines().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n");
    let before = trim(norm(&win.text()));
    win.prefixed(b"d");
    assert_eq!(win.exited(10), Some(0));
    // the second window starts from the daemon's snapshots
    let win2 = w.attach(160, 40, false);
    win2.wait("the panes are back", |t| t.contains("ana") && log_row(t, "300") && t.contains("draft text"));
    std::thread::sleep(Duration::from_millis(1200));
    let after = trim(norm(&win2.text()));
    if before != after {
        let (b, a): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
        for i in 0..b.len().max(a.len()) {
            if b.get(i) != a.get(i) {
                eprintln!("line {i}:\n  before: {:?}\n  after:  {:?}", b.get(i), a.get(i));
            }
        }
    }
    assert_eq!(before, after, "re-attach redraws the very same screens");
    // and the scrollback came along: wheel up over the log pane (bottom right) shows lines that were above the visible ones
    let mut win2 = win2;
    for _ in 0..12 {
        win2.send(b"\x1b[<64;120;36M");
        std::thread::sleep(Duration::from_millis(30));
    }
    // the whole condition, not a part of it: a frame read half drawn has the row of 299 rewritten and the row of 300 not yet
    win2.wait("older log lines", |t| t.contains("[scroll +") && !log_row(t, "299") && !log_row(t, "300"));
    let t = win2.text();
    assert!(!log_row(&t, "300"), "scrolled back into the replayed scrollback:\n{t}");
}

#[test]
fn killing_the_ui_leaves_the_panes_working() {
    let (w, mut win) = busy_world("killui");
    let mut c = w.ctl();
    let ana = c.list().iter().find(|p| p["name"] == "ana").unwrap()["pane"].as_u64().unwrap();
    c.until("ana idle", |c| c.state(ana)["ui"] == "idle");
    let _ = win.child.kill(); // SIGKILL: no goodbye at all
    assert!(win.exited(10).is_some());
    std::thread::sleep(Duration::from_millis(500));
    assert!(w.daemon_alive());
    // the pane still takes a message and answers it, with nobody watching
    let r = c.call(json!({"op": "send", "pane": ana, "text": "still there?"}));
    assert_eq!(r["ok"], true, "{r}");
    let log = std::fs::read_to_string(w.dir.join("ana.log")).unwrap();
    assert!(log.contains("still there?"), "{log}");
    c.until("ana idle again", |c| c.state(ana)["ui"] == "idle");
    // a new window shows what happened meanwhile
    let win2 = w.attach(160, 40, false);
    win2.wait("the reply to the message", |t| t.contains("answered") && t.contains("ana"));
}

#[test]
fn a_dropped_ssh_hangs_the_ui_up_and_the_panes_survive() {
    let (w, mut win) = busy_world("sshdrop");
    let mut c = w.ctl();
    let before: Vec<String> = c.list().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect();
    win.hang_up(); // the pty master closes: SIGHUP to the window process
    let code = win.exited(10);
    assert!(code.is_some(), "the window process ends on SIGHUP");
    std::thread::sleep(Duration::from_millis(500));
    assert!(w.daemon_alive());
    let panes = c.list();
    assert_eq!(panes.iter().map(|p| p["name"].as_str().unwrap().to_string()).collect::<Vec<_>>(), before);
    assert!(panes.iter().all(|p| p["proc"] == "alive"), "{panes:?}");
    // "log in again": the screens come back
    let win2 = w.attach(120, 32, false);
    win2.wait("everything is back", |t| t.contains("ana") && t.contains("Claude Code") && log_row(t, "300"));
}

#[test]
fn a_second_attach_takes_over_and_the_first_says_so() {
    let (w, mut win1) = busy_world("takeover");
    let win2 = w.attach(140, 36, false);
    win2.wait_for("ana");
    assert!(win1.exited(10).is_some(), "the first window ends");
    assert!(win1.text().contains("another master-agent attach took over"), "{}", win1.text());
    assert!(w.daemon_alive());
}

#[test]
fn the_daemon_ending_ends_the_window_cleanly() {
    let (w, mut win) = busy_world("daemondies");
    unsafe { libc::kill(w.daemon_pid(), libc::SIGKILL) };
    assert!(win.exited(10).is_some(), "the window notices");
    let t = win.text();
    assert!(t.contains("daemon ended or the connection dropped"), "{t}");
    // the terminal was given back: no alternate screen, the cursor is visible
    assert!(!win.term.lock().unwrap().screen().alternate_screen(), "alternate screen left");
}

#[test]
fn killing_the_daemon_kills_its_panes_and_the_next_attach_starts_fresh() {
    let (w, win) = busy_world("daemonkill");
    let mut c = w.ctl();
    let pids: Vec<i64> = c.list().iter().map(|p| p["pid"].as_i64().unwrap()).collect();
    let old = w.daemon_pid();
    unsafe { libc::kill(old, libc::SIGKILL) };
    drop(win);
    // the children lose their terminal and end (they come back through `worker.py resume`, which continues their sessions)
    let end = Instant::now() + Duration::from_secs(10);
    while pids.iter().any(|p| unsafe { libc::kill(*p as i32, 0) } == 0) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(pids.iter().all(|p| unsafe { libc::kill(*p as i32, 0) } != 0), "panes of a killed daemon end: {pids:?}");
    let win2 = w.attach(140, 36, true);
    win2.wait_for("Claude Code");
    assert_ne!(w.daemon_pid(), old, "a new daemon was started over the stale files");
    assert_eq!(w.ctl().list().len(), 1);
}

#[test]
fn layout_requests_reach_the_attached_window_through_the_daemon() {
    let (w, mut win) = busy_world("layout");
    let mut c = w.ctl();
    let info = c.call(json!({"op": "layout", "action": "info"}));
    assert_eq!(info["ok"], true, "{info}");
    assert_eq!(info["cols"], 160, "{info}");
    assert_eq!(info["panes"].as_array().unwrap().len(), 3, "{info}");
    let r = c.call(json!({"op": "layout", "action": "column_hide"}));
    assert_eq!(r["ok"], true, "{r}");
    win.wait("worker column hidden", |t| !t.lines().next().unwrap_or("").contains("ana"));
    // with nobody attached the same request says so
    win.prefixed(b"d");
    assert_eq!(win.exited(10), Some(0));
    std::thread::sleep(Duration::from_millis(500));
    let r = c.call(json!({"op": "layout", "action": "info"}));
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("no UI attached"), "{r}");
}

#[test]
fn window_resizes_reach_the_panes_in_the_daemon() {
    let (w, win) = busy_world("resize");
    let mut c = w.ctl();
    // the master's size in the daemon must equal the content rect the window laid out for it
    let agree = |c: &mut Ctl, cols: u64| -> Option<(u64, u64)> {
        let info = c.call(json!({"op": "layout", "action": "info"}));
        if info["cols"] != cols {
            return None;
        }
        let rect = &info["panes"][0]["content"];
        let size = c.list().iter().find(|p| p["name"] == "master").unwrap()["size"].clone();
        (size == json!([rect["h"], rect["w"]])).then(|| (rect["w"].as_u64().unwrap(), rect["h"].as_u64().unwrap()))
    };
    c.until("the 160-column window's layout reached the daemon", |c| agree(c, 160).is_some());
    let (w0, _) = agree(&mut c, 160).unwrap();
    win.resize(200, 50);
    c.until("the 200-column window's layout reached the daemon", |c| agree(c, 200).is_some());
    let (w1, _) = agree(&mut c, 200).unwrap();
    assert!(w1 > w0, "the master grew with the window: {w0} -> {w1}");
    win.wait_for("Claude Code"); // and the window's own copy is still drawn
}

/// How a master started inside master-agent finds the window: $MASTER_AGENT_SOCK in its environment. In daemon mode that is the daemon's
/// socket, and it answers what runs in that pane, which is given no token.
#[test]
fn the_master_pane_in_the_daemon_gets_the_daemons_socket_and_it_answers_without_a_token() {
    let w = World::new("masterenv");
    let script = w.dir.join("dump-env");
    std::fs::write(&script, format!("#!/bin/sh\n'{BIN}' ctl '{{\"op\":\"list\"}}' > {d}/list.txt 2>&1\nenv > {d}/master.env.tmp && mv {d}/master.env.tmp {d}/master.env\nsleep 120\n", d = w.dir.display())).unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let _win = w.attach_cmd(120, 30, Some(script));
    let st = w.state();
    let env_file = w.dir.join("master.env");
    let end = Instant::now() + Duration::from_secs(10);
    while !env_file.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    let env = std::fs::read_to_string(&env_file).expect("the master pane ran");
    let var = |k: &str| env.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).map(str::to_string);
    assert_eq!(var("MASTER_AGENT_SOCK").as_deref(), st["sock"].as_str(), "{env}");
    assert_eq!(var("MASTER_AGENT_TOKEN"), None);
    let list = std::fs::read_to_string(w.dir.join("list.txt")).unwrap();
    assert!(list.contains("\"panes\""), "{list}");
}

#[test]
fn quitting_the_window_with_q_ends_the_daemon_and_its_panes() {
    let (w, mut win) = busy_world("quitall");
    let mut c = w.ctl();
    let pids: Vec<i64> = c.list().iter().map(|p| p["pid"].as_i64().unwrap()).collect();
    let pid = w.daemon_pid();
    win.prefixed(b"q");
    win.wait_for("quit?");
    win.send(b"y");
    assert_eq!(win.exited(10), Some(0));
    let end = Instant::now() + Duration::from_secs(10);
    while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(unsafe { libc::kill(pid, 0) } != 0, "the daemon ended");
    assert!(pids.iter().all(|p| unsafe { libc::kill(*p as i32, 0) } != 0), "and its panes");
}

/// The home screen works through the daemon: its choice runs in the daemon's master pane, and Quit ends the daemon and the window.
#[test]
fn the_home_screen_runs_through_the_daemon_and_quit_ends_everything() {
    let w = World::new("homequit");
    let mut win = w.attach_cmd(120, 30, None);
    win.wait_for("Start an agent in this");
    win.send(b"\r");
    // the shell creates runs.txt before it writes the line: wait for the whole line, not for the file
    let end = Instant::now() + Duration::from_secs(20);
    let mut runs = String::new();
    while !runs.ends_with('\n') && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
        runs = std::fs::read_to_string(w.dir.join("runs.txt")).unwrap_or_default();
    }
    assert!(runs.starts_with("-ic claude | "), "{runs}");
    std::thread::sleep(Duration::from_millis(800));
    win.wait_for("Start an agent in this"); // back at the home screen
    let pid = w.daemon_pid();
    win.send(b"\x11"); // ctrl+q
    let code = win.exited(10);
    let t = win.text();
    assert_eq!(code, Some(0), "a deliberate Quit is not an error:\n{t}");
    assert!(!t.contains("daemon ended or the connection dropped"), "{t}");
    let end = Instant::now() + Duration::from_secs(10);
    while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(unsafe { libc::kill(pid, 0) } != 0, "the daemon ended");
}


/// A window that is slow to read still gets the daemon's "quit" before the connection closes: it ends without an error (the daemon used to exit
/// with the frame still in its queue behind pane output, and a loaded machine showed "the daemon ended or the connection dropped" for a deliberate Quit).
#[test]
fn a_deliberate_quit_reaches_a_window_that_is_behind_on_pane_output() {
    let w = World::new("quitflush");
    let win = w.attach(120, 30, true);
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    // a pane that floods its output once told to (the go file), more than the socket and the pipe hold
    let flood = "while [ ! -e go ]; do sleep 0.05; done; head -c 1500000 /dev/zero | tr '\\0' x | fold -w 100; sleep 120";
    let r = c.call(json!({"op": "spawn", "name": "flood", "cwd": w.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", flood]}));
    assert_eq!(r["ok"], true, "{r}");
    // a bare protocol client takes the window's place and does not read the stream yet
    let st = w.state();
    let s = UnixStream::connect(st["sock"].as_str().unwrap()).unwrap();
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut ws = s;
    let mut line = String::new();
    writeln!(ws, "{}", json!({"id": 0, "op": "hello", "proto": 1, "token": st["token"]})).unwrap();
    r.read_line(&mut line).unwrap();
    writeln!(ws, "{}", json!({"id": 1, "op": "attach"})).unwrap();
    line.clear();
    r.read_line(&mut line).unwrap();
    std::fs::write(w.dir.join("go"), "").unwrap();
    std::thread::sleep(Duration::from_millis(800)); // the daemon's writes to this client are blocked by now
    // (both before the shutdown: a daemon with little left to write is gone at once, and then its state file is too and the socket takes no option)
    ws.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let pid = w.daemon_pid();
    assert_eq!(c.call(json!({"op": "shutdown"}))["ok"], true);
    // the client catches up: every frame up to the end of the connection, the first of them slowly (a loaded machine: longer than the 5 s the
    // daemon once gave a window in all)
    std::thread::sleep(Duration::from_millis(700));
    let slow = Instant::now() + Duration::from_secs(7);
    let mut last = String::new();
    loop {
        if Instant::now() < slow {
            std::thread::sleep(Duration::from_millis(100));
        }
        line.clear();
        match r.read_line(&mut line) {
            Ok(n) if n > 0 => last = line.clone(),
            _ => break,
        }
    }
    assert!(last.contains("\"ev\":\"quit\""), "the last frame is the quit, got: {}", &last[..last.len().min(200)]);
    let end = Instant::now() + Duration::from_secs(10);
    while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(unsafe { libc::kill(pid, 0) } != 0, "the daemon ended");
}

#[test]
fn fullscreen_button_works_through_attach() {
    let (w, mut win) = busy_world("fullscreen");
    let mut c = w.ctl();
    let ana = c.list().iter().find(|p| p["name"] == "ana").unwrap()["pane"].as_u64().unwrap();
    let info = c.call(json!({"op": "layout", "action": "info"}));
    let p = info["panes"].as_array().unwrap().iter().find(|p| p["pane"] == ana).unwrap();
    let (bx, by) = (p["button"]["x"].as_u64().unwrap(), p["button"]["y"].as_u64().unwrap());
    let split = c.list().iter().find(|p| p["name"] == "ana").unwrap()["size"].clone();
    win.send(format!("\x1b[<0;{};{}M\x1b[<0;{};{}m", bx + 2, by + 1, bx + 2, by + 1).as_bytes());
    // the daemon-side pane is as big as the content rect the window laid out for it
    c.until("ana fullscreen in the daemon", |c| {
        let info = c.call(json!({"op": "layout", "action": "info"}));
        let rect = &info["panes"][0]["content"];
        info["zoom"] == true
            && info["panes"][0]["pane"] == ana
            && c.list().iter().find(|p| p["name"] == "ana").unwrap()["size"] == json!([rect["h"], rect["w"]])
    });
    assert_eq!(c.list().iter().find(|p| p["name"] == "ana").unwrap()["size"], json!([37, 160])); // (the menu of the status bar takes two rows here)
    win.wait("[ back ] in the window", |t| t.contains("[ back ]") && !t.contains('│'));
    // detach + attach: a fresh window starts split again (layout state is not persisted)
    win.prefixed(b"d");
    assert_eq!(win.exited(10), Some(0));
    let win2 = w.attach(160, 40, false);
    win2.wait("split again", |t| t.contains('│') && t.contains("[ full ]") && !t.contains("[ back ]"));
    c.until("ana back to its split size", |c| c.list().iter().find(|p| p["name"] == "ana").unwrap()["size"] == split);
}

// ---- restart and quit (docs/restart/README.md) ------------------------------------------------------------------------------------------

fn daemon_pid_now(w: &World) -> Option<i32> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(w.dir.join("daemon.json")).ok()?).ok()?;
    Some(v["pid"].as_i64()? as i32)
}

fn started_argvs(w: &World) -> Vec<Vec<String>> {
    std::fs::read_to_string(w.dir.join("argv.log")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

/// the argument after --resume / --session-id in a start of the fake claude
fn resumed(argv: &[String]) -> Option<&str> {
    argv.iter().position(|a| a == "--resume").map(|i| argv[i + 1].as_str())
}

fn tool(c: &mut Ctl, name: &str, args: Value) -> String {
    let r = c.call(json!({"op": "tool", "name": name, "args": args}));
    assert!(r["ok"] == true && r["is_error"] == false, "{name}: {r}");
    r["text"].as_str().unwrap().to_string()
}

fn pane_named(c: &mut Ctl, name: &str) -> Option<Value> {
    c.list().into_iter().find(|p| p["name"] == name)
}

#[test]
fn restart_in_attach_mode_replaces_the_daemon_and_resumes_the_workers() {
    let w = World::new("restart");
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&w.dir).status().unwrap().success()); // the notes live in the project's repository
    let (argv_log, wrapper) = (w.dir.join("argv.log").display().to_string(), w.wrapper.display().to_string());
    let mut win = w.attach_env(160, 40, Some(w.wrapper.clone()), &[("FAKE_ARGV", &argv_log), ("BRIDGE_CLAUDE", &wrapper)]);
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    let mut sid1 = String::new();
    c.until("the master's session id", |c| {
        sid1 = c.state(1)["session_id"].as_str().unwrap_or("").to_string();
        !sid1.is_empty()
    });
    tool(&mut c, "master_start", json!({"title": "restart test"}));
    let started = tool(&mut c, "worker_start", json!({"name": "ana", "cwd": w.dir, "brief": "hello ana"}));
    let wsid = started.lines().find(|l| l.starts_with("STARTED\t")).unwrap().split('\t').nth(2).unwrap().to_string();
    c.until("ana idle", |c| pane_named(c, "ana").map_or(false, |p| p["ui"] == "idle"));
    let (win_pid, daemon1, old_pids) = (win.child.process_id().unwrap(), w.daemon_pid(), c.list().iter().map(|p| p["pid"].as_i64().unwrap()).collect::<Vec<_>>());

    let r = c.call(json!({"op": "layout", "action": "restart"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("a new daemon", |_| daemon_pid_now(&w).map_or(false, |p| p != daemon1));
    let daemon2 = w.daemon_pid();
    assert!(unsafe { libc::kill(daemon1, 0) } != 0, "the old daemon is gone");
    assert!(old_pids.iter().all(|p| unsafe { libc::kill(*p as i32, 0) } != 0), "and its panes: {old_pids:?}");
    let mut c = w.ctl();
    c.until("the master and ana run again", |c| {
        pane_named(c, "ana").map_or(false, |p| p["proc"] == "alive") && pane_named(c, "master").map_or(false, |p| p["proc"] == "alive")
    });
    assert!(win.exited(0).is_none() && win.child.process_id() == Some(win_pid), "the window process is the same one");
    // (the fake claude writes its argument list when its python has started: a moment after the pane shows as alive)
    c.until("the fake claudes logged their --resume", |_| {
        let starts = started_argvs(&w);
        starts.iter().any(|a| resumed(a) == Some(sid1.as_str())) && starts.iter().any(|a| resumed(a) == Some(wsid.as_str()))
    });
    // same focus: master_status (as the master) shows ana alive under it
    let mut status = String::new();
    c.until("master_status knows the session again", |c| {
        let r = c.call(json!({"op": "tool", "name": "master_status", "args": {}}));
        status = r["text"].as_str().unwrap_or("").to_string();
        status.contains("CLI_WORKER\tana\t")
    });
    assert!(status.contains("CLI_WORKER\tana\talive\ttui"), "{status}");
    win.wait_for("restored 2/2");
    // the master hears it once (when idle), and no stale "pane ended" event of the wind-down is in the bus
    let heard = |n: usize| {
        let log = std::fs::read_to_string(w.dir.join("master.log")).unwrap_or_default();
        log.lines().filter(|l| l.contains("RESTARTED")).count() == n
    };
    c.until("the RESTARTED event reached the master", |_| heard(1));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(heard(1), "delivered once");
    for f in find_files(&w.dir.join(".claude"), "events.jsonl") {
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(!t.contains("pane ended"), "stale wind-down event in {}:\n{t}", f.display());
    }
    // a second restart in a row works the same way
    let r = c.call(json!({"op": "layout", "action": "restart"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("a third daemon", |_| daemon_pid_now(&w).map_or(false, |p| p != daemon2));
    let mut c = w.ctl();
    c.until("ana runs a third time", |c| pane_named(c, "ana").map_or(false, |p| p["proc"] == "alive"));
    c.until("the second RESTARTED reached the master", |_| heard(2));
    c.until("ana resumed once per restart", |_| started_argvs(&w).iter().filter(|a| resumed(a) == Some(wsid.as_str())).count() == 2);
    assert!(win.exited(0).is_none() && win.child.process_id() == Some(win_pid));
}

fn find_files(dir: &Path, name: &str) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(find_files(&p, name));
        } else if p.file_name().map_or(false, |n| n == name) {
            out.push(p);
        }
    }
    out
}

/// the same end state whether the window asks (prefix q, y: quitting_the_window_with_q_ends_the_daemon_and_its_panes) or ctl does ("shutdown")
#[test]
fn quit_from_ctl_and_from_the_window_end_the_same_things() {
    let (w, mut win) = busy_world("quitctl");
    let mut c = w.ctl();
    let pids: Vec<i64> = c.list().iter().map(|p| p["pid"].as_i64().unwrap()).collect();
    let pid = w.daemon_pid();
    let r = c.call(json!({"op": "shutdown"}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(win.exited(10), Some(0), "the window ends with the daemon, without an error:\n{}", win.text());
    let end = Instant::now() + Duration::from_secs(10);
    while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(unsafe { libc::kill(pid, 0) } != 0, "the daemon ended");
    assert!(pids.iter().all(|p| unsafe { libc::kill(*p as i32, 0) } != 0), "and its panes");
    assert!(!w.dir.join("daemon.json").exists() && !w.dir.join("daemon.sock").exists(), "no files left");
}

#[test]
fn arrange_works_through_attach() {
    let (w, mut win) = busy_world("arrange");
    let mut c = w.ctl();
    let ui = w.dir.join("ui.toml");
    win.wait("grid chip", |t| t.contains("[ grid ]"));
    // the control socket and a master's worker_view change the attached window, never the saved choice
    let r = c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    assert_eq!(r["ok"], true, "{r}");
    win.wait("dash chip", |t| t.contains("[ dash ]"));
    let r = c.call(json!({"op": "tool", "name": "worker_view", "args": {"action": "grid"}}));
    assert_eq!(r["ok"], true, "{r}");
    win.wait("grid chip", |t| t.contains("[ grid ]"));
    // "rail" is an alias of the dashboard (a master's prompt may still say it), by the control socket and by the tool
    let r = c.call(json!({"op": "layout", "action": "arrange_rail"}));
    assert_eq!(r["ok"], true, "{r}");
    win.wait("dash chip by the rail alias", |t| t.contains("[ dash ]"));
    let r = c.call(json!({"op": "tool", "name": "worker_view", "args": {"action": "grid"}}));
    assert_eq!(r["ok"], true, "{r}");
    win.wait("grid chip", |t| t.contains("[ grid ]"));
    let r = c.call(json!({"op": "tool", "name": "worker_view", "args": {"action": "rail"}}));
    assert_eq!(r["ok"], true, "{r}");
    win.wait("dash chip by the tool's rail alias", |t| t.contains("[ dash ]"));
    let r = c.call(json!({"op": "tool", "name": "worker_view", "args": {"action": "dashboard"}}));
    assert_eq!(r["ok"], true, "{r}");
    let r = c.call(json!({"op": "tool", "name": "worker_view", "args": {"action": "grid"}}));
    assert_eq!(r["ok"], true, "{r}");
    win.wait("grid chip", |t| t.contains("[ grid ]"));
    assert!(!ui.exists(), "only the user's key or click writes ui.toml");
    // the user's key in the attached window writes it; the next attach reads it
    win.prefixed(b"l");
    win.wait("dash chip", |t| t.contains("[ dash ]"));
    let end = Instant::now() + Duration::from_secs(5);
    while !ui.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(std::fs::read_to_string(&ui).unwrap(), "arrange = \"dashboard\"\n");
    win.prefixed(b"d");
    assert_eq!(win.exited(10), Some(0));
    let win2 = w.attach(160, 40, false);
    win2.wait("dash chip after attach", |t| t.contains("[ dash ]"));
    let info = c.call(json!({"op": "layout", "action": "info"}));
    assert_eq!((info["arrange"].clone(), info["lanes"].as_array().map(|a| a.len())), (json!("dashboard"), Some(5)), "{info}");
}

/// worker_view focus <name> puts the focus on that worker's pane, whichever worker, in the grid (a worker that is only a card takes
/// a pane) and in the dashboard (the board's cursor goes to its card); `focused` says which pane has it; a hidden column comes back for it.
#[test]
fn worker_view_focus_by_name_reaches_every_worker_in_grid_and_dashboard() {
    let w = World::new("focusname");
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&w.dir).status().unwrap().success()); // the notes live in the project's repository
    let wrapper = w.wrapper.display().to_string();
    let win = w.attach_env(160, 40, Some(w.wrapper.clone()), &[("BRIDGE_CLAUDE", &wrapper)]);
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    tool(&mut c, "master_start", json!({"title": "focus by name"}));
    let names = ["w1", "w2", "w3", "w4", "w5"];
    for n in names {
        tool(&mut c, "worker_start", json!({"name": n, "cwd": w.dir, "brief": "hello"}));
    }
    c.until("every worker idle", |c| names.iter().all(|n| pane_named(c, n).map_or(false, |p| p["ui"] == "idle")));
    let pane: Vec<u64> = names.iter().map(|n| pane_named(&mut c, n).unwrap()["pane"].as_u64().unwrap()).collect();
    let info = |c: &mut Ctl| c.call(json!({"op": "layout", "action": "info"}));
    let live = |i: &Value| i["panes"].as_array().unwrap().iter().map(|p| p["pane"].as_u64().unwrap()).collect::<Vec<_>>();
    for arrange in ["grid", "dashboard"] {
        tool(&mut c, "worker_view", json!({"action": arrange}));
        let chip = if arrange == "grid" { "grid" } else { "dash" };
        win.wait(&format!("{arrange} chip"), |t| t.contains(&format!("[ {chip} ]")));
        let i = info(&mut c);
        if arrange == "grid" {
            assert!(!i["cards"].as_array().unwrap().is_empty(), "5 workers at 160x40 leave some as cards, so the test meets a worker that is not a pane: {i}");
        }
        // every worker in turn, then back again in the other order: each call moves the focus to the named worker
        for k in (0..names.len()).chain((0..names.len()).rev()) {
            let out = tool(&mut c, "worker_view", json!({"action": "focus", "name": names[k]}));
            assert!(out.contains(&format!("LAYOUT\tfocus\t{}", names[k])), "{out}");
            let i = info(&mut c);
            assert_eq!(i["focus"], json!(pane[k]), "{arrange}: focus {}: {i}", names[k]);
            if arrange == "grid" {
                assert!(live(&i).contains(&pane[k]), "grid: {} is a live pane: {i}", names[k]);
            } else {
                assert_eq!(i["cursor"], json!({"kind": "worker", "id": pane[k]}), "dashboard: the board's cursor is on the card of {}: {i}", names[k]);
            }
            let who = tool(&mut c, "worker_view", json!({"action": "focused"}));
            assert!(who.starts_with(&format!("FOCUSED\t{}\t{}", names[k], pane[k])), "{who}");
        }
        // the master has the focus
        c.focus(1);
        let who = tool(&mut c, "worker_view", json!({"action": "focused"}));
        assert!(who.starts_with("FOCUSED\tmaster\t1"), "{who}");
    }
    // a hidden worker column comes back for a focus request (it would hand the focus to the master otherwise)
    tool(&mut c, "worker_view", json!({"action": "hide"}));
    win.wait("no worker column", |t| !t.contains('│'));
    tool(&mut c, "worker_view", json!({"action": "focus", "name": "w4"}));
    let i = info(&mut c);
    assert_eq!((i["focus"].clone(), i["column"].clone()), (json!(pane[3]), json!(true)), "{i}");
    win.wait("the column is back", |t| t.contains('│'));
    // a pane the window does not have is an error, not a silent success
    let r = c.call(json!({"op": "layout", "action": "focus", "pane": 9999}));
    assert_eq!(r["ok"], false, "{r}");
}

// ---- a restart brings every session back, through the daemon (docs/restart: "Every session is back") ------------------------------

/// What the restore tests need of the fake claudes: sessions that exist once started, a transcript per session under the world's own HOME,
/// and behaviour per worker folder (cfg/<name>.json).
fn restore_env(w: &World) -> Vec<(String, String)> {
    let d = w.dir.display().to_string();
    vec![
        ("FAKE_ARGV".into(), format!("{d}/argv.log")),
        ("BRIDGE_CLAUDE".into(), w.wrapper.display().to_string()),
        ("FAKE_SESSIONS".into(), format!("{d}/sessions")),
        ("FAKE_CFG_DIR".into(), format!("{d}/cfg")),
        ("FAKE_BUSY_FOOTER".into(), "1".into()),
        ("HOME".into(), format!("{d}/home")),
    ]
}

fn attach_restorable(w: &World) -> Win {
    std::fs::create_dir_all(w.dir.join("cfg")).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&w.dir).status().unwrap().success());
    let env = restore_env(w);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    w.attach_env(200, 50, Some(w.wrapper.clone()), &env)
}

fn start_named(c: &mut Ctl, w: &World, name: &str, brief: &str) -> String {
    let cwd = w.dir.join(name);
    std::fs::create_dir_all(&cwd).unwrap();
    let started = tool(c, "worker_start", json!({"name": name, "cwd": cwd, "brief": brief}));
    started.lines().find(|l| l.starts_with("STARTED\t")).unwrap().split('\t').nth(2).unwrap().to_string()
}

fn names_in_pane_order(c: &mut Ctl) -> Vec<String> {
    let mut v: Vec<(u64, String)> = c.list().iter().map(|p| (p["pane"].as_u64().or(p["id"].as_u64()).unwrap(), p["name"].as_str().unwrap().to_string())).collect();
    v.sort();
    v.into_iter().map(|p| p.1).collect()
}

fn logged(w: &World) -> Vec<(String, String)> {
    std::fs::read_to_string(w.dir.join("master.log")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).map(|v| (v["sid"].as_str().unwrap_or("").to_string(), v["text"].as_str().unwrap_or("").to_string())).collect()
}

/// Pass: the same as the window-only restart, with the panes in a daemon: master, an idle worker, one mid-turn and one at its trust dialog come
/// back under their own session ids in the old pane order, the cut turn is continued once, and the focus the window had (it owns the screen, not
/// the daemon) is back by name.
#[test]
fn restart_in_attach_mode_restores_every_session_and_the_layout() {
    let w = World::new("restoreall");
    let mut win = attach_restorable(&w);
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    let mut msid = String::new();
    c.until("the master's session id", |c| {
        msid = c.state(1)["session_id"].as_str().unwrap_or("").to_string();
        !msid.is_empty()
    });
    tool(&mut c, "master_start", json!({"title": "restore all"}));
    std::fs::write(w.dir.join("cfg/cy.json"), json!({"mode": "idle", "work_s": 300}).to_string()).unwrap();
    std::fs::write(w.dir.join("cfg/dee.json"), json!({"mode": "trust", "work_s": 1}).to_string()).unwrap();
    let mut sids = vec![msid.clone()];
    for (n, brief) in [("ana", "hello ana"), ("cy", "work on cy"), ("dee", "hello dee")] {
        sids.push(start_named(&mut c, &w, n, brief));
    }
    c.until("ana idle, cy busy, dee at its dialog", |c| {
        let mut st = |n: &str| pane_named(c, n).map(|p| p["ui"].as_str().unwrap_or("").to_string()).unwrap_or_default();
        st("ana") == "idle" && st("cy") == "busy" && st("dee") == "trust"
    });
    let ana = pane_named(&mut c, "ana").unwrap()["pane"].as_u64().or(pane_named(&mut c, "ana").unwrap()["id"].as_u64()).unwrap();
    c.focus(ana);
    c.until("the window focused ana", |c| c.call(json!({"op": "layout", "action": "info"}))["focus"].as_u64() == Some(ana));
    let before = names_in_pane_order(&mut c);
    assert_eq!(before, ["master", "ana", "cy", "dee"]);
    c.until("four starts logged", |_| started_argvs(&w).len() == 4);
    let (win_pid, daemon1) = (win.child.process_id().unwrap(), w.daemon_pid());
    let r = c.call(json!({"op": "layout", "action": "restart"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("a new daemon", |_| daemon_pid_now(&w).map_or(false, |p| p != daemon1));
    win.wait_for("restored 4/4");
    let mut c = w.ctl();
    let starts = started_argvs(&w);
    assert_eq!(starts.len(), 8, "four new starts: {starts:?}");
    let mut got: Vec<String> = starts[4..].iter().map(|a| resumed(a).unwrap_or("").to_string()).collect();
    got.sort();
    sids.sort();
    assert_eq!(got, sids, "each session resumed under its own id");
    assert_eq!(names_in_pane_order(&mut c), before, "same names, same pane order");
    // the window process is the one it was, and shows ana focused again (by name: the ids are new)
    assert_eq!(win.child.process_id(), Some(win_pid));
    c.until("ana focused again", |c| {
        let id = pane_named(c, "ana").map(|p| p["pane"].as_u64().or(p["id"].as_u64()).unwrap());
        c.call(json!({"op": "layout", "action": "info"}))["focus"].as_u64() == id
    });
    c.until("cy continued once", |_| logged(&w).iter().any(|t| t.1.starts_with("The window restarted (update).")));
    std::thread::sleep(Duration::from_millis(1500));
    let log = logged(&w);
    assert_eq!(log.iter().filter(|t| t.1.starts_with("The window restarted (update).")).count(), 1, "{log:?}");
    assert_eq!(log.iter().filter(|t| t.1 == "work on cy").count(), 1, "the prompt is not typed again: {log:?}");
}

/// Twenty workers: all come back, in order, in bounded time, and never more than a handful of claudes are loading at once.
#[test]
fn restart_restores_twenty_workers_in_order() {
    let w = World::new("restore20");
    let win = attach_restorable(&w);
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    c.until("the master's session id", |c| !c.state(1)["session_id"].as_str().unwrap_or("").is_empty());
    tool(&mut c, "master_start", json!({"title": "twenty"}));
    let names: Vec<String> = (1..=20).map(|i| format!("w{i:02}")).collect();
    for n in &names {
        start_named(&mut c, &w, n, &format!("hello {n}"));
    }
    c.until("every worker idle", |c| c.list().iter().filter(|p| p["name"].as_str().map_or(false, |n| n.starts_with('w'))).all(|p| p["ui"] == "idle"));
    let before = names_in_pane_order(&mut c);
    assert_eq!(before.len(), 21);
    c.until("21 starts logged", |_| started_argvs(&w).len() == 21);
    let t0 = Instant::now();
    let daemon1 = w.daemon_pid();
    assert_eq!(c.call(json!({"op": "layout", "action": "restart"}))["ok"], true);
    c.until("a new daemon", |_| daemon_pid_now(&w).map_or(false, |p| p != daemon1));
    win.wait_for("restored 21/21");
    assert!(t0.elapsed() < Duration::from_secs(120), "took {:?}", t0.elapsed());
    let mut c = w.ctl();
    assert_eq!(names_in_pane_order(&mut c), before, "the same order");
    let starts = started_argvs(&w);
    assert_eq!(starts.len(), 42, "{} starts", starts.len());
    let mut ids: Vec<&str> = starts[21..].iter().map(|a| resumed(a).unwrap()).collect();
    let n = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), n, "21 different sessions");
}

// ---- the updater's status (docs/update/README.md) -----------------------------------------------------------------------------------------

#[test]
fn update_status_reaches_the_master_status_and_an_attached_client() {
    let w = World::new("update");
    let srv = fake::Server::start();
    // 0.1.0 runs, 99.0.0 is on disk and waits for a restart (nothing is fetched: the first check is ten minutes away)
    let state = w.dir.join("state");
    ma_update::state::State { installed: Some("99.0.0".into()), ..Default::default() }.save(&state.join("master-agent")).unwrap();
    let _win = w.attach_env(160, 40, Some(w.wrapper.clone()), &[("MASTER_AGENT_UPDATE_API", &srv.base), ("XDG_STATE_HOME", state.to_str().unwrap()), ("MASTER_AGENT_UPDATE_FIRST_DELAY_MS", "600000")]);
    _win.wait_for("Claude Code");
    let mut c = w.ctl();
    let status = tool(&mut c, "master_status", json!({}));
    let line = status.lines().find(|l| l.starts_with("UPDATE\t")).unwrap_or_else(|| panic!("no UPDATE line in:\n{status}"));
    // attach mode: Ctrl-] R restarts the window only, the daemon (older binary) needs Ctrl-] R then e
    assert_eq!(line, "UPDATE\tinstalled 99.0.0; Ctrl-] R restarts the window only (the daemon runs the older binary and keeps its code); its own code needs Ctrl-] R then e (restart everything). Do not restart it yourself.");
    // a UI that attaches (here: a bare protocol client, which takes the window's place) gets the status in the attach reply
    let st = w.state();
    let s = UnixStream::connect(st["sock"].as_str().unwrap()).unwrap();
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut ws = s;
    let mut line = String::new();
    writeln!(ws, "{}", json!({"id": 0, "op": "hello", "proto": 1, "token": st["token"]})).unwrap();
    r.read_line(&mut line).unwrap();
    writeln!(ws, "{}", json!({"id": 1, "op": "attach"})).unwrap();
    line.clear();
    r.read_line(&mut line).unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    let u = &reply["update"];
    assert_eq!((u["state"].as_str(), u["version"].as_str(), u["running"].as_str(), u["auto"].as_bool()), (Some("installed"), Some("99.0.0"), Some(env!("CARGO_PKG_VERSION")), Some(true)), "{reply}");
    // the UI's requests reach the updater and the change streams back
    ws.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let r1 = c.call(json!({"op": "update", "action": "auto_off"}));
    assert_eq!(r1["ok"], true, "{r1}");
    let ev = loop {
        line.clear();
        r.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        if v["ev"] == "update" {
            break v;
        }
    };
    assert_eq!((ev["auto"].as_bool(), ev["state"].as_str(), ev["version"].as_str()), (Some(false), Some("installed"), Some("99.0.0")), "{ev}");
    assert!(std::fs::read_to_string(w.dir.join("ui.toml")).unwrap().contains("auto_update = false"), "written key-preserving next to commands.toml");
    // dismissing an installed version keeps the master's line (a restart is still pending), a bad action is refused
    assert_eq!(c.call(json!({"op": "update", "action": "dismiss"}))["ok"], true);
    assert!(tool(&mut c, "master_status", json!({})).contains("UPDATE\tinstalled 99.0.0"));
    let bad = c.call(json!({"op": "update", "action": "explode"}));
    assert_eq!((bad["ok"].as_bool(), bad["code"].as_str()), (Some(false), Some("bad_request")), "{bad}");
    assert!(srv.requests().is_empty(), "the daemon asked nobody");
}

#[test]
fn a_daemon_of_a_dev_build_says_nothing_about_updates() {
    let w = World::new("noupdate");
    let _win = w.attach(160, 40, true);
    _win.wait_for("Claude Code");
    let mut c = w.ctl();
    let status = tool(&mut c, "master_status", json!({}));
    assert!(!status.contains("UPDATE"), "{status}");
}

// ---- "Resume the last work": what survives a SIGKILL of the window and the daemon (docs/restart/README.md) ----------------------------------------------

const HOME_TEXT: &str = "Start an agent in this";

/// Where the saved state of this world goes (MASTER_AGENT_STATE_DIR), and its one file.
fn saved_dir(w: &World) -> PathBuf {
    w.dir.join("saved")
}

fn saved_files(w: &World) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(saved_dir(w)).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.file_name().map_or(false, |n| n.to_string_lossy().starts_with("resume-"))).collect();
    v.sort();
    v
}

fn saved_state(w: &World) -> Option<Value> {
    let files = saved_files(w);
    assert!(files.len() <= 1, "one folder, one state file: {files:?}");
    serde_json::from_str(&std::fs::read_to_string(files.first()?).ok()?).ok()
}

fn saved_names(v: &Value) -> Vec<String> {
    v["workers"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect()
}

/// A window with no \`-- <cmd>\`: the home screen. Its commands run through a stand-in shell that records them and then runs them (the claude
/// behind the window's shim is the fake one), sessions and transcripts are the world's own (they outlive a SIGKILL), the state goes to saved/.
fn attach_home(w: &World) -> Win {
    attach_home_env(w, &[])
}

fn attach_home_env(w: &World, extra: &[(&str, &str)]) -> Win {
    std::fs::create_dir_all(w.dir.join("cfg")).unwrap();
    if !w.dir.join(".git").exists() {
        assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&w.dir).status().unwrap().success()); // the notes live in the project's repository
    }
    // (the question "who are you signed in to" is not a run of a command)
    std::fs::write(w.dir.join("myshell"), format!("#!/bin/sh\ncase \"$2\" in *\"auth status\") ;; *) echo \"$* | $PWD\" >> {d}/runs.txt ;; esac\n[ \"$1\" = -ic ] && exec sh -c \"$2\"\n", d = w.dir.display())).unwrap();
    let mut env = restore_env(w);
    env.push(("PATH".into(), format!("{}:{}", w.dir.display(), std::env::var("PATH").unwrap())));
    env.push(("MASTER_AGENT_STATE_DIR".into(), saved_dir(w).display().to_string()));
    let mut env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    env.extend_from_slice(extra);
    w.attach_env(200, 50, None, &env)
}

fn kill9(pid: i64) {
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
}

/// Pass: the window and the daemon are killed with SIGKILL while a master and three workers run (one in the middle of a turn, one at its trust dialog,
/// a fourth was stopped on purpose). The next start shows "Resume the last work" with how long ago; choosing it runs the saved command with
/// --resume of the master's session, resumes ana, cy and dee under their own session ids (not eve), types one "continue" into cy, says so in a
/// banner, and goes on writing the state under the new daemon.
#[test]
fn after_a_sigkill_the_home_screen_resumes_the_master_and_the_workers_and_continues_the_cut_turn() {
    let w = World::new("sigkill");
    let mut win = attach_home(&w);
    win.wait_for(HOME_TEXT);
    win.wait_for("▸ claude"); // (no saved work yet: no extra row)
    assert!(!win.text().contains("Resume the last work"), "{}", win.text());
    win.send(b"\r");
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    let mut msid = String::new();
    c.until("the master's session id", |c| {
        msid = c.state(1)["session_id"].as_str().unwrap_or("").to_string();
        !msid.is_empty()
    });
    tool(&mut c, "master_start", json!({"title": "resume test"}));
    std::fs::write(w.dir.join("cfg/cy.json"), json!({"mode": "idle", "work_s": 300}).to_string()).unwrap();
    std::fs::write(w.dir.join("cfg/dee.json"), json!({"mode": "trust", "work_s": 1}).to_string()).unwrap();
    let mut sids = std::collections::BTreeMap::new();
    for (n, brief) in [("ana", "hello ana"), ("cy", "work on cy"), ("dee", "hello dee"), ("eve", "hello eve")] {
        sids.insert(n, start_named(&mut c, &w, n, brief));
    }
    c.until("ana idle, cy busy, dee at its dialog, eve idle", |c| {
        let mut st = |n: &str| pane_named(c, n).map(|p| p["ui"].as_str().unwrap_or("").to_string()).unwrap_or_default();
        st("ana") == "idle" && st("cy") == "busy" && st("dee") == "trust" && st("eve") == "idle"
    });
    tool(&mut c, "worker_stop", json!({"name": "eve", "summary": "did the job: all green"}));
    // text typed into the master's input box and not sent: the state may say that there is a draft, never what it says
    let r = c.call(json!({"op": "input", "pane": 1, "data": base64::engine::general_purpose::STANDARD.encode("SECRET-DRAFT-123")}));
    assert_eq!(r["ok"], true, "{r}");
    let (mut saved, daemon1) = (Value::Null, w.daemon_pid());
    c.until("the state names the master and ana, cy (cut) and dee, not eve", |_| {
        saved = saved_state(&w).unwrap_or(Value::Null);
        !saved.is_null() && saved_names(&saved) == ["ana", "cy", "dee"] && saved["workers"][1]["cut"].is_string() && saved["master"]["draft"] == true
    });
    assert_eq!((saved["master"]["sid"].as_str(), saved["master"]["line"].as_str()), (Some(msid.as_str()), Some("claude")));
    assert_eq!(saved["owner"]["pid"], daemon1, "the daemon owns the state");
    assert_eq!(saved["folder"].as_str().map(|f| std::fs::canonicalize(f).unwrap()), Some(std::fs::canonicalize(&w.dir).unwrap()));
    for (i, n) in ["ana", "cy", "dee"].iter().enumerate() {
        let x = &saved["workers"][i];
        assert_eq!((x["sid"].as_str(), x["backend"].as_str(), x["cwd"].as_str().map(PathBuf::from)), (Some(sids[n].as_str()), Some("tui"), Some(w.dir.join(n))), "{x}");
        assert!(x["account"].is_null() || x["account"].is_string());
    }
    assert!(saved["workers"][0]["cut"].is_null() && saved["workers"][1]["cut"].is_string(), "only cy is in the middle of a turn: {saved}");
    assert_eq!(saved["workers"][2]["dialog"], "trust");
    // no typed text anywhere in the file, and it is private
    let file = saved_files(&w).remove(0);
    let text = std::fs::read_to_string(&file).unwrap();
    for typed in ["SECRET-DRAFT-123", "hello ana", "work on cy", "hello dee", "hello eve"] {
        assert!(!text.contains(typed), "{typed:?} is in the state file:\n{text}");
    }
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(saved_dir(&w)).unwrap().permissions().mode() & 0o777, 0o700);
    // the power goes: no goodbye, no manifest of a restart
    let pids: Vec<i64> = c.list().iter().map(|p| p["pid"].as_i64().unwrap()).collect();
    let (win_pid, starts_before) = (win.child.process_id().unwrap() as i64, started_argvs(&w).len());
    kill9(win_pid);
    kill9(daemon1 as i64);
    pids.iter().for_each(|p| kill9(*p));
    assert!(win.exited(10).is_some());
    std::thread::sleep(Duration::from_millis(300));
    let after: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).expect("the file survived whole");
    assert_eq!(saved_names(&after), ["ana", "cy", "dee"]);
    // pretend two hours went by (the age is said in words)
    let mut aged = after.clone();
    aged["at"] = json!(now() - 7200);
    std::fs::write(&file, aged.to_string()).unwrap();

    let mut win2 = attach_home(&w);
    win2.wait_for(HOME_TEXT);
    let t = win2.wait_for("Resume the last work");
    assert!(t.contains("▸ Resume the last work") && t.contains("saved 2 h ago · master + 3 workers"), "the first row, selected, with its age:\n{t}");
    // (the daemon of the dead window is replaced; the sock of the old one answers nobody)
    let mut c = w.ctl();
    c.until("a new daemon", |_| w.daemon_pid() != daemon1);
    let daemon2 = w.daemon_pid();
    win2.send(b"\r");
    // from the moment this daemon has the work, the file names every worker still to come back (a crash right now loses none of them)
    let mut first = Value::Null;
    // (read the file in a tight loop: the workers come back and their cut turns are continued within a few hundred ms, and the first state is the one to see)
    let end = Instant::now() + Duration::from_secs(15);
    while first["owner"]["pid"] != daemon2 {
        first = saved_state(&w).unwrap_or(Value::Null);
        assert!(Instant::now() < end, "timeout waiting for the new daemon to own the state: {first}");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(saved_names(&first), ["ana", "cy", "dee"], "{first}");
    assert!(first["workers"][1]["cut"].is_string(), "and cy is still known to be cut: {first}");
    win2.wait_for("resumed: master, workers: ana, cy, dee");
    let t = win2.wait_for("cut turns continued: cy");
    assert!(t.contains("resumed: master, workers: ana, cy, dee"), "{t}");
    let mut c = w.ctl();
    let starts = started_argvs(&w);
    let mut got: Vec<String> = starts[starts_before..].iter().map(|a| resumed(a).unwrap_or("").to_string()).collect();
    got.sort();
    let mut want: Vec<String> = [msid.clone(), sids["ana"].clone(), sids["cy"].clone(), sids["dee"].clone()].to_vec();
    want.sort();
    assert_eq!(got, want, "master and the three workers, each under its own session id, eve (stopped) not: {starts:?}");
    assert!(!starts[starts_before..].iter().any(|a| resumed(a) == Some(sids["eve"].as_str())));
    let runs = std::fs::read_to_string(w.dir.join("runs.txt")).unwrap();
    assert_eq!(runs.lines().count(), 2, "the saved command ran once more: {runs}");
    assert!(runs.lines().nth(1).unwrap().starts_with(&format!("-ic claude --resume {msid} | ")), "{runs}");
    c.until("cy continued once", |_| logged(&w).iter().any(|t| t.1.starts_with("The window was closed unexpectedly")));
    std::thread::sleep(Duration::from_millis(1500));
    let log = logged(&w);
    assert_eq!(log.iter().filter(|t| t.1.starts_with("The window was closed unexpectedly")).count(), 1, "{log:?}");
    assert_eq!(log.iter().filter(|t| t.1 == "work on cy").count(), 1, "the earlier prompt is not typed again: {log:?}");
    assert!(log.iter().all(|t| !t.1.contains("The window restarted")), "{log:?}");
    // the master hears about it, and master_status shows the workers under it
    c.until("the RESTARTED event reached the master", |_| std::fs::read_to_string(w.dir.join("master.log")).unwrap_or_default().lines().any(|l| l.contains("RESTARTED") && l.contains("resumed: master, workers: ana, cy, dee")));
    let mut status = String::new();
    c.until("master_status shows the workers", |c| {
        status = c.call(json!({"op": "tool", "name": "master_status", "args": {}}))["text"].as_str().unwrap_or("").to_string();
        status.contains("CLI_WORKER\tana\talive") && status.contains("CLI_WORKER\tcy\t")
    });
    assert!(!status.contains("CLI_WORKER\teve\talive"), "{status}");
    // the state goes on being written, now by the new daemon, with a new time
    let mut now_saved = Value::Null;
    c.until("the new daemon owns the state again", |_| {
        now_saved = saved_state(&w).unwrap_or(Value::Null);
        now_saved["owner"]["pid"] == daemon2 && saved_names(&now_saved) == ["ana", "cy", "dee"]
    });
    assert!(now_saved["at"].as_u64().unwrap() >= now() - 60, "{now_saved}");
    assert!(!win2.text().contains("Resume the last work"));
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

// ---- the outer terminal stays raw ---------------------------------------------------------------------------------------------------------

/// Pass: the window's terminal is raw (and the window never had to put it back: its ui.log is empty of "left raw mode") when it starts the daemon,
/// when a second attach takes over, and after the daemon restarts everything and the window re-executes itself in place.
#[test]
fn outer_tty_stays_raw_through_daemon_start_take_over_and_restart() {
    let w = World::new("tty-raw");
    let untouched = |win: &Win, when: &str| {
        assert!(win.raw(), "the outer terminal is not raw {when}");
        std::thread::sleep(Duration::from_millis(1300)); // the window checks once a second
        assert!(win.raw(), "the outer terminal is not raw {when}");
        let log = std::fs::read_to_string(w.dir.join("ui.log")).unwrap_or_default();
        assert!(!log.contains("left raw mode"), "the window had to put raw mode back {when}:\n{log}");
    };
    let win1 = w.attach(140, 36, true); // starts the daemon
    win1.wait_for("Claude Code");
    untouched(&win1, "after the daemon started");
    let mut win1 = win1;
    let win2 = w.attach(140, 36, false); // takes over
    win2.wait_for("Claude Code");
    assert!(win1.exited(10).is_some(), "the first window ends");
    untouched(&win2, "after a second attach took over");
    let (mut win2, daemon1) = (win2, w.daemon_pid());
    let win_pid = win2.child.process_id();
    let mut c = w.ctl();
    let r = c.call(json!({"op": "layout", "action": "restart"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("a new daemon", |_| daemon_pid_now(&w).map_or(false, |p| p != daemon1));
    win2.wait_for("Start an agent in this folder."); // (the second attach had no command: the new daemon shows the home screen)
    assert!(win2.exited(0).is_none() && win2.child.process_id() == win_pid, "the window process was re-executed in place");
    untouched(&win2, "after the restart");
    win2.prefixed(b"R");
    win2.wait_for("restart?");
}

/// The open items of the master's focus reach an attached window: in the attach reply, and as an {"ev":"items"} event when they change.
#[test]
fn open_items_reach_an_attached_window_in_the_reply_and_as_events() {
    let w = World::new("items");
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&w.dir).status().unwrap().success()); // the notes live in the project's repository
    let win = w.attach(160, 40, true);
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    c.until("the master's session id", |c| c.state(1)["session_id"].as_str().map_or(false, |s| !s.is_empty()));
    tool(&mut c, "master_start", json!({"title": "items test"}));
    tool(&mut c, "items", json!({"action": "add", "text": "ask: who pays", "due": "2026-12-20 10:00"}));
    // a protocol client that takes the window's place: the reply carries the items (the watcher may need a moment: attach again until it has them)
    let st = w.state();
    let (mut r, mut ws, reply) = {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let s = UnixStream::connect(st["sock"].as_str().unwrap()).unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut ws = s;
            let mut line = String::new();
            writeln!(ws, "{}", json!({"id": 0, "op": "hello", "proto": 1, "token": st["token"]})).unwrap();
            r.read_line(&mut line).unwrap();
            writeln!(ws, "{}", json!({"id": 1, "op": "attach"})).unwrap();
            line.clear();
            r.read_line(&mut line).unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply["items"]["items"].as_array().map_or(false, |a| !a.is_empty()) || Instant::now() > end {
                break (r, ws, reply);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    let it = &reply["items"];
    assert!(it["focus"].as_str().map_or(false, |f| f.starts_with("items-test-")), "{reply}");
    assert_eq!((it["items"][0]["id"].as_str(), it["items"][0]["kind"].as_str(), it["items"][0]["text"].as_str(), it["items"][0]["due"].as_str()), (Some("i1"), Some("ask"), Some("who pays"), Some("2026-12-20 10:00")), "{it}");
    assert_eq!((it["legacy"].as_u64(), it["unreadable"].as_bool()), (Some(0), Some(false)));
    // a change streams to the attached window within a second or so
    ws.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut next = |want: usize| -> Value {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["ev"] == "items" && v["items"].as_array().map_or(false, |a| a.len() == want) {
                return v;
            }
            assert!(Instant::now() < end, "no items event with {want} items");
        }
    };
    tool(&mut c, "items", json!({"action": "add", "text": "wait: second"}));
    let ev = next(2);
    assert_eq!((ev["items"][1]["text"].as_str(), ev["items"][1]["kind"].as_str()), (Some("second"), Some("wait")), "{ev}");
    tool(&mut c, "items", json!({"action": "done", "id": "i1"}));
    let ev = next(1);
    assert_eq!(ev["items"][0]["id"], "i2", "{ev}");
    let _ = &mut ws;
    // the window's own side (what ma-ui reads): the mirror manager has the items from the attach reply, and follows the events
    let mirror = ma_core::mirror::attach(Path::new(st["sock"].as_str().unwrap()), st["token"].as_str().unwrap(), ma_core::Config::default()).expect("attach");
    let m = mirror.manager;
    let texts = |m: &ma_core::Manager| m.board_items().items.iter().map(|i| i.text.clone()).collect::<Vec<_>>();
    assert_eq!(texts(&m), ["second"], "from the attach reply");
    let gen = m.items_generation();
    tool(&mut c, "items", json!({"action": "add", "text": "ask: third"}));
    let end = Instant::now() + Duration::from_secs(10);
    while texts(&m) != ["second", "third"] && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(texts(&m), ["second", "third"], "from the items event");
    assert!(m.items_generation() > gen);
}

// ---- R in attach mode restarts the window only: the daemon, its panes, their tool processes, screens and drafts stay -----------------------

/// The running children of `pid`, without claude's own hook processes: they come and go (the master's background one ends with every message it
/// brings, and a new one starts). One that ends between pgrep's list and ps's look at it (ps then says nothing, or a zombie) is no child either.
fn children_of(pid: i64) -> Vec<i64> {
    let run = |cmd: &str, args: &[&str]| String::from_utf8_lossy(&std::process::Command::new(cmd).args(args).output().unwrap().stdout).to_string();
    let passing = |p: &i64| {
        let s = run("ps", &["-ww", "-o", "stat=,command=", "-p", &p.to_string()]);
        let s = s.trim();
        s.is_empty() || s.starts_with('Z') || s.ends_with(" wait-events") || (s.contains(BIN) && s.contains(" hook "))
    };
    let mut v: Vec<i64> = run("pgrep", &["-P", &pid.to_string()]).lines().filter_map(|l| l.trim().parse().ok()).filter(|p| !passing(p)).collect();
    v.sort();
    v
}

fn pid_alive(pid: i64) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// name -> (pane pid, its child pids), as the daemon lists them
fn pane_pids(c: &mut Ctl) -> std::collections::BTreeMap<String, (i64, Vec<i64>)> {
    c.list().iter().map(|p| (p["name"].as_str().unwrap().to_string(), (p["pid"].as_i64().unwrap(), children_of(p["pid"].as_i64().unwrap())))).collect()
}

fn screen_of(c: &mut Ctl, pane: u64) -> String {
    let r = c.call(json!({"op": "screen", "pane": pane, "lines": 400, "scrollback": true}));
    r["rows"].to_string()
}

fn pane_id(c: &mut Ctl, name: &str) -> u64 {
    let p = pane_named(c, name).unwrap();
    p["pane"].as_u64().or(p["id"].as_u64()).unwrap()
}

/// prefix R, then y: the window restarts (the box says what it keeps)
fn restart_window_by_keys(win: &mut Win) {
    win.prefixed(b"R");
    win.wait_for("restart?");
    win.send(b"y");
}

/// Pass: in attach mode prefix R, y re-executes only the window: the daemon pid, every pane's pid and each pane's child (a tool subprocess)
/// are the ones they were, a busy turn goes on and is not "continued", a draft and the scrollback are still there, nothing is started again
/// (argv.log has no new line), and the window comes back with the layout it had (focus, zoom, column by name). Three in a row.
#[test]
fn r_in_attach_mode_restarts_only_the_window_and_keeps_the_daemon_its_panes_and_their_children() {
    let w = World::new("keepdaemon");
    let mut win = attach_restorable(&w);
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    c.until("the master's session id", |c| c.state(1)["session_id"].as_str().map_or(false, |s| !s.is_empty()));
    tool(&mut c, "master_start", json!({"title": "keep daemon"}));
    std::fs::write(w.dir.join("cfg/cy.json"), json!({"mode": "idle", "work_s": 300}).to_string()).unwrap();
    for (n, brief) in [("ana", "hello ana"), ("cy", "work on cy")] {
        start_named(&mut c, &w, n, brief);
    }
    c.log_pane();
    // a pane with a tool subprocess of its own
    let r = c.call(json!({"op": "spawn", "name": "tools", "cwd": w.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", "sleep 1000 & wait"]}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("ana idle, cy busy", |c| pane_named(c, "ana").map_or(false, |p| p["ui"] == "idle") && pane_named(c, "cy").map_or(false, |p| p["ui"] == "busy"));
    // an unsent draft in ana's input box
    let ana = pane_id(&mut c, "ana");
    let r = c.call(json!({"op": "input", "pane": ana, "data": base64::engine::general_purpose::STANDARD.encode("unsent draft text")}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("the draft shows", |c| c.state(ana)["draft"] == true);
    c.until("the tool process runs", |c| !pane_pids(c)["tools"].1.is_empty());
    c.until("three starts logged", |_| started_argvs(&w).len() == 3);
    let (win_pid, daemon1) = (win.child.process_id().unwrap(), w.daemon_pid());
    let (pids1, starts1) = (pane_pids(&mut c), started_argvs(&w).len());
    let (log_id, cy) = (pane_id(&mut c, "log"), pane_id(&mut c, "cy"));
    let screens1 = (screen_of(&mut c, log_id), screen_of(&mut c, ana));
    assert!(screens1.1.contains("unsent draft text"), "{}", screens1.1);
    let tool_child = pids1["tools"].1[0];

    // the divider dragged to the left
    let master_w = |i: &Value| i["panes"].as_array().unwrap().iter().min_by_key(|p| p["pane"].as_u64().unwrap()).unwrap()["content"]["w"].as_u64().unwrap();
    let i0 = c.call(json!({"op": "layout", "action": "info"}));
    let (w0, mouse) = (master_w(&i0), |b: u16, col: u16, row: u16, press: bool| format!("\x1b[<{};{};{}{}", b, col + 1, row + 1, if press { 'M' } else { 'm' }).into_bytes());
    win.send(&mouse(0, w0 as u16, 5, true));
    win.send(&mouse(32, 70, 5, true));
    win.send(&mouse(0, 70, 5, false));
    let mut w1 = w0;
    c.until("the divider moved", |c| {
        w1 = master_w(&c.call(json!({"op": "layout", "action": "info"})));
        w1 != w0
    });
    for round in 1..=3 {
        // round 1: focus on cy; round 2: ana fullscreen; round 3: back from fullscreen, the worker column hidden
        let info = |c: &mut Ctl| c.call(json!({"op": "layout", "action": "info"}));
        match round {
            1 => {
                c.focus(cy);
                c.until("cy focused", |c| info(c)["focus"].as_u64() == Some(cy));
            }
            2 => {
                assert_eq!(c.call(json!({"op": "layout", "action": "zoom", "pane": ana}))["ok"], true);
                c.until("ana fullscreen", |c| info(c)["zoom"] == true);
            }
            _ => {
                assert_eq!(c.call(json!({"op": "layout", "action": "zoom", "pane": ana}))["ok"], true);
                c.until("back from fullscreen", |c| info(c)["zoom"] == false);
                assert_eq!(c.call(json!({"op": "layout", "action": "column_hide"}))["ok"], true);
                c.until("column hidden", |c| info(c)["column"] == false);
            }
        }
        restart_window_by_keys(&mut win);
        win.wait_for("window restarted"); // the banner of the new window: it is attached again
        let mut c2 = w.ctl();
        // the layout is put back by name as the panes appear (not before the first frame)
        let mut i = json!(null);
        c2.until("the layout of the old window is back", |c| {
            i = c.call(json!({"op": "layout", "action": "info"}));
            match round {
                1 => i["focus"].as_u64() == Some(cy) && master_w(&i) == w1,
                2 => i["zoom"] == true && i["focus"].as_u64() == Some(ana),
                _ => i["column"] == false && i["zoom"] == false,
            }
        });
        match round {
            1 => assert_eq!((i["focus"].as_u64(), i["column"].clone(), i["zoom"].clone(), master_w(&i)), (Some(cy), json!(true), json!(false), w1), "{i}"),
            2 => assert_eq!((i["focus"].as_u64(), i["zoom"].clone()), (Some(ana), json!(true)), "{i}"),
            _ => assert_eq!((i["column"].clone(), i["zoom"].clone()), (json!(false), json!(false)), "{i}"),
        }
        assert_eq!(win.child.process_id(), Some(win_pid), "the window is the same process (exec in place)");
        assert_eq!(w.daemon_pid() as i64, daemon1 as i64, "the daemon is the same process");
        assert_eq!(pane_pids(&mut c2), pids1, "every pane keeps its pid and its children");
        assert!(pid_alive(tool_child), "the tool subprocess is alive");
        assert_eq!(started_argvs(&w).len(), starts1, "no pane was started again");
        assert_eq!(screen_of(&mut c2, log_id), screens1.0, "the scrollback is the one it was");
        assert!(c2.state(ana)["draft"] == true && screen_of(&mut c2, ana).contains("unsent draft text"), "the unsent draft is still in ana's box");
        assert_eq!(pane_named(&mut c2, "cy").unwrap()["ui"], "busy", "cy's turn goes on");
        // the new window gets the output of its panes (the old window's connection ending must not cut it off)
        std::thread::sleep(Duration::from_millis(1500));
        c2.call(json!({"op": "input", "pane": ana, "data": base64::engine::general_purpose::STANDARD.encode("!")}));
        if round < 3 {
            // (round 3 hides the worker column: ana is not on screen)
            win.wait("the new window shows what is typed into ana now", |t| t.contains("draft text!"));
        }
        c2.call(json!({"op": "input", "pane": ana, "data": base64::engine::general_purpose::STANDARD.encode("\x7f")}));
        c = c2;
    }
    let log = logged(&w);
    assert!(!log.iter().any(|t| t.1.starts_with("The window restarted")), "nothing is 'continued': no turn was cut: {log:?}");
    assert!(w.daemon_alive());
}

/// Pass: the restart box of an attach window says what is kept, offers "restart everything" under e, and e still ends and restores everything
/// (new daemon pid, every session resumed); the ctl action restart_window is the box's y without the box.
#[test]
fn the_attach_restart_box_names_what_it_keeps_and_e_restarts_everything() {
    let w = World::new("restartbox");
    let mut win = attach_restorable(&w);
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    c.until("the master's session id", |c| c.state(1)["session_id"].as_str().map_or(false, |s| !s.is_empty()));
    tool(&mut c, "master_start", json!({"title": "box"}));
    start_named(&mut c, &w, "ana", "hello ana");
    c.until("ana idle", |c| pane_named(c, "ana").map_or(false, |p| p["ui"] == "idle"));
    win.prefixed(b"R");
    let t = win.wait_for("restart?");
    assert!(t.contains("panes keep running") && t.contains("restart everything"), "{t}");
    win.send(b"x"); // any other key stays
    win.wait("the box is gone", |t| !t.contains("restart?"));
    let (daemon1, pids1) = (w.daemon_pid(), pane_pids(&mut c));
    // ctl: restart_window = the box's y
    let r = c.call(json!({"op": "layout", "action": "restart_window"}));
    assert_eq!(r["ok"], true, "{r}");
    win.wait_for("window restarted");
    let mut c = w.ctl();
    assert_eq!((w.daemon_pid(), pane_pids(&mut c)), (daemon1, pids1));
    // e: everything, daemon included
    win.prefixed(b"R");
    win.wait_for("restart?");
    win.send(b"e");
    win.wait_for("restored 2/2");
    assert_ne!(w.daemon_pid(), daemon1, "the daemon is a new one after 'restart everything'");
    let mut c = w.ctl();
    c.until("ana runs again", |c| pane_named(c, "ana").map_or(false, |p| p["proc"] == "alive"));
}

/// Pass: a window that is newer or older than its daemon says so plainly and still works (the protocol is the same).
#[test]
fn a_window_of_another_version_than_its_daemon_says_so_and_still_works() {
    let w = World::new("versionskew");
    // the daemon this window starts says it is 0.0.1 (a test-only override of what it reports in hello)
    let mut win = w.attach_env(160, 40, Some(w.wrapper.clone()), &[("MASTER_AGENT_TEST_DAEMON_VERSION", "0.0.1")]);
    let t = win.wait_for("daemon is 0.0.1, window is ");
    assert!(t.contains("restart everything to update the daemon"), "{t}");
    win.wait_for("Claude Code");
    win.send(b"hello after the notice");
    win.wait_for("hello after the notice");
    // the same versions: nothing is said
    let w2 = World::new("versionsame");
    let win2 = w2.attach(160, 40, true);
    win2.wait_for("Claude Code");
    std::thread::sleep(Duration::from_millis(800));
    assert!(!win2.text().contains("daemon is "), "{}", win2.text());
    drop(win);
}

/// Pass: a hook sent while the socket is absent for ~300 ms still lands (the daemon may be between two lives of its socket).
#[test]
fn a_hook_sent_while_the_socket_is_briefly_absent_still_lands() {
    let dir = PathBuf::from(format!("/tmp/ma-hook-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("late.sock");
    // a cold start of the binary can take longer than the gap: warm it up first, so the hook's first connect comes well inside the 300 ms
    assert!(std::process::Command::new(BIN).arg("--version").output().unwrap().status.success());
    let got = Arc::new(Mutex::new(String::new()));
    let (g2, s2) = (got.clone(), sock.clone());
    let server = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300)); // the socket does not exist yet
        let l = std::os::unix::net::UnixListener::bind(&s2).unwrap();
        l.set_nonblocking(true).unwrap();
        let end = Instant::now() + Duration::from_secs(4);
        let conn = loop {
            match l.accept() {
                Ok((c, _)) => break c,
                Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => return, // nobody came: the hook gave up before the socket was back
            }
        };
        conn.set_nonblocking(false).unwrap();
        let mut r = BufReader::new(conn.try_clone().unwrap());
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        *g2.lock().unwrap() = line;
        let mut w = conn;
        writeln!(w, "{}", json!({"id": 0, "ok": true})).unwrap();
    });
    let mut child = std::process::Command::new(BIN)
        .args(["hook", "Stop"])
        .env("MASTER_AGENT_SOCK", &sock)
        .env("MASTER_AGENT_PANE", "7")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(br#"{"session_id":"s1"}"#).unwrap();
    let started = Instant::now();
    let st = child.wait().unwrap();
    assert!(st.success() && started.elapsed() < Duration::from_millis(2500), "never fails, within the hook budget: {st:?} {:?}", started.elapsed());
    server.join().unwrap();
    let v: Value = serde_json::from_str(&got.lock().unwrap()).expect("the hook line reached the socket");
    assert_eq!((v["op"].as_str(), v["event"].as_str(), v["pane"].as_u64()), (Some("hook"), Some("Stop"), Some(7)), "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pass: a hook with no socket at all waits for it, then gives up and exits 0 (the retry is bounded, inside the 2 s claude's hook has). The 2 s is
/// asserted on the budget itself: the wall time of a process also counts its start, which is the machine's (3.2 s seen under load).
#[test]
fn a_hook_with_no_socket_gives_up_within_its_budget_and_exits_0() {
    let budget = ma_mcp::client::CONNECT_BUDGET;
    assert!(budget < Duration::from_secs(2), "{budget:?}");
    let started = Instant::now();
    let mut child = std::process::Command::new(BIN)
        .args(["hook", "Stop"])
        .env("MASTER_AGENT_SOCK", "/tmp/ma-no-such-socket-xyz")
        .env("MASTER_AGENT_PANE", "7")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{}").unwrap();
    // (a deadline a loaded machine cannot reach: only an unbounded retry gets there)
    let st = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            panic!("the hook never gave up");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // (it did wait for the socket: connect_retry stops at most one 50 ms step before the budget is spent)
    assert!(st.success() && started.elapsed() >= budget - Duration::from_millis(100), "{st:?} {:?}", started.elapsed());
}

/// Pass: the home-screen master keeps its shim dir (PATH shim for claude, the choice file) across the window-only restart: it belongs to the
/// daemon (named by its pid), which is still the same one, and the home screen is still the master's.
#[test]
fn the_window_only_restart_keeps_the_home_screen_masters_shim_dir() {
    let w = World::new("keepshim");
    let mut win = w.attach_cmd(160, 40, None); // no -- <cmd>: the home screen, with its shim dir
    win.wait_for("Start an agent in this folder.");
    let daemon1 = w.daemon_pid();
    let shim = w.dir.join(format!("shim-{daemon1}"));
    assert!(shim.join("claude").exists(), "the shim of the home-screen master: {}", shim.display());
    let master_pid = pane_pids(&mut w.ctl())["master"].0;
    restart_window_by_keys(&mut win);
    win.wait_for("window restarted");
    win.wait_for("Start an agent in this folder.");
    assert_eq!(w.daemon_pid(), daemon1);
    assert!(shim.join("claude").exists(), "the shim dir is still there");
    assert_eq!(pane_pids(&mut w.ctl())["master"].0, master_pid, "the master pane is the same process");
}

/// Pass: a daemon notifies through the terminal of the window attached to it now, each time once; with no window, or one that does not answer, it is
/// osascript, and a window that wakes up later does not show it again.
#[test]
fn notifications_go_through_the_attached_windows_terminal_and_through_osascript_without_one() {
    let w = World::new("notify");
    let (osa, log) = (w.dir.join("osa").display().to_string(), w.dir.join("osa.log"));
    std::fs::write(&osa, format!("#!/bin/sh\necho x >> {}\n", log.display())).unwrap();
    std::fs::set_permissions(&osa, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let osascripts = || std::fs::read_to_string(&log).unwrap_or_default().lines().count();
    let attach = |term: &[(&str, &str)]| w.attach_env(120, 40, Some(w.wrapper.clone()), &[&[("MASTER_AGENT_NO_NOTIFY", ""), ("MASTER_AGENT_OSASCRIPT", osa.as_str())], term].concat());
    let count = |win: &Win, needle: &str| win.out.lock().unwrap().windows(needle.len()).filter(|b| *b == needle.as_bytes()).count();
    let ghostty = attach(&[("TERM_PROGRAM", "ghostty")]);
    ghostty.wait_for("Claude Code");
    let mut c = w.ctl();
    let mut say = |text: &str| tool(&mut c, "notify_user", json!({"text": text}));
    assert_eq!(say("one"), "NOTIFIED\tinfo\tmac: sent via Ghostty");
    let shown = || count(&ghostty, ";one\x1b\\");
    let end = Instant::now() + Duration::from_secs(20);
    while shown() == 0 {
        assert!(Instant::now() < end, "the sequence never reached the terminal");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!((count(&ghostty, "\x1b]777;notify;master-agent"), shown()), (1, 1));

    // another window takes over: its terminal is the one
    let mut kitty = attach(&[("TERM", "xterm-kitty")]);
    kitty.wait_for("Claude Code");
    assert_eq!(say("two"), "NOTIFIED\tinfo\tmac: sent via kitty");
    assert_eq!(count(&ghostty, "\x1b]777;"), 1);
    assert_eq!(osascripts(), 0, "never both");

    // the window hangs: osascript, and the window does not show it when it goes on
    let pid = kitty.child.process_id().unwrap() as i32;
    unsafe { libc::kill(pid, libc::SIGSTOP) };
    assert_eq!(say("three"), "NOTIFIED\tinfo\tmac: sent via osascript");
    unsafe { libc::kill(pid, libc::SIGCONT) };
    assert_eq!(say("four"), "NOTIFIED\tinfo\tmac: sent via kitty");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(count(&kitty, ":p=body:e=1;"), 2, "two and four, not three");
    assert_eq!(osascripts(), 1);

    // detached: osascript
    kitty.prefixed(b"d");
    assert_eq!(kitty.exited(20), Some(0));
    assert_eq!(say("five"), "NOTIFIED\tinfo\tmac: sent via osascript");
    assert_eq!(osascripts(), 2);
}

// ---- another account: nothing is resumed, one ACCOUNT message, new workers --------------------------------------------------------------------

/// Sign the fake claude of the config folder `acct-<folder>` in as `who` (none: signed out).
fn sign_in(w: &World, folder: &str, who: &str) {
    let d = w.dir.join(format!("acct-{folder}"));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("fake-account.json"), json!({"loggedIn": true, "orgId": format!("org-{who}"), "email": format!("{who}@example.com"), "subscriptionType": "max"}).to_string()).unwrap();
}

/// A home-screen window with three saved commands: `a` (preselected) and `b` signed in to two accounts, `c` to none.
fn accounts_window(w: &World) -> Win {
    accounts_window_env(w, &[])
}

fn accounts_window_env(w: &World, extra: &[(&str, &str)]) -> Win {
    let line = |n: &str| format!("[[command]]\nname = \"{n}\"\nline = \"CLAUDE_CONFIG_DIR={}/acct-{n} claude\"\n", w.dir.display());
    if !w.dir.join("commands.toml").exists() {
        std::fs::write(w.dir.join("commands.toml"), line("a") + &line("b") + &line("c")).unwrap();
    }
    std::fs::create_dir_all(w.dir.join("acct-c")).unwrap();
    std::fs::write(w.dir.join("acct-c/fake-account.json"), r#"{"loggedIn": false}"#).unwrap();
    let hook_out = w.dir.join("hook.out").display().to_string();
    let mut env = vec![("FAKE_HOOK_OUT", hook_out.as_str())];
    env.extend_from_slice(extra);
    attach_home_env(w, &env)
}

fn account(c: &mut Ctl, args: Value) -> Value {
    c.call(json!({"op": "account", "args": args}))
}

/// `a` started from the home screen, a focus, and the workers `(name, seconds a turn takes)`; returns the master's session id.
fn start_on_a(w: &World, win: &mut Win, workers: &[(&str, u64)]) -> (Ctl, String) {
    win.wait_for(HOME_TEXT);
    win.wait_for("▸ a");
    win.send(b"\r");
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    let mut sid = String::new();
    c.until("the master's session id", |c| {
        sid = c.state(1)["session_id"].as_str().unwrap_or("").to_string();
        !sid.is_empty()
    });
    c.until("the window knows the master's account", |c| {
        account(c, json!({"action": "list"}))["rows"][0]["state"] == "current"
    });
    tool(&mut c, "master_start", json!({"title": "account test"}));
    for (n, work) in workers {
        let cwd = w.dir.join(n);
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(w.dir.join(format!("cfg/{n}.json")), json!({"mode": "idle", "work_s": work}).to_string()).unwrap();
        tool(&mut c, "worker_start", json!({"name": n, "cwd": cwd, "brief": format!("hello {n}"), "claim": [format!("src/{n}")]}));
    }
    c.until("the workers have their briefs", |c| {
        workers.iter().all(|(n, work)| pane_named(c, n).is_some_and(|p| p["ui"] == if *work > 60 { "busy" } else { "idle" }))
    });
    (c, sid)
}

/// Pass: the switch a phone asks for. It names the panes mid-turn instead of cutting them; "wait" holds until they end and can be given up,
/// one wait at a time; "cut" switches at once.
#[test]
fn a_switch_asked_for_from_a_device_never_cuts_a_turn_unasked() {
    let w = World::new("acctask");
    sign_in(&w, "a", "ann");
    sign_in(&w, "b", "bob");
    let mut win = accounts_window(&w);
    let (mut c, _) = start_on_a(&w, &mut win, &[("cy", 300)]);
    let state = |c: &mut Ctl| account(c, json!({"action": "state"}));
    assert_eq!(state(&mut c)["name"], "a");
    let starts = started_argvs(&w).len();

    let refused = account(&mut c, json!({"action": "ask", "name": "c", "running": "cut"}));
    assert!(refused["ok"] == false && refused.to_string().contains("not logged in"), "{refused}");
    let busy = account(&mut c, json!({"action": "ask", "name": "b"}));
    assert_eq!(busy["busy"], json!(["cy"]), "{busy}");
    assert!(state(&mut c)["waiting"].is_null() && pane_named(&mut c, "cy").is_some() && started_argvs(&w).len() == starts, "nothing changed");

    let waits = account(&mut c, json!({"action": "ask", "name": "b", "running": "wait"}));
    assert_eq!(waits["waiting"], true, "{waits}");
    assert_eq!(state(&mut c)["waiting"], "b");
    let second = account(&mut c, json!({"action": "ask", "name": "b", "running": "cut"}));
    assert_eq!(second["ok"], false, "{second}");
    assert_eq!(account(&mut c, json!({"action": "cancel"}))["ok"], true);
    std::thread::sleep(Duration::from_millis(1000));
    assert!(state(&mut c)["waiting"].is_null() && started_argvs(&w).len() == starts, "a given-up wait switches nothing");

    let cut = account(&mut c, json!({"action": "ask", "name": "b", "running": "cut"}));
    assert_eq!(cut["ok"], true, "{cut}");
    c.until("the old worker is closed", |c| pane_named(c, "cy").is_none());
    c.until("the new master started", |_| started_argvs(&w).len() == starts + 1);
    assert_eq!(state(&mut c)["name"], "b");
}

/// The messages the master got that open with an ACCOUNT line.
fn account_messages(w: &World) -> Vec<String> {
    logged(w).into_iter().map(|t| t.1).filter(|t| t.lines().any(|l| l.split_whitespace().next() == Some("ACCOUNT"))).collect()
}

/// The reference file an ACCOUNT_WORKER / ACCOUNT_MASTER line of `msg` names, checked: private, and nothing in it names an account.
fn reference(msg: &str, starts: &str) -> String {
    let line = msg.lines().find(|l| l.starts_with(starts)).unwrap_or_else(|| panic!("no {starts} line in:\n{msg}"));
    let path = line.split_whitespace().find_map(|f| f.strip_prefix("ref=")).unwrap_or_else(|| panic!("{line}"));
    assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600, "{path}");
    let text = std::fs::read_to_string(path).unwrap();
    assert!(!text.contains("@example.com") && !text.contains("org-"), "{text}");
    text
}

/// Pass: the account box's switch. A command that is not signed in changes nothing. A switch opens the master with the other command (no
/// --resume), closes the old workers, frees their claims, and the master gets one ACCOUNT message with a reference file per worker; a resume of
/// an old worker is refused with that file.
#[test]
fn switching_the_account_replaces_the_workers_and_says_it_once() {
    let w = World::new("acctswitch");
    sign_in(&w, "a", "ann");
    sign_in(&w, "b", "bob");
    let mut win = accounts_window(&w);
    let (mut c, _) = start_on_a(&w, &mut win, &[("ana", 1), ("cy", 300)]);
    let list = account(&mut c, json!({"action": "list"}));
    let states: Vec<&str> = list["rows"].as_array().unwrap().iter().map(|r| r["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["current", "other", "signed_out"], "{list}");

    let starts = started_argvs(&w).len();
    let refused = account(&mut c, json!({"action": "switch", "name": "c"}));
    assert!(refused["ok"] == false && refused.to_string().contains("not logged in"), "{refused}");
    let same = account(&mut c, json!({"action": "switch", "name": "a"}));
    assert_eq!(same["ok"], false, "{same}");
    assert!(pane_named(&mut c, "ana").is_some() && pane_named(&mut c, "cy").is_some() && started_argvs(&w).len() == starts, "nothing changed");

    let r = account(&mut c, json!({"action": "switch", "name": "b"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("the old workers are closed", |c| pane_named(c, "ana").is_none() && pane_named(c, "cy").is_none());
    c.until("the new master started", |_| started_argvs(&w).len() == starts + 1);
    let argv = started_argvs(&w).pop().unwrap();
    assert!(!argv.iter().any(|a| a == "--resume"), "{argv:?}");
    let runs = std::fs::read_to_string(w.dir.join("runs.txt")).unwrap();
    assert!(runs.lines().last().unwrap().contains("acct-b claude |"), "{runs}");
    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
    std::thread::sleep(Duration::from_millis(3000));
    let got = account_messages(&w);
    assert_eq!(got.len(), 1, "{got:?}");
    let msg = &got[0];
    assert!(msg.contains("ACCOUNT\tto=b") && msg.contains("do ACCOUNT:"), "{msg}");
    assert!(msg.contains("ACCOUNT_WORKER\tana\tdone\t") && msg.contains("ACCOUNT_WORKER\tcy\tcut\t"), "{msg}");
    let ana = reference(msg, "ACCOUNT_WORKER\tana");
    assert!(ana.contains("hello ana") && ana.contains("state: done") && ana.contains("claim: src/ana"), "{ana}");
    assert!(reference(msg, "ACCOUNT_WORKER\tcy").contains("state: cut"));
    reference(msg, "ACCOUNT_MASTER");

    // the focus is free for the new master, and the closed workers hold nothing in it
    let focus = msg.split_whitespace().find_map(|f| f.strip_prefix("focus=")).unwrap();
    tool(&mut c, "master_start", json!({"attach": focus}));
    let status = tool(&mut c, "master_status", json!({}));
    assert!(!status.contains("src/ana") && !status.contains("src/cy"), "{status}");
    let resumed = c.call(json!({"op": "tool", "name": "worker_start", "args": {"name": "ana", "cwd": w.dir.join("ana"), "brief": "go on", "resume": true}}));
    let text = resumed["text"].as_str().unwrap_or("");
    assert!(resumed["is_error"] == true && text.contains("another Claude account") && text.contains("/refs/ana-"), "{resumed}");
}

/// Pass: a reference file keeps what was sent to the worker after its brief (`worker_send`), with a secret blanked.
#[test]
fn a_reference_file_keeps_the_messages_sent_after_the_brief() {
    let w = World::new("acctsends");
    sign_in(&w, "a", "ann");
    sign_in(&w, "b", "bob");
    let mut win = accounts_window(&w);
    let (mut c, _) = start_on_a(&w, &mut win, &[("ana", 1), ("cy", 1)]);
    let ana = meta_of(&w, "ana")["session_id"].as_str().unwrap().to_string();
    let cy = meta_of(&w, "cy")["session_id"].as_str().unwrap().to_string();
    tool(&mut c, "worker_send", json!({"name": "ana", "text": "commit and push to your own branch; token=ghp_abcdefghijklmnopqrstuvwxyz0123456789"}));
    tool(&mut c, "worker_send", json!({"name": "cy", "text": "attach a sample screenshot of the screen"}));
    for (name, sid, text) in [("ana", &ana, "commit and push"), ("cy", &cy, "sample screenshot")] {
        let what = format!("{name}'s sent message in its transcript");
        c.until(&what, |_| {
            std::fs::read_to_string(w.dir.join(format!("home/.claude/projects/fake/{sid}.jsonl"))).is_ok_and(|t| t.contains(text))
        });
    }
    c.until("both workers idle", |c| ["ana", "cy"].iter().all(|n| pane_named(c, n).is_some_and(|p| p["ui"] == "idle")));
    let r = account(&mut c, json!({"action": "switch", "name": "b"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
    let got = account_messages(&w);
    let msg = got.last().unwrap();
    let aref = reference(msg, "ACCOUNT_WORKER\tana");
    assert!(aref.contains("commit and push to your own branch") && aref.contains("token=[redacted]") && !aref.contains("ghp_"), "{aref}");
    let cref = reference(msg, "ACCOUNT_WORKER\tcy");
    assert!(cref.contains("attach a sample screenshot of the screen"), "{cref}");
}

/// Pass: the master reference file of an account switch lists the prompts of the previous conversation that got no answer (including one
/// that ended in an API/quota error) and the CronCreate jobs that will not survive the switch, and keeps an error notice out of its last
/// finished answer.
#[test]
fn the_master_reference_file_lists_unanswered_prompts_and_scheduled_jobs() {
    let w = World::new("acctmasterref");
    sign_in(&w, "a", "ann");
    sign_in(&w, "b", "bob");
    let mut win = accounts_window(&w);
    let (mut c, sid) = start_on_a(&w, &mut win, &[]);
    let transcript = w.dir.join(format!("home/.claude/projects/fake/{sid}.jsonl"));
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let recs = [
        json!({"type": "user", "origin": {"kind": "human"}, "message": {"role": "user", "content": "check the due items"}}),
        json!({"type": "assistant", "isApiErrorMessage": true, "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "You've hit your limit · resets 3pm"}]}}),
        json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "c1", "name": "CronCreate", "input": {"cron": "0 9 * * 6", "prompt": "write the Saturday report", "recurring": true}}]}}),
    ];
    std::fs::write(&transcript, recs.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
    let r = account(&mut c, json!({"action": "switch", "name": "b"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
    let got = account_messages(&w);
    let text = reference(got.last().unwrap(), "ACCOUNT_MASTER");
    assert!(text.contains("check the due items") && text.contains("failed: You've hit your limit"), "{text}");
    assert!(text.contains("write the Saturday report") && text.contains("0 9 * * 6"), "{text}");
    let last = text.split("## Last finished answer").nth(1).unwrap_or("");
    assert!(!last.contains("You've hit your limit"), "{text}");
}

/// Pass: the reference file records the git state of every worktree the worker claimed or its brief named, including a merge in progress
/// in a worktree other than the worker's folder.
#[test]
fn a_reference_file_records_the_git_state_of_claimed_and_named_worktrees() {
    let w = World::new("acctworktrees");
    sign_in(&w, "a", "ann");
    sign_in(&w, "b", "bob");
    let mut win = accounts_window(&w);

    // a repo at the worker's folder: one claimed worktree with changes, one named in the brief with a merge in progress
    let repo = w.dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        std::process::Command::new("git")
            .args(["-C", dir.to_str().unwrap(), "-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap()
    };
    let ok = |dir: &Path, args: &[&str]| {
        let o = git(dir, args);
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    ok(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join(".gitignore"), ".worktrees/\n").unwrap();
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    ok(&repo, &["add", "."]);
    ok(&repo, &["commit", "-q", "-m", "base"]);
    let claimed = repo.join(".worktrees/claimed");
    let named = repo.join(".worktrees/named");
    ok(&repo, &["worktree", "add", "-q", "-b", "fix/claimed", claimed.to_str().unwrap()]);
    ok(&repo, &["worktree", "add", "-q", "-b", "fix/named", named.to_str().unwrap()]);
    std::fs::write(claimed.join("claimed.txt"), "wip\n").unwrap();
    std::fs::write(named.join("base.txt"), "named side\n").unwrap();
    ok(&named, &["commit", "-q", "-am", "named side"]);
    std::fs::write(repo.join("base.txt"), "main side\n").unwrap();
    ok(&repo, &["commit", "-q", "-am", "main side"]);
    let merge = git(&named, &["merge", "main"]);
    assert!(!merge.status.success(), "the merge must conflict and stay in progress");

    win.wait_for(HOME_TEXT);
    win.wait_for("▸ a");
    win.send(b"\r");
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    let mut sid = String::new();
    c.until("the master's session id", |c| {
        sid = c.state(1)["session_id"].as_str().unwrap_or("").to_string();
        !sid.is_empty()
    });
    c.until("the window knows the master's account", |c| {
        account(c, json!({"action": "list"}))["rows"][0]["state"] == "current"
    });
    tool(&mut c, "master_start", json!({"title": "reference git state"}));
    std::fs::write(w.dir.join("cfg/mq.json"), json!({"mode": "idle", "work_s": 1}).to_string()).unwrap();
    let brief = format!("merge the PR in the worktree `{}`", named.display());
    tool(&mut c, "worker_start", json!({"name": "mq", "cwd": repo, "brief": brief, "claim": [claimed.display().to_string()]}));
    c.until("mq idle", |c| pane_named(c, "mq").is_some_and(|p| p["ui"] == "idle"));

    let r = account(&mut c, json!({"action": "switch", "name": "b"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
    let got = account_messages(&w);
    let text = reference(got.last().unwrap(), "ACCOUNT_WORKER\tmq");
    let claimed_real = std::fs::canonicalize(&claimed).unwrap().display().to_string();
    let named_real = std::fs::canonicalize(&named).unwrap().display().to_string();
    assert!(text.contains(&claimed_real) && text.contains("fix/claimed") && text.contains("?? claimed.txt"), "{text}");
    assert!(
        text.contains(&named_real) && text.contains("fix/named") && text.contains("merge in progress") && text.contains("UU base.txt"),
        "{text}"
    );
    assert!(text.contains(&format!("{} [branch: main]", std::fs::canonicalize(&repo).unwrap().display())), "{text}");
}

/// Pass: `/login` in the running master is seen at its next prompt: the ACCOUNT message comes with that prompt and the old workers are
/// replaced. A prompt on the same account says nothing, before and after.
#[test]
fn a_login_in_place_is_seen_at_the_next_prompt() {
    let w = World::new("acctlogin");
    sign_in(&w, "a", "ann");
    sign_in(&w, "b", "bob");
    let mut win = accounts_window(&w);
    let (mut c, sid) = start_on_a(&w, &mut win, &[("ana", 1)]);
    let said = || std::fs::read_to_string(w.dir.join("hook.out")).unwrap_or_default();
    let prompt = |c: &mut Ctl, text: &str| {
        c.until("the master idle", |c| c.state(1)["ui"] == "idle");
        for bytes in [text, "\r"] {
            let r = c.call(json!({"op": "input", "pane": 1, "data": base64::engine::general_purpose::STANDARD.encode(bytes)}));
            assert_eq!(r["ok"], true, "{r}");
        }
        c.until("the prompt arrived", |_| logged(&w).iter().any(|t| t.1 == text));
    };
    prompt(&mut c, "first question");
    std::thread::sleep(Duration::from_millis(2000));
    assert!(!said().contains("ACCOUNT") && account_messages(&w).is_empty() && pane_named(&mut c, "ana").is_some(), "{}", said());

    sign_in(&w, "a", "zoe");
    prompt(&mut c, "second question");
    c.until("the message with the prompt", |_| said().contains("ACCOUNT_WORKER\tana"));
    c.until("ana is closed", |c| pane_named(c, "ana").is_none());
    reference(&said(), "ACCOUNT_WORKER\tana");
    assert!(!said().lines().any(|l| l.starts_with("ACCOUNT_MASTER")), "the master keeps its conversation: {}", said());
    assert_eq!(c.state(1)["session_id"], json!(sid));
    let after = said();
    prompt(&mut c, "third question");
    std::thread::sleep(Duration::from_millis(3000));
    assert_eq!(said(), after, "said once");
    assert!(account_messages(&w).is_empty(), "not typed a second time: {:?}", account_messages(&w));
}

/// The window and the daemon die while `a` runs with the worker ana; `then` happens; "Resume the last work" is chosen.
fn resume_after_a_kill(name: &str, then: impl Fn(&World)) -> (World, Win, Ctl, String, usize) {
    let w = World::new(name);
    sign_in(&w, "a", "ann");
    let mut win = accounts_window(&w);
    let (c, sid) = start_on_a(&w, &mut win, &[("ana", 1)]);
    let mut c = c;
    let daemon = w.daemon_pid();
    let mut saved = Value::Null;
    c.until("the state names the master, its account and ana", |_| {
        saved = saved_state(&w).unwrap_or(Value::Null);
        !saved.is_null() && saved_names(&saved) == ["ana"] && saved["master"]["who"]["id"].is_string()
    });
    assert!(!saved.to_string().contains("example.com"), "{saved}");
    let pids: Vec<i64> = c.list().iter().map(|p| p["pid"].as_i64().unwrap()).collect();
    let starts = started_argvs(&w).len();
    kill9(win.child.process_id().unwrap() as i64);
    kill9(daemon as i64);
    pids.iter().for_each(|p| kill9(*p));
    assert!(win.exited(10).is_some());
    then(&w);
    let mut win = accounts_window(&w);
    win.wait_for("Resume the last work");
    let mut c = w.ctl();
    c.until("a new daemon", |_| w.daemon_pid() != daemon);
    win.send(b"\r");
    c.until("the master runs", |_| started_argvs(&w).len() > starts);
    (w, win, c, sid, starts)
}

#[test]
fn resume_last_work_on_the_same_account_resumes_as_before() {
    let (w, _win, mut c, sid, starts) = resume_after_a_kill("acctsame", |_| {});
    c.until("master and ana resumed", |_| {
        let now = started_argvs(&w);
        now.len() == starts + 2 && now[starts..].iter().all(|a| resumed(a).is_some())
    });
    assert!(started_argvs(&w)[starts..].iter().any(|a| resumed(a) == Some(sid.as_str())));
    std::thread::sleep(Duration::from_millis(3000));
    assert!(account_messages(&w).is_empty(), "{:?}", account_messages(&w));
}

#[test]
fn resume_last_work_on_another_account_resumes_nothing_and_says_it_once() {
    let (w, _win, mut c, _, starts) = resume_after_a_kill("acctother", |w| sign_in(w, "a", "zoe"));
    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
    std::thread::sleep(Duration::from_millis(3000));
    let now = started_argvs(&w);
    assert_eq!(now.len(), starts + 1, "the master only: {now:?}");
    assert!(!now[starts].iter().any(|a| a == "--resume"), "{now:?}");
    assert!(pane_named(&mut c, "ana").is_none());
    let got = account_messages(&w);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(reference(&got[0], "ACCOUNT_WORKER\tana").contains("hello ana"));
    assert!(reference(&got[0], "ACCOUNT_MASTER").contains("previous master conversation"));
}

/// Pass: claude's question about a session of another account is read as a dialog: the worker's brief is not typed into it.
#[test]
fn nothing_is_typed_into_the_other_account_question() {
    let w = World::new("acctdialog");
    let win = attach_restorable(&w);
    win.wait_for("Claude Code");
    let mut c = w.ctl();
    tool(&mut c, "master_start", json!({"title": "dialog test"}));
    std::fs::write(w.dir.join("cfg/own.json"), json!({"mode": "owner"}).to_string()).unwrap();
    std::fs::create_dir_all(w.dir.join("own")).unwrap();
    tool(&mut c, "worker_start", json!({"name": "own", "cwd": w.dir.join("own"), "brief": "BRIEF-FOR-OWN"}));
    c.until("read as a dialog", |c| pane_named(c, "own").is_some_and(|p| p["ui"] == "dialog"));
    let sent = c.call(json!({"op": "tool", "name": "worker_send", "args": {"name": "own", "text": "SENT-TO-OWN"}}));
    assert_eq!(sent["is_error"], true, "{sent}");
    std::thread::sleep(Duration::from_millis(1500));
    let raw = raw(&w, "master");
    assert!(!contains(&raw, b"BRIEF-FOR-OWN") && !contains(&raw, b"SENT-TO-OWN"));
    assert_eq!(pane_named(&mut c, "own").unwrap()["ui"], "dialog");
}

/// Pass: `prefix a` lists the saved commands with who each is signed in to, and Enter on the other account opens the master with it.
#[test]
fn the_account_box_lists_the_commands_and_switches() {
    let w = World::new("acctbox");
    sign_in(&w, "a", "ann");
    sign_in(&w, "b", "bob");
    let mut win = accounts_window(&w);
    let (mut c, _) = start_on_a(&w, &mut win, &[("ana", 1)]);
    let starts = started_argvs(&w).len();
    win.send(b"\x1da");
    let t = win.wait_for("now: a · max · ann@example.com");
    assert!(t.contains("❯ b  max bob@example.com") && t.contains("not logged in: /login with that command first"), "{t}");
    println!("{t}");
    win.send(b"\r");
    win.wait_for("nothing of the old account is resumed");
    c.until("ana is closed", |c| pane_named(c, "ana").is_none());
    c.until("the new master started", |_| started_argvs(&w).len() == starts + 1);
}

/// Pass: claude ended and the home screen opened another saved command: nothing is resumed, the old workers are replaced, one message.
#[test]
fn another_command_from_the_home_screen_replaces_the_old_workers() {
    let w = World::new("acctopen");
    sign_in(&w, "a", "ann");
    sign_in(&w, "b", "bob");
    let mut win = accounts_window(&w);
    let (mut c, _) = start_on_a(&w, &mut win, &[("ana", 1)]);
    let r = c.call(json!({"op": "input", "pane": 1, "data": base64::engine::general_purpose::STANDARD.encode("/exit")}));
    assert_eq!(r["ok"], true, "{r}");
    c.call(json!({"op": "input", "pane": 1, "data": base64::engine::general_purpose::STANDARD.encode("\r")}));
    win.wait_for(HOME_TEXT);
    win.send(b"\x1b[B");
    win.wait_for("▸ b");
    win.send(b"\r");
    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
    std::thread::sleep(Duration::from_millis(3000));
    let got = account_messages(&w);
    assert_eq!(got.len(), 1, "{got:?}");
    reference(&got[0], "ACCOUNT_WORKER\tana");
    reference(&got[0], "ACCOUNT_MASTER");
    assert!(pane_named(&mut c, "ana").is_none());
}

/// Pass: a restart of the window after the account of the running command changed resumes nothing and says it once.
#[test]
fn a_restart_on_another_account_resumes_nothing() {
    let w = World::new("acctrestart");
    sign_in(&w, "a", "ann");
    let mut win = accounts_window(&w);
    let (mut c, _) = start_on_a(&w, &mut win, &[("ana", 1)]);
    let (daemon, starts) = (w.daemon_pid(), started_argvs(&w).len());
    sign_in(&w, "a", "zoe");
    let r = c.call(json!({"op": "layout", "action": "restart"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("a new daemon", |_| daemon_pid_now(&w).is_some_and(|p| p != daemon));
    let mut c = w.ctl();
    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
    std::thread::sleep(Duration::from_millis(3000));
    let now = started_argvs(&w);
    assert_eq!(now.len(), starts + 1, "the master only: {now:?}");
    assert!(!now[starts].iter().any(|a| a == "--resume"), "{now:?}");
    assert!(pane_named(&mut c, "ana").is_none());
    let got = account_messages(&w);
    assert_eq!(got.len(), 1, "{got:?}");
    reference(&got[0], "ACCOUNT_WORKER\tana");
}

/// Pass: from a window on account `a`, `worker_start account=b` runs a worker under `b`'s folder (its session file is there), the window
/// and master_status name the account, the master hears its turn end, a restart of the window resumes it under `b`, and a switch of the
/// window to another account leaves it running.
#[test]
fn a_worker_on_another_account_starts_reports_resumes_and_stays_through_a_switch() {
    let w = World::new("acctworker");
    sign_in(&w, "a", "ann");
    sign_in(&w, "b", "bob");
    sign_in(&w, "d", "dee");
    let line = |n: &str| format!("[[command]]\nname = \"{n}\"\nline = \"CLAUDE_CONFIG_DIR={}/acct-{n} claude\"\n", w.dir.display());
    std::fs::write(w.dir.join("commands.toml"), line("a") + &line("b") + &line("c") + &line("d")).unwrap();
    let mut win = accounts_window_env(&w, &[("FAKE_PER_ACCOUNT", w.dir.to_str().unwrap())]);
    let (mut c, _) = start_on_a(&w, &mut win, &[("ana", 1)]);
    std::fs::create_dir_all(w.dir.join("bee")).unwrap();
    std::fs::write(w.dir.join("cfg/bee.json"), json!({"mode": "idle", "work_s": 1}).to_string()).unwrap();
    let start = |c: &mut Ctl, account: &str, quote: &str| c.call(json!({"op": "tool", "name": "worker_start", "args": {"name": "bee", "cwd": w.dir.join("bee"), "brief": "hello bee", "account": account, "user_quote": quote}}));

    // the account needs words the user typed to the master: none, or words nobody typed, start nothing
    let words = "please run bee on the account b";
    for (quote, why) in [("", "account needs user_quote"), (words, "account: user_quote refused")] {
        let r = start(&mut c, "b", quote);
        assert!(r["is_error"] == true && r["text"].as_str().unwrap().contains(why), "{r}");
    }
    assert!(pane_named(&mut c, "bee").is_none());
    c.until("the master idle", |c| c.state(1)["ui"] == "idle");
    type_into(&mut c, 1, words);
    c.until("the master's turn is over", |c| logged(&w).iter().any(|t| t.1 == words) && c.state(1)["ui"] == "idle");

    for (account, why) in [("nobody", "no saved command `nobody` (the saved ones: a, b, c, d)"), ("c", "not logged in")] {
        let r = start(&mut c, account, words);
        assert!(r["is_error"] == true && r["text"].as_str().unwrap().contains(why), "{r}");
    }
    assert!(pane_named(&mut c, "bee").is_none());
    let r = start(&mut c, "b", words);
    assert!(r["is_error"] == false && r["text"].as_str().unwrap().contains("WORKER_ACCOUNT\tbee\tb"), "{r}");
    let sid = meta_of(&w, "bee")["session_id"].as_str().unwrap().to_string();
    c.until("its session is written under b", |_| session_file(&w, "b", &sid).is_some());
    assert!(session_file(&w, "a", &sid).is_none());
    c.until("the master hears its turn end", |_| logged(&w).iter().any(|t| t.1.contains("STOPPED\tbee") || t.1.contains("STOPPED bee")));
    assert_eq!(pane_named(&mut c, "bee").unwrap()["account"], "b");
    assert!(pane_named(&mut c, "ana").unwrap().get("account").is_none());
    let status = tool(&mut c, "master_status", json!({}));
    assert!(status.lines().any(|l| l.contains("bee") && l.ends_with("acct=b")), "{status}");
    println!("{}", win.wait_for("bee  @b"));

    let (daemon, starts) = (w.daemon_pid(), started_argvs(&w).len());
    let r = c.call(json!({"op": "layout", "action": "restart"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("a new daemon", |_| daemon_pid_now(&w).is_some_and(|p| p != daemon));
    let mut c = w.ctl();
    c.until("bee is resumed", |c| started_argvs(&w)[starts..].iter().any(|a| resumed(a) == Some(sid.as_str())) && pane_named(c, "bee").is_some_and(|p| p["ui"] == "idle"));
    assert_eq!(pane_named(&mut c, "bee").unwrap()["account"], "b");
    assert!(account_messages(&w).is_empty(), "{:?}", account_messages(&w));

    c.until("the window knows the master's account again", |c| account(c, json!({"action": "list"}))["rows"][0]["state"] == "current");
    let pid = pane_named(&mut c, "bee").unwrap()["pid"].clone();
    let r = account(&mut c, json!({"action": "switch", "name": "d"}));
    assert!(r["ok"] == true && r["asked"] == true, "{r}");
    // the question (the master's own conversation) does not offer to move bee; Enter takes its default, No
    let q = asked(&mut c, 1);
    assert!(q["lines"].to_string().contains("master ") && !q["lines"].to_string().contains("bee "), "{q}");
    c.call(json!({"op": "input", "pane": 1, "data": base64::engine::general_purpose::STANDARD.encode("\r")}));
    c.until("the old worker is closed", |c| pane_named(c, "ana").is_none());
    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
    let msg = account_messages(&w).remove(0);
    assert!(msg.contains("ACCOUNT_WORKER\tana") && msg.contains("ACCOUNT_KEPT\tbee\taccount=b") && !msg.contains("ACCOUNT_WORKER\tbee"), "{msg}");
    let bee = pane_named(&mut c, "bee").expect("bee still runs");
    assert_eq!((&bee["pid"], &bee["proc"]), (&pid, &json!("alive")));
}

// ---- another account: the user is asked, and on a yes the conversations go on there ----------------------------------------------------

/// `ann` on `a`, `bob` on `b`, sessions kept per account like claude's; a master that has had a turn, `ana` done and `cy` mid-turn.
fn two_accounts(name: &str) -> (World, Win, Ctl, String, String) {
    let w = World::new(name);
    sign_in(&w, "a", "ann");
    sign_in(&w, "b", "bob");
    let mut win = accounts_window_env(&w, &[("FAKE_PER_ACCOUNT", w.dir.to_str().unwrap()), ("MASTER_AGENT_RESUME_WAIT_S", "20")]);
    let (mut c, sid) = start_on_a(&w, &mut win, &[("ana", 1), ("cy", 300)]);
    type_into(&mut c, 1, "hello master");
    c.until("the master's turn is written down", |c| c.state(1)["ui"] == "idle" && session_file(&w, "a", &sid).is_some_and(|p| std::fs::read_to_string(p).unwrap().contains("end_turn")));
    let cy = meta_of(&w, "cy")["session_id"].as_str().unwrap().to_string();
    (w, win, c, sid, cy)
}

fn type_into(c: &mut Ctl, pane: u64, text: &str) {
    for bytes in [text, "\r"] {
        let r = c.call(json!({"op": "input", "pane": pane, "data": base64::engine::general_purpose::STANDARD.encode(bytes)}));
        assert_eq!(r["ok"], true, "{r}");
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// The transcript of session `sid` in the config folder `acct-<folder>`.
fn session_file(w: &World, folder: &str, sid: &str) -> Option<PathBuf> {
    let projects = std::fs::read_dir(w.dir.join(format!("acct-{folder}/projects"))).ok()?;
    projects.flatten().map(|d| d.path().join(format!("{sid}.jsonl"))).find(|p| p.is_file())
}

fn meta_of(w: &World, name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(w.dir.join(format!(".claude/session-bridge-notes/workers/{name}/meta.json"))).unwrap()).unwrap()
}

/// The question on `pane`: its choices as a device gets them.
fn asked(c: &mut Ctl, pane: u64) -> Value {
    c.until("the question", |c| c.state(pane)["ask"]["title"] == "Resume on another account?");
    std::thread::sleep(Duration::from_millis(700)); // (a question is answered once it has stood a moment)
    c.state(pane)["ask"].clone()
}

/// The start of `sid`'s fork among the starts of claude.
fn fork_of(w: &World, sid: &str) -> Option<String> {
    let argvs = started_argvs(w);
    let a = argvs.iter().find(|a| resumed(a) == Some(sid) && a.iter().any(|x| x == "--fork-session"))?;
    a.iter().position(|x| x == "--session-id").map(|i| a[i + 1].clone())
}

/// Pass: the account box's switch asks first and changes nothing until the answer. Yes (a person's keys) copies the master's and the
/// unfinished worker's session, 0600, resumes both as forks, answers claude's two questions, continues the cut turn once, and keeps the
/// worker's claim; the finished worker is closed with a reference file as before.
#[test]
fn a_switch_answered_yes_resumes_the_conversations_on_the_other_account() {
    let (w, _win, mut c, sid, cy) = two_accounts("resumeyes");
    // cy's fork ends on an id of claude's own, not the one it was given
    let branched = "11111111-2222-4333-8444-555555555555";
    std::fs::write(w.dir.join("acct-b/branch-to-cy"), branched).unwrap();
    let starts = started_argvs(&w).len();
    let r = account(&mut c, json!({"action": "switch", "name": "b"}));
    assert!(r["ok"] == true && r["asked"] == true, "{r}");
    let q = asked(&mut c, 1);
    let body = q["lines"].to_string();
    assert!(body.contains("b (b•••@") || body.contains("b (b•••@example.com)"), "{q}");
    assert!(body.contains("master ") && body.contains("cy ") && !body.contains("ana "), "{q}");
    let labels: Vec<(&str, bool)> = q["options"].as_array().unwrap().iter().map(|o| (o["text"].as_str().unwrap(), o["cursor"] == true)).collect();
    assert_eq!(labels, [("Yes, resume them all", false), ("No, start fresh from reference files", true)]);
    assert!(started_argvs(&w).len() == starts && pane_named(&mut c, "cy").is_some() && session_file(&w, "b", &sid).is_none(), "nothing before the answer");

    for keys in ["\x1b[A", "\r"] {
        c.call(json!({"op": "input", "pane": 1, "data": base64::engine::general_purpose::STANDARD.encode(keys)}));
        std::thread::sleep(Duration::from_millis(200));
    }
    c.until("both forks started", |_| fork_of(&w, &sid).is_some() && fork_of(&w, &cy).is_some());
    let new_master = fork_of(&w, &sid).unwrap();
    for old in [&sid, &cy] {
        let copy = session_file(&w, "b", old).expect("copied");
        assert_eq!(std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o600);
    }
    c.until("the master is at its prompt as the fork", |c| c.state(1)["session_id"] == json!(new_master) && c.state(1)["ui"] != "dialog");
    // the order: claude's two questions, each answered on the wanted line, then (and only then) the message
    let told = |w: &World| -> Vec<Value> {
        let log = std::fs::read_to_string(w.dir.join("master.log")).unwrap_or_default();
        log.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["sid"] == json!(branched)).collect()
    };
    c.until("cy is told to go on", |_| told(&w).iter().any(|v| v["text"].as_str().is_some_and(|x| x.contains("switched Claude accounts"))));
    std::thread::sleep(Duration::from_millis(1500));
    let got = told(&w);
    let message = got.iter().position(|v| v["text"].is_string()).unwrap();
    assert_eq!(got.iter().filter(|v| v["text"].is_string()).count(), 1, "{got:?}");
    assert!(got[..message].iter().all(|v| v["typed"].is_null()) && !got.iter().any(|v| v["typed"].is_string()), "{got:?}");
    for (dialog, choice) in [("owner1", 2), ("owner2", 0)] {
        let answers: Vec<&Value> = got[..message].iter().filter(|v| v["dialog"] == dialog).collect();
        assert!(!answers.is_empty() && answers.iter().all(|v| v["choice"] == choice), "{dialog}: {got:?}");
    }
    assert!(pane_named(&mut c, "cy").is_some() && pane_named(&mut c, "ana").is_none());
    // every record follows the id claude ended on: the worker, its focus, its claim
    c.until("the records name the final id", |_| meta_of(&w, "cy")["session_id"] == json!(branched));
    let meta = meta_of(&w, "cy");
    assert!(meta["account"].as_str().unwrap().ends_with("acct-b") && meta["stopped"] != true, "{meta}");
    let focus = std::fs::read_to_string(w.dir.join(format!(".claude/session-bridge-notes/focus/{}/focus.json", meta["focus"].as_str().unwrap()))).unwrap();
    let focus: Value = serde_json::from_str(&focus).unwrap();
    let ids = |key: &str, field: &str| focus[key].as_array().unwrap().iter().map(|x| x[field].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let want = format!("cli_{branched}");
    assert!(ids("workers", "id") == [want.clone()] && ids("claims", "worker") == [want], "{focus}");
    assert_eq!(focus["session"]["host"], json!(format!("cli_{new_master}")), "{focus}");

    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
    std::thread::sleep(Duration::from_millis(2000));
    let got = account_messages(&w);
    assert_eq!(got.len(), 1, "{got:?}");
    let msg = &got[0];
    assert!(msg.contains("ACCOUNT\tto=b") && msg.contains("ACCOUNT_RESUMED\tcy\t") && msg.contains("ACCOUNT_WORKER\tana\tdone\t"), "{msg}");
    assert!(!msg.contains("ACCOUNT_MASTER\t") && !msg.contains("example.com"), "{msg}");
    // the focus, the worker and its claim went with the new ids
    let status = tool(&mut c, "master_status", json!({}));
    assert!(status.contains("src/cy") && !status.contains("src/ana") && !status.contains("NOT_ATTACHED"), "{status}");
}

/// Pass: Enter on the question as it stands is No: exactly the reference-file way, nothing of the old account is copied or resumed.
#[test]
fn a_switch_answered_no_starts_fresh_and_copies_nothing() {
    let (w, _win, mut c, sid, cy) = two_accounts("resumeno");
    let r = account(&mut c, json!({"action": "switch", "name": "b"}));
    assert_eq!(r["asked"], true, "{r}");
    asked(&mut c, 1);
    type_into(&mut c, 1, "");
    c.until("the old workers are closed", |c| pane_named(c, "ana").is_none() && pane_named(c, "cy").is_none());
    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
    std::thread::sleep(Duration::from_millis(2000));
    let got = account_messages(&w);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(reference(&got[0], "ACCOUNT_WORKER\tcy").contains("state: cut"));
    reference(&got[0], "ACCOUNT_MASTER");
    assert!(started_argvs(&w).iter().all(|a| !a.iter().any(|x| x == "--fork-session")));
    assert!(session_file(&w, "b", &sid).is_none() && session_file(&w, "b", &cy).is_none());
}

/// Pass: a session claude will not fork falls back to its reference file and a second message; the others stay resumed.
#[test]
fn a_resume_that_fails_falls_back_to_the_reference_file() {
    let (w, _win, mut c, sid, cy) = two_accounts("resumefail");
    std::fs::write(w.dir.join("acct-b/refuse-fork-cy"), "").unwrap();
    account(&mut c, json!({"action": "switch", "name": "b"}));
    asked(&mut c, 1);
    type_into(&mut c, 1, "1");
    c.until("cy is closed", |c| pane_named(c, "cy").is_none() && fork_of(&w, &cy).is_some());
    c.until("cy's reference file is told", |_| account_messages(&w).iter().any(|m| m.contains("ACCOUNT_WORKER\tcy\t")));
    let got = account_messages(&w);
    let msg = got.iter().find(|m| m.contains("ACCOUNT_WORKER\tcy\t")).unwrap();
    assert!(reference(msg, "ACCOUNT_WORKER\tcy").contains("hello cy"));
    let meta = meta_of(&w, "cy");
    assert!(meta["session_id"] == json!(cy) && meta["stopped"] == true, "the old session is named again: {meta}");
    assert!(fork_of(&w, &sid).is_some(), "the master's was resumed");
}

/// Pass: `/login` in the running master asks about the unfinished workers in a pane of its own; yes forks them in the same folder.
#[test]
fn a_login_in_place_asks_in_a_pane_of_its_own() {
    let (w, _win, mut c, sid, cy) = two_accounts("resumelogin");
    sign_in(&w, "a", "bob");
    type_into(&mut c, 1, "next");
    c.until("a pane that asks", |c| pane_named(c, "account").is_some());
    let pane = pane_named(&mut c, "account").unwrap()["pane"].as_u64().unwrap();
    let q = asked(&mut c, pane);
    assert!(q["lines"].to_string().contains("cy ") && !q["lines"].to_string().contains("master "), "{q}");
    type_into(&mut c, pane, "1");
    c.until("cy forked", |_| fork_of(&w, &cy).is_some());
    c.until("the question's pane is gone", |c| pane_named(c, "account").is_none());
    c.until("told", |_| account_messages(&w).iter().any(|m| m.contains("ACCOUNT_RESUMED\tcy\t")));
    assert!(fork_of(&w, &sid).is_none(), "claude keeps the master's conversation itself");
}

/// Pass: a restart after the running command's account changed asks before anything starts; yes resumes the fork.
#[test]
fn a_restart_on_another_account_asks_first() {
    let (w, _win, mut c, sid, cy) = two_accounts("resumerestart");
    // (the window's events reach the master first: a prompt after the sign-in would tell the running window itself)
    std::thread::sleep(Duration::from_millis(6000));
    c.until("the master idle", |c| c.state(1)["ui"] == "idle");
    let (daemon, starts) = (w.daemon_pid(), started_argvs(&w).len());
    sign_in(&w, "a", "zoe");
    let r = c.call(json!({"op": "layout", "action": "restart"}));
    assert_eq!(r["ok"], true, "{r}");
    c.until("a new daemon", |_| daemon_pid_now(&w).is_some_and(|p| p != daemon));
    let mut c = w.ctl();
    c.until("the new window's master", |c| !c.list().is_empty());
    asked(&mut c, 1);
    assert_eq!(started_argvs(&w).len(), starts, "nothing starts before the answer");
    type_into(&mut c, 1, "1");
    c.until("both forks", |_| fork_of(&w, &sid).is_some() && fork_of(&w, &cy).is_some());
    c.until("the ACCOUNT message", |_| !account_messages(&w).is_empty());
}

/// Pass: `workers.toml` next to `commands.toml` picks a worker's model and args by the `type` the master labels: the reply, the
/// pane state and the real command line of the worker (the built binary, fake claude, no window interaction) all show the rule.
#[test]
fn a_worker_rule_picks_the_model_and_args_by_type() {
    let w = World::new("workrules");
    sign_in(&w, "a", "ann");
    let argv_log = w.dir.join("argv.log");
    let argv_log_s = argv_log.display().to_string();
    let mut win = accounts_window_env(&w, &[("FAKE_ARGV", &argv_log_s)]);
    let (mut c, _) = start_on_a(&w, &mut win, &[]);
    std::fs::write(
        w.dir.join("workers.toml"),
        "[types]\nrelease = \"Shipping a version\"\n\n[[rule]]\nwhen = { type = \"release\" }\nuse = { model = \"rule-model\", args = [\"--effort\", \"high\"] }\n",
    )
    .unwrap();
    let cwd = w.dir.join("bee");
    std::fs::create_dir_all(&cwd).unwrap();
    let text = tool(&mut c, "worker_start", json!({"name": "bee", "cwd": cwd, "brief": "hello bee", "type": "release"}));
    assert!(text.contains("WORKER_RULE\tbee\t#1"), "{text}");
    assert!(text.contains("type=release") && text.contains("model=rule-model"), "{text}");
    c.until("the bee pane is up with the rule shown", |c| pane_named(c, "bee").is_some_and(|p| p["rule"] == "#1"));
    c.until("the worker's argv names the rule's model and args", |_| {
        std::fs::read_to_string(&argv_log).unwrap_or_default().lines().any(|l| {
            let a: Vec<String> = serde_json::from_str(l).unwrap_or_default();
            let model = a.iter().position(|x| x == "--model").and_then(|i| a.get(i + 1)).map(String::as_str) == Some("rule-model");
            let args = a.len() >= 2 && a[a.len() - 2] == "--effort" && a[a.len() - 1] == "high";
            model && args
        })
    });
    assert!(text.contains("STARTED\tbee\t"), "{text}");
}
