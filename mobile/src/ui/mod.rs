//! The screens. Words of the interface are English; everything else is what the Mac says.
// drawing calls take a place, a size and colours
#![allow(clippy::too_many_arguments)]
mod account;
mod anywhere;
mod cards;
mod chat;
mod dictation;
pub(crate) use chat::blocked;
pub(crate) use master::lanes;
pub(crate) use form::{field_id, sendable};
mod ended;
mod sideways;
mod events;
mod form;
mod home;
mod item;
mod items;
mod kit;
mod model;
mod master;
mod pair;
mod reader;
mod setup;
mod table;
mod tablet;
mod usage;

pub use chat::scroll_id;
pub use setup::{share_text, GUIDE_URL, INSTALL};
pub use kit::shaped as texts_laid;
pub use kit::cut_lines as lines_cut;
pub(crate) use items::{reveal, STRIP};

use crate::model::{Ask, Master, Pane};
use crate::pictures;
use crate::{Action, Key, Phone, Screen, Sheet, Tab};
use kit::*;
use rustcanvas::text::{measure, wrap, wrap_code};
use rustcanvas::*;

pub(crate) use chat::{gallery, Shot, Spot};
pub(crate) use items::first as first_item;
pub(crate) use tablet::{class, shown_class, widths, ONE_W};

/// Columns, not the stack of screens: pairing and what comes with it stays one page at any width.
pub(crate) fn wide(app: &Phone, w: f32) -> bool {
    class(w) > 1 && matches!(app.nav.top(), Screen::Home | Screen::Master(..) | Screen::Chat(_) | Screen::Item(..) | Screen::Mac(_) | Screen::Done(..)) && !app.macs.is_empty()
}

/// The pane whose question is on screen: the one the composer writes to, or in columns the chat one's.
pub(crate) fn read_pane(app: &Phone, width: f32) -> Option<Key> {
    if wide(app, width) { (app.shown_tab() == Tab::Masters).then(|| app.shown_pane()).flatten() } else { app.composer_key() }
}

/// Draws what is made for a whole window in the part of it that starts at `x` and is `w` wide. `typing`: the soft keyboard
/// pushes it; else only the home indicator does.
pub(crate) fn column(p: &mut P, x: f32, w: f32, typing: bool, draw: impl FnOnce(&mut P)) {
    let (full, insets) = (p.ui.viewport, p.ui.insets);
    p.ui.viewport.w = w;
    // the header under the window's own buttons steps aside: kit and headers read it here
    p.ui.insets.left = (crate::native::window_lead() - x).max(0.0);
    if !typing {
        p.ui.insets.bottom = p.ui.bar_inset();
    }
    let m = p.ui.snapshot();
    draw(p);
    p.ui.viewport = full;
    p.ui.insets = insets;
    if x != 0.0 {
        p.ui.shift_since(m, x);
    }
}

/// Where a header starts: `plain`, or past the window's own buttons.
pub(crate) fn lead(p: &P, plain: f32) -> f32 {
    if p.ui.insets.left > 0.0 { plain.max(p.ui.insets.left + 8.0) } else { plain }
}

/// The header of a list: the large title, or at two columns a bar with the button that opens the masters; the number is what
/// waits in other windows.
#[derive(Clone, Copy)]
pub(crate) enum Head {
    Large,
    Toggle(usize),
}

/// The bar of the first of two columns: the sidebar button, a title and a line under it, `right` kept free at the end.
pub(crate) fn toggle_bar(p: &mut P, r: Rect, title: &str, sub: &str, badge: usize, right: f32) -> f32 {
    let c = p.c;
    let bx = r.x + lead(p, 10.0);
    p.fill(bx, r.y + 8.0, 36.0, 36.0, 10.0, c.raised);
    p.ic("sidebar", bx + 8.0, r.y + 16.0, 20.0, c.fg);
    p.hit(bx - 4.0, r.y + 4.0, 44.0, 44.0, "Masters", Action::Sidebar);
    if badge > 0 {
        p.dot(bx + 25.0, r.y + 1.0, 17.0, c.badge);
        p.t(&badge.min(99).to_string(), bx + 25.0, r.y + 1.8, 17.0, 11.0, true, 0xFFFFFFFF, C);
    }
    let x = bx + 46.0;
    p.t(title, x, r.y + 5.0, r.right() - x - right - 8.0, 17.0, true, c.fg, L);
    p.t(sub, x, r.y + 27.0, r.right() - x - right - 8.0, 13.0, false, c.dim, L);
    p.fill(r.x, r.y + 52.0, r.w, 1.0, 0.0, c.line);
    53.0
}

/// The bar that says it is the demo.
pub(crate) fn demo(p: &mut P, x: f32, y: f32, w: f32) {
    let c = p.c;
    p.boxed(x, y, w, 52.0, 16.0, c.answer, c.answer_line);
    p.t("Demo", x + 16.0, y + 8.0, w - 180.0, 14.0, true, c.fg, L);
    // a narrow column has no room for all of it beside the two buttons
    let note = if measure("Nothing here is real", 12.5, false) <= w - 200.0 { "Nothing here is real" } else { "Not real" };
    p.t(note, x + 16.0, y + 27.0, (w - 200.0).max(0.0), 12.5, false, c.dim, L);
    p.fill(x + w - 116.0, y + 9.0, 102.0, 34.0, 10.0, c.fg);
    p.t("Pair a Mac", x + w - 116.0, y + 17.0, 102.0, 13.0, true, c.bg, C);
    p.hit(x + w - 116.0, y + 4.0, 102.0, 44.0, "Pair a Mac", Action::Pair);
    p.t("Leave", x + w - 184.0, y + 17.0, 56.0, 13.0, true, c.cyan, C);
    p.hit(x + w - 184.0, y + 4.0, 56.0, 44.0, "Leave the demo", Action::LeaveSample);
    hold_swipes(p, "demo-bar", Rect::new(x, y, w, 52.0));
}

/// A screen with nothing that scrolls, in a window lower than any phone: the page scrolls.
const PAGE_H: f32 = 640.0;

fn page(p: &mut P, screen: &Screen, draw: impl FnOnce(&mut P)) {
    let v = p.ui.viewport;
    let fixed = matches!(screen, Screen::Pairing | Screen::Paired(_) | Screen::PairFail(_) | Screen::Consent | Screen::Update(_) | Screen::Mac(_));
    if !fixed || v.h >= PAGE_H {
        return draw(p);
    }
    let c = p.c;
    p.ui.scroll_area("page", v, PAGE_H, |ui, rect| {
        let (view, insets) = (ui.viewport, ui.insets);
        ui.viewport.h = rect.y + PAGE_H;
        ui.insets.top = rect.y + insets.top;
        draw(&mut P { ui, c, draw: true });
        ui.viewport = view;
        ui.insets = insets;
    });
}

pub fn view(app: &Phone, ui: &mut Ui<Action>) {
    next_frame();
    let v = ui.viewport;
    app.screen_size.set((v.w, v.h));
    // only a ring or a card drawn now asks for its numbers
    app.usage_seen.borrow_mut().clear();
    let dark = app.dark();
    let c = if dark { DARK } else { LIGHT };
    let mut p = P { ui, c, draw: true };
    p.fill(0.0, 0.0, v.w, v.h, 0.0, c.bg);
    // the width crossed a breakpoint: the next tick moves the navigation to it
    if class(v.w) != app.layout {
        let next = p.ui.now + 16;
        p.ui.animate_until(next);
    }
    let tablet = wide(app, v.w);
    let screens = p.ui.snapshot();
    if tablet {
        tablet::draw(app, &mut p);
    } else {
        // the stack draws through a closure of its own `Ui`, so the palette goes in by value
        app.nav.show(p.ui, |ui, screen| {
            let mut p = P { ui, c, draw: true };
            tablet::single(&mut p, screen, |p| {
                page(p, screen, |p| match screen {
                    Screen::Home => home::draw(app, p),
                    Screen::Master(mac, w) => master::draw(app, p, mac, w),
                    Screen::Chat(key) => chat::draw(app, p, key),
                    Screen::Pairing => pair::pairing(p, app.pairing_anywhere()),
                    Screen::Paired(mac) => pair::paired(app, p, mac),
                    Screen::PairFail(why) => pair::fail(p, *why, app.android),
                    Screen::Consent => pair::consent(p),
                    Screen::Update(mac) => pair::update(app, p, mac),
                    Screen::Mac(mac) => pair::mac(app, p, mac, true),
                    Screen::Item(mac, w, id) => item::draw(app, p, mac, w, id, true),
                    Screen::Done(mac, w, name) => ended::draw(app, p, mac, w, name),
                })
            });
        });
    }
    // under a sheet nothing is touched: no tap, and no swipe that would scroll what it covers
    if app.sheet.is_some() || app.viewer.is_some() || app.reader.is_some() {
        p.ui.inert_since(screens);
    }
    viewer(app, &mut p);
    reader::draw(app, &mut p);
    overlays(app, &mut p);
}

/// A thumbnail of the strip, and the space between two.
const THUMB: f32 = 52.0;
const THUMB_GAP: f32 = 6.0;
const THUMB_ROUND: f32 = 10.0;
/// The scroll area of the thumbnails.
const GALLERY: &str = "gallery";

/// A picture of the chat, full screen: pinch or tap to zoom, drag to look around; fitted, a swipe goes to the next one of its turn, and
/// the strip below shows them all.
fn viewer(app: &Phone, p: &mut P) {
    let Some(v) = &app.viewer else { return };
    let (screen, insets) = (p.ui.viewport, p.ui.insets);
    let shots = app.gallery();
    let Some(at) = shots.iter().position(|(_, s)| s.of() == v.of) else { return };
    let strip = if shots.len() > 1 { THUMB + 24.0 + insets.bottom } else { 0.0 };
    let over = screen.h - strip;
    // fitted, the picture is inside the safe area; zoomed, it is drawn past it, over all that the strip leaves
    let safe = Rect::new(insets.left, insets.top, screen.w - insets.left - insets.right, screen.h - insets.top - strip.max(insets.bottom));
    v.area.set((safe.w, safe.h));
    p.fill(0.0, 0.0, screen.w, screen.h, 0.0, 0xFF000000);

    let pulled = v.offset(app.now);
    if let Some(until) = v.slides_until().filter(|until| *until > app.now) {
        p.ui.animate_until(until);
    }
    for k in at.saturating_sub(1)..(at + 2).min(shots.len()) {
        let off = (k as f32 - at as f32) * (screen.w + pictures::PAGE_GAP) + pulled;
        if off.abs() < screen.w {
            picture(app, p, v, &shots[k], k == at, safe, off);
        }
    }
    p.hit(0.0, 0.0, screen.w, over, "Zoom the picture", Action::ZoomPic);
    p.ui.gesture("viewer", Rect::new(0.0, 0.0, screen.w, over), Kinds::DRAG | Kinds::PINCH);
    if strip > 0.0 {
        // a zoomed picture ends where the strip begins
        p.fill(0.0, over, screen.w, strip, 0.0, 0xFF000000);
        thumbnails(app, p, v, &shots, at, Rect::new(safe.x, over + 12.0, safe.w, THUMB));
    }
    let (bx, by) = (safe.right() - 52.0, safe.y + 6.0);
    p.fill(bx, by, 40.0, 40.0, 20.0, 0xB0303030);
    p.ic("x", bx + 9.0, by + 9.0, 22.0, 0xFFFFFFFF);
    p.hit(bx - 4.0, by - 4.0, 48.0, 48.0, "Close the picture", Action::ClosePic);
    let sx = bx - 48.0;
    p.fill(sx, by, 40.0, 40.0, 20.0, 0xB0303030);
    p.ic("save", sx + 9.0, by + 9.0, 22.0, 0xFFFFFFFF);
    p.hit(sx - 4.0, by - 4.0, 48.0, 48.0, "Save the picture", Action::SavePic);
}

/// One picture of the set, `off` points aside of the middle. One that is not here yet is asked for, and says so meanwhile.
fn picture(app: &Phone, p: &mut P, v: &pictures::Viewer, (entry, shot): &chat::Shot, current: bool, safe: Rect, off: f32) {
    let c = p.c;
    match app.drawn(&v.key, shot) {
        Some((name, size)) => {
            let fitted = pictures::Viewer::new(v.key.clone(), *entry, String::new());
            let (x, y, w, h) = if current { v } else { &fitted }.rect(size, (safe.w, safe.h));
            p.ui.sprite(name, Rect::new(safe.x + x + off, safe.y + y, w, h));
        }
        None => {
            let (x, y) = (safe.x + safe.w / 2.0 + off, safe.y + safe.h / 2.0);
            p.ic("image", x - 16.0, y - 30.0, 32.0, c.faint);
            p.t(if shot.gone { "Not available" } else { "Loading…" }, x - 90.0, y + 10.0, 180.0, 14.0, false, 0xFFB0B0B0, C);
            if !shot.gone && shot.name.is_none() {
                app.want_picture(p.ui, *entry, shot.id);
            }
        }
    }
}

/// The strip of the set under the picture: the one shown is bright and kept in the middle.
fn thumbnails(app: &Phone, p: &mut P, v: &pictures::Viewer, shots: &[chat::Shot], at: usize, row: Rect) {
    let c = p.c;
    let w = row.w;
    let step = THUMB + THUMB_GAP;
    // room on both sides, so that the first and the last can be in the middle too
    let content = (shots.len() - 1) as f32 * step + w;
    if v.follow.replace(false) {
        let was = p.ui.scroll_offsets.get(GALLERY).copied().unwrap_or(0.0);
        p.ui.scroll_shifts.insert(GALLERY.into(), at as f32 * step - was);
        p.ui.animate_until(app.now + 100);
    }
    p.ui.hscroll_area_bare(GALLERY, row, content, |ui, rect| {
        let mut p = P { ui, c, draw: true };
        for (i, (entry, shot)) in shots.iter().enumerate() {
            let x = rect.x + (w - THUMB) / 2.0 + i as f32 * step;
            if x + THUMB < row.x || x > row.right() {
                continue;
            }
            let r = Rect::new(x, rect.y, THUMB, THUMB);
            match shot.name.as_ref().and_then(|n| Some((n, *app.pictures.get(n)?))).filter(|(_, s)| s.0 > 0) {
                // the middle square of it, dimmed unless it is the one shown
                Some((name, (pw, ph))) => {
                    let side = pw.min(ph);
                    let src = Some([((pw - side) / 2) as f32, ((ph - side) / 2) as f32, side as f32, side as f32]);
                    let tint = (i != at).then_some(0x66FF_FFFF);
                    p.ui.sprite_with(name, r, SpriteOpts { src, tint, ..Default::default() });
                }
                None => {
                    p.fill(x, rect.y, THUMB, THUMB, THUMB_ROUND, if i == at { 0xFF505050 } else { 0xFF262626 });
                    p.ic("image", x + THUMB / 2.0 - 10.0, rect.y + THUMB / 2.0 - 10.0, 20.0, 0xFFB0B0B0);
                    if !shot.gone && shot.name.is_none() {
                        app.want_picture(p.ui, *entry, shot.id);
                    }
                }
            }
            round_corners(&mut p, r, THUMB_ROUND, 0xFF000000);
            p.hit(x - THUMB_GAP / 2.0, rect.y, step, THUMB, &format!("Picture {} of {}", i + 1, shots.len()), Action::GoPic(i));
        }
    });
}

/// Paints what lies outside the rounded corners of `r` with the background's colour: the canvas clips to rectangles only.
fn round_corners(p: &mut P, r: Rect, radius: f32, color: u32) {
    let (l, t, rt, b) = (r.x, r.y, r.x + r.w, r.y + r.h);
    for (cx, cy, dx, dy) in [(l, t, 1.0, 1.0), (rt, t, -1.0, 1.0), (l, b, 1.0, -1.0), (rt, b, -1.0, -1.0)] {
        let mut points = vec![(cx - dx * 0.5, cy - dy * 0.5)];
        points.extend((0..=8).map(|n| {
            let a = (n as f32 * 90.0 / 8.0).to_radians();
            (cx + dx * radius * (1.0 - a.sin()), cy + dy * radius * (1.0 - a.cos()))
        }));
        p.ui.path(&points, PathOpts { closed: true, fill: color, stroke: 0, width: 0.0 });
    }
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
    let width = v.w.min(520.0);
    let left = (v.w - width) / 2.0;
    // in columns the first one draws it
    if app.sample_on() && matches!(app.nav.top(), Screen::Home) && !wide(app, v.w) {
        demo(p, left + 12.0, v.h - insets.bottom - TABS_H - 62.0, width - 24.0);
    }
    if let Some((_, title, body)) = &app.banner {
        // under the window's buttons, where they are
        let y = insets.top + if crate::native::window_lead() > left + 8.0 { 40.0 } else { 4.0 };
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
            let h = 56.0 + 3.0 * 56.0 + insets.bottom;
            let y = sheet(p, left, width, h);
            p.t("Add", left + 20.0, y + 18.0, 200.0, 17.0, true, c.fg, L);
            // an older Mac takes photos only, and the rows say so
            let files = app.composer_key().is_some_and(|k| app.file_limits(&k).is_some());
            row(p, left, y + 52.0, width, "image", if files { "Photos and videos" } else { "Attach photos" }, &crate::native::worded("From this phone, up to 4"), Action::AddPhoto);
            row(p, left, y + 108.0, width, "file", "Files", if files { "PDF, text, code, zip, audio and more" } else { "Needs a newer Master Agent on your Mac" }, Action::AddFile);
            row(p, left, y + 164.0, width, "slash", "Commands and skills", "Search what this pane can run", Action::Commands);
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
        Some(Sheet::Account(s)) => account::draw(app, p, s, left, width),
        Some(Sheet::Subscribe) => anywhere::sheet(app, p, left, width),
        Some(Sheet::Usage { mac, master }) => usage::draw(app, p, mac, master, left, width),
        Some(Sheet::Dictation) => dictation::show(app, p, left, width),
        None => {}
    }
}

/// A panel from the bottom over a dimmed screen; its top.
pub(super) fn sheet(p: &mut P, left: f32, width: f32, h: f32) -> f32 {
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
    let x = if back { r.x + lead(p, 8.0) + 32.0 } else { r.x + lead(p, 18.0) };
    if back {
        p.ic("left", x - 32.0, top + 14.0, 24.0, c.fg);
        p.hit(x - 40.0, top, 40.0, 52.0, "Back", Action::Back);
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
        7 => vec![Action::OpenMaster("sample-mbp".into(), "shop".into()), Action::Workers("sample-mbp".into(), "shop".into())],
        _ => vec![],
    };
    for s in steps {
        app.update(s, cx);
    }
}
