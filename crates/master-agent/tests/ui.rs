//! UI-in-a-PTY: master-agent runs inside its own PTY whose output feeds a vt100 "outer terminal"; the test sends keys,
//! mouse, paste and resizes and reads the outer screen.
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::num::NonZeroU16;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "../../ma-update/tests/common/mod.rs"]
mod fake;

const BIN: &str = env!("CARGO_BIN_EXE_master-agent");
/// How long a wait for the screen may take before the test fails. It costs nothing when the thing comes (the wait returns at once), so it is
/// generous: on a loaded machine the first frame alone has taken over 20 s.
const WAIT: Duration = Duration::from_secs(60);
/// the frames of a busy worker's dot (ma-ui dots.rs)
const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

#[derive(Default)]
struct Cb {
    clip: Vec<String>,
}
impl vt100::Callbacks for Cb {
    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _ty: &[u8], data: &[u8]) {
        self.clip.push(String::from_utf8_lossy(data).into_owned());
    }
}

struct Outer {
    master: Box<dyn MasterPty + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    term: Arc<Mutex<vt100::Parser<Cb>>>,
    raw: Arc<Mutex<Vec<u8>>>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    dir: PathBuf,
}

/// What the simulated outer terminal answers when the window asks (the real terminal's job).
#[derive(Clone, Copy, PartialEq)]
enum Term {
    /// answers nothing
    Silent,
    /// answers DA1 only: no kitty keyboard protocol (Terminal.app, plain xterm)
    Legacy,
    /// answers DA1 and `CSI ? u` (kitty, Ghostty, iTerm2 >= 3.5, WezTerm, ...)
    Kitty,
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap()
}

fn fake_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake_claude.py").canonicalize().unwrap()
}

impl Outer {
    /// env: extra variables for master-agent (and so for the master pane)
    fn launch(name: &str, cols: u16, rows: u16, env: &[(&str, &str)]) -> Outer {
        Outer::launch_with(name, cols, rows, env, true)
    }

    /// master_cmd: false = no `-- <cmd>` at all (the default master pane)
    fn launch_with(name: &str, cols: u16, rows: u16, env: &[(&str, &str)], master_cmd: bool) -> Outer {
        Outer::launch_term(name, cols, rows, env, master_cmd, Term::Legacy)
    }

    fn launch_term(name: &str, cols: u16, rows: u16, env: &[(&str, &str)], master_cmd: bool, kind: Term) -> Outer {
        // per process: copies of the suite can run side by side (a shared dir made them delete each other's state)
        let dir = PathBuf::from(format!("/tmp/ma-ui-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // a "claude" wrapper so the window injects its hooks like it does for the real one
        let wrapper = dir.join("claude");
        // MA_TEST_REAL_CLAUDE=<path>: the real claude behind the wrapper (opt-in tests only)
        let real = env.iter().find(|(k, _)| *k == "MA_TEST_REAL_CLAUDE").map(|(_, v)| format!("{v} --model haiku --permission-mode default --setting-sources project"));
        let body = real.unwrap_or_else(|| format!("python3 -I {}", fake_path().display()));
        std::fs::write(&wrapper, format!("#!/bin/sh\nexec {body} \"$@\"\n")).unwrap();
        std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let pty = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        // MA_TEST_BIN=<path>: run another copy of the binary (the update tests replace the file they run from, never the cargo-built one)
        let bin = env.iter().find(|(k, _)| *k == "MA_TEST_BIN").map_or(BIN.to_string(), |(_, v)| v.to_string());
        let mut cmd = CommandBuilder::new("/bin/sh");
        // MA_TEST_MASTER_CMD=<path>: the command after `--` (e.g. a stand-in named codex)
        let master_cmdline = env.iter().find(|(k, _)| *k == "MA_TEST_MASTER_CMD").map_or_else(|| wrapper.display().to_string(), |(_, v)| v.to_string());
        cmd.args(["-c", &format!("exec {bin} --state-file {d}/state.json {tail} 2>{d}/stderr.txt", d = dir.display(), tail = if master_cmd { format!("-- {master_cmdline}") } else { String::new() })]);
        // MA_TEST_CWD=<folder>: the folder master-agent starts in (one that outlives the window, so a second window finds what the first one saved)
        cmd.cwd(env.iter().find(|(k, _)| *k == "MA_TEST_CWD").map_or(dir.clone(), |(_, v)| PathBuf::from(v)));
        cmd.env_clear();
        for (k, v) in [("PATH", std::env::var("PATH").unwrap()), ("HOME", std::env::var("HOME").unwrap()), ("TERM", "xterm-256color".into()),
                       ("COLORTERM", "truecolor".into()), ("LANG", "en_US.UTF-8".into()), ("SSH_CONNECTION", "1 2 3 4".into()),
                       ("FAKE_LOG", dir.join("master.log").display().to_string()), ("FAKE_RAW", dir.join("master.raw").display().to_string()),
                       ("FAKE_HOOKS", "1".into()), ("FAKE_SOURCE", "resume".into())] {
            cmd.env(k, v);
        }
        cmd.env("MASTER_AGENT_CONFIG", dir.join("commands.toml")); // never the user's own commands file
        cmd.env("MASTER_AGENT_NO_NOTIFY", "1"); // never a real notification on the Mac that runs the tests
        cmd.env("MASTER_AGENT_NO_ONBOARD", "1"); // each test starts in an empty config folder: not the first run it looks like
        for (k, v) in env {
            cmd.env(k, v);
        }
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let term = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(nz(rows), nz(cols), 0, Cb::default())));
        let raw = Arc::new(Mutex::new(Vec::new()));
        let writer = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
        let (t2, r2, w2) = (term.clone(), raw.clone(), writer.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            let mut done = 0; // end of the last query answered
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut r = r2.lock().unwrap();
                r.extend_from_slice(&buf[..n]);
                t2.lock().unwrap().process(&buf[..n]);
                while kind != Term::Silent {
                    let rest = &r[done..];
                    let (da1, kitty) = (find(rest, b"\x1b[c"), find(rest, b"\x1b[?u"));
                    let (at, len, answer): (usize, usize, &[u8]) = match (da1, kitty) {
                        (Some(a), Some(k)) if k < a => (k, 4, if kind == Term::Kitty { b"\x1b[?0u" } else { b"" }),
                        (Some(a), _) => (a, 3, b"\x1b[?62;22c"),
                        (None, Some(k)) => (k, 4, if kind == Term::Kitty { b"\x1b[?0u" } else { b"" }),
                        (None, None) => break,
                    };
                    done += at + len;
                    let _ = w2.lock().unwrap().write_all(answer);
                }
            }
        });
        Outer { master: pty.master, writer, term, raw, child, dir }
    }

    /// The screen as text, a busy worker's spinner frame read as its resting dot "●": the dot moves ten times a second and no wait,
    /// settle or snapshot should depend on the frame. The dot tests read `frames`.
    fn text(&self) -> String {
        // (a lone braille char only: the home screen's logo is drawn in braille)
        let braille = |c: Option<&char>| c.is_some_and(|c| ('\u{2800}'..='\u{28ff}').contains(c));
        let t: Vec<char> = self.frames().chars().collect();
        (0..t.len()).map(|i| if SPINNER.contains(&t[i]) && !braille(i.checked_sub(1).and_then(|p| t.get(p))) && !braille(t.get(i + 1)) { '●' } else { t[i] }).collect()
    }

    fn frames(&self) -> String {
        let t = self.term.lock().unwrap();
        let rows: Vec<String> = t.screen().rows(0, t.screen().size().1.get()).map(|r| r.replace('\u{a0}', " ").trim_end().to_string()).collect();
        rows.join("\n").trim_end().to_string()
    }

    fn wait_for(&self, needle: &str) -> String {
        self.wait(&format!("text {needle:?}"), |t| t.contains(needle))
    }

    fn wait(&self, what: &str, pred: impl Fn(&str) -> bool) -> String {
        // a deadline a loaded machine cannot reach: the wait ends as soon as the screen shows it
        let end = Instant::now() + WAIT;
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

    /// The focus is on the session of that name. (The status bar lists no worker: the window itself says, over the control socket.)
    fn wait_focus(&self, name: &str) {
        let mut c = self.ctl();
        let end = Instant::now() + WAIT;
        loop {
            let id = c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().find(|p| p["name"] == name).map(|p| p["pane"].clone());
            if id.is_some_and(|id| info(&mut c)["focus"] == id) {
                return;
            }
            assert!(Instant::now() < end, "{name} never got the focus:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// the screen is the same for 600 ms and no pane is still "starting"
    fn settle(&self) -> String {
        let end = Instant::now() + WAIT;
        let mut last = (self.text(), Instant::now());
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let t = self.text();
            if norm(&t) != norm(&last.0) {
                // (second counters tick all the time: two of them out of phase would never leave a quiet 600 ms)
                last = (t, Instant::now());
            } else if last.1.elapsed() >= Duration::from_millis(600) && !t.contains('◌') {
                return t;
            }
            assert!(Instant::now() < end, "screen never settled:\n{}", last.0);
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        let mut w = self.writer.lock().unwrap();
        if w.write_all(bytes).is_err() || w.flush().is_err() {
            drop(w);
            let code = self.exited(3);
            panic!("the pty is gone: master-agent exited with {code:?}; stderr:\n{}", std::fs::read_to_string(self.dir.join("stderr.txt")).unwrap_or_default());
        }
    }

    fn resize(&self, cols: u16, rows: u16) {
        // the outer screen first: master-agent redraws as soon as it gets SIGWINCH, and that frame must land on a screen of the new size
        self.term.lock().unwrap().screen_mut().set_size(nz(rows), nz(cols));
        self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
    }

    fn ctl(&self) -> Ctl {
        // the discovery file is written once the socket is bound: a poll with a deadline a loaded machine cannot reach
        let end = Instant::now() + Duration::from_secs(60);
        while !self.dir.join("state.json").exists() {
            assert!(Instant::now() < end, "no state.json after 60 s; stderr:\n{}\nouter screen:\n{}", std::fs::read_to_string(self.dir.join("stderr.txt")).unwrap_or_default(), self.text());
            std::thread::sleep(Duration::from_millis(20));
        }
        let st: Value = serde_json::from_str(&std::fs::read_to_string(self.dir.join("state.json")).unwrap()).unwrap();
        let s = UnixStream::connect(st["sock"].as_str().unwrap()).unwrap();
        let mut c = Ctl { r: BufReader::new(s.try_clone().unwrap()), w: s, hook_settings: String::new(), dir: self.dir.clone() };
        let r = c.call(json!({"op": "hello", "proto": 1, "token": st["token"]}));
        assert_eq!(r["ok"], true, "{r}");
        c.hook_settings = r["hook_settings"].as_str().unwrap().to_string();
        c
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
}

impl Drop for Outer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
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
        let end = Instant::now() + WAIT;
        loop {
            let r = self.call(json!({"op": "layout", "action": "focus", "pane": pane}));
            if r["ok"] == true {
                return;
            }
            assert!(Instant::now() < end, "focus {pane}: {r}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// a fake-claude worker pane, like worker_tui.py starts one
    fn worker(&mut self, name: &str, mode: &str, extra: &[(&str, &str)]) -> u64 {
        let mut env = json!({"PATH": std::env::var("PATH").unwrap(), "HOME": std::env::var("HOME").unwrap(), "FAKE_MODE": mode,
            "FAKE_LOG": self.dir.join(format!("{name}.log")), "FAKE_RAW": self.dir.join(format!("{name}.raw")), "FAKE_HOOKS": "1", "FAKE_SOURCE": "resume"});
        for (k, v) in extra {
            env[*k] = json!(v);
        }
        let r = self.call(json!({"op": "spawn", "name": name, "cwd": self.dir, "env": env,
            "argv": ["python3", "-I", fake_path(), "--settings", self.hook_settings]}));
        assert_eq!(r["ok"], true, "{r}");
        r["pane"].as_u64().unwrap()
    }
}

/// A request sent by the fake claude of `pane` itself (FAKE_RELAY=<relay>), as claude's own hooks are; its answer.
fn from_pane(relay: &Path, pane: u64, req: &Value) -> Value {
    let (tmp, file, reply) = (relay.join(format!("{pane}.tmp")), relay.join(format!("{pane}.req")), relay.join(format!("{pane}.reply")));
    let _ = std::fs::remove_file(&reply);
    std::fs::write(&tmp, req.to_string()).unwrap();
    std::fs::rename(&tmp, &file).unwrap();
    let mut got = None;
    until("the pane's own request is answered", 20, || {
        got = std::fs::read(&reply).ok().and_then(|b| serde_json::from_slice(&b).ok());
        got.is_some()
    });
    got.unwrap()
}

/// Make a snapshot independent of timing: "busy 12s" -> "busy Ns".
fn norm(t: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // ("(9s ago)": the age line of an ended worker's box)
        if chars[i].is_ascii_digit() && (i == 0 || matches!(chars[i - 1], ' ' | '(')) {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j < chars.len() && matches!(chars[j], 's' | 'm' | 'h') && (j + 1 == chars.len() || !chars[j + 1].is_alphanumeric()) {
                // keep the line's width: "9s" and "12s" must give the same text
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

/// The status bar as drawn, its rows joined: from the row with "prefix:" down. Empty while a banner has the start of it.
fn bar(t: &str) -> String {
    let rows: Vec<&str> = t.lines().collect();
    let at = rows.iter().rposition(|l| l.contains("prefix: ") || l.contains("PREFIX: "));
    at.map_or(String::new(), |i| rows[i..].join("  "))
}

fn snap(o: &Outer) -> String {
    dir_placeholder(o, norm(&o.text()))
}

/// A right-aligned age on a card ("   9s│", "  12s│") keeps its right edge and loses its digits: the span of spaces and age is the same text whatever the age.
fn norm_cards(t: &str) -> String {
    t.lines()
        .map(|l| {
            let c: Vec<char> = l.chars().collect();
            let mut out = String::new();
            let mut i = 0;
            while i < c.len() {
                if c[i].is_ascii_digit() && (i == 0 || c[i - 1] == ' ') {
                    let mut j = i;
                    while j < c.len() && c[j].is_ascii_digit() {
                        j += 1;
                    }
                    // (a board card leaves a blank or two between the age and its edge)
                    let edge = |from: usize| c[from..].iter().position(|ch| *ch != ' ').map_or(true, |p| p <= 3 && matches!(c[from + p], '│' | '┃'));
                    if j < c.len() && matches!(c[j], 's' | 'm' | 'h') && edge(j + 1) {
                        // spaces already written before the age belong to it
                        let spaces = out.chars().rev().take_while(|ch| *ch == ' ').count();
                        let keep = out.len() - spaces;
                        out.truncate(keep);
                        out.extend(std::iter::repeat(' ').take(spaces + (j - i + 1) - 2));
                        out.push('N');
                        out.push(c[j]);
                        i = j + 1;
                        continue;
                    }
                }
                out.push(c[i]);
                i += 1;
            }
            out
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The screen of a window with the dashboard on it: ages masked (the ones in cards by their right edge, the others as in `norm`).
fn snap_dash(o: &Outer) -> String {
    // how many events the master answers in one turn depends on how they batch ("answered 3 lines" / "answered 5 lines"): the count is masked
    let t = norm(&norm_cards(&o.text()));
    let t = t
        .lines()
        .map(|l| match l.find("answered ") {
            Some(b) => {
                let (head, rest) = l.split_at(b + 9);
                let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
                if digits > 0 && rest[digits..].starts_with(" lines") { format!("{head}{}{}", "N".repeat(digits), &rest[digits..]) } else { l.to_string() }
            }
            None => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    dir_placeholder(o, t)
}

/// The work dir name differs per process: the placeholder keeps the width of the path it replaces, so no column moves.
fn dir_placeholder(o: &Outer, text: String) -> String {
    let (private, plain) = (format!("/private{}", o.dir.display()), o.dir.display().to_string());
    let pad = |p: &str| format!("<dir>{}", " ".repeat(p.chars().count().saturating_sub(5)));
    // the path may be cut by the pane's width ("/private/tmp/ma-ui-67248-car"): the longest prefix of it that is on the screen is the part to hide
    let hide = |t: String, full: &str| {
        let cs: Vec<char> = full.chars().collect();
        (12..=cs.len()).rev().map(|n| cs[..n].iter().collect::<String>()).find(|p| t.contains(p.as_str())).map_or(t.clone(), |p| t.replace(&p, &pad(&p)))
    };
    let t = hide(hide(text, &private), &plain);
    // macOS runs in /private/tmp, Linux in /tmp: the snapshots read "<dir>" on both
    let t = t.replace("/private<dir>", "<dir>        ");
    // a board card names the worker's folder without its path, pid and all: the pid reads NNNNN whatever its digits, and the line gives back
    // the cells that adds before its next border (a style run has its columns in it, so the run with the folder's name is left out)
    let (name, pid) = (o.dir.file_name().unwrap().to_string_lossy().into_owned(), std::process::id().to_string());
    let (short, masked) = (format!("ma-ui-{pid}-"), "ma-ui-NNNNN-");
    let more = 5usize.saturating_sub(pid.len());
    let t = t.lines().filter(|l| !(l.contains(&name[..short.len()]) && l.contains("  dim  "))).map(|l| {
        let Some(at) = l.find(&short) else { return l.trim_end().to_string() };
        let mut rest = l[at + short.len()..].to_string();
        if let Some(b) = rest.find('│').filter(|_| more > 0) {
            let spaces = rest[..b].len() - rest[..b].trim_end_matches(' ').len();
            rest.replace_range(b - more.min(spaces)..b, "");
        }
        format!("{}{masked}{rest}", &l[..at]).trim_end().to_string()
    });
    t.collect::<Vec<_>>().join("\n")
}

const PREFIX: &[u8] = b"\x1d";

#[test]
fn ui_three_panes_layout() {
    let mut o = Outer::launch("layout", 160, 40, &[]);
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    c.worker("bob", "idle", &[]);
    o.wait("all three panes idle", |t| t.contains("○ master") && t.contains("○ ana") && t.contains("○ bob"));
    o.settle();
    let t = snap(&o);
    assert!(t.contains(" ○ master  idle"), "{t}");
    assert!(t.contains("ana") && t.contains("bob"));
    assert!(bar(&t).contains("prefix: Ctrl-]"));
    insta::assert_snapshot!("three_panes_160x40", t);
}

fn mouse(b: u16, col: u16, row: u16, press: bool) -> Vec<u8> {
    format!("\x1b[<{};{};{}{}", b, col + 1, row + 1, if press { 'M' } else { 'm' }).into_bytes()
}

fn raw_of(o: &Outer, name: &str) -> Vec<u8> {
    std::fs::read(o.dir.join(format!("{name}.raw"))).unwrap_or_default()
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    find(hay, needle).is_some()
}

#[test]
fn ui_focus_and_keys() {
    let mut o = Outer::launch("focus", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(b"hello");
    o.wait_for("❯ hello");
    assert!(contains(&raw_of(&o, "master"), b"hello") && !contains(&raw_of(&o, "ana"), b"hello"), "keys go to the focused pane only");
    o.send(PREFIX);
    o.send(b"\t");
    o.wait_focus("ana");
    o.send(b"xyz");
    let end = Instant::now() + Duration::from_secs(5);
    while !contains(&raw_of(&o, "ana"), b"xyz") && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(contains(&raw_of(&o, "ana"), b"xyz") && !contains(&raw_of(&o, "master"), b"xyz"));
    o.send(PREFIX);
    o.send(b"]");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "ana"), &[0x1d]), "prefix + ] sends the literal prefix");
    o.send(PREFIX);
    o.send(b"1");
    o.wait_for("[○master]");
    o.settle();
    insta::assert_snapshot!("focus_master_after_switching", bar(&snap(&o)));
}

#[test]
fn ui_zoom_and_column_toggle() {
    let mut o = Outer::launch("zoom", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_focus("ana");
    o.send(PREFIX);
    o.send(b"z");
    let t = o.wait("zoomed: one pane, no divider", |t| !t.contains('│') && t.contains(" ana "));
    assert!(!t.contains("○ master  idle"), "{t}");
    o.settle();
    insta::assert_snapshot!("zoomed_worker", snap(&o));
    o.send(PREFIX);
    o.send(b"z");
    o.wait_for("│");
    // column hide / show through the control socket, like worker.py viewer --detach
    let r = c.call(json!({"op": "layout", "action": "column_hide"}));
    assert_eq!((r["ok"].clone(), r["was_visible"].clone()), (json!(true), json!(true)), "{r}");
    o.wait("column hidden", |t| !t.contains('│') && t.contains("○ master"));
    let r = c.call(json!({"op": "layout", "action": "column_show"}));
    assert_eq!(r["was_visible"], false);
    o.wait_for("│");
}

#[test]
fn ui_scroll_and_copy_over_osc52() {
    let mut o = Outer::launch("scroll", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let r = c.call(json!({"op": "spawn", "name": "log", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"},
        "argv": ["sh", "-c", "seq 1 300; sleep 60"]}));
    assert_eq!(r["ok"], true);
    o.wait_for("300");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_focus("log");
    // wheel up over the worker pane: scrollback, header says so, older lines show
    for _ in 0..3 {
        o.send(&mouse(64, 120, 10, true));
    }
    let t = o.wait("scrolled", |t| t.contains("[scroll +9]"));
    assert!(!t.contains(" 300\n") || t.contains("[scroll"), "{t}");
    // typing snaps back to the live screen
    o.send(&mouse(65, 120, 10, true));
    o.send(&mouse(65, 120, 10, true));
    o.send(&mouse(65, 120, 10, true));
    o.wait("live again", |t| !t.contains("[scroll"));
    // copy mode: g = top, V j = two lines, y = yank -> OSC 52
    o.send(PREFIX);
    o.send(b"[");
    o.wait_for("COPY");
    o.send(b"gVjy");
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if o.term.lock().unwrap().callbacks().clip.iter().any(|c| c == "MQoy") {
            break; // base64("1\n2")
        }
        assert!(Instant::now() < end, "OSC 52 clipboard write with 1\\n2 expected, got {:?}", o.term.lock().unwrap().callbacks().clip);
        std::thread::sleep(Duration::from_millis(50));
    }
    o.wait("copy mode closed with a banner", |t| t.contains("copied 3 chars via osc52"));
    // mouse drag in the pane selects and copies what is on screen under it
    o.term.lock().unwrap().callbacks_mut().clip.clear();
    let before = o.text();
    let rowtext: Vec<String> = before.lines().map(String::from).collect();
    let (row, c0, c1) = (6usize, 89u16, 91u16);
    o.send(&mouse(0, c0, row as u16, true));
    o.send(&mouse(32, c1, row as u16, true));
    o.send(&mouse(0, c1, row as u16, false));
    let want: String = rowtext[row].chars().skip(c0 as usize).take((c1 - c0 + 1) as usize).collect::<String>().trim_end().to_string();
    let want_b64 = {
        use std::process::Command;
        let out = Command::new("sh").arg("-c").arg(format!("printf %s '{}' | base64", want)).output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if o.term.lock().unwrap().callbacks().clip.iter().any(|c| *c == want_b64) {
            break;
        }
        assert!(Instant::now() < end, "drag copy of {want:?} ({want_b64}) expected, got {:?}", o.term.lock().unwrap().callbacks().clip);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn ui_resize_and_narrow_tabs() {
    let mut o = Outer::launch("resize", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.resize(90, 30);
    let t = o.wait("narrow: tab bar, one pane, rule as wide as the window (the fake draws cols-1)", |t| !t.contains('◌') && t.contains("master") && !t.contains('│') && t.lines().any(|l| l.chars().filter(|c| *c == '─').count() == 89));
    assert!(t.lines().next().unwrap().contains("ana"), "tab bar lists every pane: {t}");
    o.settle();
    insta::assert_snapshot!("narrow_90x30", snap(&o));
    o.send(PREFIX);
    o.send(b"2");
    o.wait_focus("ana");
    o.resize(200, 50);
    let t = o.wait("wide: two columns again", |t| !t.contains('◌') && t.contains('│') && t.lines().any(|l| l.chars().filter(|c| *c == '─').count() >= 80 && l.contains('│')));
    let t = o.settle();
    insta::assert_snapshot!("wide_200x50", dir_placeholder(&o, norm(&t)));
}

/// Where a text is on the outer screen: (column, row) of its first char (the panes here are ASCII up to it).
fn at_text(o: &Outer, needle: &str) -> (u16, u16) {
    let t = o.text();
    t.lines().enumerate().find_map(|(y, l)| l.find(needle).map(|b| (l[..b].chars().count() as u16, y as u16))).unwrap_or_else(|| panic!("{needle:?} is not on the screen:\n{t}"))
}

/// A folder with an `open` and an `xdg-open` that only write their arguments to `opened.txt` (the browser is never started); the PATH to use.
fn fake_browser(name: &str) -> (PathBuf, String) {
    let dir = PathBuf::from(format!("/tmp/ma-ui-{}-{name}-bin", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for cmd in ["open", "xdg-open"] {
        std::fs::write(dir.join(cmd), format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >> {}/opened.txt\n", dir.display())).unwrap();
        std::fs::set_permissions(dir.join(cmd), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    (dir, path)
}

fn opened(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("opened.txt")).unwrap_or_default().lines().map(String::from).collect()
}

fn wait_opened(dir: &Path, n: usize) -> Vec<String> {
    let end = Instant::now() + Duration::from_secs(10);
    while opened(dir).len() < n {
        assert!(Instant::now() < end, "the browser was not asked for {n} link(s); got {:?}", opened(dir));
        std::thread::sleep(Duration::from_millis(50));
    }
    opened(dir)
}

/// Pass: a click on a link a pane shows opens its target in the browser: an OSC 8 link whose text is not its target, a long one that claude
/// wraps and links row by row (either row opens the whole URL), and a plain URL (the comma after it is not part of it). A click on other
/// text opens nothing, and the window says what it opened.
#[test]
fn ui_a_click_on_a_link_in_a_pane_opens_its_target_in_the_browser() {
    let (bin, path) = fake_browser("links");
    let mut o = Outer::launch("links", 160, 40, &[("FAKE_LINKS", "1"), ("PATH", &path)]);
    o.wait_for("the docs");
    o.settle();
    let (x, y) = at_text(&o, "the docs");
    click(&mut o, x as u64 + 4, y as u64);
    assert_eq!(wait_opened(&bin, 1), ["https://example.com/docs"]);
    o.wait_for("opened https://example.com/docs");
    let (x, y) = at_text(&o, "wrapped/url");
    click(&mut o, x as u64 + 2, y as u64);
    assert_eq!(wait_opened(&bin, 2)[1], "https://example.com/long/hard/wrapped/url", "the second row of a wrapped link opens the whole URL");
    let (x, y) = at_text(&o, "https://example.com/long/hard/");
    click(&mut o, x as u64 + 25, y as u64);
    assert_eq!(wait_opened(&bin, 3)[2], "https://example.com/long/hard/wrapped/url", "and so does the first row");
    let (x, y) = at_text(&o, "https://example.com/plain");
    click(&mut o, x as u64 + 12, y as u64);
    assert_eq!(wait_opened(&bin, 4)[3], "https://example.com/plain/path?x=1");
    let (x, y) = at_text(&o, "and more");
    click(&mut o, x as u64 + 2, y as u64);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(opened(&bin).len(), 4, "text next to a link is not a link: {:?}", opened(&bin));
    assert!(o.exited(0).is_none());
}

/// Pass: a click on a file: link opens it in the file manager only when it is a folder of this machine; a file is refused and the status bar says why.
#[test]
fn ui_a_click_on_a_folder_link_opens_the_folder_and_a_file_link_is_refused() {
    let (bin, path) = fake_browser("links-file");
    let mut o = Outer::launch("links-file", 160, 40, &[("FAKE_LINKS", "1"), ("PATH", &path)]);
    o.wait_for("the folder");
    o.settle();
    let (x, y) = at_text(&o, "the folder");
    click(&mut o, x as u64 + 3, y as u64);
    let opened = wait_opened(&bin, 1);
    assert!(opened[0].starts_with('/') && opened[0].ends_with("-links-file"), "the folder the window runs in, as a path: {opened:?}");
    o.wait_for("opened file://");
    let (x, y) = at_text(&o, "file link");
    click(&mut o, x as u64 + 3, y as u64);
    o.wait_for("not opened file:///etc/hosts: it is a file, not a folder");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(opened_len(&bin), 1, "a file is never handed to the system: {:?}", opened_len(&bin));
    assert!(o.exited(0).is_none());
}

fn opened_len(dir: &Path) -> usize {
    opened(dir).len()
}

/// Pass: a program that reads the mouse (claude asks for every event) keeps its clicks: a plain click on a link goes to it and opens nothing;
/// a Shift-click (the terminal's usual "not for the program") opens the link and sends nothing.
#[test]
fn ui_in_a_pane_that_reads_the_mouse_only_a_shift_click_opens_a_link() {
    let (bin, path) = fake_browser("links-mouse");
    let mut o = Outer::launch("links-mouse", 160, 40, &[("FAKE_LINKS", "1"), ("FAKE_MOUSE", "1"), ("PATH", &path)]);
    o.wait_for("the docs");
    o.settle();
    let (x, y) = at_text(&o, "the docs");
    click(&mut o, x as u64 + 4, y as u64);
    let end = Instant::now() + Duration::from_secs(10);
    while !contains(&raw_of(&o, "master"), b"\x1b[<0;") {
        assert!(Instant::now() < end, "a plain click reaches the program: {:?}", String::from_utf8_lossy(&raw_of(&o, "master")));
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(opened(&bin).is_empty(), "a plain click does not open it: {:?}", opened(&bin));
    let sent = raw_of(&o, "master").len();
    o.send(&mouse(4, x + 4, y, true));
    o.send(&mouse(4, x + 4, y, false));
    assert_eq!(wait_opened(&bin, 1), ["https://example.com/docs"]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(raw_of(&o, "master").len(), sent, "a Shift-click is not sent to the program");
    assert!(o.exited(0).is_none());
}

/// The OSC 8 links in a stream written to the outer terminal: (id, target, text), a link's neighbouring cells (each is written as its own
/// open + glyph + close) joined into one. Panics on a sequence that is not an OSC 8 ended by ST (ESC \\): that is the "nothing else injected" check.
fn osc8_links(raw: &[u8]) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = Vec::new();
    let (mut i, mut open, mut joined) = (0, None::<(String, String)>, false);
    while i < raw.len() {
        if raw[i..].starts_with(b"\x1b]8;") {
            let end = raw[i..].windows(2).position(|w| w == b"\x1b\\").expect("an OSC 8 without its ST terminator") + i;
            let body = String::from_utf8_lossy(&raw[i + 4..end]).to_string();
            assert!(!body.contains('\x07') && !body.contains('\x1b'), "a control character inside an OSC 8: {body:?}");
            let (params, uri) = body.split_once(';').expect("OSC 8 params;uri");
            open = (!uri.is_empty()).then(|| (params.strip_prefix("id=").expect("an id").to_string(), uri.to_string()));
            joined = open.is_some() && joined_with_previous(&out, &open, raw, i);
            if let (Some((id, uri)), false) = (&open, joined) {
                out.push((id.clone(), uri.clone(), String::new()));
            }
            i = end + 2;
        } else if raw[i] == 0x1b {
            i += 1;
        } else {
            if let Some(last) = out.last_mut().filter(|_| open.is_some()) {
                let n = String::from_utf8_lossy(&raw[i..]).chars().next().map_or(1, char::len_utf8);
                last.2.push_str(&String::from_utf8_lossy(&raw[i..i + n]));
                i += n - 1;
            }
            i += 1;
        }
    }
    out
}

/// an open sequence at `at` continues the link before it when that one was closed right before it and has the same id and target
fn joined_with_previous(out: &[(String, String, String)], open: &Option<(String, String)>, raw: &[u8], at: usize) -> bool {
    let close = b"\x1b]8;;\x1b\\";
    raw[..at].ends_with(close) && out.last().is_some_and(|l| open.as_ref().is_some_and(|(id, uri)| l.0 == *id && l.1 == *uri))
}

/// Pass: the links a pane shows reach the OUTER terminal as OSC 8 (so its own Cmd/Option-click works as in a bare terminal): the target before
/// the text and the close after it, the two rows of a link claude wraps share one id, a plain URL (no OSC 8 from the child) gets none, and
/// everything is well formed (ST-terminated, no stray control character).
#[test]
fn ui_the_links_of_a_pane_reach_the_outer_terminal_as_osc8() {
    let (_bin, path) = fake_browser("osc8");
    let mut o = Outer::launch("osc8", 160, 40, &[("FAKE_LINKS", "1"), ("PATH", &path)]);
    o.wait_for("the docs");
    o.settle();
    let raw = o.raw.lock().unwrap().clone();
    let links = osc8_links(&raw);
    let docs: Vec<_> = links.iter().filter(|l| l.1 == "https://example.com/docs").collect();
    assert!(docs.iter().any(|l| l.2 == "the docs"), "the docs link, whole: {links:?}");
    let long: Vec<_> = links.iter().filter(|l| l.1 == "https://example.com/long/hard/wrapped/url").collect();
    assert!(long.iter().any(|l| l.2 == "https://example.com/long/hard/") && long.iter().any(|l| l.2 == "wrapped/url"), "both rows: {links:?}");
    assert_eq!(long.iter().map(|l| &l.0).collect::<std::collections::HashSet<_>>().len(), 1, "one id for the link wrapped over two rows: {long:?}");
    assert_ne!(docs[0].0, long[0].0, "another link, another id");
    assert!(links.iter().all(|l| !l.1.contains("plain")), "a plain URL is not an OSC 8 link: {links:?}");
    // the text on the outer screen is what it was without links
    assert!(o.text().contains("docs: the docs and more"), "{}", o.text());
}

/// The line discipline of the outer terminal, as the window's own tty has it right now (read on the master side of the window's pty).
#[derive(Debug, Clone, Copy)]
struct Tty {
    icanon: bool,
    echo: bool,
    isig: bool,
    iexten: bool,
    icrnl: bool,
    ixon: bool,
}

impl Tty {
    /// raw as the window needs it: no line editing, no echo, no signals from keys, CR stays CR, ^S / ^Q reach the app
    fn raw(&self) -> bool {
        !(self.icanon || self.echo || self.isig || self.iexten || self.icrnl || self.ixon)
    }
}

impl Outer {
    fn tty(&self) -> Tty {
        use std::os::fd::AsRawFd;
        let fd = self.master.as_raw_fd().expect("the pty master has a descriptor");
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::tcgetattr(fd, &mut t) }, 0, "tcgetattr on the pty master: {}", std::io::Error::last_os_error());
        Tty { icanon: t.c_lflag & libc::ICANON != 0, echo: t.c_lflag & libc::ECHO != 0, isig: t.c_lflag & libc::ISIG != 0, iexten: t.c_lflag & libc::IEXTEN != 0, icrnl: t.c_iflag & libc::ICRNL != 0, ixon: t.c_iflag & libc::IXON != 0 }
    }

    fn assert_raw(&self, when: &str) {
        let t = self.tty();
        assert!(t.raw(), "the outer terminal is not raw {when}: {t:?}");
    }

    /// Force the outer terminal cooked, the way the bug left it (icanon, echo, isig, iexten, icrnl, ixon back on).
    fn make_cooked(&self) {
        use std::os::fd::AsRawFd;
        let fd = self.master.as_raw_fd().expect("the pty master has a descriptor");
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        unsafe { libc::tcgetattr(fd, &mut t) };
        t.c_lflag |= libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN | libc::ECHOCTL;
        t.c_iflag |= libc::ICRNL | libc::IXON;
        assert_eq!(unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) }, 0, "tcsetattr on the pty master: {}", std::io::Error::last_os_error());
        assert!(!self.tty().raw(), "the harness really made the terminal cooked");
    }

    /// raw again within `within`
    fn wait_raw(&self, within: Duration, what: &str) {
        let end = Instant::now() + within;
        while !self.tty().raw() {
            assert!(Instant::now() < end, "the outer terminal stayed cooked for {within:?} {what}: {:?}", self.tty());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// What the window itself wrote to ui.log in its private socket dir (a window started with MASTER_AGENT_DIR=<dir>/ma): "" when nothing.
    fn ui_log(&self) -> String {
        std::fs::read_to_string(self.dir.join("ma/ui.log")).unwrap_or_default()
    }

    /// Raw now and a heal tick later, AND the window never had to put raw mode back (the self-heal would hide the bug it exists for): the terminal
    /// was never touched, not merely repaired.
    fn assert_untouched(&self, when: &str) {
        self.assert_raw(when);
        std::thread::sleep(Duration::from_millis(1300)); // the window checks once a second
        self.assert_raw(when);
        let log = self.ui_log();
        assert!(!log.contains("left raw mode"), "the window had to put raw mode back {when}:\n{log}");
    }
}

fn assert_restored(o: &Outer) {
    let t = o.term.lock().unwrap();
    let s = t.screen();
    assert!(!s.alternate_screen(), "left the alternate screen");
    assert_eq!(s.mouse_protocol_mode(), vt100::MouseProtocolMode::None, "mouse reporting off");
    assert!(!s.bracketed_paste(), "bracketed paste off");
    assert!(!s.hide_cursor(), "cursor visible");
}

#[test]
fn ui_terminal_restored_on_quit_sigterm_and_panic() {
    // quit via the keys
    let mut o = Outer::launch("restore-quit", 120, 30, &[]);
    o.wait_for("○ master");
    {
        let t = o.term.lock().unwrap();
        assert!(t.screen().alternate_screen() && t.screen().bracketed_paste());
        assert_ne!(t.screen().mouse_protocol_mode(), vt100::MouseProtocolMode::None, "mouse is on while running");
    }
    o.send(PREFIX);
    o.send(b"q");
    o.wait_for("quit?");
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    std::thread::sleep(Duration::from_millis(200));
    assert_restored(&o);
    // SIGTERM
    let mut o = Outer::launch("restore-term", 120, 30, &[]);
    o.wait_for("○ master");
    let pid = o.child.process_id().unwrap();
    unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    assert_eq!(o.exited(10), Some(0));
    std::thread::sleep(Duration::from_millis(200));
    assert_restored(&o);
    // SIGHUP (the terminal window closes / ssh drops)
    let mut o = Outer::launch("restore-hup", 120, 30, &[]);
    o.wait_for("○ master");
    unsafe { libc::kill(o.child.process_id().unwrap() as i32, libc::SIGHUP) };
    assert_eq!(o.exited(10), Some(0));
    // panic
    // (the panic comes 1.5 s after the window starts, on a loaded machine before the master ever shows idle and too fast for the screen to be
    // looked at: that the window had taken the screen is read from what it wrote)
    let mut o = Outer::launch("restore-panic", 120, 30, &[("MASTER_AGENT_TEST_PANIC", "1")]);
    let code = o.exited(60);
    assert!(matches!(code, Some(c) if c != 0), "panic exits non-zero: {code:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(o.raw.lock().unwrap().windows(8).any(|w| w == b"\x1b[?1049h"), "the window had taken the screen");
    let err = std::fs::read_to_string(o.dir.join("stderr.txt")).unwrap_or_default();
    assert!(err.contains("MASTER_AGENT_TEST_PANIC"), "it ended with the test panic: {err}");
    assert_restored(&o);
}

/// Root cause of "the outer terminal went cooked while the window ran": ratatui::init() installs a panic hook that calls restore() (raw mode off,
/// alternate screen left) for a panic on ANY thread, and a thread other than the window's own dying does not end the process.
/// Pass: a thread panics; the window keeps raw mode and its modes, says so in a banner and in ui.log, and nothing is printed over the screen.
#[test]
fn outer_tty_stays_raw_when_a_background_thread_panics() {
    let mut o = restartable("tty-thread-panic", 120, 30, &[("MASTER_AGENT_TEST_THREAD_PANIC", "1")]);
    o.wait_for("○ master");
    o.assert_raw("after startup");
    o.wait_for("a thread panicked (MASTER_AGENT_TEST_THREAD_PANIC)"); // 1.5 s after the loop starts
    o.assert_untouched("after a background thread panicked");
    assert!(o.exited(0).is_none(), "the window is still running");
    {
        let t = o.term.lock().unwrap();
        assert!(t.screen().alternate_screen() && t.screen().bracketed_paste(), "the window still owns the terminal's modes");
        assert_ne!(t.screen().mouse_protocol_mode(), vt100::MouseProtocolMode::None, "and the mouse");
    }
    let log = o.ui_log();
    assert!(log.contains("panicked at") && log.contains("MASTER_AGENT_TEST_THREAD_PANIC"), "the panic is in ui.log: {log:?}");
    assert!(!std::fs::read_to_string(o.dir.join("stderr.txt")).unwrap_or_default().contains("panicked"), "nothing was printed to the terminal");
    // and the window still takes keys
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
}

#[test]
fn ui_vietnamese_keys_paste_and_ime_cursor() {
    let mut o = Outer::launch("vn", 160, 40, &[]);
    o.wait_for("○ master");
    o.send("Xin chào ế".as_bytes());
    let t = o.wait_for("❯ Xin chào ế");
    let row = t.lines().position(|l| l.contains("❯ Xin chào ế")).unwrap() as u16;
    let (crow, ccol) = o.term.lock().unwrap().screen().cursor_position();
    assert_eq!((crow, ccol), (row, 2 + 10), "the terminal's cursor (IME preedit) sits at the end of the typed text");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "master"), "Xin chào ế".as_bytes()), "UTF-8 reaches the child unchanged");
    o.send(b"\x15");
    o.send("日本語 🙂 e\u{301}".as_bytes());
    o.wait_for("日本語 🙂");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "master"), "日本語 🙂 e\u{301}".as_bytes()), "wide chars and combining marks pass through");
    o.send(b"\x15");
    o.send("\x1b[200~dòng một\nkhác ế\x1b[201~".as_bytes());
    o.wait_for("khác ế");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "master"), "\x1b[200~dòng một\nkhác ế\x1b[201~".as_bytes()), "bracketed paste is forwarded wrapped, bytes untouched");
}

#[test]
fn ui_transcript_overlay() {
    let dir = PathBuf::from(format!("/tmp/ma-ui-{}-transcript-data", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tr = dir.join("t.jsonl");
    std::fs::write(&tr, concat!(
        "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"Chạy ls giúp tôi\"}}\n",
        "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Được rồi, đang chạy.\"},{\"type\":\"tool_use\",\"name\":\"Bash\",\"input\":{\"command\":\"ls -la\"}}]}}\n",
        "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"content\":\"total 0\"}]}}\n",
        "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Xong.\"}]}}\n")).unwrap();
    let mut o = Outer::launch("transcript", 140, 36, &[("FAKE_TRANSCRIPT", tr.to_str().unwrap())]);
    o.wait_for("○ master");
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        o.send(PREFIX);
        o.send(b"t");
        std::thread::sleep(Duration::from_millis(300));
        if o.text().contains("transcript: master") {
            break;
        }
        assert!(Instant::now() < end, "no overlay: {}", o.text());
    }
    let t = o.text();
    assert!(t.contains("▌ Chạy ls giúp tôi") && t.contains("Được rồi, đang chạy.") && t.contains("⚙ Bash: ls -la") && t.contains("Xong."), "{t}");
    let t = o.settle();
    insta::assert_snapshot!("transcript_overlay", dir_placeholder(&o, norm(&t)));
    o.send(b"q");
    o.wait("overlay closed", |t| !t.contains("transcript: master"));
}

#[test]
fn ui_dialog_status_and_help() {
    let mut o = Outer::launch("dialog", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "trust", &[]);
    let t = o.wait("dialog flagged in the header", |t| t.contains("! ana  trust"));
    assert!(t.contains("Quick safety check"), "the dialog is visible in the pane for the user: {t}");
    assert!(raw_of(&o, "ana").is_empty(), "nothing was typed into the dialog");
    // (the project folder gets its notes folder when the master opens, so the trust dialog raises the needs-you banner for a few seconds:
    // the snapshot is of the bar at rest)
    o.wait("the trust banner", |t| t.contains("ana needs you (trust)"));
    o.wait("the trust banner ends", |t| bar(t).contains("prefix: "));
    o.wait("the event reaches the master", |t| t.contains("answered 1 lines"));
    o.send(PREFIX);
    o.send(b"?");
    o.wait_for("master-agent keys");
    o.settle();
    insta::assert_snapshot!("help", snap(&o));
    o.send(b"x");
    o.wait("help closed", |t| !t.contains("master-agent keys"));
}

#[test]
fn ui_mouse_click_focuses() {
    let mut o = Outer::launch("click", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(&mouse(0, 120, 8, true));
    o.send(&mouse(0, 120, 8, false));
    o.wait_focus("ana");
    o.send(&mouse(0, 10, 12, true));
    o.send(&mouse(0, 10, 12, false));
    o.wait_for("[○master]");
    // dragging the divider resizes the column
    o.send(&mouse(0, 88, 5, true));
    o.send(&mouse(32, 50, 5, true));
    o.send(&mouse(0, 50, 5, false));
    o.wait("master narrower", |t| t.lines().next().map_or(false, |l| l.chars().position(|c| c == '│') == Some(50) || l.chars().position(|c| c == '│').map_or(false, |p| (48..=52).contains(&p))));
}

#[test]
fn ui_baseline_refusals() {
    for (env, want) in [(("TERM", "dumb"), "baseline"), (("TERM", "linux"), "baseline"), (("LANG", "C"), "UTF-8")] {
        let mut cmd = std::process::Command::new(BIN);
        cmd.env_clear().env("PATH", std::env::var("PATH").unwrap()).env("TERM", "xterm-256color").env("LANG", "en_US.UTF-8").env(env.0, env.1);
        let out = cmd.output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{env:?}: {err}");
        assert!(err.starts_with("ERROR baseline") && err.contains(want), "{env:?}: {err}");
    }
}

#[test]
fn ui_capability_profiles_same_screen_and_colour_reduction() {
    let rgb = r"printf '\033[38;2;10;200;30mRGB\033[0m done\n'; sleep 60";
    let mut texts = Vec::new();
    for profile in ["full", "256color", "16color", "no-mouse", "no-paste", "no-osc52"] {
        let mut o = Outer::launch(&format!("prof-{profile}"), 130, 36, &[("MASTER_AGENT_PROFILE", profile)]);
        o.wait_for("○ master");
        let mut c = o.ctl();
        let r = c.call(json!({"op": "spawn", "name": "rgb", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", rgb]}));
        assert_eq!(r["ok"], true);
        o.wait_for("RGB done");
        let raw = o.raw.lock().unwrap().clone();
        let has = |s: &str| contains(&raw, s.as_bytes());
        match profile {
            "full" => assert!(has("38;2;10;200;30"), "truecolor kept"),
            "256color" => assert!(!has("38;2;10;200;30") && has("38;5;"), "RGB reduced to the 256 palette"),
            "16color" => {
                assert!(!has("38;2;"), "no RGB in a 16-colour profile");
                // every indexed colour the window emitted is inside the 16 the user's theme defines
                let s = String::from_utf8_lossy(&raw).to_string();
                for part in s.split("38;5;").skip(1) {
                    let n: u32 = part.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap();
                    assert!(n < 16, "colour index {n} outside the 16 theme colours");
                }
            }
            _ => {}
        }
        let (mouse_on, paste_on) = {
            let t = o.term.lock().unwrap();
            (t.screen().mouse_protocol_mode() != vt100::MouseProtocolMode::None, t.screen().bracketed_paste())
        };
        assert_eq!(mouse_on, profile != "no-mouse", "{profile}");
        assert_eq!(paste_on, profile != "no-paste", "{profile}");
        texts.push((profile, dir_placeholder(&o, norm(&o.text()))));
        // quit cleanly
        o.send(PREFIX);
        o.send(b"q");
        o.send(b"y");
        assert_eq!(o.exited(10), Some(0));
    }
    // OSC 52 off: a copy falls back to the in-app register and says so
    for (p, t) in &texts[1..] {
        let mask = |s: &str| s.replace("○ rgb", "◌ rgb");
        assert_eq!(mask(&texts[0].1).lines().count(), mask(t).lines().count(), "{p}: same layout as full");
    }
}


// ---- P4: portability hardening ----

/// Input arrives in arbitrary pieces over ssh or from an IME: a UTF-8 character or a bracketed paste split at any byte
/// must reach the child unchanged.
#[test]
fn ui_input_split_at_any_byte() {
    let mut o = Outer::launch("split", 160, 40, &[]);
    o.wait_for("○ master");
    let text = "Việt Nam ế 日本 🙂 e\u{301}";
    for b in text.as_bytes() {
        o.send(&[*b]);
        std::thread::sleep(Duration::from_millis(4));
    }
    o.wait_for("❯ Việt Nam ế 日本 🙂");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "master"), text.as_bytes()), "typed one byte at a time, the child still gets the same bytes");
    o.send(b"\x15");
    let paste = "\x1b[200~dòng một\nkhác ế 🙂 tiếp\x1b[201~";
    for chunk in paste.as_bytes().chunks(3) {
        o.send(chunk);
        std::thread::sleep(Duration::from_millis(4));
    }
    o.wait_for("tiếp");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "master"), paste.as_bytes()), "a paste cut into 3-byte pieces arrives whole and wrapped");
}

/// A window dragged around, or a tiling manager, sends many sizes in a row: the last one wins, nothing panics.
#[test]
fn ui_resize_storm_ends_consistent() {
    let mut o = Outer::launch("storm", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    let sizes = [(100u16, 30u16), (60, 24), (200, 60), (40, 10), (99, 20), (101, 21), (300, 80), (80, 24), (120, 36), (30, 8)];
    for i in 0..60 {
        let (c, r) = sizes[i % sizes.len()];
        o.resize(c, r);
        std::thread::sleep(Duration::from_millis(5));
    }
    o.resize(160, 40);
    let t = o.wait("two columns again after the storm", |t| !t.contains('◌') && t.contains("○ master") && t.contains("○ ana") && t.contains('│'));
    o.settle();
    assert!(o.exited(0).is_none(), "still running");
    o.send(b"ok");
    o.wait_for("❯ ok");
    assert!(t.lines().count() <= 40);
}

#[test]
fn ui_narrow_60x24_is_usable() {
    let mut o = Outer::launch("n60", 60, 24, &[]);
    o.wait_for("master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    let t = o.wait("tab bar lists both panes", |t| t.lines().next().map_or(false, |l| l.contains("master") && l.contains("ana")));
    assert!(!t.contains('│'), "one pane at a time: {t}");
    o.settle();
    o.send("xin chào".as_bytes());
    o.wait_for("❯ xin chào");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_focus("ana");
    o.settle();
    insta::assert_snapshot!("narrow_60x24", snap(&o));
}

// ---- the terminal goes away ---------------------------------------------------------------------------------------------------------

/// True once no process has this pid (a zombie of this test's own child still counts as there: reap it first).
fn gone_within(pid: i32, wait: Duration) -> bool {
    let end = Instant::now() + wait;
    while unsafe { libc::kill(pid, 0) } == 0 {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// A shell with job control, as far as this needs one: the window runs in a job in the foreground; when the job dies the shell takes the
/// terminal back and stays.
const JOB_SHELL: &str = r#"
import os, signal, subprocess, sys, time
signal.signal(signal.SIGTTOU, signal.SIG_IGN)
job = os.fork()
if job == 0:
    os.setpgid(0, 0)
    os.tcsetpgrp(0, os.getpid())
    w = subprocess.Popen(sys.argv[1:])
    open("window.pid", "w").write(str(w.pid))
    open("job.pid", "w").write(str(os.getpid()))
    w.wait()
    os._exit(0)
os.waitpid(job, 0)
os.tcsetpgrp(0, os.getpid())
time.sleep(120)
"#;

/// A window on a terminal of its own that the test can take away. Made by hand: every handle on the master end has to close for the terminal to
/// hang up, and nothing reads it but the waits here. The terminal answers nothing. The master pane ignores SIGHUP, so only the window ends it.
struct Lost {
    child: std::process::Child,
    master: Option<std::fs::File>,
    out: Vec<u8>,
    dir: PathBuf,
}

impl Lost {
    /// ctty: the terminal is the window's controlling terminal (a hangup then also sends SIGHUP). shell: run it under JOB_SHELL.
    fn launch(name: &str, ctty: bool, shell: bool) -> Lost {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::process::CommandExt;
        let dir = PathBuf::from(format!("/tmp/ma-ui-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("home")).unwrap();
        let (mut m, mut s) = (0, 0);
        let mut size = libc::winsize { ws_row: 40, ws_col: 160, ws_xpixel: 0, ws_ypixel: 0 };
        assert_eq!(unsafe { libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) }, 0);
        let (master, slave) = unsafe { (std::fs::File::from_raw_fd(m), std::fs::File::from_raw_fd(s)) };
        for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        let mut cmd = std::process::Command::new(if shell { "python3" } else { BIN });
        if shell {
            cmd.args(["-I", "-c", JOB_SHELL, BIN]);
        }
        cmd.args(["--state-file", "state.json", "--", "/bin/sh", "-c", "trap '' HUP; echo $$ > pane.pid; echo PANE-UP; while :; do sleep 1; done"]);
        cmd.current_dir(&dir).env_clear().env("PATH", std::env::var("PATH").unwrap()).env("HOME", dir.join("home"));
        cmd.env("MASTER_AGENT_DIR", dir.join("rt")).env("MASTER_AGENT_CONFIG", dir.join("commands.toml"));
        cmd.env("MASTER_AGENT_NO_NOTIFY", "1").env("MASTER_AGENT_NO_ONBOARD", "1").env("MASTER_AGENT_NO_UPDATE", "1").env("TERM", "xterm-256color").env("LANG", "en_US.UTF-8").env("SSH_CONNECTION", "1 2 3 4");
        cmd.stdin(slave.try_clone().unwrap()).stdout(slave.try_clone().unwrap()).stderr(slave.try_clone().unwrap());
        unsafe {
            cmd.pre_exec(move || {
                libc::setsid();
                if ctty && libc::ioctl(0, libc::TIOCSCTTY as _, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().unwrap();
        Lost { child, master: Some(master), out: Vec::new(), dir }
    }

    /// Read what the window writes (it must not fill the terminal) until `done`.
    fn pump(&mut self, what: &str, done: impl Fn(&Lost) -> bool) {
        use std::os::fd::AsRawFd;
        let end = Instant::now() + WAIT;
        while !done(self) {
            assert!(Instant::now() < end, "timeout waiting for {what}:\n{}", String::from_utf8_lossy(&self.out));
            let m = self.master.as_mut().unwrap();
            let mut p = libc::pollfd { fd: m.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut p, 1, 20) } > 0 {
                let mut buf = [0u8; 8192];
                let n = m.read(&mut buf).unwrap_or(0);
                self.out.extend_from_slice(&buf[..n]);
                if n == 0 {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    fn pid_in(&self, file: &str) -> Option<i32> {
        std::fs::read_to_string(self.dir.join(file)).ok()?.trim().parse().ok()
    }

    /// The window is gone, so is its master pane, and it left no socket and no shim folder behind.
    fn assert_all_ended(&mut self, window: Option<i32>) {
        let pane = self.pid_in("pane.pid").expect("the pane ran");
        match window {
            Some(pid) => assert!(gone_within(pid, Duration::from_secs(20)), "the window (pid {pid}) is still running"),
            None => {
                let end = Instant::now() + Duration::from_secs(20);
                while self.child.try_wait().unwrap().is_none() {
                    assert!(Instant::now() < end, "the window (pid {}) is still running", self.child.id());
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        assert!(gone_within(pane, Duration::from_secs(10)), "the master pane (pid {pane}) outlived the window");
        let left: Vec<String> = std::fs::read_dir(self.dir.join("rt")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".sock") || n.starts_with("shim")).collect();
        assert!(left.is_empty(), "left behind: {left:?}");
    }
}

impl Drop for Lost {
    fn drop(&mut self) {
        for pid in [self.pid_in("window.pid"), self.pid_in("pane.pid")].into_iter().flatten() {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The terminal hangs up while the window is still asking it what it can do: SIGHUP arrives, and the answer is waited for inside crossterm,
/// which used to read the gone terminal forever.
#[test]
fn ui_a_window_whose_terminal_closes_while_it_starts_ends_with_its_panes() {
    let mut w = Lost::launch("lost-start", true, false);
    w.pump("the keyboard query", |w| contains(&w.out, b"\x1b[?u") && w.pid_in("pane.pid").is_some());
    w.master = None;
    w.assert_all_ended(None);
}

/// No SIGHUP at all (the terminal is not the window's controlling terminal): only end of file on it says it is gone.
#[test]
fn ui_a_window_whose_terminal_hangs_up_without_a_signal_ends_with_its_panes() {
    let mut w = Lost::launch("lost-nosignal", false, false);
    w.pump("the window drawn", |w| contains(&w.out, b"PANE-UP"));
    w.master = None;
    w.assert_all_ended(None);
}

/// The shell's job that ran the window is killed: the terminal stays, but it is the shell's again and a read of it fails with EIO.
#[test]
fn ui_a_window_whose_parent_is_killed_gives_the_terminal_back_and_ends_with_its_panes() {
    let mut w = Lost::launch("lost-parent", true, true);
    w.pump("the window drawn", |w| contains(&w.out, b"PANE-UP") && w.pid_in("job.pid").is_some());
    let (window, job) = (w.pid_in("window.pid").unwrap(), w.pid_in("job.pid").unwrap());
    let drawn = w.out.len();
    unsafe { libc::kill(job, libc::SIGKILL) };
    w.pump("the alternate screen left", |w| contains(&w.out[drawn..], b"\x1b[?1049l"));
    w.assert_all_ended(Some(window));
}

fn tmux_bin() -> Option<String> {
    ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux", "/usr/bin/tmux"].iter().find(|p| Path::new(p).exists()).map(|s| s.to_string())
}

struct Tmux {
    bin: String,
    sock: String,
    dir: PathBuf,
}

impl Tmux {
    fn run(&self, args: &[&str]) -> String {
        let o = std::process::Command::new(&self.bin).args(["-L", &self.sock, "-f", "/dev/null"]).args(args).output().unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr)
    }
    fn screen(&self) -> String {
        self.run(&["capture-pane", "-p", "-t", "ma"]).replace('\u{a0}', " ").lines().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n").trim_end().to_string()
    }
    fn wait(&self, what: &str, pred: impl Fn(&str) -> bool) -> String {
        // a deadline a loaded machine cannot reach: the wait ends as soon as the screen shows it
        let end = Instant::now() + WAIT;
        loop {
            let t = self.screen();
            if pred(&t) {
                return t;
            }
            assert!(Instant::now() < end, "timeout waiting for {what}; tmux pane:\n{t}");
            std::thread::sleep(Duration::from_millis(60));
        }
    }
}

impl Tmux {
    /// A test run that is killed never drops this: a second session takes the server down once the test process is gone.
    fn end_with_the_test(&self) {
        let cmd = format!("while kill -0 {} 2>/dev/null; do sleep 1; done; {} -L {} kill-server", std::process::id(), self.bin, self.sock);
        self.run(&["new-session", "-d", "-s", "guard", &cmd]);
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        let window: Option<i32> = self.run(&["display-message", "-p", "-t", "ma", "#{pane_pid}"]).trim().parse().ok().filter(|p| *p > 1);
        let _ = self.run(&["kill-server"]);
        if let Some(pid) = window {
            let ended = gone_within(pid, Duration::from_secs(10));
            if !ended {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            assert!(ended || std::thread::panicking(), "the window (pid {pid}) outlived its tmux server");
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// master-agent inside tmux (TERM=tmux-256color or screen-256color, no COLORTERM): the 256color profile is picked
/// by itself, mouse reaches it when tmux's mouse is on, a copy goes to tmux's buffer over OSC 52, resize follows.
#[test]
fn ui_inside_tmux() {
    let Some(bin) = tmux_bin() else {
        eprintln!("tmux not installed: skipped");
        return;
    };
    let dir = PathBuf::from(format!("/tmp/ma-ui-{}-tmux", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wrapper = dir.join("claude");
    std::fs::write(&wrapper, format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display())).unwrap();
    std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let t = Tmux { bin, sock: format!("ma-test-{}", std::process::id()), dir: dir.clone() };
    let conf = dir.join("tmux.conf");
    std::fs::write(&conf, "set -g mouse on\nset -g set-clipboard on\nset -g default-terminal tmux-256color\nset -ga terminal-features ',*:clipboard'\n").unwrap();
    // the window's own HOME and config folder, with the arrangement the test expects (the dashboard: a narrow window's first tab row says "board"), never the user's
    std::fs::create_dir_all(dir.join("home")).unwrap();
    std::fs::write(dir.join("ui.toml"), "arrange = \"dashboard\"\n").unwrap();
    let cmd = format!(
        "cd {d}; exec env -i PATH=\"$PATH\" HOME={d}/home MASTER_AGENT_CONFIG={d}/commands.toml TERM=\"$TERM\" LANG=en_US.UTF-8 MASTER_AGENT_NO_NOTIFY=1 MASTER_AGENT_NO_ONBOARD=1 SSH_CONNECTION='1 2 3 4' FAKE_HOOKS=1 FAKE_SOURCE=resume FAKE_LOG={d}/master.log FAKE_RAW={d}/master.raw {bin} --state-file {d}/state.json -- {w}",
        d = dir.display(), bin = BIN, w = wrapper.display()
    );
    let o = std::process::Command::new(&t.bin)
        .args(["-L", &t.sock, "-f", conf.to_str().unwrap(), "new-session", "-d", "-s", "ma", "-x", "160", "-y", "40", &cmd])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    t.end_with_the_test();
    t.wait("master drawn", |s| s.contains("○ master") && s.contains("Claude Code"));
    assert_eq!(t.run(&["display-message", "-p", "-t", "ma", "#{pane_current_command}"]).trim().is_empty(), false);
    // a worker, then both columns
    let st: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("state.json")).unwrap()).unwrap();
    let s = UnixStream::connect(st["sock"].as_str().unwrap()).unwrap();
    let mut c = Ctl { r: BufReader::new(s.try_clone().unwrap()), w: s, hook_settings: String::new(), dir: dir.clone() };
    let r = c.call(json!({"op": "hello", "proto": 1, "token": st["token"]}));
    c.hook_settings = r["hook_settings"].as_str().unwrap().to_string();
    c.worker("ana", "idle", &[]);
    let two = t.wait("two columns inside tmux", |s| s.contains("○ ana") && s.contains('│') && !s.contains('◌'));
    assert!(two.lines().next().unwrap().contains("master"), "{two}");
    // keys and a paste reach the focused child through tmux
    t.run(&["send-keys", "-t", "ma", "-l", "Việt ế"]);
    t.wait("typed text", |s| s.contains("❯ Việt ế"));
    t.run(&["send-keys", "-t", "ma", "C-u"]);
    t.run(&["set-buffer", "-b", "p", "dòng một\nkhác"]);
    t.run(&["paste-buffer", "-p", "-r", "-b", "p", "-t", "ma"]);
    t.wait("pasted text", |s| s.contains("khác"));
    std::thread::sleep(Duration::from_millis(300));
    let raw = std::fs::read(dir.join("master.raw")).unwrap_or_default();
    assert!(contains(&raw, "\x1b[200~dòng một\nkhác\x1b[201~".as_bytes()), "tmux's bracketed paste is forwarded whole to claude");
    // resize follows
    // (110 columns: one pane behind a tab bar; under 100 the dashboard is the board with the master hidden, see ui_dashboard_resize_across_100_columns_*)
    t.run(&["resize-window", "-t", "ma", "-x", "110", "-y", "30"]);
    t.wait("narrow after resize-window", |s| !s.contains('│') && s.lines().next().map_or(false, |l| l.contains("board")));
    t.run(&["resize-window", "-t", "ma", "-x", "160", "-y", "40"]);
    t.wait("wide again", |s| s.contains('│') && !s.contains('◌'));
    // copy mode (prefix [): select the first line and copy: tmux gets an OSC 52 and holds it in a buffer
    t.run(&["send-keys", "-t", "ma", "C-]", "["]);
    t.wait("copy mode", |s| s.contains("COPY") || s.contains("copy"));
    t.run(&["send-keys", "-t", "ma", "g", "V", "y"]);
    std::thread::sleep(Duration::from_millis(500));
    let buf = t.run(&["show-buffer"]);
    assert!(!buf.trim().is_empty() && !buf.contains("no buffers"), "OSC 52 copy reached tmux's paste buffer: {buf:?}");
}

/// Shift+Enter inside tmux (decision 1: documented, no own key parser): tmux's default `extended-keys on` sends nothing new to an app that
/// did not ask for modifyOtherKeys, so Shift+Enter is a plain CR there; `extended-keys always` + `extended-keys-format csi-u` makes it CSI 13;2u.
#[test]
fn ui_inside_tmux_shift_enter_needs_the_documented_tmux_settings() {
    let Some(bin) = tmux_bin() else {
        eprintln!("tmux not installed: skipped");
        return;
    };
    for (tag, conf, newline) in [
        ("default", "set -g extended-keys on\n", false),
        ("documented", "set -g extended-keys always\nset -g extended-keys-format csi-u\n", true),
    ] {
        let dir = PathBuf::from(format!("/tmp/ma-ui-{}-tmux-se-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wrapper = dir.join("claude");
        std::fs::write(&wrapper, format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display())).unwrap();
        std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let t = Tmux { bin: bin.clone(), sock: format!("ma-test-se-{}-{tag}", std::process::id()), dir: dir.clone() };
        std::fs::create_dir_all(dir.join("home")).unwrap(); // never the user's own
        let conf_path = dir.join("tmux.conf");
        std::fs::write(&conf_path, format!("set -g default-terminal tmux-256color\n{conf}")).unwrap();
        let cmd = format!(
            "cd {d}; exec env -i PATH=\"$PATH\" HOME={d}/home TERM=\"$TERM\" LANG=en_US.UTF-8 MASTER_AGENT_NO_NOTIFY=1 MASTER_AGENT_NO_ONBOARD=1 SSH_CONNECTION='1 2 3 4' FAKE_HOOKS=1 FAKE_SOURCE=resume FAKE_LOG={d}/master.log FAKE_RAW={d}/master.raw {bin} --state-file {d}/state.json -- {w}",
            d = dir.display(), bin = BIN, w = wrapper.display()
        );
        let o = std::process::Command::new(&t.bin)
            .args(["-L", &t.sock, "-f", conf_path.to_str().unwrap(), "new-session", "-d", "-s", "ma", "-x", "120", "-y", "30", &cmd])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        t.end_with_the_test();
        t.wait("master drawn", |s| s.contains("○ master") && s.contains("Claude Code"));
        t.run(&["send-keys", "-t", "ma", "-l", "a"]);
        t.wait("typed a", |s| s.contains("❯ a"));
        t.run(&["send-keys", "-t", "ma", "S-Enter"]);
        t.run(&["send-keys", "-t", "ma", "-l", "b"]);
        std::thread::sleep(Duration::from_millis(600));
        let raw = std::fs::read(dir.join("master.raw")).unwrap_or_default();
        let want: &[u8] = if newline { b"a\x1b\rb" } else { b"a\rb" };
        assert_eq!(String::from_utf8_lossy(&raw), String::from_utf8_lossy(want), "tmux {tag}: the child's bytes after a, Shift+Enter, b");
        assert_eq!(dir.join("master.log").exists(), !newline, "tmux {tag}: submitted only when Shift+Enter was a plain CR");
    }
}

/// The wheel scrolls the pane under the pointer, focused or not (focus stays where it was).
#[test]
fn ui_wheel_scrolls_the_pane_under_the_pointer() {
    let mut o = Outer::launch("wheel", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let r = c.call(json!({"op": "spawn", "name": "log", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", "seq 1 300; sleep 60"]}));
    assert_eq!(r["ok"], true);
    o.wait_for("300");
    for _ in 0..3 {
        o.send(&mouse(64, 120, 10, true));
    }
    o.wait("log pane scrolled while master keeps the focus", |t| t.contains("[scroll +9]") && t.contains("[○master]"));
    o.send(b"hi");
    o.wait_for("❯ hi");
}

/// Every size from degenerate to huge, in a pseudo-random order, with scrollback, a selection drag and copy mode in the
/// way: master-agent must never panic (a debug build also traps arithmetic overflow).
#[test]
fn ui_resize_fuzz_never_panics() {
    let mut o = Outer::launch("fuzz", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    c.worker("bob", "idle", &[]);
    c.worker("cy", "idle", &[]);
    let r = c.call(json!({"op": "spawn", "name": "log", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", "seq 1 300; sleep 60"]}));
    assert_eq!(r["ok"], true);
    o.wait_for("300");
    let mut seed: u64 = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x2545F4914F6CDD1D);
    let mut next = move |m: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % m
    };
    for i in 0..400 {
        let (cols, rows) = (1 + next(250) as u16, 1 + next(80) as u16);
        o.resize(cols, rows);
        if i % 11 == 5 {
            // both arrangements get fuzzed: the grid and the dashboard, with cards, at every size
            o.send(PREFIX);
            o.send(b"l");
        }
        match i % 7 {
            0 => o.send(&mouse(64, next(cols as u64) as u16, next(rows as u64) as u16, true)),
            1 => {
                o.send(&mouse(0, next(cols as u64) as u16, next(rows as u64) as u16, true));
                o.send(&mouse(32, next(cols as u64) as u16, next(rows as u64) as u16, true));
                o.send(&mouse(0, next(cols as u64) as u16, next(rows as u64) as u16, false));
            }
            2 => {
                o.send(PREFIX);
                o.send(b"[");
            }
            3 => o.send(b"gVjly"),
            4 => {
                o.send(PREFIX);
                o.send(b"z");
            }
            5 => o.send(&mouse(65, next(cols as u64) as u16, next(rows as u64) as u16, true)),
            _ => o.send(b"x"),
        }
        std::thread::sleep(Duration::from_millis(3));
        if let Some(code) = o.exited(0) {
            panic!("master-agent exited with {code} at step {i} ({cols}x{rows}); stderr:\n{}", std::fs::read_to_string(o.dir.join("stderr.txt")).unwrap_or_default());
        }
    }
    o.resize(160, 40);
    o.wait("recovers", |t| t.contains("○ master") || t.contains("master"));
    assert!(o.exited(0).is_none());
}

fn stub(p: PathBuf, body: String) {
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

// ---- the home screen of the master pane (no -- <cmd>) -----------------------------------------------------------------------------

const HOME: &str = "Start an agent in this";
const UP: &[u8] = b"\x1b[A";
const DOWN: &[u8] = b"\x1b[B";
const ESC: &[u8] = b"\x1b";
const THREE: &str = "last = \"claude-standard\"\n\n[[command]]\nname = \"claude\"\nline = \"claude\"\n\n[[command]]\nname = \"claude-standard\"\nline = \"CLAUDE_CONFIG_DIR=~/.claude-standard claude\"\n\n[[command]]\nname = \"claude-sub\"\nline = \"CLAUDE_CONFIG_DIR=~/.claude-sub claude\"\n";

/// A fixture folder: a stub $SHELL that records what the home screen runs ("<args> | <cwd>"), a stub claude that records
/// that it ran, and the commands file outside the launch folder (launch_with wipes that one), so a test can restart master-agent on it.
struct Fx {
    dir: PathBuf,
    name: String,
}

impl Fx {
    fn new(name: &str) -> Fx {
        let dir = PathBuf::from(format!("/tmp/ma-fx-{}-home-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        stub(dir.join("bin/claude"), format!("#!/bin/sh\necho ran >> {}/claude.ran\nexec sleep 60\n", dir.display()));
        stub(dir.join("myshell"), format!("#!/bin/sh\necho \"$* | $PWD\" >> {}/runs.txt\n", dir.display()));
        Fx { dir, name: name.into() }
    }
    fn cfg(&self) -> PathBuf {
        self.dir.join("commands.toml")
    }
    fn config(&self, text: &str) -> &Fx {
        std::fs::write(self.cfg(), text).unwrap();
        self
    }
    fn cfg_text(&self) -> String {
        std::fs::read_to_string(self.cfg()).unwrap_or_default()
    }
    fn launch(&self, tag: &str, cols: u16, rows: u16) -> Outer {
        self.launch_wait(tag, cols, rows, HOME)
    }
    fn launch_wait(&self, tag: &str, cols: u16, rows: u16, ready: &str) -> Outer {
        let path = format!("{}/bin:{}", self.dir.display(), std::env::var("PATH").unwrap());
        let shell = self.dir.join("myshell").display().to_string();
        let cfg = self.cfg().display().to_string();
        let o = Outer::launch_with(&format!("{}-{tag}", self.name), cols, rows, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg)], false);
        o.wait_for(ready);
        o
    }
    fn runs(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("runs.txt")).map(|s| s.lines().map(String::from).collect()).unwrap_or_default()
    }
    /// n runs recorded, then the home screen is back
    fn wait_runs(&self, o: &Outer, n: usize) -> Vec<String> {
        let t0 = Instant::now();
        while self.runs().len() < n && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(800));
        o.wait_for(HOME);
        let r = self.runs();
        assert_eq!(r.len(), n, "{r:?}");
        r
    }
}

/// the screen is the same for 600 ms ("no claude" has a ◌ in its header, so Outer::settle never ends)
fn still(o: &Outer) -> String {
    let end = Instant::now() + WAIT;
    let mut last = (o.text(), Instant::now());
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let t = o.text();
        if t != last.0 {
            last = (t, Instant::now());
        } else if last.1.elapsed() >= Duration::from_millis(600) {
            return t;
        }
        assert!(Instant::now() < end, "screen never settled:\n{}", last.0);
    }
}

fn row_of(t: &str, needle: &str) -> (u16, u16) {
    t.lines().enumerate().find_map(|(y, l)| l.find(needle).map(|b| (y as u16, l[..b].chars().count() as u16))).unwrap_or_else(|| panic!("{needle:?} not on screen:\n{t}"))
}

/// What the user sees (and every selected row is the one marked ▸): the home screen at three pane sizes.
#[test]
fn ui_home_screen_snapshots_100x30_60x20_40x15() {
    let fx = Fx::new("snap");
    fx.config(THREE);
    for (cols, rows) in [(100u16, 30u16), (60, 20), (40, 15)] {
        // (at 40x15 the menu of the status bar leaves no room for the hint line: the box's last row says the screen is up)
        let mut o = fx.launch_wait(&format!("{cols}x{rows}"), cols, rows, "Quit");
        still(&o);
        let t = snap(&o);
        assert!(t.contains("master-agent") && t.contains("claude-sub") && t.contains("▸ claude-standard"), "{t}");
        assert!(t.contains("New command…") && t.contains("Run a one-off command…") && t.contains("Quit"), "the menu is usable at {cols}x{rows}:\n{t}");
        assert_eq!(t.contains('⣿') || t.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)), cols >= 60, "the logo shows from 60 columns:\n{t}");
        insta::assert_snapshot!(format!("home_{cols}x{rows}"), t);
        let _ = o.child.kill();
    }
    assert!(!fx.dir.join("claude.ran").exists() && fx.runs().is_empty(), "showing the home screen starts nothing");
}

/// Pass: with no -- <cmd>, claude is never started until the user picks it (stub claude on PATH records any run); the pane is a
/// "no claude" pane at the home screen; the first run needs a choice and is what the saved entry says (default: claude).
#[test]
fn ui_default_master_shows_home_and_never_starts_claude_unasked() {
    let fx = Fx::new("ask");
    let mut o = fx.launch("a", 100, 30);
    std::thread::sleep(Duration::from_millis(1500)); // long enough for a wrongly started claude to have run
    let t = snap(&o);
    assert!(!fx.dir.join("claude.ran").exists() && fx.runs().is_empty(), "start must not run anything without a choice");
    assert!(t.contains("▸ claude") && t.contains("Quit"), "{t}");
    assert!(t.lines().next().unwrap().contains("no claude"), "a pane at the home screen is not a claude:\n{t}");
    let c = o.ctl().call(json!({"op": "list"}));
    assert_eq!(c["panes"][0]["ui"], "starting", "{c}");
    assert!(!fx.cfg().exists(), "nothing is written until the user changes something");
    o.send(b"\r");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic claude | ") && runs[0].ends_with(&format!("ma-ui-{}-ask-a", std::process::id())), "the default entry, in the folder master-agent started from: {runs:?}");
    assert!(!fx.cfg().exists(), "running the preselected default is not a change");
    let _ = o.child.kill();
}

/// Pass: Down + Enter runs the second saved command through $SHELL -ic in the launch folder, the home screen comes back with it
/// preselected, and after a restart it is still the preselected one. k/j move too; the order is the file's.
#[test]
fn ui_home_arrow_enter_runs_the_selected_command_returns_home_and_remembers_it() {
    let fx = Fx::new("arrows");
    fx.config(&THREE.replace("last = \"claude-standard\"\n\n", ""));
    let mut o = fx.launch("a", 100, 30);
    assert!(o.text().contains("▸ claude  "), "first row preselected without a last used");
    o.send(DOWN);
    o.wait_for("▸ claude-standard");
    o.send(b"jk");
    o.send(b"\r");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-standard claude | ") && runs[0].ends_with(&format!("ma-ui-{}-arrows-a", std::process::id())), "{runs:?}");
    assert!(o.text().contains("▸ claude-standard"), "back at the home screen with the last used command selected:\n{}", o.text());
    assert!(fx.cfg_text().contains("last = \"claude-standard\""), "{}", fx.cfg_text());
    let _ = o.child.kill();
    let mut o2 = fx.launch("b", 100, 30);
    assert!(o2.text().contains("▸ claude-standard"), "{}", o2.text());
    let _ = o2.child.kill();
}

#[test]
fn ui_home_number_keys_run_the_nth_command_and_up_wraps() {
    let fx = Fx::new("numbers");
    fx.config(THREE);
    let mut o = fx.launch("a", 100, 30);
    o.send(b"3");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-sub claude | "), "{runs:?}");
    o.send(b"9"); // no ninth command: nothing runs
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(fx.runs().len(), 1);
    o.send(UP);
    o.send(UP);
    o.send(UP);
    o.wait_for("▸ Quit"); // from the third entry: up x3 wraps around to the last row
    let _ = o.child.kill();
}

/// A click on a row selects and runs it; the wheel moves the selection; New command… opens by click.
#[test]
fn ui_home_mouse_click_runs_the_row() {
    let fx = Fx::new("mouse");
    fx.config(THREE);
    let mut o = fx.launch("a", 100, 30);
    let (y, x) = row_of(&o.text(), "claude-sub");
    o.send(&mouse(0, x + 2, y, true));
    o.send(&mouse(0, x + 2, y, false));
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-sub claude | "), "{runs:?}");
    o.send(&mouse(65, 10, 10, true)); // wheel down moves the selection
    o.wait_for("▸ New command…");
    let (y, x) = row_of(&o.text(), "New command…");
    o.send(&mouse(0, x + 1, y, true));
    o.send(&mouse(0, x + 1, y, false));
    o.wait_for("enter next/save");
    let _ = o.child.kill();
}

/// ctrl+o: a command typed once, run, not saved.
#[test]
fn ui_home_one_off_command_runs_and_is_not_saved() {
    let fx = Fx::new("oneoff");
    fx.config(THREE);
    let before = fx.cfg_text();
    let mut o = fx.launch("a", 100, 30);
    o.send(b"\x0f");
    o.wait_for("Run a one-off command");
    o.send(b"\r"); // empty
    o.wait_for("the command cannot be empty");
    o.send(b"cc --model opus 'a b'\r");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic cc --model opus 'a b' | ") && runs[0].ends_with(&format!("ma-ui-{}-oneoff-a", std::process::id())), "{runs:?}");
    assert_eq!(fx.cfg_text(), before, "a one-off command is not saved and does not change the last used one");
    let _ = o.child.kill();
}

/// New command via the form: validation first (empty, duplicate), then saved to the file, shown after a restart, and it runs.
#[test]
fn ui_home_new_command_form_validates_persists_and_survives_a_restart() {
    let fx = Fx::new("new");
    let mut o = fx.launch("a", 100, 30);
    o.send(b"\x0e");
    o.wait_for("New command");
    o.send(b"\r\r"); // empty name, empty command
    o.wait_for("the name cannot be empty");
    o.send(b"claude\r\r"); // a name, no command
    o.wait_for("the command cannot be empty");
    o.send(b"x\r"); // claude exists already
    let t = o.wait_for("there is already a command named");
    assert!(!fx.cfg().exists(), "nothing saved while it is invalid:\n{t}");
    o.send(b"\x15"); // ctrl+u: clear the name before the cursor
    o.send(b"claude-sub\t\x15CLAUDE_CONFIG_DIR=~/.claude-sub claude\r");
    o.wait("saved", |t| t.contains("saved claude-sub") && t.contains("▸ claude-sub"));
    let f = fx.cfg_text();
    assert!(f.contains("name = \"claude-sub\"") && f.contains("line = \"CLAUDE_CONFIG_DIR=~/.claude-sub claude\"") && f.contains("name = \"claude\""), "{f}");
    let _ = o.child.kill();
    let mut o2 = fx.launch("b", 100, 30);
    o2.send(DOWN);
    o2.wait_for("▸ claude-sub");
    o2.send(b"\r");
    let runs = fx.wait_runs(&o2, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-sub claude | "), "{runs:?}");
    let _ = o2.child.kill();
}

#[test]
fn ui_home_edit_changes_the_entry_keeps_the_rest_and_esc_cancels() {
    let fx = Fx::new("edit");
    fx.config(THREE);
    let mut o = fx.launch("a", 100, 30);
    o.send(b"\x05"); // ctrl+e on the preselected claude-standard
    o.wait_for("Edit command");
    assert!(o.text().contains("claude-standard") && o.text().contains("CLAUDE_CONFIG_DIR=~/.claude-standard claude"), "the form starts with the current values:\n{}", o.text());
    o.send(b"zzz");
    o.send(ESC);
    o.wait("menu again", |t| t.contains("▸ claude-standard") && !t.contains("Edit command"));
    assert_eq!(fx.cfg_text(), THREE, "cancel changes nothing");
    o.send(b"\x05");
    o.wait_for("Edit command");
    o.send(b"\x15work\t\x15CLAUDE_CONFIG_DIR=~/.claude-work claude --model opus\r");
    o.wait("edited", |t| t.contains("saved work") && t.contains("▸ work"));
    let f = fx.cfg_text();
    assert!(f.contains("last = \"work\""), "the last used follows the rename: {f}");
    assert!(f.contains("name = \"claude\"") && f.contains("name = \"claude-sub\"") && !f.contains("claude-standard"), "{f}");
    o.send(b"\r");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-work claude --model opus | "), "{runs:?}");
    let _ = o.child.kill();
}

#[test]
fn ui_home_delete_asks_to_confirm() {
    let fx = Fx::new("delete");
    fx.config(THREE);
    let mut o = fx.launch("a", 100, 30);
    o.send(b"\x04");
    o.wait_for("Delete claude-standard?");
    o.send(b"n"); // anything but y keeps it
    o.wait("kept", |t| !t.contains("Delete claude-standard?") && t.contains("▸ claude-standard"));
    assert_eq!(fx.cfg_text(), THREE);
    o.send(b"\x04");
    o.wait_for("Delete claude-standard?");
    o.send(b"y");
    let t = o.wait("deleted", |t| t.contains("deleted claude-standard") && !t.contains("claude-standard  CLAUDE"));
    assert!(t.contains("claude-sub") && t.contains("claude  ") , "{t}");
    let f = fx.cfg_text();
    assert!(!f.contains("claude-standard") && f.contains("claude-sub") && !f.contains("last ="), "{f}");
    // delete the rest: the empty list stays empty (the default claude is for a first run only) and ctrl+e / ctrl+d do nothing on New
    o.send(b"\x04y"); // claude-sub
    o.send(UP);
    o.send(b"\x04y"); // claude
    o.wait("none left", |t| !t.contains("CLAUDE_CONFIG_DIR") && t.contains("▸ New command…"));
    o.send(b"\x04\x05");
    std::thread::sleep(Duration::from_millis(300));
    assert!(o.text().contains("▸ New command…") && !o.text().contains("Delete") && !o.text().contains("Edit command"), "{}", o.text());
    let _ = o.child.kill();
    let mut o2 = fx.launch("b", 100, 30);
    assert!(!o2.text().contains("▸ claude"), "{}", o2.text());
    let _ = o2.child.kill();
}

/// A file with unknown keys, a broken table, binary junk: no crash, what is valid still works, the notice says so, and the old file is
/// kept as .bak before the first save.
#[test]
fn ui_home_garbage_config_shows_a_notice_and_does_not_crash() {
    let fx = Fx::new("garbage");
    let junk = "last = \"b\"\nweird = 3\n[[command]]\nname = \"a\"\nline = \"echo a\"\nextra = \"x\"\n[[command]]\nname = \"b\"\n\x01\x02 not toml at all\n[other]\nx = 1\n[[command]]\nname = \"c\"\nline = \"echo c\"\n";
    fx.config(junk);
    let mut o = fx.launch("a", 100, 30);
    let t = o.wait_for("ignored");
    assert!(t.contains("▸ a") && t.contains("echo c") && !t.contains("did not start"), "{t}");
    o.send(DOWN);
    o.send(b"\r");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic echo c | "), "{runs:?}");
    assert_eq!(std::fs::read_to_string(fx.dir.join("commands.toml.bak")).unwrap(), junk, "the old file is kept before it is rewritten");
    let _ = o.child.kill();
    // an unreadable file (a directory in its place) and non-UTF8 bytes
    let fx2 = Fx::new("garbage2");
    std::fs::write(fx2.cfg(), [0xffu8, 0xfe, 0, 1, b'=', b'[', b'[']).unwrap();
    let mut o = fx2.launch("a", 100, 30);
    o.wait_for("ignored");
    let _ = o.child.kill();
    let fx3 = Fx::new("garbage3");
    std::fs::create_dir(fx3.cfg()).unwrap();
    let mut o = fx3.launch("a", 100, 30);
    o.wait_for("cannot read");
    assert!(o.text().contains("▸ claude"), "the default entry is still there:\n{}", o.text());
    let _ = o.child.kill();
}

/// The folder of the commands file comes from MASTER_AGENT_CONFIG, else XDG_CONFIG_HOME, else ~/.config; nothing lands in ~/.claude.
#[test]
fn ui_home_commands_file_follows_xdg_config_home() {
    let fx = Fx::new("xdg");
    let xdg = fx.dir.join("xdg");
    let path = format!("{}/bin:{}", fx.dir.display(), std::env::var("PATH").unwrap());
    let shell = fx.dir.join("myshell").display().to_string();
    let xdg_s = xdg.display().to_string();
    // launch_with sets MASTER_AGENT_CONFIG; an empty value falls through to XDG_CONFIG_HOME
    let mut o = Outer::launch_with("home-xdg", 100, 30, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", ""), ("XDG_CONFIG_HOME", &xdg_s)], false);
    o.wait_for(HOME);
    o.send(b"\x0e");
    o.send(b"w\tcc\r");
    o.wait_for("saved w");
    let f = std::fs::read_to_string(xdg.join("master-agent/commands.toml")).unwrap();
    assert!(f.contains("name = \"w\"") && f.contains("line = \"cc\""), "{f}");
    let _ = o.child.kill();
}

/// ctrl+q (and the Quit row) end the window; ctrl+c does not.
#[test]
fn ui_home_quit_ends_the_window() {
    let fx = Fx::new("quit");
    let mut o = fx.launch("a", 100, 30);
    o.send(b"\x03");
    std::thread::sleep(Duration::from_millis(400));
    assert!(o.exited(0).is_none() && o.text().contains("Quit"), "ctrl+c does not quit the home screen");
    o.send(b"\x11");
    assert_eq!(o.exited(10), Some(0), "ctrl+q ends master-agent; stderr: {}", std::fs::read_to_string(o.dir.join("stderr.txt")).unwrap_or_default());
    assert!(!fx.cfg().exists());
    let mut o = fx.launch("b", 100, 30);
    o.send(UP); // from the first row up wraps to Quit
    o.wait_for("▸ Quit");
    o.send(b"\r");
    assert_eq!(o.exited(10), Some(0), "Enter on Quit ends master-agent");
}

/// Resizes (down to nothing) and stray keys never break the home screen; at the end it is still the home screen, not the fallback prompt.
#[test]
fn ui_home_resize_and_key_storm_never_breaks_it() {
    let fx = Fx::new("storm");
    fx.config(THREE);
    let mut o = fx.launch("a", 100, 30);
    for (c, r) in [(60u16, 20u16), (59, 20), (40, 15), (30, 9), (20, 6), (12, 4), (6, 3), (100, 30), (60, 8), (45, 30), (100, 30)] {
        o.resize(c, r);
        std::thread::sleep(Duration::from_millis(120));
        o.send(b"jkjk\x1b[A\x1b[B");
        o.send(&mouse(65, 2, 2, true));
        o.send(&mouse(64, 2, 2, true));
        assert!(o.exited(0).is_none(), "exited at {c}x{r}");
    }
    o.send(b"\x0e");
    o.wait_for("New command");
    // (each size is given a moment: the window repaints on the size it sees, so two resizes within one frame can leave stale cells of
    // the outer window itself, not of the home screen)
    o.resize(30, 9); // a form on a small pane
    std::thread::sleep(Duration::from_millis(300));
    o.send(b"a long name that does not fit in the field at all\t");
    std::thread::sleep(Duration::from_millis(300));
    o.resize(100, 30);
    std::thread::sleep(Duration::from_millis(300));
    o.send(ESC);
    o.wait("home again", |t| t.contains(HOME));
    let t = still(&o);
    assert!(!t.contains("did not start"), "{t}");
    let mut fresh = fx.launch("fresh", 100, 30);
    assert_eq!(t.lines().skip(1).collect::<Vec<_>>(), still(&fresh).lines().skip(1).collect::<Vec<_>>(), "after the storm the screen is the one a fresh start shows (no stale cells)");
    let _ = fresh.child.kill();
    assert!(fx.runs().is_empty());
    let _ = o.child.kill();
}

/// Many commands in a short pane: the selected row is always on screen and the three fixed rows can be reached.
#[test]
fn ui_home_long_menu_scrolls_in_a_short_pane() {
    let fx = Fx::new("long");
    let mut c = String::new();
    for i in 1..=14 {
        c += &format!("[[command]]\nname = \"agent-{i:02}\"\nline = \"echo {i}\"\n\n");
    }
    fx.config(&c);
    let mut o = fx.launch_wait("a", 60, 14, "master-agent");
    for i in 1..=16 {
        o.send(DOWN);
        let want = if i <= 13 { format!("▸ agent-{:02}", i + 1) } else { ["▸ New command…", "▸ Run a one-off command…", "▸ Quit"][i - 14].to_string() };
        // (the frame of a busy machine can be late, never wrong: a key that moved twice or not at all never shows this row, and the wait fails)
        o.wait(&format!("after {i} downs {want:?} is the selected row"), |t| t.contains(&want));
    }
    let _ = o.child.kill();
}

/// -- <cmd> still starts the command directly: no home screen, no commands file.
#[test]
fn ui_dash_dash_command_skips_the_home_screen() {
    let mut o = Outer::launch("dashdash", 100, 30, &[]);
    o.wait_for("Claude Code");
    o.wait("idle", |t| t.contains("○ master"));
    let t = o.text();
    assert!(!t.contains(HOME) && !t.contains("Run a one-off command") && !t.contains("no claude"), "{t}");
    assert!(!o.dir.join("commands.toml").exists());
    let _ = o.child.kill();
}

/// The claude that a home command starts (a child of the shell) reports to the pane like a spawned one: hooks reach it through the
/// shim, its status follows, and back at the home screen the pane is "no claude" again.
#[test]
fn ui_home_claude_gets_hooks_then_home_is_no_claude_again() {
    let fx = Fx::new("hooked");
    // an interactive shell stand-in that runs the command line like a shell would (PATH lookup finds the window's claude shim first)
    stub(fx.dir.join("myshell"), "#!/bin/sh\nexec sh -c \"$2\"\n".into());
    let shell = fx.dir.join("myshell").display().to_string();
    let path = format!("/tmp/ma-ui-{}-hooked:{}", std::process::id(), std::env::var("PATH").unwrap()); // launch_with puts the fake-claude wrapper there
    let cfg = fx.cfg().display().to_string();
    let mut o = Outer::launch_with("hooked", 120, 30, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg)], false);
    o.wait_for(HOME);
    let mut c = o.ctl();
    let state = |c: &mut Ctl| c.call(json!({"op": "list"}))["panes"][0].clone();
    o.send(b"\r");
    o.wait_for("Claude Code");
    o.wait("idle once its input box shows", |t| t.contains("○ master"));
    o.send(b"hello\r");
    let t0 = Instant::now();
    while state(&mut c)["signals"]["submits"] != 1 && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let s = state(&mut c);
    assert_eq!(s["signals"]["submits"], 1, "the UserPromptSubmit hook reached the pane through the shim: {s}");
    assert!(s["session_id"].is_string(), "{s}");
    o.wait("idle again after the turn", |t| t.contains("○ master"));
    o.send(b"/exit\r");
    o.wait("home again", |t| t.contains("no claude") && t.contains(HOME));
    let s = state(&mut c);
    assert_eq!(s["ui"], "starting", "at the home screen the pane is no claude: {s}");
    assert_eq!(s["signals"]["s1_busy"], false, "{s}");
    let _ = o.child.kill();
}

// ---- the master starts by itself after a home-screen choice ---------------------------------------------------------------------------

/// A window with no `-- <cmd>`: the saved commands run through a stand-in shell (sh -c, like a shell runs a line), the fake claude is found
/// behind the window's shim. FAKE_SOURCE is empty: the fake says what the real claude says (startup, or resume for --resume / --continue).
fn home_window(name: &str, cmds: &[(&str, &str)], extra: &[(&str, &str)]) -> Outer {
    let fx = Fx::new(name);
    stub(fx.dir.join("myshell"), "#!/bin/sh\nexec sh -c \"$2\"\n".into());
    let toml: String = cmds.iter().map(|(n, l)| format!("[[command]]\nname = {n:?}\nline = {l:?}\n\n")).collect();
    fx.config(&toml);
    let d = format!("/tmp/ma-ui-{}-{name}", std::process::id());
    let (path, shell, cfg, argv) = (format!("{d}:{}", std::env::var("PATH").unwrap()), fx.dir.join("myshell").display().to_string(), fx.cfg().display().to_string(), format!("{d}/argv.log"));
    let mut env = vec![("PATH", path.as_str()), ("SHELL", shell.as_str()), ("MASTER_AGENT_CONFIG", cfg.as_str()), ("FAKE_SOURCE", ""), ("FAKE_ARGV", argv.as_str())];
    env.extend_from_slice(extra);
    let o = Outer::launch_with(name, 120, 30, &env, false);
    o.wait_for(HOME);
    o
}

/// the first messages the master got from the window (its SESSION event, given by the SessionStart hook; the fake claude logs what it submits)
fn session_msgs(o: &Outer) -> Vec<(String, String)> {
    typed(o).into_iter().filter(|t| t.1.contains("do SESSION:")).collect()
}

/// Pass: the home screen writes nothing while nothing changes. (Its redraw wrote the cursor again every 0.5 s; the window reads a pane that keeps writing as one
/// that repaints and kept calling the pane "idle" after claude had exited: ui_home_claude_gets_hooks_then_home_is_no_claude_again under load.)
#[test]
fn ui_home_screen_is_quiet_while_nothing_changes() {
    let o = home_window("homequiet", &[("plain", "claude")], &[]);
    let mut c = o.ctl();
    std::thread::sleep(Duration::from_millis(2500));
    let q = c.call(json!({"op": "state", "pane": 1}))["signals"]["quiet_ms"].as_u64().unwrap();
    assert!(q >= 2000, "the home screen wrote {q} ms ago, with nothing to say:\n{}", o.text());
}

/// Pass: whatever saved command the user picks (plain, another CLAUDE_CONFIG_DIR, a shell function), the claude it starts gets ONE message from the
/// window, once it shows its input box, that tells it to call master_start; nothing is typed again later, and a second claude (home screen
/// again, another choice) is a new master session with its own message.
#[test]
fn ui_home_choice_starts_the_master_by_itself_once_per_session() {
    let cmds = [("plain", "claude"), ("sub", "CLAUDE_CONFIG_DIR=~/.claude-sub claude"), ("fn", "cc() { claude \"$@\"; }; cc --model x")];
    let mut o = home_window("autostart", &cmds, &[]);
    for n in 1..=3 {
        o.send(n.to_string().as_bytes());
        o.wait_for("Claude Code");
        until(&format!("session message #{n} reached the master"), 20, || session_msgs(&o).len() == n);
        o.wait("the master answered and is idle", |t| t.contains("○ master"));
        std::thread::sleep(Duration::from_secs(3)); // long enough for a second typing to have happened
        let msgs = session_msgs(&o);
        assert_eq!(msgs.len(), n, "one message per claude started from the home screen: {msgs:?}");
        let text = &msgs[n - 1].1;
        assert!(text.starts_with("[master-agent events: from the window, not the user"), "{text}");
        assert!(text.contains("SESSION\tstartup") && text.contains("master_start") && text.contains("tools.mcp__master__master_start"), "{text}");
        o.send(b"/exit\r");
        o.wait_for(HOME);
    }
    let sids: std::collections::BTreeSet<String> = session_msgs(&o).into_iter().map(|m| m.0).collect();
    assert_eq!(sids.len(), 3, "three claudes, three sessions, one message each");
    // the window's MCP server and hooks reach each of them by flags, whatever the command (and its CLAUDE_CONFIG_DIR) is
    let argv = std::fs::read_to_string(o.dir.join("argv.log")).unwrap();
    assert_eq!(argv.lines().filter(|l| l.contains("mcpServers") && l.contains("SessionStart")).count(), 3, "{argv}");
}

/// Pass: a claude that does not take the hook's first message (the real 2.1.352 starts no turn from initialUserMessage) is typed the same words once,
/// after a short wait, when its input box is idle and empty; a draft is never typed over, and nothing is typed twice.
#[test]
fn ui_home_session_message_is_typed_once_when_claude_ignores_the_hook_message_and_waits_for_a_draft() {
    let mut o = home_window("autotyped", &[("plain", "claude")], &[("FAKE_IGNORE_INITIAL", "1")]);
    o.send(b"\r");
    o.wait("idle", |t| t.contains("○ master"));
    o.send(b"half a thought");
    o.wait_for("half a thought");
    std::thread::sleep(Duration::from_secs(6));
    assert!(typed(&o).is_empty(), "held while there is a draft: {:?}", typed(&o));
    assert!(o.text().contains("half a thought"), "the draft is untouched:\n{}", o.text());
    o.send(b"\x15"); // ctrl-u: the user clears the box
    until("the message once the draft is gone", 20, || session_msgs(&o).len() == 1);
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(typed(&o).len(), 1, "typed once: {:?}", typed(&o));
    assert!(typed(&o)[0].1.contains("SESSION\tstartup") && !typed(&o)[0].1.contains("half a thought"));
    // resume / a second claude: the same rules
    o.send(b"/exit\r");
    o.wait_for(HOME);
    o.send(b"\r");
    until("the second claude's own message", 20, || session_msgs(&o).len() == 2);
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(session_msgs(&o).len(), 2, "{:?}", typed(&o));
}

/// Pass: a command that resumes a session (--resume, --continue: claude reports source "resume") already has its context: nothing is typed.
#[test]
fn ui_home_resumed_command_gets_no_session_message() {
    let mut o = home_window("autoresume", &[("resume", "claude --resume 11111111-2222-4333-8444-555555555555"), ("cont", "claude --continue")], &[]);
    for n in 1..=2 {
        o.send(n.to_string().as_bytes());
        o.wait_for("Claude Code");
        o.wait("idle", |t| t.contains("○ master"));
        std::thread::sleep(Duration::from_secs(4));
        let said: Vec<_> = typed(&o).into_iter().filter(|t| t.1 != "/exit").collect(); // the test's own /exit is not the window's
        assert!(said.is_empty(), "a resumed session is not told to start: {said:?}");
        o.send(b"/exit\r");
        o.wait_for(HOME);
    }
}

/// Pass: nothing is typed into the pane at all (the message is claude's own first message, from the SessionStart hook), so the folder-trust dialog
/// is never answered for the user: not a byte reaches it; claude runs the hook once the user has answered, and the message arrives once.
#[test]
fn ui_home_session_message_comes_after_the_dialog_and_never_answers_it() {
    let mut o = home_window("autodialog", &[("plain", "claude")], &[("FAKE_MODE", "trust")]);
    o.send(b"\r");
    o.wait_for("Yes, I trust");
    std::thread::sleep(Duration::from_secs(5));
    assert!(session_msgs(&o).is_empty(), "nothing while the dialog shows: {:?}", typed(&o));
    assert_eq!(std::fs::read(o.dir.join("master.raw")).map(|b| b.len()).unwrap_or(0), 0, "nothing was typed into the dialog");
    o.send(DOWN);
    o.send(b"\r"); // the user's own answer: "Yes, I trust this folder"
    until("the message after the dialog", 20, || session_msgs(&o).len() == 1);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(session_msgs(&o).len(), 1, "{:?}", typed(&o));
}

/// The hook never fails a claude and prints nothing without a window: no socket variables, or a socket nobody listens on, is exit 0 with no output.
#[test]
fn session_start_hook_is_silent_and_exit_0_without_a_window() {
    for env in [vec![], vec![("MASTER_AGENT_SOCK", "/nonexistent/ma.sock"), ("MASTER_AGENT_PANE", "1")]] {
        let mut cmd = std::process::Command::new(BIN);
        cmd.args(["hook", "SessionStart"]).env_clear().envs(env).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child.stdin.take().unwrap().write_all(br#"{"source":"startup","session_id":"s"}"#).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
    }
}

/// Decision: a master started with `-- <cmd>` (no home screen) is a master pane like any other: a fresh claude there gets the same message once.
#[test]
fn ui_dash_dash_command_master_gets_the_session_message_once() {
    let mut o = Outer::launch("dashstart", 100, 30, &[("FAKE_SOURCE", "startup")]);
    o.wait_for("Claude Code");
    until("the session message", 20, || session_msgs(&o).len() == 1);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(session_msgs(&o).len(), 1, "{:?}", typed(&o));
    let _ = o.child.kill();
}

fn count(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

impl Outer {
    /// kitty keyboard flags the window pushed on this (outer) terminal and has not popped
    fn kitty_depth(&self) -> i64 {
        let r = self.raw.lock().unwrap();
        count(&r, b"\x1b[>1u") as i64 - count(&r, b"\x1b[<1u") as i64
    }

    /// the bytes the terminal sends for Shift+Enter: CSI 13;2u once flags were pushed, a plain CR before
    fn shift_enter(&mut self) {
        let b: &[u8] = if self.kitty_depth() > 0 { b"\x1b[13;2u" } else { b"\r" };
        self.send(b);
    }

    fn wait_child_raw(&self, name: &str, want: &[u8]) {
        let end = Instant::now() + Duration::from_secs(10);
        while raw_of(self, name) != want && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(String::from_utf8_lossy(&raw_of(self, name)), String::from_utf8_lossy(want));
    }
}

/// Pass: on a terminal that has the kitty keyboard protocol, Shift+Enter (and Alt+Enter) in claude's pane is a newline, not a submit.
#[test]
fn shift_enter_reaches_the_child_as_a_newline() {
    let mut o = Outer::launch_term("se-kitty", 120, 30, &[], true, Term::Kitty);
    o.wait_for("○ master");
    assert_eq!(o.kitty_depth(), 1, "the window pushed the kitty flag once the terminal said it speaks it");
    o.send(b"a");
    o.wait_for("❯ a");
    o.shift_enter();
    o.send(b"b");
    o.wait_child_raw("master", b"a\x1b\rb");
    let t = o.wait("two draft lines", |t| t.lines().any(|l| l.trim_end() == "  b" || l.contains("│") && l.contains("  b")));
    assert!(t.contains("❯ a"), "{t}");
    assert!(!o.dir.join("master.log").exists(), "nothing was submitted");
    o.send(b"\x1b[13;3u"); // Alt+Enter
    o.send(b"c");
    o.wait_child_raw("master", b"a\x1b\rb\x1b\rc");
    assert!(!o.dir.join("master.log").exists(), "still nothing submitted");
}

/// A terminal without the protocol: the window writes no kitty sequence, Shift+Enter is the same byte as Enter (documented limit), startup is not delayed.
#[test]
fn legacy_outer_gets_no_kitty_push_and_starts_fast() {
    let mut o = Outer::launch_term("se-legacy", 120, 30, &[], true, Term::Legacy);
    // from the kitty query (answered by DA1 alone at once) to the first frame: a window that waited out crossterm's probe took its 2 s here.
    // (Measured from the query, not from the launch: starting the processes is the machine's load, not the probe.)
    let end = Instant::now() + WAIT;
    while find(&o.raw.lock().unwrap(), b"\x1b[?u").is_none() {
        assert!(Instant::now() < end, "the window never asked for the kitty protocol");
        std::thread::sleep(Duration::from_millis(5));
    }
    let asked = Instant::now();
    o.wait("the first frame", |t| t.contains("prefix:"));
    let first_frame = asked.elapsed();
    assert!(first_frame < Duration::from_millis(2000), "first frame {first_frame:?} after the kitty query: a terminal that answers DA1 must not wait out the probe");
    o.wait_for("○ master");
    o.send(b"a");
    o.wait_for("❯ a");
    o.shift_enter();
    o.wait("submitted", |t| t.contains("answered") || t.contains("Working"));
    o.send(PREFIX);
    o.send(b"q");
    o.wait_for("quit?");
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    let r = o.raw.lock().unwrap().clone();
    assert!(!contains(&r, b"\x1b[>") && !contains(&r, b"\x1b[<1u"), "no keyboard-protocol sequence reached a terminal that did not answer the query");
}

/// Teardown: every push has its pop (quit, SIGTERM, SIGHUP, panic); the other restores stay as before.
#[test]
fn kitty_flag_is_popped_on_quit_sigterm_hup_and_panic() {
    let mut o = Outer::launch_term("kp-quit", 120, 30, &[], true, Term::Kitty);
    o.wait_for("○ master");
    assert_eq!(o.kitty_depth(), 1);
    o.send(PREFIX);
    o.send(b"q");
    o.wait_for("quit?");
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(o.kitty_depth(), 0, "quit pops what it pushed");
    assert_restored(&o);
    for (tag, sig) in [("kp-term", libc::SIGTERM), ("kp-hup", libc::SIGHUP)] {
        let mut o = Outer::launch_term(tag, 120, 30, &[], true, Term::Kitty);
        o.wait_for("○ master");
        assert_eq!(o.kitty_depth(), 1);
        unsafe { libc::kill(o.child.process_id().unwrap() as i32, sig) };
        assert_eq!(o.exited(10), Some(0));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(o.kitty_depth(), 0, "{tag} pops what it pushed");
    }
    let mut o = Outer::launch_term("kp-panic", 120, 30, &[("MASTER_AGENT_TEST_PANIC", "1")], true, Term::Kitty);
    o.wait_for("○ master");
    let code = o.exited(15);
    assert!(matches!(code, Some(c) if c != 0), "panic exits non-zero: {code:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(o.kitty_depth(), 0, "the panic hook pops what was pushed");
    assert_restored(&o);
}

/// With the flag pushed, modified keys come as CSI u: the child must still get the bytes it got before (keys sent the legacy way).
#[test]
fn kitty_mode_keys_reach_the_child_as_before() {
    // (what a legacy terminal sends, what a kitty-flag-1 terminal sends, what the child must receive)
    let table: &[(&[u8], &[u8], &[u8])] = &[
        (b"\x03", b"\x1b[99;5u", b"\x03"),               // Ctrl-C
        (b"\x1bb", b"\x1b[98;3u", b"\x1bb"),             // Alt-b
        (b"\x1b", b"\x1b[27u", b"\x1b"),                 // Esc
        (b"\n", b"\x1b[106;5u", b"\n"),                  // Ctrl-J
        (b"\x00", b"\x1b[32;5u", b"\x00"),               // Ctrl-Space
        (b"\x1b[A", b"\x1b[A", b"\x1b[A"),               // Up
        (b"\t", b"\t", b"\t"),                           // Tab
        (b"\x1b[Z", b"\x1b[9;2u", b"\x1b[Z"),            // Shift+Tab
        (b"\x7f", b"\x7f", b"\x7f"),                     // Backspace
        (b"\x1f", b"\x1b[45;5u", b"\x1f"),               // Ctrl-- (undo in claude)
        ("ế".as_bytes(), "ế".as_bytes(), "ế".as_bytes()), // composed Vietnamese
    ];
    let want: Vec<u8> = table.iter().flat_map(|r| r.2.iter().copied()).collect();
    for (tag, kind, col) in [("kt-legacy", Term::Legacy, 0), ("kt-kitty", Term::Kitty, 1)] {
        let mut o = Outer::launch_term(tag, 120, 30, &[], true, kind);
        o.wait_for("○ master");
        assert_eq!(o.kitty_depth(), col as i64);
        for row in table {
            o.send(if col == 0 { row.0 } else { row.1 });
            std::thread::sleep(Duration::from_millis(60));
        }
        o.wait_child_raw("master", &want);
    }
    // the prefix key arrives as CSI 93;5u and is still the prefix
    let mut o = Outer::launch_term("kt-prefix", 120, 30, &[], true, Term::Kitty);
    o.wait_for("○ master");
    o.send(b"\x1b[93;5u");
    o.send(b"?");
    o.wait_for("master-agent keys");
    assert!(raw_of(&o, "master").is_empty(), "the prefix and its key were not forwarded");
}

/// Opt-in (starts the real claude, never submits a prompt): cargo test -p master-agent --test ui -- --ignored real_shift_enter
/// Pass: in the real claude's input box, a Shift+Enter from a kitty terminal makes a second line and submits nothing.
#[test]
#[ignore]
fn real_shift_enter_makes_a_newline_in_the_real_claude_box() {
    let claude = std::process::Command::new("sh").args(["-c", "command -v claude"]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    assert!(!claude.is_empty(), "no claude on PATH");
    let mut env: Vec<(String, String)> = vec![("MA_TEST_REAL_CLAUDE".into(), claude)];
    for k in ["CLAUDE_CONFIG_DIR"] {
        if let Ok(v) = std::env::var(k) {
            env.push((k.into(), v));
        }
    }
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut o = Outer::launch_term("real-se", 140, 40, &env, true, Term::Kitty);
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        let t = o.text();
        if t.contains("Yes, I trust") && !t.contains("❯ Yes, I trust") {
            o.send(b"\x1b[B");
        } else if t.contains("❯ Yes, I trust") {
            o.send(b"\r");
        } else if t.contains("? for shortcuts") || t.contains("bypass permissions") || t.contains("accept edits") || t.contains("auto mode") {
            break;
        }
        assert!(Instant::now() < end, "the real claude's input box never showed; outer screen:\n{t}");
        std::thread::sleep(Duration::from_millis(1500));
    }
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(o.kitty_depth(), 1);
    o.send(b"a");
    o.wait_for("❯ a");
    o.shift_enter();
    o.send(b"b");
    let t = o.wait("a and b on two lines of the box", |t| t.lines().any(|l| l.contains("❯ a")) && t.lines().any(|l| l.trim() == "b" || l.contains("│") && l.contains("  b")));
    std::thread::sleep(Duration::from_secs(3));
    let t2 = o.text();
    eprintln!("outer screen:\n{t2}");
    assert!(!t2.contains("esc to interrupt") && !t2.contains("Thinking"), "something was submitted:\n{t2}");
    assert!(t.lines().any(|l| l.contains("❯ a")));
    std::fs::create_dir_all("/tmp/ma-real-se").ok();
    std::fs::write("/tmp/ma-real-se/screen.txt", &t2).ok();
}


// ---- fullscreen button: "[ full ]" / "[ back ]" at the right end of every pane header (plan-tui-fullscreen-button) ----------------

fn fs_info(c: &mut Ctl) -> Value {
    let r = c.call(json!({"op": "layout", "action": "info"}));
    assert_eq!(r["ok"], true, "{r}");
    r
}

/// the button rectangle of a pane in the window's layout info (None: no button shown)
fn fs_button(info: &Value, pane: u64) -> Option<(u16, u16)> {
    let p = info["panes"].as_array().unwrap().iter().find(|p| p["pane"] == pane)?;
    let b = p.get("button")?;
    (!b.is_null()).then(|| (b["x"].as_u64().unwrap() as u16, b["y"].as_u64().unwrap() as u16))
}

/// pty size [rows, cols] of a pane, as the daemon-side list reports it
fn fs_size(c: &mut Ctl, name: &str) -> Value {
    c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()["size"].clone()
}

fn fs_until(c: &mut Ctl, what: &str, pred: impl Fn(&mut Ctl) -> bool) {
    let end = Instant::now() + Duration::from_secs(15);
    while !pred(c) {
        assert!(Instant::now() < end, "timeout waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn fs_click(o: &mut Outer, x: u16, y: u16) {
    o.send(&mouse(0, x, y, true));
    o.send(&mouse(0, x, y, false));
}

fn fs_header_rect(info: &Value, pane: u64) -> (u16, u16, u16) {
    let p = info["panes"].as_array().unwrap().iter().find(|p| p["pane"] == pane).unwrap();
    (p["header"]["x"].as_u64().unwrap() as u16, p["header"]["y"].as_u64().unwrap() as u16, p["header"]["w"].as_u64().unwrap() as u16)
}

#[test]
fn ui_fullscreen_button_zooms_and_restores() {
    let mut o = Outer::launch("fs-zoom", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_focus("ana");
    let before = o.settle();
    let split = snap(&o);
    assert_eq!(before.matches("[ full ]").count(), 2, "one button per pane header:\n{before}");
    insta::assert_snapshot!("fullscreen_split", split);
    let (master_size, ana_size) = (fs_size(&mut c, "master"), fs_size(&mut c, "ana"));
    let info = fs_info(&mut c);
    let (bx, by) = fs_button(&info, ana).expect("ana has a button");
    fs_click(&mut o, bx + 3, by);
    let t = o.wait("ana fullscreen: one pane, no divider, header says back", |t| !t.contains('│') && t.contains("[ back ]"));
    assert_eq!(t.matches("[ back ]").count(), 1, "{t}");
    let info = fs_info(&mut c);
    assert_eq!((info["zoom"].clone(), info["focus"].clone()), (json!(true), json!(ana)), "{info}");
    fs_until(&mut c, "ana's pty has the whole body", |c| fs_size(c, "ana") == json!([37, 160]));
    assert_eq!(fs_size(&mut c, "master"), master_size, "the hidden master keeps its size");
    o.settle();
    insta::assert_snapshot!("fullscreen_worker", snap(&o));
    let (bx, by) = fs_button(&fs_info(&mut c), ana).expect("the zoomed pane keeps its button");
    fs_click(&mut o, bx + 3, by);
    o.wait("split again", |t| t.contains('│') && !t.contains("[ back ]"));
    fs_until(&mut c, "ana's pty is back to the split size", |c| fs_size(c, "ana") == ana_size);
    o.settle();
    assert_eq!(snap(&o), split, "restored: the very same split screen as before");
}

#[test]
fn ui_fullscreen_button_on_unfocused_pane_focuses_then_zooms() {
    let mut o = Outer::launch("fs-unfocused", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    // a header press outside the button only focuses
    let info = fs_info(&mut c);
    let (hx, hy, _) = fs_header_rect(&info, ana);
    fs_click(&mut o, hx + 2, hy);
    o.wait_focus("ana");
    assert_eq!(fs_info(&mut c)["zoom"], false);
    let (mx, my, _) = fs_header_rect(&info, info["panes"][0]["pane"].as_u64().unwrap());
    fs_click(&mut o, mx + 2, my);
    o.wait_for("[○master]");
    assert_eq!(fs_info(&mut c)["zoom"], false);
    // one click on the button of the unfocused pane: focused and fullscreen
    let (bx, by) = fs_button(&info, ana).unwrap();
    fs_click(&mut o, bx, by);
    let t = o.wait("ana focused and fullscreen", |t| !t.contains('│') && t.contains("○ ana  idle"));
    assert!(t.contains("[ back ]"), "{t}");
    assert_eq!(fs_info(&mut c)["focus"], json!(ana));
}

#[test]
fn ui_fullscreen_key_and_button_share_state() {
    let mut o = Outer::launch("fs-key", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_focus("ana");
    let last = |t: &str| t.lines().last().unwrap_or("").to_string();
    assert!(!bar(&o.text()).contains("z back"), "no way-back hint while split");
    o.send(PREFIX);
    o.send(b"z");
    let t = o.wait("fullscreen by key: button reads back", |t| !t.contains('│') && t.contains("[ back ]"));
    assert!(bar(&t).contains("z back"), "the status bar names the way back:\n{t}");
    let (bx, by) = fs_button(&fs_info(&mut c), ana).unwrap();
    fs_click(&mut o, bx, by);
    let t = o.wait("button restored the split", |t| t.contains('│') && !t.contains("[ back ]"));
    assert!(!last(&t).contains("z back"), "{t}");
    o.send(PREFIX);
    o.send(b"z");
    o.wait("fullscreen again by key", |t| !t.contains('│') && t.contains("[ back ]"));
    let r = c.call(json!({"op": "layout", "action": "zoom"}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("bare ctl zoom toggles the focused pane back", |t| t.contains('│') && t.contains("[ full ]"));
}

#[test]
fn ui_fullscreen_ctl_zoom_with_a_pane() {
    let o = Outer::launch("fs-ctl", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    let info = fs_info(&mut c);
    assert_eq!(info["focus"].as_u64().unwrap() != ana, true, "master has the focus: {info}");
    for p in info["panes"].as_array().unwrap() {
        assert!(p["button"]["w"].as_u64().unwrap() > 0, "every pane reports its button rect: {info}");
    }
    let r = c.call(json!({"op": "layout", "action": "zoom", "pane": ana}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("ana fullscreen though the master was focused", |t| !t.contains('│') && t.contains(" ana "));
    let info = fs_info(&mut c);
    assert_eq!((info["zoom"].clone(), info["focus"].clone()), (json!(true), json!(ana)), "{info}");
    assert_eq!(info["panes"].as_array().unwrap().len(), 1);
    let r = c.call(json!({"op": "layout", "action": "zoom", "pane": ana}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("the same call again restores", |t| t.contains('│'));
    assert_eq!(fs_info(&mut c)["zoom"], false);
}

#[test]
fn ui_fullscreen_other_panes_keep_running_and_dialogs_show() {
    let mut o = Outer::launch("fs-hidden", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let r = c.call(json!({"op": "spawn", "name": "tick", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"},
        "argv": ["sh", "-c", "i=0; while true; do i=$((i+1)); echo tick$i; sleep 0.1; done"]}));
    assert_eq!(r["ok"], true, "{r}");
    let tick = r["pane"].as_u64().unwrap();
    o.wait_for("tick3");
    // master focused: prefix z -> the master alone
    o.send(PREFIX);
    o.send(b"z");
    o.wait("master fullscreen", |t| !t.contains('│') && t.contains("[ back ]"));
    let last_tick = |c: &mut Ctl| {
        let r = c.call(json!({"op": "screen", "pane": tick, "lines": 200}));
        r["rows"].as_array().unwrap().iter().filter_map(|l| l.as_str()?.strip_prefix("tick")?.trim().parse::<u64>().ok()).max().unwrap_or(0)
    };
    let n0 = last_tick(&mut c);
    let size0 = fs_size(&mut c, "tick");
    fs_until(&mut c, "the hidden pane keeps printing", |c| last_tick(c) >= n0 + 10);
    assert_eq!(fs_size(&mut c, "tick"), size0, "and keeps its size");
    // a dialog in a hidden pane: red flag in the status bar, nothing typed into it
    c.worker("dlg", "trust", &[]);
    let t = o.wait("dialog flagged while fullscreen", |t| t.contains("!dlg(trust)"));
    assert!(!t.contains('│'), "still fullscreen: {t}");
    // a hidden worker ends: dead flag and the banner
    let dlg = c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().find(|p| p["name"] == "dlg").unwrap()["pane"].as_u64().unwrap();
    let r = c.call(json!({"op": "kill", "pane": dlg, "remove": false}));
    assert_eq!(r["ok"], true, "{r}");
    // (ended on purpose, so done: the check mark and "(done)" its card has too; a crash is "(dead)", see ui_status_bar_shows_a_clean_exit_as_done_…)
    o.wait("ended banner", |t| t.contains("dlg ended"));
}

/// Pass: the status bar names no worker, whatever their state, and shows every entry of the menu whole at 200, 100, 60 and 40 columns, on as
/// many rows as that takes; a worker that ended well is a check mark and one that crashed a cross on their pane headers, as before.
#[test]
fn ui_status_bar_lists_no_worker_and_shows_the_whole_menu_at_every_width() {
    let o = Outer::launch("barmenu", 200, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let fin = c.worker("fin", "idle", &[]);
    let bad = c.worker("bad", "idle", &[("FAKE_EXIT_CODE", "1")]);
    c.worker("ana", "idle", &[]);
    o.wait("panes up", |t| t.contains("○ ana") && t.contains("○ fin") && t.contains("○ bad"));
    for p in [fin, bad] {
        let r = c.call(json!({"op": "send", "pane": p, "text": "/exit"}));
        assert_eq!(r["ok"], true, "{r}");
    }
    o.wait("a clean exit is done, a crash a cross", |t| t.contains("✓ fin") && t.contains("✗ bad"));
    let entries = ["prefix: Ctrl-]", "1[○master]", "Tab next", "z full", "c col", "[ copy", "t log", "p paste", "] key", "r revive", "u update", "m phone", "b bell", "a account", "s side", "R restart", "q quit", "? help"];
    for (cols, rows_wanted) in [(200u16, 1), (100, 2), (60, 4), (40, 5)] {
        o.resize(cols, 30);
        // (a narrow grid has no grid / dash chip: "l layout" is an entry of the menu)
        let chip = if cols >= 100 { "l [ grid ]" } else { "l layout" };
        let t = o.wait(&format!("the whole menu at {cols} columns"), |t| entries.iter().chain([&chip]).all(|e| bar(t).contains(e)) && t.lines().all(|l| l.chars().count() <= cols as usize));
        let all = bar(&t);
        assert!(!["fin", "bad", "ana", "(done)", "(dead)"].iter().any(|w| all.contains(w)), "{cols}: no worker in the bar: {all}");
        let rows = t.lines().count() - t.lines().position(|l| l.contains("prefix: ")).unwrap();
        assert_eq!(rows, rows_wanted, "{cols} columns:\n{t}");
    }
}

#[test]
fn ui_fullscreen_ends_when_the_zoomed_worker_is_removed() {
    let o = Outer::launch("fs-removed", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    let r = c.call(json!({"op": "layout", "action": "zoom", "pane": ana}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("ana fullscreen", |t| !t.contains('│') && t.contains("[ back ]"));
    // dead but not removed: still fullscreen, header says ended
    let r = c.call(json!({"op": "kill", "pane": ana, "remove": false}));
    assert_eq!(r["ok"], true, "{r}");
    let t = o.wait("ended header", |t| t.contains("ended (status"));
    assert!(!t.contains('│'), "a dead pane stays fullscreen: {t}");
    assert_eq!(fs_info(&mut c)["zoom"], true);
    // removed: back to the split layout with the master focused (not a silent fullscreen master)
    let r = c.call(json!({"op": "kill", "pane": ana, "remove": true}));
    assert_eq!(r["ok"], true, "{r}");
    fs_until(&mut c, "zoom cleared", |c| fs_info(c)["zoom"] == false);
    let info = fs_info(&mut c);
    assert_eq!(info["focus"].as_u64().unwrap() != ana, true, "{info}");
    o.wait("master focused", |t| t.contains("[○master]") || t.contains("[◌master]"));
}

#[test]
fn ui_fullscreen_button_hidden_when_nothing_to_zoom() {
    // the master alone: nothing to hide
    let o = Outer::launch("fs-alone", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let master = fs_info(&mut c)["panes"][0]["pane"].as_u64().unwrap();
    assert_eq!(fs_button(&fs_info(&mut c), master), None);
    assert!(!o.text().contains("[ full ]"), "{}", o.text());
    drop(c);
    drop(o);
    // 90 columns: one pane at a time, a tab bar instead of headers: no button; fullscreen there has the way back
    let mut o = Outer::launch("fs-narrow", 90, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    assert!(!o.text().contains("[ full ]"), "{}", o.text());
    o.send(PREFIX);
    o.send(b"z");
    o.wait_for("[ back ]");
    drop(c);
    drop(o);
    // profile no-mouse: a dead button is worse than none; the key still works
    let mut o = Outer::launch("fs-nomouse", 160, 40, &[("MASTER_AGENT_PROFILE", "no-mouse")]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    assert!(!o.text().contains("[ full ]"), "{}", o.text());
    o.send(PREFIX);
    o.send(b"z");
    let t = o.wait("prefix z still fullscreens", |t| !t.contains('│'));
    assert!(!t.contains("[ back ]"), "{t}");
    assert_eq!(fs_info(&mut c)["zoom"], true);
}

#[test]
fn ui_fullscreen_button_press_is_not_forwarded_or_selected() {
    let mut o = Outer::launch("fs-swallow", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let got = o.dir.join("mouse.got");
    // a child that asks for mouse reports (1000 + SGR 1006) and records every byte it receives
    let script = format!("printf '\\033[?1000h\\033[?1006h'; stty raw -echo; echo ready; cat > {}", got.display());
    let r = c.call(json!({"op": "spawn", "name": "mouse", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", script]}));
    assert_eq!(r["ok"], true, "{r}");
    let pane = r["pane"].as_u64().unwrap();
    o.wait_for("ready");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_focus("mouse");
    std::thread::sleep(Duration::from_millis(300)); // the screen has seen the mode switch
    let info = fs_info(&mut c);
    let (bx, by) = fs_button(&info, pane).unwrap();
    // press on the button, drag over the (now fullscreen) pane, release
    o.send(&mouse(0, bx + 2, by, true));
    o.wait("fullscreen", |t| !t.contains('│') && t.contains("[ back ]"));
    o.send(&mouse(32, 40, 10, true));
    o.send(&mouse(32, 60, 12, true));
    o.send(&mouse(0, 60, 12, false));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(std::fs::read(&got).unwrap_or_default(), Vec::<u8>::new(), "nothing of that press/drag/release reached the child");
    assert!(o.term.lock().unwrap().callbacks().clip.is_empty(), "and nothing was copied");
    // control: a click inside the pane IS reported to a child that asked for it
    o.send(&mouse(0, 40, 10, true));
    o.send(&mouse(0, 40, 10, false));
    let end = Instant::now() + Duration::from_secs(5);
    while std::fs::read(&got).unwrap_or_default().is_empty() {
        assert!(Instant::now() < end, "a content click never reached the child");
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---- restart and quit from inside the window (docs/restart/README.md) ---------------------------------------------------------------------

fn until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "timeout waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A window with its own socket dir (where the restart manifest goes) and a log of every start of the fake claude (argv.log).
fn restartable(name: &str, cols: u16, rows: u16, extra: &[(&str, &str)]) -> Outer {
    let d = format!("/tmp/ma-ui-{}-{name}", std::process::id());
    let (sock_dir, argv) = (format!("{d}/ma"), format!("{d}/argv.log"));
    let mut env = vec![("MASTER_AGENT_DIR", sock_dir.as_str()), ("FAKE_ARGV", argv.as_str())];
    env.extend_from_slice(extra);
    Outer::launch(name, cols, rows, &env)
}

fn argv_starts(o: &Outer) -> Vec<Vec<String>> {
    std::fs::read_to_string(o.dir.join("argv.log")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn pane_pids(c: &mut Ctl) -> Vec<(String, i64)> {
    c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap().to_string(), p["pid"].as_i64().unwrap())).collect()
}

fn pid_alive(pid: i64) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// the session id claude's hooks reported for pane 1 (the master)
fn master_sid(c: &mut Ctl) -> Option<String> {
    c.call(json!({"op": "state", "pane": 1}))["session_id"].as_str().filter(|s| !s.is_empty()).map(String::from)
}

fn wait_master_sid(c: &mut Ctl) -> String {
    let mut sid = None;
    until("the master's session id (SessionStart hook)", 20, || {
        sid = master_sid(c);
        sid.is_some()
    });
    sid.unwrap()
}

#[test]
#[allow(non_snake_case)]
fn ui_prefix_R_shows_the_restart_box_and_any_other_key_stays() {
    let mut o = restartable("rbox", 100, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait("ana idle", |t| t.contains("○ ana"));
    let (before, win) = (pane_pids(&mut c), o.child.process_id());
    o.send(PREFIX);
    o.wait_for("PREFIX:");
    o.settle();
    insta::assert_snapshot!("prefix_hint_100x30", bar(&snap(&o)));
    o.send(b"R");
    o.wait_for("restart?");
    o.settle();
    let t = o.text();
    assert!(t.contains("the panes go on in a daemon") && t.contains("e  restart everything: ends every pane; the master + 1 worker(s) resume."), "{t}");
    insta::assert_snapshot!("restart_box_100x30", snap(&o));
    o.send(b"x");
    o.wait("the box closed", |t| !t.contains("restart?"));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(pane_pids(&mut c), before, "no pane was touched");
    assert!(o.exited(0).is_none() && o.child.process_id() == win, "the window process is the same and running");
    assert_eq!(argv_starts(&o).len(), 1, "nothing was started again");
}

#[test]
fn ui_restart_re_execs_in_place_and_resumes_the_master_session() {
    let mut o = restartable("rexec", 120, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let sid1 = wait_master_sid(&mut c);
    let (win, old) = (o.child.process_id().unwrap(), pane_pids(&mut c));
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"e");
    until("the master started a second time", 30, || argv_starts(&o).len() >= 2);
    let second = argv_starts(&o)[1].clone();
    let i = second.iter().position(|a| a == "--resume").unwrap_or_else(|| panic!("no --resume in {second:?}"));
    assert_eq!(second[i + 1], sid1, "the same session: {second:?}");
    assert!(second.iter().any(|a| a == "--settings"), "the window's hooks flags came along: {second:?}");
    o.wait_for("restored 1/1");
    o.wait("the master is idle again", |t| t.contains("○ master"));
    assert_eq!(o.child.process_id().unwrap(), win, "the window process was re-exec'd in place (same pid)");
    assert!(o.exited(0).is_none(), "and is still running");
    assert!(o.term.lock().unwrap().screen().alternate_screen(), "the terminal is back on the alternate screen");
    let mut c2 = o.ctl();
    assert_eq!(wait_master_sid(&mut c2), sid1, "the master claude has the same session id");
    assert!(old.iter().all(|(_, p)| !pid_alive(*p)), "the old panes ended: {old:?}");
    assert_ne!(pane_pids(&mut c2)[0].1, old[0].1, "a new master process");
    // the manifest is taken once and gone
    let left: Vec<_> = std::fs::read_dir(o.dir.join("ma")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("restart-")).collect();
    assert!(left.is_empty(), "restart manifest left behind: {left:?}");
}

/// The choice made on the home screen is what runs again, with the session of the old claude, and the home screen is not asked first.
#[test]
fn ui_restart_from_a_home_screen_choice_runs_the_same_saved_command_with_resume() {
    let fx = Fx::new("rhome");
    // the stub shell records what it was asked to run, then runs it like a shell would; "claude" is the fake one (the window's shim puts its hooks on it)
    // (the account question a restart asks through the same shell is not a run of the command)
    stub(fx.dir.join("myshell"), format!("#!/bin/sh\ncase \"$*\" in *\"auth status\") ;; *) echo \"$* | $PWD\" >> {d}/runs.txt ;; esac\n[ \"$1\" = -ic ] && exec /bin/sh -c \"$2\"\n", d = fx.dir.display()));
    stub(fx.dir.join("bin/claude"), format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display()));
    let path = format!("{}/bin:{}", fx.dir.display(), std::env::var("PATH").unwrap());
    let (shell, cfg) = (fx.dir.join("myshell").display().to_string(), fx.cfg().display().to_string());
    let (sock_dir, argv) = (format!("/tmp/ma-ui-{}-rhome-a/ma", std::process::id()), format!("/tmp/ma-ui-{}-rhome-a/argv.log", std::process::id()));
    let mut o = Outer::launch_with("rhome-a", 100, 30, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock_dir), ("FAKE_ARGV", &argv), ("FAKE_SOURCE", "")], false);
    o.wait_for(HOME);
    o.send(b"\r"); // the first row: claude
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    let sid1 = wait_master_sid(&mut c);
    assert_eq!(fx.runs().len(), 1, "{:?}", fx.runs());
    until("the new session was told to start", 20, || session_msgs(&o).len() == 1);
    let raw_at = o.raw.lock().unwrap().len();
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"e");
    until("the saved command ran a second time", 30, || fx.runs().len() >= 2);
    let runs = fx.runs();
    assert!(runs[1].starts_with(&format!("-ic claude --resume {sid1} | ")), "{runs:?}");
    o.wait_for("Claude Code");
    let shown = String::from_utf8_lossy(&o.raw.lock().unwrap()[raw_at..]).into_owned();
    assert!(!shown.contains(HOME), "the home screen was not shown before the saved command ran");
    let mut c2 = o.ctl();
    assert_eq!(wait_master_sid(&mut c2), sid1, "same session id");
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(session_msgs(&o).len(), 1, "the resumed master is not told to start again: {:?}", typed(&o));
    // when that claude ends, the home screen comes back as usual and nothing runs by itself
    o.send(b"/exit\r");
    o.wait_for(HOME);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(fx.runs().len(), 2, "{:?}", fx.runs());
}

#[test]
fn ui_restart_aborts_when_the_new_binary_does_not_start() {
    let mut o = restartable("rabort", 120, 30, &[("MASTER_AGENT_TEST_EXE", "/bin/false")]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait("ana idle", |t| t.contains("○ ana"));
    let (before, win) = (pane_pids(&mut c), o.child.process_id());
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"e");
    o.wait_for("restart aborted");
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(pane_pids(&mut c), before, "every pane is still the same process");
    assert!(before.iter().all(|(_, p)| pid_alive(*p)));
    assert!(o.exited(0).is_none() && o.child.process_id() == win);
    assert_eq!(argv_starts(&o).len(), 1);
    // the same refusal for the ctl request
    let r = c.call(json!({"op": "layout", "action": "restart"}));
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("restart aborted"), "{r}");
}

/// Pass: the standalone box names what y keeps and what e ends; ctl restart_window is the box's y (the panes are handed to a daemon), ctl restart
/// is e (everything ends and resumes) and is unchanged.
#[test]
fn ui_standalone_restart_box_names_y_and_e_and_ctl_restart_window_is_the_handoff() {
    let mut o = restartable("rwinref", 120, 30, &[]);
    let _left = Leftovers(PathBuf::from(format!("/tmp/ma-ui-{}-rwinref", std::process::id())), vec![]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let (before, win) = (pane_pids(&mut c), o.child.process_id());
    o.send(PREFIX);
    o.send(b"R");
    let t = o.wait_for("restart?");
    assert!(t.contains("the panes go on in a daemon") && t.contains("e  restart everything") && t.contains("y  window only, panes keep running"), "{t}");
    o.send(b"x");
    assert_eq!(pane_pids(&mut c), before);
    let r = c.call(json!({"op": "layout", "action": "restart_window"}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait_for("handed to a daemon");
    assert_eq!(pane_pids(&mut o.ctl()), before, "the master kept its pid");
    assert!(o.child.process_id() == win);
}

#[test]
fn ui_quit_box_names_what_ends_and_y_exits_0() {
    let mut o = restartable("qbox", 120, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[("FAKE_WORK_S", "60")]);
    o.wait("ana idle", |t| t.contains("○ ana"));
    let r = c.call(json!({"op": "send", "pane": ana, "text": "work"}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("ana busy", |t| t.contains("● ana"));
    let pids = pane_pids(&mut c);
    o.send(PREFIX);
    o.send(b"q");
    let t = o.wait_for("quit?");
    for want in ["Ends the master and 1 worker(s) now.", "Busy: ana (their turn is cut).", "Worker sessions stay on disk: worker_start resume continues them.", "y  quit      any other key  stay"] {
        assert!(t.contains(want), "{want:?} missing:\n{t}");
    }
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    std::thread::sleep(Duration::from_millis(300));
    assert_restored(&o);
    until("every pane process gone", 10, || pids.iter().all(|(_, p)| !pid_alive(*p)));
}

fn tool_call(c: &mut Ctl, name: &str, args: Value) -> String {
    let r = c.call(json!({"op": "tool", "name": name, "args": args}));
    assert!(r["ok"] == true && r["is_error"] == false, "{name}: {r}");
    r["text"].as_str().unwrap().to_string()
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

/// One window process: the workers the old window took along (worker_start) run again with their own --resume, the master hears about it,
/// and the wind-down of the old panes leaves no "pane ended" event behind (the window set its shutdown flag before it ended them).
#[test]
fn ui_restart_resumes_the_workers_and_leaves_no_stale_events() {
    let bridge = format!("/tmp/ma-ui-{}-rwork/claude", std::process::id());
    let mut o = restartable("rwork", 160, 40, &[("BRIDGE_CLAUDE", &bridge)]);
    o.wait_for("○ master");
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success()); // the notes live in the project's repository
    let mut c = o.ctl();
    let sid1 = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "restart test"}));
    let started = tool_call(&mut c, "worker_start", json!({"name": "ana", "cwd": o.dir, "brief": "hello ana"}));
    let wsid = started.lines().find(|l| l.starts_with("STARTED\t")).unwrap().split('\t').nth(2).unwrap().to_string();
    o.wait("ana idle", |t| t.contains("○ ana"));
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"e");
    o.wait_for("restored 2/2");
    // (the fake claude logs its argv a moment after its pane exists)
    let resumed = |starts: &[Vec<String>], sid: &str| starts.iter().any(|a| a.iter().position(|x| x == "--resume").map_or(false, |i| a[i + 1] == sid));
    until("master and ana started with their own --resume", 20, || {
        let s = argv_starts(&o);
        resumed(&s, &sid1) && resumed(&s, &wsid)
    });
    let mut c2 = o.ctl();
    let status = tool_call(&mut c2, "master_status", json!({}));
    assert!(status.contains("CLI_WORKER\tana\talive\ttui"), "{status}");
    until("the RESTARTED event reached the master", 30, || std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default().lines().filter(|l| l.contains("RESTARTED")).count() == 1);
    let buses = find_files(&o.dir.join(".claude"), "events.jsonl");
    assert!(!buses.is_empty());
    for f in buses {
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(!t.contains("pane ended"), "stale wind-down event in {}:\n{t}", f.display());
    }
}

/// Opt-in (spends a few haiku turns): the master is a REAL interactive claude, started from the home screen. The user tells it a word,
/// the window restarts, and the master answers with the word from the same session: its session id is unchanged and its history was resumed.
/// Fresh HOME with only the Keychains symlink (as scripts/ship-check.sh); CLAUDE_CONFIG_DIR must name the existing login.
/// Run: CLAUDE_CONFIG_DIR=... cargo test -p master-agent --test ui -- --ignored --nocapture real_claude_master_remembers
#[test]
#[ignore]
fn real_claude_master_remembers_across_a_restart() {
    let cfg_dir = std::env::var("CLAUDE_CONFIG_DIR").expect("CLAUDE_CONFIG_DIR: the existing claude login");
    let real_home = std::env::var("HOME").unwrap();
    let tag = format!("/tmp/ma-ui-{}-rreal", std::process::id());
    let home = format!("{tag}-home");
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(format!("{home}/Library")).unwrap();
    std::os::unix::fs::symlink(format!("{real_home}/Library/Keychains"), format!("{home}/Library/Keychains")).unwrap();
    let cfg = format!("{tag}-commands.toml");
    std::fs::write(&cfg, "[[command]]\nname = \"haiku\"\nline = \"claude --model haiku --permission-mode default --setting-sources project\"\n").unwrap();
    let sock_dir = format!("{tag}/ma");
    let mut o = Outer::launch_with("rreal", 140, 40, &[("HOME", &home), ("CLAUDE_CONFIG_DIR", &cfg_dir), ("SHELL", "/bin/sh"), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock_dir)], false);
    o.wait_for(HOME);
    o.send(b"\r");
    let mut c = o.ctl();
    // the real claude starts; the folder-trust question is answered like a user would: Down to "Yes, I trust", Enter
    let wait_idle = |o: &mut Outer, c: &mut Ctl| {
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            let ui = c.call(json!({"op": "state", "pane": 1}))["ui"].as_str().unwrap_or("").to_string();
            if ui == "idle" {
                return;
            }
            if ui == "trust" {
                std::thread::sleep(Duration::from_secs(2));
                let t = o.text();
                if t.contains("❯ Yes, I trust") || t.contains("❯ 1. Yes, I trust") { o.send(b"\r") } else { o.send(DOWN) }
            }
            assert!(Instant::now() < end, "the master never showed its input box:\n{}", o.text());
            std::thread::sleep(Duration::from_millis(1500));
        }
    };
    wait_idle(&mut o, &mut c);
    let type_line = |o: &mut Outer, text: &str| {
        o.send(text.as_bytes());
        std::thread::sleep(Duration::from_millis(700));
        o.send(b"\r");
    };
    type_line(&mut o, "Remember this secret word for later: PINEAPPLE-4217. Reply with only the word OK.");
    until("the first turn is over", 120, || {
        let s = c.call(json!({"op": "state", "pane": 1}));
        let t = std::fs::read_to_string(s["transcript"].as_str().unwrap_or("")).unwrap_or_default();
        s["ui"] == "idle" && t.contains("\"type\":\"assistant\"")
    });
    let sid1 = wait_master_sid(&mut c);
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"e");
    o.wait_for("restarted: master resumed");
    let mut c2 = o.ctl();
    wait_idle(&mut o, &mut c2);
    assert_eq!(wait_master_sid(&mut c2), sid1, "the same claude session");
    type_line(&mut o, "What was the secret word I told you before? Answer with the word only.");
    let transcript = c2.call(json!({"op": "state", "pane": 1}))["transcript"].as_str().unwrap().to_string();
    until("the master answers with the word", 120, || {
        let recs: Vec<Value> = std::fs::read_to_string(&transcript).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let q = recs.iter().position(|r| r.to_string().contains("What was the secret word"));
        q.map_or(false, |q| recs[q + 1..].iter().any(|r| r["type"] == "assistant" && r.to_string().contains("PINEAPPLE-4217")))
    });
    println!("EVIDENCE session {sid1} transcript {transcript}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_file(&cfg);
}

/// Opt-in (spends one to three haiku turns): the master is a REAL interactive claude started from the home screen. The user types NOTHING (they only
/// answer the folder-trust question): claude runs the window's SessionStart hook, takes its initialUserMessage as the first message, and the master
/// calls master_start by itself. Uses the real HOME (the login lives in its keychain; claude records the temp folder as trusted in the config dir)
/// and the existing CLAUDE_CONFIG_DIR login. Run it from a shell outside a master-agent window: a window's own `claude` shim on PATH makes the two shims call each other.
/// Run: CLAUDE_CONFIG_DIR=... cargo test -p master-agent --test ui -- --ignored --nocapture real_claude_master_starts
#[test]
#[ignore]
fn real_claude_master_starts_by_itself_from_the_home_screen() {
    let cfg_dir = std::env::var("CLAUDE_CONFIG_DIR").expect("CLAUDE_CONFIG_DIR: the existing claude login");
    let tag = format!("/tmp/ma-ui-{}-rself", std::process::id());
    let cfg = format!("{tag}-commands.toml");
    std::fs::write(&cfg, "[[command]]\nname = \"haiku\"\nline = \"claude --model haiku --permission-mode default --setting-sources project\"\n").unwrap();
    let sock_dir = format!("{tag}/ma");
    // USER / LOGNAME: claude reads its login from the keychain under the user's name
    let (user, logname) = (std::env::var("USER").unwrap_or_default(), std::env::var("LOGNAME").unwrap_or_default());
    let mut o = Outer::launch_with("rself", 140, 40, &[("CLAUDE_CONFIG_DIR", &cfg_dir), ("USER", &user), ("LOGNAME", &logname), ("SHELL", "/bin/sh"), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock_dir)], false);
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success()); // the notes live in the project's repository
    o.wait_for(HOME);
    o.send(b"\r");
    let mut c = o.ctl();
    let end = Instant::now() + Duration::from_secs(240);
    let mut transcript = String::new();
    loop {
        let s = c.call(json!({"op": "state", "pane": 1}));
        if s["ui"] == "trust" {
            std::thread::sleep(Duration::from_secs(2)); // the user's own answer: Down to "Yes, I trust", Enter
            let t = o.text();
            if t.contains("❯ Yes, I trust") || t.contains("❯ 1. Yes, I trust") { o.send(b"\r") } else { o.send(DOWN) }
        }
        transcript = s["transcript"].as_str().unwrap_or("").to_string();
        let recs: Vec<Value> = std::fs::read_to_string(&transcript).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let first_user = recs.iter().find(|r| r["type"] == "user").map(|r| r.to_string()).unwrap_or_default();
        let called = recs.iter().any(|r| r["type"] == "assistant" && r.to_string().contains("mcp__master__master_start"));
        if called {
            assert!(first_user.contains("[master-agent events") && first_user.contains("SESSION"), "the first message was the window's SESSION event: {first_user}");
            break;
        }
        assert!(Instant::now() < end, "the master never called master_start by itself (ui {}):\n{}", s["ui"], o.text());
        std::thread::sleep(Duration::from_millis(1500));
    }
    println!("EVIDENCE transcript {transcript}");
    let _ = std::fs::remove_file(&cfg);
}

// ---- worker grid (C) and rail + focus (B): every worker is a live pane or a card, no paging ---------------------------------------

fn info(c: &mut Ctl) -> Value {
    let r = c.call(json!({"op": "layout", "action": "info"}));
    assert_eq!(r["ok"], true, "{r}");
    r
}

fn ids(v: &Value, key: &str) -> Vec<u64> {
    v.as_array().unwrap().iter().map(|p| p[key].as_u64().unwrap()).collect()
}

fn pane_size(c: &mut Ctl, id: u64) -> (u64, u64) {
    let r = c.call(json!({"op": "state", "pane": id}));
    (r["size"][0].as_u64().unwrap_or(0), r["size"][1].as_u64().unwrap_or(0))
}

/// every pane in the layout has a pty of exactly its content rectangle (the resize is debounced: poll)
fn sizes_match(c: &mut Ctl) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let i = info(c);
        let mut bad = vec![];
        for p in i["panes"].as_array().unwrap() {
            let (id, want) = (p["pane"].as_u64().unwrap(), (p["content"]["h"].as_u64().unwrap(), p["content"]["w"].as_u64().unwrap()));
            let got = pane_size(c, id);
            if got != want {
                bad.push(format!("pane {id}: pty {got:?}, content {want:?}"));
            }
        }
        if bad.is_empty() {
            return;
        }
        assert!(Instant::now() < end, "pty sizes differ from the layout: {bad:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn click(o: &mut Outer, x: u64, y: u64) {
    o.send(&mouse(0, x as u16, y as u16, true));
    o.send(&mouse(0, x as u16, y as u16, false));
}

/// wait until the control socket's layout info satisfies pred
fn wait_info(c: &mut Ctl, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let i = info(c);
        if pred(&i) {
            return i;
        }
        assert!(Instant::now() < end, "timeout waiting for {what}: {i}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The status bar with the sessions in it. "<name> ended" and the other notices cover them for 4 s (and tell their own time: how long the window took
/// to see the worker end), and a snapshot or a Tab test is of the bar, not of a notice.
fn wait_status_bar(o: &Outer) -> String {
    o.wait("the status bar, not a notice", |t| !bar(t).is_empty() && !bar(t).contains(" ended "))
}

/// The dashboard as a snapshot is to see it: no notice on the status bar, the screen still, and the master idle. (The master types the window's events
/// on a clock of its own, again every 10 s for an overdue item; the screen of a turn half way is not the scene, and which turn it was is not the test's.)
fn calm_dash(o: &Outer) -> String {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        wait_status_bar(o);
        o.settle();
        let s = snap_dash(o);
        if bar(&s).contains("[○master]") {
            return s;
        }
        assert!(Instant::now() < end, "the master was never idle on a still screen:\n{s}");
    }
}

/// The worker's turn has started for real: its UserPromptSubmit hook came and the screen says so. (The window counts a pane as busy for 2 s after
/// a send, whatever it answers: on a slow machine the hook can take longer, and the card would be seen Working, then Idle, then Working again.)
fn wait_worker_busy(c: &mut Ctl, pane: u64) {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let s = c.call(json!({"op": "state", "pane": pane}));
        if s["signals"]["s1_busy"] == json!(true) && s["signals"]["s3_busy"] == json!(true) {
            return;
        }
        assert!(Instant::now() < end, "timeout waiting for the worker's turn (hook and screen): {s}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Every pane is idle and has been quiet for 1.2 s. A claude that repaints (after a resize or a zoom) reads "starting" for 0.3 s, and the board follows
/// the panes with a refresh of up to 1.1 s: for that time a card can sit in Working, and the next key would walk from there.
fn wait_panes_calm(c: &mut Ctl, panes: &[u64]) {
    until("every pane idle and quiet for 1.2 s", 30, || {
        panes.iter().all(|p| {
            let s = c.call(json!({"op": "state", "pane": p}));
            s["ui"] == json!("idle") && s["signals"]["quiet_ms"].as_u64().is_some_and(|q| q >= 1200)
        })
    });
}

/// The master has nothing going on and nothing coming: idle, no turn open, quiet for 3 s (the window types the events it has gathered 1.5 s after the
/// last, and the master's hooks, which carry its session id, come after each turn).
fn wait_master_quiet(c: &mut Ctl) {
    until("the master quiet for 3 s", 40, || {
        let s = c.call(json!({"op": "state", "pane": 1}));
        let g = &s["signals"];
        s["ui"] == json!("idle") && g["s1_busy"] == json!(false) && g["submits"] == g["stops"] && g["quiet_ms"].as_u64().is_some_and(|q| q >= 3000)
    });
}

/// The cards of one lane of the dashboard (worker name or item id), top to bottom, as the window says it placed them.
fn lane_cards(i: &Value, lane: &str) -> Vec<String> {
    if i["lanes"].as_array().is_some_and(|l| l.is_empty()) {
        return Vec::new(); // the window has not switched to the dashboard yet
    }
    let l = i["lanes"].as_array().unwrap().iter().find(|l| l["name"] == json!(lane)).unwrap_or_else(|| panic!("no lane {lane}: {i}"));
    l["cards"].as_array().unwrap().iter().map(|c| c["name"].as_str().or(c["id"].as_str()).unwrap_or("?").to_string()).collect()
}

/// The count in the header of lane k (0 = Open items .. 4 = Done); None until the dashboard is on screen.
fn lane_count(i: &Value, k: usize) -> Option<u64> {
    i["lanes"].as_array().and_then(|l| l.get(k)).and_then(|l| l["count"].as_u64())
}

/// (lane name, count in its header) of the five lanes, in order.
fn lane_counts(i: &Value) -> Vec<(String, u64)> {
    i["lanes"].as_array().unwrap().iter().map(|l| (l["name"].as_str().unwrap().to_string(), l["count"].as_u64().unwrap())).collect()
}

/// The rectangle of the card of a worker (by name) in the layout info.
fn card_rect(i: &Value, name: &str) -> (u64, u64) {
    for l in i["lanes"].as_array().unwrap() {
        for c in l["cards"].as_array().unwrap() {
            if c["name"] == json!(name) || c["id"] == json!(name) {
                // (a card of one row has no second row to click)
                return (c["rect"]["x"].as_u64().unwrap() + 3, c["rect"]["y"].as_u64().unwrap() + c["rect"]["h"].as_u64().unwrap().saturating_sub(1).min(1));
            }
        }
    }
    panic!("no card {name}: {i}")
}

fn spawn_workers(c: &mut Ctl, names: &[String]) -> Vec<u64> {
    names.iter().map(|n| c.worker(n, "idle", &[])).collect()
}

fn names(prefix: &str, n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("{prefix}{i:02}")).collect()
}

fn wait_idle(o: &Outer, names: &[String]) -> String {
    o.wait("workers idle", |t| names.iter().all(|n| t.contains(&format!("○ {n}"))) && !t.contains('◌'));
    o.settle()
}

#[test]
fn ui_grid_default_1_2_3_5_workers_200x50() {
    let o = Outer::launch("grid", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("w", 5);
    let mut n = 0;
    for (want_n, want_grid) in [(1usize, [1, 1]), (2, [1, 2]), (3, [2, 2]), (5, [2, 3])] {
        while n < want_n {
            c.worker(&all[n], "idle", &[]);
            n += 1;
        }
        o.wait(&format!("{want_n} worker panes idle"), |t| all[..want_n].iter().all(|w| t.contains(&format!("○ {w}"))));
        let t = o.settle();
        let i = wait_info(&mut c, "grid shape", |i| i["grid"] == json!(want_grid));
        assert_eq!((i["arrange"].clone(), i["cards"].as_array().unwrap().len(), i["more"].clone()), (json!("grid"), 0, json!(0)), "{i}");
        assert_eq!(i["panes"].as_array().unwrap().len(), 1 + want_n);
        assert!(!t.contains("page"), "no page indicator: {t}");
        assert!(t.lines().last().unwrap().trim_end().ends_with("[ grid ]"), "the chip is at the right end of the status bar: {t}");
        sizes_match(&mut c);
        insta::assert_snapshot!(format!("grid_{want_n}"), snap(&o));
    }
}

#[test]
fn ui_overflow_becomes_cards_not_pages() {
    let mut o = Outer::launch("overflow", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("ov", 12);
    spawn_workers(&mut c, &all);
    let t = wait_idle(&o, &all);
    let i = wait_info(&mut c, "12 workers placed", |i| i["panes"].as_array().unwrap().len() + i["cards"].as_array().unwrap().len() == 13);
    assert_eq!(i["grid"], json!([1, 2]), "{i}");
    assert_eq!(i["cards"].as_array().unwrap().len(), 10, "{i}");
    assert!(!t.to_lowercase().contains("page"), "no page indicator: {t}");
    for n in &all {
        assert!(t.contains(n.as_str()), "{n} is on screen: {t}");
    }
    sizes_match(&mut c);
    // a click on a card makes that worker a pane (the grid keeps its shape), the one it replaces becomes a card
    let (first, rect) = (i["cards"][0]["pane"].as_u64().unwrap(), i["cards"][0]["rect"].clone());
    let before = ids(&i["panes"], "pane");
    click(&mut o, rect["x"].as_u64().unwrap() + 4, rect["y"].as_u64().unwrap());
    let j = wait_info(&mut c, "the clicked card is a pane", |j| j["focus"] == json!(first));
    let after = ids(&j["panes"], "pane");
    assert!(after.contains(&first) && j["grid"] == json!([1, 2]) && j["cards"].as_array().unwrap().len() == 10, "{j}");
    assert_eq!(after.iter().filter(|p| !before.contains(p)).count(), 1, "one worker took a pane: {before:?} -> {after:?}");
    sizes_match(&mut c);
}

#[test]
fn ui_switch_to_dashboard_by_key_chip_and_ctl() {
    let mut o = Outer::launch("dashsw", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("r", 5);
    spawn_workers(&mut c, &all);
    wait_idle(&o, &all);
    let grid = snap(&o);
    assert!(grid.lines().last().unwrap().trim_end().ends_with("[ grid ]"), "{grid}");
    o.send(PREFIX);
    o.send(b"l");
    o.wait("dash chip", |t| t.lines().last().unwrap_or("").trim_end().ends_with("[ dash ]"));
    o.settle();
    let i = wait_info(&mut c, "dashboard", |i| i["arrange"] == json!("dashboard"));
    assert_eq!((i["panes"].as_array().unwrap().len(), i["cards"].as_array().unwrap().len()), (1, 0), "only the master is a pane; the workers are cards of the board: {i}");
    assert_eq!(lane_counts(&i), [("Open items", 0), ("Working", 0), ("Needs you", 0), ("Idle", 5), ("Done", 0)].map(|(n, c)| (n.to_string(), c)), "{i}");
    assert_eq!(lane_cards(&i, "Idle"), all, "worker order, as in the status bar: {i}");
    sizes_match(&mut c);
    let dash = snap_dash(&o);
    insta::assert_snapshot!("dashboard_5", dash);
    // the chip is clickable: back to the same grid
    let chip = i["chip"].clone();
    click(&mut o, chip["x"].as_u64().unwrap() + 2, chip["y"].as_u64().unwrap());
    o.wait("grid chip", |t| t.lines().last().unwrap_or("").trim_end().ends_with("[ grid ]"));
    o.settle();
    sizes_match(&mut c);
    assert_eq!(snap(&o), grid, "switching back restores the same grid");
    // the control socket (what worker_view grid / dashboard sends) gives the same screens; rail is the old name of the dashboard
    for action in ["arrange_dashboard", "arrange_rail"] {
        c.call(json!({"op": "layout", "action": action}));
        o.wait("dash chip", |t| t.lines().last().unwrap_or("").trim_end().ends_with("[ dash ]"));
        o.settle();
        assert_eq!(snap_dash(&o), dash, "{action}");
        c.call(json!({"op": "layout", "action": "arrange_toggle"}));
        o.wait("grid chip", |t| t.lines().last().unwrap_or("").trim_end().ends_with("[ grid ]"));
        o.settle();
        assert_eq!(snap(&o), grid, "{action}: toggled back");
    }
}

#[test]
fn ui_dashboard_click_opens_fullscreen_and_back() {
    let mut o = Outer::launch("dashclick", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all: Vec<String> = ["ana", "bob", "cy"].iter().map(|s| s.to_string()).collect();
    let pane = spawn_workers(&mut c, &all);
    wait_idle(&o, &all);
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    let i = wait_info(&mut c, "dashboard", |i| i["arrange"] == json!("dashboard") && lane_cards(i, "Idle").len() == 3);
    assert_eq!((i["zoom"].clone(), i["focus"].clone(), i["board_focus"].clone()), (json!(false), json!(1), json!(false)), "the master has the keyboard: {i}");
    // click the card of bob: a popup over the board (not fullscreen); its [ full ] button is exactly the state `[ full ]` / prefix z gives
    let (x, y) = card_rect(&i, "bob");
    click(&mut o, x, y);
    let i = wait_info(&mut c, "bob's popup", |i| i["popup"]["pane"] == json!(pane[1]));
    assert_eq!(i["zoom"], json!(false), "{i}");
    let (x, y) = mid(&i["popup"]["full"]);
    click(&mut o, x, y);
    let i = wait_info(&mut c, "bob fullscreen", |i| i["zoom"] == json!(true));
    assert_eq!((i["focus"].clone(), i["cursor"].clone(), ids(&i["panes"], "pane")), (json!(pane[1]), json!({"kind": "worker", "id": pane[1]}), vec![pane[1]]), "{i}");
    sizes_match(&mut c);
    o.settle();
    let full = snap(&o);
    assert!(full.contains("[ back ]"), "{full}");
    // [ back ]: the dashboard again, the cursor on the card we came from
    let b = i["panes"][0]["button"].clone();
    click(&mut o, b["x"].as_u64().unwrap() + 2, b["y"].as_u64().unwrap());
    let i = wait_info(&mut c, "back to the board", |i| i["zoom"] == json!(false));
    assert_eq!((i["arrange"].clone(), i["cursor"].clone(), i["board_focus"].clone()), (json!("dashboard"), json!({"kind": "worker", "id": pane[1]}), json!(true)), "{i}");
    // prefix z on the card does the same, and prefix z again comes back
    o.send(PREFIX);
    o.send(b"z");
    wait_info(&mut c, "fullscreen by prefix z", |i| i["zoom"] == json!(true) && i["focus"] == json!(pane[1]));
    o.settle();
    assert_eq!(snap(&o), full, "prefix z shows the same screen as the click");
    o.send(PREFIX);
    o.send(b"z");
    wait_info(&mut c, "back by prefix z", |i| i["zoom"] == json!(false));
    // [ full ] of the grid shows the same fullscreen worker
    c.call(json!({"op": "layout", "action": "arrange_grid"}));
    let g = wait_info(&mut c, "grid", |i| i["arrange"] == json!("grid") && i["panes"].as_array().unwrap().len() == 4);
    let h = g["panes"].as_array().unwrap().iter().find(|p| p["pane"] == json!(pane[1])).unwrap()["button"].clone();
    click(&mut o, h["x"].as_u64().unwrap() + 2, h["y"].as_u64().unwrap());
    wait_info(&mut c, "[ full ] in the grid", |i| i["zoom"] == json!(true) && i["focus"] == json!(pane[1]));
    o.settle();
    assert_eq!(snap(&o), full, "[ full ] of the grid and a click on the card give the same fullscreen");
    // the keys that select without opening: prefix 4 = cy (cursor, not fullscreen), prefix 1 = master, prefix Tab walks master -> cards -> master
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "dashboard again", |i| i["arrange"] == json!("dashboard"));
    c.call(json!({"op": "layout", "action": "zoom", "pane": pane[1]}));
    wait_info(&mut c, "unzoomed", |i| i["zoom"] == json!(false));
    o.send(PREFIX);
    o.send(b"4");
    let i = wait_info(&mut c, "cy selected", |i| i["cursor"] == json!({"kind": "worker", "id": pane[2]}));
    assert_eq!((i["zoom"].clone(), i["board_focus"].clone(), i["focus"].clone()), (json!(false), json!(true), json!(pane[2])), "selects, does not open: {i}");
    o.send(PREFIX);
    o.send(b"1");
    let i = wait_info(&mut c, "master focused", |i| i["focus"] == json!(1));
    assert_eq!(i["board_focus"], json!(false), "{i}");
    // the board remembers its cursor: prefix Tab from the master lands on it (cy), the next one is past the last card: the master again
    o.send(PREFIX);
    o.send(b"\t");
    wait_info(&mut c, "Tab from the master lands on the cursor", |i| i["cursor"] == json!({"kind": "worker", "id": pane[2]}) && i["board_focus"] == json!(true));
    o.send(PREFIX);
    o.send(b"\t");
    wait_info(&mut c, "past the last card: the master", |i| i["board_focus"] == json!(false) && i["focus"] == json!(1));
    // Shift-Tab on the board walks back through the cards (ana, bob, cy order)
    o.send(PREFIX);
    o.send(b"\t");
    wait_info(&mut c, "on the board again", |i| i["board_focus"] == json!(true));
    for want in [pane[1], pane[0]] {
        o.send(b"\x1b[Z");
        wait_info(&mut c, "Shift-Tab walks back", |i| i["cursor"] == json!({"kind": "worker", "id": want}));
    }
}

#[test]
fn ui_dashboard_columns_by_state_120x40() {
    let o = Outer::launch("cardstates", 120, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let (cols, rows) = one_row_taller(&o, &mut c);
    // (a card's pane is narrow: without FAKE_BUSY_FOOTER the screen of the busy worker does not say "esc to interrupt" where the window looks, and it is
    // healed to idle after 2 s of silence, whatever its hooks say)
    let busy = c.worker("busy", "idle", &[("FAKE_WORK_S", "600"), ("FAKE_BUSY_FOOTER", "1")]);
    c.worker("dlg", "trust", &[]);
    let fin = c.worker("fin", "idle", &[]);
    let bad = c.worker("bad", "idle", &[("FAKE_EXIT_CODE", "1")]);
    c.worker("calm", "idle", &[]);
    o.wait("panes up", |t| t.contains("! dlg") && t.contains("○ calm") && t.contains("○ fin") && t.contains("○ bad"));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "the board", |i| i["arrange"] == json!("dashboard"));
    o.resize(cols, rows);
    // a card is not a pane: the worker's keys are the control socket's (the same text the window would type)
    for (p, text) in [(busy, "hello"), (fin, "/exit"), (bad, "/exit")] {
        let r = c.call(json!({"op": "send", "pane": p, "text": text}));
        assert_eq!(r["ok"], true, "{r}");
    }
    let i = wait_info(&mut c, "every worker in its column", |i| {
        lane_cards(i, "Working") == ["busy"] && lane_cards(i, "Needs you") == ["dlg", "bad"] && lane_cards(i, "Idle") == ["calm"] && lane_cards(i, "Done") == ["fin"]
    });
    assert_eq!(lane_counts(&i), [("Open items", 0), ("Working", 1), ("Needs you", 2), ("Idle", 1), ("Done", 1)].map(|(n, c)| (n.to_string(), c)), "{i}");
    let t = o.wait("every card state", |t| t.contains("● busy") && t.contains("! dlg") && t.contains("✓ fin") && t.contains("✗ bad") && t.contains("ended (sta") && t.contains("○ calm"));
    assert!(t.contains("trust this"), "the dialog's own text is the card's second line: {t}");
    assert_eq!(i["done_hidden"], json!(0), "{i}");
    // the scene is still: the busy worker is in its turn (not only just sent to), the master has answered the window's events, no notice is on the bar
    wait_worker_busy(&mut c, busy);
    o.wait("the master has answered the window's events", |t| t.contains("○ master  idle") && t.contains("answered"));
    insta::assert_snapshot!("dashboard_states_120x40", calm_dash(&o));
}

#[test]
fn ui_chip_hidden_when_tabbed_zoomed_or_alone() {
    let mut o = Outer::launch("chiphide", 160, 40, &[]);
    o.wait_for("○ master");
    let has_chip = |o: &Outer| ["[ grid ]", "[ dash ]"].iter().any(|c| o.text().lines().last().unwrap_or("").contains(c));
    assert!(!has_chip(&o), "master alone: no chip");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("[ grid ]");
    o.send(PREFIX);
    o.send(b"2");
    o.send(PREFIX);
    o.send(b"z");
    o.wait("zoomed", |t| !t.contains('│'));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!has_chip(&o), "zoomed: no chip");
    o.send(PREFIX);
    o.send(b"z");
    o.wait_for("[ grid ]");
    o.resize(90, 30);
    o.wait("narrow tabs", |t| !t.contains('│') && !t.contains("[ grid ]"));
    // the grid cannot split here, so the chip is hidden; the dashboard fills the window at 90 columns and keeps the chip (the way back to the grid)
    o.send(PREFIX);
    o.send(b"l");
    o.wait_for("[ dash ]");
    o.send(PREFIX);
    o.send(b"l");
    o.wait_for("applies at 100+ columns");
    o.resize(160, 40);
    o.wait_for("[ grid ]");
}

#[test]
fn ui_arrange_persists_only_from_the_user() {
    let cfg = PathBuf::from(format!("/tmp/ma-ui-{}-prefs", std::process::id()));
    let _ = std::fs::remove_dir_all(&cfg);
    std::fs::create_dir_all(&cfg).unwrap();
    let (commands, ui) = (cfg.join("commands.toml"), cfg.join("ui.toml"));
    let env = [("MASTER_AGENT_CONFIG", commands.to_str().unwrap())];
    {
        let mut o = Outer::launch("prefs1", 160, 40, &env);
        o.wait_for("○ master");
        let mut c = o.ctl();
        c.worker("ana", "idle", &[]);
        o.wait_for("[ grid ]");
        assert!(!ui.exists(), "nothing is written until the user chooses");
        // a master's worker_view and the control socket change the window, never the saved choice
        let r = c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
        assert_eq!(r["ok"], true, "{r}");
        o.wait_for("[ dash ]");
        let r = c.call(json!({"op": "tool", "name": "worker_view", "args": {"action": "grid"}}));
        assert_eq!(r["ok"], true, "{r}");
        o.wait_for("[ grid ]");
        let r = c.call(json!({"op": "tool", "name": "worker_view", "args": {"action": "dashboard"}}));
        assert_eq!(r["ok"], true, "{r}");
        o.wait_for("[ dash ]");
        let r = c.call(json!({"op": "tool", "name": "worker_view", "args": {"action": "grid"}}));
        assert_eq!(r["ok"], true, "{r}");
        o.wait_for("[ grid ]");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!ui.exists(), "ctl / MCP never write ui.toml");
        // the user's key writes it
        o.send(PREFIX);
        o.send(b"l");
        o.wait_for("[ dash ]");
        let end = Instant::now() + Duration::from_secs(5);
        while !ui.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(std::fs::read_to_string(&ui).unwrap(), "arrange = \"dashboard\"\n");
        // and the chip click writes it back
        let i = info(&mut c);
        click(&mut o, i["chip"]["x"].as_u64().unwrap() + 2, i["chip"]["y"].as_u64().unwrap());
        o.wait_for("[ grid ]");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(std::fs::read_to_string(&ui).unwrap(), "arrange = \"grid\"\n");
    }
    // a new window reads it
    std::fs::write(&ui, "arrange = \"dashboard\"\n").unwrap();
    {
        let o = Outer::launch("prefs2", 160, 40, &env);
        o.wait_for("○ master");
        o.ctl().worker("ana", "idle", &[]);
        o.wait_for("[ dash ]");
    }
    // a file an older version wrote (rail) opens as the dashboard and is left exactly as it is (other keys included)
    let old = "# mine\narrange = \"rail\"\nauto_update = false\n";
    std::fs::write(&ui, old).unwrap();
    {
        let o = Outer::launch("prefs2b", 160, 40, &env);
        o.wait_for("○ master");
        o.ctl().worker("ana", "idle", &[]);
        o.wait_for("[ dash ]");
        o.wait_for("IDLE");
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(std::fs::read_to_string(&ui).unwrap(), old, "loading never rewrites the file");
    }
    // garbage means the grid, and no crash
    std::fs::write(&ui, "\u{1}\u{2} arrange = ???\n[[").unwrap();
    {
        let mut o = Outer::launch("prefs3", 160, 40, &env);
        o.wait_for("○ master");
        o.ctl().worker("ana", "idle", &[]);
        o.wait_for("[ grid ]");
        assert!(o.exited(0).is_none());
    }
    let _ = std::fs::remove_dir_all(&cfg);
}

/// The master on any of the four sides: the key walks them, the choice is kept, arrows go the way the screen is, the
/// divider moves by key and by drag, and every pane's pty follows.
#[test]
fn ui_master_sits_on_any_side() {
    let cfg = PathBuf::from(format!("/tmp/ma-ui-{}-sides", std::process::id()));
    let _ = std::fs::remove_dir_all(&cfg);
    std::fs::create_dir_all(&cfg).unwrap();
    let (commands, ui) = (cfg.join("commands.toml"), cfg.join("ui.toml"));
    let env = [("MASTER_AGENT_CONFIG", commands.to_str().unwrap())];
    const LEFT: &[u8] = b"\x1b[D";
    const RIGHT: &[u8] = b"\x1b[C";
    const UP: &[u8] = b"\x1b[A";
    const DOWN: &[u8] = b"\x1b[B";
    const SHIFT_UP: &[u8] = b"\x1b[1;2A";
    const SHIFT_LEFT: &[u8] = b"\x1b[1;2D";
    let key = |o: &mut Outer, k: &[u8]| {
        o.send(PREFIX);
        o.send(k);
    };
    let n = |v: &Value| v.as_u64().unwrap();
    // (master header x, y, content w, h) and the divider
    let master = |i: &Value| {
        let p = &i["panes"][0];
        (n(&p["header"]["x"]), n(&p["header"]["y"]), n(&p["content"]["w"]), n(&p["content"]["h"]))
    };
    let flat = |i: &Value| n(&i["divider"]["h"]) == 1 && n(&i["divider"]["w"]) == n(&i["cols"]);
    {
        let mut o = Outer::launch("sides1", 160, 44, &env);
        o.wait_for("○ master");
        let mut c = o.ctl();
        let ana = c.worker("ana", "idle", &[]);
        let i = wait_info(&mut c, "the two panes", |i| i["panes"].as_array().is_some_and(|p| p.len() == 2));
        assert_eq!((i["master_at"].as_str(), master(&i).0, flat(&i)), (Some("left"), 0, false));

        key(&mut o, b"s");
        let i = wait_info(&mut c, "master right", |i| i["master_at"] == "right");
        assert!(master(&i).0 > n(&i["divider"]["x"]) && n(&i["panes"][1]["header"]["x"]) == 0, "{i}");
        sizes_match(&mut c);
        // the arrows follow the screen: the worker is to the left of the master now
        key(&mut o, LEFT);
        wait_info(&mut c, "the worker", |i| n(&i["focus"]) == ana);
        key(&mut o, RIGHT);
        wait_info(&mut c, "the master", |i| n(&i["focus"]) == 1);
        let w = master(&info(&mut c)).2;
        key(&mut o, SHIFT_LEFT);
        wait_info(&mut c, "a wider master", |i| master(i).2 > w);
        sizes_match(&mut c);

        key(&mut o, b"s");
        let i = wait_info(&mut c, "master top", |i| i["master_at"] == "top" && flat(i));
        assert!(master(&i).1 == 0 && n(&i["panes"][1]["header"]["y"]) > n(&i["divider"]["y"]), "{i}");
        sizes_match(&mut c);
        key(&mut o, DOWN);
        wait_info(&mut c, "the worker below", |i| n(&i["focus"]) == ana);
        key(&mut o, UP);
        wait_info(&mut c, "the master above", |i| n(&i["focus"]) == 1);
        // drag the flat divider: the master ends where the pointer let go
        let d = n(&info(&mut c)["divider"]["y"]);
        for (b, y, press) in [(0, d, true), (32, 28, true), (0, 28, false)] {
            o.send(&mouse(b, 40, y as u16, press));
        }
        wait_info(&mut c, "the divider under the pointer", |i| n(&i["divider"]["y"]).abs_diff(28) <= 1);
        sizes_match(&mut c);

        key(&mut o, b"s");
        let i = wait_info(&mut c, "master bottom", |i| i["master_at"] == "bottom" && flat(i));
        assert!(master(&i).1 > n(&i["divider"]["y"]) && n(&i["panes"][1]["header"]["y"]) == 0, "{i}");
        sizes_match(&mut c);
        let h = master(&i).3;
        key(&mut o, SHIFT_UP);
        wait_info(&mut c, "a taller master", |i| master(i).3 > h);
        let d = n(&info(&mut c)["divider"]["y"]);
        for (b, y, press) in [(0, d, true), (32, 12, true), (0, 12, false)] {
            o.send(&mouse(b, 40, y as u16, press));
        }
        wait_info(&mut c, "the divider under the pointer", |i| n(&i["divider"]["y"]).abs_diff(12) <= 1);
        sizes_match(&mut c);

        // the board is above the master too: up goes to it, down comes back
        key(&mut o, b"l");
        wait_info(&mut c, "the board over the master", |i| i["arrange"] == "dashboard" && i["board"]["y"] == 0 && i["board"]["w"] == 160);
        o.wait_for("Workers");
        key(&mut o, UP);
        wait_info(&mut c, "the board has the keyboard", |i| i["board_focus"] == true);
        key(&mut o, DOWN);
        wait_info(&mut c, "the master has it", |i| i["board_focus"] == false && n(&i["focus"]) == 1);
        sizes_match(&mut c);
        let saved = std::fs::read_to_string(&ui).unwrap();
        assert!(saved.contains("master = \"bottom\"") && saved.contains("arrange = \"dashboard\""), "{saved}");
    }
    // a new window reads it; too low a window draws the master at the left without forgetting the choice
    {
        let o = Outer::launch("sides2", 160, 44, &env);
        o.wait_for("○ master");
        let mut c = o.ctl();
        c.worker("ana", "idle", &[]);
        wait_info(&mut c, "the saved side", |i| i["master_at"] == "bottom" && i["arrange"] == "dashboard" && flat(i));
        o.resize(160, 16);
        wait_info(&mut c, "no room for top / bottom", |i| i["master_at"] == "bottom" && i["rows"] == 16 && !flat(i));
        sizes_match(&mut c);
        o.resize(160, 44);
        wait_info(&mut c, "room again", flat);
        sizes_match(&mut c);
    }
    let _ = std::fs::remove_dir_all(&cfg);
}

/// The card of a worker says the task it was given and what it is doing, and one that asks says the command: all from claude's hooks.
#[test]
fn ui_a_card_says_the_task_and_the_action_from_the_hooks() {
    let mut o = Outer::launch("cardwork", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let api = c.worker("api", "idle", &[("FAKE_WORK_S", "600"), ("FAKE_BUSY_FOOTER", "1"), ("FAKE_TOOL", "cargo test -p api")]);
    let web = c.worker("web", "permission", &[("FAKE_TOOL", "firebase deploy --only hosting")]);
    o.send(PREFIX);
    o.send(b"l");
    wait_info(&mut c, "both on the board", |i| lane_cards(i, "Idle").len() == 2);
    for (pane, text) in [(api, "Fix the login redirect"), (web, "Publish the web build")] {
        assert_eq!(c.call(json!({"op": "send", "pane": pane, "text": text}))["ok"], true);
    }
    o.wait("the task and the action", |t| t.contains("Fix the login redirect") && t.contains("▸ cargo test -p api"));
    o.wait("the question and its command", |t| t.contains("firebase deploy --only hosting") && t.contains("↵ open and answer"));
}

fn winches(o: &Outer, name: &str) -> usize {
    std::fs::read_to_string(o.dir.join(format!("{name}.winch"))).map(|s| s.lines().count()).unwrap_or(0)
}

#[test]
fn ui_dashboard_zero_sigwinch() {
    let mut o = Outer::launch("winch", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("x", 4);
    for n in &all {
        let w = o.dir.join(format!("{n}.winch")).display().to_string();
        c.worker(n, "idle", &[("FAKE_WINCH", &w)]);
    }
    wait_idle(&o, &all);
    sizes_match(&mut c);
    std::thread::sleep(Duration::from_millis(600));
    let base: Vec<usize> = all.iter().map(|n| winches(&o, n)).collect();
    // grid -> dashboard: every worker is a card now, and a card is not a pane: no worker's pty is touched
    o.send(PREFIX);
    o.send(b"l");
    let i = wait_info(&mut c, "dashboard", |i| i["arrange"] == json!("dashboard"));
    sizes_match(&mut c);
    std::thread::sleep(Duration::from_millis(600));
    let now: Vec<usize> = all.iter().map(|n| winches(&o, n)).collect();
    assert_eq!(now.iter().zip(&base).map(|(a, b)| a - b).collect::<Vec<_>>(), vec![0, 0, 0, 0], "dashboard: no worker is resized");
    // opening a card: that one worker is resized once (to the popup), no other; [ full ] resizes it once more (the fullscreen); back to the board: nobody
    let (x, y) = card_rect(&i, "x02");
    click(&mut o, x, y);
    let j = wait_info(&mut c, "x02 popup", |i| i["popup"]["pane"].is_u64());
    sizes_match(&mut c);
    std::thread::sleep(Duration::from_millis(600));
    let pop: Vec<usize> = all.iter().map(|n| winches(&o, n)).collect();
    assert_eq!(pop.iter().zip(&now).map(|(a, b)| a - b).collect::<Vec<_>>(), vec![0, 1, 0, 0], "opening a card resizes that worker once");
    let (x, y) = mid(&j["popup"]["full"]);
    click(&mut o, x, y);
    wait_info(&mut c, "x02 fullscreen", |i| i["zoom"] == json!(true));
    sizes_match(&mut c);
    std::thread::sleep(Duration::from_millis(600));
    let open: Vec<usize> = all.iter().map(|n| winches(&o, n)).collect();
    assert_eq!(open.iter().zip(&pop).map(|(a, b)| a - b).collect::<Vec<_>>(), vec![0, 1, 0, 0], "the fullscreen of the popup's pane is one more resize of that worker");
    o.send(PREFIX);
    o.send(b"z");
    wait_info(&mut c, "back to the board", |i| i["zoom"] == json!(false));
    std::thread::sleep(Duration::from_millis(600));
    let shut: Vec<usize> = all.iter().map(|n| winches(&o, n)).collect();
    assert_eq!(shut, open, "back to the board resizes nobody");
    // dashboard -> grid: x02 is back in its cell (once); the others never left the size they have
    o.send(PREFIX);
    o.send(b"l");
    wait_info(&mut c, "grid", |i| i["arrange"] == json!("grid"));
    sizes_match(&mut c);
    std::thread::sleep(Duration::from_millis(600));
    let back: Vec<usize> = all.iter().map(|n| winches(&o, n)).collect();
    assert_eq!(back.iter().zip(&shut).map(|(a, b)| a - b).collect::<Vec<_>>(), vec![0, 1, 0, 0], "grid: the worker that was fullscreen is resized once, the others not at all");
    // moving the focus in C resizes nothing
    for _ in 0..5 {
        o.send(PREFIX);
        o.send(b"\t");
        std::thread::sleep(Duration::from_millis(150));
    }
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(all.iter().map(|n| winches(&o, n)).collect::<Vec<_>>(), back, "focus changes never resize a pane in the grid");
}



/// A notes folder for the master of the window (its focus) and what the board reads from it.
fn items_file(o: &Outer) -> PathBuf {
    let mut f = find_files(&o.dir, "items.json");
    assert_eq!(f.len(), 1, "one items.json in the notes: {f:?}");
    f.remove(0)
}

/// Rewrite items.json the way a hand edit does (an atomic rename, so the watcher only ever sees a whole file).
fn write_items(p: &Path, text: &str) {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, text).unwrap();
    std::fs::rename(&tmp, p).unwrap();
}

#[test]
fn ui_dashboard_items_live() {
    let mut o = restorable("dashitems", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "dash items"}));
    let sid = start_worker(&mut c, &o, "ana", "hello ana");
    o.wait_for("○ ana");
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "dashboard", |i| i["arrange"] == json!("dashboard"));
    // items add shows a card (a second at the most, with the load of a whole suite around it), items done removes it
    let t0 = Instant::now();
    tool_call(&mut c, "items", json!({"action": "add", "text": "ask: who pays", "due": "2099-01-01"}));
    let i = wait_info(&mut c, "the first item", |i| lane_cards(i, "Open items") == ["i1"]);
    assert!(t0.elapsed() < Duration::from_millis(2500), "the card came {:?} after the tool call", t0.elapsed());
    assert_eq!(lane_counts(&i)[0], ("Open items".to_string(), 1), "{i}");
    o.wait_for("who pays");
    tool_call(&mut c, "items", json!({"action": "add", "text": "wait: second"}));
    wait_info(&mut c, "two items, asking you first", |i| lane_cards(i, "Open items") == ["i1", "i2"]);
    tool_call(&mut c, "items", json!({"action": "done", "id": "i1"}));
    wait_info(&mut c, "i1 is done", |i| lane_cards(i, "Open items") == ["i2"]);
    // a hand edit refreshes the board (the file is the truth): a third item, and the second one linked to the worker
    let f = items_file(&o);
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    let mut third = v["items"][0].clone();
    third["id"] = json!("i9");
    third["kind"] = json!("later");
    third["text"] = json!("hand made");
    third["session"] = json!("");
    v["items"][0]["session"] = json!(format!("cli_{sid}"));
    v["items"].as_array_mut().unwrap().push(third);
    write_items(&f, &v.to_string());
    let i = wait_info(&mut c, "the hand edit", |i| lane_cards(i, "Open items") == ["i2", "i9"]);
    // an item linked to a worker of this window opens that worker fullscreen
    let (x, y) = card_rect(&i, "i2");
    click(&mut o, x, y);
    let j = wait_info(&mut c, "the linked worker fullscreen", |i| i["zoom"] == json!(true));
    assert_eq!(j["focus"], json!(2), "{j}");
    o.send(PREFIX);
    o.send(b"z");
    wait_info(&mut c, "back to the board", |i| i["zoom"] == json!(false));
    // an unlinked one opens a read-only box with its text; any key closes it, and nothing was written
    let before = std::fs::read_to_string(&f).unwrap();
    let (x, y) = card_rect(&i, "i9");
    click(&mut o, x, y);
    wait_info(&mut c, "the item box", |i| i["mode"] == json!("item"));
    let t = o.wait_for("hand made");
    assert!(t.contains("i9"), "{t}");
    o.send(b"n");
    wait_info(&mut c, "the box is closed", |i| i["mode"] == json!("normal"));
    assert_eq!(std::fs::read_to_string(&f).unwrap(), before, "the board never writes the notes");
    // garbage in the file: an empty lane with a note, the window lives; a good file brings the cards back
    write_items(&f, "{{ half a file");
    let j = wait_info(&mut c, "unreadable", |i| i["items_unreadable"] == json!(true));
    assert!(lane_cards(&j, "Open items").is_empty(), "{j}");
    o.wait_for("items unread"); // the lane is 13 cells wide: "items unread…"
    write_items(&f, &before);
    wait_info(&mut c, "readable again", |i| i["items_unreadable"] == json!(false) && lane_cards(i, "Open items") == ["i2", "i9"]);
    assert!(o.exited(0).is_none());
}

#[test]
fn ui_dashboard_keyboard_only() {
    // Pass: with no mouse at all, arrows, Home / End, Tab, Shift-Tab, Enter and Esc reach and open every one of 12 workers and an item,
    // and not one byte of it is typed into a worker.
    let mut o = restorable("dashkeys", 120, 40, &[("MASTER_AGENT_PROFILE", "no-mouse")]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "dash keys"}));
    let all = names("k", 12);
    let pane = spawn_workers(&mut c, &all);
    tool_call(&mut c, "items", json!({"action": "add", "text": "ask: pick me", "due": "2099-01-01"}));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "12 idle workers and an item", |i| lane_cards(i, "Idle").len() == 12 && lane_cards(i, "Open items") == ["i1"]);
    wait_panes_calm(&mut c, &pane);
    let i = info(&mut c);
    assert_eq!((lane_cards(&i, "Idle").len(), i["chip"]["w"].clone()), (12, json!(8)), "{i}");
    let cur = |w: &str, id: Value| json!({"kind": w, "id": id});
    // the master has the keys; prefix Tab hands them to the board, on its first card (the item)
    o.send(PREFIX);
    o.send(b"\t");
    wait_info(&mut c, "the item", |i| i["cursor"] == cur("item", json!("i1")) && i["board_focus"] == json!(true));
    // Right: the next lane that has cards; Down / Up inside it; End / Home; Left back
    o.send(b"\x1b[C");
    wait_info(&mut c, "Right to Idle", |i| i["cursor"] == cur("worker", json!(pane[0])));
    o.send(b"\x1b[B");
    wait_info(&mut c, "Down", |i| i["cursor"] == cur("worker", json!(pane[1])));
    o.send(b"\x1b[F");
    wait_info(&mut c, "End", |i| i["cursor"] == cur("worker", json!(pane[11])));
    o.send(b"\x1b[A");
    wait_info(&mut c, "Up", |i| i["cursor"] == cur("worker", json!(pane[10])));
    o.send(b"\x1b[H");
    wait_info(&mut c, "Home", |i| i["cursor"] == cur("worker", json!(pane[0])));
    o.send(b"\x1b[D");
    wait_info(&mut c, "Left to the items", |i| i["cursor"] == cur("item", json!("i1")));
    // Tab visits every card in reading order, Enter opens a worker fullscreen and prefix z comes back; Shift-Tab walks back
    for (n, p) in pane.iter().enumerate() {
        o.send(b"\t");
        wait_info(&mut c, &format!("Tab to worker {n}"), |i| i["cursor"] == cur("worker", json!(p)));
        o.send(b"\r");
        wait_info(&mut c, &format!("Enter opens the popup of worker {n}"), |i| i["popup"]["pane"] == json!(p));
        o.send(PREFIX);
        o.send(b"z"); // fullscreen from the popup
        let i = wait_info(&mut c, &format!("worker {n} fullscreen"), |i| i["zoom"] == json!(true));
        assert_eq!(i["focus"], json!(p), "{i}");
        o.send(PREFIX);
        o.send(b"z");
        // (the worker repaints after the resize and may show as Working for a moment: the next Tab walks the settled board)
        wait_info(&mut c, "back", |i| i["zoom"] == json!(false) && lane_cards(i, "Idle").len() == 12);
        wait_panes_calm(&mut c, &pane);
        let i = info(&mut c);
        assert_eq!((lane_cards(&i, "Idle").len(), i["cursor"].clone(), i["board_focus"].clone()), (12, cur("worker", json!(p)), json!(true)), "{i}");
    }
    for p in pane.iter().rev().skip(1) {
        o.send(b"\x1b[Z");
        wait_info(&mut c, "Shift-Tab walks back", |i| i["cursor"] == cur("worker", json!(p)));
    }
    // the item (unlinked) opens its box with Enter; a key closes it
    o.send(b"\x1b[Z");
    wait_info(&mut c, "the item again", |i| i["cursor"] == cur("item", json!("i1")));
    o.send(b" ");
    wait_info(&mut c, "the item box", |i| i["mode"] == json!("item"));
    o.send(b"x");
    wait_info(&mut c, "closed", |i| i["mode"] == json!("normal"));
    // plain letters mean nothing on the board; Esc gives the keyboard back to the master, Tab past the last card too
    o.send(b"hello");
    o.send(b"\x1b");
    wait_info(&mut c, "Esc: the master", |i| i["board_focus"] == json!(false) && i["focus"] == json!(1));
    std::thread::sleep(Duration::from_millis(300));
    for n in &all {
        assert!(raw_of(&o, n).is_empty(), "{n} was typed into: {:?}", String::from_utf8_lossy(&raw_of(&o, n)));
    }
}

#[test]
fn ui_dashboard_overflow_scrolls_inside_the_lane() {
    let mut o = Outer::launch("dashflow", 80, 24, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("v", 60);
    let pane = spawn_workers(&mut c, &all);
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    // 80 columns: the board is its own tab, one prefix Tab away
    o.wait("tab bar", |t| t.lines().next().unwrap_or("").contains("▦ board"));
    o.send(PREFIX);
    o.send(b"\t");
    wait_info(&mut c, "60 idle workers on the board", |i| i["board_focus"] == json!(true) && lane_count(i, 3) == Some(60));
    o.send(b"\x1b");
    wait_info(&mut c, "Esc", |i| i["board_focus"] == json!(false));
    for (cols, rows) in [(80, 24), (120, 40)] {
        o.resize(cols, rows);
        // the board is on screen, with the keyboard
        o.send(PREFIX);
        o.send(b"\t");
        let i = wait_info(&mut c, "board", |i| i["board_focus"] == json!(true) && i["cols"] == json!(cols));
        let idle = i["lanes"][3].clone();
        assert!(idle["cards"].as_array().unwrap().len() < 60 && idle["below"].as_u64().unwrap() > 0, "{cols}x{rows}: the lane scrolls: {idle}");
        let t = o.settle();
        assert!(!t.to_lowercase().contains("page"), "no page indicator: {t}");
        assert!(t.contains(&format!("▼ {} more", idle["below"])), "the hidden count is drawn on the border: {t}");
        // every name is reached by the keys, and the cursor never leaves the screen
        o.send(b"\x1b[H");
        wait_info(&mut c, "Home", |i| i["cursor"]["id"] == json!(pane[0]));
        let mut seen = vec![];
        for _ in 1..60 {
            o.send(b"\x1b[B");
        }
        for n in 0..60usize {
            let i = info(&mut c);
            let _ = n;
            let l = &i["lanes"][3];
            let (above, placed, below) = (l["above"].as_u64().unwrap() as usize, l["cards"].as_array().unwrap().len(), l["below"].as_u64().unwrap() as usize);
            assert_eq!(above + placed + below, 60, "the hidden counts are exact: {l}");
            seen.extend(lane_cards(&i, "Idle"));
            break;
        }
        let end = wait_info(&mut c, "End of the lane by Down x59", |i| i["cursor"]["id"] == json!(pane[59]));
        let l = &end["lanes"][3];
        assert!(lane_cards(&end, "Idle").contains(&"v60".to_string()) && l["above"].as_u64().unwrap() > 0 && l["below"] == json!(0), "{l}");
        assert!(!seen.is_empty());
        // the wheel over the lane scrolls that lane by a card
        let r = &end["lanes"][3]["rect"];
        let (x, y) = (r["x"].as_u64().unwrap() as u16 + 3, r["y"].as_u64().unwrap() as u16 + 3);
        let before = end["lanes"][3]["scroll"].as_u64().unwrap();
        o.send(&mouse(64, x, y, true));
        let j = wait_info(&mut c, "the wheel scrolled the lane up", |i| i["lanes"][3]["scroll"].as_u64().unwrap() < before);
        assert_eq!(j["lanes"][2]["scroll"], json!(0), "only the lane under the wheel moved");
        // and every one of the 60 names is reachable: walk up and look at the cursor's card on screen
        for k in (0..59).rev() {
            o.send(b"\x1b[A");
            let i = wait_info(&mut c, "Up", |i| i["cursor"]["id"] == json!(pane[k]));
            let l = &i["lanes"][3];
            let placed = lane_cards(&i, "Idle");
            assert!(placed.contains(&all[k]), "{cols}x{rows}: the cursor's card {} is on screen: {l}", all[k]);
        }
        o.send(b"\x1b");
        wait_info(&mut c, "Esc", |i| i["board_focus"] == json!(false));
    }
}

#[test]
fn ui_dashboard_done_shows_the_last_10() {
    let o = Outer::launch("dashdone", 120, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("d", 15);
    let pane = spawn_workers(&mut c, &all);
    let bad = c.worker("bad", "idle", &[("FAKE_EXIT_CODE", "1")]);
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "16 idle", |i| lane_count(i, 3) == Some(16));
    // end them one after another (the end times differ by far more than the clock's tick)
    let end_one = |c: &mut Ctl, p: u64, name: &str| {
        assert_eq!(c.call(json!({"op": "send", "pane": p, "text": "/exit"}))["ok"], true);
        wait_info(c, &format!("{name} ended"), |i| lane_cards(i, "Done").iter().chain(lane_cards(i, "Needs you").iter()).any(|n| n == name));
        std::thread::sleep(Duration::from_millis(300));
    };
    for (n, p) in pane.iter().enumerate().take(14) {
        end_one(&mut c, *p, &all[n]);
    }
    end_one(&mut c, bad, "bad");
    let i = info(&mut c);
    let want: Vec<String> = (4..14).rev().map(|n| all[n].clone()).collect();
    assert_eq!(lane_cards(&i, "Done"), want, "the 10 that ended last, newest first: {i}");
    assert_eq!((i["done_hidden"].clone(), lane_counts(&i)[4].1), (json!(4), 10), "the header counts what is shown: {i}");
    assert_eq!(lane_cards(&i, "Needs you"), ["bad"], "a crash stays in Needs you: {i}");
    let t = o.settle();
    for n in &all[..4] {
        assert!(!t.contains(&format!("✓ {n}")), "{n} is off the board: {t}");
    }
    assert!(t.contains("✓ d14") && t.contains("✓ d05"), "{t}");
    // the four are still panes of the window (the grid shows every pane, prefix 2-9 and the status bar reach them)
    let list = c.call(json!({"op": "list"})).to_string();
    for n in &all[..4] {
        assert!(list.contains(n.as_str()), "{n} is still a pane: {list}");
    }
    c.call(json!({"op": "layout", "action": "arrange_grid"}));
    wait_info(&mut c, "grid", |i| i["arrange"] == json!("grid"));
    let t = o.settle();
    assert!(t.contains("d01"), "the grid shows the oldest ended worker: {t}");
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    // the 15th pushes the oldest one out
    end_one(&mut c, pane[14], "d15");
    let i = wait_info(&mut c, "d15 in, d05 out", |i| lane_cards(i, "Done").first() == Some(&"d15".to_string()));
    assert_eq!((lane_cards(&i, "Done").len(), lane_cards(&i, "Done").contains(&"d05".to_string()), i["done_hidden"].clone()), (10, false, json!(5)), "{i}");
}

#[test]
fn ui_dashboard_narrow_tab_and_master() {
    // 110 columns: the tab band (100..120). Below 100 the master is hidden (ui_dashboard_small_window_*).
    let mut o = Outer::launch("dashnarrow", 110, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    c.worker("bob", "trust", &[]);
    o.wait("workers up", |t| t.contains("○ ana") || t.contains("! bob") || t.contains("ana"));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    let head = |o: &Outer| o.text().lines().next().unwrap_or("").to_string();
    // the master is the tab in front: its pane, the tab bar names both tabs
    o.wait("tab bar", |t| t.lines().next().unwrap_or("").contains("master") && t.lines().next().unwrap_or("").contains("▦ board"));
    assert!(o.text().contains("Claude Code"), "the master is shown: {}", o.text());
    assert!(!o.text().contains("● Workers"), "and not the board");
    assert!(o.text().lines().last().unwrap().trim_end().ends_with("[ dash ]"), "the chip is the way back to the grid: {}", o.text());
    // prefix Tab: the board takes the window; prefix 1: the master again
    o.send(PREFIX);
    o.send(b"\t");
    o.wait("the board", |t| t.contains("● Workers") && !t.contains("Claude Code"));
    assert!(head(&o).contains("board"), "{}", head(&o));
    o.send(PREFIX);
    o.send(b"1");
    o.wait("the master", |t| t.contains("Claude Code") && !t.contains("● Workers"));
    o.send(PREFIX);
    o.send(b"\t");
    o.wait("the board again", |t| t.contains("● Workers"));
    // a click on the tabs does the same
    let tabs = head(&o);
    let at = |w: &str| tabs.chars().take_while(|_| true).collect::<Vec<_>>().windows(w.chars().count()).position(|s| s.iter().collect::<String>() == w).unwrap() as u64;
    click(&mut o, at("master") + 1, 0);
    o.wait("the master by click", |t| t.contains("Claude Code") && !t.contains("● Workers"));
    click(&mut o, at("▦ board") + 3, 0);
    o.wait("the board by click", |t| t.contains("● Workers"));
}

/// Decision i12: below 100 columns the board has the whole window and the master pane is hidden; the status bar still has the master, and the
/// window's own keys bring it up full width and back.
#[test]
fn ui_dashboard_small_window_hides_the_master_and_its_keys_bring_it_up_and_back() {
    // Pass: at 80x24 the board is 80 wide, the hint is on the first row, there is no master pane; prefix 1 shows the master full width, prefix Tab the board
    let mut o = Outer::launch("dashsmall", 80, 24, &[]);
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    c.worker("bob", "trust", &[]);
    o.wait("workers up", |t| t.contains("ana") && t.contains("bob"));
    // (the project folder gets its notes folder when the master opens, so the trust dialog raises the needs-you banner for a few seconds;
    // the bar checked below is the one at rest)
    o.wait("the trust banner", |t| t.contains("bob needs you (trust)"));
    o.wait("the trust banner ends", |t| bar(t).contains("prefix: "));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    let i = wait_info(&mut c, "the board, master hidden", |i| i["master_hidden"] == json!(true));
    o.wait("the board with its hint", |t| t.contains("● Workers") && t.contains("master hidden: prefix 1"));
    let t = o.settle(); // (not a frame half way: the master's rows are still on a screen the board has not repainted)
    assert!(!t.contains("Claude Code"), "the master pane is not drawn: {t}");
    assert_eq!((i["board"]["x"].clone(), i["board"]["w"].clone(), i["board_focus"].clone(), i["tabbed"].clone()), (json!(0), json!(80), json!(true), json!(false)), "{i}");
    assert!(t.lines().next().unwrap().contains("master hidden: prefix 1"), "the hint is the first row, not a banner over the board: {t}");
    assert!(bar(&t).contains("master") && t.lines().last().unwrap().trim_end().ends_with("[ dash ]"), "the bar keeps the master and the chip: {t}");
    // prefix 1: the master, full width (like a zoom of it); the board is hidden then, the hint is gone
    o.send(PREFIX);
    o.send(b"1");
    o.wait("the master", |t| t.contains("Claude Code") && !t.contains("● Workers"));
    let t = o.settle();
    let i = wait_info(&mut c, "the master in front", |i| i["master_hidden"] == json!(false) && i["board_focus"] == json!(false));
    assert_eq!((i["panes"][0]["content"]["w"].clone(), i["focus"].clone()), (json!(80), i["panes"][0]["pane"].clone()), "{i}");
    assert!(!t.contains("master hidden"), "{t}");
    // prefix Tab: the board again, master hidden again
    o.send(PREFIX);
    o.send(b"\t");
    o.wait("the board again", |t| t.contains("● Workers") && t.contains("master hidden: prefix 1") && !t.contains("Claude Code"));
    wait_info(&mut c, "hidden again", |i| i["master_hidden"] == json!(true) && i["board_focus"] == json!(true));
    // a click on the master in the status bar brings it up too
    let (x, y) = on_bar(&o, "master");
    click(&mut o, x + 1, y);
    o.wait("the master by click", |t| t.contains("Claude Code") && !t.contains("● Workers"));
}

/// The master that needs the user (a trust dialog) stays visible while it is hidden: its entry of the menu has its dot and the dialog name.
#[test]
fn ui_dashboard_small_window_status_bar_chip_shows_the_masters_state() {
    // Pass: at 80x24 the master pane is hidden and the last row says "!master(trust)"; the dialog itself is not drawn
    let mut o = Outer::launch("dashsmallchip", 80, 24, &[("FAKE_MODE", "trust")]);
    o.wait("the master's trust dialog", |t| t.contains("!master(trust)"));
    let mut c = o.ctl();
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "the board, master hidden", |i| i["master_hidden"] == json!(true));
    o.wait("the board", |t| t.contains("● Workers") && t.contains("master hidden: prefix 1"));
    // (the hint on the first row and the lanes arrive before the rest of the frame: a half-drawn screen still has the dialog's rows in it)
    let t = o.settle();
    assert!(bar(&t).contains("!master(trust)"), "the bar shows the master needs the user: {t}");
    assert!(!t.to_lowercase().contains("trust the files") && !t.contains("Claude Code"), "the dialog is behind the hidden pane: {t}");
}

/// Crossing 100 columns switches live: the master is hidden (and the board gets the keyboard) when the window gets narrower than 100, the split
/// or the tabs are back at 100.
#[test]
fn ui_dashboard_resize_across_100_columns_switches_live_and_keeps_the_focus_sensible() {
    let mut o = Outer::launch("dashcross", 120, 30, &[]);
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait("worker up", |t| t.contains("ana"));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    // 120: the split, the master has the keyboard
    let i = wait_info(&mut c, "the split", |i| i["arrange"] == json!("dashboard") && i["board"]["w"] == json!(79));
    assert_eq!((i["master_hidden"].clone(), i["board_focus"].clone(), i["panes"][0]["content"]["w"].clone()), (json!(false), json!(false), json!(40)), "{i}");
    // 99: the master pane was focused and is hidden now: the board has the keyboard
    o.resize(99, 30);
    let i = wait_info(&mut c, "99 columns", |i| i["cols"] == json!(99) && i["master_hidden"] == json!(true));
    assert_eq!((i["board"]["w"].clone(), i["board_focus"].clone(), i["panes"].as_array().unwrap().len()), (json!(99), json!(true), 0), "{i}");
    o.wait("the board with the hint", |t| t.contains("● Workers") && t.contains("master hidden: prefix 1") && !t.contains("Claude Code"));
    // 100: tabs again (the board is in front: the focus stays on it), no hint
    o.resize(100, 30);
    let i = wait_info(&mut c, "100 columns", |i| i["cols"] == json!(100) && i["master_hidden"] == json!(false));
    assert_eq!((i["tabbed"].clone(), i["board_focus"].clone()), (json!(true), json!(true)), "{i}");
    // (a frame read right after the resize can be empty: no first line yet is "not yet", not a failure)
    o.wait("the tab bar", |t| t.lines().next().is_some_and(|l| l.contains("▦ board")) && !t.contains("master hidden"));
    // 120 and back to 90: the board keeps the keyboard in the split, and is the view at 90
    o.resize(120, 30);
    wait_info(&mut c, "the split again", |i| i["cols"] == json!(120) && i["board"]["w"] == json!(79) && i["board_focus"] == json!(true));
    o.resize(90, 30);
    wait_info(&mut c, "90 columns", |i| i["cols"] == json!(90) && i["master_hidden"] == json!(true) && i["board_focus"] == json!(true));
    // the master brought up by its key stays up while the window stays below 100 ...
    o.send(PREFIX);
    o.send(b"1");
    wait_info(&mut c, "the master up", |i| i["master_hidden"] == json!(false) && i["board_focus"] == json!(false) && i["tabbed"] == json!(true));
    o.resize(95, 30);
    let i = wait_info(&mut c, "95 columns", |i| i["cols"] == json!(95));
    assert_eq!((i["master_hidden"].clone(), i["board_focus"].clone()), (json!(false), json!(false)), "{i}");
    // ... and crossing 100 and back hides it again, the board focused
    o.resize(110, 30);
    wait_info(&mut c, "110 columns", |i| i["cols"] == json!(110));
    o.resize(95, 30);
    wait_info(&mut c, "95 columns again", |i| i["cols"] == json!(95) && i["master_hidden"] == json!(true) && i["board_focus"] == json!(true));
}

#[test]
fn ui_dashboard_draws_and_takes_keys_in_every_terminal() {
    // Pass: the same board, Enter, the arrows and Shift-Tab (a legacy CSI Z, never kitty) work whether the terminal answers the probes or not
    for (tag, kind) in [("dt-silent", Term::Silent), ("dt-legacy", Term::Legacy), ("dt-kitty", Term::Kitty)] {
        let mut o = Outer::launch_term(tag, 120, 30, &[], true, kind);
        o.wait_for("○ master");
        let mut c = o.ctl();
        let pane = spawn_workers(&mut c, &names("t", 3));
        c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
        wait_info(&mut c, "3 idle", |i| lane_count(i, 3) == Some(3));
        o.wait("the board", |t| t.contains("● Workers") && t.contains("○ t01"));
        o.send(PREFIX);
        o.send(b"\t");
        wait_info(&mut c, tag, |i| i["cursor"] == json!({"kind": "worker", "id": pane[0]}));
        o.send(b"\x1b[B");
        wait_info(&mut c, tag, |i| i["cursor"]["id"] == json!(pane[1]));
        o.send(b"\x1b[Z");
        wait_info(&mut c, tag, |i| i["cursor"]["id"] == json!(pane[0]));
        o.send(b"\x1b[C");
        o.send(b"\x1b[D");
        o.send(b"\r");
        wait_info(&mut c, tag, |i| i["popup"]["pane"] == json!(pane[0]));
        o.send(PREFIX);
        o.send(b"z");
        let i = wait_info(&mut c, tag, |i| i["zoom"] == json!(true));
        assert_eq!(i["focus"], json!(pane[0]), "{tag}: {i}");
        o.send(PREFIX);
        o.send(b"z");
        wait_info(&mut c, tag, |i| i["zoom"] == json!(false));
    }
}

#[test]
fn ui_dashboard_snapshots_80x24_120x40_200x50() {
    // The same scene at three sizes: 1 master, a busy worker, an idle one, a trust dialog, a crash, one that ended well, and three open items
    // (one overdue). Ages are masked (they count up), the folder of the window is a placeholder.
    let mut o = restorable("dashsnap", 120, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "dash snap"}));
    let (cols, rows) = one_row_taller(&o, &mut c);
    let busy = c.worker("api", "idle", &[("FAKE_WORK_S", "600"), ("FAKE_BUSY_FOOTER", "1")]);
    c.worker("dlg", "trust", &[]);
    let fin = c.worker("fin", "idle", &[]);
    let bad = c.worker("bad", "idle", &[("FAKE_EXIT_CODE", "1")]);
    c.worker("ana", "idle", &[]);
    o.wait("panes up", |t| t.contains("! dlg") && t.contains("○ ana") && t.contains("○ fin") && t.contains("○ bad"));
    for (p, text) in [(busy, "work"), (fin, "/exit"), (bad, "/exit")] {
        assert_eq!(c.call(json!({"op": "send", "pane": p, "text": text}))["ok"], true);
    }
    tool_call(&mut c, "items", json!({"action": "add", "text": "ask: ship 0.3 notes", "due": "2099-01-01"}));
    tool_call(&mut c, "items", json!({"action": "add", "text": "wait: CI fix on main", "due": "2099-12-19"}));
    tool_call(&mut c, "items", json!({"action": "add", "text": "ask: reply to North", "due": "2020-01-01"}));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "the board", |i| i["arrange"] == json!("dashboard"));
    o.resize(cols, rows);
    wait_info(&mut c, "the scene", |i| {
        lane_counts(i) == [("Open items", 3), ("Working", 1), ("Needs you", 2), ("Idle", 1), ("Done", 1)].map(|(n, c)| (n.to_string(), c))
    });
    // the master has answered the window's events and the worker is at work: the scene is still
    o.wait("the scene is still", |t| t.contains("○ master  idle") && t.contains("● api") && t.contains("answered"));
    wait_worker_busy(&mut c, busy);
    // 80x24 and 99x30: the master is hidden and the board has the window (the window puts the keyboard on the board when it gets there);
    // 100x30: the tab band, as before (the board is its own tab: one prefix Tab brings it); 120x40 and 200x50: the split, as before
    for (cols, rows) in [(120, 40), (80, 24), (99, 30), (100, 30), (200, 50)] {
        o.resize(cols, rows);
        wait_info(&mut c, "resized", |i| i["cols"] == json!(cols) && i["rows"] == json!(rows));
        if cols < 120 && !o.text().contains("● Workers") {
            o.send(PREFIX);
            o.send(b"\t");
            o.wait("the board", |t| t.contains("● Workers") && !t.contains("Claude Code"));
        }
        insta::assert_snapshot!(format!("dashboard_{cols}x{rows}"), calm_dash(&o));
        if cols == 100 {
            o.send(PREFIX);
            o.send(b"1");
            o.wait("the master again", |t| t.contains("Claude Code") && !t.contains("● Workers"));
        }
    }
}

/// Make the window one row taller and give its size before. The dashboard scene's workers start in the grid, where their panes must be tall enough
/// for the fake's trust dialog; the menu of the status bar takes two rows at 120 columns, so the window keeps the extra row until the board has them.
fn one_row_taller(o: &Outer, c: &mut Ctl) -> (u16, u16) {
    let (rows, cols) = {
        let t = o.term.lock().unwrap();
        (t.screen().size().0.get(), t.screen().size().1.get())
    };
    o.resize(cols, rows + 1);
    wait_info(c, "one row taller", |i| i["rows"] == json!(rows + 1));
    (cols, rows)
}

/// The scene of the dashboard snapshots: 1 master, a busy worker, an idle one, a trust dialog, a crash, one that ended well and three open items
/// (one overdue), every lane filled. Waits until the board and the master are still.
fn dash_scene(o: &Outer, c: &mut Ctl) {
    o.wait_for("○ master");
    wait_master_sid(c);
    tool_call(c, "master_start", json!({"title": "dash snap"}));
    let (cols, rows) = one_row_taller(o, c);
    let busy = c.worker("api", "idle", &[("FAKE_WORK_S", "600"), ("FAKE_BUSY_FOOTER", "1")]);
    c.worker("dlg", "trust", &[]);
    let fin = c.worker("fin", "idle", &[]);
    let bad = c.worker("bad", "idle", &[("FAKE_EXIT_CODE", "1")]);
    c.worker("ana", "idle", &[]);
    o.wait("panes up", |t| t.contains("! dlg") && t.contains("○ ana") && t.contains("○ fin") && t.contains("○ bad"));
    for (p, text) in [(busy, "work"), (fin, "/exit"), (bad, "/exit")] {
        assert_eq!(c.call(json!({"op": "send", "pane": p, "text": text}))["ok"], true);
    }
    tool_call(c, "items", json!({"action": "add", "text": "ask: ship 0.3 notes", "due": "2099-01-01"}));
    tool_call(c, "items", json!({"action": "add", "text": "wait: CI fix on main", "due": "2099-12-19"}));
    tool_call(c, "items", json!({"action": "add", "text": "ask: reply to North", "due": "2020-01-01"}));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(c, "the board", |i| i["arrange"] == json!("dashboard"));
    o.resize(cols, rows);
    wait_info(c, "the scene", |i| {
        lane_counts(i) == [("Open items", 3), ("Working", 1), ("Needs you", 2), ("Idle", 1), ("Done", 1)].map(|(n, c)| (n.to_string(), c))
    });
    o.wait("the scene is still", |t| t.contains("○ master  idle") && t.contains("● api") && t.contains("answered"));
}

/// What the cells of the screen are painted with, one line per run of cells that share a style other than the default:
/// `row  col-col  style  "text"`. A colour is the index of the 16 colours of the user's theme; `rgb(r,g,b)` and `idxN` (above 15) are what a 16-colour
/// profile must never emit. Blank cells count only when they carry a background, and runs one blank apart with the same style are one run. Runs that are
/// only a card's border or blank are left out (the text snapshot has them).
fn style_runs(o: &Outer) -> String {
    let t = o.term.lock().unwrap();
    let s = t.screen();
    let (rows, cols) = (s.size().0.get(), s.size().1.get());
    let color = |c: vt100::Color| match c {
        vt100::Color::Default => None,
        vt100::Color::Idx(n) if n < 16 => Some(n.to_string()),
        vt100::Color::Idx(n) => Some(format!("idx{n}")),
        vt100::Color::Rgb(r, g, b) => Some(format!("rgb({r},{g},{b})")),
    };
    let mut runs: Vec<(u16, u16, u16, String, String)> = Vec::new(); // row, first col, last col, style, text
    for row in 0..rows {
        for col in 0..cols {
            let cell = s.cell(row, col).unwrap();
            if cell.is_wide_continuation() {
                continue;
            }
            let blank = cell.contents().trim().is_empty();
            let mut style = Vec::new();
            if !blank {
                style.extend(color(cell.fgcolor()).map(|f| format!("fg={f}")));
            }
            style.extend(color(cell.bgcolor()).map(|b| format!("bg={b}")));
            for (on, name) in [(cell.bold(), "bold"), (cell.dim(), "dim"), (cell.italic(), "italic"), (cell.underline(), "underline"), (cell.inverse(), "inverse")] {
                if on && (!blank || name == "inverse") {
                    style.push(name.to_string());
                }
            }
            if style.is_empty() {
                continue;
            }
            let (style, text) = (style.join(" "), if blank { " ".to_string() } else { cell.contents().to_string() });
            match runs.last_mut() {
                Some((r, _, c1, st, tx)) if *r == row && *st == style && *c1 + 1 == col => {
                    *c1 = col;
                    tx.push_str(&text);
                }
                _ => runs.push((row, col, col, style, text)),
            }
        }
    }
    // runs one blank apart, same style: one run
    let mut merged: Vec<(u16, u16, u16, String, String)> = Vec::new();
    for r in runs {
        match merged.last_mut() {
            Some(m) if m.0 == r.0 && m.3 == r.3 && m.2 + 2 == r.1 && !m.4.trim().is_empty() && !r.4.trim().is_empty() => {
                m.2 = r.2;
                m.4 = format!("{} {}", m.4, r.4);
            }
            _ => merged.push(r),
        }
    }
    merged
        .into_iter()
        .filter(|(_, _, _, _, tx)| !tx.trim().is_empty() && !tx.chars().all(|c| "│╭╮╰╯─┃┏┓┗┛━ ".contains(c)))
        .map(|(row, c0, c1, style, tx)| {
            let shown: String = tx.chars().map(|c| if SPINNER.contains(&c) { '●' } else { c }).collect(); // the spinner frame moves
            format!("{row:>2} {c0:>3}-{c1:<3} {style:<24} {:?}", norm(shown.trim_end()))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn ui_dashboard_snapshot_60x20_narrow() {
    // Pass: in a 60x20 window the workers have the whole width, their sections in order, and the side columns are counts at the bottom that a click
    // brings up; the same scene as the 80x24 snapshot, so the two read side by side.
    let mut o = restorable("dashnarrow", 120, 40, &[]); // the scene is built in a window wide enough for every pane, then the window shrinks
    let mut c = o.ctl();
    dash_scene(&o, &mut c);
    o.resize(60, 20);
    wait_info(&mut c, "resized", |i| i["cols"] == json!(60) && i["rows"] == json!(20));
    o.send(PREFIX);
    o.send(b"\t");
    o.wait("the board", |t| t.contains("● Workers") && !t.contains("Claude Code"));
    o.wait("the status bar, not a notice", |t| !bar(t).is_empty() && t.contains("! dlg"));
    o.settle();
    let t = snap_dash(&o);
    let at = |h: &str| t.lines().position(|l| l.contains(h)).unwrap_or_else(|| panic!("{h:?} not on screen:\n{t}"));
    let heads = ["● Workers", "NEEDS YOU · 2", "WORKING · 1", "● Open items 3"].map(at);
    assert!(heads.windows(2).all(|w| w[0] < w[1]), "the sections in order, the counts under them: {heads:?}\n{t}");
    assert!(t.lines().all(|l| l.chars().count() <= 60), "{t}");
    insta::assert_snapshot!("dashboard_60x20_narrow", t);
}

#[test]
fn ui_dashboard_snapshot_16color() {
    // Pass: on a 16-colour terminal (MASTER_AGENT_PROFILE=16color) the board draws only the 16 theme colours, each state keeps a colour of its own
    // and the card under the cursor is still told apart from the others. The snapshot has the text and, under it, the style of every run of cells.
    let mut o = restorable("dash16", 120, 40, &[("MASTER_AGENT_PROFILE", "16color"), ("MASTER_AGENT_REDUCE_MOTION", "1")]); // (a still dot: the dialog's blink and the busy spinner would change the styles under the snapshot)
    let mut c = o.ctl();
    dash_scene(&o, &mut c);
    o.resize(110, 30); // wide enough for the whole status bar, still under 120 so the board is its own tab
    wait_info(&mut c, "resized", |i| i["cols"] == json!(110) && i["rows"] == json!(30));
    o.send(PREFIX);
    o.send(b"\t"); // the board is its own tab here
    o.wait("the board", |t| t.contains("● Workers") && !t.contains("Claude Code"));
    wait_info(&mut c, "the keyboard on the board", |i| i["board_focus"] == json!(true));
    o.wait("the status bar, not a notice", |t| !bar(t).is_empty() && t.contains("✗ bad"));
    o.send(b"\x1b[C"); // → : the cursor leaves the open items for the card of the busy worker
    wait_info(&mut c, "the cursor on a worker card", |i| i["cursor"]["kind"] == json!("worker"));
    o.settle();
    let styles = style_runs(&o);
    assert!(!styles.contains("rgb(") && !styles.contains("idx"), "only the 16 theme colours:\n{styles}");
    let raw = String::from_utf8_lossy(&o.raw.lock().unwrap()).to_string();
    assert!(!raw.contains("38;2;") && !raw.contains("48;2;"), "no RGB reached the terminal");
    let line = |needle: &str| styles.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("no style line with {needle:?}:\n{styles}")).to_string();
    // each section keeps its hue (red, yellow, green), and a crash its red
    for (head, fg) in [("\"NEEDS YOU · 2\"", 1), ("\"WORKING · 1\"", 3), ("\"IDLE · 1\"", 2)] {
        assert!(line(head).contains(&format!("fg={fg} ")), "{head} in fg={fg}:\n{styles}");
    }
    assert!(line("\"✗").contains("fg=1"), "a crash is red");
    // the card under the cursor has a border at its left edge, and no other worker card has one
    let i = info(&mut c);
    let screen: Vec<Vec<char>> = o.text().lines().map(|l| l.chars().collect()).collect();
    for card in i["lanes"].as_array().unwrap().iter().skip(1).take(3).flat_map(|l| l["cards"].as_array().unwrap()) {
        let at = |k: &str| card["rect"][k].as_u64().unwrap() as usize;
        let edge = screen[at("y")].get(at("x")).copied().unwrap_or(' ');
        // (a card that asks has a border of its own, light: the cursor's is the heavy one)
        assert_eq!(edge == '┏', card["id"] == i["cursor"]["id"], "{card}: {edge:?}\n{}", o.text());
    }
    insta::assert_snapshot!("dashboard_16color", format!("{}\n--- styles (row col-col style text) ---\n{}", snap_dash(&o), dir_placeholder(&o, mask_age_runs(&styles))));
}

// ---- the card popup: a click on a session card opens a small pane over the board; [ full ] in it is the fullscreen -----------------------------

/// The middle of a rect of the layout info ({x, y, w, h}).
fn mid(r: &Value) -> (u64, u64) {
    (r["x"].as_u64().unwrap() + r["w"].as_u64().unwrap() / 2, r["y"].as_u64().unwrap() + r["h"].as_u64().unwrap() / 2)
}

/// (rows, cols) of a rect of the layout info.
fn rows_cols(r: &Value) -> (u64, u64) {
    (r["h"].as_u64().unwrap(), r["w"].as_u64().unwrap())
}

/// The pane id of the worker card called name.
fn card_pane(i: &Value, name: &str) -> u64 {
    for l in i["lanes"].as_array().unwrap() {
        for c in l["cards"].as_array().unwrap() {
            if c["name"] == json!(name) {
                return c["id"].as_u64().unwrap();
            }
        }
    }
    panic!("no worker card {name}: {i}")
}

/// Wait until the pty of a pane has this (rows, cols): the layout debounces its resizes.
fn wait_pty(c: &mut Ctl, pane: u64, want: (u64, u64)) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let got = pane_size(c, pane);
        if got == want {
            return;
        }
        assert!(Instant::now() < end, "pane {pane}: pty is {got:?}, wanted {want:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Click the card of a worker and wait for its popup, with the pty at the size of the popup's content.
fn open_popup(o: &mut Outer, c: &mut Ctl, name: &str) -> Value {
    let i = info(c);
    let (x, y) = card_rect(&i, name);
    let pane = card_pane(&i, name);
    click(o, x, y);
    let i = wait_info(c, &format!("the popup of {name}"), |i| i["popup"]["pane"] == json!(pane));
    wait_pty(c, pane, rows_cols(&i["popup"]["inner"]));
    // (the layout info is written when the window lays out, before the frame is drawn: under load the screen can still be the board for a while)
    let end = Instant::now() + Duration::from_secs(20);
    while !screen_in(o, &i["popup"]["rect"]).lines().next().is_some_and(|top| top.contains(name) && top.contains("[ x ]")) {
        assert!(Instant::now() < end, "the popup of {name} is in the layout but never on the screen:\n{}", o.text());
        std::thread::sleep(Duration::from_millis(50));
    }
    i
}

/// The cells of the outer screen inside a rect of the layout info, one string per row.
fn screen_in(o: &Outer, r: &Value) -> String {
    let (x, y, w, h) = (r["x"].as_u64().unwrap() as usize, r["y"].as_u64().unwrap() as usize, r["w"].as_u64().unwrap() as usize, r["h"].as_u64().unwrap() as usize);
    o.text().lines().skip(y).take(h).map(|l| l.chars().skip(x).take(w).collect::<String>()).collect::<Vec<_>>().join("\n")
}

/// 120x40, the dashboard, three idle workers (ana, bob, cy) that log their SIGWINCHes.
fn peek_scene(name: &str) -> (Outer, Ctl, Vec<u64>) {
    let o = Outer::launch(name, 120, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all: Vec<String> = ["ana", "bob", "cy"].iter().map(|s| s.to_string()).collect();
    let pane: Vec<u64> = all.iter().map(|n| c.worker(n, "idle", &[("FAKE_WINCH", &o.dir.join(format!("{n}.winch")).display().to_string())])).collect();
    wait_idle(&o, &all);
    sizes_match(&mut c);
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "dashboard", |i| i["arrange"] == json!("dashboard") && lane_cards(i, "Idle").len() == 3);
    std::thread::sleep(Duration::from_millis(400));
    (o, c, pane)
}

/// snap_dash with the popup's title row made stable: the age in it ("9s", "10s") is masked by `norm` to the same text but the frame has one dash
/// fewer once it is a digit wider; the spaces and dashes after the age become one space and dashes up to the same column.
fn snap_popup(o: &Outer) -> String {
    snap_dash(o)
        .lines()
        .map(|l| {
            let c: Vec<char> = l.chars().collect();
            let Some(top) = l.find("╭─ ").map(|b| l[..b].chars().count()) else { return l.to_string() };
            let Some(n) = (top..c.len().saturating_sub(2)).find(|&i| c[i] == 'N' && matches!(c[i + 1], 's' | 'm' | 'h')) else { return l.to_string() };
            let span = c[n + 2..].iter().take_while(|ch| **ch == ' ' || **ch == '─').count();
            let keep = usize::from(c[n + 1 + span] == ' '); // the space before "[ full ]" is the frame's, not the age's
            let mut out: String = c[..n + 2].iter().collect();
            out.push(' ');
            out.extend(std::iter::repeat('─').take((span - keep).saturating_sub(1)));
            out.extend(c[n + 2 + span - keep..].iter());
            out
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn ui_popup_click_on_a_card_opens_a_small_pane_in_every_lane() {
    // Pass: a click on a card of each lane (working, needs you x2, idle, done) opens a popup over the board on that session's pane: its name, [ full ]
    // and [ x ] in the top edge, the pty resized to the popup's content; the window is not fullscreen. Dismissing puts the pty size back.
    let mut o = restorable("popuplanes", 120, 40, &[]);
    let mut c = o.ctl();
    dash_scene(&o, &mut c);
    for (lane, name) in [("Working", "api"), ("Needs you", "dlg"), ("Needs you", "bad"), ("Idle", "ana"), ("Done", "fin")] {
        let before = info(&mut c);
        assert!(lane_cards(&before, lane).contains(&name.to_string()), "{name} is a card of {lane}: {before}");
        let pane = card_pane(&before, name);
        let was = pane_size(&mut c, pane);
        let i = open_popup(&mut o, &mut c, name);
        assert_eq!((i["zoom"].clone(), i["focus"].clone()), (json!(false), json!(pane)), "{lane}/{name}: {i}");
        let frame = screen_in(&o, &i["popup"]["rect"]);
        let top = frame.lines().next().unwrap();
        assert!(top.contains(name) && top.contains("[ full ]") && top.contains("[ x ]"), "{lane}/{name}: the frame says whose pane it is and has both buttons:\n{frame}");
        assert_eq!(ids(&i["panes"], "pane")[0], pane, "{lane}/{name}: the popup is a pane of the layout, the first: {i}");
        sizes_match(&mut c);
        o.send(PREFIX);
        o.send(b"x");
        wait_info(&mut c, "prefix x closes it", |i| i["popup"].is_null());
        wait_pty(&mut c, pane, was);
    }
}

#[test]
fn ui_popup_is_70_percent_of_the_body_and_the_pty_has_its_content_while_it_is_open() {
    // Pass: on a big window the popup is 70% of the body (the status bar is not in it), centred, not capped at 102 x 38; the pty of the pane is the
    // box's content (the frame minus its border) while it is open and has the size it had before once it is closed. 200x50 (body 200x49): 140x34;
    // 120x40 (body 120x38): 84x27 (26.6, rounded).
    let mut o = restorable("popup70", 120, 40, &[]);
    let mut c = o.ctl();
    dash_scene(&o, &mut c);
    for (cols, rows, (w, h)) in [(200u64, 50u64, (140u64, 34u64)), (120, 40, (84, 27))] {
        o.resize(cols as u16, rows as u16);
        wait_info(&mut c, "resized", |i| i["cols"] == json!(cols) && i["rows"] == json!(rows));
        o.settle();
        sizes_match(&mut c);
        let pane = card_pane(&info(&mut c), "ana");
        let was = pane_size(&mut c, pane);
        let i = open_popup(&mut o, &mut c, "ana");
        let r = i["popup"]["rect"].clone();
        let g = |k: &str| r[k].as_u64().unwrap();
        assert_eq!((g("w"), g("h")), (w, h), "{cols}x{rows}: 70% of the body: {r}");
        let bar_rows = if cols >= 160 { 1 } else { 2 }; // (the menu of the status bar wraps at 120)
        assert_eq!((g("x"), g("y")), ((cols - w) / 2, (rows - bar_rows - h) / 2), "{cols}x{rows}: centred in the body: {r}");
        assert_eq!(rows_cols(&i["popup"]["inner"]), (h - 2, w - 2), "{cols}x{rows}: the content is the frame minus its border: {i}");
        assert_eq!(pane_size(&mut c, pane), (h - 2, w - 2), "{cols}x{rows}: the pty has the content's size while the popup is open");
        o.send(PREFIX);
        o.send(b"x");
        wait_info(&mut c, "closed", |i| i["popup"].is_null());
        wait_pty(&mut c, pane, was);
    }
}

#[test]
fn ui_popup_click_full_screen_zooms_the_pane_as_the_click_did_before() {
    // Pass: [ full ] in the popup is the fullscreen the card click used to give (focus, cursor, [ back ], the board on return), for a live pane and for
    // one that has ended (Done lane); the pty is the fullscreen size (not the popup's).
    let mut o = restorable("popupfull", 120, 40, &[]);
    let mut c = o.ctl();
    dash_scene(&o, &mut c);
    for name in ["ana", "fin"] {
        let i = open_popup(&mut o, &mut c, name);
        let pane = card_pane(&info(&mut c), name);
        let (x, y) = mid(&i["popup"]["full"]);
        click(&mut o, x, y);
        let i = wait_info(&mut c, "fullscreen", |i| i["zoom"] == json!(true));
        assert_eq!((i["focus"].clone(), i["cursor"].clone(), i["popup"].clone()), (json!(pane), json!({"kind": "worker", "id": pane}), json!(null)), "{name}: {i}");
        assert_eq!(ids(&i["panes"], "pane"), vec![pane], "{name}: that pane alone: {i}");
        wait_pty(&mut c, pane, rows_cols(&i["panes"][0]["content"]));
        let t = o.wait_for("[ back ]");
        assert!(!t.contains("[ x ]"), "{name}: the popup is gone:\n{t}");
        // the rest of the click (its release) goes nowhere: still fullscreen after a moment
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(info(&mut c)["zoom"], json!(true), "{name}");
        let b = i["panes"][0]["button"].clone();
        click(&mut o, b["x"].as_u64().unwrap() + 2, b["y"].as_u64().unwrap());
        let i = wait_info(&mut c, "back to the board", |i| i["zoom"] == json!(false));
        assert_eq!((i["arrange"].clone(), i["cursor"].clone(), i["popup"].clone()), (json!("dashboard"), json!({"kind": "worker", "id": pane}), json!(null)), "{name}: {i}");
    }
}

#[test]
fn ui_popup_click_dismiss_button_closes_it_and_restores_the_size() {
    // Pass: [ x ] closes the popup; the pty has the size it had before it opened (one SIGWINCH on open, one on close); the board is as before.
    let (mut o, mut c, pane) = peek_scene("popupx");
    let was = pane_size(&mut c, pane[1]);
    let winch = |o: &Outer| std::fs::read_to_string(o.dir.join("bob.winch")).unwrap_or_default().lines().map(String::from).collect::<Vec<_>>();
    let base = winch(&o).len();
    let others: Vec<usize> = ["ana", "cy"].iter().map(|n| winches(&o, n)).collect();
    let i = open_popup(&mut o, &mut c, "bob");
    let inner = rows_cols(&i["popup"]["inner"]);
    assert_ne!(inner, was, "the popup is not the size the pane had: {i}");
    std::thread::sleep(Duration::from_millis(300));
    let w = winch(&o);
    assert_eq!((w.len() - base, w.last().cloned()), (1, Some(format!("{} {}", inner.0, inner.1))), "one resize, to the popup's content: {w:?}");
    let (x, y) = mid(&i["popup"]["close"]);
    click(&mut o, x, y);
    let i = wait_info(&mut c, "closed", |i| i["popup"].is_null());
    assert_eq!((i["zoom"].clone(), i["cursor"].clone(), i["board_focus"].clone()), (json!(false), json!({"kind": "worker", "id": pane[1]}), json!(true)), "{i}");
    wait_pty(&mut c, pane[1], was);
    std::thread::sleep(Duration::from_millis(300));
    let w = winch(&o);
    assert_eq!((w.len() - base, w.last().cloned()), (2, Some(format!("{} {}", was.0, was.1))), "the second resize puts the size back: {w:?}");
    // (the board is drawn after the layout says the popup is gone: wait for the screen, then say what it must be)
    o.wait("the board is back, no popup", |t| !t.contains("[ x ]") && !t.contains("─ bob") && t.contains("● Workers"));
    // the other two panes were never resized
    assert_eq!(["ana", "cy"].iter().map(|n| winches(&o, n)).collect::<Vec<_>>(), others, "ana and cy were not touched");
}

#[test]
fn ui_popup_click_outside_closes_it_and_a_click_inside_does_not() {
    // Pass: a click anywhere outside the box (the master's pane, the status bar) closes it and goes no further (no fullscreen, no other card opened,
    // the master does not take the focus); clicks inside the box (on cells that lie over other cards) change nothing.
    let (mut o, mut c, pane) = peek_scene("popupout");
    let i = open_popup(&mut o, &mut c, "bob");
    let inside = mid(&i["popup"]["inner"]);
    click(&mut o, inside.0, inside.1);
    let frame = i["popup"]["rect"].clone();
    click(&mut o, frame["x"].as_u64().unwrap() + 3, frame["y"].as_u64().unwrap() + 2); // its first columns: over the master's pane and the board's cards
    std::thread::sleep(Duration::from_millis(400));
    let j = info(&mut c);
    assert_eq!((j["popup"]["pane"].clone(), j["zoom"].clone(), j["focus"].clone()), (json!(pane[1]), json!(false), json!(pane[1])), "clicks inside leave it open: {j}");
    // outside: left of the box, in the master's pane
    let (fx, fy) = (frame["x"].as_u64().unwrap(), frame["y"].as_u64().unwrap());
    assert!(fx > 2, "the box leaves the master's first columns free: {frame}");
    click(&mut o, 1, fy + 3);
    let j = wait_info(&mut c, "outside closes it", |i| i["popup"].is_null());
    assert_eq!((j["zoom"].clone(), j["cursor"].clone(), j["focus"].clone(), j["board_focus"].clone()), (json!(false), json!({"kind": "worker", "id": pane[1]}), json!(pane[1]), json!(true)), "{j}");
    // above the box (the window's first row), and the status bar
    for (tag, y) in [("above", 0), ("the status bar", 39)] {
        let i = open_popup(&mut o, &mut c, "cy");
        assert!(i["popup"]["rect"]["y"].as_u64().unwrap() >= 1, "{i}");
        click(&mut o, fx + 1, y);
        let j = wait_info(&mut c, tag, |i| i["popup"].is_null());
        assert_eq!((j["zoom"].clone(), j["cursor"].clone()), (json!(false), json!({"kind": "worker", "id": pane[2]})), "{tag}: {j}");
    }
}

#[test]
fn ui_popup_mouse_drag_selects_and_copies_like_in_a_pane() {
    // Pass: a drag over the popup's cells selects them and copies the text (the banner of any pane), and the popup stays open.
    let (mut o, mut c, pane) = peek_scene("popupdrag");
    let i = open_popup(&mut o, &mut c, "ana");
    let (x, y) = (i["popup"]["inner"]["x"].as_u64().unwrap() as u16, i["popup"]["inner"]["y"].as_u64().unwrap() as u16);
    let inner = i["popup"]["inner"].clone();
    let end = Instant::now() + Duration::from_secs(15);
    while !screen_in(&o, &inner).contains("⏵⏵ bypass") {
        assert!(Instant::now() < end, "the pane never redrew at the popup's size:\n{}", o.text());
        std::thread::sleep(Duration::from_millis(50));
    }
    o.settle();
    o.send(&mouse(0, x + 10, y, true));
    o.send(&mouse(32, x + 20, y, true));
    o.send(&mouse(0, x + 20, y, false));
    o.wait_for("copied 11 chars");
    assert_eq!(info(&mut c)["popup"]["pane"], json!(pane[0]));
}

#[test]
fn ui_popup_click_on_a_link_opens_it_like_in_a_pane_and_the_frame_stays_inert() {
    // Pass: in the quick look over the board a click on a link opens its target (the popup is a pane), the popup stays open, and a click on
    // its frame (border) opens nothing and does not close it.
    let (bin, path) = fake_browser("popuplinks");
    let mut o = Outer::launch("popuplinks", 120, 40, &[("PATH", &path)]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let pane = c.worker("ana", "idle", &[("FAKE_LINKS", "1")]);
    wait_idle(&o, &["ana".to_string()]);
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "dashboard", |i| i["arrange"] == json!("dashboard") && lane_cards(i, "Idle").len() == 1);
    std::thread::sleep(Duration::from_millis(400));
    let i = open_popup(&mut o, &mut c, "ana");
    let inner = i["popup"]["inner"].clone();
    let end = Instant::now() + Duration::from_secs(15);
    while !screen_in(&o, &inner).contains("the docs") {
        assert!(Instant::now() < end, "the popup never showed the links:\n{}", o.text());
        std::thread::sleep(Duration::from_millis(50));
    }
    o.settle();
    let (x, y) = at_text(&o, "the docs");
    click(&mut o, x as u64 + 4, y as u64);
    assert_eq!(wait_opened(&bin, 1), ["https://example.com/docs"]);
    // (the card behind the box can show the same last line above the box: look inside the box's content only)
    let (ix, iy) = (inner["x"].as_u64().unwrap() as usize, inner["y"].as_u64().unwrap() as usize);
    let (x, y) = o.text().lines().enumerate().skip(iy).find_map(|(y, l)| l.chars().skip(ix).collect::<String>().find("wrapped/url").map(|b| (ix + b, y))).expect("the second row of the wrapped link is in the box");
    let (x, y) = (x as u16, y as u16);
    click(&mut o, x as u64 + 2, y as u64);
    assert_eq!(wait_opened(&bin, 2)[1], "https://example.com/long/hard/wrapped/url");
    assert_eq!(info(&mut c)["popup"]["pane"], json!(pane), "the popup is still open");
    let (fx, fy, fw) = (i["popup"]["rect"]["x"].as_u64().unwrap(), i["popup"]["rect"]["y"].as_u64().unwrap(), i["popup"]["rect"]["w"].as_u64().unwrap());
    click(&mut o, fx, fy + 6); // the left border, level with the links
    click(&mut o, fx + fw - 1, fy + 6);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(opened(&bin).len(), 2, "the frame opens nothing: {:?}", opened(&bin));
    assert_eq!(info(&mut c)["popup"]["pane"], json!(pane), "a click on the frame does not close it");
}

#[test]
fn ui_popup_clicks_on_the_divider_and_on_its_frame_do_not_reach_what_is_under_it() {
    // Pass: with the popup over the master's pane and the divider, a press-drag-release on the divider's column inside the box does not move the
    // divider, and a click on the box's border or its hint row does not give the focus to the master: the popup stays open on its pane.
    let (mut o, mut c, pane) = peek_scene("popupleak");
    let i = open_popup(&mut o, &mut c, "bob");
    let master_w = |i: &Value| i["panes"].as_array().unwrap().iter().find(|p| p["pane"] == json!(1)).map(|p| p["content"]["w"].clone());
    let before = master_w(&i);
    let divider = i["board"]["x"].as_u64().unwrap() - 1;
    let (inner, frame) = (i["popup"]["inner"].clone(), i["popup"]["rect"].clone());
    assert!(divider > inner["x"].as_u64().unwrap() + 2 && divider < inner["x"].as_u64().unwrap() + inner["w"].as_u64().unwrap(), "the divider's column lies under the box's content: {i}");
    // (the first row of the pane has text under the divider's column: a selection over it is copied; a divider drag copies nothing)
    let y = inner["y"].as_u64().unwrap() as u16;
    let end = Instant::now() + Duration::from_secs(15);
    while !screen_in(&o, &inner).contains("⏵⏵ bypass") {
        assert!(Instant::now() < end, "the pane never redrew at the popup's size:\n{}", o.text());
        std::thread::sleep(Duration::from_millis(50));
    }
    o.send(&mouse(0, divider as u16, y, true));
    o.send(&mouse(32, divider as u16 + 8, y, true));
    o.send(&mouse(0, divider as u16 + 8, y, false));
    o.wait_for("copied");
    std::thread::sleep(Duration::from_millis(400));
    let j = info(&mut c);
    assert_eq!((master_w(&j), j["popup"]["pane"].clone(), j["focus"].clone()), (before.clone(), json!(pane[1]), json!(pane[1])), "the divider did not move, the popup is open on bob: {j}");
    // the border, the title edge between the title and the buttons, and the hint row: all over the master's pane
    let (fx, fy, fh) = (frame["x"].as_u64().unwrap(), frame["y"].as_u64().unwrap(), frame["h"].as_u64().unwrap());
    for (tag, x, y) in [("left border", fx, fy + 6), ("hint row", fx + 5, fy + fh - 1), ("top edge", fx + 2, fy)] {
        click(&mut o, x, y);
        std::thread::sleep(Duration::from_millis(300));
        let j = info(&mut c);
        assert_eq!((j["popup"]["pane"].clone(), j["focus"].clone(), j["zoom"].clone(), master_w(&j)), (json!(pane[1]), json!(pane[1]), json!(false), before.clone()), "{tag}: {j}");
    }
}

#[test]
fn ui_popup_typing_reaches_the_session_and_prefix_x_leaves() {
    // Pass: with the popup open the keys go to its session as in any focused pane (text, Enter, Esc: Esc does not close it); the prefix key still is
    // the window's: prefix x closes, prefix z is fullscreen, prefix Tab moves on. Other sessions get nothing.
    let (mut o, mut c, pane) = peek_scene("popuptype");
    o.send(PREFIX);
    o.send(b"\t");
    wait_info(&mut c, "the board has the keys, on ana", |i| i["board_focus"] == json!(true) && i["cursor"] == json!({"kind": "worker", "id": pane[0]}));
    o.send(b"\r");
    let i = wait_info(&mut c, "Enter opens the popup", |i| i["popup"]["pane"] == json!(pane[0]));
    wait_pty(&mut c, pane[0], rows_cols(&i["popup"]["inner"]));
    assert!(raw_of(&o, "ana").is_empty(), "the Enter that opened it was not typed into the session: {:?}", String::from_utf8_lossy(&raw_of(&o, "ana")));
    o.send(b"hello popup");
    let end = Instant::now() + Duration::from_secs(10);
    while !screen_in(&o, &i["popup"]["inner"]).contains("❯ hello popup") {
        assert!(Instant::now() < end, "typed text never showed in the popup:\n{}", o.text());
        std::thread::sleep(Duration::from_millis(50));
    }
    o.send(b"\x1b");
    std::thread::sleep(Duration::from_millis(300));
    let j = info(&mut c);
    assert_eq!(j["popup"]["pane"], json!(pane[0]), "Esc is the session's: the popup stays: {j}");
    assert!(contains(&raw_of(&o, "ana"), b"hello popup\x1b"), "{:?}", String::from_utf8_lossy(&raw_of(&o, "ana")));
    o.send(b"\r");
    let log = o.dir.join("ana.log");
    let end = Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&log).unwrap_or_default().contains("hello popup") {
        assert!(Instant::now() < end, "the session never got the message");
        std::thread::sleep(Duration::from_millis(50));
    }
    // the prefix key is not sent: prefix x closes, and the board has the keys again (Enter reopens it)
    o.send(PREFIX);
    o.send(b"x");
    let j = wait_info(&mut c, "prefix x", |i| i["popup"].is_null());
    assert_eq!((j["board_focus"].clone(), j["zoom"].clone()), (json!(true), json!(false)), "{j}");
    o.send(b"\r");
    wait_info(&mut c, "reopened", |i| i["popup"]["pane"] == json!(pane[0]));
    o.send(PREFIX);
    o.send(b"z");
    let j = wait_info(&mut c, "prefix z: fullscreen", |i| i["zoom"] == json!(true));
    assert_eq!((j["popup"].clone(), j["focus"].clone()), (json!(null), json!(pane[0])), "{j}");
    o.send(PREFIX);
    o.send(b"z");
    wait_info(&mut c, "back", |i| i["zoom"] == json!(false));
    o.send(b"\r");
    wait_info(&mut c, "reopened again", |i| i["popup"]["pane"] == json!(pane[0]));
    o.send(PREFIX);
    o.send(b"\t");
    let j = wait_info(&mut c, "prefix Tab leaves it and moves on", |i| i["popup"].is_null() && i["cursor"]["id"] == json!(pane[1]));
    assert_eq!(j["board_focus"], json!(true), "{j}");
    std::thread::sleep(Duration::from_millis(300));
    for n in ["bob", "cy"] {
        assert!(raw_of(&o, n).is_empty(), "{n} was typed into: {:?}", String::from_utf8_lossy(&raw_of(&o, n)));
    }
    let raw = raw_of(&o, "ana");
    assert!(!contains(&raw, PREFIX), "the prefix key never reached the session: {:?}", String::from_utf8_lossy(&raw));
}

#[test]
fn ui_popup_shows_the_live_output_of_the_pane_while_it_is_open() {
    // Pass: with the popup open and no key or click, what the worker draws shows in it: its "Working…" line comes when a turn starts and goes when it ends.
    let o = Outer::launch("popuplive", 120, 40, &[]);
    o.wait_for("○ master");
    let mut o = o;
    let mut c = o.ctl();
    let pane = c.worker("ana", "idle", &[("FAKE_WORK_S", "3")]);
    wait_idle(&o, &["ana".to_string()]);
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "dashboard", |i| i["arrange"] == json!("dashboard") && lane_cards(i, "Idle").len() == 1);
    let i = open_popup(&mut o, &mut c, "ana");
    let rect = i["popup"]["inner"].clone();
    let t = o.settle();
    assert!(!screen_in(&o, &rect).contains("Working"), "idle: nothing is working yet:\n{t}");
    assert_eq!(c.call(json!({"op": "send", "pane": pane, "text": "hello"}))["ok"], true);
    let end = Instant::now() + Duration::from_secs(10);
    while !screen_in(&o, &rect).contains("Working…") {
        assert!(Instant::now() < end, "the turn never showed in the popup:\n{}", o.text());
        std::thread::sleep(Duration::from_millis(50));
    }
    let end = Instant::now() + Duration::from_secs(15);
    while screen_in(&o, &rect).contains("Working…") {
        assert!(Instant::now() < end, "the end of the turn never showed in the popup:\n{}", o.text());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(info(&mut c)["popup"]["pane"], json!(pane), "still open, nobody touched it");
}

#[test]
fn ui_popup_snapshots_80x24_120x40_200x50() {
    // The popup over the board of the dashboard scene, at three sizes: ana's pane (idle) in the box at the size of the box (the pty is resized to it),
    // her age masked.
    let mut o = restorable("popupsnap", 120, 40, &[]);
    let mut c = o.ctl();
    dash_scene(&o, &mut c);
    for (cols, rows) in [(120, 40), (80, 24), (200, 50)] {
        o.resize(cols, rows);
        wait_info(&mut c, "resized", |i| i["cols"] == json!(cols) && i["rows"] == json!(rows));
        if cols < 120 {
            o.send(PREFIX);
            o.send(b"\t");
            o.wait("the board", |t| t.contains("● Workers") && !t.contains("Claude Code"));
        }
        o.settle();
        let i = open_popup(&mut o, &mut c, "ana");
        let r = i["popup"]["rect"].clone();
        let (fx, fy, fw, fh) = (r["x"].as_u64().unwrap(), r["y"].as_u64().unwrap(), r["w"].as_u64().unwrap(), r["h"].as_u64().unwrap());
        assert!(fx + fw <= cols as u64 && fy + fh < rows as u64, "{cols}x{rows}: the box is inside the body: {r}");
        // (the pane's resize makes it flicker for a moment, and the master answers that: wait until nobody is busy)
        std::thread::sleep(Duration::from_millis(1500));
        let idle = |t: &str| t.contains("⏵⏵ bypass") && !t.contains("● master") && !t.contains("●master") && !bar(t).is_empty();
        for _ in 0..5 {
            o.wait("the pane redrawn at the box's size, the master idle", idle);
            if idle(&o.settle()) {
                break;
            }
        }
        insta::assert_snapshot!(format!("popup_{cols}x{rows}"), snap_popup(&o));
        o.send(PREFIX);
        o.send(b"x");
        wait_info(&mut c, "closed", |i| i["popup"].is_null());
        if cols < 120 {
            o.send(PREFIX);
            o.send(b"1");
            o.wait("the master again", |t| t.contains("Claude Code") && !t.contains("● Workers"));
        }
    }
}

#[test]
fn ui_popup_16color_draws_only_the_16_theme_colours() {
    // Pass: on a 16-colour terminal the popup (frame, buttons and the pane's cells) has no RGB and no 256-colour index; the snapshot has the text and
    // the style of every run of cells inside the box.
    let mut o = restorable("popup16", 120, 40, &[("MASTER_AGENT_PROFILE", "16color"), ("MASTER_AGENT_REDUCE_MOTION", "1")]);
    let mut c = o.ctl();
    dash_scene(&o, &mut c);
    o.resize(110, 30);
    wait_info(&mut c, "resized", |i| i["cols"] == json!(110) && i["rows"] == json!(30));
    o.send(PREFIX);
    o.send(b"\t");
    o.wait("the board", |t| t.contains("● Workers") && !t.contains("Claude Code"));
    wait_info(&mut c, "the keyboard on the board", |i| i["board_focus"] == json!(true));
    let i = open_popup(&mut o, &mut c, "ana");
    o.wait("the pane redrawn at the box's size, the status bar and not a notice", |t| t.contains("⏵⏵ bypass") && !bar(t).is_empty());
    o.settle();
    let r = i["popup"]["rect"].clone();
    let (y0, y1) = (r["y"].as_u64().unwrap(), r["y"].as_u64().unwrap() + r["h"].as_u64().unwrap());
    let styles = style_runs(&o);
    assert!(!styles.contains("rgb(") && !styles.contains("idx"), "only the 16 theme colours:\n{styles}");
    let raw = String::from_utf8_lossy(&o.raw.lock().unwrap()).to_string();
    assert!(!raw.contains("38;2;") && !raw.contains("48;2;"), "no RGB reached the terminal");
    let inside: Vec<&str> = styles.lines().filter(|l| l[..2].trim().parse::<u64>().is_ok_and(|row| row >= y0 && row < y1)).collect();
    assert!(inside.iter().any(|l| l.contains("bold inverse") && l.contains("\"full\"")), "the frame is reverse video, its buttons bold:\n{styles}");
    insta::assert_snapshot!("popup_16color", format!("{}\n--- styles inside the box (row col-col style text) ---\n{}", snap_popup(&o), dir_placeholder(&o, inside.join("\n"))));
}

#[test]
fn ui_narrow_tab_bar_follows_the_focus_and_a_click_on_a_tab_focuses_it() {
    let mut o = Outer::launch("tabs", 90, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("tw", 12);
    let pane = spawn_workers(&mut c, &all);
    // every tab is drawn with its name once the window has the panes' info: until then a tab is a bare glyph and the bar is not cut yet
    let t = o.wait("tab bar cut on the right", |t| t.lines().next().unwrap_or("").contains("tw01") && t.lines().next().unwrap_or("").contains('›'));
    let first = t.lines().next().unwrap().to_string();
    assert!(first.contains('›') && !first.contains('‹') && !first.contains("tw12"), "tabs are cut on the right: {first}");
    // a click on a tab focuses its pane
    let x = first.find("tw01").map(|b| first[..b].chars().count()).unwrap() as u64;
    click(&mut o, x, 0);
    wait_info(&mut c, "tw01 focused", |i| i["focus"] == json!(pane[0]));
    // the last worker focused: the bar scrolls to keep it in view, marks the cut on the left
    let r = c.call(json!({"op": "layout", "action": "focus", "pane": pane[11]}));
    assert_eq!(r["ok"], true, "{r}");
    let t = o.wait("tab bar follows the focus", |t| t.lines().next().unwrap_or("").contains("tw12"));
    let line = t.lines().next().unwrap();
    assert!(line.contains('‹') && !line.contains("master"), "{line}");
    let x = line.find("tw11").map(|b| line[..b].chars().count()).unwrap() as u64;
    click(&mut o, x, 0);
    wait_info(&mut c, "tw11 focused", |i| i["focus"] == json!(pane[10]));
}

// ---- a restart brings every session back (docs/restart: "Every session is back") --------------------------------------------------

/// What the window types for a turn the restart cut (restore.rs CONTINUE): the one message that is not the user's or the master's.
const CONTINUE: &str = "The window restarted (update). Your last turn was cut. Continue it from where it stopped; do not redo steps that are already finished.";

/// A window whose fake claudes keep sessions (FAKE_SESSIONS: --resume of an unknown one fails), keep a transcript per session under its own HOME,
/// and behave per worker folder (cfg/<name>.json: mode, work_s). Workers are started through the tools, so they have the meta a restart needs.
fn restorable(name: &str, cols: u16, rows: u16, extra: &[(&str, &str)]) -> Outer {
    let d = format!("/tmp/ma-ui-{}-{name}", std::process::id());
    let (bridge, sock, argv, sess, cfg, home) = (format!("{d}/claude"), format!("{d}/ma"), format!("{d}/argv.log"), format!("{d}/sessions"), format!("{d}/cfg"), format!("{d}/home"));
    let mut env = vec![("BRIDGE_CLAUDE", bridge.as_str()), ("MASTER_AGENT_DIR", sock.as_str()), ("FAKE_ARGV", argv.as_str()), ("FAKE_SESSIONS", sess.as_str()), ("FAKE_CFG_DIR", cfg.as_str()), ("FAKE_BUSY_FOOTER", "1"), ("HOME", home.as_str())];
    env.extend_from_slice(extra);
    let o = Outer::launch(name, cols, rows, &env);
    std::fs::create_dir_all(o.dir.join("cfg")).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success()); // the notes live in the project's repository
    o
}

fn worker_cfg(o: &Outer, name: &str, mode: &str, work_s: u32) {
    std::fs::write(o.dir.join("cfg").join(format!("{name}.json")), json!({"mode": mode, "work_s": work_s}).to_string()).unwrap();
}

/// worker_start through the tool: its own folder (the fake reads its behaviour from it), the session id back.
fn start_worker(c: &mut Ctl, o: &Outer, name: &str, brief: &str) -> String {
    let cwd = o.dir.join(name);
    std::fs::create_dir_all(&cwd).unwrap();
    let r = c.call(json!({"op": "tool", "name": "worker_start", "args": {"name": name, "cwd": cwd, "brief": brief}}));
    assert!(r["ok"] == true && r["is_error"] == false, "worker_start {name}: {r}");
    r["text"].as_str().unwrap().lines().find(|l| l.starts_with("STARTED\t")).unwrap().split('\t').nth(2).unwrap().to_string()
}

/// (name, pane id) of every pane, in pane order
fn pane_order(c: &mut Ctl) -> Vec<(String, u64)> {
    let mut v: Vec<(String, u64)> = c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap().to_string(), p["pane"].as_u64().or(p["id"].as_u64()).unwrap())).collect();
    v.sort_by_key(|p| p.1);
    v
}

/// every line the fake claudes logged: (session id, text)
fn typed(o: &Outer) -> Vec<(String, String)> {
    std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).map(|v| (v["sid"].as_str().unwrap_or("").to_string(), v["text"].as_str().unwrap_or("").to_string())).collect()
}

/// `/exit` to a worker once it has its brief and the turn is over (a pane shows idle before the brief is typed, and refuses text mid-turn).
fn exit_when_done(c: &mut Ctl, o: &Outer, pane: u64, brief: &str) {
    until(&format!("{brief:?} was typed"), 30, || typed(o).iter().any(|t| t.1.contains(brief)));
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let r = c.call(json!({"op": "send", "pane": pane, "text": "/exit"}));
        if r["ok"] == true {
            return;
        }
        assert!(Instant::now() < end, "{r}\n{}", o.text());
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn restart_now(o: &mut Outer) {
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"e");
}

fn resume_ids(starts: &[Vec<String>]) -> Vec<String> {
    let mut v: Vec<String> = starts.iter().filter_map(|a| a.iter().position(|x| x == "--resume").map(|i| a[i + 1].clone())).collect();
    v.sort();
    v
}

/// Pass: master + five workers (two idle, one mid-turn, one at the trust dialog, one dead) come back as six claudes started with their OWN
/// --resume, under the same names, in the same pane order; the cut turn is continued with the fixed message exactly once and its original
/// prompt is never typed again; the finished ones get nothing; the master hears one RESTARTED event naming them.
#[test]
fn ui_restart_restores_every_session_with_the_same_names_and_order() {
    let mut o = restorable("rall", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "restore all"}));
    worker_cfg(&o, "cy", "idle", 300);
    worker_cfg(&o, "dee", "trust", 1);
    let mut sids = vec![("master".to_string(), msid.clone())];
    for (n, brief) in [("ana", "hello ana"), ("bob", "hello bob"), ("cy", "work on cy"), ("dee", "hello dee"), ("eve", "hello eve")] {
        sids.push((n.to_string(), start_worker(&mut c, &o, n, brief)));
    }
    o.wait("ana, bob, eve idle, cy busy, dee at its dialog", |t| t.contains("○ ana") && t.contains("○ bob") && t.contains("○ eve") && t.contains("● cy") && t.contains("! dee") && !bar(t).is_empty()); // (no notice left: the briefs are in)
    let eve = pane_order(&mut c).into_iter().find(|p| p.0 == "eve").unwrap().1;
    exit_when_done(&mut c, &o, eve, "hello eve");
    o.wait("eve ended (status 0: done, as on its card)", |t| t.contains("✓ eve"));
    let before = pane_order(&mut c);
    assert_eq!(before.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["master", "ana", "bob", "cy", "dee", "eve"]);
    until("six starts logged", 10, || argv_starts(&o).len() == 6);
    restart_now(&mut o);
    o.wait_for("restored 6/6");
    until("six claudes started again", 20, || argv_starts(&o).len() >= 12);
    std::thread::sleep(Duration::from_millis(500));
    let starts = argv_starts(&o);
    assert_eq!(starts.len(), 12, "exactly six new starts: {starts:?}");
    let new = &starts[6..];
    assert!(new.iter().all(|a| a.iter().any(|x| x == "--resume") && !a.iter().any(|x| x == "--session-id")), "every restart is a --resume: {new:?}");
    let mut want: Vec<String> = sids.iter().map(|s| s.1.clone()).collect();
    want.sort();
    assert_eq!(resume_ids(new), want, "each session resumed under its own id");
    let mut c2 = o.ctl();
    let after = pane_order(&mut c2);
    assert_eq!(after.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["master", "ana", "bob", "cy", "dee", "eve"], "same names in the same pane order (ids ascend with it)");
    let status = tool_call(&mut c2, "master_status", json!({}));
    for n in ["ana", "bob", "cy", "dee", "eve"] {
        assert!(status.contains(&format!("CLI_WORKER\t{n}\t")), "{n} missing:\n{status}");
    }
    // the report stays in master_status (RESTORE) until the next restart: the master can read it long after the event scrolled by
    let restore = status.lines().find(|l| l.starts_with("RESTORE\t")).unwrap_or_else(|| panic!("no RESTORE line:\n{status}"));
    for want in ["restored 6/6", "cut turns continued: cy", "waiting for the user: dee (trust)"] {
        assert!(restore.contains(want), "{want:?} missing from {restore}");
    }
    // the cut turn: continued once, the prompt not again; nothing for the others
    let sid_of = |n: &str| sids.iter().find(|s| s.0 == n).unwrap().1.clone();
    until("cy was continued", 30, || typed(&o).iter().any(|t| t.1 == CONTINUE));
    std::thread::sleep(Duration::from_millis(1500));
    let log = typed(&o);
    assert_eq!(log.iter().filter(|t| t.1 == CONTINUE).collect::<Vec<_>>(), vec![&(sid_of("cy"), CONTINUE.to_string())], "{log:?}");
    for (n, brief) in [("ana", "hello ana"), ("bob", "hello bob"), ("cy", "work on cy"), ("dee", "hello dee"), ("eve", "hello eve")] {
        assert_eq!(log.iter().filter(|t| t.1 == brief).count(), if n == "dee" { 0 } else { 1 }, "{n}'s brief is typed once and never again: {log:?}");
    }
    until("the RESTARTED event reached the master", 30, || std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default().lines().filter(|l| l.contains("RESTARTED")).count() == 1);
    let ev = std::fs::read_to_string(o.dir.join("master.log")).unwrap().lines().find(|l| l.contains("RESTARTED")).unwrap().to_string();
    for want in ["restored 6/6", "ana", "bob", "cy", "dee", "eve", "cut turns continued: cy", "waiting for the user: dee (trust)"] {
        assert!(ev.contains(want), "{want:?} missing from the event: {ev}");
    }
}

/// Two restarts inside one cut turn: two continues, never more, and the original prompt is still typed exactly once.
#[test]
fn ui_restart_continues_a_cut_turn_once_per_cut() {
    let mut o = restorable("rcut", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "cut turns"}));
    worker_cfg(&o, "cy", "idle", 300);
    let sid = start_worker(&mut c, &o, "cy", "long job");
    o.wait("cy busy", |t| t.contains("● cy"));
    restart_now(&mut o);
    o.wait_for("cut turns continued: cy");
    assert_eq!(typed(&o).iter().filter(|t| t.1 == CONTINUE).count(), 1);
    // cut again, now inside the continued turn: a new cut, one more continue
    o.wait("cy busy again", |t| t.contains("● cy"));
    restart_now(&mut o);
    until("the second continue", 40, || typed(&o).iter().filter(|t| t.1 == CONTINUE).count() == 2);
    std::thread::sleep(Duration::from_millis(1500));
    let log = typed(&o);
    assert_eq!(log.iter().filter(|t| t.1 == CONTINUE).count(), 2, "{log:?}");
    assert_eq!(log.iter().filter(|t| t.1 == "long job").count(), 1, "the prompt is never typed again: {log:?}");
    assert!(log.iter().all(|t| t.0 == sid || t.1 != CONTINUE), "{log:?}");
    assert_eq!(resume_ids(&argv_starts(&o)).iter().filter(|s| **s == sid).count(), 2);
}

/// A turn that ended before the restart is not cut: no continue message.
#[test]
fn ui_restart_a_finished_turn_gets_no_continue() {
    let mut o = restorable("rfin", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "finished"}));
    let sid = start_worker(&mut c, &o, "ana", "quick one");
    o.wait("ana idle", |t| t.contains("○ ana"));
    std::thread::sleep(Duration::from_millis(2500)); // past the transcript's busy window
    restart_now(&mut o);
    o.wait_for("restored 2/2");
    std::thread::sleep(Duration::from_millis(2500));
    let log = typed(&o);
    assert!(!log.iter().any(|t| t.1 == CONTINUE), "{log:?}");
    assert_eq!(log.iter().filter(|t| t.1 == "quick one").count(), 1);
    assert!(resume_ids(&argv_starts(&o)).contains(&sid));
}

/// One session cannot resume: it is a dead card with the reason, the others come back, no fresh session is started under its name, and a
/// later worker_start resume works once the session exists again.
#[test]
fn ui_restart_reports_a_session_that_cannot_resume() {
    let mut o = restorable("rfail", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "one fails"}));
    let mut sids = vec![];
    for n in ["ana", "bob", "eve"] {
        sids.push(start_worker(&mut c, &o, n, &format!("hello {n}")));
    }
    o.wait("all idle", |t| t.contains("○ ana") && t.contains("○ bob") && t.contains("○ eve"));
    let gone = o.dir.join("sessions").join(&sids[2]);
    let kept = std::fs::read(&gone).unwrap();
    std::fs::remove_file(&gone).unwrap(); // what claude says when the conversation is not on disk
    until("four starts logged", 10, || argv_starts(&o).len() == 4);
    restart_now(&mut o);
    o.wait_for("restored 3/4");
    let t = o.text();
    assert!(t.contains("not resumed: eve (No conversation found"), "{t}");
    let starts = argv_starts(&o);
    assert!(!starts[4..].iter().any(|a| a.iter().any(|x| x == "--session-id")), "no fresh session under eve's name: {starts:?}");
    assert_eq!(resume_ids(&starts[4..]).len(), 4, "{starts:?}");
    let mut c2 = o.ctl();
    let status = tool_call(&mut c2, "master_status", json!({}));
    assert!(status.contains("CLI_WORKER\teve\tdead"), "eve stays a dead card:\n{status}");
    for n in ["ana", "bob"] {
        assert!(status.contains(&format!("CLI_WORKER\t{n}\talive")), "{status}");
    }
    until("the RESTARTED event names eve", 30, || std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default().lines().any(|l| l.contains("RESTARTED") && l.contains("not resumed: eve")));
    // the session is back: the master can resume it by hand
    std::fs::write(&gone, kept).unwrap();
    let out = tool_call(&mut c2, "worker_start", json!({"name": "eve", "cwd": o.dir.join("eve"), "brief": "", "resume": true}));
    assert!(out.contains("STARTED\teve\t"), "{out}");
    o.wait("eve alive again", |t| t.contains("○ eve"));
}

fn focus_name(c: &mut Ctl, i: &Value) -> String {
    let id = i["focus"].as_u64().unwrap();
    pane_order(c).into_iter().find(|p| p.1 == id).map(|p| p.0).unwrap_or_default()
}

fn master_width(i: &Value) -> u64 {
    i["panes"].as_array().unwrap().iter().min_by_key(|p| p["pane"].as_u64().unwrap()).unwrap()["content"]["w"].as_u64().unwrap()
}

/// Pass: focus, zoom, the hidden column and a dragged divider are the same before and after a restart, by pane NAME (every pane has a new id).
#[test]
fn ui_restart_restores_focus_zoom_column_and_divider() {
    let mut o = restorable("rlay", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "layout"}));
    for n in ["ana", "bob", "cy"] {
        start_worker(&mut c, &o, n, &format!("hello {n}"));
    }
    o.wait("workers idle", |t| t.contains("○ ana") && t.contains("○ bob") && t.contains("○ cy"));
    let id = |c: &mut Ctl, n: &str| pane_order(c).into_iter().find(|p| p.0 == n).unwrap().1;
    let (bob, cy) = (id(&mut c, "bob"), id(&mut c, "cy"));
    // 1: focus on bob, the divider dragged to the left
    c.focus(bob);
    let i0 = wait_info(&mut c, "bob focused", |i| i["focus"].as_u64() == Some(bob));
    let x = master_width(&i0); // the divider is the column right of the master's content
    o.send(&mouse(0, x as u16, 5, true));
    o.send(&mouse(32, 70, 5, true));
    o.send(&mouse(0, 70, 5, false));
    let w0 = master_width(&i0);
    let dragged = wait_info(&mut c, "the divider moved", |i| master_width(i) != w0);
    let w1 = master_width(&dragged);
    restart_now(&mut o);
    o.wait_for("restored 4/4");
    let mut c2 = o.ctl();
    let i1 = wait_info(&mut c2, "bob focused again", |i| focus_name_is(i, &pane_order(&mut o.ctl()), "bob"));
    assert_eq!((master_width(&i1), i1["column"].as_bool(), i1["zoom"].as_bool()), (w1, Some(true), Some(false)), "{i1}");
    // 2: ana zoomed
    let ana = id(&mut c2, "ana");
    assert_eq!(c2.call(json!({"op": "layout", "action": "zoom", "pane": ana}))["ok"], true);
    wait_info(&mut c2, "ana zoomed", |i| i["zoom"] == true && i["focus"].as_u64() == Some(ana));
    restart_now(&mut o);
    o.wait_for("restored 4/4");
    let mut c3 = o.ctl();
    let i2 = wait_info(&mut c3, "ana zoomed again", |i| i["zoom"] == true);
    assert_eq!(focus_name(&mut c3, &i2), "ana");
    // 3: the column hidden
    let ana = id(&mut c3, "ana");
    assert_eq!(c3.call(json!({"op": "layout", "action": "zoom", "pane": ana}))["ok"], true);
    wait_info(&mut c3, "back from fullscreen", |i| i["zoom"] == false);
    assert_eq!(c3.call(json!({"op": "layout", "action": "column_hide"}))["ok"], true);
    wait_info(&mut c3, "column hidden", |i| i["column"] == false);
    restart_now(&mut o);
    o.wait_for("restored 4/4");
    let mut c4 = o.ctl();
    let i3 = wait_info(&mut c4, "column hidden again", |i| i["column"] == false);
    assert_eq!((focus_name(&mut c4, &i3), master_width(&i3) > w1), ("master".to_string(), true), "{i3}");
    let _ = cy;
}

fn focus_name_is(i: &Value, panes: &[(String, u64)], want: &str) -> bool {
    panes.iter().any(|p| p.0 == want && Some(p.1) == i["focus"].as_u64())
}

/// A cloud worker's turn runs on claude.ai: a restart cuts nothing of it, so it is not listed as busy and there is nothing to wait for.
#[test]
fn ui_restart_box_does_not_wait_for_a_busy_cloud_pane() {
    let mut o = restorable("rcloud", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    let relay = o.dir.display().to_string();
    let p = c.worker("cl", "idle", &[("FAKE_RELAY", &relay)]);
    let r = from_pane(&o.dir, p, &json!({"id": 1, "op": "hook", "pane": p, "event": "CloudState", "payload": {"task": "far away", "busy": true}}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("cloud pane busy", |t| t.contains("● cl"));
    o.send(PREFIX);
    o.send(b"R");
    let t = o.wait_for("restart?");
    assert!(!t.contains("Busy: cl") && !t.contains("wait for the busy ones"), "{t}");
}

/// Pass: with a busy worker, the box offers w; nothing new is sent while it waits (tools say so); the restart happens by itself when the last
/// turn ends; Esc cancels the wait and lifts the hold; the cap (10 min, here 3 s) gives up with a word.
#[test]
fn ui_restart_wait_for_idle_waits_refuses_new_work_and_restarts_by_itself() {
    let mut o = restorable("rwait", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "wait"}));
    worker_cfg(&o, "ana", "idle", 6);
    start_worker(&mut c, &o, "ana", "a six second job");
    o.wait("ana busy", |t| t.contains("● ana"));
    o.send(PREFIX);
    o.send(b"R");
    let t = o.wait_for("restart?");
    assert!(t.contains("Busy: ana") && t.contains("w  wait for the busy ones"), "{t}");
    o.send(b"w");
    o.wait_for("restart waits");
    // nothing new is sent or started while it waits
    let r = c.call(json!({"op": "tool", "name": "worker_send", "args": {"name": "ana", "text": "more", "queue": true}}));
    assert!(r["text"].as_str().unwrap().contains("window restarting after current turns"), "{r}");
    let r = c.call(json!({"op": "tool", "name": "worker_start", "args": {"name": "late", "cwd": o.dir, "brief": "x"}}));
    assert!(r["text"].as_str().unwrap().contains("window restarting after current turns"), "{r}");
    assert_eq!(argv_starts(&o).len(), 2, "no restart while ana works");
    // the turn ends: the restart follows without another key
    o.wait_for("restored 2/2");
    assert_eq!(argv_starts(&o).len(), 4);
    assert!(!typed(&o).iter().any(|t| t.1 == CONTINUE), "ana finished its turn first: nothing was cut");
    // Esc cancels
    let mut c2 = o.ctl();
    worker_cfg(&o, "ana", "idle", 60);
    tool_call(&mut c2, "worker_send", json!({"name": "ana", "text": "a long one", "queue": true}));
    o.wait("ana busy", |t| t.contains("● ana"));
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"w");
    o.wait_for("restart waits");
    o.send(ESC);
    o.wait("the box closed", |t| !t.contains("restart waits"));
    let out = tool_call(&mut c2, "worker_send", json!({"name": "ana", "text": "queued after cancel", "queue": true}));
    assert!(out.contains("SENT"), "the hold is lifted: {out}");
    assert_eq!(argv_starts(&o).len(), 4, "cancelled: nothing restarted");
}

#[test]
fn ui_restart_wait_for_idle_gives_up_at_the_cap() {
    let mut o = restorable("rcap", 160, 40, &[("MASTER_AGENT_RESTART_WAIT_S", "3")]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "cap"}));
    worker_cfg(&o, "ana", "idle", 300);
    start_worker(&mut c, &o, "ana", "forever");
    o.wait("ana busy", |t| t.contains("● ana"));
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"w");
    o.wait_for("restart waits");
    o.wait_for("gave up waiting");
    assert_eq!(argv_starts(&o).len(), 2, "no restart");
    let out = tool_call(&mut c, "worker_send", json!({"name": "ana", "text": "after the cap", "queue": true}));
    assert!(out.contains("SENT"), "{out}");
}

/// The box warns about unsent text before the user confirms: it is not kept anywhere.
#[test]
fn ui_restart_box_warns_about_an_unsent_draft_and_never_writes_it() {
    let mut o = restorable("rdraft", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "draft"}));
    start_worker(&mut c, &o, "ana", "hello ana");
    // idle again after the brief's turn (a pane is "○" for a moment before the brief is typed, and a busy pane gets the busy box, not the draft warning)
    o.wait("ana idle after the brief", |t| t.contains("○ ana") && t.contains("answered"));
    // the user types in ana's pane (focus it, type, no Enter)
    let ana = pane_order(&mut c).into_iter().find(|p| p.0 == "ana").unwrap().1;
    c.focus(ana);
    o.send("SECRET-DRAFT-123".as_bytes());
    o.wait_for("SECRET-DRAFT-123");
    o.send(PREFIX);
    o.send(b"R");
    let t = o.wait_for("restart?");
    // ana is named and told it is not kept; the master may be listed too (an event the window typed into its input line is a draft for that instant)
    let warned = t.split("Unsent text in: ").nth(1).and_then(|r| r.split_once(". It is NOT kept: send or clear it first.")).map(|(names, _)| names);
    assert!(warned.is_some_and(|names| names.split(", ").any(|n| n == "ana")), "{t}");
    o.send(b"e");
    o.wait_for("restored 2/2");
    // ana is named (a master mid-redraw at that instant may be listed too: the draft the test types is ana's)
    let t = o.text();
    let kept = t.split("unsent text not kept: ").nth(1).and_then(|r| r.lines().next()).unwrap_or("");
    assert!(kept.split(',').any(|n| n.trim().split_whitespace().next() == Some("ana")), "{t}");
    // nothing the user typed went to a file: not in the manifest, the notes, the window's folder
    let hit = std::process::Command::new("grep").args(["-rl", "SECRET-DRAFT-123"]).arg(&o.dir).output().unwrap();
    let hits: Vec<String> = String::from_utf8_lossy(&hit.stdout).lines().filter(|l| !l.ends_with(".raw") && !l.ends_with("master.log")).map(String::from).collect();
    assert!(hits.is_empty(), "the draft is in files: {hits:?}");
    assert!(!typed(&o).iter().any(|t| t.1.contains("SECRET-DRAFT-123")), "and it was not typed back");
}

/// Pass: the master's claude ended and the window shows the home screen; the restart still brings every worker back (it used to resume none:
/// no master session, no workers) and the home screen is back, with nothing started for the master.
#[test]
fn ui_restart_from_the_home_screen_still_resumes_the_workers() {
    let fx = Fx::new("rhs");
    stub(fx.dir.join("myshell"), format!("#!/bin/sh\necho \"$* | $PWD\" >> {d}/runs.txt\n[ \"$1\" = -ic ] && exec /bin/sh -c \"$2\"\n", d = fx.dir.display()));
    stub(fx.dir.join("bin/claude"), format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display()));
    let path = format!("{}/bin:{}", fx.dir.display(), std::env::var("PATH").unwrap());
    let (shell, cfg) = (fx.dir.join("myshell").display().to_string(), fx.cfg().display().to_string());
    let d = format!("/tmp/ma-ui-{}-rhs-a", std::process::id());
    let (sock, argv, sess, cfgd, home, bridge) = (format!("{d}/ma"), format!("{d}/argv.log"), format!("{d}/sessions"), format!("{d}/cfg"), format!("{d}/home"), fx.dir.join("bin/claude").display().to_string());
    let mut o = Outer::launch_with("rhs-a", 160, 40, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock), ("FAKE_ARGV", &argv), ("FAKE_SESSIONS", &sess), ("FAKE_CFG_DIR", &cfgd), ("FAKE_BUSY_FOOTER", "1"), ("HOME", &home), ("BRIDGE_CLAUDE", &bridge)], false);
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success());
    o.wait_for(HOME);
    o.send(b"\r");
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "home restart"}));
    let sids: Vec<String> = ["ana", "bob", "cy"].iter().map(|n| start_worker(&mut c, &o, n, &format!("hello {n}"))).collect();
    o.wait("workers idle", |t| t.contains("○ ana") && t.contains("○ bob") && t.contains("○ cy"));
    // the master's claude ends: the home screen is back, the workers keep running
    o.send(b"/exit\r");
    o.wait_for(HOME);
    until("four starts logged", 10, || argv_starts(&o).len() == 4);
    restart_now(&mut o);
    o.wait_for("restored 3/3");
    assert!(o.text().contains("master: started at the home screen"), "{}", o.text());
    o.wait_for(HOME);
    until("the workers started again", 20, || argv_starts(&o).len() >= 7);
    std::thread::sleep(Duration::from_millis(800));
    let starts = argv_starts(&o);
    assert_eq!(starts.len(), 7, "three workers, no master claude: {starts:?}");
    let mut want = sids.clone();
    want.sort();
    assert_eq!(resume_ids(&starts[4..]), want);
    assert_eq!(fx.runs().len(), 1, "the home screen's command did not run again: {:?}", fx.runs());
    let mut c2 = o.ctl();
    let names: Vec<String> = pane_order(&mut c2).into_iter().map(|p| p.0).collect();
    assert_eq!(names, ["master", "ana", "bob", "cy"]);
}

/// Pass: a worker's result that arrives while the master pane shows the home screen is not typed there (it used to be, and its Enter started
/// the selected command: a claude nobody asked for); it waits and reaches the next claude.
#[test]
fn ui_events_are_not_typed_into_the_home_screen() {
    let fx = Fx::new("hev");
    stub(fx.dir.join("myshell"), format!("#!/bin/sh\necho \"$* | $PWD\" >> {d}/runs.txt\n[ \"$1\" = -ic ] && exec /bin/sh -c \"$2\"\n", d = fx.dir.display()));
    stub(fx.dir.join("bin/claude"), format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display()));
    let path = format!("{}/bin:{}", fx.dir.display(), std::env::var("PATH").unwrap());
    let (shell, cfg) = (fx.dir.join("myshell").display().to_string(), fx.cfg().display().to_string());
    // events are typed: what a window does when no hook of the master waits for them (its claude has ended)
    std::fs::write(fx.cfg().with_file_name("ui.toml"), "wake_events = false\n").unwrap();
    let d = format!("/tmp/ma-ui-{}-hev-a", std::process::id());
    let (sock, argv, sess, cfgd, home, bridge) = (format!("{d}/ma"), format!("{d}/argv.log"), format!("{d}/sessions"), format!("{d}/cfg"), format!("{d}/home"), fx.dir.join("bin/claude").display().to_string());
    let mut o = Outer::launch_with("hev-a", 160, 40, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock), ("FAKE_ARGV", &argv), ("FAKE_SESSIONS", &sess), ("FAKE_CFG_DIR", &cfgd), ("FAKE_BUSY_FOOTER", "1"), ("HOME", &home), ("BRIDGE_CLAUDE", &bridge)], false);
    std::fs::create_dir_all(o.dir.join("cfg")).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&o.dir).status().unwrap().success());
    o.wait_for(HOME);
    o.send(b"\r");
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "home events"}));
    // the worker's turn ends well after the master's claude has
    worker_cfg(&o, "ana", "idle", 3);
    start_worker(&mut c, &o, "ana", "hello ana");
    until("the brief was typed", 60, || typed(&o).iter().any(|t| t.1.contains("hello ana")));
    // the master's claude ends right after the worker's turn does: the result is still waiting to be delivered
    let ana = |c: &mut Ctl| c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().find(|p| p["name"] == "ana").map(|p| p["pane"].clone()).unwrap();
    let id = ana(&mut c);
    until("ana works", 60, || c.call(json!({"op": "state", "pane": id}))["ui"] == "busy");
    until("ana's turn is over", 60, || c.call(json!({"op": "state", "pane": id}))["ui"] == "idle");
    // the window waits 1.5 s for more events, and a pane that was idle still reads idle while its output is under 1 s old: at 0.8 s the
    // home screen has just been drawn when the result is delivered
    std::thread::sleep(Duration::from_millis(800));
    o.send(b"/exit\r");
    o.wait_for(HOME);
    // past the time a delivery waits for more events and for a settled screen
    std::thread::sleep(Duration::from_secs(8));
    assert_eq!(argv_starts(&o).len(), 2, "no claude was started by the window: {:?}", argv_starts(&o));
    assert!(o.text().contains(HOME), "{}", o.text());
    assert!(!typed(&o).iter().any(|t| t.1.contains("master-agent events")), "{:?}", typed(&o));
    // the next claude hears it
    o.send(b"\r");
    until("the result reaches the new master", 60, || typed(&o).iter().any(|t| t.1.contains("master-agent events") && t.1.contains("ana")));
}

/// Pass: the master's session cannot resume (its conversation is gone): the workers are not held up behind it and still come back; the report
/// says the master did not.
#[test]
fn ui_restart_workers_do_not_wait_for_a_master_that_cannot_resume() {
    let mut o = restorable("rmaster", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "no master"}));
    let sids: Vec<String> = ["ana", "bob"].iter().map(|n| start_worker(&mut c, &o, n, &format!("hello {n}"))).collect();
    o.wait("workers idle", |t| t.contains("○ ana") && t.contains("○ bob"));
    std::fs::remove_file(o.dir.join("sessions").join(&msid)).unwrap();
    until("three starts logged", 10, || argv_starts(&o).len() == 3);
    let t0 = Instant::now();
    restart_now(&mut o);
    o.wait_for("restored 2/3");
    assert!(t0.elapsed() < Duration::from_secs(25), "the workers did not wait 90 s for the master: {:?}", t0.elapsed());
    assert!(o.text().contains("not resumed: master (No conversation found"), "{}", o.text());
    let mut want = sids.clone();
    want.sort();
    let starts = argv_starts(&o);
    let mut got = resume_ids(&starts[3..]);
    got.retain(|s| *s != msid);
    assert_eq!(got, want, "both workers resumed");
}

#[test]
fn restore_flag_without_a_manifest_says_so_and_exits_2() {
    let d = std::env::temp_dir().join(format!("ma-restore-flag-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let out = std::process::Command::new(BIN).arg("--restore").env_clear().env("PATH", std::env::var("PATH").unwrap()).env("MASTER_AGENT_DIR", &d).env("TERM", "xterm-256color").env("LANG", "en_US.UTF-8").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("no restart manifest found"), "{}", String::from_utf8_lossy(&out.stderr));
    let out = std::process::Command::new(BIN).args(["--restore", "/nonexistent/restart-1.json"]).env_clear().env("PATH", std::env::var("PATH").unwrap()).env("MASTER_AGENT_DIR", &d).env("TERM", "xterm-256color").env("LANG", "en_US.UTF-8").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Pass: when the exec after a restart fails (here the file at the binary's path was replaced by one that answers --version and then exits, so
/// the restart goes through and nothing starts), the manifest stays; `master-agent --restore` reads it, however old it is, and brings master
/// and workers back under their own `--resume`, and the manifest is gone after it.
#[test]
fn restore_flag_reads_the_manifest_a_failed_exec_left() {
    let pid = std::process::id();
    let bindir = format!("/tmp/ma-ui-{pid}-rfx-bin");
    let _ = std::fs::remove_dir_all(&bindir);
    std::fs::create_dir_all(&bindir).unwrap();
    let copy = format!("{bindir}/master-agent");
    std::fs::copy(BIN, &copy).unwrap();
    let mut o = restorable("rfx1", 160, 40, &[("MA_TEST_BIN", &copy)]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "failed exec"}));
    let mut sids = vec![msid];
    for (n, brief) in [("ana", "hello ana"), ("bob", "hello bob")] {
        sids.push(start_worker(&mut c, &o, n, brief));
    }
    o.wait("ana and bob idle", |t| t.contains("○ ana") && t.contains("○ bob"));
    until("three starts logged", 10, || argv_starts(&o).len() == 3);
    // the new binary at the old path: it passes the preflight (--version) and then does nothing
    let stub = format!("{bindir}/stub");
    std::fs::write(&stub, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo master-agent 0.0.0; exit 0; fi\nexit 3\n").unwrap();
    std::fs::set_permissions(&stub, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::rename(&stub, &copy).unwrap();
    restart_now(&mut o);
    let ma = o.dir.join("ma");
    let manifests = || -> Vec<PathBuf> {
        std::fs::read_dir(&ma).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.file_name().map_or(false, |n| n.to_string_lossy().starts_with("restart-") && n.to_string_lossy().ends_with(".json"))).collect()).unwrap_or_default()
    };
    until("the manifest the failed exec left", 20, || manifests().iter().any(|p| !p.to_string_lossy().contains("restart-ui-")));
    let manifest = manifests().into_iter().find(|p| !p.to_string_lossy().contains("restart-ui-")).unwrap();
    // old: a manifest read through the restart's own environment would refuse it after 120 s; --restore does not
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    v["at"] = json!(1000);
    std::fs::write(&manifest, v.to_string()).unwrap();
    assert_eq!(argv_starts(&o).len(), 3, "the failed exec started nothing");
    // a second window, the real binary, the same notes folder, sessions and sockets
    let d1 = o.dir.display().to_string();
    let bin_restore = format!("{BIN} --restore");
    let bridge = format!("{d1}/claude"); // the workers' claude: the first window's wrapper (this one's own is the master's)
    let (sock, argv, sess, cfg, home) = (format!("{d1}/ma"), format!("{d1}/argv.log"), format!("{d1}/sessions"), format!("{d1}/cfg"), format!("{d1}/home"));
    let o2 = Outer::launch("rfx2", 160, 40, &[("BRIDGE_CLAUDE", &bridge), ("MASTER_AGENT_DIR", &sock), ("FAKE_ARGV", &argv), ("FAKE_SESSIONS", &sess), ("FAKE_CFG_DIR", &cfg), ("FAKE_BUSY_FOOTER", "1"), ("HOME", &home), ("MA_TEST_CWD", &d1), ("MA_TEST_BIN", &bin_restore)]);
    o2.wait_for("restored 3/3");
    until("three new --resume starts", 20, || argv_starts(&o).len() >= 6);
    let starts = argv_starts(&o);
    assert_eq!(starts.len(), 6, "{starts:?}");
    assert!(starts[3..].iter().all(|a| a.iter().any(|x| x == "--resume") && !a.iter().any(|x| x == "--session-id")), "{starts:?}");
    sids.sort();
    assert_eq!(resume_ids(&starts[3..]), sids, "each session came back under its own id");
    assert!(!manifest.exists(), "the manifest is deleted once it is read");
    let mut c2 = o2.ctl();
    let status = tool_call(&mut c2, "master_status", json!({}));
    assert!(status.contains("CLI_WORKER\tana\t") && status.contains("CLI_WORKER\tbob\t"), "{status}");
    let _ = std::fs::remove_dir_all(&bindir);
}

// ---- auto-update: the chip, the overlay, the notice (docs/update/README.md) ---------------------------------------------------------------------

/// A private world for the updater: a fake GitHub on loopback, a copy of the binary to run (and a second one for the replacement to exec),
/// a private state folder. The window runs the copy with MASTER_AGENT_UPDATE_API pointing at the fake server, so it checks 300 ms after it starts.
struct UpdWorld {
    root: tempfile::TempDir,
    srv: fake::Server,
    /// the file the window runs, and the update replaces
    bin: PathBuf,
}

impl UpdWorld {
    fn new(cellar: bool) -> UpdWorld {
        let root = tempfile::tempdir().unwrap();
        let r = std::fs::canonicalize(root.path()).unwrap();
        let bin = if cellar { r.join("opt/homebrew/Cellar/master-agent/0.1.0/bin/master-agent") } else { r.join("bin/master-agent") };
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::copy(BIN, &bin).unwrap();
        std::fs::create_dir_all(r.join("real")).unwrap();
        std::fs::copy(BIN, r.join("real/master-agent")).unwrap();
        UpdWorld { root, srv: fake::Server::start(), bin }
    }

    fn path(&self) -> PathBuf {
        std::fs::canonicalize(self.root.path()).unwrap()
    }

    /// What the release ships as its binary: answers --version 99.0.0 and otherwise runs the real copy (logging its arguments).
    fn replacement(&self) -> Vec<u8> {
        format!("#!/bin/sh\nif [ \"$1\" = --version ]; then echo master-agent 99.0.0; exit 0; fi\necho \"$@\" >> {r}/wrapper.log\nexec {r}/real/master-agent \"$@\"\n", r = self.path().display()).into_bytes()
    }

    fn publish(&self) {
        self.srv.publish("99.0.0").says("99.0.0").payload(self.replacement()).send();
    }

    fn launch(&self, name: &str, cols: u16, rows: u16) -> Outer {
        self.launch_with(name, cols, rows, &[])
    }

    fn launch_with(&self, name: &str, cols: u16, rows: u16, extra: &[(&str, &str)]) -> Outer {
        let d = format!("/tmp/ma-ui-{}-{name}", std::process::id());
        let (sock_dir, argv) = (format!("{d}/ma"), format!("{d}/argv.log"));
        let (state, bin) = (self.path().join("state").display().to_string(), self.bin.display().to_string());
        let key = fake::test_public_key();
        let mut env = vec![("MASTER_AGENT_DIR", sock_dir.as_str()), ("FAKE_ARGV", argv.as_str()), ("MASTER_AGENT_UPDATE_API", self.srv.base.as_str()), ("MASTER_AGENT_UPDATE_PUBKEY", key.as_str()), ("MASTER_AGENT_UPDATE_FIRST_DELAY_MS", "300"), ("XDG_STATE_HOME", state.as_str()), ("MA_TEST_BIN", bin.as_str())];
        env.extend_from_slice(extra);
        Outer::launch(name, cols, rows, &env)
    }
}

fn last_line(o: &Outer) -> String {
    o.text().lines().last().unwrap_or("").trim_end().to_string()
}

fn open_update_overlay(o: &mut Outer) {
    o.send(PREFIX);
    o.wait_for("PREFIX:");
    o.send(b"u");
    o.wait_for("[Esc] close");
}

#[test]
fn ui_update_installs_in_the_background_and_restart_applies_it() {
    let uw = UpdWorld::new(false);
    uw.publish();
    let mut o = uw.launch("upd1", 120, 30);
    o.wait_for("○ master");
    o.wait("the chip", |t| t.lines().last().unwrap_or("").contains("↻ v99.0.0"));
    o.wait_for("Updated to v99.0.0. Restart to apply (Ctrl-] R).");
    // the file on disk is the new one; nothing was typed into the master and nothing was restarted
    assert_eq!(fake::says(&uw.bin), "master-agent 99.0.0");
    let win = o.child.process_id();
    let mut c = o.ctl();
    let status = tool_call(&mut c, "master_status", json!({}));
    assert!(status.contains("UPDATE\tinstalled 99.0.0; takes effect when the user restarts the window (Ctrl-] R). Do not restart it yourself."), "{status}");
    std::thread::sleep(Duration::from_millis(800));
    let typed = std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default();
    assert!(!typed.contains("99.0.0") && !typed.to_lowercase().contains("update"), "the master was not told in its pane: {typed}");
    // a click on the chip opens the overlay
    let i = info(&mut c);
    let chip = i["update_chip"]["rect"].clone();
    click(&mut o, chip["x"].as_u64().unwrap() + 2, chip["y"].as_u64().unwrap());
    let t = o.wait_for("[Esc] close");
    let running = format!("master-agent {} (running)", env!("CARGO_PKG_VERSION"));
    for want in [running.as_str(), "installed: v99.0.0, restart to apply", "auto-update: on", "[R] restart now", "[c] check now", "[a] turn auto-update off", "[x] dismiss"] {
        assert!(t.contains(want), "{want:?} missing:\n{t}");
    }
    // a turns auto-update off (the file keeps its other keys), again on; c asks again at once
    o.send(b"a");
    o.wait_for("auto-update: off");
    assert_eq!(std::fs::read_to_string(o.dir.join("ui.toml")).unwrap(), "auto_update = false\n");
    o.send(b"a");
    o.wait_for("auto-update: on");
    assert_eq!(std::fs::read_to_string(o.dir.join("ui.toml")).unwrap(), "auto_update = true\n");
    let asked = uw.srv.api_requests().len();
    o.send(b"c");
    until("the check asked the server", 10, || uw.srv.api_requests().len() > asked);
    // x hides the chip for this version; the master's line stays (a restart is still pending)
    o.send(b"x");
    o.wait("the overlay closed and the chip is gone", |t| !t.contains("[Esc] close") && !t.lines().last().unwrap_or("").contains("↻"));
    assert!(tool_call(&mut c, "master_status", json!({})).contains("UPDATE\tinstalled 99.0.0"));
    // R in the overlay is the restart box: y re-execs the file the update put there, in the same process
    open_update_overlay(&mut o);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"e");
    until("the replacement ran (the same binary path, with the window's arguments)", 20, || std::fs::read_to_string(uw.path().join("wrapper.log")).map_or(false, |l| l.contains("--state-file")));
    o.wait_for("○ master");
    assert!(o.exited(0).is_none() && o.child.process_id() == win, "the window process is the same one");
}

#[test]
fn ui_update_chip_and_overlay_snapshots() {
    let uw = UpdWorld::new(false);
    uw.publish();
    let mut o = uw.launch("upd2", 100, 30);
    o.wait("the chip", |t| t.lines().last().unwrap_or("").contains("↻ v99.0.0"));
    // the chip is drawn from the state, the banner follows with the event: wait for the banner, then for it to go (8 s)
    o.wait("the banner", |t| t.contains("Updated to v99.0.0"));
    o.wait("the banner went", |t| !t.contains("Updated to v99.0.0"));
    o.settle();
    insta::assert_snapshot!("update_chip_100x30", last_line(&o));
    open_update_overlay(&mut o);
    o.settle();
    insta::assert_snapshot!("update_overlay_100x30", snap(&o));
    // Esc closes it
    o.send(b"\x1b");
    o.wait("closed", |t| !t.contains("[Esc] close"));
}

#[test]
fn ui_update_chip_in_a_narrow_bar_is_the_glyph_alone() {
    let uw = UpdWorld::new(false);
    uw.publish();
    let o = uw.launch("upd3", 60, 24);
    o.wait("the chip", |t| t.lines().last().unwrap_or("").trim_end().ends_with("↻"));
    assert!(!last_line(&o).contains("99.0.0") || o.text().contains("Updated to"), "{}", o.text());
}

/// Pass: the update path end to end with the restart of section 8: the updater puts the new file at the binary's path, `Ctrl-] R y` runs THAT
/// file (the stub that logs its arguments and runs the real binary), and master + five workers (two idle, one mid-turn, one at the trust dialog,
/// one dead) come back as six claudes started with their own --resume, the cut turn continued once, one report in master_status.
#[test]
fn ui_update_then_restart_resumes_every_session_with_the_new_binary() {
    let uw = UpdWorld::new(false);
    uw.publish();
    let d = format!("/tmp/ma-ui-{}-updn", std::process::id());
    let (bridge, sess, cfg, home) = (format!("{d}/claude"), format!("{d}/sessions"), format!("{d}/cfg"), format!("{d}/home"));
    let mut o = uw.launch_with("updn", 200, 50, &[("BRIDGE_CLAUDE", &bridge), ("FAKE_SESSIONS", &sess), ("FAKE_CFG_DIR", &cfg), ("FAKE_BUSY_FOOTER", "1"), ("HOME", &home)]);
    std::fs::create_dir_all(o.dir.join("cfg")).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success());
    o.wait_for("○ master");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "update then restart"}));
    worker_cfg(&o, "cy", "idle", 300);
    worker_cfg(&o, "dee", "trust", 1);
    let mut sids = vec![msid];
    for (n, brief) in [("ana", "hello ana"), ("bob", "hello bob"), ("cy", "work on cy"), ("dee", "hello dee"), ("eve", "hello eve")] {
        sids.push(start_worker(&mut c, &o, n, brief));
    }
    o.wait("ana, bob, eve idle, cy busy, dee at its dialog", |t| t.contains("○ ana") && t.contains("○ bob") && t.contains("○ eve") && t.contains("● cy") && t.contains("! dee") && !bar(t).is_empty()); // (no notice left: the briefs are in)
    let eve = pane_order(&mut c).into_iter().find(|p| p.0 == "eve").unwrap().1;
    exit_when_done(&mut c, &o, eve, "hello eve");
    o.wait("eve ended (status 0: done, as on its card)", |t| t.contains("✓ eve"));
    o.wait("the chip", |t| t.lines().last().unwrap_or("").contains("↻ v99.0.0"));
    assert_eq!(fake::says(&uw.bin), "master-agent 99.0.0", "the update is on disk");
    until("six starts logged", 10, || argv_starts(&o).len() == 6);
    restart_now(&mut o);
    o.wait_for("restored 6/6");
    until("six claudes started again", 20, || argv_starts(&o).len() >= 12);
    std::thread::sleep(Duration::from_millis(500));
    assert!(std::fs::read_to_string(uw.path().join("wrapper.log")).map_or(false, |l| l.contains("--state-file")), "the restart ran the file the update put there");
    let starts = argv_starts(&o);
    assert_eq!(starts.len(), 12, "exactly six new starts: {starts:?}");
    assert!(starts[6..].iter().all(|a| a.iter().any(|x| x == "--resume") && !a.iter().any(|x| x == "--session-id")), "{:?}", &starts[6..]);
    sids.sort();
    assert_eq!(resume_ids(&starts[6..]), sids, "each session resumed under its own id");
    let mut c2 = o.ctl();
    assert_eq!(pane_order(&mut c2).iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["master", "ana", "bob", "cy", "dee", "eve"]);
    let mut status = String::new();
    until("the RESTORE line", 10, || {
        status = tool_call(&mut c2, "master_status", json!({}));
        status.contains("RESTORE\t")
    });
    let restore = status.lines().find(|l| l.starts_with("RESTORE\t")).unwrap();
    assert!(restore.contains("restored 6/6") && restore.contains("cut turns continued: cy"), "{restore}");
}

#[test]
fn ui_update_notice_only_install_shows_the_command_and_enter_copies_it() {
    let uw = UpdWorld::new(true); // under .../Cellar/: a package manager owns the file
    uw.publish();
    let mut o = uw.launch("upd4", 120, 30);
    o.wait("the chip", |t| t.lines().last().unwrap_or("").contains("↑ v99.0.0"));
    assert!(fake::says(&uw.bin).ends_with(env!("CARGO_PKG_VERSION")), "the file was not replaced");
    assert_eq!(uw.srv.downloads(".tar.gz"), 0);
    open_update_overlay(&mut o);
    let t = o.text();
    for want in ["v99.0.0 is out; this install cannot take it by itself", "run: brew upgrade master-agent", "[Enter] copy the command"] {
        assert!(t.contains(want), "{want:?} missing:\n{t}");
    }
    assert!(!t.contains("[R] restart now"), "nothing is installed, nothing to restart into:\n{t}");
    o.send(b"\r");
    o.wait_for("copied 25 chars");
    assert!(o.term.lock().unwrap().callbacks().clip.iter().any(|c| !c.is_empty()), "the command went to the clipboard path");
}

#[test]
fn ui_update_first_run_line_is_given_once() {
    let uw = UpdWorld::new(false); // no release: nothing else to say
    let o = uw.launch("upd5", 120, 30);
    o.wait_for("Auto-update is on. Ctrl-] u to change.");
    drop(o);
    let o2 = uw.launch("upd6", 120, 30);
    o2.wait_for("○ master");
    std::thread::sleep(Duration::from_millis(1200));
    assert!(!o2.text().contains("Auto-update is on"), "{}", o2.text());
}

#[test]
fn ui_update_dev_build_has_no_chip_and_no_u_overlay_noise() {
    // the cargo-built binary, no test API: the updater is off, the chip never shows, u says so
    let mut o = Outer::launch("upd7", 100, 30, &[]);
    o.wait_for("○ master");
    std::thread::sleep(Duration::from_millis(500));
    assert!(!last_line(&o).contains('↻') && !last_line(&o).contains('↑'));
    open_update_overlay(&mut o);
    let t = o.text();
    assert!(t.contains("off: this binary was not built by the release workflow"), "{t}");
    assert!(!t.contains("[c] check now") && t.contains("[a] turn auto-update off"), "{t}");
}

// ---- state dots: a coloured glyph on the bar's own background, busy spins, a dialog blinks -------------------------------------------

/// One look at the dot of the pane header of `name` ("● name  state"): glyph, reverse video, the colours the terminal was told to use,
/// and the column of the name (it must never move).
#[derive(Debug, PartialEq)]
struct Dot {
    glyph: String,
    inverse: bool,
    fg: vt100::Color,
    bg: vt100::Color,
    name_col: u16,
}

impl Dot {
    /// The colour the glyph is seen in: in reverse video the terminal is told it as the foreground, which it shows as the cell's background.
    fn color(&self) -> vt100::Color {
        if self.inverse { self.bg } else { self.fg }
    }

    /// The other colour of the cell is the terminal's own: the dot paints no block.
    fn no_block(&self) -> bool {
        (if self.inverse { self.fg } else { self.bg }) == vt100::Color::Default
    }
}

fn dot_of(o: &Outer, name: &str) -> Option<Dot> {
    let t = o.term.lock().unwrap();
    let s = t.screen();
    let (rows, cols) = (s.size().0.get(), s.size().1.get());
    let want: Vec<String> = format!("{name}  ").chars().map(String::from).collect();
    let text = |r: u16, c: u16| s.cell(r, c).map_or(String::new(), |c| if c.contents().is_empty() { " ".into() } else { c.contents().to_string() });
    let (row, at) = (0..rows).flat_map(|r| (2..cols).map(move |c| (r, c))).find(|&(r, c)| want.iter().enumerate().all(|(k, ch)| text(r, c + k as u16) == *ch))?;
    let c = s.cell(row, at - 2)?;
    Some(Dot { glyph: c.contents().to_string(), inverse: c.inverse(), fg: c.fgcolor(), bg: c.bgcolor(), name_col: at })
}

/// The dot of the master's entry of the status bar, and its row.
fn bar_dot_at(o: &Outer) -> Option<(u16, Dot)> {
    let t = o.term.lock().unwrap();
    let s = t.screen();
    let (rows, cols) = (s.size().0.get(), s.size().1.get());
    let line = |r: u16| -> String { (0..cols).map(|c| s.cell(r, c).map_or(' ', |c| c.contents().chars().next().unwrap_or(' '))).collect() };
    let (row, at) = (0..rows).rev().map(|r| (r, line(r))).find(|(_, l)| l.contains("prefix: ")).and_then(|(r, l)| l.find("master").map(|b| (r, l[..b].chars().count() as u16)))?;
    let c = s.cell(row, at.checked_sub(1)?)?;
    Some((row, Dot { glyph: c.contents().to_string(), inverse: c.inverse(), fg: c.fgcolor(), bg: c.bgcolor(), name_col: at }))
}

fn bar_dot(o: &Outer) -> Option<Dot> {
    bar_dot_at(o).map(|d| d.1)
}

fn dot_samples(o: &Outer, name: &str, n: usize, gap_ms: u64) -> Vec<Dot> {
    (0..n)
        .map(|_| {
            std::thread::sleep(Duration::from_millis(gap_ms));
            // (a pane that was just opened or redrawn may not have its header yet)
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                match dot_of(o, name) {
                    Some(d) => break d,
                    None if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
                    None => panic!("no header of {name:?}:\n{}", o.frames()),
                }
            }
        })
        .collect()
}

/// What the fake claude of a worker saw and what the window knows about it: for a failure message (CI runs slower than a desk machine).
fn diag(c: &mut Ctl, name: &str) -> String {
    let read = |ext: &str| std::fs::read(c.dir.join(format!("{name}.{ext}"))).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let (raw, log) = (read("raw"), read("log"));
    let list = c.call(json!({"op": "list"}));
    format!("input the worker got: {raw:?}\nits log: {log}\nthe window's panes: {list}")
}

/// A worker that is in the middle of a turn.
fn busy_worker(o: &Outer, c: &mut Ctl, name: &str) {
    let p = c.worker(name, "idle", &[("FAKE_WORK_S", "120"), ("FAKE_ANIMATE", "1")]);
    o.wait(&format!("{name} idle"), |t| t.contains(&format!("○ {name}")));
    let r = c.call(json!({"op": "send", "pane": p, "text": "work"}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait(&format!("{name} busy"), |t| t.contains(&format!("● {name}")));
}

const DEFAULT: vt100::Color = vt100::Color::Default;
// the dot colours (ma-ui dots.rs): mid-tones of the 256-colour cube that read on a black and on a white background (never RGB, even on a true colour terminal).
const BUSY: vt100::Color = vt100::Color::Idx(130);
const IDLE: vt100::Color = vt100::Color::Idx(28);
const ASKS: vt100::Color = vt100::Color::Idx(161);

#[test]
fn ui_status_dots_are_coloured_glyphs_on_the_bar_and_a_busy_one_spins_in_place() {
    // Pass: no dot paints a block (reverse video with the state colour as the glyph's colour and the bar's own background), idle stays "○",
    // busy shows at least four different spinner frames within 1.5 s, and no name moves while it does.
    let o = Outer::launch("dots_busy", 120, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    busy_worker(&o, &mut c, "cy");
    let (busy, idle) = (dot_samples(&o, "cy", 30, 50), dot_samples(&o, "ana", 30, 50));
    let frames: std::collections::BTreeSet<&str> = busy.iter().map(|d| d.glyph.as_str()).collect();
    assert!(frames.len() >= 4 && frames.iter().all(|g| g.chars().all(|c| SPINNER.contains(&c))), "spinner frames over 1.5 s: {frames:?}\n{}", diag(&mut c, "cy"));
    for d in &busy {
        assert!(d.color() == BUSY && d.no_block(), "busy: an amber glyph, no block: {d:?}");
    }
    assert!(busy.iter().all(|d| d.name_col == busy[0].name_col), "the name does not move while the dot spins");
    for d in &idle {
        assert!(d.glyph == "○" && d.color() == IDLE && d.no_block(), "idle is still and green: {d:?}\n{}", o.frames());
    }
    assert!(idle.iter().all(|d| d.name_col == idle[0].name_col));
    // the bar: the master's dot is a glyph on the bar's own plain reverse video
    let (row, master) = bar_dot_at(&o).expect("the master's entry");
    assert_eq!((master.glyph.as_str(), master.inverse, master.fg, master.bg), ("○", true, DEFAULT, IDLE), "{master:?}\n{}", o.frames());
    let t = o.term.lock().unwrap();
    let name = t.screen().cell(row, master.name_col).unwrap();
    assert_eq!((name.inverse(), name.fgcolor(), name.bgcolor()), (true, DEFAULT, DEFAULT));
}

#[test]
fn ui_status_dot_of_a_dialog_blinks_between_lit_and_dimmed_without_moving() {
    let o = Outer::launch("dots_dialog", 120, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("dlg", "trust", &[]);
    o.wait_for("! dlg");
    let s = dot_samples(&o, "dlg", 40, 50);
    assert!(s.iter().all(|d| d.glyph == "!" && d.no_block() && d.name_col == s[0].name_col), "{s:?}");
    let lit = s.iter().filter(|d| d.color() == ASKS).count();
    let dim = s.iter().filter(|d| d.color() == DEFAULT).count();
    assert!(lit >= 5 && dim >= 5 && lit + dim == s.len(), "the dot blinks over 2 s: {lit} lit, {dim} dimmed, the rest {s:?}");
}

#[test]
fn ui_reduced_motion_keeps_the_dots_still_and_no_color_keeps_them_uncoloured() {
    let o = Outer::launch("dots_still", 120, 30, &[("MASTER_AGENT_REDUCE_MOTION", "1")]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    busy_worker(&o, &mut c, "cy");
    let s = dot_samples(&o, "cy", 24, 50);
    assert!(s.iter().all(|d| d.glyph == "●" && d.color() == BUSY && d.no_block()), "busy: still and lit: {s:?}\n{}", diag(&mut c, "cy"));
    c.worker("dlg", "trust", &[]);
    o.wait_for("! dlg");
    let s = dot_samples(&o, "dlg", 24, 50);
    assert!(s.iter().all(|d| d.glyph == "!" && d.color() == ASKS && d.no_block()), "dialog: still and lit: {s:?}");
    drop(o);
    let o = Outer::launch("dots_nocolor", 120, 30, &[("NO_COLOR", "1")]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    busy_worker(&o, &mut c, "cy");
    let s = dot_samples(&o, "cy", 30, 50);
    assert!(s.iter().all(|d| d.fg == DEFAULT && d.bg == DEFAULT), "no colour at all: {s:?}");
    assert!(s.iter().map(|d| d.glyph.as_str()).collect::<std::collections::BTreeSet<_>>().len() >= 4, "but it still spins");
}

#[test]
fn ui_an_idle_window_draws_no_animation_frames_and_a_busy_one_does() {
    let o = Outer::launch("dots_timer", 120, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    let frames_in = |o: &Outer, ms: u64| {
        let from = o.raw.lock().unwrap().len();
        std::thread::sleep(Duration::from_millis(ms));
        let raw = o.raw.lock().unwrap();
        let new = String::from_utf8_lossy(&raw[from..]).into_owned();
        (new.chars().filter(|c| SPINNER.contains(c)).count(), raw.len() - from)
    };
    let (idle_frames, idle_bytes) = frames_in(&o, 2000);
    assert_eq!(idle_frames, 0, "nothing is busy: no spinner frame is drawn");
    busy_worker(&o, &mut c, "cy");
    let (busy_frames, busy_bytes) = frames_in(&o, 2000);
    // (one dot, the pane header's: 20 frames at 10 a second, about 10 on a loaded CI runner; the pane's own repaints alone would be 4)
    assert!(busy_frames >= 6, "a busy worker is redrawn on the timer: {busy_frames} frames in 2 s ({busy_bytes} bytes)");
    assert!(idle_bytes * 3 < busy_bytes, "idle {idle_bytes} bytes in 2 s (only the age counters), busy {busy_bytes}");
}

/// Every "dot, space, name" on the outer screen whose dot passes `glyph` (a pane header or a card; the status bar has no space there):
/// how each cell is drawn.
fn dots_before(o: &Outer, name: &str, glyph: impl Fn(&str) -> bool) -> Vec<(bool, vt100::Color, vt100::Color)> {
    let t = o.term.lock().unwrap();
    let s = t.screen();
    let (rows, cols) = (s.size().0.get(), s.size().1.get());
    let want: Vec<String> = format!(" {name} ").chars().map(String::from).collect();
    let mut out = vec![];
    for r in 0..rows - 1 {
        // (a blank cell the window never had to write reads as "": the same blank)
        let cells: Vec<String> = (0..cols).map(|c| s.cell(r, c).map_or("", |c| c.contents())).map(|t| if t.is_empty() { " ".into() } else { t.into() }).collect();
        for i in 1..cols as usize {
            if cells[i..].starts_with(&want) && glyph(&cells[i - 1]) {
                let c = s.cell(r, i as u16 - 1).unwrap();
                out.push((c.inverse(), c.fgcolor(), c.bgcolor()));
            }
        }
    }
    out
}

#[test]
fn ui_dots_in_headers_and_cards_are_never_blocks_selected_or_not() {
    // Pass: wherever the dot of a worker is drawn (header, card, focused or not, selected card in reverse video) it is a glyph in the state
    // colour on the row's own background: a plain row has the default background, a reverse-video row shows the colour as the glyph's.
    let mut o = Outer::launch("dots_cards", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("cy", "idle", &[("FAKE_WORK_S", "120")]);
    c.worker("ana", "idle", &[]);
    o.wait("workers up", |t| t.contains("○ cy") && t.contains("○ ana"));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    let p = c.call(json!({"op": "send", "pane": 2, "text": "work"}));
    assert_eq!(p["ok"], true, "{p}");
    o.wait("cy busy", |t| t.contains("● cy"));
    let mut seen = std::collections::BTreeSet::new();
    for n in ["1", "2", "3", "2", "1"] {
        o.send(PREFIX);
        o.send(n.as_bytes());
        let busy = |g: &str| g == "●" || g.chars().all(|c| SPINNER.contains(&c));
        let idle = |g: &str| g == "○";
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(100));
            for (name, colour, glyph) in [("cy", BUSY, &busy as &dyn Fn(&str) -> bool), ("ana", IDLE, &idle)] {
                for (inverse, fg, bg) in dots_before(&o, name, glyph) {
                    if inverse {
                        assert_eq!((fg, bg), (DEFAULT, colour), "{name}: reverse video shows the colour as the glyph's, the row's own background behind it");
                    } else if matches!(bg, vt100::Color::Rgb(..)) {
                        // a card of the board has its own tint, and the glyph is one of the board's colours on it
                        assert!(matches!(fg, vt100::Color::Rgb(..)) && fg != bg, "{name}: {fg:?} on the card's {bg:?}");
                    } else {
                        assert_eq!((fg, bg), (colour, DEFAULT), "{name}: a plain row has the default background");
                    }
                    seen.insert((name, inverse));
                }
            }
        }
    }
    for want in [("cy", false), ("ana", false)] {
        assert!(seen.contains(&want), "never saw {want:?} (both kinds of worker): {seen:?}\n{}", o.frames());
    }
}

// ---- the status bar is clickable: the whole menu of the prefix key (docs/ui: status bar) ----------------------------------------------------

/// The clickable items of the status bar as the window says it drew them: (act, x, y, width).
fn bar_items(c: &mut Ctl) -> Vec<(String, u64, u64, u64)> {
    info(c)["bar"].as_array().unwrap().iter().map(|b| (b["act"].as_str().unwrap().to_string(), b["rect"]["x"].as_u64().unwrap(), b["rect"]["y"].as_u64().unwrap(), b["rect"]["w"].as_u64().unwrap())).collect()
}

/// The cells x..x+w of the outer screen's row y, as drawn.
fn cells_at(o: &Outer, x: u64, y: u64, w: u64) -> String {
    let t = o.term.lock().unwrap();
    (x..x + w).map(|c| t.screen().cell(y as u16, c as u16).map_or(String::new(), |c| c.contents().to_string())).map(|s| if s.is_empty() { " ".into() } else { s }).collect()
}

/// The cells x..x+w read `want` (the screen may trail the window's own report by a frame).
fn cells_are(o: &Outer, x: u64, y: u64, w: u64, want: &str) {
    until(&format!("cells {x}..{} of row {y} to read {want:?}", x + w), 10, || cells_at(o, x, y, w) == want);
}

fn mode_of(c: &mut Ctl) -> String {
    info(c)["mode"].as_str().unwrap().to_string()
}

/// Wait for the clickable item `act` and give its (x, y, width).
fn bar_item(c: &mut Ctl, act: &str) -> (u64, u64, u64) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(i) = bar_items(c).into_iter().find(|i| i.0 == act) {
            return (i.1, i.2, i.3);
        }
        assert!(Instant::now() < end, "{act} is not a bar item: {:?}", bar_items(c));
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn ui_status_bar_master_and_next_reach_every_session_in_every_layout_and_width() {
    // Pass: in the grid, the dashboard, fullscreen, and at 90 and 60 columns, a click on "Tab next" goes on to the next session and a click on the
    // master's entry comes back to the master: every session the bar used to list is still one click or more away.
    let mut o = Outer::launch("bar_next", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let names = ["ana", "bob", "cy"];
    let workers = spawn_workers(&mut c, &names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
    o.wait("workers up", |t| names.iter().all(|n| t.contains(n)));
    let master = info(&mut c)["focus"].as_u64().unwrap();
    for (what, cols, rows) in [("grid", 160, 40), ("zoom", 160, 40), ("narrow 90", 90, 30), ("narrow 60", 60, 24)] {
        o.resize(cols, rows);
        wait_info(&mut c, "resized", |i| i["cols"] == json!(cols));
        if info(&mut c)["zoom"].as_bool().unwrap() != (what == "zoom") {
            let focus = info(&mut c)["focus"].clone();
            c.call(json!({"op": "layout", "action": "zoom", "pane": focus}));
            wait_info(&mut c, "zoom changed", |i| i["zoom"].as_bool().unwrap() == (what == "zoom"));
        }
        for want in workers.iter().chain([&master]) {
            let (x, y, _) = bar_item(&mut c, "next");
            cells_are(&o, x, y, 8, "Tab next");
            click(&mut o, x + 1, y);
            wait_info(&mut c, &format!("{what}: the next session is {want}"), |i| i["focus"] == json!(want));
        }
        let (x, y, _) = bar_item(&mut c, "next");
        click(&mut o, x, y);
        wait_info(&mut c, "a worker", |i| i["focus"] == json!(workers[0]));
        let (x, y, w) = bar_item(&mut c, &format!("focus:{master}"));
        cells_are(&o, x + 2, y, w - 2, if w == 10 { "○master " } else { "" });
        click(&mut o, x, y);
        wait_info(&mut c, &format!("{what}: the master's entry"), |i| i["focus"] == json!(master));
    }
}

#[test]
fn ui_status_bar_items_with_a_key_open_the_same_action_on_click() {
    // Pass: every entry of the menu is drawn where its hit area is, and a click does what prefix + the key does. The label (prefix: Ctrl-]) does nothing.
    let mut o = Outer::launch("bar_items", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("l [ grid ]");
    let by = |items: &[(String, u64, u64, u64)], act: &str| items.iter().find(|i| i.0 == act).cloned();
    for (act, text, mode) in [("quit", "q quit", "quit"), ("restart", "R restart", "restart"), ("help", "? help", "help"), ("menu:update", "u update", "update"), ("menu:notify", "b bell", "notify"), ("menu:account", "a account", "account")] {
        let (x, y, w) = bar_item(&mut c, act);
        cells_are(&o, x, y, w, text); // the hit area of each is exactly its text
        for at in [x + w - 1, x] {
            click(&mut o, at, y);
            wait_info(&mut c, &format!("{act} opened"), |i| i["mode"] == json!(mode));
            o.send(b"\x1b"); // closes each of them
            wait_info(&mut c, &format!("{act} closed"), |i| i["mode"] == json!("normal"));
        }
        // the cell just before and just after the text is not part of it
        for edge in [x.saturating_sub(1), x + w] {
            if !bar_items(&mut c).iter().any(|i| i.2 == y && edge >= i.1 && edge < i.1 + i.3) {
                click(&mut o, edge, y);
                std::thread::sleep(Duration::from_millis(150));
                assert_eq!(mode_of(&mut c), "normal", "{act}: the cell {edge} next to it does nothing");
            }
        }
    }
    // t: the transcript of the focused session ([ copy, ] key, p paste, m phone, r revive: the same dispatch, a banner or their box)
    let (x, y, _) = bar_item(&mut c, "copy");
    click(&mut o, x, y);
    wait_info(&mut c, "copy mode", |i| i["mode"] == json!("copy"));
    o.send(b"q");
    wait_info(&mut c, "copy closed", |i| i["mode"] == json!("normal"));
    let (x, y, _) = bar_item(&mut c, "paste");
    click(&mut o, x, y);
    o.wait_for("the register is empty");
    o.wait("the banner is gone", |t| !bar(t).is_empty());
    let (x, y, _) = bar_item(&mut c, "revive");
    click(&mut o, x, y);
    o.wait_for("r restarts the master pane when it has ended");
    o.wait("the banner is gone", |t| !bar(t).is_empty());
    let (x, y, _) = bar_item(&mut c, "column");
    click(&mut o, x, y);
    wait_info(&mut c, "column hidden", |i| i["column"] == json!(false));
    let (x, y, _) = bar_item(&mut c, "column");
    click(&mut o, x, y);
    wait_info(&mut c, "column shown", |i| i["column"] == json!(true));
    // s side: a click moves the master pane on to its next side, as prefix s does (four clicks: the whole round)
    for side in ["right", "top", "bottom", "left"] {
        let (x, y, w) = bar_item(&mut c, "master_side");
        cells_are(&o, x, y, w, "s side");
        click(&mut o, x, y);
        wait_info(&mut c, &format!("master {side}"), |i| i["master_at"] == side);
    }
    o.wait("the banner is gone", |t| t.contains("prefix:")); // ("master: left" covers the start of the bar for a while)
    // the layout chip and its "l" are the same click as l
    let (x, y, w) = bar_item(&mut c, "layout");
    cells_are(&o, x - 2, y, w + 2, "l [ grid ]");
    click(&mut o, x - 2, y);
    wait_info(&mut c, "dashboard", |i| i["arrange"] == json!("dashboard"));
    let (x, y, _) = bar_item(&mut c, "layout");
    click(&mut o, x + 1, y);
    wait_info(&mut c, "grid", |i| i["arrange"] == json!("grid"));
    // z full: fullscreen of the focused pane, then the same cells read "z back" and leave it
    c.call(json!({"op": "layout", "action": "focus", "pane": ana}));
    let (x, y, w) = bar_item(&mut c, "zoom");
    cells_are(&o, x, y, w, "z full");
    click(&mut o, x, y);
    wait_info(&mut c, "fullscreen", |i| i["zoom"] == json!(true));
    let (x, y, w) = bar_item(&mut c, "zoom");
    cells_are(&o, x, y, w, "z back");
    click(&mut o, x + 2, y);
    wait_info(&mut c, "back from fullscreen", |i| i["zoom"] == json!(false));
    // the label has no action
    let (x, y) = on_bar(&o, "prefix:");
    click(&mut o, x + 1, y);
    std::thread::sleep(Duration::from_millis(200));
    let i = info(&mut c);
    assert_eq!((i["mode"].as_str().unwrap(), i["zoom"].clone(), i["arrange"].as_str().unwrap()), ("normal", json!(false), "grid"));
    // a narrow window has every entry too, on more rows: the last of them still works
    o.resize(60, 24);
    wait_info(&mut c, "resized", |i| i["cols"] == json!(60));
    let items = loop {
        let items = bar_items(&mut c);
        if by(&items, "help").is_some_and(|h| h.2 == 23) && by(&items, "quit").is_some() {
            break items;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // (a narrow grid has no grid / dash chip: "l layout" is an entry of the menu)
    for act in ["next", "zoom", "menu:layout", "master_side", "column", "copy", "log", "paste", "send_prefix", "revive", "menu:update", "menu:phone", "menu:notify", "menu:account", "restart", "quit", "help"] {
        assert!(by(&items, act).is_some(), "{act} is missing at 60 columns: {items:?}");
    }
    let (_, x, y, w) = by(&items, "help").unwrap();
    cells_are(&o, x, y, w, "? help");
    click(&mut o, x, y);
    wait_info(&mut c, "help opened in a narrow bar", |i| i["mode"] == json!("help"));
}

/// Pass: while the workers are off the screen (fullscreen, the column hidden) one that waits for the user is named in the title of the pane that is
/// shown, and a click on it there brings it up. (The status bar no longer lists the workers.)
#[test]
fn ui_a_worker_off_screen_that_asks_is_named_in_the_pane_title_and_a_click_brings_it_up() {
    let mut o = Outer::launch("asking", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    let dlg = c.worker("dlg", "trust", &[]);
    o.wait("both panes", |t| t.contains("○ ana  idle") && t.contains("! dlg  trust"));
    let master = c.call(json!({"op": "list"}))["panes"][0]["pane"].as_u64().unwrap();
    for hide in ["zoom", "column_hide"] {
        c.call(json!({"op": "layout", "action": "focus", "pane": master}));
        c.call(json!({"op": "layout", "action": hide, "pane": master}));
        let t = o.wait("named in the title", |t| t.lines().next().is_some_and(|l| l.contains("!dlg(trust)")));
        let head = t.lines().next().unwrap();
        assert!(!head.contains("ana"), "only the one that asks: {head}");
        let x = head[..head.find("!dlg(trust)").unwrap()].chars().count() as u64;
        click(&mut o, x + 1, 0);
        wait_info(&mut c, &format!("{hide}: dlg is shown"), |i| i["focus"] == json!(dlg) && i["panes"].as_array().unwrap().iter().any(|p| p["pane"] == json!(dlg)));
        if info(&mut c)["zoom"] == json!(true) {
            c.call(json!({"op": "layout", "action": "zoom", "pane": dlg}));
            wait_info(&mut c, "split again", |i| i["zoom"] == json!(false));
        }
    }
}

/// The cells of the worker named outside the status bar, once it is drawn.
fn named_cell(c: &mut Ctl, pane: u64) -> (u64, u64) {
    let i = wait_info(c, "the worker is named", |i| i["names"].as_array().unwrap().iter().any(|n| n["pane"] == json!(pane)));
    let n = i["names"].as_array().unwrap().iter().find(|n| n["pane"] == json!(pane)).unwrap().clone();
    (n["rect"]["x"].as_u64().unwrap() + 1, n["rect"]["y"].as_u64().unwrap())
}

#[test]
fn ui_a_click_on_a_named_worker_with_the_column_hidden_puts_the_dashboard_on_its_card() {
    // Pass: dashboard, worker column hidden, a worker asks: one click on its name shows the board with that card selected, at 110 columns
    // (board behind a tab) and at 160 (board beside the master).
    for cols in [110u16, 160] {
        let mut o = Outer::launch(&format!("named_dash{cols}"), cols, 40, &[]);
        o.wait_for("○ master");
        let mut c = o.ctl();
        c.worker("ana", "idle", &[]);
        let dlg = c.worker("dlg", "trust", &[]);
        let master = c.call(json!({"op": "list"}))["panes"][0]["pane"].as_u64().unwrap();
        o.send(PREFIX);
        o.send(b"l");
        wait_info(&mut c, "the dashboard", |i| i["arrange"] == json!("dashboard"));
        c.call(json!({"op": "layout", "action": "focus", "pane": master}));
        o.send(PREFIX);
        o.send(b"c");
        wait_info(&mut c, "the column is hidden", |i| i["column"] == json!(false));
        let (x, y) = named_cell(&mut c, dlg);
        click(&mut o, x, y);
        wait_info(&mut c, &format!("{cols}: the board, on dlg"), |i| i["board_focus"] == json!(true) && i["cursor"] == json!({"kind": "worker", "id": dlg}) && !i["board"].is_null() && i["focus"] == json!(dlg));
    }
}

#[test]
fn ui_a_click_on_a_named_worker_at_the_home_screen_of_the_dashboard_shows_it() {
    // Pass: the master's claude is gone (home screen) and the arrangement is the dashboard: there is no board, so a click on the name of a worker
    // that asks shows it fullscreen.
    let mut o = home_window("named_home", &[("a", "true")], &[]);
    let mut c = o.ctl();
    let dlg = c.worker("dlg", "trust", &[]);
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "the dashboard", |i| i["arrange"] == json!("dashboard"));
    let (x, y) = named_cell(&mut c, dlg);
    click(&mut o, x, y);
    wait_info(&mut c, "dlg is shown", |i| i["focus"] == json!(dlg) && i["panes"].as_array().unwrap().iter().any(|p| p["pane"] == json!(dlg)));
}

#[test]
fn ui_the_prefix_indicator_shows_while_a_banner_is_up() {
    // Pass: with a banner over the start of the bar, prefix shows "PREFIX" and the whole menu; the banner is back after the key.
    let mut o = Outer::launch("prefix_banner", 90, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(PREFIX);
    o.send(b"l");
    o.wait("the dashboard", |t| t.lines().last().unwrap_or("").trim_end().ends_with("[ dash ]"));
    o.send(PREFIX);
    o.send(b"l");
    o.wait("the banner", |t| t.contains("layout: grid"));
    o.send(PREFIX);
    o.wait("the prefix indicator", |t| t.contains("PREFIX: Ctrl-]"));
    o.send(b"\t");
    // (the banner lasts 4 s: it is back only if the indicator showed while it was up)
    o.wait("the banner again", |t| t.contains("layout: grid") && !t.contains("PREFIX"));
}

#[test]
fn ui_a_worker_whose_tab_is_scrolled_away_is_named_on_the_narrow_tab_bar_when_it_asks() {
    // Pass: 60 columns, more workers than tabs fit, the focus on the last and the first one asks: its name is on the tab row, beside the focused
    // tab, and a click brings it up.
    let mut o = Outer::launch("named_tabs", 60, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let dlg = c.worker("dlg", "trust", &[]);
    let others: Vec<u64> = (1..=6).map(|n| c.worker(&format!("worker-{n}"), "idle", &[])).collect();
    let last = *others.last().unwrap();
    c.call(json!({"op": "layout", "action": "focus", "pane": last}));
    let t = o.wait("named on the tab row", |t| t.lines().next().is_some_and(|l| l.contains("!dlg(trust)") && l.contains("worker-6")));
    assert!(t.lines().next().unwrap().contains('‹'), "the tabs are windowed: {t}");
    let (x, y) = named_cell(&mut c, dlg);
    click(&mut o, x, y);
    wait_info(&mut c, "dlg is shown", |i| i["focus"] == json!(dlg));
}

#[test]
fn ui_status_bar_has_no_hit_areas_where_a_banner_covers_the_menu() {
    let mut o = Outer::launch("bar_banner", 90, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    let before = bar_items(&mut c);
    let top = before.iter().map(|i| i.2).min().unwrap();
    o.send(PREFIX);
    o.send(b"l"); // the dashboard fills a narrow window: no banner, the chip is there
    o.wait("the dashboard", |t| t.lines().last().unwrap_or("").trim_end().ends_with("[ dash ]"));
    o.send(PREFIX);
    o.send(b"l"); // back to the grid: narrow, "layout: grid (applies at 100+ columns)" takes the start of the bar for 4 s
    o.wait("the banner", |t| t.contains("layout: grid"));
    let len = "layout: grid (applies at 100+ columns)".len() as u64 + 1;
    let items = bar_items(&mut c);
    assert!(items.iter().all(|i| i.2 != top || i.1 >= len), "what the banner covers is not clickable: {items:?}");
    assert!(items.iter().any(|i| i.0 == "help"), "the rows under it are still there");
    let focus = info(&mut c)["focus"].clone();
    let (_, x, ..) = before.iter().find(|i| i.0 == "next").cloned().unwrap();
    click(&mut o, x + 1, top);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(info(&mut c)["focus"], focus, "a click on the banner does nothing (ana {ana})");
    o.wait("the menu is back", |t| !t.contains("layout: grid"));
    assert_eq!(bar_items(&mut c), before);
}

#[test]
fn ui_a_click_on_the_status_bar_never_reaches_the_pane_below() {
    // Pass: a pane that asked for mouse reports gets the click inside it (control), and not one byte for clicks, drags and wheel turns on every cell
    // of the status bar that is not a tab (the tabs and items act, and are not forwarded either).
    let mut o = Outer::launch("bar_sink", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let sink = o.dir.join("sink.bin");
    let script = format!("stty raw -echo; printf '\\033[?1000h\\033[?1006h'; echo sinkready; exec cat >> {}", sink.display());
    let r = c.call(json!({"op": "spawn", "name": "sink", "cwd": o.dir, "env": {"PATH": std::env::var("PATH").unwrap(), "HOME": std::env::var("HOME").unwrap()}, "argv": ["sh", "-c", script]}));
    assert_eq!(r["ok"], true, "{r}");
    let sink_id = r["pane"].as_u64().unwrap();
    // (the shell has run its stty and printf when its marker is on the screen: the window has seen the mode switch, and a click is a report from then on)
    o.wait_for("sinkready");
    let got = || std::fs::read(&sink).unwrap_or_default();
    c.call(json!({"op": "layout", "action": "focus", "pane": sink_id}));
    let i = wait_info(&mut c, "sink focused", |i| i["focus"] == json!(sink_id));
    let content = i["panes"].as_array().unwrap().iter().find(|p| p["pane"] == json!(sink_id)).unwrap()["content"].clone();
    let (cx, cy) = (content["x"].as_u64().unwrap() + 2, content["y"].as_u64().unwrap() + 2);
    click(&mut o, cx, cy);
    // (press and release: the control is both reports, whole; the release comes a moment after the press)
    until("the click inside the pane is reported to it", 10, || got().last() == Some(&b'm'));
    let control = got();
    assert!(String::from_utf8_lossy(&control).contains("\x1b[<0;"), "an SGR report: {control:?}");
    // every cell of the bar that is no item: click, drag, wheel
    let (cols, y) = (i["cols"].as_u64().unwrap(), i["rows"].as_u64().unwrap() - 1);
    let items = bar_items(&mut c);
    let bare: Vec<u64> = (0..cols).filter(|x| !items.iter().any(|i| *x >= i.1 && *x < i.1 + i.3)).collect();
    assert!(bare.len() > 20, "cells without an action: {}", bare.len());
    for x in &bare {
        for b in [0, 32, 64, 65] {
            o.send(&mouse(b, *x as u16, y as u16, true));
            if b == 0 {
                o.send(&mouse(0, *x as u16, y as u16, false));
            }
            std::thread::sleep(Duration::from_millis(3)); // one event per read: a sequence cut at a read's end would be typed as keys
        }
    }
    // and the items, which act themselves ("] key" apart: sending the key to the pane is what it does)
    for item in items.iter().filter(|i| i.0 != "send_prefix") {
        // (what an entry did can move the others: its place is asked for again)
        c.call(json!({"op": "layout", "action": "focus", "pane": sink_id}));
        wait_info(&mut c, "sink focused again", |i| i["focus"] == json!(sink_id) && i["mode"] == json!("normal"));
        let Some(now) = bar_items(&mut c).into_iter().find(|i| i.0 == item.0) else { continue };
        click(&mut o, now.1 + now.3 / 2, now.2);
        // (a box opens when the window gets to the click: given 2 s, so that a busy machine does not leave it open for the next item)
        let end = Instant::now() + Duration::from_secs(2);
        let mut mode = mode_of(&mut c);
        while mode == "normal" && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
            mode = mode_of(&mut c);
        }
        if mode != "normal" {
            o.send(if mode == "copy" { b"q" } else { b"\x1b" }); // closes whatever opened (a key meant for the pane would show up in the sink)
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(got(), control, "not one byte of the bar's clicks, drags and wheel turns reached the pane");
}

// ---- dot colours: readable on a dark and on a light terminal, in the bar and on the selected card, at every colour depth -------------------------

/// sRGB of a colour the outer terminal was told to use; `default` is the theme's own colour for Default.
fn rgb_of(c: vt100::Color, default: (u8, u8, u8)) -> (u8, u8, u8) {
    const ANSI: [(u8, u8, u8); 16] = [(0, 0, 0), (205, 0, 0), (0, 205, 0), (205, 205, 0), (0, 0, 238), (205, 0, 205), (0, 205, 205), (229, 229, 229),
        (127, 127, 127), (255, 0, 0), (0, 255, 0), (255, 255, 0), (92, 92, 255), (255, 0, 255), (0, 255, 255), (255, 255, 255)];
    match c {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => (r, g, b),
        vt100::Color::Idx(i) if i < 16 => ANSI[i as usize],
        vt100::Color::Idx(i) if i < 232 => {
            let f = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            (f((i - 16) / 36), f((i - 16) / 6 % 6), f((i - 16) % 6))
        }
        vt100::Color::Idx(i) => (8 + 10 * (i - 232), 8 + 10 * (i - 232), 8 + 10 * (i - 232)),
    }
}

/// WCAG 2.x contrast ratio of two sRGB colours.
fn wcag(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
    let lum = |(r, g, b): (u8, u8, u8)| {
        let lin = |c: u8| {
            let c = c as f64 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[test]
fn ui_dot_colours_have_3_to_1_contrast_on_black_and_white_in_the_bar_and_the_selected_card() {
    // Pass: the busy, idle and asking dots as the outer terminal receives them (the status bar, a header, a plain card, the selected card) have at
    // least 3:1 against the cell's background on a black-on-white and on a white-on-black terminal, at every colour depth. A 16-colour terminal
    // keeps the colourless idle dot, and says which colours it was given.
    for (profile, busy) in [("full", vt100::Color::Idx(130)), ("256color", vt100::Color::Idx(130)), ("16color", vt100::Color::Idx(5))] {
        let mut o = Outer::launch(&format!("dots_contrast_{profile}"), 160, 40, &[("MASTER_AGENT_PROFILE", profile)]);
        o.wait_for("○ master");
        let mut c = o.ctl();
        busy_worker(&o, &mut c, "cy");
        let ana = c.worker("ana", "idle", &[]);
        let dlg = c.worker("dlg", "trust", &[]);
        o.wait("workers up", |t| t.contains("○ ana") && t.contains("! dlg"));
        c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
        wait_info(&mut c, "dashboard", |i| i["arrange"] == json!("dashboard"));
        let mut seen = std::collections::BTreeSet::new();
        let mut check = |what: &str, inverse: bool, fg: vt100::Color, bg: vt100::Color, seen: &mut std::collections::BTreeSet<String>| {
            for (theme, (tfg, tbg)) in [("black on white", ((0, 0, 0), (255, 255, 255))), ("white on black", ((255, 255, 255), (0, 0, 0)))] {
                let (f, b) = (rgb_of(fg, tfg), rgb_of(bg, tbg));
                let (glyph, behind) = if inverse { (b, f) } else { (f, b) };
                if fg == vt100::Color::Default && bg == vt100::Color::Default {
                    continue; // the terminal's own text colour (idle at 16 colours, a dialog's dimmed blink)
                }
                let ratio = wcag(glyph, behind);
                assert!(ratio >= 3.0, "{profile} {what} on a {theme} terminal: glyph {glyph:?} on {behind:?} is {ratio:.2}:1");
                seen.insert(format!("{what} inverse={inverse} {fg:?}/{bg:?}"));
            }
        };
        for focus in [1, ana, dlg, 2, ana, dlg] {
            c.call(json!({"op": "layout", "action": "focus", "pane": focus}));
            for _ in 0..8 {
                std::thread::sleep(Duration::from_millis(120));
                if let Some(d) = bar_dot(&o) {
                    check("status bar master", d.inverse, d.fg, d.bg, &mut seen);
                }
                for (name, glyph) in [("cy", &(|g: &str| g == "●" || g.chars().all(|c| SPINNER.contains(&c))) as &dyn Fn(&str) -> bool), ("ana", &|g: &str| g == "○"), ("dlg", &|g: &str| g == "!")] {
                    for (inverse, fg, bg) in dots_before(&o, name, glyph) {
                        check(&format!("{name} header/card"), inverse, fg, bg, &mut seen);
                    }
                }
            }
        }
        assert!(seen.iter().any(|s| s.starts_with("cy header/card") && (s.contains(&format!("{busy:?}")) || s.contains("Rgb(") || profile == "256color" && s.contains("Idx("))), "{profile}: the busy dot was given {busy:?}: {seen:#?}");
        assert!(seen.iter().any(|s| s.contains("cy header/card inverse=false")), "{profile}: a plain row was checked: {seen:#?}");
        assert!(seen.iter().any(|s| s.starts_with("dlg header/card")), "{profile}: the asking dot was checked");
        // (at 16 colours an idle dot is the terminal's own text colour: nothing to measure)
        assert!(profile == "16color" || seen.iter().any(|s| s.starts_with("status bar master inverse=true")), "{profile}: the bar's dot was checked: {seen:#?}");
    }
}

// ---- "Resume the last work" on the home screen (docs/restart/README.md) -------------------------------------------------------------------------------

fn now_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

/// A folder of its own that outlives every window started in it (the saved state and the notes are keyed by it), the commands file, the saved-state
/// folder, and a stand-in $SHELL: one that only records what it is asked to run (exec: false), or records it and runs it, so the fake claude starts.
struct Rx {
    fx: Fx,
    proj: PathBuf,
}

impl Rx {
    fn new(name: &str, exec: bool) -> Rx {
        let fx = Fx::new(&format!("rx-{name}"));
        let proj = fx.dir.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&proj).status().unwrap().success()); // the notes live in the project's repository
        let run = if exec { "[ \"$1\" = -ic ] && exec sh -c \"$2\"\n" } else { "" };
        stub(fx.dir.join("myshell"), format!("#!/bin/sh\necho \"$* | $PWD\" >> {}/runs.txt\n{run}", fx.dir.display()));
        std::fs::create_dir_all(fx.dir.join("cfg")).unwrap();
        Rx { proj: std::fs::canonicalize(&proj).unwrap(), fx }
    }

    fn state_dir(&self) -> PathBuf {
        self.fx.dir.join("state")
    }

    /// the saved-state file of a folder: the key is "<folder name>-<fnv1a64 of the path>" (resume.rs; the first test that makes a real window write it checks this copy)
    fn file_of(&self, folder: &Path) -> PathBuf {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in folder.to_string_lossy().bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100000001b3);
        }
        let name: String = folder.file_name().unwrap().to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(40).collect();
        self.state_dir().join(format!("resume-{name}-{h:016x}.json"))
    }

    /// A saved state as an earlier window would have left it (workers only by name: the notes know nothing of them).
    fn plant(&self, folder: &Path, at: u64, sid: Option<&str>, line: Option<&str>, workers: &[&str], owner: Option<(u32, &str)>) -> PathBuf {
        let ws: Vec<Value> = workers.iter().enumerate().map(|(i, n)| json!({"name": n, "cwd": format!("/w/{n}"), "sid": format!("W-{n}"), "pane": i + 2, "state": "alive", "backend": "tui"})).collect();
        let v = json!({"v": 1, "at": at, "master": {"sid": sid, "line": line, "busy": false, "draft": false}, "folder": folder, "workers": ws,
                       "owner": owner.map(|(pid, sock)| json!({"pid": pid, "sock": sock}))});
        let p = self.file_of(folder);
        std::fs::create_dir_all(self.state_dir()).unwrap();
        std::fs::write(&p, v.to_string()).unwrap();
        p
    }

    fn saved(&self) -> Option<Value> {
        serde_json::from_str(&std::fs::read_to_string(self.file_of(&self.proj)).ok()?).ok()
    }

    fn launch(&self, tag: &str, cols: u16, rows: u16) -> Outer {
        self.launch_in(&self.proj, tag, cols, rows)
    }

    fn launch_env(&self, tag: &str, cols: u16, rows: u16, extra: &[(&str, &str)]) -> Outer {
        self.launch_full(&self.proj, tag, cols, rows, extra)
    }

    fn launch_in(&self, folder: &Path, tag: &str, cols: u16, rows: u16) -> Outer {
        self.launch_full(folder, tag, cols, rows, &[])
    }

    fn launch_full(&self, folder: &Path, tag: &str, cols: u16, rows: u16, extra: &[(&str, &str)]) -> Outer {
        let d = format!("/tmp/ma-ui-{}-{}-{tag}", std::process::id(), self.fx.name);
        let path = format!("{d}:{}/bin:{}", self.fx.dir.display(), std::env::var("PATH").unwrap());
        let (shell, cfg) = (self.fx.dir.join("myshell").display().to_string(), self.fx.cfg().display().to_string());
        let (state, argv, sessions, cfgdir, home, bridge, cwd) = (
            self.state_dir().display().to_string(),
            format!("{d}/argv.log"),
            self.fx.dir.join("sessions").display().to_string(),
            self.fx.dir.join("cfg").display().to_string(),
            self.fx.dir.join("home").display().to_string(),
            format!("{d}/claude"),
            folder.display().to_string(),
        );
        let mut env = vec![("PATH", path.as_str()), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_STATE_DIR", &state), ("FAKE_SOURCE", ""), ("FAKE_ARGV", &argv),
                           ("FAKE_SESSIONS", &sessions), ("FAKE_CFG_DIR", &cfgdir), ("FAKE_BUSY_FOOTER", "1"), ("HOME", &home), ("BRIDGE_CLAUDE", &bridge), ("MA_TEST_CWD", &cwd)];
        env.extend_from_slice(extra);
        let o = Outer::launch_with(&format!("{}-{tag}", self.fx.name), cols, rows, &env, false);
        // (at 40x15 the menu of the status bar leaves no room for the hint line: the box's last row says the screen is up)
        o.wait_for(if rows > 15 { HOME } else { "▸ " });
        o
    }

    fn worker_cfg(&self, name: &str, mode: &str, work_s: u32) {
        std::fs::write(self.fx.dir.join(format!("cfg/{name}.json")), json!({"mode": mode, "work_s": work_s}).to_string()).unwrap();
    }
}

fn worker_names(v: &Value) -> Vec<String> {
    v["workers"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect()
}

/// the saved state satisfies pred, within 30 s (the whole suite loads the machine)
fn saved_until(rx: &Rx, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let last = rx.saved().unwrap_or(Value::Null);
        if !last.is_null() && pred(&last) {
            return last;
        }
        assert!(Instant::now() < end, "timeout waiting for {what}; the saved state is:\n{last:#}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn rx_worker(c: &mut Ctl, rx: &Rx, name: &str, brief: &str) -> String {
    let cwd = rx.proj.join(name);
    std::fs::create_dir_all(&cwd).unwrap();
    let started = tool_call(c, "worker_start", json!({"name": name, "cwd": cwd, "brief": brief}));
    started.lines().find(|l| l.starts_with("STARTED\t")).unwrap().split('\t').nth(2).unwrap().to_string()
}

/// Pass: with saved work in the folder, "Resume the last work" is the first row and selected, with what it holds and how long ago it was saved; every
/// choice the home screen had still works next to it (the number keys, arrows and Enter, a click, ctrl+o, ctrl+n, ctrl+e, ctrl+d, ctrl+q); choosing it runs the
/// saved command with --resume, and the row is gone once a window has the work.
#[test]
fn ui_home_offers_the_last_work_first_and_every_other_choice_still_works() {
    let rx = Rx::new("offer", false);
    rx.fx.config(THREE);
    rx.plant(&rx.proj, now_s() - 3 * 86_400 - 100, Some("S-ONE"), Some("claude"), &["ana", "bob"], None);
    for (cols, rows) in [(100u16, 30u16), (60, 20), (40, 15)] {
        let mut o = rx.launch(&format!("snap{cols}"), cols, rows);
        let t = snap(&o);
        assert!(t.contains("▸ Resume the last work"), "first and selected:\n{t}");
        assert!(t.lines().position(|l| l.contains("Resume the last work")) < t.lines().position(|l| l.contains("claude-standard")), "{t}");
        still(&o);
        insta::assert_snapshot!(format!("home_resume_{cols}x{rows}"), snap(&o));
        let _ = o.child.kill();
    }
    let mut o = rx.launch("a", 100, 30);
    let t = o.text();
    assert!(t.contains("saved 3 days ago · master + 2 workers"), "{t}");
    // the number keys still mean the saved commands (not the rows below the new one)
    o.send(b"3");
    let runs = rx.fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-sub claude | "), "{runs:?}");
    assert!(o.text().contains("▸ Resume the last work"), "a window with no claude yet does not have the work: the row stays:\n{}", o.text());
    // arrows and Enter: one down from the first row is the first saved command
    o.send(DOWN);
    o.wait_for("▸ claude  ");
    o.send(b"\r");
    let runs = rx.fx.wait_runs(&o, 2);
    assert!(runs[1].starts_with("-ic claude | ") && !runs[1].contains("--resume"), "{runs:?}");
    // a click on a row
    let (y, x) = row_of(&o.text(), "claude-standard");
    o.send(&mouse(0, x + 2, y, true));
    o.send(&mouse(0, x + 2, y, false));
    let runs = rx.fx.wait_runs(&o, 3);
    assert!(runs[2].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-standard claude | "), "{runs:?}");
    // ctrl+o runs a one-off
    o.send(b"\x0f");
    o.wait_for("Run a one-off command");
    o.send(b"echo hi\r");
    let runs = rx.fx.wait_runs(&o, 4);
    assert!(runs[3].starts_with("-ic echo hi | "), "{runs:?}");
    // ctrl+n saves a new command, the offer is still first
    o.send(b"\x0e");
    o.wait_for("New command");
    o.send(b"mine\recho mine\r");
    o.wait_for("saved mine");
    assert!(rx.fx.cfg_text().contains("name = \"mine\"") && o.text().contains("Resume the last work"), "{}\n{}", rx.fx.cfg_text(), o.text());
    // ctrl+e and ctrl+d act on the selected saved command, not on the row above it
    o.send(b"\x1b[H"); // Home: the first row
    o.send(DOWN);
    o.send(DOWN);
    o.wait_for("▸ claude-standard");
    o.send(b"\x05");
    o.wait_for("Edit command");
    o.send(ESC);
    o.wait("the form closed", |t| !t.contains("Edit command"));
    o.send(b"\x04");
    o.wait_for("Delete claude-standard?");
    o.send(b"y");
    o.wait_for("deleted claude-standard");
    assert!(!rx.fx.cfg_text().contains("name = \"claude-standard\""), "{}", rx.fx.cfg_text());
    // r (and Enter on the first row) resume: the saved command, with the session
    o.send(b"r");
    let runs = rx.fx.wait_runs(&o, 5);
    assert!(runs[4].starts_with("-ic claude --resume S-ONE | "), "{runs:?}");
    // the window has the work now (it wrote the state under its own name): no row any more
    o.wait("no resume row", |t| t.contains(HOME) && !t.contains("Resume the last work"));
    assert!(rx.saved().unwrap()["owner"]["pid"].as_u64() == o.child.process_id().map(u64::from), "{}", rx.saved().unwrap());
    // ctrl+q still ends the window
    o.send(b"\x11");
    assert_eq!(o.exited(10), Some(0));
}

/// Pass: no row when there is nothing to resume here: no file, a state older than 14 days (13 days is still offered), one with no master session and
/// no worker, one of another folder, garbage, one that a live window owns (its pid exists and its socket answers; a dead socket or a gone pid do not count).
#[test]
fn ui_home_offers_nothing_without_fresh_unowned_saved_work_of_this_folder() {
    let rx = Rx::new("none", false);
    let now = now_s();
    let other = rx.fx.dir.join("other-folder");
    std::fs::create_dir_all(&other).unwrap();
    let live_sock = rx.fx.dir.join("live.sock");
    let _live = std::os::unix::net::UnixListener::bind(&live_sock).unwrap();
    let live_sock = live_sock.display().to_string();
    let me = std::process::id();
    let proj = rx.proj.clone();
    // (what is planted, whether the row shows)
    let cases: Vec<(&str, Box<dyn Fn()>, bool)> = vec![
        ("no file", Box::new(|| {}), false),
        ("fresh, nobody owns it", Box::new(|| { rx.plant(&proj, now - 60, Some("S"), Some("claude"), &["ana"], None); }), true),
        ("13 days old", Box::new(|| { rx.plant(&proj, now - 13 * 86_400, Some("S"), Some("claude"), &[], None); }), true),
        ("15 days old", Box::new(|| { rx.plant(&proj, now - 15 * 86_400, Some("S"), Some("claude"), &["ana"], None); }), false),
        ("nothing in it", Box::new(|| { rx.plant(&proj, now - 60, None, None, &[], None); }), false),
        ("one worker and no master session", Box::new(|| { rx.plant(&proj, now - 60, None, None, &["ana"], None); }), true),
        ("the state of another folder only", Box::new(|| { let _ = std::fs::remove_file(rx.file_of(&proj)); rx.plant(&other, now - 60, Some("S"), Some("claude"), &["ana"], None); }), false),
        ("another folder's content under this folder's file name", Box::new(|| { std::fs::copy(rx.file_of(&other), rx.file_of(&proj)).unwrap(); }), false),
        ("garbage", Box::new(|| { std::fs::write(rx.file_of(&proj), "{\"v\": 1, \"at\": 17").unwrap(); }), false),
        ("a live window owns it", Box::new(|| { rx.plant(&proj, now - 60, Some("S"), Some("claude"), &["ana"], Some((me, &live_sock))); }), false),
        ("its window's socket is gone (pid reused)", Box::new(|| { rx.plant(&proj, now - 60, Some("S"), Some("claude"), &["ana"], Some((me, "/tmp/ma-no-such.sock"))); }), true),
        ("its window's pid is gone", Box::new(|| { rx.plant(&proj, now - 60, Some("S"), Some("claude"), &["ana"], Some((4_000_000, &live_sock))); }), true),
    ];
    for (i, (what, plant, shows)) in cases.iter().enumerate() {
        plant();
        let mut o = rx.launch(&format!("c{i}"), 100, 30);
        let t = still(&o);
        assert_eq!(t.contains("Resume the last work"), *shows, "{what}:\n{t}");
        assert!(t.contains("▸ ") && t.contains("Quit"), "the home screen is the usual one: {what}\n{t}");
        assert_eq!(t.contains("▸ Resume the last work"), *shows, "{what}: when it shows it is the selected one");
        assert!(!rx.fx.dir.join("claude.ran").exists() && rx.fx.runs().is_empty(), "showing the row runs nothing: {what}");
        let _ = o.child.kill();
    }
}

/// Pass: two folders never mix. Each has its own file; a window in one sees only its own saved work, and a window that starts something in one leaves the other's
/// file as it was.
#[test]
fn ui_two_folders_never_mix_their_saved_work() {
    let rx = Rx::new("two", true);
    let b = rx.fx.dir.join("proj-b");
    std::fs::create_dir_all(&b).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&b).status().unwrap().success());
    let b = std::fs::canonicalize(&b).unwrap();
    let now = now_s();
    let fa = rx.plant(&rx.proj, now - 600, Some("SA"), Some("claude"), &["ana"], None);
    let fb = rx.plant(&b, now - 7200, Some("SB"), Some("claude"), &["bob", "cy"], None);
    assert_ne!(fa, fb);
    let a_bytes = std::fs::read(&fa).unwrap();
    let mut o = rx.launch_in(&b, "b", 120, 30);
    let t = o.text();
    assert!(t.contains("saved 2 h ago · master + 2 workers") && !t.contains("10 min"), "folder B shows folder B's work:\n{t}");
    o.send(b"1"); // a fresh claude in B instead
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    let sid = wait_master_sid(&mut c);
    let v = {
        let mut v = Value::Null;
        until("B's state is the new session", 15, || {
            v = serde_json::from_str(&std::fs::read_to_string(&fb).unwrap()).unwrap_or(Value::Null);
            v["master"]["sid"] == json!(sid)
        });
        v
    };
    assert_eq!(v["folder"].as_str().map(PathBuf::from), Some(b.clone()));
    assert_eq!(std::fs::read(&fa).unwrap(), a_bytes, "folder A's file was not touched by a window in folder B");
    let _ = o.child.kill();
    let o2 = rx.launch("a", 120, 30);
    let t = o2.text();
    assert!(t.contains("saved 10 min ago · master + 1 worker"), "folder A shows folder A's work:\n{t}");
}

/// Pass: "Resume the last work" after a clean quit (prefix q, y): the master's session and the workers are saved while they still run, a worker in the
/// middle of a turn is saved as cut; the next window in the folder offers it; choosing it runs the saved command with --resume, resumes the workers under
/// their own session ids, types one "continue" into the cut one, and says so in a banner and to the master. The file is where the key says.
#[test]
fn ui_a_clean_quit_leaves_the_last_work_and_choosing_it_brings_everything_back() {
    let rx = Rx::new("quit", true);
    rx.worker_cfg("cy", "idle", 300);
    let mut o = rx.launch("a", 160, 40);
    o.send(b"\r");
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "quit test"}));
    let ana = rx_worker(&mut c, &rx, "ana", "hello ana");
    let cy = rx_worker(&mut c, &rx, "cy", "work on cy");
    o.wait("ana idle and cy busy", |t| t.contains("○ ana") && t.contains("● cy"));
    saved_until(&rx, "ana and cy saved, cy cut", |v| worker_names(v) == ["ana", "cy"] && v["workers"][1]["cut"].is_string());
    assert!(rx.file_of(&rx.proj).exists(), "the file is named by the folder's key");
    o.send(PREFIX);
    o.send(b"q");
    o.wait_for("quit?");
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    let saved = rx.saved().expect("a clean quit leaves the state");
    assert_eq!(worker_names(&saved), ["ana", "cy"]);
    assert!(saved["workers"][1]["cut"].is_string() && saved["workers"][0]["cut"].is_null(), "cy was in the middle of a turn when the window ended: {saved}");
    assert_eq!(saved["master"]["sid"], json!(msid));
    assert!(saved["owner"]["pid"].is_u64() && unsafe { libc::kill(saved["owner"]["pid"].as_i64().unwrap() as i32, 0) } != 0, "its window is gone: {saved}");
    drop(o);

    let mut o2 = rx.launch("b", 200, 40);
    let t = o2.text();
    assert!(t.contains("▸ Resume the last work") && t.contains("saved just now · master + 2 workers"), "{t}");
    o2.send(b"\r");
    o2.wait_for("resumed: master, workers: ana, cy; cut turns continued: cy");
    until("master, ana and cy started under their own sessions", 20, || {
        let mut ids = resume_ids(&argv_starts(&o2));
        ids.sort();
        let mut want = vec![msid.clone(), ana.clone(), cy.clone()];
        want.sort();
        ids == want
    });
    until("the one continue was typed", 20, || typed(&o2).iter().any(|t| t.1.starts_with("The window was closed unexpectedly")));
    std::thread::sleep(Duration::from_millis(1500));
    let log = typed(&o2);
    assert_eq!(log.iter().filter(|t| t.1.starts_with("The window was closed unexpectedly")).count(), 1, "{log:?}");
    assert!(log.iter().all(|t| t.1 != "work on cy" && t.1 != "hello ana"), "no earlier prompt is typed again: {log:?}");
    until("the master heard it", 20, || std::fs::read_to_string(o2.dir.join("master.log")).unwrap_or_default().lines().any(|l| l.contains("RESTARTED") && l.contains("resumed: master, workers: ana, cy")));
    let runs = rx.fx.runs();
    assert!(runs.last().unwrap().starts_with(&format!("-ic claude --resume {msid} | ")) && !runs[0].contains("--resume"), "{runs:?}");
    // the window has the work now: the state is its own again, and the row is gone when the master's claude ends and the home screen comes back
    saved_until(&rx, "the new window owns the state", |v| v["owner"]["pid"] == json!(o2.child.process_id().unwrap()) && worker_names(v) == ["ana", "cy"]);
    let mut c2 = o2.ctl();
    let msid2 = wait_master_sid(&mut c2);
    assert_eq!(msid2, msid, "the same master session");
    o2.send(b"/exit\r");
    o2.wait("the home screen is back without the row", |t| t.contains(HOME) && !t.contains("Resume the last work"));
}

/// Pass: the file follows what happens: a worker starts, is stopped, is resumed, its pane ends, the master's session changes, the master's command changes.
#[test]
fn ui_the_saved_state_follows_every_change_of_the_work() {
    let rx = Rx::new("follow", true);
    rx.fx.config("[[command]]\nname = \"claude\"\nline = \"claude\"\n\n[[command]]\nname = \"claude-b\"\nline = \"claude --model b\"\n");
    let relay = rx.fx.dir.display().to_string();
    let mut o = rx.launch_env("a", 160, 40, &[("FAKE_RELAY", &relay)]);
    assert!(rx.saved().is_none(), "the home screen alone saves nothing");
    o.send(b"\r");
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    let v = saved_until(&rx, "the master is saved", |v| v["master"]["sid"] == json!(msid));
    assert_eq!((v["master"]["line"].as_str(), worker_names(&v)), (Some("claude"), Vec::<String>::new()), "{v}");
    tool_call(&mut c, "master_start", json!({"title": "follow"}));
    rx_worker(&mut c, &rx, "ana", "hello ana");
    saved_until(&rx, "ana started", |v| worker_names(v) == ["ana"]);
    let bob = rx_worker(&mut c, &rx, "bob", "hello bob");
    saved_until(&rx, "bob started", |v| worker_names(v) == ["ana", "bob"]);
    tool_call(&mut c, "worker_stop", json!({"name": "bob", "summary": "did the job: all green"}));
    saved_until(&rx, "bob stopped: not in the state", |v| worker_names(v) == ["ana"]);
    let r = tool_call(&mut c, "worker_start", json!({"name": "bob", "resume": true}));
    assert!(r.contains(&bob), "{r}");
    saved_until(&rx, "bob resumed", |v| worker_names(v) == ["ana", "bob"]);
    let pane = c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().find(|p| p["name"] == "ana").unwrap()["pane"].as_u64().unwrap();
    let r = c.call(json!({"op": "kill", "pane": pane, "remove": false}));
    assert_eq!(r["ok"], true, "{r}");
    let v = saved_until(&rx, "ana's pane ended: saved as dead", |v| v["workers"][0]["state"] == "dead");
    assert_eq!(worker_names(&v), ["ana", "bob"], "a dead worker is still resumable");
    // the session of the master changes (a /clear): the new id. (A hook of the old session that is still on its way would take the id back, as a hook
    // of any session does; the fake claude goes on with its own id, a real one reports the new id from here on: so no turn of the master may be open)
    wait_master_quiet(&mut c);
    let new_session = json!({"id": 1, "op": "hook", "pane": 1, "event": "SessionStart", "payload": {"session_id": "NEW-MASTER-SID", "source": "clear"}});
    let r = from_pane(&rx.fx.dir, 1, &new_session);
    assert_eq!(r["ok"], true, "{r}");
    let submits = c.call(json!({"op": "state", "pane": 1}))["signals"]["submits"].as_u64().unwrap();
    // the workers' events wake the master 1.5 s or more after them, so a turn of the old session can still come and take the id back: say the new one again
    until("the new master session is saved", 30, || {
        if master_sid(&mut c).as_deref() != Some("NEW-MASTER-SID") {
            from_pane(&rx.fx.dir, 1, &new_session);
        }
        rx.saved().is_some_and(|v| v["master"]["sid"] == "NEW-MASTER-SID")
    });
    // the master's claude ends, the home screen is back: the session stays resumable; another command is chosen: its line is saved
    // (typed into a master that is writing the window's events, "/exit" would not be a line of its own; and an event typed after the exit would be typed
    // into the home screen and choose a command). The new session is an event of its own: the window gathers it for 1.5 s, then types it as a turn. The
    // master is quiet from before the hook, so wait_master_quiet alone returns before that turn has even started: wait for the turn, then for its end.
    until("the window typed the new session to the master", 30, || c.call(json!({"op": "state", "pane": 1}))["signals"]["submits"].as_u64().unwrap() > submits);
    wait_master_quiet(&mut c);
    o.send(b"/exit\r");
    o.wait_for(HOME);
    // the fake claude's own SessionEnd hook (its own id, not the injected one) may reach the window just before or after the injected id was saved: real claude
    // reports one id, so either is "the session"; what matters is that the session is still saved and was not dropped at the exit
    let kept = rx.saved().unwrap()["master"]["sid"].clone();
    assert!(kept == json!("NEW-MASTER-SID") || kept == json!(msid), "back at the home screen, the session is still the saved one: {kept}");
    o.send(b"2");
    o.wait_for("Claude Code");
    let mut sid3 = String::new();
    until("the second claude's own session id", 20, || {
        sid3 = master_sid(&mut c).unwrap_or_default();
        !sid3.is_empty() && sid3 != msid && sid3 != "NEW-MASTER-SID"
    });
    let v = saved_until(&rx, "the other command and its session", |v| v["master"]["sid"] == json!(sid3));
    assert_eq!(v["master"]["line"], "claude --model b");
}

/// Pass: a one-off command (typed at the home screen, maybe with a secret in it) is never written; the master's session is, so the window says it cannot start
/// the master again, and resumes the workers; no claude is started for the master.
#[test]
fn ui_a_one_off_command_is_never_written_and_the_workers_still_resume() {
    let rx = Rx::new("oneoff", true);
    let mut o = rx.launch("a", 160, 40);
    o.send(b"\x0f");
    o.wait_for("Run a one-off command");
    o.send(b"TOP_SECRET_TOKEN=abc123 claude\r");
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "one-off"}));
    let ana = rx_worker(&mut c, &rx, "ana", "hello ana");
    let v = saved_until(&rx, "ana and the master saved", |v| worker_names(v) == ["ana"] && v["master"]["sid"] == json!(msid));
    assert!(v["master"]["line"].is_null(), "{v}");
    let text = std::fs::read_to_string(rx.file_of(&rx.proj)).unwrap();
    assert!(!text.contains("TOP_SECRET_TOKEN") && !text.contains("abc123"), "{text}");
    o.send(PREFIX);
    o.send(b"q");
    o.wait_for("quit?");
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    let text = std::fs::read_to_string(rx.file_of(&rx.proj)).unwrap();
    assert!(!text.contains("TOP_SECRET_TOKEN") && !text.contains("abc123"), "the final state either: {text}");
    drop(o);
    let mut o2 = rx.launch("b", 160, 40);
    let t = o2.text();
    assert!(t.contains("saved just now · master (one-off) + 1 worker"), "{t}");
    let runs_before = rx.fx.runs().len();
    o2.send(b"\r");
    o2.wait_for("resumed workers: ana");
    until("ana resumed under its own session", 20, || resume_ids(&argv_starts(&o2)) == [ana.clone()]);
    assert_eq!(rx.fx.runs().len(), runs_before, "no command was run for the master");
    // the row is gone and the message says why the master is not back
    o2.wait("the home screen without the row, with the message", |t| t.contains(HOME) && !t.contains("Resume the last work") && t.contains("master: one-off, not kept"));
}

/// Pass: a restart keeps the work in the new process: no home screen in between, no "Resume" row, and the state is written by the new window.
#[test]
fn ui_a_restart_carries_the_saved_work_to_the_new_process() {
    let rx = Rx::new("restart", true);
    let mut o = rx.launch("a", 160, 40);
    o.send(b"\r");
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "restart"}));
    rx_worker(&mut c, &rx, "ana", "hello ana");
    o.wait("ana idle", |t| t.contains("○ ana"));
    let before = saved_until(&rx, "saved", |v| worker_names(v) == ["ana"]);
    let raw_at = o.raw.lock().unwrap().len();
    restart_now(&mut o);
    o.wait_for("restored 2/2");
    let shown = String::from_utf8_lossy(&o.raw.lock().unwrap()[raw_at..]).into_owned();
    assert!(!shown.contains("Resume the last work") && !shown.contains(HOME), "the restart does not go through the home screen");
    let mut c2 = o.ctl();
    assert_eq!(wait_master_sid(&mut c2), msid);
    let after = saved_until(&rx, "the new process writes the state", |v| v["at"].as_u64() >= before["at"].as_u64() && worker_names(v) == ["ana"] && v["master"]["sid"] == json!(msid));
    assert_eq!(after["master"]["line"], "claude", "the saved command is still the one that was chosen: {after}");
    // a second restart still finds the master (the choice file holds the plain command again)
    restart_now(&mut o);
    until("the master started a third time with --resume", 40, || resume_ids(&argv_starts(&o)).iter().filter(|s| **s == msid).count() == 2);
    // the master's claude ends: the home screen is back and the window itself has the work: no row
    let mut c3 = o.ctl();
    wait_master_sid(&mut c3);
    o.send(b"/exit\r");
    o.wait("home, no row", |t| t.contains(HOME) && !t.contains("Resume the last work"));
}

/// Pass: the quit itself writes the state, while the panes still run (the periodic look is set to ten minutes here, so only the quit can have written it).
#[test]
fn ui_quitting_writes_the_final_state_before_the_panes_end() {
    let rx = Rx::new("final", true);
    let mut o = rx.launch_env("a", 160, 40, &[("MASTER_AGENT_SAVE_EVERY_MS", "600000")]);
    o.send(b"\r");
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "final"}));
    let ana = rx_worker(&mut c, &rx, "ana", "hello ana");
    o.wait("ana idle", |t| t.contains("○ ana"));
    assert!(rx.saved().is_none(), "nothing has been written yet: the periodic look is ten minutes away");
    o.send(PREFIX);
    o.send(b"q");
    o.wait_for("quit?");
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    let saved = rx.saved().expect("the quit wrote the state");
    assert_eq!((saved["master"]["sid"].as_str(), saved["master"]["line"].as_str(), worker_names(&saved)), (Some(msid.as_str()), Some("claude"), vec!["ana".to_string()]));
    assert_eq!(saved["workers"][0]["sid"], json!(ana));
    assert_eq!(saved["workers"][0]["state"], "alive", "written before the pane was ended");
}

/// Pass: a window never overwrites the work another live window has: its own session in the same folder leaves that file as it was.
#[test]
fn ui_a_window_leaves_the_work_another_live_window_has_alone() {
    let rx = Rx::new("foreign", true);
    let sock = rx.fx.dir.join("other-window.sock");
    let _other = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let file = rx.plant(&rx.proj, now_s() - 60, Some("THEIRS"), Some("claude"), &["ana"], Some((std::process::id(), &sock.display().to_string())));
    let theirs = std::fs::read(&file).unwrap();
    let mut o = rx.launch("a", 160, 40);
    assert!(!o.text().contains("Resume the last work"), "a live window has it");
    o.send(b"\r");
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "foreign"}));
    rx_worker(&mut c, &rx, "bob", "hello bob");
    o.wait("bob idle", |t| t.contains("○ bob"));
    std::thread::sleep(Duration::from_millis(1500)); // several looks
    assert_eq!(std::fs::read(&file).unwrap(), theirs, "the other window's state is untouched");
    // it is the other window's no more once that is gone: the next look takes the file over
    drop(_other);
    std::fs::remove_file(&sock).unwrap();
    let v = saved_until(&rx, "this window takes the file over", |v| worker_names(v) == ["bob"]);
    assert_eq!(v["owner"]["pid"], json!(o.child.process_id().unwrap()));
}

// ---- the outer terminal stays raw (docs: a cooked outer tty = nothing typed reaches the window) -----------------------------------------------

fn private_dir(name: &str) -> String {
    format!("/tmp/ma-ui-{}-{name}/ma", std::process::id())
}

/// Pass: from the first byte the window writes, for every kind of terminal (one that answers the colour/keyboard queries, one that does not), the
/// outer terminal is raw and the window never had to put it back. (The probe turns raw mode on and off once before the window turns it on.)
#[test]
fn outer_tty_is_raw_from_startup_and_never_touched_for_every_kind_of_terminal() {
    for (name, kind) in [("silent", Term::Silent), ("legacy", Term::Legacy), ("kitty", Term::Kitty)] {
        let name = format!("tty-start-{name}");
        let o = Outer::launch_term(&name, 120, 30, &[("MASTER_AGENT_DIR", &private_dir(&name))], true, kind);
        o.wait_for("○ master");
        o.assert_untouched(&format!("after startup on a {name} terminal"));
    }
}

/// Pass: the home screen (its own process, on the pane's tty) runs a command, ends, and comes back; the outer terminal is raw all along.
#[test]
fn outer_tty_stays_raw_through_the_home_screen_and_a_command_that_runs_and_ends() {
    let fx = Fx::new("tty-home");
    fx.config(THREE);
    let (path, shell, cfg, dir) = (format!("{}/bin:{}", fx.dir.display(), std::env::var("PATH").unwrap()), fx.dir.join("myshell").display().to_string(), fx.cfg().display().to_string(), private_dir("tty-home-a"));
    let o = Outer::launch_with("tty-home-a", 100, 30, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &dir)], false);
    o.wait_for(HOME);
    o.assert_raw("on the home screen");
    let mut o = o;
    o.send(b"\r");
    fx.wait_runs(&o, 1);
    o.wait_for(HOME);
    o.assert_untouched("after a command ran and the home screen came back");
}

/// Pass: the window re-executes itself in place (same pid, same tty), twice: raw before, raw after each, never healed; keys still reach it.
#[test]
fn outer_tty_stays_raw_across_a_restart_exec_twice() {
    let mut o = restartable("tty-rexec", 120, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    o.assert_raw("before the restart");
    restart_now(&mut o);
    until("the master started a second time", 30, || argv_starts(&o).len() >= 2);
    o.wait_for("restored 1/1");
    o.assert_untouched("after the first restart");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    restart_now(&mut o);
    until("the master started a third time", 30, || argv_starts(&o).len() >= 3);
    o.wait("the master is idle again", |t| t.contains("○ master"));
    o.assert_untouched("after the second restart");
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
}

/// Pass: the updater (a fake GitHub, curl in a thread of the window) checks, installs, and checks again on request; the outer terminal stays raw.
#[test]
fn outer_tty_stays_raw_through_an_update_check_and_install() {
    let uw = UpdWorld::new(false);
    uw.publish();
    let mut o = uw.launch("tty-upd", 120, 30);
    o.wait_for("○ master");
    o.wait_for("Updated to v99.0.0. Restart to apply (Ctrl-] R).");
    open_update_overlay(&mut o);
    o.send(b"c");
    std::thread::sleep(Duration::from_millis(800));
    o.send(ESC);
    o.assert_untouched("after the update was checked and installed");
}

/// Pass: a pane whose program runs stty sane / stty cooked / reset (on its own tty, and on /dev/tty, which must be the pane's) changes only its own
/// tty: the pane really ends up cooked, the outer terminal is raw and untouched.
#[test]
fn outer_tty_stays_raw_when_a_pane_runs_stty_sane_stty_cooked_and_reset() {
    let o = restartable("tty-pane", 120, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let out = o.dir.join("pane-tty.txt");
    let script = format!("stty sane; stty cooked echo icanon icrnl isig; stty sane </dev/tty; reset </dev/tty >/dev/tty 2>&1; stty cooked </dev/tty; stty -a </dev/tty > {o}; echo done >> {o}; sleep 600", o = out.display());
    let r = c.call(json!({"op": "spawn", "name": "sty", "cwd": o.dir, "env": {"PATH": std::env::var("PATH").unwrap(), "HOME": std::env::var("HOME").unwrap(), "TERM": "xterm-256color"}, "argv": ["sh", "-c", script]}));
    assert_eq!(r["ok"], true, "{r}");
    until("the pane ran its stty commands", 30, || std::fs::read_to_string(&out).unwrap_or_default().ends_with("done\n"));
    let stty = std::fs::read_to_string(&out).unwrap();
    assert!(stty.split_whitespace().any(|w| w == "icanon") && stty.split_whitespace().any(|w| w == "echo"), "the pane's own tty is cooked (the commands did run on it): {stty}");
    o.assert_untouched("after a pane ran stty sane, stty cooked and reset");
}

/// Pass: the outer terminal is forced cooked (every flag the bug left: icanon echo isig iexten icrnl ixon); within 2 s it is raw again, the window
/// says so, the cause hint is in ui.log, and typed bytes (the prefix 0x1d, then R) reach the window.
#[test]
fn a_cooked_outer_tty_is_put_back_within_two_seconds_and_keys_reach_the_window_again() {
    let mut o = restartable("tty-heal", 120, 30, &[]);
    o.wait_for("○ master");
    o.assert_untouched("after startup");
    o.make_cooked();
    o.wait_raw(Duration::from_secs(2), "");
    o.wait_for("terminal had left raw mode (icanon echo isig iexten icrnl ixon): restored");
    let log = o.ui_log();
    assert!(log.contains("the outer terminal had left raw mode (icanon echo isig iexten icrnl ixon): raw mode put back"), "{log:?}");
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"x");
    o.wait("the box closed", |t| !t.contains("restart?"));
    assert!(o.exited(0).is_none());
}

/// Pass: a SIGCONT or a resize makes the window look at the outer terminal at once (not at the next one-second check): four tries at
/// different moments of the second, each raw again within 450 ms.
#[test]
fn sigcont_and_a_resize_put_a_cooked_outer_tty_back_at_once() {
    let mut o = restartable("tty-cont", 120, 30, &[]);
    o.wait_for("○ master");
    let pid = o.child.process_id().unwrap() as i32;
    for (i, how) in ["SIGCONT", "resize"].into_iter().cycle().take(8).enumerate() {
        std::thread::sleep(Duration::from_millis(230 * (i as u64 % 4) + 40));
        o.make_cooked();
        if how == "SIGCONT" {
            unsafe { libc::kill(pid, libc::SIGCONT) };
        } else {
            o.resize(121 + (i as u16 / 2) % 2, 30); // another width each time: an unchanged size sends no SIGWINCH
        }
        o.wait_raw(Duration::from_millis(450), &format!("after a {how} (try {i})"));
    }
    assert!(o.exited(0).is_none());
}


// ---- Done: a worker stopped with a summary stays a card, and the card opens an info box ------------------------------------------------

/// Where the focus of the window's master keeps its ended records (the notes folder of the window's project).
fn done_json(o: &Outer) -> PathBuf {
    let f = find_files(&o.dir, "focus.json");
    assert_eq!(f.len(), 1, "one focus in the notes: {f:?}");
    f[0].with_file_name("done.json")
}

fn tool_raw(c: &mut Ctl, name: &str, args: Value) -> (bool, String) {
    let r = c.call(json!({"op": "tool", "name": name, "args": args}));
    assert_eq!(r["ok"], true, "{name}: {r}");
    (r["is_error"] == true, r["text"].as_str().unwrap_or("").to_string())
}

fn rect_of(v: &Value) -> (u64, u64, u64, u64) {
    (v["x"].as_u64().unwrap(), v["y"].as_u64().unwrap(), v["w"].as_u64().unwrap(), v["h"].as_u64().unwrap())
}

/// The info box of an ended worker is open, drawn, and its rects are known.
fn wait_ended_box(c: &mut Ctl) -> Value {
    wait_info(c, "the ended worker's box", |i| i["mode"] == json!("ended") && i["ended_box"]["rect"]["w"].as_u64().unwrap_or(0) > 0)
}

/// "ended: 22:55 (3m ago)" is the one line of the box that depends on the clock: the same text (and width) whatever the time.
fn mask_ended(t: &str) -> String {
    t.lines()
        .map(|l| match (l.find("ended: "), l.find(" ago)")) {
            (Some(a), Some(b)) => {
                let (head, seg, tail) = (&l[..a], &l[a..b + 5], &l[b + 5..]);
                let masked = "ended: NN:NN (N ago)";
                format!("{head}{masked}{}{tail}", " ".repeat(seg.chars().count().saturating_sub(masked.chars().count())))
            }
            _ => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn ui_done_a_stop_needs_a_summary_and_the_card_opens_a_box_that_closes_with_esc_its_button_or_a_click_outside() {
    // Pass: worker_stop without a summary is refused and the worker runs on; with one, its pane is gone and a Done card with the summary's first
    // line stays; a click or Enter on the card opens a box with the whole summary, when and how it ended (no [ full ]: no pane); Esc, [ x ] and a
    // click outside each close it, a click inside it does not.
    let mut o = restorable("donesum", 120, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "done summary"}));
    start_worker(&mut c, &o, "ana", "hello ana");
    o.wait_for("○ ana");
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "ana idle on the board", |i| lane_cards(i, "Idle") == ["ana"]);
    let (err, text) = tool_raw(&mut c, "worker_stop", json!({"name": "ana"}));
    assert!(err && text.contains("summary"), "refused, and it says what to pass: {text}");
    std::thread::sleep(Duration::from_millis(1500));
    let i = info(&mut c);
    assert_eq!((lane_cards(&i, "Idle"), lane_cards(&i, "Done")), (vec!["ana".to_string()], Vec::<String>::new()), "a refused stop changes nothing: {i}");
    tool_call(&mut c, "worker_stop", json!({"name": "ana", "summary": "Fixed the parser.\nAll 12 tests pass."}));
    let i = wait_info(&mut c, "ana in Done", |i| lane_cards(i, "Done") == ["ana"] && lane_cards(i, "Idle").is_empty());
    assert!(!c.call(json!({"op": "list"})).to_string().contains("\"ana\""), "the pane is gone: only the record is left");
    // (the window's own copy drops the pane a moment after the daemon: until then the record is the card of an ended pane, which has [ full ])
    o.wait("the window dropped the pane", |t| !t.contains("○ ana") && t.contains("✓ ana"));
    let t = o.wait_for("Fixed the"); // (the lane is 13 cells wide: the first line is cut)
    assert!(t.contains("✓ ana") && !t.contains("All 12 tests pass.") && !t.contains("tests pass"), "the card shows the first line only:\n{t}");
    // a click opens the box
    let (x, y) = card_rect(&i, "ana");
    click(&mut o, x, y);
    let i = wait_ended_box(&mut c);
    // (the window drops its own copy of the pane a moment after the daemon does: until then the box has [ full ])
    wait_info(&mut c, "no pane, no [ full ]", |i| i["ended_box"]["full"].is_null());
    let t = o.wait_for("All 12 tests pass.");
    for want in ["ana", "ended: ", " ago)", "how:   stopped by the master", "Fixed the parser.", "[ x ]   Esc closes"] {
        assert!(t.contains(want), "{want:?} missing:\n{t}");
    }
    // a click inside the box (not on [ x ]) leaves it open
    let (bx, by, bw, bh) = rect_of(&i["ended_box"]["rect"]);
    click(&mut o, bx + bw - 3, by + bh - 2);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(info(&mut c)["mode"], json!("ended"), "a click inside does not close it");
    // Esc
    o.send(b"\x1b");
    wait_info(&mut c, "closed by Esc", |i| i["mode"] == json!("normal"));
    // Enter on the card (the cursor is on it, the board has the keys): the same box; its button
    o.send(b"\r");
    let i = wait_ended_box(&mut c);
    let (cx, cy, _, _) = rect_of(&i["ended_box"]["close"]);
    click(&mut o, cx + 1, cy);
    wait_info(&mut c, "closed by [ x ]", |i| i["mode"] == json!("normal"));
    // Space, and a click outside the box (on the master's pane)
    o.send(b" ");
    wait_ended_box(&mut c);
    click(&mut o, 3, 3);
    wait_info(&mut c, "closed by a click outside", |i| i["mode"] == json!("normal"));
    assert!(o.exited(0).is_none());
}

#[test]
fn ui_done_the_column_shows_the_ten_newest_ended_workers_records_included() {
    // Pass: a done.json of 12 records (the notes keep the 10 newest) and a pane that ended by itself are 11 ended workers: the 10 that ended last,
    // newest first (the pane first), and the one that is not shown is counted.
    let mut o = restorable("done10", 120, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "done ten"}));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    // r00 ended 1 minute ago, r01 2 minutes ... r11 12 minutes ago
    let recs: Vec<Value> = (0..12).map(|n| json!({"name": format!("r{n:02}"), "summary": format!("summary {n}"), "ended_ms": now - (n + 1) * 60_000, "how": "stopped", "status": null})).collect();
    // (the focus of the master exists after master_start; the file is the truth, as items.json is)
    write_items(&done_json(&o), &json!({"done": recs}).to_string());
    let pane = c.worker("fin", "idle", &[]);
    wait_info(&mut c, "the records shown and fin idle", |i| lane_cards(i, "Done").len() == 10 && lane_cards(i, "Idle") == ["fin"]);
    assert_eq!(c.call(json!({"op": "send", "pane": pane, "text": "/exit"}))["ok"], true);
    let i = wait_info(&mut c, "fin ended: the newest of 11", |i| lane_cards(i, "Done").first() == Some(&"fin".to_string()));
    let want: Vec<String> = ["fin"].into_iter().map(String::from).chain((0..9).map(|n| format!("r{n:02}"))).collect();
    assert_eq!(lane_cards(&i, "Done"), want, "{i}");
    assert_eq!((i["done_hidden"].clone(), lane_counts(&i)[4].1), (json!(1), 10), "the header counts what is shown: {i}");
    // a record without a summary (a hand edit) is a card, and its box says so
    write_items(&done_json(&o), &json!({"done": [{"name": "hand", "summary": "", "ended_ms": now, "how": "ended", "status": 3}]}).to_string());
    let i = wait_info(&mut c, "the hand-made record", |i| lane_cards(i, "Done").contains(&"hand".to_string()));
    let (x, y) = card_rect(&i, "hand");
    click(&mut o, x, y);
    wait_ended_box(&mut c);
    let t = o.wait_for("no summary");
    assert!(t.contains("exited by itself (status 3)"), "{t}");
}

#[test]
fn ui_done_the_card_and_its_summary_come_back_after_a_window_restart() {
    // Pass: the ended record is a file of the focus, so a restarted window (a new process, a new board) shows the same Done card and the same box.
    let mut o = restorable("donerestart", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "done restart"}));
    start_worker(&mut c, &o, "ana", "hello ana");
    start_worker(&mut c, &o, "bob", "hello bob");
    o.wait("both idle", |t| t.contains("○ ana") && t.contains("○ bob"));
    tool_call(&mut c, "worker_stop", json!({"name": "ana", "summary": "Fixed the parser.\nAll 12 tests pass."}));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "ana in Done", |i| lane_cards(i, "Done") == ["ana"]);
    assert!(done_json(&o).is_file());
    restart_now(&mut o);
    o.wait_for("restored 2/2");
    let mut c2 = o.ctl();
    c2.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    let i = wait_info(&mut c2, "the Done card of the old window", |i| lane_cards(i, "Done") == ["ana"] && lane_cards(i, "Idle") == ["bob"]);
    o.wait_for("Fixed the"); // (the lane is 13 cells wide)
    let (x, y) = card_rect(&i, "ana");
    click(&mut o, x, y);
    wait_ended_box(&mut c2);
    o.wait_for("All 12 tests pass.");
}


/// The scene of the Done snapshots: a master, an idle worker, two workers the master stopped with a summary (a two-line one and a long one) and a
/// pane that ended by itself: the Done column holds both kinds of card. Waits until the board and the master are still.
fn done_scene(o: &Outer, c: &mut Ctl) {
    o.wait_for("○ master");
    wait_master_sid(c);
    tool_call(c, "master_start", json!({"title": "done scene"}));
    for n in ["ana", "api", "web"] {
        start_worker(c, o, n, &format!("hello {n}"));
    }
    let fin = c.worker("fin", "idle", &[]);
    o.wait("panes up", |t| t.contains("○ ana") && t.contains("○ api") && t.contains("○ web") && t.contains("○ fin"));
    assert_eq!(c.call(json!({"op": "send", "pane": fin, "text": "/exit"}))["ok"], true);
    // (and the "fin ended" notice is gone: seconds pass before api ends, so the Done cards' order by end time is clear)
    o.wait("fin ended", |t| t.contains("✓ fin") && !bar(t).is_empty() && !bar(t).contains("fin ended"));
    tool_call(c, "worker_stop", json!({"name": "api", "summary": "Fixed the parser.\nAll 12 tests pass."}));
    std::thread::sleep(Duration::from_millis(1100)); // (web ended after api: the order of the cards is by the end time)
    tool_call(c, "worker_stop", json!({"name": "web", "summary": "Shipped 0.5 to the beta channel after the smoke run: login, upload and share all work; the upload retry still needs a look."}));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(c, "the scene", |i| lane_cards(i, "Done") == ["web", "api", "fin"] && lane_cards(i, "Idle") == ["ana"]);
    o.wait("the scene is still", |t| t.contains("○ master  idle") && t.contains("○ ana"));
}

/// Like `calm_dash` with an ended worker's box open: the clock's line masked, the master idle on a still screen.
fn calm_box(o: &Outer) -> String {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        wait_status_bar(o);
        o.settle();
        let s = mask_ended(&snap_dash(o));
        if bar(&s).contains("○master") {
            return s;
        }
        assert!(Instant::now() < end, "the master was never idle on a still screen:\n{s}");
    }
}

#[test]
fn ui_done_a_summary_opens_the_box_and_a_live_worker_or_a_pane_without_one_opens_the_quick_look() {
    // Pass: one board, three clicks: ana (live) and fin (ended by itself, no record) open the quick look (a popup, no box); api (stopped, a record)
    // opens the box (no popup). Each closes on its own and leaves the other mode untouched.
    let mut o = restorable("donetwo", 120, 40, &[]);
    let mut c = o.ctl();
    done_scene(&o, &mut c);
    for name in ["ana", "fin"] {
        let i = open_popup(&mut o, &mut c, name);
        assert_eq!((i["mode"].clone(), i["ended_box"].clone()), (json!("normal"), json!(null)), "{name}: the quick look, no box: {i}");
        o.send(PREFIX);
        o.send(b"x");
        wait_info(&mut c, "prefix x closes it", |i| i["popup"].is_null());
    }
    let (x, y) = card_rect(&info(&mut c), "api");
    click(&mut o, x, y);
    let i = wait_ended_box(&mut c);
    assert_eq!(i["popup"], json!(null), "the box, no quick look: {i}");
    o.send(b"\x1b");
    wait_info(&mut c, "the box closes", |i| i["mode"] == json!("normal"));
}

#[test]
fn ui_dashboard_board_is_there_with_no_worker_no_item_and_no_ended_worker() {
    // Pass: the dashboard arrangement of a window with only the master shows the board (five empty lanes) beside it, and a worker started
    // afterwards lands in Idle on that same board.
    let mut o = restorable("boardalways", 120, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    let i = wait_info(&mut c, "the empty board", |i| !i["board"].is_null());
    assert_eq!((i["arrange"].clone(), i["cards"].clone()), (json!("dashboard"), json!([])), "{i}");
    let t = o.wait_for("Done");
    for column in ["● Open items", "● Workers", "● Done", "No workers yet"] {
        assert!(t.contains(column), "{column:?} on the empty board:\n{t}");
    }
    tool_call(&mut c, "master_start", json!({"title": "empty board"}));
    start_worker(&mut c, &o, "ana", "hello ana");
    wait_info(&mut c, "ana on the board", |i| lane_cards(i, "Idle") == ["ana"]);
}

/// Pass: in the dashboard arrangement the board is not drawn while the master pane shows the home screen (no claude yet, or claude ended and the
/// home screen is back): at 80x24, 120x40 and 200x50 the home screen has the whole window; once a command is chosen the board is there, with no
/// worker and no item (as in ui_dashboard_board_is_there_with_no_worker_no_item_and_no_ended_worker), and when that claude exits it goes again.
#[test]
fn ui_dashboard_has_no_board_while_the_master_pane_is_at_the_home_screen() {
    const LANES: [&str; 3] = ["Open items", "● Workers", "● Done"];
    let home_only = |o: &Outer, c: &mut Ctl, cols: u16, what: &str| {
        let i = wait_info(c, what, |i| i["board"].is_null() && i["chip"].is_null() && i["panes"].as_array().is_some_and(|p| p.len() == 1));
        let t = o.wait_for(HOME);
        assert_eq!((i["arrange"].clone(), i["chip"].clone(), i["tabbed"].clone()), (json!("dashboard"), json!(null), json!(false)), "{what}: {i}");
        assert_eq!(i["panes"][0]["header"]["w"], json!(cols), "{what}: the home screen has the full width: {i}");
        for lane in LANES {
            assert!(!t.contains(lane), "{what}: {lane:?} lane on the home screen:\n{t}");
        }
    };
    let mut o = home_window("noboardhome", &[("plain", "claude")], &[]);
    let mut c = o.ctl();
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "the dashboard arrangement", |i| i["arrange"] == json!("dashboard"));
    for (cols, rows) in [(80, 24), (120, 40), (200, 50)] {
        o.resize(cols, rows);
        wait_info(&mut c, "resized", |i| i["cols"] == json!(cols) && i["rows"] == json!(rows));
        home_only(&o, &mut c, cols, &format!("home screen at {cols}x{rows}"));
        still(&o);
    }
    // a command is chosen: claude starts and the board is there beside it, idle at its prompt or not, with nothing on it
    o.resize(120, 40);
    wait_info(&mut c, "resized", |i| i["cols"] == json!(120) && i["rows"] == json!(40));
    o.send(b"\r");
    o.wait_for("Claude Code");
    let i = wait_info(&mut c, "the board beside claude", |i| !i["board"].is_null());
    assert_eq!(i["cards"], json!([]), "{i}");
    let t = o.wait("the lanes", |t| ["Open items", "● Workers", "● Done"].iter().all(|l| t.contains(l)));
    assert!(!t.contains(HOME), "{t}");
    o.wait("claude idle at its prompt", |t| t.contains("○ master"));
    wait_info(&mut c, "still the board", |i| !i["board"].is_null());
    // claude exits: the home screen is back, alone again
    o.send(b"/exit\r");
    o.wait("home again", |t| t.contains("no claude") && t.contains(HOME));
    home_only(&o, &mut c, 120, "home screen again after claude exited");
}

#[test]
fn ui_done_snapshots_80x24_120x40_200x50() {
    // Pass: the Done column with a card of a stopped worker (its summary's first line), a card of one that ended by itself, and the box of the stopped
    // one open over the board, at three sizes. Ages and the clock line of the box are masked.
    let mut o = restorable("donesnap", 120, 40, &[]);
    let mut c = o.ctl();
    done_scene(&o, &mut c);
    for (cols, rows) in [(120, 40), (80, 24), (200, 50)] {
        o.resize(cols, rows);
        wait_info(&mut c, "resized", |i| i["cols"] == json!(cols) && i["rows"] == json!(rows));
        if cols < 120 {
            o.send(PREFIX);
            o.send(b"\t");
            o.wait("the board", |t| t.contains("● Workers") && !t.contains("Claude Code"));
        }
        let board = calm_dash(&o);
        assert!(board.contains("✓ web") && board.contains("✓ api"), "{board}");
        insta::assert_snapshot!(format!("done_board_{cols}x{rows}"), board);
        let i = info(&mut c);
        let (x, y) = card_rect(&i, "web");
        click(&mut o, x, y);
        wait_ended_box(&mut c);
        let t = calm_box(&o);
        assert!(t.contains("Shipped 0.5") && t.contains("how:   stopped by the master"), "{t}");
        insta::assert_snapshot!(format!("done_box_{cols}x{rows}"), t);
        o.send(b"\x1b");
        wait_info(&mut c, "the box is closed", |i| i["mode"] == json!("normal"));
        if cols < 120 {
            o.send(PREFIX);
            o.send(b"1");
            o.wait("the master again", |t| t.contains("Claude Code") && !t.contains("● Workers"));
        }
    }
}

/// The runs of a card's age: "9s" is one column narrower than "10s" and the age is right-aligned, so the run starts a column later, and its masked text has
/// one space less. A scene that takes 10 s on a loaded machine (not 9) must give the run of the 9 s one.
fn mask_age_runs(styles: &str) -> String {
    styles
        .lines()
        .map(|l| {
            let (Some((head, text)), true) = (l.split_once(" \""), l.contains(" dim ")) else { return l.to_string() };
            // (a board card's age is a run of its own: two digits leave it one blank longer than one digit does)
            let (rest, mark) = match (text.strip_prefix("Ns \u{2502}"), text) {
                (Some(rest), _) => (rest, "│"),
                (None, "Ns \"") => ("\"", ""),
                _ => return l.to_string(),
            };
            let (row, cols) = (head[..2].trim(), head[3..10].trim().split_once('-'));
            let Some((c0, c1)) = cols.and_then(|(a, b)| Some((a.trim().parse::<usize>().ok()?, b.trim().parse::<usize>().ok()?))) else { return l.to_string() };
            let style = head[11..].trim();
            format!("{row:>2} {:>3}-{c1:<3} {style:<24} \"Ns{mark}{rest}", c0 + 1)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn ui_done_snapshot_16color() {
    // Pass: on a 16-colour terminal the Done cards and the open box draw only the 16 theme colours: a ✓ in green, the box in reverse video.
    let mut o = restorable("done16", 120, 40, &[("MASTER_AGENT_PROFILE", "16color"), ("MASTER_AGENT_REDUCE_MOTION", "1")]);
    let mut c = o.ctl();
    done_scene(&o, &mut c);
    o.resize(110, 30);
    wait_info(&mut c, "resized", |i| i["cols"] == json!(110) && i["rows"] == json!(30));
    o.send(PREFIX);
    o.send(b"\t");
    o.wait("the board", |t| t.contains("● Workers") && !t.contains("Claude Code"));
    let i = wait_info(&mut c, "the keyboard on the board", |i| i["board_focus"] == json!(true));
    let (x, y) = card_rect(&i, "api");
    click(&mut o, x, y);
    wait_ended_box(&mut c);
    let text = calm_box(&o);
    let styles = style_runs(&o);
    assert!(!styles.contains("rgb(") && !styles.contains("idx"), "only the 16 theme colours:\n{styles}");
    let raw = String::from_utf8_lossy(&o.raw.lock().unwrap()).to_string();
    assert!(!raw.contains("38;2;") && !raw.contains("48;2;"), "no RGB reached the terminal");
    assert!(styles.lines().any(|l| l.contains("\"✓") && l.contains("fg=2")), "the ✓ of a Done card is green:\n{styles}");
    insta::assert_snapshot!("done_box_16color", format!("{text}\n--- styles (row col-col style text) ---\n{}", dir_placeholder(&o, mask_ended(&mask_age_runs(&styles)))));
}


#[test]
fn ui_done_a_record_of_an_ended_pane_is_that_panes_card_and_full_opens_the_pane() {
    // Pass: a pane that ended and a record of the same name are one card (the pane is not drawn twice); its box has [ full ], which opens that pane
    // fullscreen (so does f); a pane that runs again hides the record.
    let mut o = restorable("donefull", 120, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "done full"}));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    let pane = c.worker("ghost", "idle", &[]);
    o.wait_for("○ ghost");
    assert_eq!(c.call(json!({"op": "send", "pane": pane, "text": "/exit"}))["ok"], true);
    wait_info(&mut c, "ghost ended", |i| lane_cards(i, "Done") == ["ghost"]);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    write_items(&done_json(&o), &json!({"done": [{"name": "ghost", "summary": "Gave up: the build never finished.", "ended_ms": now, "how": "stopped", "status": null}]}).to_string());
    let i = wait_info(&mut c, "the record is the card", |i| i["lanes"][4]["cards"][0]["kind"] == json!("ended"));
    assert_eq!((lane_cards(&i, "Done"), i["done_hidden"].clone()), (vec!["ghost".to_string()], json!(0)), "one card, not two: {i}");
    o.wait_for("Gave up: t"); // (the lane is 13 cells wide)
    let (x, y) = card_rect(&i, "ghost");
    click(&mut o, x, y);
    let i = wait_ended_box(&mut c);
    assert!(i["ended_box"]["full"].is_object(), "a pane of that name exists: [ full ]: {i}");
    o.wait_for("[ full ]  [ x ]");
    let (fx, fy, _, _) = rect_of(&i["ended_box"]["full"]);
    click(&mut o, fx + 1, fy);
    let j = wait_info(&mut c, "the pane fullscreen", |i| i["zoom"] == json!(true));
    assert_eq!((j["mode"].clone(), j["focus"].clone()), (json!("normal"), json!(pane)), "{j}");
    // back to the board, and f does the same
    o.send(PREFIX);
    o.send(b"z");
    wait_info(&mut c, "back on the board", |i| i["zoom"] == json!(false));
    let (x, y) = card_rect(&info(&mut c), "ghost");
    click(&mut o, x, y);
    wait_ended_box(&mut c);
    o.send(b"f");
    wait_info(&mut c, "f: the pane fullscreen", |i| i["zoom"] == json!(true) && i["mode"] == json!("normal"));
}

// ---- standalone prefix R, y: the panes are handed to a daemon -------------------------------------------------------------------------------

/// Kills what a handoff test leaves behind when it fails or ends: the adopted daemon (from daemon.json), the panes' children, any adopt process.
struct Leftovers(PathBuf, Vec<i64>);
impl Drop for Leftovers {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = std::fs::copy(self.0.join("ma/daemon.log"), "/tmp/ma-handoff-last-daemon.log");
        }
        if let Some(pid) = std::fs::read_to_string(self.0.join("ma/daemon.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v["pid"].as_i64()) {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
        for p in &self.1 {
            unsafe { libc::kill(*p as i32, libc::SIGKILL) };
        }
    }
}

fn children_of(pid: i64) -> Vec<i64> {
    let out = std::process::Command::new("pgrep").args(["-P", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse().ok()).collect()
}

fn proc_stat(pid: i64) -> String {
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn daemon_json(o: &Outer) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(o.dir.join("ma/daemon.json")).ok()?).ok()
}

fn screen_rows(c: &mut Ctl, pane: u64) -> String {
    c.call(json!({"op": "screen", "pane": pane, "lines": 200, "scrollback": true}))["rows"].as_array().unwrap().iter().map(|r| r.as_str().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

fn pane_state(c: &mut Ctl, name: &str) -> Value {
    c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().find(|p| p["name"] == name).cloned().unwrap_or(Value::Null)
}

fn type_into(c: &mut Ctl, pane: u64, s: &str) {
    use base64::Engine;
    let r = c.call(json!({"op": "input", "pane": pane, "data": base64::engine::general_purpose::STANDARD.encode(s)}));
    assert_eq!(r["ok"], true, "{r}");
}

/// Pass: standalone, prefix R then y: the window runs again (same pid) as a client of a new daemon (daemon.json, a pid that is not the window's),
/// and every pane keeps its pid and its tool subprocess, its screen and the unsent draft; the turn that was running goes on (no "continue" is
/// typed, nothing started again); hooks of the panes reach the daemon through the socket they were started with; a pane that ends after the
/// handoff has its exit status read; a second R then y is the attach-mode window restart (same daemon, same panes).
#[test]
fn standalone_r_y_hands_the_panes_to_a_daemon_and_they_keep_running() {
    let d = format!("/tmp/ma-ui-{}-hand1", std::process::id());
    let bridge = format!("{d}/claude");
    let mut o = restartable("hand1", 200, 40, &[("BRIDGE_CLAUDE", &bridge)]); // (wide: the status bar keeps one row when attach adds "d detach")
    let _left = Leftovers(PathBuf::from(&d), vec![]);
    o.wait_for("○ master");
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success());
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "handoff"}));
    tool_call(&mut c, "worker_start", json!({"name": "ana", "cwd": o.dir, "brief": "hello ana"}));
    o.wait("ana idle", |t| t.contains("○ ana"));
    // cy: a long turn that repaints all the time; bob: idle, for the hook after the handoff; the tool pane has a subprocess; two that end later
    let cy = c.worker("cy", "idle", &[("FAKE_WORK_S", "300"), ("FAKE_ANIMATE", "1")]);
    let bob = c.worker("bob", "idle", &[]);
    let r = c.call(json!({"op": "spawn", "name": "tools", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", "sleep 1000 & wait"]}));
    assert_eq!(r["ok"], true, "{r}");
    for (n, code) in [("clean", 0), ("crash", 3)] {
        let r = c.call(json!({"op": "spawn", "name": n, "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", format!("sleep 5; exit {code}")]}));
        assert_eq!(r["ok"], true, "{r}");
    }
    o.wait("cy and bob idle", |t| t.contains("○ cy") && t.contains("○ bob"));
    let r = c.call(json!({"op": "send", "pane": cy, "text": "work"}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("cy busy", |t| t.contains("● cy"));
    let ana = pane_id_of(&mut c, "ana");
    type_into(&mut c, ana, "unsent draft text");
    until("the draft shows", 10, || c.call(json!({"op": "state", "pane": ana}))["draft"] == true);
    // hooks keep coming through the restart: 150 of them, one every ~60 ms, from a pane's own process (the hook binary, as claude runs it)
    let spam = format!("for i in $(seq 1 150); do {} hook UserPromptSubmit </dev/null; sleep 0.03; done", env!("CARGO_BIN_EXE_master-agent"));
    let r = c.call(json!({"op": "spawn", "name": "spam", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", spam]}));
    assert_eq!(r["ok"], true, "{r}");
    let tools = pane_state(&mut c, "tools")["pid"].as_i64().unwrap();
    let mut sleeper = vec![];
    until("the tool process runs", 10, || {
        sleeper = children_of(tools);
        !sleeper.is_empty()
    });
    std::thread::sleep(Duration::from_millis(1500));
    let (win_pid, pids1, starts1) = (o.child.process_id().unwrap() as i64, pane_pids(&mut c), argv_starts(&o).len());
    let _left2 = Leftovers(PathBuf::from("/nonexistent"), sleeper.clone());
    // the master was woken with ana's STOPPED: its answer to that comes first, or the screen noted here is one of a turn under way
    until("the master answered ana's STOPPED", 60, || {
        let s = screen_rows(&mut c, 1);
        s.contains("answered") && !s.contains("Working")
    });
    let (master_screen, ana_screen) = (screen_rows(&mut c, 1), screen_rows(&mut c, ana));
    assert!(ana_screen.contains("unsent draft text"), "{ana_screen}");

    o.send(PREFIX);
    o.send(b"R");
    let t = o.wait_for("restart?");
    assert!(t.contains("panes keep running") && t.contains("e  restart everything"), "{t}");
    o.send(b"y");
    o.wait_for("handed to a daemon");

    let dj = daemon_json(&o).expect("daemon.json: the window is a client of a daemon now");
    let daemon = dj["pid"].as_i64().unwrap();
    assert_ne!(daemon, win_pid, "the daemon is a process of its own");
    assert!(pid_alive(daemon) && o.child.process_id().map(i64::from) == Some(win_pid), "the window is the same process (exec in place)");
    let mut c2 = o.ctl();
    assert_eq!(pane_pids(&mut c2), pids1, "every pane keeps its pid");
    assert!(sleeper.iter().all(|p| pid_alive(*p)), "the tool subprocess runs");
    assert_eq!(argv_starts(&o).len(), starts1, "no pane was started again");
    assert_eq!(screen_rows(&mut c2, 1), master_screen, "the master's screen is as it was");
    let ana_now = screen_rows(&mut c2, ana);
    assert!(ana_now.contains("unsent draft text") && c2.call(json!({"op": "state", "pane": ana}))["draft"] == true, "the draft is still there:\n{ana_now}");
    let cy_state = c2.call(json!({"op": "state", "pane": cy}));
    assert_eq!(cy_state["ui"], "busy", "cy's turn goes on: {cy_state}");
    until("cy still repaints (its output reaches the daemon)", 5, || c2.call(json!({"op": "state", "pane": cy}))["signals"]["quiet_ms"].as_u64().unwrap() < 900);
    assert!(!std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default().contains("The window restarted"), "no 'continue' was typed");
    // hooks come through the socket the panes were started with (served by the daemon now)
    let stops = c2.call(json!({"op": "state", "pane": bob}))["signals"]["stops"].as_u64().unwrap();
    let r = c2.call(json!({"op": "send", "pane": bob, "text": "hi bob"}));
    assert_eq!(r["ok"], true, "{r}");
    until("bob's Stop hook reached the daemon", 20, || c2.call(json!({"op": "state", "pane": bob}))["signals"]["stops"].as_u64().unwrap() > stops);
    // the tool layer (ctl, MCP) is the daemon's: the worker tools see the worker
    let status = tool_call(&mut c2, "master_status", json!({}));
    assert!(status.contains("CLI_WORKER\tana\talive\ttui"), "{status}");
    // what is typed in the window reaches the pane through the daemon
    type_into(&mut c2, ana, "!");
    o.wait("the new window shows the pane's new output", |t| t.contains("draft text!") || t.contains("restarted: the panes were handed"));
    // panes that end after the handoff: their status is read from the process (the window, their parent, has not waited for them yet)
    until("clean and crash ended", 15, || pane_state(&mut c2, "clean")["proc"] == "dead" && pane_state(&mut c2, "crash")["proc"] == "dead");
    assert_eq!((pane_state(&mut c2, "clean")["exit_status"].as_i64(), pane_state(&mut c2, "crash")["exit_status"].as_i64()), (Some(0), Some(3)));
    let (clean_pid, crash_pid) = (pane_state(&mut c2, "clean")["pid"].as_i64().unwrap(), pane_state(&mut c2, "crash")["pid"].as_i64().unwrap());
    until("the window (their parent) removed the ended children", 10, || !proc_stat(clean_pid).starts_with('Z') && !proc_stat(crash_pid).starts_with('Z'));

    // none of the 150 hooks was lost in the gap (they wait in the socket's queue for the daemon)
    // (150 starts of the hook binary, a debug build: on a machine under load they take minutes, not seconds)
    until("the spam pane ended", 150, || pane_state(&mut c2, "spam")["proc"] == "dead");
    let sent = pane_state(&mut c2, "spam");
    let submits = c2.call(json!({"op": "state", "pane": sent["pane"]}))["signals"]["submits"].as_u64().unwrap();
    assert_eq!(submits, 150, "every hook of the loop reached a pane object (before or after the handoff): {sent}");
    // a second R, y: the window only (the attach-mode path): same daemon, same panes
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("window restarted");
    let c3 = &mut o.ctl();
    assert_eq!(daemon_json(&o).unwrap()["pid"].as_i64(), Some(daemon));
    let live = |l: Vec<(String, i64)>| l.into_iter().filter(|(n, _)| !["clean", "crash", "spam"].contains(&n.as_str())).collect::<Vec<_>>();
    assert_eq!(live(pane_pids(c3)), live(pids1.clone()));
    assert!(sleeper.iter().all(|p| pid_alive(*p)));
}

/// Ends what the test below started beside the window: the daemon in the slot, and the stand-in's daemon.json (its pid is not a process).
struct Slot(PathBuf, u32);
impl Drop for Slot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("daemon.json"));
        let f = self.0.join(format!("daemon-{}.json", self.1));
        if let Some(pid) = std::fs::read_to_string(f).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v["pid"].as_i64()) {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
    }
}

/// Pass: with another window's daemon on daemon.json, R then y still keeps every pane (their daemon takes files of its own), the other
/// daemon.json is not touched, and a window restart, a restart of everything and a detach stay with their own daemon.
#[test]
fn a_handoff_beside_another_daemon_keeps_the_panes() {
    use std::io::{BufRead, BufReader};
    let d = format!("/tmp/ma-ui-{}-handtwo", std::process::id());
    let bridge = format!("{d}/claude");
    let mut o = restartable("handtwo", 160, 40, &[("BRIDGE_CLAUDE", &bridge)]);
    o.wait_for("○ master");
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success());
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "two daemons"}));
    tool_call(&mut c, "worker_start", json!({"name": "ana", "cwd": o.dir, "brief": "hello ana"}));
    o.wait("ana idle", |t| t.contains("○ ana"));

    // the other window's daemon: all the handoff asks of it is an answer to hello
    let ma = o.dir.join("ma");
    let other = std::os::unix::net::UnixListener::bind(ma.join("other.sock")).unwrap();
    std::thread::spawn(move || {
        for s in other.incoming().flatten() {
            let mut line = String::new();
            let _ = BufReader::new(&s).read_line(&mut line);
            let _ = writeln!(&s, "{}", json!({"id": 0, "ok": true}));
        }
    });
    let theirs = json!({"sock": ma.join("other.sock"), "token": "t", "pid": 999_999}).to_string();
    std::fs::write(ma.join("daemon.json"), &theirs).unwrap();
    let win = o.child.process_id().unwrap();
    let _slot = Slot(ma.clone(), win);
    let mine = ma.join(format!("daemon-{win}.json"));
    let daemon = || std::fs::read_to_string(&mine).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v["pid"].as_i64());

    let before = pane_pids(&mut c);
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("reattach: MASTER_AGENT_DAEMON_SLOT=");
    let pid = daemon().expect("the daemon wrote its own state file");
    let mut c2 = o.ctl();
    assert_eq!(pane_pids(&mut c2), before, "every pane keeps its process");
    assert_eq!(std::fs::read_to_string(ma.join("daemon.json")).unwrap(), theirs, "the other daemon's file is not touched");

    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("window restarted");
    assert_eq!(daemon(), Some(pid), "the window came back to its own daemon");

    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"e");
    o.wait_for("restored 2/2");
    assert!(daemon().is_some_and(|p| p != pid), "a new daemon, in the same slot");
    assert_eq!(std::fs::read_to_string(ma.join("daemon.json")).unwrap(), theirs);

    o.send(PREFIX);
    o.send(b"d");
    o.wait_for(&format!("MASTER_AGENT_DAEMON_SLOT={win} master-agent attach"));
}

fn pane_id_of(c: &mut Ctl, name: &str) -> u64 {
    pane_state(c, name)["pane"].as_u64().unwrap()
}

/// Pass: when the daemon refuses (or never answers), nothing is lost silently: the panes are ended and resumed as before, the banner says why, no
/// daemon is left (its copies of the master fds would outlive the panes), daemon.json is not there.
#[test]
fn a_handoff_that_fails_falls_back_to_the_restart_and_says_why() {
    for (name, env, why) in [("handfail", ("MASTER_AGENT_TEST_ADOPT_FAIL", "1"), "TEST_ADOPT_FAIL"), ("handhang", ("MASTER_AGENT_TEST_ADOPT_HANG", "1"), "did not confirm")] {
        let d = format!("/tmp/ma-ui-{}-{name}", std::process::id());
        let bridge = format!("{d}/claude");
        let mut o = restartable(name, 160, 40, &[("BRIDGE_CLAUDE", &bridge), ("MASTER_AGENT_HANDOFF_WAIT_S", "2"), env]);
        let _left = Leftovers(PathBuf::from(&d), vec![]);
        o.wait_for("○ master");
        assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success());
        let mut c = o.ctl();
        let sid = wait_master_sid(&mut c);
        tool_call(&mut c, "master_start", json!({"title": "fallback"}));
        tool_call(&mut c, "worker_start", json!({"name": "ana", "cwd": o.dir, "brief": "hello ana"}));
        o.wait("ana idle", |t| t.contains("○ ana"));
        let (before, win) = (pane_pids(&mut c), o.child.process_id());
        o.send(PREFIX);
        o.send(b"R");
        o.wait_for("restart?");
        o.send(b"y");
        let t = o.wait_for("panes not kept");
        assert!(t.contains(why) || o.text().contains(why), "the reason is named ({why}): {t}");
        o.wait_for("restored 2/2");
        let mut c2 = o.ctl();
        assert_eq!(o.child.process_id(), win, "same window process");
        assert!(pane_pids(&mut c2).iter().all(|(_, p)| !before.iter().any(|(_, b)| b == p)), "every pane is a new process: today's restart");
        let resumed = |s: &[Vec<String>]| s.iter().any(|a| a.iter().position(|x| x == "--resume").map_or(false, |i| a[i + 1] == sid));
        until("the master resumed under its own session", 20, || resumed(&argv_starts(&o)));
        assert!(daemon_json(&o).is_none(), "no daemon was left behind");
        let adopt = std::process::Command::new("pgrep").args(["-P", &win.unwrap().to_string(), "-f", "adopt --fd"]).output().unwrap();
        let alive: Vec<String> = String::from_utf8_lossy(&adopt.stdout).lines().filter(|p| !proc_stat(p.trim().parse().unwrap()).starts_with('Z')).map(String::from).collect();
        assert!(alive.is_empty(), "the daemon that failed was killed: {alive:?}");
        assert!(before.iter().all(|(_, p)| !pid_alive(*p) || proc_stat(*p).starts_with('Z')), "the old panes were ended: {before:?}");
    }
}

/// Pass: after the handoff the panes do not depend on the window: kill -9 of the old window (the daemon's parent) leaves the daemon, every pane
/// and the tool subprocess running, and a new window attached to the daemon sees them.
#[test]
fn a_kill_9_of_the_old_window_after_the_handoff_does_not_end_the_panes() {
    let d = format!("/tmp/ma-ui-{}-handkill", std::process::id());
    let mut o = restartable("handkill", 160, 40, &[]);
    let _left = Leftovers(PathBuf::from(&d), vec![]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[("FAKE_WORK_S", "300")]);
    let r = c.call(json!({"op": "spawn", "name": "tools", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", "sleep 1000 & wait"]}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("ana idle", |t| t.contains("○ ana"));
    c.call(json!({"op": "send", "pane": ana, "text": "work"}));
    let tools = pane_state(&mut c, "tools")["pid"].as_i64().unwrap();
    let mut sleeper = vec![];
    until("the tool process runs", 10, || {
        sleeper = children_of(tools);
        !sleeper.is_empty()
    });
    let _left2 = Leftovers(PathBuf::from("/nonexistent"), sleeper.clone());
    let pids1 = pane_pids(&mut c);
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("handed to a daemon");
    let daemon = daemon_json(&o).unwrap()["pid"].as_i64().unwrap();
    let win = o.child.process_id().unwrap() as i64;
    unsafe { libc::kill(win as i32, libc::SIGKILL) };
    until("the window is gone", 10, || o.exited(1).is_some());
    std::thread::sleep(Duration::from_secs(2));
    assert!(pid_alive(daemon), "the daemon lives");
    assert!(pids1.iter().all(|(_, p)| pid_alive(*p)) && sleeper.iter().all(|p| pid_alive(*p)), "panes and tool process live: {pids1:?}");
    let mut c2 = o.ctl();
    assert_eq!(pane_pids(&mut c2), pids1);
    assert_eq!(pane_state(&mut c2, "ana")["ui"], "busy", "the turn goes on");
    // a pane that ends now has no parent to wait for it any more: its status is unknown (-1), not a guess of 0
    let tools_id = pane_id_of(&mut c2, "tools");
    let r = c2.call(json!({"op": "kill", "pane": tools_id, "remove": false, "drop_hold": true}));
    assert_eq!(r["ok"], true, "{r}");
    until("tools ended", 10, || pane_state(&mut c2, "tools")["proc"] == "dead");
    assert_eq!(pane_state(&mut c2, "tools")["exit_status"].as_i64(), Some(-1), "no parent left to read the status from: unknown (-1), not a guess");
}

/// SIGCONT for a process a test stopped, when the test ends (or fails) with it still stopped.
struct Resume(i64);
impl Drop for Resume {
    fn drop(&mut self) {
        unsafe { libc::kill(self.0 as i32, libc::SIGCONT) };
    }
}

/// Pass: the daemon is stopped (as under a load that starves it) while a pane's child ends, and stays stopped for longer than the 1.5 s the window,
/// the child's parent, used to leave an ended child before it waited for it: the window keeps the ended child until the daemon has read how it
/// ended, and the pane reports the real status (3), not -1 (which the board shows as a crash).
#[test]
fn a_daemon_that_is_late_still_reads_the_exit_status_of_a_child_that_ended() {
    let d = format!("/tmp/ma-ui-{}-handlate", std::process::id());
    let mut o = restartable("handlate", 180, 40, &[]);
    let _left = Leftovers(PathBuf::from(&d), vec![]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let r = c.call(json!({"op": "spawn", "name": "late", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", "sleep 15; exit 3"]}));
    assert_eq!(r["ok"], true, "{r}");
    let late = pane_state(&mut c, "late")["pid"].as_i64().unwrap();
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("handed to a daemon");
    let daemon = daemon_json(&o).unwrap()["pid"].as_i64().unwrap();
    assert!(pid_alive(late) && !proc_stat(late).starts_with('Z'), "the child is still running at the handoff: {}", proc_stat(late));
    let _resume = Resume(daemon);
    unsafe { libc::kill(daemon as i32, libc::SIGSTOP) };
    until("the child ended (nobody has read it: the daemon is stopped)", 30, || proc_stat(late).starts_with('Z'));
    std::thread::sleep(Duration::from_secs(5)); // far past the old 1.5 s (and the 250 ms of its rounds)
    assert!(proc_stat(late).starts_with('Z'), "the ended child is kept for the daemon that has not read it: {:?}", proc_stat(late));
    unsafe { libc::kill(daemon as i32, libc::SIGCONT) };
    let mut c2 = o.ctl();
    until("the daemon read the end", 20, || pane_state(&mut c2, "late")["proc"] == "dead");
    assert_eq!(pane_state(&mut c2, "late")["exit_status"].as_i64(), Some(3), "the real status, not -1");
    until("the window removed the child once the status was read", 10, || proc_stat(late).is_empty());
}

/// Typed text enough to block the write into a pane that does not read (Linux takes far more into a pty than macOS).
const FLOOD: usize = if cfg!(target_os = "macos") { 20_000 } else { 200_000 };

/// A pane whose child stops reading its input, takes a flood of typed text (the window's keyboard thread is stuck in that write) and then asks the
/// terminal something (its reader is stuck in the answer): the pane cannot be paused. `then`: what the child does once it reads again.
fn slow_pane(o: &Outer, c: &mut Ctl, then: &str) -> u64 {
    let script = format!("stty raw -echo; echo raw; sleep 3; printf '\\033[6n'; {then}");
    let r = c.call(json!({"op": "spawn", "name": "slow", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", script]}));
    assert_eq!(r["ok"], true, "{r}");
    let slow = r["pane"].as_u64().unwrap();
    c.focus(slow);
    o.wait_focus("slow");
    until("the child put its terminal in raw mode", 30, || screen_rows(c, slow).contains("raw"));
    slow
}

/// Pass: a pane that stays too slow to pause does not cost every pane its session. The restart is refused ("restart not done", with the reason), the
/// window goes on as it was (same process, same panes with the same pids, no daemon, nothing started again), and when the pane is free again the
/// same R, y hands the panes over.
#[test]
fn a_restart_that_cannot_pause_a_slow_pane_keeps_the_window_and_every_pane_and_says_why() {
    let d = format!("/tmp/ma-ui-{}-handslow", std::process::id());
    let mut o = restartable("handslow", 180, 40, &[("MASTER_AGENT_FREEZE_WAIT_S", "1")]);
    let _left = Leftovers(PathBuf::from(&d), vec![]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait("ana idle", |t| t.contains("○ ana"));
    let slow = slow_pane(&o, &mut c, "sleep 600");
    std::thread::sleep(Duration::from_millis(300));
    o.send(&vec![b'x'; FLOOD]);
    std::thread::sleep(Duration::from_secs(4)); // the query came: the pane's reader sits in its answer
    let (before, win, starts) = (pane_pids(&mut c), o.child.process_id(), argv_starts(&o).len());
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    let t = o.wait_for("restart not done");
    assert!(t.contains("every pane keeps running"), "{t}");
    assert_eq!(o.child.process_id(), win, "the same window");
    let mut c2 = o.ctl();
    assert_eq!(pane_pids(&mut c2), before, "every pane runs on, none started again");
    assert!(daemon_json(&o).is_none(), "no daemon was started");
    assert_eq!(argv_starts(&o).len(), starts, "no pane was started again");
    assert_eq!(pane_state(&mut c2, "ana")["pane"].as_u64(), Some(ana));
    // the window works: a key reaches the other pane (it is not frozen or blocked)
    // (a debug build on a loaded machine can take more than the 2 s the window gives one focus request: ask again)
    until("the window takes a focus request", 30, || c2.call(json!({"op": "layout", "action": "focus", "pane": ana}))["ok"] == true);
    o.wait_focus("ana");
    // the pane is free again (its child ends): the same restart now works
    let r = c2.call(json!({"op": "kill", "pane": slow, "remove": true, "drop_hold": true}));
    assert_eq!(r["ok"], true, "{r}");
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("handed to a daemon");
    let dj = daemon_json(&o).expect("daemon.json: the panes were handed over this time");
    assert_ne!(dj["pid"].as_i64(), win.map(i64::from));
    let live: Vec<_> = before.iter().filter(|(n, _)| n != "slow").cloned().collect();
    assert_eq!(pane_pids(&mut o.ctl()), live, "the other panes kept their pids");
}

/// Pass: a pane that is slow for a while (its child reads again after a few seconds) does not stop the restart either: the window waits for it and
/// hands the panes over, every pane with its own pid.
#[test]
fn a_restart_waits_for_a_pane_that_catches_up_and_then_keeps_every_pane() {
    let d = format!("/tmp/ma-ui-{}-handwait", std::process::id());
    let mut o = restartable("handwait", 180, 40, &[("MASTER_AGENT_FREEZE_WAIT_S", "2")]);
    let _left = Leftovers(PathBuf::from(&d), vec![]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait("ana idle", |t| t.contains("○ ana"));
    slow_pane(&o, &mut c, "sleep 7; cat > /dev/null; sleep 600");
    std::thread::sleep(Duration::from_millis(300));
    o.send(&vec![b'x'; FLOOD]);
    std::thread::sleep(Duration::from_secs(3));
    let (before, win) = (pane_pids(&mut c), o.child.process_id());
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("handed to a daemon");
    let dj = daemon_json(&o).expect("daemon.json");
    assert_ne!(dj["pid"].as_i64(), win.map(i64::from));
    assert_eq!(pane_pids(&mut o.ctl()), before, "every pane kept its pid, the slow one too");
}

/// Pass: the default (home-screen) master survives the handoff: its pane, its PATH shim and saved choice (shim-<window pid>) stay where the pane
/// expects them, the master's claude goes on, and when it ends the home screen comes back in the new window and runs the saved command again;
/// quitting then ends the daemon and removes its files (socket, daemon.json, shim).
#[test]
fn the_home_screen_master_survives_the_handoff_and_quit_cleans_up_the_daemon() {
    let fx = Fx::new("hhome");
    stub(fx.dir.join("myshell"), format!("#!/bin/sh\necho \"$* | $PWD\" >> {d}/runs.txt\n[ \"$1\" = -ic ] && exec /bin/sh -c \"$2\"\n", d = fx.dir.display()));
    stub(fx.dir.join("bin/claude"), format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display()));
    let path = format!("{}/bin:{}", fx.dir.display(), std::env::var("PATH").unwrap());
    let (shell, cfg) = (fx.dir.join("myshell").display().to_string(), fx.cfg().display().to_string());
    let d = format!("/tmp/ma-ui-{}-hhome-a", std::process::id());
    let (sock_dir, argv) = (format!("{d}/ma"), format!("{d}/argv.log"));
    let mut o = Outer::launch_with("hhome-a", 100, 30, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock_dir), ("FAKE_ARGV", &argv), ("FAKE_SOURCE", "")], false);
    let _left = Leftovers(PathBuf::from(&d), vec![]);
    o.wait_for(HOME);
    o.send(b"\r");
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    let sid1 = wait_master_sid(&mut c);
    let (pids1, win) = (pane_pids(&mut c), o.child.process_id().unwrap());
    let shim = format!("{sock_dir}/shim-{win}");
    assert!(std::path::Path::new(&shim).join("home-choice").exists(), "the shim of the window");
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("handed to a daemon");
    let mut c2 = o.ctl();
    assert_eq!((pane_pids(&mut c2), wait_master_sid(&mut c2)), (pids1.clone(), sid1.clone()), "the master's claude is the same process and session");
    assert!(std::path::Path::new(&shim).join("home-choice").exists(), "the shim stays: the pane's shell looks there");
    let dj = daemon_json(&o).unwrap();
    assert!(dj["sock"].as_str().unwrap().ends_with(&format!("{win}.sock")), "the daemon answers on the socket the pane was started with: {dj}");
    // the saved state of "Resume the last work" is the daemon's to write now (its owner is not the window process any more)
    let owner = || {
        let f = std::fs::read_dir(fx.cfg().with_file_name("state")).ok()?.flatten().find(|e| e.file_name().to_string_lossy().starts_with("resume-"));
        f.and_then(|f| serde_json::from_str::<Value>(&std::fs::read_to_string(f.path()).ok()?).ok()).and_then(|v| v["owner"]["pid"].as_i64())
    };
    until("the daemon owns the saved state", 10, || owner() == dj["pid"].as_i64());
    // the claude ends: the home screen (the pane's script, still the same shell) comes back, and Enter runs the saved command again
    o.send(b"/exit\r");
    o.wait_for(HOME);
    o.send(b"\r");
    until("the saved command ran again", 30, || fx.runs().len() >= 2);
    o.wait_for("Claude Code");
    let mut c3 = o.ctl();
    until("the master's tools work from the new claude (whoami through the shim's hooks)", 20, || c3.call(json!({"op": "state", "pane": 1}))["session_id"].as_str().map_or(false, |s| !s.is_empty()));
    // quit: the daemon, its panes and its files go
    o.send(PREFIX);
    o.send(b"q");
    o.wait_for("quit?");
    o.send(b"y");
    assert_eq!(o.exited(20), Some(0), "the window exits 0");
    until("the daemon removed its files", 60, || daemon_json(&o).is_none() && !std::path::Path::new(&dj["sock"].as_str().unwrap()).exists() && !std::path::Path::new(&shim).exists());
    // (it removes them first and ends after: its process is still there for a moment, longer on a loaded machine)
    until("the daemon's process is gone", 60, || !pid_alive(dj["pid"].as_i64().unwrap()));
}

/// Pass: after a handoff, e (restart everything) still works: the daemon ends its panes, the window starts a new daemon that resumes them.
#[test]
fn after_a_handoff_e_restarts_everything_and_the_sessions_resume() {
    let d = format!("/tmp/ma-ui-{}-hande", std::process::id());
    let bridge = format!("{d}/claude");
    let mut o = restartable("hande", 160, 40, &[("BRIDGE_CLAUDE", &bridge)]);
    let _left = Leftovers(PathBuf::from(&d), vec![]);
    o.wait_for("○ master");
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success());
    let mut c = o.ctl();
    let sid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "handoff then e"}));
    tool_call(&mut c, "worker_start", json!({"name": "ana", "cwd": o.dir, "brief": "hello ana"}));
    o.wait("ana idle", |t| t.contains("○ ana"));
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("handed to a daemon");
    let (daemon1, handed) = (daemon_json(&o).unwrap()["pid"].as_i64().unwrap(), pane_pids(&mut o.ctl()));
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"e");
    o.wait_for("restored 2/2");
    let dj = daemon_json(&o).unwrap();
    assert_ne!(dj["pid"].as_i64().unwrap(), daemon1, "a new daemon");
    assert!(handed.iter().all(|(_, p)| !pid_alive(*p) || proc_stat(*p).starts_with('Z')), "the handed panes ended: {handed:?}");
    let resumed = |s: &[Vec<String>]| s.iter().any(|a| a.iter().position(|x| x == "--resume").map_or(false, |i| a[i + 1] == sid));
    until("the master resumed under its own session", 20, || resumed(&argv_starts(&o)));
    // (the state file of a standalone start names the daemon of the handoff only: a later daemon is found by daemon.json)
    let s = UnixStream::connect(dj["sock"].as_str().unwrap()).unwrap();
    let mut c4 = Ctl { r: BufReader::new(s.try_clone().unwrap()), w: s, hook_settings: String::new(), dir: o.dir.clone() };
    assert_eq!(c4.call(json!({"op": "hello", "proto": 1, "token": dj["token"]}))["ok"], true);
    let status = tool_call(&mut c4, "master_status", json!({}));
    assert!(status.contains("CLI_WORKER\tana\talive\ttui"), "{status}");
    // (the ended children of the first daemon were waited for by this window: no zombie is left of them)
    until("no zombie of the handed panes", 10, || handed.iter().all(|(_, p)| !proc_stat(*p).starts_with('Z')));
}


// ---- every pop-up closes on a press outside it ---------------------------------------------------------------------------------------------

/// A summary with a markdown table, as a worker's report has it: the box of an ended worker and the transcript show it.
const TABLE_REPORT: &str = "**Android and iOS are both delivered.** All four expected events appear.\n\n| Event | Android (`com.example.demo.android`) | iOS (`DemoApp`) |\n| --- | --- | --- |\n| `first_open` | 13 / 13 | 5 / 5 |\n| `session_start` | 13 / 13 | 6 / 4 |\n| `screen_view` | 15 / 13 | 69 / 5 |\n| **Kết quả** | **đã giao đầy đủ, không thiếu sự kiện nào** | **đã giao đầy đủ** |\n\nThe chart shows data on Dec 18, 20 and 21.";

/// MA_POPUP_EVIDENCE=<dir>: the outer cells as <dir>/<name>.json (MA_TEST_BIN=<path> runs another build for the "before" pictures).
fn dump_cells(o: &Outer, name: &str) {
    let Ok(dir) = std::env::var("MA_POPUP_EVIDENCE") else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let t = o.term.lock().unwrap();
    let s = t.screen();
    let rows: Vec<Vec<Value>> = (0..s.size().0.get())
        .map(|y| (0..s.size().1.get()).map(|x| s.cell(y, x).map_or(json!([" ", 0, 0]), |c| json!([c.contents(), u8::from(c.inverse()), u8::from(c.bold())]))).collect())
        .collect();
    std::fs::write(format!("{dir}/{name}.json"), json!({"rows": rows}).to_string()).unwrap();
}

/// The cell where `needle` starts on the status bar.
fn on_bar(o: &Outer, needle: &str) -> (u64, u64) {
    let t = o.text();
    let rows: Vec<&str> = t.lines().collect();
    // (not only below "prefix:": a banner can have the start of the first row)
    let (y, line) = rows.iter().enumerate().rev().find(|(_, l)| l.contains(needle)).unwrap_or_else(|| panic!("{needle:?} not on the status bar:\n{t}"));
    let at = line.find(needle).unwrap();
    (line[..at].chars().count() as u64, y as u64)
}

/// Wait a little for `pred` on the layout info: false when it never holds (a failure to collect, not a panic).
fn within(c: &mut Ctl, pred: impl Fn(&Value) -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(3);
    while !pred(&info(c)) {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Nothing of the window is open or changed: no pop-up, no quick look, nothing fullscreen, the dashboard as it was.
fn untouched(i: &Value) -> bool {
    i["mode"] == json!("normal") && i["popup"].is_null() && i["zoom"] == json!(false) && i["arrange"] == json!("dashboard")
}

/// Open the pop-up, check a press inside keeps it, then close it by a press outside at each point: the status bar's "? help" (a bar item), the
/// master's [ full ] button, and a right press on the master's header. None of them may do what it does without a pop-up.
fn closes_outside(o: &mut Outer, c: &mut Ctl, name: &str, mode: &str, title: &str, open: &dyn Fn(&mut Outer, &mut Ctl), bad: &mut Vec<String>) {
    let calm = info(c);
    let full = calm["panes"].as_array().unwrap().iter().find_map(|p| p["button"].as_object().map(|_| mid(&p["button"]))).expect("the master's [ full ]");
    let help = on_bar(o, "? help");
    let is = |i: &Value| if mode == "quick" { !i["popup"].is_null() } else { i["mode"] == json!(mode) };
    let points: &[(&str, (u64, u64), u16)] = if mode == "transcript" { &[("status bar", help, 0)] } else { &[("master [ full ]", full, 0), ("status bar ? help", help, 0), ("right press", (2, 0), 2)] };
    for (at, (x, y), button) in points {
        open(o, c);
        assert!(within(c, is), "{name}: did not open: {}", info(c));
        o.wait(name, |t| t.contains(title));
        std::thread::sleep(Duration::from_millis(300));
        if *at == points[0].0 {
            dump_cells(o, &format!("{name}-open"));
            // inside: the middle of the box keeps it (the item's box closes on any click, as it always did)
            if mode != "item" {
                click(o, 80, 23);
                std::thread::sleep(Duration::from_millis(300));
                assert!(is(&info(c)), "{name}: a click inside closed it");
            }
        }
        o.send(&mouse(*button, *x as u16, *y as u16, true));
        o.send(&mouse(*button, *x as u16, *y as u16, false));
        let closed = within(c, untouched);
        std::thread::sleep(Duration::from_millis(300));
        if *at == points[0].0 {
            dump_cells(o, &format!("{name}-after"));
        }
        if !closed || !untouched(&info(c)) {
            let i = info(c);
            bad.push(format!("{name}, press on {at}: mode {} popup {} zoom {}", i["mode"], i["popup"]["pane"], i["zoom"]));
            // put the window back for the next one
            for _ in 0..3 {
                if info(c)["mode"] != json!("normal") {
                    o.send(b"\x1b");
                } else if info(c)["zoom"] == json!(true) {
                    o.send(PREFIX);
                    o.send(b"z");
                } else if !info(c)["popup"].is_null() {
                    o.send(PREFIX);
                    o.send(b"x");
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
}

#[test]
fn ui_every_popup_closes_on_a_press_outside_it_and_the_press_does_nothing_else() {
    let data = PathBuf::from(format!("/tmp/ma-ui-{}-popdismiss-data", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let tr = data.join("t.jsonl");
    std::fs::write(&tr, format!("{}\n", json!({"type": "assistant", "message": {"content": [{"type": "text", "text": TABLE_REPORT}]}}))).unwrap();
    let mut env = vec![("FAKE_TRANSCRIPT", tr.to_str().unwrap().to_string())];
    env.extend(std::env::var("MA_TEST_BIN").ok().map(|b| ("MA_TEST_BIN", b)));
    let mut o = restorable("popdismiss", 160, 48, &env.iter().map(|(k, v)| (*k, v.as_str())).collect::<Vec<_>>());
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "pop-ups"}));
    start_worker(&mut c, &o, "ana", "hello ana");
    start_worker(&mut c, &o, "web", "hello web");
    o.wait("panes up", |t| t.contains("○ ana") && t.contains("○ web"));
    let busy = c.worker("busy", "idle", &[("FAKE_WORK_S", "600"), ("FAKE_BUSY_FOOTER", "1")]);
    o.wait("the busy-to-be worker is up", |t| t.contains("○ busy"));
    tool_call(&mut c, "items", json!({"action": "add", "text": "ask: who pays for the store account", "due": "2099-01-01"}));
    tool_call(&mut c, "worker_stop", json!({"name": "web", "summary": TABLE_REPORT}));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    assert_eq!(c.call(json!({"op": "send", "pane": busy, "text": "hello"}))["ok"], true);
    wait_worker_busy(&mut c, busy);
    wait_info(&mut c, "the scene", |i| lane_cards(i, "Done") == ["web"] && lane_cards(i, "Open items") == ["i1"]);
    o.wait("the scene is still", |t| t.contains("○ master  idle") && bar(t).contains("? help"));

    let prefix = |key: &'static [u8]| {
        move |o: &mut Outer, _: &mut Ctl| {
            o.send(PREFIX);
            o.wait_for("PREFIX:");
            o.send(key);
        }
    };
    let card = |name: &'static str| {
        move |o: &mut Outer, c: &mut Ctl| {
            let (x, y) = card_rect(&info(c), name);
            click(o, x, y);
        }
    };
    let mut bad = vec![];
    closes_outside(&mut o, &mut c, "help", "help", "master-agent keys", &prefix(b"?"), &mut bad);
    closes_outside(&mut o, &mut c, "help-from-status-bar", "help", "master-agent keys", &|o, _| {
        let (x, y) = on_bar(o, "? help");
        click(o, x, y);
    }, &mut bad);
    closes_outside(&mut o, &mut c, "quit", "quit", "quit?", &prefix(b"q"), &mut bad);
    closes_outside(&mut o, &mut c, "restart", "restart", "restart?", &prefix(b"R"), &mut bad);
    closes_outside(&mut o, &mut c, "restart-waits", "restart_wait", "restart waits", &|o, c| {
        prefix(b"R")(o, c);
        o.wait_for("restart?");
        o.send(b"w");
    }, &mut bad);
    closes_outside(&mut o, &mut c, "update", "update", "auto-update", &prefix(b"u"), &mut bad);
    closes_outside(&mut o, &mut c, "phone", "remote", "─ phone ", &prefix(b"m"), &mut bad);
    closes_outside(&mut o, &mut c, "phone-devices", "remote", "paired devices", &|o, c| {
        prefix(b"m")(o, c);
        o.wait_for("─ phone ");
        o.send(b"d");
    }, &mut bad);
    closes_outside(&mut o, &mut c, "item", "item", "who pays for the store account", &card("i1"), &mut bad);
    closes_outside(&mut o, &mut c, "ended", "ended", "how:", &card("web"), &mut bad);
    closes_outside(&mut o, &mut c, "transcript", "transcript", "transcript: master", &prefix(b"t"), &mut bad);
    closes_outside(&mut o, &mut c, "quick-look", "quick", "[ x ]", &card("ana"), &mut bad);
    closes_outside(&mut o, &mut c, "quick-look-copy-mode", "quick", "[ x ]", &|o, c| {
        card("ana")(o, c);
        wait_info(c, "the quick look", |i| !i["popup"].is_null());
        prefix(b"[")(o, c);
        o.wait_for("COPY  j/k");
    }, &mut bad);
    assert!(o.exited(0).is_none(), "the window is still running");
    assert!(bad.is_empty(), "these did not close cleanly:\n{}", bad.join("\n"));
}

#[test]
fn ui_a_box_longer_than_the_window_scrolls_to_its_last_line() {
    let mut o = restorable("popscroll", 120, 24, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "long box"}));
    start_worker(&mut c, &o, "web", "hello web");
    o.wait("panes up", |t| t.contains("○ web"));
    let rows: String = (1..=30).map(|n| format!("| row{n:02} | đạt |\n")).collect();
    tool_call(&mut c, "worker_stop", json!({"name": "web", "summary": format!("| Hàng | Kết quả |\n|---|---|\n{rows}")}));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    let i = wait_info(&mut c, "the scene", |i| lane_cards(i, "Done") == ["web"]);
    let (x, y) = card_rect(&i, "web");
    click(&mut o, x, y);
    let t = o.wait_for("row01");
    assert!(t.contains("Hàng  │ Kết quả") && !t.contains("row30") && t.contains('…'), "{t}");
    // the wheel, then the page key: the last row is reached and the box stays open, its buttons with it
    o.send(&mouse(65, 50, 12, true));
    let t = o.wait("scrolled by the wheel", |t| !t.contains("ended: "));
    assert!(t.contains("[ x ]"), "{t}");
    for _ in 0..4 {
        o.send(b"\x1b[6~");
    }
    let t = o.wait_for("row30");
    assert!(t.contains("[ x ]") && info(&mut c)["mode"] == json!("ended"), "{t}");
    o.send(b"\x1b[A");
    o.wait("one row up", |t| !t.contains("row30") && t.contains("row28") && t.contains('…'));
    o.send(b"\x1b");
    wait_info(&mut c, "Esc closes it", |i| i["mode"] == json!("normal"));
}

// ---- notifications outside the window (prefix b, notify_user); a script stands in for osascript ----------------------------------------------

/// Pass: on from the start, notify_user reaches the notifier and says so; prefix b shows it, sends a test, and turns it off for the master's next
/// call too (ui.toml keeps its other keys); the environment variable beats the switch.
#[test]
fn ui_notifications_reach_macos_and_prefix_b_tests_and_switches_them() {
    let d = format!("/tmp/ma-ui-{}-notify-osa", std::process::id());
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let (osa, log) = (format!("{d}/osa"), format!("{d}/log"));
    std::fs::write(&osa, format!("#!/bin/sh\nshift 6\necho \"$1|$2\" >> {log}\n")).unwrap();
    std::fs::set_permissions(&osa, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let sent = || std::fs::read_to_string(&log).unwrap_or_default();
    let mut o = Outer::launch("notify", 100, 30, &[("MASTER_AGENT_NO_NOTIFY", ""), ("MASTER_AGENT_OSASCRIPT", &osa)]);
    std::fs::write(o.dir.join("ui.toml"), "extra = 1\n").unwrap();
    o.wait_for("○ master");
    let mut c = o.ctl();
    let r = tool_call(&mut c, "notify_user", json!({"text": "ana needs a decision", "level": "warn"}));
    assert_eq!(r, "NOTIFIED\twarn\tmac: sent via osascript");
    assert!(sent().starts_with("master-agent") && sent().trim_end().ends_with("|ana needs a decision"), "{}", sent());
    o.wait("the banner went", |t| !t.contains("ana needs a decision"));
    o.send(PREFIX);
    o.send(b"b");
    o.wait_for("Notifications on this Mac are ON");
    o.settle();
    insta::assert_snapshot!("notify_overlay_100x30", snap(&o));
    o.send(b"t");
    o.wait_for("test notification: sent via osascript");
    assert!(sent().contains("master-agent: test|This is a test notification."), "{}", sent());
    o.send(b"a");
    o.wait_for("Notifications on this Mac are OFF (turned off by the user)");
    assert_eq!(std::fs::read_to_string(o.dir.join("ui.toml")).unwrap(), "extra = 1\nnotify = false\n");
    let before = sent();
    let r = tool_call(&mut c, "notify_user", json!({"text": "ana is done"}));
    assert_eq!(r, "NOTIFIED\tinfo\tmac: not sent (off: turned off by the user)");
    o.send(b"t"); // there is no test while it is off
    o.send(b"a");
    o.wait_for("Notifications on this Mac are ON");
    assert_eq!(sent(), before, "nothing went out while it was off");
    o.send(b"\x1b");
    o.wait("closed", |t| !t.contains("[Esc] close"));
    drop(o);
    let o = Outer::launch("notify-env", 100, 30, &[("MASTER_AGENT_NO_NOTIFY", "1"), ("MASTER_AGENT_OSASCRIPT", &osa)]);
    o.wait_for("○ master");
    let r = tool_call(&mut o.ctl(), "notify_user", json!({"text": "ana is done"}));
    assert_eq!(r, "NOTIFIED\tinfo\tmac: not sent (off: MASTER_AGENT_NO_NOTIFY is set)");
    assert_eq!(sent(), before);
    let _ = std::fs::remove_dir_all(&d);
}

/// Pass: in iTerm2 the notification is iTerm2's own sequence on the window's terminal, once, and osascript is not called; inside tmux it is osascript.
#[test]
fn ui_notifications_go_through_iterm2_when_the_window_is_in_it_and_through_osascript_in_tmux() {
    let d = format!("/tmp/ma-ui-{}-notify-term-osa", std::process::id());
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let (osa, log) = (format!("{d}/osa"), format!("{d}/log"));
    std::fs::write(&osa, format!("#!/bin/sh\necho x >> {log}\n")).unwrap();
    std::fs::set_permissions(&osa, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let count = |o: &Outer, needle: &[u8]| o.raw.lock().unwrap().windows(needle.len()).filter(|w| *w == needle).count();
    let iterm = [("MASTER_AGENT_NO_NOTIFY", ""), ("MASTER_AGENT_OSASCRIPT", osa.as_str()), ("TERM_PROGRAM", "iTerm.app"), ("TERM_PROGRAM_VERSION", "3.7.10")];
    let mut o = Outer::launch("notify-iterm", 100, 30, &iterm);
    o.wait_for("○ master");
    let mut c = o.ctl();
    assert_eq!(tool_call(&mut c, "notify_user", json!({"text": "ana needs a decision"})), "NOTIFIED\tinfo\tmac: sent via iTerm2");
    use base64::Engine;
    let body = format!(";message={}\x1b\\", base64::engine::general_purpose::STANDARD.encode("ana needs a decision"));
    until("the sequence on the terminal", 20, || count(&o, body.as_bytes()) == 1);
    assert_eq!(count(&o, b"\x1b]1337;Notification=title="), 1);
    o.wait("the banner went", |t| !t.contains("ana needs a decision"));
    o.send(PREFIX);
    o.send(b"b");
    o.wait_for("They go through iTerm2");
    o.settle();
    insta::assert_snapshot!("notify_overlay_iterm2_100x30", snap(&o));
    o.send(b"t");
    o.wait_for("test notification: sent via iTerm2");
    assert_eq!(count(&o, b"\x1b]1337;Notification=title="), 2);
    assert!(!Path::new(&log).exists(), "never both");
    drop(o);
    let o = Outer::launch("notify-tmux", 100, 30, &[&iterm[..], &[("TMUX", "/tmp/none,1,0")]].concat());
    o.wait_for("○ master");
    assert_eq!(tool_call(&mut o.ctl(), "notify_user", json!({"text": "ana is done"})), "NOTIFIED\tinfo\tmac: sent via osascript");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "x\n");
    assert_eq!(count(&o, b"Notification="), 0);
    let _ = std::fs::remove_dir_all(&d);
}

/// Pass: the binary the tests run has no real sender, also where a test forgets MASTER_AGENT_NO_NOTIFY.
#[test]
fn ui_a_debug_build_never_sends_a_real_notification() {
    if !cfg!(debug_assertions) {
        return; // (cargo test --release: the harness's MASTER_AGENT_NO_NOTIFY is what holds it back)
    }
    let o = Outer::launch("notify-debug", 100, 30, &[("MASTER_AGENT_NO_NOTIFY", "")]);
    o.wait_for("○ master");
    let r = tool_call(&mut o.ctl(), "notify_user", json!({"text": "nobody should see this"}));
    assert!(r.starts_with("NOTIFIED\tinfo\tmac: not sent (off: a debug build"), "{r}");
}

/// Opt-in (real claude, its login; about 5 minutes): CLAUDE_CONFIG_DIR=... cargo test -p master-agent --test ui -- --ignored --nocapture real_claude_master_that_is_stuck
/// Pass: a real master at the folder-trust dialog, at its own AskUserQuestion and killed with SIGKILL gives one notification each; a permission
/// question answered with Esc, claude's idle reminder and /exit give none. A script stands in for osascript.
#[test]
#[ignore]
fn real_claude_master_that_is_stuck_or_killed_is_notified_and_one_that_is_not_is_quiet() {
    let cfg_dir = std::env::var("CLAUDE_CONFIG_DIR").expect("CLAUDE_CONFIG_DIR: the existing claude login");
    let real_home = std::env::var("HOME").unwrap();
    let tag = format!("/tmp/ma-ui-{}-rstuck", std::process::id());
    let _left = Leftovers(PathBuf::from(format!("{tag}-side")), vec![]);
    let side = format!("{tag}-side");
    std::fs::create_dir_all(format!("{side}/home/Library")).unwrap();
    std::os::unix::fs::symlink(format!("{real_home}/Library/Keychains"), format!("{side}/home/Library/Keychains")).unwrap();
    let (home, cfg, osa, log, sock_dir) = (format!("{side}/home"), format!("{side}/commands.toml"), format!("{side}/osa"), format!("{side}/sent"), format!("{side}/ma"));
    std::fs::write(&cfg, "[[command]]\nname = \"haiku\"\nline = \"claude --model haiku --permission-mode default --setting-sources project\"\n").unwrap();
    std::fs::write(&osa, format!("#!/bin/sh\nshift 6\necho \"$1|$2\" >> {log}\n")).unwrap();
    std::fs::set_permissions(&osa, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let sent = || std::fs::read_to_string(&log).unwrap_or_default().lines().map(String::from).collect::<Vec<_>>();
    let (user, logname) = (std::env::var("USER").unwrap_or_default(), std::env::var("LOGNAME").unwrap_or_default());
    let env = [("HOME", home.as_str()), ("CLAUDE_CONFIG_DIR", &cfg_dir), ("USER", &user), ("LOGNAME", &logname), ("SHELL", "/bin/sh"), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock_dir), ("MASTER_AGENT_NO_NOTIFY", ""), ("MASTER_AGENT_OSASCRIPT", &osa)];
    let mut o = Outer::launch_with("rstuck", 140, 40, &env, false);
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success());
    o.wait_for(HOME);
    o.send(b"\r");
    let mut c = o.ctl();
    let state = |c: &mut Ctl| c.call(json!({"op": "state", "pane": 1}));
    let say = |what: &str, c: &mut Ctl| {
        let s = state(c);
        println!("EVIDENCE {what}: ui {} attention {} sent {:?}", s["ui"], s["signals"]["attention"], sent());
    };
    // idle, and for a while (the window's SESSION message starts a turn of its own)
    let settled = |o: &mut Outer, c: &mut Ctl| {
        let (end, mut since) = (Instant::now() + Duration::from_secs(180), Instant::now());
        while since.elapsed() < Duration::from_secs(8) {
            let ui = state(c)["ui"].as_str().unwrap_or("").to_string();
            if ui == "trust" {
                let t = o.text();
                if t.contains("❯ Yes, I trust") || t.contains("❯ 1. Yes, I trust") { o.send(b"\r") } else { o.send(DOWN) }
                std::thread::sleep(Duration::from_millis(1500));
            }
            if ui != "idle" {
                since = Instant::now();
            }
            assert!(Instant::now() < end, "the master never settled ({ui}):\n{}", o.text());
            std::thread::sleep(Duration::from_millis(300));
        }
    };
    let type_line = |o: &mut Outer, text: &str| {
        o.send(text.as_bytes());
        std::thread::sleep(Duration::from_millis(700));
        o.send(b"\r");
    };
    // 1. the folder-trust dialog
    until("the trust dialog", 60, || state(&mut c)["ui"] == "trust");
    until("its notification", 60, || !sent().is_empty());
    say("trust dialog", &mut c);
    settled(&mut o, &mut c);
    assert_eq!(sent().len(), 1, "{:?}", sent());
    // 2. the master's own question
    type_line(&mut o, "Use the AskUserQuestion tool now, once, to ask me which database to use: Postgres or SQLite. Call no other tool. After my answer reply OK.");
    o.wait("the question", |t| t.contains("SQLite") && t.contains("1. "));
    until("its notification", 90, || sent().len() == 2);
    say("AskUserQuestion", &mut c);
    println!("{}", o.text());
    o.send(b"\r");
    settled(&mut o, &mut c);
    // 3. a permission question the user denies at once with Esc, then a minute and a half of nothing (claude's idle reminder comes after one)
    type_line(&mut o, "Run exactly this with the Bash tool: touch permission-probe.txt");
    until("the permission question", 90, || state(&mut c)["ui"] == "permission");
    o.send(b"\x1b");
    std::thread::sleep(Duration::from_secs(90));
    say("90 s after Esc", &mut c);
    assert_eq!(sent().len(), 2, "no false notification: {:?}\n{}", sent(), o.text());
    // 4. SIGKILL: the home screen comes back, and claude never said goodbye
    let descend = |mut pid: i64| {
        while let Some(k) = children_of(pid).into_iter().find(|p| cmd_of(*p).contains("--model haiku") || cmd_of(*p).contains("claude")) {
            pid = k;
            if cmd_of(pid).contains("--mcp-config") {
                break;
            }
        }
        pid
    };
    let shell = state(&mut c)["pid"].as_i64().unwrap();
    let claude = descend(shell);
    assert!(claude != shell && cmd_of(claude).contains("--mcp-config"), "the claude of the pane: {}", cmd_of(claude));
    unsafe { libc::kill(claude as i32, libc::SIGKILL) };
    until("the notification of its death", 60, || sent().len() == 3);
    say("SIGKILL", &mut c);
    assert!(sent()[2].ends_with("|The master ended unexpectedly. Start it again in the window."), "{:?}", sent());
    // 5. started again and quit: nothing
    o.wait_for(HOME);
    std::thread::sleep(Duration::from_secs(2));
    o.send(b"\r");
    until("claude is back", 60, || state(&mut c)["ui"] == "idle" || state(&mut c)["ui"] == "busy");
    settled(&mut o, &mut c);
    type_line(&mut o, "/exit");
    o.wait_for(HOME);
    std::thread::sleep(Duration::from_secs(8));
    say("/exit", &mut c);
    assert_eq!(sent().len(), 3, "{:?}", sent());
}

fn cmd_of(pid: i64) -> String {
    let out = std::process::Command::new("ps").args(["-o", "command=", "-p", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Opt-in (real claude, one haiku turn): the board's "Send to master" against claude's own input box: an empty one, one it just
/// filled, and a draft of the user's that does not end in a space. Nothing is submitted. Run as `real_claude_master_starts_by_itself`.
/// Run: CLAUDE_CONFIG_DIR=... cargo test -p master-agent --test ui -- --ignored --nocapture real_claude_master_takes_an_open_item
#[test]
#[ignore]
fn real_claude_master_takes_an_open_item_from_the_board_into_its_input_box() {
    let cfg_dir = std::env::var("CLAUDE_CONFIG_DIR").expect("CLAUDE_CONFIG_DIR: the existing claude login");
    let tag = format!("/tmp/ma-ui-{}-ritem", std::process::id());
    let cfg = format!("{tag}-commands.toml");
    std::fs::write(&cfg, "[[command]]\nname = \"haiku\"\nline = \"claude --model haiku --permission-mode default --setting-sources project\"\n").unwrap();
    let sock_dir = format!("{tag}/ma");
    let (user, logname) = (std::env::var("USER").unwrap_or_default(), std::env::var("LOGNAME").unwrap_or_default());
    let mut o = Outer::launch_with("ritem", 160, 40, &[("CLAUDE_CONFIG_DIR", &cfg_dir), ("USER", &user), ("LOGNAME", &logname), ("SHELL", "/bin/sh"), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock_dir)], false);
    assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(&o.dir).status().unwrap().success());
    o.wait_for(HOME);
    o.send(b"\r");
    let mut c = o.ctl();
    let end = Instant::now() + Duration::from_secs(240);
    loop {
        let s = c.call(json!({"op": "state", "pane": 1}));
        if s["ui"] == "trust" {
            std::thread::sleep(Duration::from_secs(2));
            let t = o.text();
            if t.contains("❯ Yes, I trust") || t.contains("❯ 1. Yes, I trust") { o.send(b"\r") } else { o.send(DOWN) }
        }
        let t = std::fs::read_to_string(s["transcript"].as_str().unwrap_or("")).unwrap_or_default();
        if t.contains("mcp__master__master_start") && s["ui"] == "idle" {
            break;
        }
        assert!(Instant::now() < end, "the master never started (ui {}):\n{}", s["ui"], o.text());
        std::thread::sleep(Duration::from_millis(1500));
    }
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    tool_call(&mut c, "master_start", json!({"title": "real items"})); // (claude's own call may only have listed the focuses)
    tool_call(&mut c, "items", json!({"action": "add", "text": "ask: who pays for the store account"}));
    tool_call(&mut c, "items", json!({"action": "add", "text": "wait: the review"}));
    wait_info(&mut c, "two items", |i| lane_cards(i, "Open items") == ["i1", "i2"]);
    std::thread::sleep(Duration::from_secs(2));
    let rows = |c: &mut Ctl| -> Vec<String> {
        c.call(json!({"op": "screen", "pane": 1, "lines": 40}))["rows"].as_array().unwrap().iter().map(|r| r.as_str().unwrap_or("").to_string()).collect()
    };
    let boxed = |c: &mut Ctl| ma_core::detect::box_text(&rows(c)).trim().replace('\u{a0}', " ");
    let send = |o: &mut Outer, c: &mut Ctl, id: &str| {
        open_item_box(o, c, id);
        std::thread::sleep(Duration::from_millis(500));
        o.send(b"s");
        wait_info(c, "closed", |i| i["mode"] == json!("normal"));
        std::thread::sleep(Duration::from_secs(1));
    };
    send(&mut o, &mut c, "i1");
    assert_eq!(boxed(&mut c), "i1", "{:?}", rows(&mut c));
    send(&mut o, &mut c, "i2");
    assert_eq!(boxed(&mut c), "i1 i2", "{:?}", rows(&mut c));
    o.send(b"\x15");
    std::thread::sleep(Duration::from_secs(1));
    o.send(b"about");
    std::thread::sleep(Duration::from_secs(1));
    send(&mut o, &mut c, "i1");
    assert_eq!(boxed(&mut c), "about i1", "{:?}", rows(&mut c));
    println!("EVIDENCE\n{}", o.text());
    let _ = std::fs::remove_file(&cfg);
}

// -- "Send to master" in an open item's box (as the phone's): the item's id is typed into the master's input box, nothing is sent --

/// A dashboard with the master's focus and two open items no worker is linked to.
fn two_items(name: &str, extra: &[(&str, &str)]) -> (Outer, Ctl) {
    let mut o = restorable(name, 160, 40, extra);
    o.wait_for("master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "send items"}));
    c.call(json!({"op": "layout", "action": "arrange_dashboard"}));
    wait_info(&mut c, "dashboard", |i| i["arrange"] == json!("dashboard"));
    tool_call(&mut c, "items", json!({"action": "add", "text": "ask: who pays for the store account", "due": "2099-01-01"}));
    tool_call(&mut c, "items", json!({"action": "add", "text": "wait: the review"}));
    wait_info(&mut c, "two items", |i| lane_cards(i, "Open items") == ["i1", "i2"]);
    (o, c)
}

fn open_item_box(o: &mut Outer, c: &mut Ctl, id: &str) {
    let (x, y) = card_rect(&info(c), id);
    click(o, x, y);
    wait_info(c, "the item box", |i| i["mode"] == json!("item"));
}

fn master_screen(c: &mut Ctl) -> String {
    c.call(json!({"op": "screen", "pane": 1, "lines": 40}))["rows"].to_string()
}

#[test]
fn ui_item_box_send_to_master_types_the_id_into_the_masters_input_box_and_sends_nothing() {
    let (mut o, mut c) = two_items("senditem", &[]);
    open_item_box(&mut o, &mut c, "i1");
    let t = o.wait_for("[ send to master ]");
    if let Ok(p) = std::env::var("MA_DUMP_ITEM_BOX") {
        std::fs::write(p, &t).unwrap();
    }
    o.send(b"s");
    wait_info(&mut c, "the box is closed and the master has the keyboard", |i| i["mode"] == json!("normal") && i["board_focus"] == json!(false) && i["focus"] == json!(1));
    until("the id in the input box", 10, || master_screen(&mut c).contains("❯\u{a0}i1"));
    std::thread::sleep(Duration::from_millis(500));
    assert!(typed(&o).is_empty(), "nothing is sent: {:?}", typed(&o));
    // the same item again adds nothing; another one, by its button, is added after it
    open_item_box(&mut o, &mut c, "i1");
    o.send(b"s");
    wait_info(&mut c, "closed", |i| i["mode"] == json!("normal"));
    open_item_box(&mut o, &mut c, "i2");
    let t = o.wait_for("[ send to master ]");
    let (row, line) = t.lines().enumerate().find(|(_, l)| l.contains("[ send to master ]")).unwrap();
    let col = line[..line.find("[ send to master ]").unwrap()].chars().count();
    click(&mut o, col as u64 + 3, row as u64);
    wait_info(&mut c, "closed by the button", |i| i["mode"] == json!("normal") && i["board_focus"] == json!(false));
    std::thread::sleep(Duration::from_millis(500));
    o.send(b"what now?\r"); // the cursor is after the ids
    until("the user's message", 10, || !typed(&o).is_empty());
    assert_eq!(typed(&o).iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), ["i1 i2 what now?"]);
}

#[test]
fn ui_item_box_snapshot_120x40() {
    let (mut o, mut c) = two_items("itemsnap", &[]);
    // the time the item was added is in the box: a fixed one, written as a hand edit
    let f = items_file(&o);
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    v["items"][0]["since"] = json!("2026-01-02T03:04:05+00:00");
    write_items(&f, &v.to_string());
    std::thread::sleep(Duration::from_secs(2)); // the watcher's poll
    o.resize(120, 40);
    wait_info(&mut c, "the new size", |i| i["cols"] == json!(120));
    open_item_box(&mut o, &mut c, "i1");
    o.wait_for("since: 2026-01-02");
    let t = calm_box(&o);
    assert!(t.contains("[ send to master ]  [ x ]"), "{t}");
    insta::assert_snapshot!("item_box_120x40", t);
}

#[test]
fn ui_item_box_send_to_master_types_nothing_into_a_master_that_waits_at_a_permission_dialog() {
    let (mut o, mut c) = two_items("senddialog", &[("FAKE_MODE", "permission")]);
    o.send(b"hi\r");
    o.wait_for("Do you want to");
    wait_info(&mut c, "the board is still there", |i| lane_cards(i, "Open items") == ["i1", "i2"]);
    std::thread::sleep(Duration::from_millis(800));
    let raw_file = o.dir.join("master.raw");
    let before = std::fs::read(&raw_file).unwrap_or_default().len();
    open_item_box(&mut o, &mut c, "i1");
    o.send(b"s");
    wait_info(&mut c, "closed", |i| i["mode"] == json!("normal"));
    o.wait_for("the master waits at a dialog");
    assert_eq!(std::fs::read(&raw_file).unwrap_or_default().len(), before, "not a byte reached the dialog (a digit of the id would answer it)");
}

/// Pass: `master-agent -- codex ...` is recognised on its own (the window writes the Codex profile, runs the pane as Codex), a worker
/// Stop reaches the idle Codex master as a typed envelope, and a draft in its box holds the next event and is submitted untouched.
#[test]
fn ui_codex_master_command_receives_a_worker_event_and_keeps_its_draft() {
    let name = "codx";
    // outside Outer's own dir, which launch removes and recreates
    let dir = PathBuf::from(format!("/tmp/ma-ui-{}-{name}-files", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let codex = dir.join("codex");
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ma-master/tests/fake_codex.py").canonicalize().unwrap();
    std::fs::write(&codex, format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake.display())).unwrap();
    std::fs::set_permissions(&codex, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (cmdline, homedir, logpath) = (codex.display().to_string(), home.display().to_string(), dir.join("master.log").display().to_string());
    let mut o = Outer::launch_with(name, 120, 40, &[("MA_TEST_MASTER_CMD", &cmdline), ("HOME", &homedir), ("FAKE_LOG", &logpath), ("FAKE_ANSWER", "master saw it"), ("FAKE_WORK_S", "1.5")], true);
    let mut c = o.ctl();
    let end = Instant::now() + WAIT;
    let master = loop {
        let l = c.call(json!({"op": "list"}));
        let p = &l["panes"][0];
        if p["name"] == "master" && p["ui"] == "idle" && p["agent"] == "codex" && p["pane"].as_u64().is_some() {
            break p["pane"].as_u64().unwrap();
        }
        assert!(Instant::now() < end, "the Codex master never came up: {l}\nscreen:\n{}", o.text());
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(home.join(".codex/master-agent.config.toml").is_file(), "the window's own Codex profile was written");
    let said = || -> Vec<String> {
        std::fs::read_to_string(dir.join("master.log")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter_map(|v| v["text"].as_str().map(String::from)).collect()
    };
    let envelopes = |s: &[String]| s.iter().filter(|t| t.starts_with("[master-agent events")).cloned().collect::<Vec<_>>();
    let spawn_event = |c: &mut Ctl, worker: &str| {
        let cmd = format!("sleep 1; printf '%s' '{{\"last_assistant_message\":\"all done\"}}' | {BIN} hook Stop; exec sleep 600");
        let r = c.call(json!({"op": "spawn", "name": worker, "cwd": dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["/bin/sh", "-c", cmd]}));
        assert_eq!(r["ok"], true, "{r}");
    };
    spawn_event(&mut c, "api");
    until("the envelope was typed into the idle Codex master", 60, || !envelopes(&said()).is_empty());
    let got = envelopes(&said());
    assert_eq!(got.len(), 1, "{:?}", said());
    assert!(got[0].contains("STOPPED\tapi\t") && got[0].contains("all done"), "{}", got[0]);

    c.focus(master);
    o.send(b"my draft text");
    until("the draft shows in the Codex master", 20, || c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().any(|p| p["pane"] == json!(master) && p["draft"] == json!(true)));
    spawn_event(&mut c, "web");
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(said().len(), 1, "nothing typed over the draft: {:?}", said());
    assert!(o.text().contains("my draft text"), "the draft is still in the box:\n{}", o.text());
    c.focus(master);
    o.send(b"\r");
    until("the draft was submitted", 60, || said().iter().any(|t| t == "my draft text"));
    until("the held envelope arrived after the draft's turn", 60, || envelopes(&said()).len() >= 2);
    let s = said();
    let env2 = envelopes(&s);
    assert!(env2[1].contains("STOPPED\tweb\t"), "{}", env2[1]);
    assert_eq!(s.iter().filter(|t| t.as_str() == "my draft text").count(), 1, "the draft alone, intact: {s:?}");
    let _ = o.child.kill();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The first window ever (nothing of master-agent in its config folder) starts on the dashboard, so the empty board is seen; the choice is not
/// saved, so the next start is the grid again. Who already has a commands file keeps the grid.
#[test]
fn ui_first_run_starts_on_the_dashboard_once_and_who_was_here_before_keeps_the_grid() {
    let cfg = PathBuf::from(format!("/tmp/ma-ui-{}-first-run-cfg", std::process::id()));
    let _ = std::fs::remove_dir_all(&cfg);
    let commands = cfg.join("commands.toml");
    let env = [("MASTER_AGENT_NO_ONBOARD", ""), ("MASTER_AGENT_CONFIG", commands.to_str().unwrap())];
    let start = |name: &str| {
        let o = Outer::launch(name, 160, 40, &env);
        o.wait_for("○ master");
        let mut c = o.ctl();
        let arrange = info(&mut c)["arrange"].clone();
        (o, arrange)
    };
    let (o, arrange) = start("first-run");
    assert_eq!(arrange, json!("dashboard"), "{}", o.text());
    o.wait_for("No workers yet");
    let saved = std::fs::read_to_string(cfg.join("ui.toml")).unwrap();
    assert!(saved.contains("seen") && !saved.contains("arrange"), "{saved}");
    drop(o);
    let (o, arrange) = start("second-run");
    assert_eq!(arrange, json!("grid"), "{}", o.text());
    drop(o);
    let _ = std::fs::remove_dir_all(&cfg);
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(&commands, "").unwrap();
    let (o, arrange) = start("old-user");
    assert_eq!(arrange, json!("grid"), "{}", o.text());
    assert!(!cfg.join("ui.toml").exists());
}

/// A first run too narrow for the master and the board side by side (under 120 columns) keeps the grid; a first run that started wide falls
/// back to the grid while it is narrow.
#[test]
fn ui_first_run_under_120_columns_keeps_the_grid_and_shows_the_master() {
    let cfg = PathBuf::from(format!("/tmp/ma-ui-{}-narrow-first-cfg", std::process::id()));
    let commands = cfg.join("commands.toml");
    let env = [("MASTER_AGENT_NO_ONBOARD", ""), ("MASTER_AGENT_CONFIG", commands.to_str().unwrap())];
    let shows_master = |o: &Outer, c: &mut Ctl, cols: u64, arrange: &str| {
        wait_info(c, arrange, |i| i["cols"] == json!(cols) && i["arrange"] == json!(arrange) && i["master_hidden"] == json!(false) && i["panes"][0]["pane"] == json!(1));
        o.wait("claude on screen", |t| t.contains("Claude Code") && t.contains("No workers yet") == (arrange == "dashboard"));
    };
    for (name, cols, rows) in [("narrow-first", 80, 24), ("tabbed-first", 119, 40)] {
        let _ = std::fs::remove_dir_all(&cfg);
        let o = Outer::launch(name, cols, rows, &env);
        o.wait_for("○ master");
        let mut c = o.ctl();
        shows_master(&o, &mut c, cols.into(), "grid");
        o.resize(120, 40);
        shows_master(&o, &mut c, 120, "grid");
    }
    let _ = std::fs::remove_dir_all(&cfg);
    let o = Outer::launch("wide-first", 120, 40, &env);
    o.wait_for("No workers yet");
    let mut c = o.ctl();
    o.resize(119, 40);
    shows_master(&o, &mut c, 119, "grid");
    o.resize(120, 40);
    shows_master(&o, &mut c, 120, "dashboard");
}

/// "Try it" while claude asks whether to trust the folder (what a first run meets) says what to do, and never shows the confirm box.
#[test]
fn ui_try_it_at_the_trust_dialog_says_to_answer_it_first() {
    let mut o = restorable("onboard-trust", 120, 40, &[("MASTER_AGENT_NO_ONBOARD", ""), ("FAKE_MODE", "trust")]);
    o.wait("the empty board beside the dialog", |t| t.contains("No workers yet") && t.contains("! master"));
    let mut c = o.ctl();
    to_board(&mut o, &mut c);
    o.send(b"t");
    o.wait_for("first answer the question in the master's pane");
    let i = wait_info(&mut c, "the master has the keyboard", |i| i["board_focus"] == json!(false));
    assert_eq!(i["mode"], json!("normal"), "{}", o.text());
    assert!(!o.text().contains("Run?"), "{}", o.text());
}

/// A window on the dashboard with no worker yet, the master idle at its box.
fn empty_board(name: &str) -> (Outer, Ctl) {
    // (restorable: the workers are the fake claude too, under a HOME of their own, never the real one)
    let o = restorable(name, 120, 40, &[("MASTER_AGENT_NO_ONBOARD", "")]);
    o.wait("the empty board", |t| t.contains("No workers yet") && t.contains("○ master  idle"));
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    (o, c)
}

fn submitted(o: &Outer) -> String {
    std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default()
}

fn to_board(o: &mut Outer, c: &mut Ctl) {
    o.send(PREFIX);
    o.send(b"\t");
    wait_info(c, "the board has the keyboard", |i| i["board_focus"] == json!(true));
}

/// 1-3 put a sample into the master's box and send nothing; the same keys typed in the master pane are its own, and a typed draft is never
/// written over.
#[test]
fn ui_empty_board_samples_go_into_the_masters_box_unsent_and_never_over_a_draft() {
    let (mut o, mut c) = empty_board("onboard-samples");
    o.settle();
    insta::assert_snapshot!("onboard_empty_120x40", snap(&o));
    // in the master pane the keys are claude's
    o.send(b"1t");
    o.wait_for("❯ 1t");
    assert_eq!(info(&mut c)["mode"], json!("normal"));
    // over that draft: refused
    to_board(&mut o, &mut c);
    o.send(b"t");
    o.wait_for("send or clear the text");
    let i = wait_info(&mut c, "the master keeps its draft and the keyboard", |i| i["board_focus"] == json!(false));
    assert_eq!(i["mode"], json!("normal"), "{}", o.text());
    to_board(&mut o, &mut c);
    o.send(b"2");
    o.wait_for("not typed into the master");
    assert!(!o.text().contains("Find and fix the build error❯") && o.text().contains("❯ 1t"), "{}", o.text());
    o.send(b"\x1b");
    wait_info(&mut c, "the master", |i| i["board_focus"] == json!(false));
    o.send(b"\x7f\x7f");
    o.wait("the box is empty", |t| !t.contains("❯ 1t"));
    to_board(&mut o, &mut c);
    o.send(b"2");
    o.wait_for("❯ Find and fix the build error");
    wait_info(&mut c, "the master has the keyboard", |i| i["board_focus"] == json!(false));
    std::thread::sleep(Duration::from_millis(800));
    assert!(submitted(&o).is_empty(), "nothing is sent: {}", submitted(&o));
}

/// "Try it" asks first; only y sends the brief to the master. The two workers it asks for (started here as the master would) then show
/// Working, Needs you and Done on the board.
#[test]
fn ui_try_it_asks_once_sends_the_brief_and_its_workers_go_working_needs_you_done() {
    let (mut o, mut c) = empty_board("onboard-demo");
    worker_cfg(&o, "demo-readme", "idle", 600);
    worker_cfg(&o, "demo-todos", "permission", 1);
    to_board(&mut o, &mut c);
    o.send(b"t");
    o.wait_for("Run?");
    o.settle();
    insta::assert_snapshot!("onboard_confirm_120x40", snap(&o));
    o.send(b"n");
    wait_info(&mut c, "cancelled", |i| i["mode"] == json!("normal"));
    std::thread::sleep(Duration::from_millis(800));
    assert!(submitted(&o).is_empty(), "nothing without y: {}", submitted(&o));
    o.send(b"t");
    o.wait_for("Run?");
    o.send(b"y");
    wait_info(&mut c, "the keyboard stays on the board", |i| i["mode"] == json!("normal") && i["board_focus"] == json!(true));
    until("the brief reached the master", 20, || submitted(&o).contains("demo-todos"));
    assert!(submitted(&o).contains("READ ONLY"), "{}", submitted(&o));

    tool_call(&mut c, "master_start", json!({"title": "demo"}));
    start_worker(&mut c, &o, "demo-readme", "read the README");
    start_worker(&mut c, &o, "demo-todos", "list the TODOs and ask");
    wait_info(&mut c, "one working, one asking", |i| {
        lane_counts(i).iter().any(|(n, k)| n == "Working" && *k == 1) && lane_counts(i).iter().any(|(n, k)| n == "Needs you" && *k == 1)
    });
    assert!(!o.text().contains("No workers yet"), "{}", o.text());
    let asking = pane_order(&mut c).into_iter().find(|p| p.0 == "demo-todos").unwrap().1;
    // Enter, with no other key first, opens the question (not the worker that started before it); Enter again answers it
    wait_info(&mut c, "the cursor on the question", |i| i["cursor"] == json!({"kind": "worker", "id": asking}));
    o.send(b"\r");
    wait_info(&mut c, "the question is open", |i| i["popup"]["pane"] == json!(asking));
    o.wait_for("Do you want to");
    o.send(b"\r");
    wait_info(&mut c, "answered", |i| lane_counts(i).iter().all(|(n, k)| n != "Needs you" || *k == 0));
    for name in ["demo-readme", "demo-todos"] {
        tool_call(&mut c, "worker_stop", json!({"name": name, "summary": "done"}));
    }
    wait_info(&mut c, "both done", |i| lane_counts(i).iter().any(|(n, k)| n == "Done" && *k == 2));
    assert!(!o.text().contains("No workers yet"), "not a first run any more: {}", o.text());
}

// ---- notes folder of a folder that is not a git repository (and the refusals) ----------------------------------------------------------

fn close_window(mut o: Outer) {
    let _ = o.child.kill();
    let _ = o.child.wait();
}

/// Pass: opening a master (Claude, here) in a fresh folder that is not a git repository makes `.claude/session-bridge-notes`
/// and its `config.json` at once — before any master_start — naming the project folder, and the master session is untouched.
#[test]
fn ui_opening_a_claude_master_in_a_fresh_non_git_folder_makes_its_notes_folder_and_config() {
    let o = Outer::launch_with("notesclaude", 120, 36, &[], true);
    o.wait_for("○ master");
    let notes = o.dir.join(".claude/session-bridge-notes");
    let real = std::fs::canonicalize(&o.dir).unwrap();
    let cfg_path = notes.join("config.json");
    until("the window made the notes folder and config", 30, || cfg_path.is_file());
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert_eq!(cfg["repo"], real.display().to_string(), "config.json names the project folder");
    assert!(!o.dir.join(".git").exists(), "still no git repository: nothing was turned into one");
    close_window(o);
    let _ = std::fs::remove_dir_all(format!("/tmp/ma-ui-{}-notesclaude", std::process::id()));
}

/// Pass: the same for a Codex master: the window makes the folder and config itself, whatever the master agent is.
#[test]
fn ui_opening_a_codex_master_in_a_fresh_non_git_folder_makes_its_notes_folder_and_config() {
    let name = "notescodex";
    let dir = PathBuf::from(format!("/tmp/ma-ui-{}-{name}-files", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let codex = dir.join("codex");
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ma-master/tests/fake_codex.py").canonicalize().unwrap();
    std::fs::write(&codex, format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake.display())).unwrap();
    std::fs::set_permissions(&codex, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (cmdline, homedir, logpath) = (codex.display().to_string(), home.display().to_string(), dir.join("master.log").display().to_string());
    let o = Outer::launch_with(name, 120, 40, &[("MA_TEST_MASTER_CMD", &cmdline), ("HOME", &homedir), ("FAKE_LOG", &logpath)], true);
    let mut c = o.ctl();
    let end = Instant::now() + WAIT;
    loop {
        let l = c.call(json!({"op": "list"}));
        let p = &l["panes"][0];
        if p["name"] == "master" && p["ui"] == "idle" && p["agent"] == "codex" {
            break;
        }
        assert!(Instant::now() < end, "the Codex master never came up: {l}\nscreen:\n{}", o.text());
        std::thread::sleep(Duration::from_millis(100));
    }
    let notes = o.dir.join(".claude/session-bridge-notes");
    let cfg_path = notes.join("config.json");
    until("the window made the notes folder and config for Codex", 30, || cfg_path.is_file());
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert_eq!(cfg["repo"], std::fs::canonicalize(&o.dir).unwrap().display().to_string());
    assert!(!o.dir.join(".git").exists());
    close_window(o);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(format!("/tmp/ma-ui-{}-{name}", std::process::id()));
}

/// Pass: opening a master in the home folder (temporary HOME) refuses: the window itself shows why and what to do (a pop-up
/// the user sees, not only a tool error), creates nothing there, and the master's tool refusal says the same (no bridge.py).
#[test]
fn ui_opening_a_master_in_the_home_folder_refuses_visibly_and_creates_nothing() {
    let base = PathBuf::from(format!("/tmp/ma-ui-{}-notes-home", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (home, ma) = (base.join("home"), base.join("ma"));
    std::fs::create_dir_all(&home).unwrap();
    let (homedir, madir) = (home.display().to_string(), ma.display().to_string());
    let mut o = Outer::launch_with("noteshome", 120, 36, &[("HOME", &homedir), ("MA_TEST_CWD", &homedir), ("MASTER_AGENT_DIR", &madir)], true);
    let t = o.wait_for("keeps a project's notes");
    for want in [
        "cannot open master here",
        "will not put them in the home folder",
        "in a project folder instead",
        "mkdir ~/my-project",
        "~/my-project && master-agent",
        "press any key to close",
    ] {
        assert!(t.contains(want), "{want:?} missing from the refusal the user sees:\n{t}");
    }
    if let Ok(dir) = std::env::var("MA_NOTES_EVIDENCE") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(Path::new(&dir).join("home-folder-refusal.txt"), o.text() + "\n").unwrap();
    }
    let mut c = o.ctl();
    wait_info(&mut c, "the refusal pop-up", |i| i["mode"] == json!("refusal"));
    assert!(!home.join(".claude").exists(), "nothing was created in the home folder");
    // the master's own tool refusal says the same to the model, without naming any skill script
    wait_master_sid(&mut c);
    let r = c.call(json!({"op": "tool", "name": "master_start", "args": {"title": "x"}}));
    assert_eq!((r["ok"].clone(), r["is_error"].clone()), (json!(true), json!(true)), "{r}");
    let msg = r["text"].as_str().unwrap();
    for want in ["keeps a project's notes", "will not put them in the home folder", "Open master-agent in a project folder instead", "mkdir ~/my-project"] {
        assert!(msg.contains(want), "{want:?} missing from the tool refusal: {msg}");
    }
    assert!(!msg.contains("bridge.py"), "the refusal mentions no skill script: {msg}");
    assert!(!home.join(".claude").exists(), "the tool refusal created nothing in the home folder");
    // any key closes the pop-up and the window is still usable
    o.send(b" ");
    wait_info(&mut c, "the pop-up closed", |i| i["mode"] == json!("normal"));
    close_window(o);
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(format!("/tmp/ma-ui-{}-noteshome", std::process::id()));
}
