//! The first screen with no paired Mac: how to set up the Mac side. The phone app does nothing without it.
use super::*;
use crate::native::worded;

/// The install command of the README ("Install", prebuilt binary). The script it runs (install.sh) finds the latest release:
/// an app installed long ago must not name one.
pub const INSTALL: &str = "curl -fsSL https://master-agent-app.web.app | sh";
pub const GUIDE_URL: &str = "https://github.com/trmquang93/master-agent-app#install";
const START: &str = "cd your-project
master-agent";

/// What the share sheet carries to the Mac: the whole setup, so it reads without the phone beside it.
pub fn share_text() -> String {
    format!("Set up your Mac for Master Agent Remote. It needs Claude Code (claude), logged in.

1. Paste into Terminal:

{INSTALL}

2. Start it in your project:

{START}

3. Press Ctrl-] then m, then s, and scan the code with the app.

Guide: {GUIDE_URL}")
}

/// The height of the two buttons that stay under the steps.
const FOOT: f32 = 68.0;
const CODE: f32 = 11.5;
const LINE: f32 = 16.0;

pub fn draw(p: &mut P, r: Rect, bottom: f32) {
    let c = p.c;
    let area = Rect::new(r.x, r.y + 62.0, r.w, r.h - 62.0 - bottom - FOOT);
    let (x, w) = (r.x + 16.0, r.w - 32.0);
    let content = steps(&mut P { ui: p.ui, c, draw: false }, x, 0.0, w);
    p.ui.scroll_area("setup", area, content, |ui, rect| {
        steps(&mut P { ui, c, draw: true }, x, rect.y, w);
    });
    let by = r.bottom() - bottom - FOOT + 8.0;
    p.fill(r.x, by - 9.0, r.w, 1.0, 0.0, c.line);
    let half = (w - 10.0) / 2.0;
    p.button("Try the demo", x, by, half, 52.0, false, Action::Sample);
    p.button("Pair a Mac", x + half + 10.0, by, half, 52.0, true, Action::Pair);
}

/// Everything that scrolls; returns its height.
fn steps(p: &mut P, x: f32, top: f32, w: f32) -> f32 {
    let c = p.c;
    let mut y = top + 8.0;
    p.t("Set up your Mac first", x + 2.0, y, w - 4.0, 20.0, true, c.fg, L);
    y += 32.0;
    y += p.para(&worded("This app controls master-agent on your Mac, which needs Claude Code logged in."), x + 2.0, y, w - 4.0, 14.0, false, c.dim, 5, L) + 14.0;

    y = step(p, x, y, w, "1", "Install it on your Mac", |p, x, mut y, w| {
        y += text(p, x, y, w, "Paste this into Terminal on the Mac:") + 8.0;
        y += code(p, x, y, w, INSTALL) + 10.0;
        let half = (w - 8.0) / 2.0;
        p.button("Copy command", x, y, half, 44.0, false, Action::CopyInstall);
        p.button("Share to Mac", x + half + 8.0, y, half, 44.0, false, Action::ShareInstall);
        y + 44.0
    });
    y = step(p, x, y, w, "2", "Start it in a project", |p, x, mut y, w| {
        y + code(p, x, y, w, START)
    });
    y = step(p, x, y, w, "3", "Show the pairing code", |p, x, mut y, w| {
        y + text(p, x, y, w, "Press Ctrl-] then m, then s. A QR code appears.")
    });
    y = step(p, x, y, w, "4", "Scan it", |p, x, y, w| {
        y + text(p, x, y, w, &worded("Tap Pair a Mac, on the same Wi-Fi or Tailscale as the Mac."))
    });

    p.ic("lock", x + 8.0, y + 4.0, 18.0, c.faint);
    y += p.para(&worded("Sealed from your phone to your Mac. No account."), x + 34.0, y + 3.0, w - 38.0, 13.0, false, c.dim, 3, L) + 18.0;
    y - top
}

/// A numbered card; `body` draws from a top and returns its bottom. Returns where the next one starts.
fn step(p: &mut P, x: f32, y: f32, w: f32, n: &str, title: &str, body: impl Fn(&mut P, f32, f32, f32) -> f32) -> f32 {
    let c = p.c;
    let (bx, bw, from) = (x + 14.0, w - 28.0, y + 46.0);
    // measured first: the card is drawn under what it holds
    let end = body(&mut P { ui: p.ui, c, draw: false }, bx, from, bw) + 14.0;
    p.boxed(x, y, w, end - y, 14.0, c.surface, c.line);
    p.dot(bx, y + 13.0, 22.0, c.raised);
    p.t(n, bx, y + 16.0, 22.0, 12.0, true, c.fg, C);
    p.t(title, bx + 32.0, y + 14.0, bw - 32.0, 15.0, true, c.fg, L);
    body(p, bx, from, bw);
    end + 10.0
}

fn text(p: &mut P, x: f32, y: f32, w: f32, s: &str) -> f32 {
    let dim = p.c.dim;
    p.para(s, x, y, w, 13.0, false, dim, 6, L)
}

/// Shell lines in a box; a line that wraps goes on indented, so it does not read as a command of its own.
fn code(p: &mut P, x: f32, y: f32, w: f32, s: &str) -> f32 {
    let c = p.c;
    let mut lines: Vec<(f32, String)> = vec![];
    for line in s.lines() {
        for (i, l) in wrap_code(line, w - 34.0, CODE, false).into_iter().enumerate() {
            lines.push((if i == 0 { 0.0 } else { 14.0 }, l));
        }
    }
    let h = lines.len() as f32 * LINE + 16.0;
    p.fill(x, y, w, h, 10.0, c.raised);
    for (i, (indent, l)) in lines.iter().enumerate() {
        p.mono(l, x + 10.0 + indent, y + 8.0 + i as f32 * LINE, CODE, false, c.fg);
    }
    h
}
