//! One master: its workers by what they need, and a line to the master itself.
use super::*;
use crate::model::{Master, Pane};
use crate::{now_ms, Mac, Net};

pub fn draw(app: &Phone, p: &mut P, mac: &str, master: &str) {
    let v = p.ui.viewport;
    let r = Rect::new(0.0, p.ui.insets.top, v.w, v.h - p.ui.insets.top);
    panel(app, p, r, mac, master, None);
}

/// `tablet`: the column beside the chat, as the pane whose chat that is and the header to draw; it has no back and no composer.
pub fn panel(app: &Phone, p: &mut P, r: Rect, mac_id: &str, master_id: &str, tablet: Option<(Option<u64>, Head)>) {
    let c = p.c;
    let Some(mac) = app.mac(mac_id) else { return gone(p, r, tablet.is_none()) };
    let Some(master) = mac.master(master_id) else { return gone(p, r, tablet.is_none()) };
    let off = mac.net != Net::Online;
    let (state, ms) = match mac.net {
        Net::Online => ("live", mac.rtt.map(|m| format!("{m} ms")).unwrap_or_default()),
        Net::Connecting => ("warn", String::new()),
        _ => ("bad", String::new()),
    };
    let word = match mac.net {
        Net::Online => "Live",
        Net::Connecting => "Connecting",
        Net::Unpaired => "Not paired",
        Net::Offline => "Offline",
    };
    // a column of a wide window has no room for the ring and the round trip both: the path under the name comes first
    let rtt = if r.w < 360.0 { "" } else { ms.as_str() };
    let pill_w = measure(word, 12.0, true) + if rtt.is_empty() { 0.0 } else { measure(rtt, 12.0, false) + 5.0 } + 34.0;
    let sub = format!("{} · {}", mac.saved.name, fit_path(&master.path, f32::MAX, 12.0));
    // beside the window's buttons a narrow bar has no room for the pill: the line under the name says it
    let narrow = matches!(tablet, Some((_, Head::Toggle(_)))) && p.ui.insets.left > 0.0 && r.w < 330.0;
    // the end of the bar: the usage ring, then the pill
    let right = if narrow { super::usage::RING_W } else { pill_w + 8.0 + super::usage::RING_W };
    let top = match tablet {
        Some((_, Head::Toggle(badge))) if narrow => {
            let said = [word, &mac.saved.name, &ms].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            toggle_bar(p, r, &master.name, &format!("● {said}"), badge, right)
        }
        Some((_, Head::Toggle(badge))) => toggle_bar(p, r, &master.name, &mac.saved.name, badge, right),
        _ => nav(p, r, &master.name, &sub, c.dim, tablet.is_none(), right),
    };
    if !narrow {
        p.conn(word, rtt, state, r.right() - 14.0, r.y + 13.0);
    }
    let ring_x = if narrow { r.right() - 8.0 - super::usage::RING_W } else { r.right() - 14.0 - pill_w - super::usage::RING_W };

    let session = crate::Key::new(mac_id, master_id, master.master_pane);
    if tablet.is_none() && app.locked(&session) {
        return super::chat::locked(p, r, &session, app.android);
    }
    super::usage::ring(app, p, ring_x, r.y, mac, master_id);
    let slash = tablet.is_none().then(|| super::chat::slash_height(app, &session, r.h - top)).flatten();
    // the master's model pill and Stop over its message box, where the "/" list goes while one is typed
    let tools = master.pane(master.master_pane).filter(|_| tablet.is_none() && slash.is_none()).map_or(0.0, |m| super::chat::tool_height(m, super::chat::switchable(mac, master, m)) - 2.0);
    let tools = if tools > 10.0 { tools } else { 0.0 };
    let composer = if tablet.is_none() { super::chat::composer_height(app, p, &session, r.w) + 20.0 + p.ui.insets.bottom + slash.map_or(tools, |h| h + 8.0) } else { 0.0 };
    let area = Rect::new(r.x, r.y + top, r.w, r.h - top - composer);
    let (x, w) = (r.x + 16.0, r.w - 32.0);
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
        // a Done worker beside the list is what is shown: its row is marked, no pane's
        let done_sel = match app.nav.top() {
            crate::Screen::Done(m, w, n) if tablet.is_some() && m == mac_id && w == master_id => Some(n.as_str()),
            _ => None,
        };
        let sel = tablet.and_then(|t| t.0).filter(|_| done_sel.is_none());
        if let Some(m) = master.pane(master.master_pane) {
            y += card(app, p, x, y, w, mac, master, m, sel) + 16.0;
        }
        let needs: Vec<&Pane> = master.workers().filter(|x| x.alive() && x.ask.is_some()).collect();
        let working: Vec<&Pane> = master.workers().filter(|x| x.busy()).collect();
        let idle: Vec<&Pane> = master.workers().filter(|x| x.alive() && x.ask.is_none() && !x.busy()).collect();
        let ended: Vec<&Pane> = master.workers().filter(|x| !x.alive()).collect();
        for (lane, rows) in [("Needs you", needs), ("Working", working), ("Idle", idle)] {
            if rows.is_empty() {
                continue;
            }
            p.lane(lane, &rows.len().to_string(), x, y, w, lane == "Needs you" && !off);
            y += 22.0;
            for pane in rows {
                y += card(app, p, x, y, w, mac, master, pane, sel) + 8.0;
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
                y += card(app, p, x, y, w, mac, master, pane, sel) + 8.0;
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
    let id = format!("workers:{mac_id}/{master_id}");
    let pad = if tablet.is_some() { p.ui.insets.bottom } else { 0.0 };
    p.ui.scroll_area_padded(&id, area, 0.0, pad, content, |ui, rect| {
        body(&mut P { ui, c, draw: true }, rect.y);
    });
    if tablet.is_none() {
        let key = crate::Key::new(mac_id, master_id, master.master_pane);
        let y = area.bottom();
        p.fill(r.x, y, r.w, composer, 0.0, c.bg);
        p.fill(r.x, y, r.w, 1.0, 0.0, c.line);
        let mut cy = y + 10.0;
        if tools > 0.0 {
            super::chat::tool_row(app, p, &key, r.x + 12.0, cy, r.w - 24.0);
            cy += tools;
        }
        if let Some(h) = slash {
            super::chat::slash_list(app, p, r.x + 12.0, cy, r.w - 24.0, h);
            cy += h + 8.0;
        }
        super::chat::composer(app, p, &key, r.x + 12.0, cy, r.w - 24.0, &format!("Message the master of {}", master.name));
    }
}

fn gone(p: &mut P, r: Rect, back: bool) {
    let c = p.c;
    nav(p, r, "Gone", "This window is closed", c.dim, back, 0.0);
    p.para("The master-agent window you were reading is closed on the Mac.", r.x + 24.0, r.y + 90.0, r.w - 48.0, 15.0, false, c.dim, 4, C);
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
fn card(app: &Phone, p: &mut P, x: f32, y: f32, w: f32, mac: &Mac, master: &Master, pane: &Pane, selected: Option<u64>) -> f32 {
    let c = p.c;
    let off = mac.net != Net::Online;
    let is_master = pane.pane == master.master_pane;
    let needs = pane.ask.is_some() && !off;
    let mut bg = if needs { mix(c.alert, c.surface, 0.09) } else { c.surface };
    let mut line = if needs { mix(c.alert, c.line, 0.40) } else if is_master && !off { mix(c.accent, c.line, 0.45) } else { c.line };
    if selected == Some(pane.pane) {
        bg = mix(c.accent, c.surface, 0.18);
        line = mix(c.accent, c.line, 0.6);
    }
    let open = master.items.iter().filter(|i| i.worker.as_str() == Some(pane.name.as_str())).count();
    let h = 64.0 + if open > 0 { 26.0 } else { 0.0 };
    p.boxed(x, y, w, h, 14.0, bg, line);
    let tile = if is_master && !off { mix(c.accent, c.raised, 0.22) } else { c.raised };
    let name = if is_master { "Master" } else { &pane.name };
    p.avatar(name, x + 13.0, y + 12.0, 40.0, tile, bg, if off { "off" } else { pane_state(pane) });
    let m = p.ui.snapshot();
    let (fg, dim) = if off { (c.dim, c.faint) } else { (c.fg, if needs { c.fg } else { c.dim }) };
    p.t(name, x + 66.0, y + 11.0, w - 130.0, 15.0, true, fg, L);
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
    let label = if needs { format!("{name} needs you: {line_text}") } else { format!("{name}: {line_text}") };
    p.hit(x, y, w, h, &label, Action::OpenChat(crate::Key::new(&mac.saved.id, &master.id, pane.pane)));
    p.ui.selectable_since(m, &format!("pane:{}/{}", master.id, pane.pane), Rect::new(x, y, w, h), "");
    let _ = app;
    h
}
