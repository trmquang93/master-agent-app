//! The screens. Words of the interface are English; everything else is what the Mac says.
// drawing calls take a place, a size and colours
#![allow(clippy::too_many_arguments)]
mod anywhere;
mod chat;
mod ended;
mod sideways;
mod events;
mod home;
mod item;
mod items;
mod kit;
mod model;
mod master;
mod pair;
mod table;
mod tablet;

pub use chat::scroll_id;
pub(crate) use items::{reveal, STRIP};

use crate::model::{Ask, Master, Pane};
use crate::{Action, Key, Phone, Screen, Sheet, Tab};
use kit::*;
use rustcanvas::text::{measure, wrap, wrap_code};
use rustcanvas::*;

/// Wide enough for the three levels side by side.
const TABLET_W: f32 = 900.0;

/// The three columns, not the stack of screens.
fn wide(app: &Phone, w: f32) -> bool {
    w >= TABLET_W && matches!(app.nav.top(), Screen::Home | Screen::Master(..) | Screen::Chat(_)) && !app.macs.is_empty()
}

/// The pane whose chat is on screen: the open one, or on a wide screen the right column's.
pub(crate) fn chat_on_screen(app: &Phone, width: f32) -> Option<Key> {
    if wide(app, width) { tablet::picked(app).1 } else { app.open_chat().cloned() }
}

/// The pane whose question is on screen: the one the composer writes to, or on a wide screen the right column's.
pub(crate) fn read_pane(app: &Phone, width: f32) -> Option<Key> {
    if wide(app, width) { tablet::picked(app).1 } else { app.composer_key() }
}

pub fn view(app: &Phone, ui: &mut Ui<Action>) {
    let v = ui.viewport;
    app.screen_size.set((v.w, v.h));
    let dark = app.dark();
    let c = if dark { DARK } else { LIGHT };
    let mut p = P { ui, c, draw: true };
    p.fill(0.0, 0.0, v.w, v.h, 0.0, c.bg);
    let tablet = wide(app, v.w);
    let screens = p.ui.snapshot();
    if tablet {
        tablet::draw(app, &mut p);
    } else {
        // the stack draws through a closure of its own `Ui`, so the palette goes in by value
        app.nav.show(p.ui, |ui, screen| {
            let mut p = P { ui, c, draw: true };
            let v = p.ui.viewport;
            p.fill(0.0, 0.0, v.w, v.h, 0.0, c.bg);
            match screen {
                Screen::Home => home::draw(app, &mut p),
                Screen::Master(mac, w) => master::draw(app, &mut p, mac, w),
                Screen::Chat(key) => chat::draw(app, &mut p, key),
                Screen::Pairing => pair::pairing(&mut p, app.pairing_anywhere()),
                Screen::Paired(mac) => pair::paired(app, &mut p, mac),
                Screen::PairFail(why) => pair::fail(&mut p, *why, app.android),
                Screen::Consent => pair::consent(&mut p),
                Screen::Update(mac) => pair::update(app, &mut p, mac),
                Screen::Mac(mac) => pair::mac(app, &mut p, mac),
                Screen::Item(mac, w, id) => item::draw(app, &mut p, mac, w, id),
                Screen::Done(mac, w, name) => ended::draw(app, &mut p, mac, w, name),
            }
        });
    }
    // under a sheet nothing is touched: no tap, and no swipe that would scroll what it covers
    if app.sheet.is_some() || app.viewer.is_some() {
        p.ui.inert_since(screens);
    }
    viewer(app, &mut p);
    overlays(app, &mut p);
}

/// A picture of the chat, full screen: pinch or tap to zoom, drag to look around.
fn viewer(app: &Phone, p: &mut P) {
    let Some(v) = &app.viewer else { return };
    let screen = p.ui.viewport;
    let all = Rect::new(0.0, 0.0, screen.w, screen.h);
    p.fill(0.0, 0.0, screen.w, screen.h, 0.0, 0xFF000000);
    let (x, y, w, h) = v.rect(app.pictures.get(&v.name).copied().unwrap_or((1, 1)), (screen.w, screen.h));
    p.ui.sprite(&v.name, Rect::new(x, y, w, h));
    p.hit(0.0, 0.0, screen.w, screen.h, "Zoom the picture", Action::ZoomPic);
    p.ui.gesture("viewer", all, Kinds::DRAG | Kinds::PINCH);
    let (bx, by) = (screen.w - 52.0, p.ui.insets.top + 6.0);
    p.fill(bx, by, 40.0, 40.0, 20.0, 0xB0303030);
    p.ic("x", bx + 9.0, by + 9.0, 22.0, 0xFFFFFFFF);
    p.hit(bx - 4.0, by - 4.0, 48.0, 48.0, "Close the picture", Action::ClosePic);
}

/// A swipe that starts on something floating over a list stays there: it does not scroll the list underneath.
fn hold_swipes(p: &mut P, id: &str, r: Rect) {
    p.ui.gesture(id, r, Kinds::DRAG);
}

/// The bar that says it is the demo, the banner, a short message, a sheet.
fn overlays(app: &Phone, p: &mut P) {
    let v = p.ui.viewport;
    let insets = p.ui.insets;
    let c = p.c;
    let on_home = matches!(app.nav.top(), Screen::Home) && v.w < TABLET_W;
    let width = v.w.min(520.0);
    let left = (v.w - width) / 2.0;
    if app.sample_on() && (on_home || v.w >= TABLET_W) {
        let y = v.h - insets.bottom - if on_home { TABS_H + 62.0 } else { 62.0 };
        p.boxed(left + 12.0, y, width - 24.0, 52.0, 16.0, c.answer, c.answer_line);
        p.t("Demo", left + 28.0, y + 8.0, 160.0, 14.0, true, c.fg, L);
        p.t("Nothing here is real", left + 28.0, y + 27.0, 180.0, 12.5, false, c.dim, L);
        p.fill(left + width - 128.0, y + 9.0, 102.0, 34.0, 10.0, c.fg);
        p.t("Pair a Mac", left + width - 128.0, y + 17.0, 102.0, 13.0, true, c.bg, C);
        p.hit(left + width - 128.0, y + 4.0, 102.0, 44.0, "Pair a Mac", Action::Pair);
        p.t("Leave", left + width - 196.0, y + 17.0, 56.0, 13.0, true, c.cyan, C);
        p.hit(left + width - 196.0, y + 4.0, 56.0, 44.0, "Leave the demo", Action::LeaveSample);
        hold_swipes(p, "demo-bar", Rect::new(left + 12.0, y, width - 24.0, 52.0));
    }
    if let Some((_, title, body)) = &app.banner {
        let y = insets.top + 4.0;
        p.boxed(left + 8.0, y, width - 16.0, 66.0, 20.0, c.answer, c.answer_line);
        p.fill(left + 22.0, y + 14.0, 38.0, 38.0, 9.0, c.bg);
        p.ic("bell", left + 29.0, y + 21.0, 24.0, c.alert_t);
        p.t(title, left + 72.0, y + 12.0, width - 150.0, 15.0, true, c.fg, L);
        p.t(body, left + 72.0, y + 36.0, width - 96.0, 13.0, false, c.dim, L);
        p.t("demo", left + width - 74.0, y + 13.0, 52.0, 12.0, false, c.faint, R);
        p.hit(left + 8.0, y, width - 16.0, 66.0, "Open the notification", Action::Banner);
        hold_swipes(p, "banner", Rect::new(left + 8.0, y, width - 16.0, 66.0));
    }
    if let Some((text, _)) = &app.toast {
        let lines = rustcanvas::text::wrap(text, width - 72.0, 14.0, true);
        let h = lines.len() as f32 * 20.0 + 24.0;
        let y = insets.top + 58.0;
        p.boxed(left + 20.0, y, width - 40.0, h, 14.0, c.raised, c.line2);
        hold_swipes(p, "toast", Rect::new(left + 20.0, y, width - 40.0, h));
        for (i, l) in lines.iter().enumerate() {
            p.text_raw(l.clone(), Rect::new(left + 28.0, y + 12.0 + i as f32 * 20.0, width - 56.0, 20.0), 14.0, true, c.fg, C);
        }
    }
    match &app.sheet {
        Some(Sheet::Add) => {
            let h = 56.0 + 2.0 * 56.0 + insets.bottom;
            let y = sheet(p, left, width, h);
            p.t("Add", left + 20.0, y + 18.0, 200.0, 17.0, true, c.fg, L);
            row(p, left, y + 52.0, width, "image", "Attach photos", "From this phone, up to 4", Action::AddPhoto);
            row(p, left, y + 108.0, width, "slash", "Commands and skills", "Search what this pane can run", Action::Commands);
        }
        Some(Sheet::Confirm { title, body, button, action: _ }) => {
            let lines = rustcanvas::text::wrap(body, width - 48.0, 15.0, false).len() as f32;
            let h = 76.0 + lines * 21.0 + 136.0 + insets.bottom;
            let y = sheet(p, left, width, h);
            p.t(title, left + 24.0, y + 24.0, width - 48.0, 18.0, true, c.fg, L);
            p.para(body, left + 24.0, y + 58.0, width - 48.0, 15.0, false, c.dim, 6, L);
            let by = y + 76.0 + lines * 21.0;
            p.button(button, left + 16.0, by, width - 32.0, 52.0, true, Action::Confirm);
            p.button("Cancel", left + 16.0, by + 62.0, width - 32.0, 52.0, false, Action::CloseSheet);
        }
        Some(Sheet::Model(s)) => model::draw(p, s, left, width),
        Some(Sheet::Subscribe) => anywhere::sheet(app, p, left, width),
        None => {}
    }
}

/// A panel from the bottom over a dimmed screen; its top.
fn sheet(p: &mut P, left: f32, width: f32, h: f32) -> f32 {
    let v = p.ui.viewport;
    let y = v.h - h;
    let c = p.c;
    p.fill(0.0, 0.0, v.w, v.h, 0.0, 0x99000000);
    p.hit(0.0, 0.0, v.w, y, "Close", Action::CloseSheet);
    p.boxed(left, y, width, h + 24.0, 24.0, c.surface, c.line2);
    // taps on the sheet itself stay on it
    p.ui.hit(Rect::new(0.0, y, v.w, h), Action::Noop);
    y
}

fn row(p: &mut P, x: f32, y: f32, w: f32, icon: &str, title: &str, sub: &str, a: Action) {
    let c = p.c;
    p.ic(icon, x + 20.0, y + 16.0, 22.0, c.cyan);
    p.t(title, x + 56.0, y + 8.0, w - 70.0, 15.0, true, c.fg, L);
    p.t(sub, x + 56.0, y + 30.0, w - 70.0, 13.0, false, c.dim, L);
    p.hit(x, y, w, 54.0, title, a);
}

pub(crate) const TABS_H: f32 = 56.0;

fn tabs(p: &mut P, on: Tab, badge: usize) {
    let v = p.ui.viewport;
    let c = p.c;
    let h = TABS_H + p.ui.insets.bottom;
    let y = v.h - h;
    p.fill(0.0, y, v.w, h, 0.0, c.bg);
    p.fill(0.0, y, v.w, 1.0, 0.0, c.line);
    for (i, (icon, label, tab)) in [("layers", "Masters", Tab::Masters), ("items", "Open items", Tab::Items), ("gear", "Settings", Tab::Settings)].into_iter().enumerate() {
        let cw = v.w / 3.0;
        let x = cw * i as f32;
        let col = if tab == on { c.fg } else { c.faint };
        p.ic(icon, x + cw / 2.0 - 12.0, y + 8.0, 24.0, col);
        p.t(label, x, y + 35.0, cw, 11.0, tab == on, col, C);
        if i == 0 && badge > 0 {
            p.dot(x + cw / 2.0 + 6.0, y + 3.0, 21.0, c.bg);
            p.dot(x + cw / 2.0 + 8.0, y + 5.0, 17.0, c.badge);
            p.t(&badge.min(99).to_string(), x + cw / 2.0 + 8.0, y + 5.8, 17.0, 11.0, true, 0xFFFFFFFF, C);
        }
        p.hit(x, y, cw, TABS_H, label, Action::Tab(tab));
    }
}

/// The bar of a pushed screen: back, a title and a line under it. Returns the height, the status bar included.
fn nav(p: &mut P, r: Rect, title: &str, sub: &str, sub_c: u32, back: bool, right: f32) -> f32 {
    let c = p.c;
    let top = r.y;
    let x = if back { r.x + 40.0 } else { r.x + 18.0 };
    if back {
        p.ic("left", r.x + 8.0, top + 14.0, 24.0, c.fg);
        p.hit(r.x, top, 40.0, 52.0, "Back", Action::Back);
    }
    let m = p.ui.snapshot();
    p.t(title, x, top + 5.0, r.right() - x - right - 8.0, 17.0, true, c.fg, L);
    p.t(sub, x, top + 27.0, r.right() - x - right - 8.0, 13.0, false, sub_c, L);
    p.ui.selectable_since(m, &format!("head:{}", r.x), Rect::new(x, top, r.right() - x - right - 8.0, 52.0), "");
    p.fill(r.x, top + 52.0, r.w, 1.0, 0.0, c.line);
    53.0
}

/// A large rounded tile with an icon, centred at `y`.
fn hero(p: &mut P, y: f32, icon: &str, color: u32, bg: u32, line: u32) {
    let w = p.ui.viewport.w;
    p.boxed(w / 2.0 - 40.0, y, 80.0, 80.0, 24.0, bg, line);
    p.ic(icon, w / 2.0 - 19.0, y + 21.0, 38.0, color);
}

pub(crate) fn age(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..=9 => "now".into(),
        10..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// An open question in one line.
pub(crate) fn question(ask: &Ask) -> String {
    let at = |i: usize| ask.body.get(i).map(|s| s.trim()).unwrap_or("");
    if ask.kind == "permission" && !at(1).is_empty() {
        return match at(0) {
            // the command or what claude says it does: which comes first differs between its versions
            "Bash command" => at(1).to_string(),
            "Edit file" | "Write file" | "Create file" => format!("Edit {}?", at(1)),
            other => format!("{other}: {}", at(1)),
        };
    }
    if ask.title.is_empty() {
        at(0).to_string()
    } else {
        ask.title.clone()
    }
}

/// The state of a pane as a dot's colour.
pub(crate) fn pane_state(p: &Pane) -> &'static str {
    if !p.alive() {
        "dead"
    } else if p.ask.is_some() {
        "ask"
    } else if p.busy() {
        "busy"
    } else {
        "idle"
    }
}

/// "6 workers · 2 working · 1 idle"
pub(crate) fn summary(w: &Master) -> String {
    let alive: Vec<&Pane> = w.workers().filter(|p| p.alive()).collect();
    let (busy, asking) = (alive.iter().filter(|p| p.busy()).count(), alive.iter().filter(|p| p.ask.is_some()).count());
    let idle = alive.len() - busy - asking;
    let n = alive.len();
    let workers = format!("{n} worker{}", if n == 1 { "" } else { "s" });
    if n > 1 && idle == n {
        return format!("{workers} · all idle");
    }
    let mut s = vec![workers];
    if busy > 0 {
        s.push(format!("{busy} working"));
    }
    if idle > 0 {
        s.push(format!("{idle} idle"));
    }
    s.join(" · ")
}

/// `-autoplay`: 1 the sample data; 2 and more, a screen of it (for screenshots).
pub fn autoplay(app: &mut Phone, n: u32, cx: &mut Cx) {
    let shop = |pane| Action::OpenChat(Key::new("sample-mbp", "shop", pane));
    if n >= 1 {
        app.update(Action::Sample, cx);
    }
    let steps = match n {
        2 => vec![Action::OpenMaster("sample-mbp".into(), "shop".into())],
        3 => vec![shop(4)],
        4 => vec![shop(2)],
        5 => vec![Action::Tab(Tab::Items)],
        6 => vec![Action::Tab(Tab::Settings)],
        _ => vec![],
    };
    for s in steps {
        app.update(s, cx);
    }
}
