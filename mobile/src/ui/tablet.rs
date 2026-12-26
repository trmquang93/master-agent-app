//! A wide screen: masters, the workers of one, the chat of one pane, side by side.
use super::*;
use crate::{Key, Screen};

/// The column of the tabs.
pub(super) const LEFT_W: f32 = 330.0;

/// The window of the middle column, and the pane of the right one: the chat picked, or else the question that waits
/// longest in that window.
pub(super) fn picked(app: &Phone) -> (Option<(String, String)>, Option<Key>) {
    let chat = app.open_chat().cloned();
    let shown = chat.as_ref().map(|k| (k.mac.clone(), k.master.clone())).or_else(|| {
        app.nav.stack().iter().rev().find_map(|s| match s {
            Screen::Master(m, w) => Some((m.clone(), w.clone())),
            _ => None,
        })
    });
    // nothing picked yet: the first question, else the first window
    let shown = shown.or_else(|| app.asks().first().map(|(k, ..)| (k.mac.clone(), k.master.clone()))).or_else(|| app.macs.iter().find_map(|m| m.saved.masters.first().map(|w| (m.saved.id.clone(), w.id.clone()))));
    let key = chat.or_else(|| shown.as_ref().and_then(|(mac, w)| app.asks().into_iter().map(|x| x.0).find(|k| k.mac == *mac && k.master == *w)));
    (shown, key)
}

pub fn draw(app: &Phone, p: &mut P) {
    let v = p.ui.viewport;
    let c = p.c;
    let top = p.ui.insets.top;
    let (a, b) = (LEFT_W, 340.0);
    let chat = app.open_chat().cloned();
    let (shown, key) = picked(app);
    let height = v.h - top;
    let selected = shown.as_ref().map(|(m, w)| (m.as_str(), w.as_str()));
    let bottom = p.ui.insets.bottom + if app.sample_on() { 70.0 } else { 0.0 };
    match app.tab {
        Tab::Masters => home::masters(app, p, Rect::new(0.0, top, a, height), bottom, selected),
        Tab::Items => {
            items::draw(app, p, Rect::new(0.0, top, a, height), bottom);
            back_to_masters(p, a, top);
        }
        Tab::Settings => {
            home::settings(app, p, Rect::new(0.0, top, a, height), bottom);
            back_to_masters(p, a, top);
        }
    }
    p.fill(a, 0.0, 1.0, v.h, 0.0, c.line);
    let Some((mac, w)) = shown else { return };
    master::panel(app, p, Rect::new(a + 1.0, top, b - 1.0, height), &mac, &w, Some(chat.as_ref().map(|k| k.pane)));
    p.fill(a + b, 0.0, 1.0, v.h, 0.0, c.line);
    let right = Rect::new(a + b + 1.0, top, v.w - a - b - 1.0, height);
    match key {
        Some(k) => chat::panel(app, p, right, &k, true),
        None => {
            p.fill(right.x, 0.0, right.w, v.h, 0.0, c.chat);
            p.t("Pick a pane to read it.", right.x, v.h / 2.0, right.w, 15.0, false, c.faint, C);
        }
    }
}

fn back_to_masters(p: &mut P, w: f32, top: f32) {
    let c = p.c;
    p.t("Done", w - 70.0, top + 12.0, 54.0, 15.0, true, c.cyan, R);
    p.hit(w - 74.0, top, 66.0, 44.0, "Done", Action::Tab(Tab::Masters));
}
