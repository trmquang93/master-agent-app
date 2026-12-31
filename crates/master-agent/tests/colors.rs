//! Colour fidelity: what a program prints inside a pane must reach the outer terminal with the same colours it would have
//! had without the window. master-agent runs in a PTY whose output feeds a vt100 "outer terminal" (which also answers the
//! colour queries like a real one); the child is the master pane.
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_master-agent");

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap()
}

/// What the fake outer terminal answers to OSC 10/11/4 queries (None = like a terminal that ignores them).
#[derive(Clone, Copy)]
struct Theme {
    fg: (u8, u8, u8),
    bg: (u8, u8, u8),
    /// the 16 theme colours; None = a made-up distinct palette (pal)
    ansi: Option<[(u8, u8, u8); 16]>,
}

const LIGHT: Theme = Theme { fg: (0x11, 0x22, 0x33), bg: (0xfa, 0xf0, 0xe6), ansi: None };

fn rgb16(c: (u8, u8, u8)) -> String {
    format!("rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}", c.0, c.1, c.2)
}

/// the fake terminal's palette entry n (distinct from the xterm defaults so a made-up answer cannot pass)
fn pal(n: u8) -> (u8, u8, u8) {
    (n.wrapping_mul(7).wrapping_add(3), 255 - n, n ^ 0x5a)
}

/// Replies to the queries found in buf[from..]; returns (reply bytes, new from).
fn answer(buf: &[u8], mut from: usize, theme: Option<Theme>) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut i = from;
    while i < buf.len() {
        if buf[i] != 0x1b {
            i += 1;
            continue;
        }
        if i + 1 >= buf.len() {
            break;
        }
        let mut j = i + 2;
        let end = match buf[i + 1] {
            b'[' => {
                while j < buf.len() && !(0x40..=0x7e).contains(&buf[j]) {
                    j += 1;
                }
                (j < buf.len()).then(|| j + 1)
            }
            b']' => {
                let mut e = None;
                while j < buf.len() {
                    if buf[j] == 7 {
                        e = Some(j + 1);
                        break;
                    }
                    if buf[j] == 0x1b && j + 1 < buf.len() && buf[j + 1] == b'\\' {
                        e = Some(j + 2);
                        break;
                    }
                    j += 1;
                }
                e
            }
            _ => Some(i + 2),
        };
        let Some(e) = end else { break };
        let seq = String::from_utf8_lossy(&buf[i..e]).to_string();
        let st = if seq.ends_with('\x07') { "\x07" } else { "\x1b\\" };
        if seq == "\x1b[c" || seq == "\x1b[0c" {
            out.extend_from_slice(b"\x1b[?62;22c");
        } else if let (Some(t), Some(body)) = (theme, seq.strip_prefix("\x1b]").map(|s| s.trim_end_matches(st))) {
            if body == "10;?" {
                out.extend_from_slice(format!("\x1b]10;{}{st}", rgb16(t.fg)).as_bytes());
            } else if body == "11;?" {
                out.extend_from_slice(format!("\x1b]11;{}{st}", rgb16(t.bg)).as_bytes());
            } else if let Some(n) = body.strip_prefix("4;").and_then(|r| r.strip_suffix(";?")).and_then(|n| n.parse::<u8>().ok()) {
                let c = match theme.and_then(|t| t.ansi) {
                    Some(a) if n < 16 => a[n as usize],
                    _ => pal(n),
                };
                out.extend_from_slice(format!("\x1b]4;{n};{}{st}", rgb16(c)).as_bytes());
            }
        }
        i = e;
        from = i;
    }
    (out, from)
}

struct Outer {
    master: Box<dyn MasterPty + Send>,
    term: Arc<Mutex<vt100::Parser>>,
    raw: Arc<Mutex<Vec<u8>>>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    dir: PathBuf,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
}

impl Outer {
    /// master_cmd: what the master pane runs; env: extra variables for master-agent ("-" removes one; TERM and COLORTERM have defaults)
    fn launch(name: &str, cols: u16, rows: u16, env: &[(&str, &str)], theme: Option<Theme>, master_cmd: &str) -> Outer {
        Outer::launch_mode(name, cols, rows, env, theme, master_cmd, false)
    }

    /// attach: the real path, `master-agent attach` (panes live in a daemon the window mirrors) instead of the in-process window
    fn launch_mode(name: &str, cols: u16, rows: u16, env: &[(&str, &str)], theme: Option<Theme>, master_cmd: &str, attach: bool) -> Outer {
        let dir = PathBuf::from(format!("/tmp/ma-colors-{name}"));
        let sub = if attach { "attach" } else { "--state-file {d}/state.json" };
        let sh = format!("exec {BIN} {sub} -- /bin/sh -c '{master_cmd}'").replace("{d}", &dir.display().to_string());
        Outer::launch_sh(name, cols, rows, env, theme, &sh)
    }

    /// sh_cmd: the whole shell command that runs in the outer terminal (master-agent, or a program directly)
    fn launch_sh(name: &str, cols: u16, rows: u16, env: &[(&str, &str)], theme: Option<Theme>, sh_cmd: &str) -> Outer {
        let dir = PathBuf::from(format!("/tmp/ma-colors-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pty = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args(["-c", &format!("{sh_cmd} 2>{d}/stderr.txt", d = dir.display())]);
        cmd.cwd(&dir);
        cmd.env_clear();
        let mut vars: Vec<(String, String)> = vec![("PATH".into(), std::env::var("PATH").unwrap()), ("HOME".into(), std::env::var("HOME").unwrap()),
            ("TERM".into(), "xterm-256color".into()), ("COLORTERM".into(), "truecolor".into()), ("LANG".into(), "en_US.UTF-8".into()), ("OUTDIR".into(), dir.display().to_string()), ("MASTER_AGENT_NO_NOTIFY".into(), "1".into()), ("MASTER_AGENT_NO_ONBOARD".into(), "1".into()), ("MASTER_AGENT_DIR".into(), dir.display().to_string()),
            // never the user's own ui.toml (the dashboard paints its cards in 24-bit colour; the chrome tests are of the default grid)
            ("MASTER_AGENT_CONFIG".into(), dir.join("commands.toml").display().to_string())];
        for (k, v) in env {
            vars.retain(|(k2, _)| k2 != k);
            if *v != "-" {
                vars.push((k.to_string(), v.to_string()));
            }
        }
        for (k, v) in vars {
            cmd.env(k, v);
        }
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let writer = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
        let w2 = writer.clone();
        let term = Arc::new(Mutex::new(vt100::Parser::new(nz(rows), nz(cols), 0)));
        let raw = Arc::new(Mutex::new(Vec::new()));
        let (t2, r2) = (term.clone(), raw.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            let mut from = 0;
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                t2.lock().unwrap().process(&buf[..n]);
                let (reply, f) = {
                    let mut r = r2.lock().unwrap();
                    r.extend_from_slice(&buf[..n]);
                    answer(&r, from, theme)
                };
                from = f;
                if !reply.is_empty() {
                    let mut w = w2.lock().unwrap();
                    let _ = w.write_all(&reply);
                    let _ = w.flush();
                }
            }
        });
        Outer { master: pty.master, term, raw, child, dir, writer }
    }

    fn text(&self) -> String {
        let t = self.term.lock().unwrap();
        let rows: Vec<String> = t.screen().rows(0, t.screen().size().1.get()).map(|r| r.replace('\u{a0}', " ").trim_end().to_string()).collect();
        rows.join("\n").trim_end().to_string()
    }

    fn wait_for(&self, needle: &str) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let t = self.text();
            if t.contains(needle) {
                return t;
            }
            assert!(Instant::now() < end, "timeout waiting for {needle:?}; outer screen:\n{t}\nstderr: {}", std::fs::read_to_string(self.dir.join("stderr.txt")).unwrap_or_default());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn send(&self, bytes: &[u8]) {
        let mut w = self.writer.lock().unwrap();
        w.write_all(bytes).unwrap();
        w.flush().unwrap();
    }

    /// the screen has not changed for `quiet` (and at least `min` has passed): what the user would be looking at
    fn settle(&self, min: Duration, quiet: Duration) -> String {
        self.settle_in(min, quiet, &|| self.text())
    }

    /// same, looking only at what `look` returns (the pane, not the window's clock)
    fn settle_in(&self, min: Duration, quiet: Duration, look: &dyn Fn() -> String) -> String {
        let start = Instant::now();
        let end = start + Duration::from_secs(60);
        let mut last = (look(), Instant::now());
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let t = look();
            if t != last.0 {
                last = (t, Instant::now());
            } else if last.1.elapsed() >= quiet && start.elapsed() >= min {
                return t;
            }
            assert!(Instant::now() < end, "screen never settled:\n{}", last.0);
        }
    }

    fn file(&self, name: &str) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(s) = std::fs::read_to_string(self.dir.join(name)) {
                if !s.is_empty() {
                    return s;
                }
            }
            assert!(Instant::now() < end, "timeout waiting for file {name}; outer screen:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Outer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        if let Ok(s) = std::fs::read_to_string(self.dir.join("daemon.json")) {
            if let Some(pid) = s.split("\"pid\":").nth(1).and_then(|r| r.trim_start().split(|c: char| !c.is_ascii_digit()).next()).and_then(|p| p.parse::<i32>().ok()) {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = &self.master;
    }
}

/// The colour matrix: one line per kind, each starting with a marker "Lnn" so the test finds it on the outer screen.
fn matrix() -> Vec<u8> {
    let mut m = String::new();
    let line = |l: &mut String, s: &str| {
        l.push_str(s);
        l.push_str("\x1b[0m\r\n");
    };
    let mut n = 0;
    let mut mk = |s: &mut String, body: &str| {
        line(s, &format!("\x1b[0mL{n:02} {body}"));
        n += 1;
    };
    mk(&mut m, "plain default colours");
    mk(&mut m, &(0..8).map(|i| format!("\x1b[3{i}m{i}")).collect::<String>());
    mk(&mut m, &(0..8).map(|i| format!("\x1b[9{i}m{i}")).collect::<String>());
    mk(&mut m, &(0..8).map(|i| format!("\x1b[4{i}m{i}")).collect::<String>());
    mk(&mut m, &(0..8).map(|i| format!("\x1b[10{i}m{i}")).collect::<String>());
    for row in 0..4 {
        mk(&mut m, &(0..60).map(|k| format!("\x1b[38;5;{}mx", 16 + row * 60 + k)).collect::<String>());
    }
    for row in 0..4 {
        mk(&mut m, &(0..60).map(|k| format!("\x1b[48;5;{}m ", 16 + row * 60 + k)).collect::<String>());
    }
    mk(&mut m, &(0..16).map(|i| format!("\x1b[38;5;{i}mx\x1b[48;5;{i}m ")).collect::<String>());
    mk(&mut m, &(0..30).map(|k| format!("\x1b[38;2;{};{};{}m\x1b[48;2;{};{};{}mt", k * 8, 255 - k * 8, k * 3, 255 - k * 8, k * 8, 90)).collect::<String>());
    mk(&mut m, "\x1b[1mbold\x1b[0m \x1b[2mdim\x1b[0m \x1b[1;2mbold+dim\x1b[0m \x1b[3mitalic\x1b[0m \x1b[4munder\x1b[0m \x1b[7mreverse\x1b[0m \x1b[1;31mbold red\x1b[0m \x1b[2;38;5;99mdim 99\x1b[0m");
    mk(&mut m, "\x1b[7;32mrev green\x1b[0m \x1b[7;38;2;1;2;3;48;2;200;100;50mrev rgb\x1b[0m \x1b[1;3;4;33;44mall five\x1b[0m");
    // a colour then back to default on one side only
    mk(&mut m, "\x1b[41mred bg\x1b[49m default bg again \x1b[31mred fg\x1b[39m default fg again \x1b[38;5;200;48;5;22mboth\x1b[39m bg only\x1b[49m none");
    m.push_str("END\r\n");
    m.into_bytes()
}

#[derive(Debug, PartialEq)]
struct Cell {
    ch: String,
    fg: vt100::Color,
    bg: vt100::Color,
    flags: [bool; 5],
}

fn cell(c: &vt100::Cell) -> Cell {
    Cell { ch: if c.contents().is_empty() { " ".into() } else { c.contents().to_string() }, fg: c.fgcolor(), bg: c.bgcolor(), flags: [c.bold(), c.dim(), c.italic(), c.underline(), c.inverse()] }
}

/// The outer cells of every matrix line, against what a terminal gets when the bytes are written to it directly.
fn compare_matrix(o: &Outer, bytes: &[u8]) {
    o.wait_for("END");
    std::thread::sleep(Duration::from_millis(500));
    let mut reference = vt100::Parser::new(nz(40), nz(120), 0);
    reference.process(bytes);
    let outer = o.term.lock().unwrap();
    let (os, rs) = (outer.screen(), reference.screen());
    let (orows, ocols) = (os.size().0.get(), os.size().1.get());
    let mut checked = 0;
    for rr in 0..40u16 {
        let text = rs.rows(0, 120).nth(rr as usize).unwrap();
        let Some(marker) = text.get(..3).filter(|m| m.starts_with('L') && m[1..].chars().all(|c| c.is_ascii_digit())) else { continue };
        // find the marker on the outer screen
        let mut found = None;
        'o: for orow in 0..orows {
            for ocol in 0..ocols.saturating_sub(3) {
                let s: String = (0..3).map(|k| os.cell(orow, ocol + k).map_or(String::new(), |c| c.contents().to_string())).collect();
                if s == marker {
                    found = Some((orow, ocol));
                    break 'o;
                }
            }
        }
        let (orow, ocol) = found.unwrap_or_else(|| panic!("marker {marker} not on the outer screen:\n{}", o.text()));
        for k in 0..64u16 {
            let (Some(rc), Some(oc)) = (rs.cell(rr, k), os.cell(orow, ocol + k)) else { break };
            let (a, b) = (cell(rc), cell(oc));
            assert_eq!(b, a, "line {marker} column {k}: outer {b:?} != direct {a:?}");
            checked += 1;
        }
    }
    assert!(checked > 1000, "only {checked} cells compared");
}

fn write_matrix(name: &str) -> (Vec<u8>, String) {
    let bytes = matrix();
    let p = format!("/tmp/ma-colors-{name}.matrix");
    std::fs::write(&p, &bytes).unwrap();
    (bytes, format!("cat {p}; sleep 600"))
}

#[test]
fn colours_reach_the_outer_terminal_as_the_child_printed_them() {
    let (bytes, cmd) = write_matrix("matrix");
    for attach in [false, true] {
        let o = Outer::launch_mode(&format!("matrix{attach}"), 200, 50, &[], Some(LIGHT), &cmd, attach);
        compare_matrix(&o, &bytes);
    }
}

/// A program that asks the terminal for its colours the way claude's auto theme does (OSC 11, plus OSC 10 and OSC 4), then DA1
/// as the "no more answers" marker, and records exactly what came back.
fn query_script(name: &str) -> String {
    let p = format!("/tmp/ma-colors-{name}.py");
    std::fs::write(&p, r#"
import os, termios, tty, select, time
fd = 0
old = termios.tcgetattr(fd)
tty.setraw(fd)
os.write(1, b"\x1b]10;?\x07\x1b]11;?\x1b\\\x1b]4;1;?\x07\x1b]4;200;?\x07\x1b[c")
buf = b""
end = time.time() + 8
while time.time() < end and not (b"\x1b[?" in buf and buf.endswith(b"c")):
    if select.select([fd], [], [], 0.2)[0]:
        buf += os.read(fd, 4096)
termios.tcsetattr(fd, termios.TCSADRAIN, old)
open(os.environ["OUTDIR"] + "/reply.txt", "w").write(repr(buf))
time.sleep(600)
"#).unwrap();
    format!("python3 -I {p}")
}

#[test]
fn child_colour_queries_are_answered_with_the_real_terminals_values() {
  for attach in [false, true] {
    let o = Outer::launch_mode(&format!("query{attach}"), 120, 30, &[], Some(LIGHT), &query_script(&format!("query{attach}")), attach);
    let got = o.file("reply.txt");
    // the real terminal's theme (a light one), not a made-up dark default: claude's auto theme reads OSC 11
    assert!(got.contains(r"\x1b]10;rgb:1111/2222/3333"), "OSC 10: {got}");
    assert!(got.contains(r"\x1b]11;rgb:fafa/f0f0/e6e6"), "OSC 11: {got}");
    let p = |n: u8| rgb16(pal(n));
    assert!(got.contains(&format!(r"\x1b]4;1;{}", p(1))), "OSC 4;1: {got}");
    // 16-255 are the standard cube (200 = 255,0,215)
    assert!(got.contains(r"\x1b]4;200;rgb:ffff/0000/d7d7"), "OSC 4;200: {got}");
    // the terminator of the query is the terminator of the answer
    assert!(got.contains(&format!(r"\x1b]10;{}\x07", rgb16(LIGHT.fg))) && got.contains(&format!(r"\x1b]11;{}\x1b\\", rgb16(LIGHT.bg))), "{got}");
  }
}

#[test]
fn child_is_not_told_made_up_colours_by_a_terminal_that_does_not_answer() {
  for attach in [false, true] {
    let o = Outer::launch_mode(&format!("query-none{attach}"), 120, 30, &[], None, &query_script(&format!("query-none{attach}")), attach);
    let got = o.file("reply.txt");
    assert!(!got.contains(r"\x1b]10;") && !got.contains(r"\x1b]11;") && !got.contains(r"\x1b]4;"), "no colour answer expected: {got}");
    assert!(got.contains(r"\x1b[?62;22c"), "DA1 is still answered: {got}");
  }
}

#[test]
fn child_env_matches_the_outer_terminals_colour_support() {
    let show = r#"printf "%s|%s|%s|%s" "$TERM" "$COLORTERM" "$COLORFGBG" "$TERM_PROGRAM" > $OUTDIR/env.txt; sleep 600"#;
    let cases: [(&str, &[(&str, &str)], &str); 4] = [
        ("truecolor", &[("COLORFGBG", "0;15"), ("TERM_PROGRAM", "iTerm.app")], "xterm-256color|truecolor|0;15|"),
        ("24bit", &[("COLORTERM", "24bit")], "xterm-256color|24bit||"),
        ("256", &[("COLORTERM", "-"), ("TERM_PROGRAM", "Apple_Terminal")], "xterm-256color|||"),
        ("16", &[("TERM", "xterm"), ("COLORTERM", "-")], "xterm|||"),
    ];
    for (name, env, want) in cases {
        for attach in [false, true] {
            let o = Outer::launch_mode(&format!("env-{name}{attach}"), 120, 30, env, Some(LIGHT), show, attach);
            assert_eq!(o.file("env.txt"), want, "{name} attach={attach}: TERM|COLORTERM|COLORFGBG|TERM_PROGRAM");
        }
    }
}

#[test]
fn chrome_has_no_hard_coded_rgb() {
    let o = Outer::launch("chrome", 120, 30, &[], Some(LIGHT), "echo hello; sleep 600");
    o.wait_for("hello");
    std::thread::sleep(Duration::from_millis(500));
    let raw = o.raw.lock().unwrap().clone();
    let s = String::from_utf8_lossy(&raw);
    assert!(!s.contains("38;2;") && !s.contains("48;2;"), "the header, borders and status bar use the user's palette, not RGB");
    assert!(s.contains("\x1b[39m") || s.contains("\x1b[49m") || s.contains("\x1b[0m"), "default colours are set with SGR reset codes");
}


// ---- the real claude (2.1.348), once directly in the fake outer terminal and once through master-agent attach -------------------
// Needs the claude binary and a PTY; run: cargo test -p master-agent --test colors -- --ignored --nocapture

const CWD: &str = "/private/tmp/ma-claude-cwd";
const CFG: &str = "/tmp/ma-claude-cfg";

fn claude_env() -> Vec<(&'static str, String)> {
    std::fs::create_dir_all(CWD).unwrap();
    std::fs::create_dir_all(CFG).unwrap();
    // the theme is auto: claude asks the terminal (OSC 11) which one to use
    std::fs::write(format!("{CFG}/.claude.json"), format!(r#"{{"theme":"auto","hasCompletedOnboarding":true,"numStartups":20,"projects":{{"{CWD}":{{"hasTrustDialogAccepted":true}}}}}}"#)).unwrap();
    // what iTerm2 sets, so the only difference between the two runs is master-agent
    vec![("CLAUDE_CONFIG_DIR", CFG.into()), ("TERM_PROGRAM", "iTerm.app".into()), ("TERM_PROGRAM_VERSION", "3.5.0".into()), ("LC_TERMINAL", "iTerm2".into()),
         ("DISABLE_AUTOUPDATER", "1".into()), ("DISABLE_TELEMETRY", "1".into())]
}

fn grid(o: &Outer, origin: (u16, u16), rows: u16, cols: u16) -> Vec<Vec<Cell>> {
    let t = o.term.lock().unwrap();
    let s = t.screen();
    (0..rows).map(|y| (0..cols).map(|x| cell(s.cell(origin.0 + y, origin.1 + x).unwrap())).collect()).collect()
}

/// (cells whose text differs, cells with the same text whose colours or attributes differ)
fn diff(a: &[Vec<Cell>], b: &[Vec<Cell>]) -> (Vec<String>, Vec<String>) {
    let (mut text, mut attr) = (vec![], vec![]);
    for (y, (ra, rb)) in a.iter().zip(b).enumerate() {
        for (x, (ca, cb)) in ra.iter().zip(rb).enumerate() {
            if ca.ch != cb.ch {
                text.push(format!("({y},{x}) {:?} vs {:?}", ca.ch, cb.ch));
            } else if ca != cb {
                attr.push(format!("({y},{x}) {:?}: direct {:?}/{:?}/{:?} vs master-agent {:?}/{:?}/{:?}", ca.ch, ca.fg, ca.bg, ca.flags, cb.fg, cb.bg, cb.flags));
            }
        }
    }
    (text, attr)
}

/// the pane's size and its top-left cell on the outer screen of a 200x50 master-agent window
fn calibrate(theme: Theme) -> (u16, u16, (u16, u16)) {
    let o = Outer::launch_mode("calib", 200, 50, &[], Some(theme), r#"sleep 1.5; stty size > $OUTDIR/size.txt; printf "\033[H\033[2JMARK"; sleep 600"#, true);
    let sz = o.file("size.txt");
    let mut it = sz.split_whitespace().map(|v| v.parse::<u16>().unwrap());
    let (rows, cols) = (it.next().unwrap(), it.next().unwrap());
    o.wait_for("MARK");
    let t = o.term.lock().unwrap();
    let s = t.screen();
    for y in 0..50u16 {
        for x in 0..196u16 {
            let m: String = (0..4).map(|k| s.cell(y, x + k).map_or(String::new(), |c| c.contents().to_string())).collect();
            if m == "MARK" {
                return (rows, cols, (y, x));
            }
        }
    }
    panic!("MARK not found");
}

fn detected(log: &str) -> String {
    let s = std::fs::read_to_string(log).unwrap_or_default();
    s.lines().filter_map(|l| l.split("systemTheme: OSC 11 response=").nth(1)).last().unwrap_or("no OSC 11 answer").to_string()
}

fn side_by_side(label: &str, theme: Theme, want_theme: &str) {
    let env = claude_env();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    // claude shows some notices only the first times it starts: use them up so both runs show the same screen
    for i in 0..2 {
        let o = Outer::launch_sh(&format!("{label}-warm{i}"), 120, 40, &env, Some(theme), &format!("cd {CWD} && exec claude"));
        o.settle(Duration::from_secs(5), Duration::from_secs(2));
    }
    let (rows, cols, origin) = calibrate(theme);
    eprintln!("[{label}] master pane {rows}x{cols} at {origin:?}");
    let mut grids = vec![];
    let mut themes = vec![];
    for mode in ["direct", "tui"] {
        let log = format!("/tmp/ma-claude-{label}.log"); // the same name in both runs: it is on the screen
        let _ = std::fs::remove_file(&log);
        let run = format!("cd {CWD} && exec claude --debug-file {log}");
        let (o, org) = if mode == "direct" {
            (Outer::launch_sh(&format!("{label}-{mode}"), cols, rows, &env, Some(theme), &run), (0, 0))
        } else {
            (Outer::launch_mode(&format!("{label}-{mode}"), 200, 50, &env, Some(theme), &run, true), origin)
        };
        let look = || format!("{:?}", grid(&o, org, rows, cols));
        o.settle_in(Duration::from_secs(6), Duration::from_secs(2), &look);
        let a = grid(&o, org, rows, cols);
        o.send(b"/theme");
        std::thread::sleep(Duration::from_millis(800));
        o.send(b"\r");
        o.settle_in(Duration::from_secs(2), Duration::from_secs(2), &look);
        let b = grid(&o, org, rows, cols);
        themes.push(detected(&log));
        grids.push((a, b));
    }
    eprintln!("[{label}] claude's theme detection: direct: {} | through master-agent: {}", themes[0], themes[1]);
    for (stage, (d, t)) in [("startup", (&grids[0].0, &grids[1].0)), ("theme picker", (&grids[0].1, &grids[1].1))] {
        let (text, attr) = diff(d, t);
        eprintln!("[{label}] {stage}: {} cells, text differs in {}, colours/attributes differ in {}", rows as usize * cols as usize, text.len(), attr.len());
        for l in attr.iter().chain(&text).take(12) {
            eprintln!("    {l}");
        }
        assert!(attr.is_empty(), "{label} {stage}: same text, different colours or attributes");
        assert!(text.len() <= 6, "{label} {stage}: text differs in {} cells", text.len());
    }
    assert!(themes[0].contains(&format!("detected={want_theme}")), "{label}: direct: {}", themes[0]);
    assert!(themes[1].contains(&format!("detected={want_theme}")), "{label}: through master-agent: {}", themes[1]);
}

#[test]
#[ignore]
fn real_claude_in_a_light_terminal_picks_the_light_theme_through_master_agent_too() {
    side_by_side("light", LIGHT, "light");
}
