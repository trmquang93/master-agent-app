//! Pop-ups: every box the window draws over the panes (help, update, quit, restart) has its own look and hides what is under it.
//! master-agent runs in a PTY whose output feeds a vt100 "outer terminal"; the master pane prints busy, many-coloured text, the test
//! opens each pop-up and reads the outer cells: inside the box all of them are reverse video on the terminal's own colours (no colour,
//! underline, dim or italic inherited from the pane, no pane text), and outside it nothing differs from the screen without the box.
//!
//! MA_POPUP_EVIDENCE=<dir>: every test also writes the outer cells (closed and open) as <dir>/<name>-{closed,open}.json (see
//! .local/qa-evidence/popup-background/render.py); MA_TEST_BIN=<path> runs another build of the binary (the "before" pictures).
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use serde_json::json;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PREFIX: &[u8] = b"\x1d";
const FILLER: [&str; 2] = ["§", "¶"];

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap()
}

struct Outer {
    master: Box<dyn MasterPty + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    term: Arc<Mutex<vt100::Parser>>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    dir: PathBuf,
}

/// Busy pane content: every row has runs in other colours and attributes, so a pane style that leaks into a box shows.
fn busy_text(cols: usize, rows: usize) -> Vec<u8> {
    let sgr = ["0", "31;44", "1;4;38;5;200", "2;48;2;10;200;30", "7;3", "9;97;101", "38;5;33;48;5;236", "4;32", "1;33;45", "100;30"];
    let mut m = String::new();
    for y in 0..rows {
        for x in 0..cols / 3 {
            m.push_str(&format!("\x1b[0;{}m{}{}{}", sgr[(x + y) % sgr.len()], FILLER[0], FILLER[1], FILLER[(x + y) % 2]));
        }
        m.push_str("\x1b[0m\r\n");
    }
    m.into_bytes()
}

impl Outer {
    fn launch(name: &str, cols: u16, rows: u16) -> Outer {
        let dir = PathBuf::from(format!("/tmp/ma-popups-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fill = dir.join("busy.txt");
        std::fs::write(&fill, busy_text(cols as usize, rows as usize + 10)).unwrap();
        let bin = std::env::var("MA_TEST_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_master-agent").to_string());
        let pty = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args(["-c", &format!("exec {bin} --state-file {d}/state.json -- /bin/sh -c 'cat {f}; sleep 600' 2>{d}/stderr.txt", d = dir.display(), f = fill.display())]);
        cmd.cwd(&dir);
        cmd.env_clear();
        for (k, v) in [("PATH", std::env::var("PATH").unwrap()), ("HOME", std::env::var("HOME").unwrap()), ("TERM", "xterm-256color".into()), ("COLORTERM", "truecolor".into()),
                       ("LANG", "en_US.UTF-8".into()), ("MASTER_AGENT_NO_PROBE", "1".into()), ("MASTER_AGENT_NO_UPDATE", "1".into()), ("MASTER_AGENT_NO_NOTIFY", "1".into()), ("MASTER_AGENT_NO_ONBOARD", "1".into()), ("MASTER_AGENT_DIR", dir.join("ma").display().to_string()),
                       ("MASTER_AGENT_CONFIG", dir.join("commands.toml").display().to_string())] {
            cmd.env(k, v);
        }
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let writer = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
        let w2 = writer.clone();
        let term = Arc::new(Mutex::new(vt100::Parser::new(nz(rows), nz(cols), 0)));
        let t2 = term.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                t2.lock().unwrap().process(&buf[..n]);
                // DA1, the one question a terminal is always asked
                if buf[..n].windows(3).any(|w| w == b"\x1b[c") {
                    let _ = w2.lock().unwrap().write_all(b"\x1b[?62;22c");
                }
            }
        });
        Outer { master: pty.master, writer, term, child, dir }
    }

    fn text(&self) -> String {
        let t = self.term.lock().unwrap();
        let rows: Vec<String> = t.screen().rows(0, t.screen().size().1.get()).map(|r| r.replace('\u{a0}', " ").trim_end().to_string()).collect();
        rows.join("\n").trim_end().to_string()
    }

    fn wait(&self, what: &str, pred: impl Fn(&str) -> bool) -> String {
        // a deadline a loaded machine cannot reach: the wait ends as soon as the screen shows it
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let t = self.text();
            if pred(&t) {
                // the frame is drawn in one write; a short pause lets the rest of it land
                std::thread::sleep(Duration::from_millis(300));
                return self.text();
            }
            assert!(Instant::now() < end, "timeout waiting for {what}; outer screen:\n{t}\nstderr: {}", std::fs::read_to_string(self.dir.join("stderr.txt")).unwrap_or_default());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn send(&self, bytes: &[u8]) {
        let mut w = self.writer.lock().unwrap();
        w.write_all(bytes).unwrap();
        w.flush().unwrap();
    }

    fn prefix(&self, key: &[u8]) {
        self.send(PREFIX);
        self.wait("the prefix hint", |t| t.contains("PREFIX:"));
        self.send(key);
    }

    fn grid(&self) -> Grid {
        let t = self.term.lock().unwrap();
        let s = t.screen();
        let (rows, cols) = (s.size().0.get(), s.size().1.get());
        Grid((0..rows).map(|y| (0..cols).map(|x| s.cell(y, x).map_or_else(Cell::default, cell)).collect()).collect())
    }

    /// The cells once the panes have stopped changing for 600 ms (the header and the status bar have clocks of their own and are left
    /// out): a pane that is still being drawn when the grid is read is not the screen the test compares against.
    fn settled_grid(&self) -> Grid {
        let body = |g: &Grid| g.0[1..g.0.len() - 1].to_vec();
        let end = Instant::now() + Duration::from_secs(60);
        let mut last = (self.grid(), Instant::now());
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let g = self.grid();
            if body(&g) != body(&last.0) {
                last = (g, Instant::now());
            } else if last.1.elapsed() >= Duration::from_millis(600) {
                return g;
            }
            assert!(Instant::now() < end, "the panes never stopped changing:\n{}", self.text());
        }
    }
}

impl Drop for Outer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = &self.master;
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Cell {
    ch: String,
    fg: vt100::Color,
    bg: vt100::Color,
    /// bold, dim, italic, underline, inverse
    flags: [bool; 5],
}

impl Default for Cell {
    fn default() -> Cell {
        Cell { ch: " ".into(), fg: vt100::Color::Default, bg: vt100::Color::Default, flags: [false; 5] }
    }
}

fn cell(c: &vt100::Cell) -> Cell {
    Cell { ch: if c.contents().is_empty() { " ".into() } else { c.contents().to_string() }, fg: c.fgcolor(), bg: c.bgcolor(), flags: [c.bold(), c.dim(), c.italic(), c.underline(), c.inverse()] }
}

struct Grid(Vec<Vec<Cell>>);

fn colour(c: vt100::Color) -> serde_json::Value {
    match c {
        vt100::Color::Default => json!("d"),
        vt100::Color::Idx(i) => json!(i),
        vt100::Color::Rgb(r, g, b) => json!([r, g, b]),
    }
}

impl Grid {
    /// the box: its top-left ╭ and bottom-right ╯ corners (the only box-drawing corners on this screen)
    fn popup_rect(&self) -> Option<(usize, usize, usize, usize)> {
        let (mut x0, mut y0) = (None, None);
        for (y, row) in self.0.iter().enumerate() {
            for (x, c) in row.iter().enumerate() {
                if c.ch == "╭" && x0.is_none() {
                    (x0, y0) = (Some(x), Some(y));
                }
            }
        }
        let (x0, y0) = (x0?, y0?);
        let x1 = (x0..self.0[y0].len()).find(|x| self.0[y0][*x].ch == "╮")?;
        let y1 = (y0..self.0.len()).find(|y| self.0[*y][x0].ch == "╰")?;
        Some((x0, y0, x1, y1))
    }

    fn dump(&self, path: &str) {
        let rows: Vec<Vec<serde_json::Value>> = self.0.iter().map(|r| r.iter().map(|c| json!([c.ch, colour(c.fg), colour(c.bg), c.flags.iter().map(|f| *f as u8).collect::<Vec<_>>()])).collect()).collect();
        std::fs::write(path, json!({"rows": rows}).to_string()).unwrap();
    }
}

fn evidence(name: &str, closed: &Grid, open: &Grid) {
    if let Ok(dir) = std::env::var("MA_POPUP_EVIDENCE") {
        std::fs::create_dir_all(&dir).unwrap();
        closed.dump(&format!("{dir}/{name}-closed.json"));
        open.dump(&format!("{dir}/{name}-open.json"));
    }
}

/// Open a pop-up over the busy panes with the prefix + key, check it, close it, check the screen is back.
fn check_popup(name: &str, key: &[u8], title: &str, close: &[u8], cols: u16, rows: u16) {
    let o = Outer::launch(name, cols, rows);
    o.wait("the busy master pane", |t| t.contains(FILLER[0]) && t.lines().any(|l| l.contains("prefix: ")));
    let closed = o.settled_grid();
    o.prefix(key);
    // (the menu of the status bar has the titles' words too: the box is there when its corners are)
    o.wait(&format!("the {title:?} box"), |t| t.contains('╭') && t.contains(title));
    let open = o.grid();
    evidence(name, &closed, &open);
    let (x0, y0, x1, y1) = open.popup_rect().unwrap_or_else(|| panic!("no box drawn:\n{}", o.text()));
    // the first row of the status bar: the box and the comparison stay above it
    let last = closed.0.iter().rposition(|r| r.iter().map(|c| c.ch.as_str()).collect::<String>().contains("prefix:")).expect("the status bar");
    assert!(last < rows as usize);
    assert!(y0 >= 1 && y1 < last && x1 > x0 && y1 > y0 + 1, "the box lies over the panes, not over the header or the status bar: ({x0},{y0})-({x1},{y1})");
    let mut inside_text = String::new();
    for y in y0..=y1 {
        for x in x0..=x1 {
            let c = &open.0[y][x];
            assert!(!FILLER.contains(&c.ch.as_str()), "({x},{y}) the pane shows through the box: {c:?}");
            assert_eq!((c.fg, c.bg), (vt100::Color::Default, vt100::Color::Default), "({x},{y}) the box takes the terminal's own colours, none of the pane's: {c:?}");
            let [bold, dim, italic, underline, inverse] = c.flags;
            assert!(inverse && !dim && !italic && !underline, "({x},{y}) reverse video and nothing inherited from the pane: {c:?}");
            assert!(!bold || y == y0 || y == y1 || c.ch != " ", "({x},{y}) only the title is bold: {c:?}");
            if y > y0 && y < y1 && x > x0 && x < x1 {
                inside_text.push_str(&c.ch);
            }
        }
        inside_text.push('\n');
    }
    assert!(open.0[y0].iter().skip(x0).take(x1 - x0 + 1).any(|c| c.ch == title.chars().next().unwrap().to_string() && c.flags[0]), "the title is bold in the top edge");
    // outside the box: the same cells as without it (the header and the status bar have clocks and chips of their own)
    for y in 1..last {
        for x in 0..cols as usize {
            if (y0..=y1).contains(&y) && (x0..=x1).contains(&x) {
                continue;
            }
            assert_eq!(open.0[y][x], closed.0[y][x], "({x},{y}) outside the box the screen changed");
        }
    }
    assert!(o.text().contains("prefix:"), "the status bar stays under the box");
    o.send(close);
    o.wait("the box closed", |t| !t.contains('╭'));
    let after = o.settled_grid();
    for y in 1..last {
        assert_eq!(after.0[y], closed.0[y], "row {y} is back to what it was before the box");
    }
}

#[test]
fn the_help_box_has_its_own_background_over_busy_panes() {
    check_popup("help", b"?", "master-agent keys", b"x", 100, 31);
}

#[test]
fn the_quit_box_has_its_own_background_over_busy_panes() {
    check_popup("quit", b"q", "quit?", b"n", 100, 30);
}

#[test]
fn the_restart_box_has_its_own_background_over_busy_panes() {
    check_popup("restart", b"R", "restart?", b"n", 100, 30);
}

#[test]
fn the_update_box_has_its_own_background_over_busy_panes() {
    check_popup("update", b"u", "update", b"\x1b", 100, 30);
}
