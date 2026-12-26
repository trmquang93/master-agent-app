//! A master as the list of masters shows it: a large card with what it waits for, its latest answer and its workers, so several
//! are followed without opening one.
use super::home::count;
use super::*;
use crate::model::{Master, Pane};
use crate::{now_ms, Mac, Net};

/// Workers a card lists; with more, the last of these rows counts the rest.
const ROWS: usize = 7;
/// Questions a card spells out; the others stay among the workers.
const ASKS: usize = 2;
/// Narrower than this (a sidebar), a worker takes two lines.
const ONE_LINE_W: f32 = 300.0;

/// The card at (`x`, `y`); returns its height.
pub(super) fn draw(app: &Phone, p: &mut P, x: f32, y: f32, w: f32, mac: &Mac, m: &Master, selected: bool) -> f32 {
    let c = p.c;
    let h = inside(&mut P { ui: p.ui, c, draw: false }, x, y, w, mac, m, c.surface, None);
    if !p.draw {
        return h;
    }
    let off = mac.net != Net::Online;
    let asks = !off && m.panes.iter().any(|x| x.ask.is_some());
    let mut bg = c.surface;
    let mut line = if asks { mix(c.alert, c.line, 0.40) } else { c.line };
    if selected {
        (bg, line) = (mix(c.accent, c.surface, 0.18), mix(c.accent, c.line, 0.6));
    }
    p.boxed(x, y, w, h, 14.0, bg, line);
    // under the rows, which are tapped for themselves
    p.hit(x, y, w, h, &format!("{} on {}", m.name, mac.saved.name), Action::OpenMaster(mac.saved.id.clone(), m.id.clone()));
    let used = super::usage::line(app, p, mac, &m.id);
    let mark = p.ui.snapshot();
    inside(p, x, y, w, mac, m, bg, Some(used));
    p.ui.selectable_since(mark, &format!("master:{}/{}", mac.saved.id, m.id), Rect::new(x, y, w, h), "");
    h
}

/// What the card holds, drawn or only measured; returns its height.
fn inside(p: &mut P, x: f32, y: f32, w: f32, mac: &Mac, m: &Master, bg: u32, used: Option<(String, u32)>) -> f32 {
    let c = p.c;
    let off = mac.net != Net::Online;
    let now = now_ms();
    let key = |pane: u64| crate::Key::new(&mac.saved.id, &m.id, pane);
    let asking: Vec<&Pane> = m.panes.iter().filter(|x| x.alive() && x.ask.is_some()).collect();
    let (state, word, ink) = if off {
        ("off", "Offline, last known", c.faint)
    } else if !asking.is_empty() {
        ("ask", "Needs you", c.alert_t)
    } else if m.panes.iter().any(|x| x.busy()) {
        ("busy", "Working", c.busy_t)
    } else {
        ("idle", "Idle", c.idle_t)
    };
    let fg = if off { c.faint } else { c.fg };
    let dim = if off { c.faint } else { c.dim };
    let (lx, lw) = (x + 12.0, w - 24.0);

    // the name, its state and when anything last happened in it
    p.avatar(&m.name, lx, y + 12.0, 36.0, c.raised, bg, state);
    // a sidebar has no room for the usage beside the name: it goes below, with the folder
    let narrow = w < ONE_LINE_W;
    p.t(&m.name, x + 58.0, y + 11.0, w - if narrow { 126.0 } else { 194.0 }, 16.0, true, fg, L);
    if let Some((used, ink)) = used {
        let (ux, uy) = if narrow { (x + w - 82.0, y + 53.0) } else { (x + w - 134.0, y + 13.0) };
        p.t(&used, ux, uy, 70.0, 12.0, false, ink, R);
    }
    // the newest news of the window: its youngest pane
    let newest = m.panes.iter().map(|x| m.age(x, now)).min().unwrap_or(0);
    p.t(&age(newest), x + w - 64.0, y + 13.0, 52.0, 12.0, false, c.faint, R);
    p.t(word, x + 58.0, y + 32.0, w - 70.0, 12.5, true, ink, L);
    let mut at = x + 58.0 + measured(word, 12.5, true);
    let open = m.items.len();
    if open > 0 {
        let tag = format!(" · {}", count(open, "open item"));
        p.t(&tag, at, y + 32.0, x + w - 12.0 - at, 12.5, false, c.cyan, L);
        at += measured(&tag, 12.5, false);
    }
    let mut cy = y + 56.0;
    // the folder: after the state, and on its own line where the card is narrow
    if narrow {
        if !m.path.is_empty() {
            p.t(&fit_path(&m.path, lw - 76.0, 12.5), lx, cy - 3.0, lw - 76.0, 12.5, false, c.faint, L);
        }
        cy += 18.0;
    } else if !m.path.is_empty() {
        // the separator is drawn, so the folder is a text of its own
        let room = x + w - 12.0 - at - 14.0;
        p.dot(at + 5.5, y + 39.0, 3.0, c.faint);
        p.t(&fit_path(&m.path, room, 12.5), at + 14.0, y + 32.0, room, 12.5, false, c.faint, L);
    }

    // what waits for the person, the master's own question first
    let mut blocks = asking.clone();
    blocks.sort_by_key(|x| x.pane != m.master_pane);
    blocks.truncate(if off { 0 } else { ASKS });
    for pane in &blocks {
        let q = pane.ask.as_ref().map(question).unwrap_or_default();
        let who = if pane.pane == m.master_pane { "Master asks" } else { &pane.name };
        let lines = wrapped(&q, lw - 12.0, 13.5, false).len().min(2) as f32;
        let bh = 30.0 + lines * 18.9;
        p.boxed(x + 8.0, cy, w - 16.0, bh, 10.0, mix(c.alert, c.surface, 0.11), mix(c.alert, c.line, 0.30));
        p.t(who, x + 18.0, cy + 6.0, w - 100.0, 12.0, true, c.alert_t, L);
        p.t(&age(m.age(pane, now)), x + w - 70.0, cy + 6.0, 52.0, 12.0, false, c.faint, R);
        p.para(&q, x + 18.0, cy + 24.0, lw - 12.0, 13.5, false, c.fg, 2, L);
        p.hit(x + 8.0, cy, w - 16.0, bh, &format!("Answer {who}: {q}"), Action::OpenChat(key(pane.pane)));
        cy += bh + 6.0;
    }

    // the master: its latest answer, and what it does now
    let master = m.pane(m.master_pane);
    let line = master.filter(|x| x.ask.is_none()).map_or("", |x| x.line.as_str());
    let busy = master.is_some_and(|x| x.busy()) && !off;
    // an older Mac names no answer: between turns the line is the beginning of it
    let said = master.and_then(|x| x.said.as_deref()).filter(|s| !s.is_empty()).or((!busy && !line.is_empty()).then_some(line));
    let now_doing = (busy && !line.is_empty() && !said.is_some_and(|s| s.ends_with(line))).then_some(line);
    match said {
        Some(s) => cy += p.para(s, lx, cy, lw, 13.5, false, fg, 2, L),
        None if now_doing.is_none() => {
            p.t("No answer to show yet", lx, cy, lw, 13.0, false, c.faint, L);
            cy += 18.9;
        }
        None => {}
    }
    if let Some(s) = now_doing {
        p.dot(lx + 1.0, cy + 6.0, 7.0, c.busy);
        p.t(s, lx + 14.0, cy + 1.0, lw - 14.0, 12.5, false, dim, L);
        cy += 19.0;
    }

    cy += 6.0;
    p.fill(lx, cy, lw, 1.0, 0.0, c.line);
    cy += 4.0;

    let workers: Vec<&Pane> = m.workers().filter(|x| !blocks.iter().any(|b| b.pane == x.pane)).collect();
    let mut rows = workers.clone();
    // who waits, who works, who rests, who has ended
    rows.sort_by_key(|x| match () {
        _ if !x.alive() => 3,
        _ if x.ask.is_some() => 0,
        _ if x.busy() => 1,
        _ => 2,
    });
    let shown = if rows.len() > ROWS { ROWS - 1 } else { rows.len() };
    let two = narrow;
    let rh = if two { 40.0 } else { 27.0 };
    let name_w = rows.iter().take(shown).map(|x| measured(&x.name, 13.0, true)).fold(0.0, f32::max).ceil().min(w * 0.36);
    for pane in rows.iter().take(shown) {
        let asks = pane.alive() && pane.ask.is_some() && !off;
        let doing = match &pane.ask {
            Some(a) => question(a),
            None if !pane.line.is_empty() => pane.line.clone(),
            None if !pane.alive() => "Ended".to_string(),
            None => "Nothing reported".to_string(),
        };
        let since = age(m.age(pane, now));
        let when = match () {
            _ if !pane.alive() => "ended".to_string(),
            _ if asks => format!("asks {since}"),
            _ if pane.busy() || off => since,
            _ => format!("idle {since}"),
        };
        let what = if asks { c.alert_t } else if pane.busy() && !off { dim } else { c.faint };
        let dot = p.state_color(if off { "off" } else { pane_state(pane) });
        p.dot(x + 14.0, cy + if two { 8.0 } else { 9.5 }, 8.0, dot);
        if two {
            p.t(&pane.name, x + 28.0, cy + 3.0, w - 104.0, 13.0, true, fg, L);
            p.t(&when, x + w - 70.0, cy + 4.0, 58.0, 11.5, false, c.faint, R);
            p.t(&doing, x + 28.0, cy + 21.0, w - 40.0, 12.5, false, what, L);
        } else {
            let at = x + 28.0 + name_w + 10.0;
            p.t(&pane.name, x + 28.0, cy + 4.5, name_w, 13.0, true, fg, L);
            p.t(&doing, at, cy + 5.0, x + w - 72.0 - at, 12.5, false, what, L);
            p.t(&when, x + w - 68.0, cy + 6.0, 56.0, 11.5, false, c.faint, R);
        }
        p.hit(x + 4.0, cy, w - 8.0, rh, &format!("{}: {doing}", pane.name), Action::OpenChat(key(pane.pane)));
        cy += rh;
    }
    if rows.len() > shown {
        let rest = &rows[shown..];
        let busy = rest.iter().filter(|x| x.busy()).count();
        let also = if busy > 0 && !off { format!(" · {busy} working") } else { String::new() };
        p.t(&format!("+{} more{also}", rest.len()), x + 28.0, cy + 5.0, w - 40.0, 12.5, false, c.cyan, L);
        cy += 26.0;
    }
    if m.workers().next().is_none() {
        p.t("No workers", lx, cy + 4.0, lw, 12.5, false, c.faint, L);
        cy += 24.0;
    }
    cy + 6.0 - y
}
