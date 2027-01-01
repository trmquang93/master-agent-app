//! One master's workers by what they need: the Workers screen, the sidebar of a wide window, and the strip under the master's chat.
use super::*;
use crate::model::{Master, Pane};
use crate::{now_ms, Action, Key, Mac, Net, Screen};

pub fn draw(app: &Phone, p: &mut P, mac: &str, master: &str) {
    let v = p.ui.viewport;
    let r = Rect::new(0.0, p.ui.insets.top, v.w, v.h - p.ui.insets.top);
    panel(app, p, r, mac, master);
}

/// The link as the header's pill says it: word, state colour name, round trip.
pub(crate) fn conn_of(mac: &Mac) -> (&'static str, &'static str, String) {
    let ms = mac.rtt.map(|m| format!("{m} ms")).unwrap_or_default();
    match mac.net {
        Net::Online => ("Live", "live", ms),
        Net::Connecting => ("Connecting", "warn", String::new()),
        Net::Unpaired => ("Not paired", "bad", String::new()),
        Net::Offline => ("Offline", "bad", String::new()),
    }
}

/// The phone's Workers screen: the lanes of a window and its Done section, with no way to write to it.
pub fn panel(app: &Phone, p: &mut P, r: Rect, mac_id: &str, master_id: &str) {
    let c = p.c;
    let Some(mac) = app.mac(mac_id) else { return gone(p, r) };
    let Some(master) = mac.master(master_id) else { return gone(p, r) };
    let (word, state, ms) = conn_of(mac);
    let rtt = if r.w < 360.0 { "" } else { ms.as_str() };
    let pill_w = measure(word, 12.0, true) + if rtt.is_empty() { 0.0 } else { measure(rtt, 12.0, false) + 5.0 } + 34.0;
    let sub = format!("{} · {}", master.name, mac.saved.name);
    let right = pill_w + 8.0 + super::usage::RING_W;
    let top = nav(p, r, "Workers", &sub, c.dim, true, right);
    p.conn(word, rtt, state, r.right() - 14.0, r.y + 13.0);
    let ring_x = r.right() - 14.0 - pill_w - super::usage::RING_W;
    let session = Key::new(mac_id, master_id, master.master_pane);
    if app.locked() {
        return super::chat::locked(p, r, &session, app.android);
    }
    super::usage::ring(app, p, ring_x, r.y, mac, master_id);
    let area = Rect::new(r.x, r.y + top, r.w, r.h - top);
    list(p, area, mac, master, mac_id, None, None, p.ui.insets.bottom);
}

/// The Workers sidebar of a wide window, beside the chat: the same list with its own header and a button to put it away.
pub fn column(app: &Phone, p: &mut P, mac_id: &str, master_id: &str) {
    let v = p.ui.viewport;
    let c = p.c;
    let r = Rect::new(0.0, p.ui.insets.top, v.w, v.h - p.ui.insets.top);
    p.fill(0.0, 0.0, v.w, v.h, 0.0, c.bg);
    let Some(mac) = app.mac(mac_id) else { return gone_column(p, r) };
    let Some(master) = mac.master(master_id) else { return gone_column(p, r) };
    let x = r.x + 16.0;
    p.t("Workers", x, r.y + 5.0, r.w - 16.0 - 60.0, 17.0, true, c.fg, L);
    p.t(&format!("{} · {}", master.name, mac.saved.name), x, r.y + 27.0, r.w - 16.0 - 60.0, 13.0, false, c.dim, L);
    let bx = r.right() - 46.0;
    let by = r.y + 8.0;
    p.fill(bx, by, 36.0, 36.0, 10.0, c.raised);
    p.ic("x", bx + 9.0, by + 9.0, 18.0, c.fg);
    p.hit(bx - 4.0, by - 4.0, 44.0, 44.0, "Hide workers", Action::Workers(mac_id.into(), master_id.into()));
    p.fill(r.x, r.y + 52.0, r.w, 1.0, 0.0, c.line);
    let sel = app.open_chat().filter(|k| k.mac == mac_id && k.master == master_id).map(|k| k.pane);
    let done_sel = match app.nav.top() {
        Screen::Done(m, w, n) if m == mac_id && w == master_id => Some(n.as_str()),
        _ => None,
    };
    let area = Rect::new(r.x, r.y + 53.0, r.w, r.h - 53.0);
    list(p, area, mac, master, mac_id, sel, done_sel, p.ui.insets.bottom);
}

fn gone(p: &mut P, r: Rect) {
    let c = p.c;
    nav(p, r, "Gone", "This window is closed", c.dim, true, 0.0);
    p.para("The master-agent window you were reading is closed on the Mac.", r.x + 24.0, r.y + 90.0, r.w - 48.0, 15.0, false, c.dim, 4, C);
}

fn gone_column(p: &mut P, r: Rect) {
    let c = p.c;
    p.t("Gone", r.x + 16.0, r.y + 5.0, r.w - 32.0, 17.0, true, c.fg, L);
    p.t("This window is closed", r.x + 16.0, r.y + 27.0, r.w - 32.0, 13.0, false, c.dim, L);
    p.fill(r.x, r.y + 52.0, r.w, 1.0, 0.0, c.line);
    p.para("The master-agent window you were reading is closed on the Mac.", r.x + 16.0, r.y + 76.0, r.w - 32.0, 14.0, false, c.dim, 4, L);
}

/// The workers still there, by what they need, in the order they are listed (and that ⌃1-9 count).
pub(crate) fn lanes(master: &Master) -> [(&'static str, Vec<&Pane>); 3] {
    let needs = master.workers().filter(|x| x.alive() && x.ask.is_some()).collect();
    let working = master.workers().filter(|x| x.busy()).collect();
    let idle = master.workers().filter(|x| x.alive() && x.ask.is_none() && !x.busy()).collect();
    [("Needs you", needs), ("Working", working), ("Idle", idle)]
}

/// The lanes of a window, scrolled; `selected` marks the pane whose chat is beside it, `done_sel` the Done row whose summary is.
fn list(p: &mut P, area: Rect, mac: &Mac, master: &Master, mac_id: &str, selected: Option<u64>, done_sel: Option<&str>, pad_bottom: f32) {
    let c = p.c;
    let off = mac.net != Net::Online;
    let (x, w) = (area.x + 16.0, area.w - 32.0);
    let body = |p: &mut P, mut y: f32| -> f32 {
        let start = y;
        y += 12.0;
        if off {
            y += offline(p, x, y, w, mac) + 16.0;
        }
        if mac.upgrade.is_some() {
            let who = if mac.upgrade.as_deref() == Some("mac") { "master-agent on this Mac" } else { "This app" };
            y += p.para(&format!("{who} is too old: you can read, not answer."), x + 4.0, y, w - 8.0, 13.0, false, c.busy_t, 3, L) + 10.0;
        }
        let ended: Vec<&Pane> = master.workers().filter(|x| !x.alive()).collect();
        for (lane, rows) in lanes(master) {
            if rows.is_empty() {
                continue;
            }
            p.lane(lane, &rows.len().to_string(), x, y, w, lane == "Needs you" && !off);
            y += 22.0;
            for pane in rows {
                y += card(p, x, y, w, mac, master, pane, selected) + 8.0;
            }
            y += 8.0;
        }
        if master.panes.len() == 1 && master.done.is_empty() {
            y += p.para("No workers yet. Ask the master to start one.", x + 4.0, y, w - 8.0, 14.0, false, c.dim, 3, L);
        }
        let done = ended.len() + master.done.len();
        if done > 0 {
            p.lane("Done", &done.to_string(), x, y, w, false);
            y += 22.0;
            for pane in ended {
                y += card(p, x, y, w, mac, master, pane, selected) + 8.0;
            }
            for d in &master.done {
                let (bg, line) = if done_sel == Some(d.name.as_str()) { (mix(c.accent, c.surface, 0.18), mix(c.accent, c.line, 0.6)) } else { (c.surface, c.line) };
                p.boxed(x, y, w, 64.0, 14.0, bg, line);
                p.avatar(&d.name, x + 13.0, y + 12.0, 40.0, c.raised, bg, "done");
                let m = p.ui.snapshot();
                p.t(&d.name, x + 66.0, y + 11.0, w - 130.0, 15.0, true, c.dim, L);
                p.t(&d.summary, x + 66.0, y + 34.0, w - 100.0, 13.0, false, c.faint, L);
                if d.ended_ms > 0 {
                    p.t(&age(now_ms().saturating_sub(d.ended_ms)), x + w - 66.0, y + 12.5, 52.0, 12.0, false, c.faint, R);
                }
                p.ic("right", x + w - 27.0, y + 34.0, 15.0, c.faint);
                p.hit(x, y, w, 64.0, &format!("{}: {}", d.name, d.summary.lines().next().unwrap_or("")), Action::OpenDone(mac.saved.id.clone(), master.id.clone(), d.name.clone()));
                p.ui.selectable_since(m, &format!("done:{}", d.name), Rect::new(x, y, w, 64.0), "");
                y += 72.0;
            }
        }
        y - start + 16.0
    };
    let content = body(&mut P { ui: p.ui, c, draw: false }, 0.0);
    let id = format!("workers:{mac_id}/{}", master.id);
    p.ui.scroll_area_padded(&id, area, 0.0, pad_bottom, content, |ui, rect| {
        body(&mut P { ui, c, draw: true }, rect.y);
    });
}

/// The strip under the master's chat header: how the workers are, and the way into the Workers screen.
/// Returns its height. Four states: workers waiting, workers at work, offline, no workers yet.
pub fn strip(app: &Phone, p: &mut P, mac_id: &str, master_id: &str, x: f32, y: f32, w: f32) -> f32 {
    let c = p.c;
    let (Some(mac), Some(master)) = (app.mac(mac_id), app.mac(mac_id).and_then(|m| m.master(master_id))) else { return 0.0 };
    let off = mac.net != Net::Online;
    let now = now_ms();
    let open = Action::Workers(mac_id.to_string(), master_id.to_string());
    let waiting: Vec<&Pane> = if off { Vec::new() } else { master.workers().filter(|p| p.alive() && p.ask.is_some()).collect() };
    if !waiting.is_empty() {
        let longest = waiting.iter().copied().max_by_key(|p| master.age(p, now)).unwrap_or(waiting[0]);
        let n = waiting.len();
        let title = if n == 1 { "1 worker needs you".to_string() } else { format!("{n} workers need you") };
        let q = longest.ask.as_ref().map(question).unwrap_or_default();
        let h = 54.0;
        p.boxed(x, y, w, h, 14.0, mix(c.alert, c.surface, 0.09), mix(c.alert, c.line, 0.40));
        p.dot(x + 14.0, y + 15.0, 9.0, c.alert);
        let m = p.ui.snapshot();
        p.t(&title, x + 33.0, y + 9.0, w - 100.0, 15.0, true, c.fg, L);
        p.t(&age(master.age(longest, now)), x + w - 66.0, y + 11.0, 34.0, 12.0, false, c.faint, R);
        p.t(&q, x + 33.0, y + 31.0, w - 76.0, 13.0, false, c.dim, L);
        p.ic("right", x + w - 30.0, y + 19.0, 16.0, c.faint);
        p.hit(x, y, w, h, &format!("Workers: {title}: {q}"), open);
        p.ui.selectable_since(m, "workers-strip", Rect::new(x, y, w, h), "");
        return h;
    }
    let h = 46.0;
    p.boxed(x, y, w, h, 14.0, c.surface, c.line);
    p.fill(x + 10.0, y + 8.0, 30.0, 30.0, 9.0, c.raised);
    p.ic("items", x + 16.5, y + 14.5, 17.0, if off { c.faint } else { c.fg });
    p.t("Workers", x + 48.0, y + 13.0, 120.0, 15.0, true, if off { c.dim } else { c.fg }, L);
    p.ic("right", x + w - 30.0, y + 15.0, 16.0, c.faint);
    let rx = x + w - 38.0;
    let alive: Vec<&Pane> = master.workers().filter(|p| p.alive()).collect();
    let label;
    if off {
        let line = if master.workers().next().is_none() {
            "No workers yet".to_string()
        } else {
            let sum = summary(master);
            let rest = sum.split_once(" · ").map_or(sum.clone(), |(_, r)| r.to_string());
            format!("Last known: {rest}")
        };
        p.t(&line, rx - 220.0, y + 14.0, 220.0, 13.0, false, c.faint, R);
        label = format!("Workers: {line}");
    } else if master.workers().next().is_none() {
        p.t("No workers yet", rx - 110.0, y + 14.0, 110.0, 13.0, false, c.faint, R);
        label = "Workers: No workers yet".to_string();
    } else {
        let busy = alive.iter().filter(|p| p.busy()).count();
        let idle = alive.iter().filter(|p| p.ask.is_none() && !p.busy()).count();
        let chips: Vec<(u32, String)> = [(c.busy, busy, "working"), (c.idle, idle, "idle")]
            .into_iter()
            .filter(|(_, n, _)| *n > 0)
            .map(|(dot, n, word)| (dot, format!("{n} {word}")))
            .collect();
        let mut at = rx;
        for (i, (col, s)) in chips.iter().enumerate().rev() {
            let tw = measure(s, 13.0, false);
            p.t(s, at - tw, y + 14.0, tw + 1.0, 13.0, false, c.dim, R);
            at -= tw + 5.0;
            p.dot(at - 7.0, y + 18.5, 7.0, *col);
            at -= 7.0 + if i > 0 { 12.0 } else { 0.0 };
        }
        let said = chips.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join(" · ");
        label = if said.is_empty() { "Workers".to_string() } else { format!("Workers: {said}") };
    }
    p.hit(x, y, w, h, &label, open);
    h
}

/// The Mac does not answer: what is shown is old.
pub fn offline(p: &mut P, x: f32, y: f32, w: f32, mac: &Mac) -> f32 {
    let c = p.c;
    let unpaired = mac.net == Net::Unpaired;
    let refused = !unpaired && mac.refused;
    let title = if unpaired {
        crate::native::worded(&format!("{} forgot this phone", mac.saved.name))
    } else if refused {
        crate::native::worded(&format!("{} did not accept this phone", mac.saved.name))
    } else {
        format!("{} is not answering", mac.saved.name)
    };
    let seen = age(now_ms().saturating_sub(mac.saved.seen));
    let text = if unpaired {
        "It was revoked or not used for a week. Pair again to go on.".to_string()
    } else if refused {
        "Removed there? Pair again. Another computer at its address says the same, so the pairing is kept and tried again.".to_string()
    } else {
        let when = if seen == "now" { "just now".to_string() } else { format!("{seen} ago") };
        crate::native::worded(&format!("Showing what it said {when}. It may be asleep, or this phone is on another network."))
    };
    let lines = wrap(&text, w - 62.0, 13.0, false).len().min(4) as f32;
    let h = 36.0 + lines * 18.2 + 46.0;
    p.boxed(x, y, w, h, 14.0, mix(c.busy, c.surface, 0.08), mix(c.busy, c.line, 0.4));
    p.ic("nowifi", x + 14.0, y + 14.0, 22.0, c.busy_t);
    let m = p.ui.snapshot();
    p.t(&title, x + 46.0, y + 13.0, w - 60.0, 15.0, true, c.fg, L);
    p.para(&text, x + 46.0, y + 36.0, w - 62.0, 13.0, false, c.dim, 4, L);
    p.ui.selectable_since(m, &format!("offline:{}", mac.saved.id), Rect::new(x, y, w, h - 46.0), &text);
    let by = y + h - 42.0;
    if !unpaired {
        let wait = match mac.net {
            Net::Connecting => "Trying now".to_string(),
            _ if mac.retry_in == 0 => "Trying now".to_string(),
            _ => format!("Trying again in {} s", mac.retry_in),
        };
        p.t(&wait, x + 46.0, by + 9.0, w - 160.0, 13.0, false, c.busy_t, L);
    }
    p.fill(x + w - 98.0, by, 84.0, 34.0, 10.0, c.raised);
    let pair = unpaired || refused;
    let label = if pair { "Pair again" } else { "Try now" };
    p.t(label, x + w - 98.0, by + 8.0, 84.0, 13.0, true, c.fg, C);
    p.hit(x + w - 98.0, by - 4.0, 84.0, 42.0, label, if pair { Action::Pair } else { Action::Retry(mac.saved.id.clone()) });
    h
}

#[allow(clippy::too_many_arguments)]
fn card(p: &mut P, x: f32, y: f32, w: f32, mac: &Mac, master: &Master, pane: &Pane, selected: Option<u64>) -> f32 {
    let c = p.c;
    let off = mac.net != Net::Online;
    let needs = pane.ask.is_some() && !off;
    let mut bg = if needs { mix(c.alert, c.surface, 0.09) } else { c.surface };
    let mut line = if needs { mix(c.alert, c.line, 0.40) } else { c.line };
    if selected == Some(pane.pane) {
        bg = mix(c.accent, c.surface, 0.18);
        line = mix(c.accent, c.line, 0.6);
    }
    let open = master.items.iter().filter(|i| i.worker.as_str() == Some(pane.name.as_str())).count();
    let h = 64.0 + if open > 0 { 26.0 } else { 0.0 };
    p.boxed(x, y, w, h, 14.0, bg, line);
    p.avatar(&pane.name, x + 13.0, y + 12.0, 40.0, c.raised, bg, if off { "off" } else { pane_state(pane) });
    let m = p.ui.snapshot();
    let (fg, dim) = if off { (c.dim, c.faint) } else { (c.fg, if needs { c.fg } else { c.dim }) };
    p.t(&pane.name, x + 66.0, y + 11.0, w - 130.0, 15.0, true, fg, L);
    p.t(&age(master.age(pane, now_ms())), x + w - 66.0, y + 12.5, 52.0, 12.0, false, c.faint, R);
    let line_text = match &pane.ask {
        Some(a) => question(a),
        None if !pane.alive() => "Ended".to_string(),
        None => pane.line.clone(),
    };
    p.t(&line_text, x + 66.0, y + 34.0, w - 100.0, 13.0, false, dim, L);
    p.ic("right", x + w - 27.0, y + 34.0, 15.0, c.faint);
    if open > 0 {
        let tag = format!("{open} open item{}", if open == 1 { "" } else { "s" });
        p.pill(&tag, x + 66.0, y + 57.0, c.surface, mix(c.cyan, c.line, 0.4), c.cyan, false);
    }
    let label = if needs { format!("{} needs you: {line_text}", pane.name) } else { format!("{}: {line_text}", pane.name) };
    p.hit(x, y, w, h, &label, Action::OpenChat(Key::new(&mac.saved.id, &master.id, pane.pane)));
    p.ui.selectable_since(m, &format!("pane:{}/{}", master.id, pane.pane), Rect::new(x, y, w, h), "");
    h
}
