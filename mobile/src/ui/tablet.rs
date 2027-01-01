//! The columns of a wide window: the masters on the left, the chat in the middle and the workers of its window on the right
//! (the last two at medium width, with the masters as a sidebar over them). Only the width decides. Open items and Settings are a
//! list and what is picked in it: the masters, the list, the picked one.
use super::*;
use crate::Screen;

/// Two columns from this width, three from the next.
pub(crate) const TWO_W: f32 = 700.0;
pub(crate) const THREE_W: f32 = 1100.0;
/// The masters as a sidebar over two columns.
const OVER_W: f32 = 320.0;
/// The workers sidebar beside the chat.
const WORKERS_W: f32 = 320.0;

/// How many columns a window this wide has.
pub(crate) fn class(w: f32) -> u8 {
    if w >= THREE_W {
        3
    } else if w >= TWO_W {
        2
    } else {
        1
    }
}

/// The columns as drawn: three are two while the masters are put away.
pub(crate) fn shown_class(app: &Phone, w: f32) -> u8 {
    if app.masters_hidden { class(w).min(2) } else { class(w) }
}

/// The widths of the masters column and of the middle one (the list of Open items or Settings).
pub(crate) fn widths(w: f32) -> (f32, f32) {
    match class(w) {
        3 if w >= 1300.0 => (320.0, 360.0),
        3 => (300.0, 320.0),
        _ => (OVER_W, (w * 0.38).round().clamp(300.0, 340.0)),
    }
}

pub fn draw(app: &Phone, p: &mut P) {
    let v = p.ui.viewport;
    let c = p.c;
    let cls = shown_class(app, v.w);
    let three = cls == 3;
    let tab = app.shown_tab();
    let shown = (tab == Tab::Masters).then(|| app.shown_pane()).flatten();
    let window = app.shown_window();
    let screens = p.ui.snapshot();
    match tab {
        Tab::Masters => masters(app, p, three, shown.as_ref(), window.as_ref()),
        Tab::Items | Tab::Settings => {
            let (side, mid) = widths(v.w);
            let x_mid = if three { side + 1.0 } else { 0.0 };
            let x_det = x_mid + mid + 1.0;
            let det = v.w - x_det;
            p.fill(x_det, 0.0, det, v.h, 0.0, c.chat);
            if three {
                column(p, 0.0, side, false, |p| sidebar(app, p, window.as_ref()));
                p.fill(side, 0.0, 1.0, v.h, 0.0, c.line);
            }
            column(p, x_mid, mid, false, |p| middle(app, p, tab, window.as_ref(), !three));
            p.fill(x_mid + mid, 0.0, 1.0, v.h, 0.0, c.line);
            match tab {
                Tab::Items => match app.shown_item() {
                    Some((mac, w, id)) => reading(p, x_det, det, |p| item::draw(app, p, &mac, &w, &id, false)),
                    None => column(p, x_det, det, false, |p| pick(p, "Nothing open here.")),
                },
                _ => match app.shown_mac() {
                    Some(mac) => reading(p, x_det, det, |p| pair::mac(app, p, &mac, false)),
                    None => column(p, x_det, det, false, |p| pick(p, "Pair a Mac to see it here.")),
                },
            }
        }
    }
    if !three && app.sidebar {
        p.ui.inert_since(screens);
        p.fill(0.0, 0.0, v.w, v.h, 0.0, 0x99000000);
        p.hit(0.0, 0.0, v.w, v.h, "Close the sidebar", Action::Sidebar);
        hold_swipes(p, "scrim", Rect::new(OVER_W, 0.0, v.w - OVER_W, v.h));
        column(p, 0.0, OVER_W, false, |p| {
            let h = p.ui.viewport.h;
            p.ui.hit(Rect::new(0.0, 0.0, OVER_W, h), Action::Noop);
            sidebar(app, p, window.as_ref())
        });
        p.fill(OVER_W, 0.0, 1.0, v.h, 0.0, c.line2);
    }
}

/// The masters tab: [Masters | chat | Workers] at three columns, [chat | Workers] at two.
fn masters(app: &Phone, p: &mut P, three: bool, shown: Option<&Key>, window: Option<&(String, String)>) {
    let v = p.ui.viewport;
    let c = p.c;
    let (side, _) = widths(v.w);
    if three {
        column(p, 0.0, side, false, |p| sidebar(app, p, window));
        p.fill(side, 0.0, 1.0, v.h, 0.0, c.line);
    }
    let base_x = if three { side + 1.0 } else { 0.0 };
    let Some((mac, master)) = window else {
        // no window anywhere: the masters themselves say why
        let w = v.w - base_x;
        p.fill(base_x, 0.0, w, v.h, 0.0, c.bg);
        column(p, base_x, w, false, |p| {
            let r = whole(p);
            let bottom = p.ui.insets.bottom;
            home::masters(app, p, r, bottom, None, 0.0);
        });
        return;
    };
    let open = app.workers_open;
    let avail = v.w - base_x;
    let chat_w = if open { avail - WORKERS_W - 1.0 } else { avail };
    match app.nav.top() {
        // a worker of the Done section stands where the chat was, and Back returns to it
        Screen::Done(m, w, name) => reading(p, base_x, chat_w, |p| ended::draw(app, p, m, w, name)),
        _ => column(p, base_x, chat_w, true, |p| {
            let r = whole(p);
            match shown {
                Some(k) => chat::panel(app, p, r, k, true),
                None => pick(p, "Pick a pane to read it."),
            }
        }),
    }
    if open {
        let wx = base_x + chat_w + 1.0;
        p.fill(wx - 1.0, 0.0, 1.0, v.h, 0.0, c.line);
        column(p, wx, WORKERS_W, false, |p| master::column(app, p, mac, master));
    }
}

/// The column under the status bar.
fn whole(p: &P) -> Rect {
    let v = p.ui.viewport;
    Rect::new(0.0, p.ui.insets.top, v.w, v.h - p.ui.insets.top)
}

/// A page of text in the last column: no wider than it reads well.
fn reading(p: &mut P, x: f32, w: f32, draw: impl FnOnce(&mut P)) {
    let narrow = w.min(640.0);
    column(p, x + ((w - narrow) / 2.0).floor(), narrow, false, draw);
}

fn pick(p: &mut P, what: &str) {
    let v = p.ui.viewport;
    let c = p.c;
    p.t(what, 0.0, v.h / 2.0, v.w, 15.0, false, c.faint, C);
}

/// The list column of Open items and Settings: the first column of two, the middle one of three.
fn middle(app: &Phone, p: &mut P, tab: Tab, window: Option<&(String, String)>, toggle: bool) {
    let r = whole(p);
    let c = p.c;
    p.fill(0.0, 0.0, r.w, p.ui.viewport.h, 0.0, c.bg);
    // the demo bar ends the first column
    let demo_h = if toggle && app.sample_on() { 70.0 } else { 0.0 };
    let bottom = p.ui.insets.bottom + demo_h;
    let head = if toggle { Head::Toggle(app.asks_elsewhere(window)) } else { Head::Large };
    match tab {
        Tab::Items => {
            let picked = app.shown_item();
            items::draw(app, p, r, bottom, head, picked.as_ref().map(|(m, w, i)| (m.as_str(), w.as_str(), i.as_str())));
        }
        Tab::Settings => home::settings(app, p, r, bottom, head, app.shown_mac().as_deref()),
        Tab::Masters => {}
    }
    if demo_h > 0.0 {
        let y = p.ui.viewport.h - p.ui.insets.bottom - 60.0;
        demo(p, 10.0, y, r.w - 20.0);
    }
}

const NAV_H: f32 = 40.0;

/// The masters, and under them the three places.
fn sidebar(app: &Phone, p: &mut P, window: Option<&(String, String)>) {
    let v = p.ui.viewport;
    let c = p.c;
    let r = whole(p);
    p.fill(0.0, 0.0, v.w, v.h, 0.0, c.bg);
    let demo_h = if app.sample_on() { 60.0 } else { 0.0 };
    let foot = demo_h + 2.0 * NAV_H + 12.0 + p.ui.insets.bottom;
    let tab = app.shown_tab();
    let selected = window.filter(|_| tab == Tab::Masters).map(|(m, w)| (m.as_str(), w.as_str()));
    let hidden = home::masters(app, p, Rect::new(0.0, r.y, v.w, r.h - foot), 0.0, selected, NAV_H);
    let mut y = v.h - foot - if hidden { NAV_H } else { 0.0 };
    p.fill(0.0, y, v.w, 1.0, 0.0, c.line);
    y += 6.0;
    if app.sample_on() {
        demo(p, 10.0, y, v.w - 20.0);
        y += demo_h;
    }
    if hidden {
        let n = app.asks().len();
        place(p, y, "bell", "Needs you", false, Action::Needs);
        p.dot(v.w - 42.0, y + 10.0, 20.0, mix(c.alert, c.surface, 0.22));
        p.t(&n.to_string(), v.w - 42.0, y + 12.0, 20.0, 12.0, true, c.alert_t, C);
        y += NAV_H;
    }
    place(p, y, "items", "Open items", tab == Tab::Items, Action::Tab(Tab::Items));
    let open: usize = app.macs.iter().flat_map(|m| &m.saved.masters).map(|w| w.items.len()).sum();
    if open > 0 {
        p.t(&open.to_string(), v.w - 70.0, y + 11.0, 48.0, 13.0, false, c.faint, R);
    }
    y += NAV_H;
    place(p, y, "gear", "Settings", tab == Tab::Settings, Action::Tab(Tab::Settings));
}

fn place(p: &mut P, y: f32, icon: &str, label: &str, on: bool, a: Action) {
    let c = p.c;
    let w = p.ui.viewport.w;
    if on {
        p.fill(10.0, y, w - 20.0, NAV_H, 10.0, mix(c.accent, c.surface, 0.18));
    }
    p.ic(icon, 20.0, y + 10.0, 20.0, c.fg);
    p.t(label, 52.0, y + 10.0, w - 120.0, 15.0, on, c.fg, L);
    p.hit(10.0, y, w - 20.0, NAV_H, label, a);
}

/// The masters are one column at this width: what the stack shows is centred and no wider than this.
pub(crate) const ONE_W: f32 = 600.0;

/// A screen of the stack in one column.
pub(crate) fn single(p: &mut P, screen: &Screen, draw: impl FnOnce(&mut P)) {
    let v = p.ui.viewport;
    let w = v.w.min(ONE_W);
    let bg = if matches!(screen, Screen::Chat(_) | Screen::Item(..)) { p.c.chat } else { p.c.bg };
    p.fill(0.0, 0.0, v.w, v.h, 0.0, bg);
    column(p, ((v.w - w) / 2.0).floor(), w, true, draw);
}
