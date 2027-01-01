//! Two of the tabs: every master, and the settings.
use super::*;
use super::anywhere;
use crate::native::worded;
use crate::model::Master;
use crate::store::Look;
use crate::{now_ms, Mac, Net, Switch};

pub fn draw(app: &Phone, p: &mut P) {
    let v = p.ui.viewport;
    let r = Rect::new(0.0, p.ui.insets.top, v.w, v.h - p.ui.insets.top);
    let bottom = TABS_H + p.ui.insets.bottom + if app.sample_on() { 70.0 } else { 0.0 };
    match app.tab {
        Tab::Masters => {
            masters(app, p, r, bottom, None, 0.0);
        }
        Tab::Items => super::items::draw(app, p, r, bottom, Head::Large, None),
        Tab::Settings => settings(app, p, r, bottom, Head::Large, None),
    }
    tabs(p, app.tab, app.asks().len());
}

pub(super) fn title(p: &mut P, r: Rect, s: &str, sub: &str, right: f32) {
    let c = p.c;
    let x = r.x + lead(p, 16.0);
    p.t(s, x, r.y + 4.0, r.right() - x - right, 25.0, true, c.fg, L);
    // the second line is under the window's buttons
    p.t(sub, r.x + 16.0, r.y + 38.0, r.w - 32.0, 13.0, false, c.dim, L);
}

pub(super) fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

// ---- masters ---------------------------------------------------------------------------------------------------------------------------

/// The list of masters. `selected` marks one, beside its workers. `pinned`: the height of the row the caller puts under the
/// list while the questions are out of sight, which the answer says.
pub fn masters(app: &Phone, p: &mut P, r: Rect, bottom: f32, selected: Option<(&str, &str)>, pinned: f32) -> bool {
    let c = p.c;
    let masters: usize = app.macs.iter().map(|m| m.saved.masters.len()).sum();
    let working: usize = app.macs.iter().filter(|m| m.net == Net::Online).flat_map(|m| &m.saved.masters).flat_map(|w| w.workers()).filter(|x| x.busy()).count();
    let sub = if app.macs.is_empty() {
        "No Mac paired yet".to_string()
    } else {
        let full = format!("{} on {} · {} working", count(masters, "master"), count(app.macs.len(), "Mac"), count(working, "worker"));
        // a narrow column: the + button reaches down to this line
        if rustcanvas::text::wrap(&full, r.w - 72.0, 13.0, false).len() > 1 {
            format!("{} · {} · {working} working", count(masters, "master"), count(app.macs.len(), "Mac"))
        } else {
            full
        }
    };
    title(p, r, "Masters", &sub, 60.0);
    if app.macs.is_empty() {
        super::setup::draw(p, r, bottom);
        return false;
    }
    p.fill(r.right() - 56.0, r.y + 6.0, 40.0, 40.0, 12.0, c.raised);
    p.ic("plus", r.right() - 47.0, r.y + 15.0, 22.0, c.fg);
    p.hit(r.right() - 58.0, r.y + 4.0, 44.0, 44.0, "Pair a Mac", Action::Pair);
    let mut area = Rect::new(r.x, r.y + 62.0, r.w, r.h - 62.0);
    let (x, w) = (r.x + 16.0, r.w - 32.0);
    // where the questions begin in the list
    let questions = std::cell::Cell::new(None);
    let body = |p: &mut P, mut y: f32| -> f32 {
        let start = y;
        y += 8.0;
        for mac in &app.macs {
            mac_head(app, p, x, y, w, mac);
            y += 25.0;
            if app.other_relay(mac) {
                y += p.para(crate::OTHER_RELAY, x + 4.0, y, w - 8.0, 13.0, false, c.busy_t, 2, L) + 8.0;
            }
            if mac.can_unlock() {
                y += unlock_button(p, x, y, w, mac);
            }
            let offered = anywhere::offered(mac) && !app.android;
            if offered {
                y += anywhere::card(app, p, x, y, w);
                y += if mac.saved.masters.is_empty() { 0.0 } else { 8.0 };
            }
            if mac.saved.masters.is_empty() && offered {
            } else if mac.saved.masters.is_empty() {
                let text = match mac.net {
                    Net::Offline | Net::Connecting if mac.refused => "Refused, still trying. Removed on the Mac? Tap to pair.",
                    Net::Online => "No master-agent window is open on this Mac.",
                    Net::Unpaired => "This Mac forgot this device. Tap to pair again.",
                    Net::Connecting => "Connecting…",
                    Net::Offline => "Mac not answering, trying again.",
                };
                let surface = c.surface;
                p.boxed(x, y, w, 48.0, 14.0, surface, c.line);
                p.t(text, x + 14.0, y + 15.0, w - 28.0, 13.0, false, c.dim, L);
                if mac.net == Net::Unpaired || mac.refused {
                    p.hit(x, y, w, 48.0, "Pair again", Action::Pair);
                }
                y += 48.0;
            } else {
                for (i, m) in mac.saved.masters.iter().enumerate() {
                    y += if i > 0 { 10.0 } else { 0.0 };
                    let sel = selected == Some((mac.saved.id.as_str(), m.id.as_str()));
                    y += super::cards::draw(app, p, x, y, w, mac, m, sel);
                }
            }
            y += 18.0;
        }
        let asks = app.asks();
        if !asks.is_empty() {
            questions.set(Some(y - start));
            p.lane("Needs you", &asks.len().to_string(), x, y, w, true);
            y += 23.0;
            y += ask_list(app, p, x, y, w, &asks) + 20.0;
        }
        y - start
    };
    let content = body(&mut P { ui: p.ui, c, draw: false }, 0.0);
    // out of sight: not even its title and the first row's text
    let hidden = pinned > 0.0 && questions.get().is_some_and(|at| at + 63.0 - p.ui.scroll_offsets.get("masters").copied().unwrap_or(0.0) > area.h);
    if hidden {
        area.h -= pinned;
    }
    p.ui.scroll_area_padded("masters", area, 0.0, bottom, content, |ui, rect| {
        body(&mut P { ui, c, draw: true }, rect.y);
    });
    hidden
}

fn ask_list(app: &Phone, p: &mut P, x: f32, y: f32, w: f32, asks: &[(Key, &Mac, &Master, &crate::model::Pane)]) -> f32 {
    let c = p.c;
    let (bg, line) = (mix(c.alert, c.surface, 0.09), mix(c.alert, c.line, 0.40));
    // two masters of one name are told apart by their folders
    let twin = |m: &Master| !m.path.is_empty() && app.macs.iter().flat_map(|mac| &mac.saved.masters).filter(|o| o.name == m.name).count() > 1;
    let height = |m: &Master| if twin(m) { 86.0 } else { 68.0 };
    let total: f32 = asks.iter().map(|a| height(a.2)).sum();
    p.boxed(x, y, w, total, 14.0, bg, line);
    let now = now_ms();
    let mut ry = y;
    for (i, (key, mac, master, pane)) in asks.iter().enumerate() {
        let rh = height(master);
        if i > 0 {
            p.fill(x + 14.0, ry, w - 28.0, 1.0, 0.0, mix(c.alert, c.line, 0.18));
        }
        let q = pane.ask.as_ref().map(question).unwrap_or_default();
        let who = if pane.pane == master.master_pane { "Master" } else { &pane.name };
        p.dot(x + 14.0, ry + 17.0, 9.0, c.alert);
        let m = p.ui.snapshot();
        p.t(&q, x + 33.0, ry + 11.0, w - 100.0, 15.0, true, c.fg, L);
        p.t(&age(master.age(pane, now)), x + w - 60.0, ry + 13.0, 46.0, 12.0, false, c.faint, R);
        let ww = measure(who, 13.0, true).min(w * 0.5);
        p.t(who, x + 33.0, ry + 36.0, ww + 2.0, 13.0, true, c.dim, L);
        p.t(&format!("· {} · {}", master.name, mac.saved.name), x + 37.0 + ww, ry + 36.0, w - ww - 80.0, 13.0, false, c.dim, L);
        if twin(master) {
            p.t(&fit_path(&master.path, w - 66.0, 12.5), x + 33.0, ry + 58.0, w - 66.0, 12.5, false, c.faint, L);
        }
        p.ic("right", x + w - 30.0, ry + 36.0, 16.0, c.faint);
        p.hit(x, ry, w, rh, &format!("Answer {who}: {q}"), Action::OpenChat(key.clone()));
        p.ui.selectable_since(m, &format!("waits:{}/{}/{}", key.mac, key.master, key.pane), Rect::new(x, ry, w, rh), "");
        ry += rh;
    }
    total
}

/// "online · 24 ms", "offline · seen 2h ago".
pub(crate) fn net_text(app: &Phone, mac: &Mac) -> (String, u32) {
    let c = if app.dark() { DARK } else { LIGHT };
    let seen = || if mac.saved.seen == 0 { String::new() } else { match age(now_ms().saturating_sub(mac.saved.seen)) { a if a == "now" => " · seen just now".to_string(), a => format!(" · seen {a} ago") } };
    match mac.net {
        Net::Online => {
            let way = match mac.via.as_deref() {
                Some("wifi") => "Wi-Fi",
                Some("vpn") => "Tailscale",
                Some("relay") => "Internet",
                _ => "online",
            };
            (mac.rtt.map_or(way.into(), |ms| format!("{way} · {ms} ms")), c.idle)
        }
        _ if anywhere::offered(mac) => ("away from its Wi-Fi".into(), c.faint),
        Net::Connecting => ("connecting".into(), c.busy),
        Net::Offline if app.forgotten(mac) => ("pair again".into(), c.faint),
        Net::Offline => (format!("offline{}", seen()), c.faint),
        Net::Unpaired => ("pair again".into(), c.bad),
    }
}

fn mac_head(app: &Phone, p: &mut P, x: f32, y: f32, w: f32, mac: &Mac) {
    let c = p.c;
    let (net, dot) = net_text(app, mac);
    p.ic("mac", x + 2.0, y - 1.0, 18.0, c.faint);
    let m = p.ui.snapshot();
    let nw = measure(&net, 12.0, false);
    p.t(&mac.saved.name, x + 26.0, y, w - nw - 50.0, 13.0, true, c.dim, L);
    p.dot(x + w - nw - 17.0, y + 5.0, 7.0, dot);
    p.t(&net, x + w - nw - 4.0, y + 0.7, nw + 2.0, 12.0, false, c.faint, L);
    p.hit(x, y - 6.0, w, 28.0, &format!("{} {net}", mac.saved.name), Action::OpenMac(mac.saved.id.clone()));
    p.ui.selectable_since(m, &format!("mac:{}", mac.saved.id), Rect::new(x, y - 6.0, w, 28.0), "");
}

/// "Unlock Mac", while its screen is locked. Returns the height used.
pub(crate) fn unlock_button(p: &mut P, x: f32, y: f32, w: f32, mac: &Mac) -> f32 {
    let (label, action) = if mac.unlocking { ("Unlocking…", Action::Noop) } else { ("Unlock Mac", Action::UnlockMac(mac.saved.id.clone())) };
    p.button(label, x, y + 2.0, w, 48.0, true, action);
    58.0
}

pub(crate) fn master_rows(p: &mut P, x: f32, y: f32, w: f32, mac: &Mac) -> f32 {
    let c = p.c;
    let rows = &mac.saved.masters;
    // a line more for the folder; a hub that says none keeps the shorter card
    let height = |m: &Master| if m.path.is_empty() { 62.0 } else { 80.0 };
    let total: f32 = rows.iter().map(height).sum();
    p.boxed(x, y, w, total, 14.0, c.surface, c.line);
    let off = mac.net != Net::Online;
    let now = now_ms();
    let mut ry = y;
    for (i, m) in rows.iter().enumerate() {
        let rh = height(m);
        // where the line under the name (and the folder) starts
        let below = ry + rh - 29.0;
        let under = c.surface;
        if i > 0 {
            p.fill(x + 64.0, ry, w - 78.0, 1.0, 0.0, c.line);
        }
        let asks = m.panes.iter().filter(|x| x.ask.is_some()).count();
        let state = if off {
            "off"
        } else if asks > 0 {
            "ask"
        } else if m.panes.iter().any(|x| x.busy()) {
            "busy"
        } else {
            "idle"
        };
        let (fg, dim) = if off { (c.faint, c.faint) } else { (c.fg, c.dim) };
        let meta = if off { format!("Last known: {}", summary(m)) } else { summary(m) };
        // the newest news of the window: its youngest pane
        let newest = m.panes.iter().map(|x| m.age(x, now)).min().unwrap_or(0);
        p.avatar(&m.name, x + 13.0, ry + (rh - 40.0) / 2.0, 40.0, c.raised, under, state);
        let mark = p.ui.snapshot();
        p.t(&m.name, x + 66.0, ry + 11.0, w - 150.0, 15.0, true, fg, L);
        if !m.path.is_empty() {
            p.t(&fit_path(&m.path, w - 80.0, 12.5), x + 66.0, ry + 31.5, w - 80.0, 12.5, false, c.faint, L);
        }
        p.t(&meta, x + 66.0, below, w - 110.0, 13.0, false, dim, L);
        p.t(&age(newest), x + w - 76.0, ry + 12.5, 62.0, 12.0, false, c.faint, R);
        if asks > 0 {
            p.dot(x + w - 34.0, below - 1.0, 20.0, mix(c.alert, c.surface, 0.22));
            p.t(&asks.to_string(), x + w - 34.0, below + 1.0, 20.0, 12.0, true, c.alert_t, C);
        }
        p.hit(x, ry, w, rh, &format!("{} on {}", m.name, mac.saved.name), Action::OpenMaster(mac.saved.id.clone(), m.id.clone()));
        p.ui.selectable_since(mark, &format!("master:{}/{}", mac.saved.id, m.id), Rect::new(x, ry, w, rh), "");
        ry += rh;
    }
    total
}

// ---- settings --------------------------------------------------------------------------------------------------------------------------

pub fn settings(app: &Phone, p: &mut P, r: Rect, bottom: f32, head: Head, selected: Option<&str>) {
    let c = p.c;
    let sub = if app.sample_on() { "Demo".to_string() } else if app.android { "This phone".to_string() } else { worded("This iPhone") };
    let under = match head {
        Head::Large => {
            title(p, r, "Settings", &sub, 16.0);
            62.0
        }
        Head::Toggle(badge) => toggle_bar(p, r, "Settings", &sub, badge, 0.0),
    };
    let area = Rect::new(r.x, r.y + under, r.w, r.h - under);
    let (x, w) = (r.x + 16.0, r.w - 32.0);
    let s = &app.settings;
    let body = |p: &mut P, mut y: f32| -> f32 {
        let start = y;
        y += 10.0;
        p.lane("Macs", &app.macs.len().to_string(), x, y, w, false);
        y += 23.0;
        p.boxed(x, y, w, app.macs.len() as f32 * 60.0 + 50.0, 14.0, c.surface, c.line);
        for (i, mac) in app.macs.iter().enumerate() {
            if i > 0 {
                p.fill(x + 64.0, y, w - 78.0, 1.0, 0.0, c.line);
            }
            if selected == Some(mac.saved.id.as_str()) {
                p.fill(x + 4.0, y + 4.0, w - 8.0, 52.0, 10.0, mix(c.accent, c.surface, 0.18));
            }
            let mode = if mac.saved.mode == "control" { "Control" } else { "View only" };
            let sub = match (mac.net, &mac.via) {
                (Net::Online, None) => format!("{mode} · {}", count(mac.saved.masters.len(), "master")),
                // the way it goes, without the time it takes
                _ => format!("{mode} · {}", net_text(app, mac).0.split(" · ").next().unwrap_or_default()),
            };
            p.fill(x + 13.0, y + 10.0, 40.0, 40.0, 11.0, c.raised);
            p.ic("mac", x + 21.0, y + 18.0, 24.0, c.fg);
            p.dot(x + 41.0, y + 38.0, 15.0, c.surface);
            p.dot(x + 43.0, y + 40.0, 11.0, net_text(app, mac).1);
            p.t(&mac.saved.name, x + 66.0, y + 10.0, w - 100.0, 15.0, true, c.fg, L);
            p.t(&sub, x + 66.0, y + 32.0, w - 100.0, 13.0, false, c.dim, L);
            p.ic("right", x + w - 28.0, y + 22.0, 16.0, c.faint);
            p.hit(x, y, w, 60.0, &format!("{} {sub}", mac.saved.name), Action::OpenMac(mac.saved.id.clone()));
            y += 60.0;
        }
        p.fill(x + 1.0, y, w - 2.0, 1.0, 0.0, c.line);
        p.ic("plus", x + 23.0, y + 15.0, 20.0, c.cyan);
        p.t(if app.macs.is_empty() { "Pair a Mac" } else { "Pair another Mac" }, x + 66.0, y + 14.5, w - 80.0, 15.0, true, c.cyan, L);
        p.hit(x, y, w, 50.0, "Pair another Mac", Action::Pair);
        y += 70.0;

        if !app.sample_on() {
            y = anywhere::settings(app, p, x, y, w);
        }

        p.lane("Notifications", "", x, y, w, false);
        y += 23.0;
        // a Mac with no relay sends nothing: say so
        let silent: Vec<&str> = app.macs.iter().filter(|m| !m.sample && m.saved.relay.is_none()).map(|m| m.saved.name.as_str()).collect();
        let mut rows: Vec<(&str, String, bool, Switch)> = vec![("Notifications", if s.notify { "When a question waits or a master stops".into() } else { "Off: you only hear while the app is open".into() }, s.notify, Switch::Notify)];
        if s.notify {
            rows.push(("A worker needs an answer", if s.notify_workers { "Sound and banner".into() } else { "Quietly, in the list".into() }, s.notify_workers, Switch::NotifyWorkers));
            rows.push(("The master calls or stops", if s.notify_master { "Sound and banner".into() } else { "Quietly, in the list".into() }, s.notify_master, Switch::NotifyMaster));
        }
        p.boxed(x, y, w, rows.len() as f32 * 58.0, 14.0, c.surface, c.line);
        for (i, (a, b, on, sw)) in rows.iter().enumerate() {
            if i > 0 {
                p.fill(x + 14.0, y, w - 28.0, 1.0, 0.0, c.line);
            }
            p.t(a, x + 14.0, y + 10.0, w - 90.0, 15.0, false, c.fg, L);
            p.t(b, x + 14.0, y + 32.0, w - 90.0, 13.0, false, c.dim, L);
            p.switch(x + w - 64.0, y + 14.0, *on);
            p.hit(x, y, w, 58.0, &format!("{a}: {}", if *on { "on" } else { "off" }), Action::Toggle(*sw));
            y += 58.0;
        }
        if !silent.is_empty() {
            y += 8.0;
            y += p.para(&format!("{} sends no notifications: no relay is set up there.", silent.join(", ")), x + 4.0, y, w - 8.0, 13.0, false, c.busy_t, 3, L);
        }
        for mac in app.macs.iter().filter(|m| m.saved.relay.is_some() && !app.ours(m.saved.relay.as_deref())) {
            y += 8.0;
            y += p.para(&format!("{} sends no notifications: this app can't use its relay.", mac.saved.name), x + 4.0, y, w - 8.0, 13.0, false, c.busy_t, 3, L);
        }
        y += 18.0;

        p.lane("Security", "", x, y, w, false);
        y += 23.0;
        p.boxed(x, y, w, if s.face_id { 116.0 } else { 58.0 }, 14.0, c.surface, c.line);
        p.ic(if app.android { "lock" } else { "face" }, x + 14.0, y + 17.0, 24.0, c.fg);
        let check = if app.android { "Screen lock to open a session" } else { "Face ID to open a session" };
        p.t(check, x + 50.0, y + 10.0, w - 126.0, 15.0, false, c.fg, L);
        let minutes = crate::idle::minutes(s.idle_minutes);
        p.t(&format!("After {minutes} minutes of no activity"), x + 50.0, y + 32.0, w - 126.0, 13.0, false, c.dim, L);
        p.switch(x + w - 64.0, y + 14.0, s.face_id);
        p.hit(x, y, w, 58.0, &format!("{check}: {}", if s.face_id { "on" } else { "off" }), Action::Toggle(Switch::FaceId));
        y += 58.0;
        if s.face_id {
            p.fill(x + 14.0, y, w - 28.0, 1.0, 0.0, c.line);
            p.t("Ask again after", x + 14.0, y + 20.0, w - 210.0, 15.0, false, c.fg, L);
            for (i, n) in crate::idle::MINUTES.into_iter().enumerate() {
                let (sx, on) = (x + w - 14.0 - 180.0 + 62.0 * i as f32, n == minutes);
                p.boxed(sx, y + 13.0, 56.0, 32.0, 16.0, if on { c.primary } else { c.raised }, if on { c.primary } else { c.line2 });
                p.t(&format!("{n} min"), sx, y + 20.0, 56.0, 13.0, true, if on { c.on_primary } else { c.fg }, C);
                p.hit(sx - 3.0, y + 7.0, 62.0, 44.0, &format!("Ask again after {n} minutes{}", if on { ", chosen" } else { "" }), Action::IdleMinutes(n));
            }
            y += 58.0;
        }
        y += 18.0;

        if app.stt.available() {
            p.lane("Dictation", "", x, y, w, false);
            y += 23.0;
            y += super::dictation::settings(app, p, x, y, w);
            y += 18.0;
        }

        p.lane("App", "", x, y, w, false);
        y += 23.0;
        let look = match s.look {
            Look::System if app.android => "Like the phone",
            Look::System => &worded("Like the iPhone"),
            Look::Dark => "Dark",
            Look::Light => "Light",
        };
        let mut rows = vec![("Appearance", look, Action::Look), ("Rate Master Agent", "", Action::Rate), ("Copy diagnostics", "No chat content", Action::Diagnostics)];
        if app.sample_on() {
            rows.push(("Leave the demo", "", Action::LeaveSample));
        } else if app.macs.is_empty() {
            rows.push(("Try the demo", "", Action::Sample));
        }
        p.boxed(x, y, w, rows.len() as f32 * 48.0, 14.0, c.surface, c.line);
        for (i, (a, b, act)) in rows.into_iter().enumerate() {
            if i > 0 {
                p.fill(x + 14.0, y, w - 28.0, 1.0, 0.0, c.line);
            }
            p.t(a, x + 14.0, y + 14.0, w * 0.6, 15.0, false, c.fg, L);
            p.t(b, x + w * 0.5, y + 15.0, w * 0.5 - 14.0, 13.0, false, c.dim, R);
            p.hit(x, y, w, 48.0, a, act);
            y += 48.0;
        }
        y += 16.0;
        for (i, (label, act)) in [("Privacy", Some(Action::Privacy)), ("Help", Some(Action::Help)), (concat!("Version ", env!("CARGO_PKG_VERSION")), None)].into_iter().enumerate() {
            let cx = x + w / 3.0 * i as f32;
            p.t(label, cx, y, w / 3.0, 13.0, false, if act.is_some() { c.cyan } else { c.faint }, C);
            if let Some(a) = act {
                p.hit(cx, y - 14.0, w / 3.0, 44.0, label, a);
            }
        }
        y += 34.0;
        y += p.para("An independent companion app for master-agent. Not made by or affiliated with Anthropic.", x + 8.0, y, w - 16.0, 12.0, false, c.faint, 3, C) + 12.0;
        y - start
    };
    let content = body(&mut P { ui: p.ui, c, draw: false }, 0.0);
    p.ui.scroll_area_padded("settings", area, 0.0, bottom, content, |ui, rect| {
        body(&mut P { ui, c, draw: true }, rect.y);
    });
}
