//! One open item: all of its words, where it belongs, and a way to ask its master about it.
use super::kit::*;
use crate::{Action, Phone};
use rustcanvas::text::wrap;
use rustcanvas::*;

/// `back`: a screen of its own, not the column beside the list.
pub fn draw(app: &Phone, p: &mut P, mac_id: &str, master: &str, id: &str, back: bool) {
    let c = p.c;
    let v = p.ui.viewport;
    let insets = p.ui.insets;
    let r = Rect::new(0.0, insets.top, v.w, v.h - insets.top);
    let mac = app.macs.iter().find(|m| m.saved.id == mac_id);
    let window = mac.and_then(|m| m.saved.masters.iter().find(|w| w.id == master));
    let item = window.and_then(|w| w.items.iter().find(|i| i.id == id));
    let (Some(mac), Some(window), Some(item)) = (mac, window, item) else {
        let top = super::nav(p, r, id, "Open item", c.dim, back, 0.0);
        p.para("This item is done or no longer listed.", 32.0, r.y + top + 40.0, v.w - 64.0, 15.0, false, c.faint, 3, C);
        return;
    };
    let top = super::nav(p, r, "Open item", &format!("{} · {}", window.name, mac.saved.name), c.dim, back, 0.0);
    let width = v.w.min(640.0);
    let (x, w) = ((v.w - width) / 2.0 + 16.0, width - 32.0);

    let kind = match item.kind.as_str() {
        "ask" => "Asks you",
        "wait" => "Waiting",
        "later" => "Later",
        other => other,
    };
    let text = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
    let rows: Vec<(&str, String)> = [("Item", item.id.clone()), ("Kind", kind.to_string()), ("Due", item.due.clone()), ("Since", item.since.clone()), ("Worker", text(&item.worker)), ("Master", window.name.clone()), ("Mac", mac.saved.name.clone())]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .collect();
    let text_h = text_height(&item.text, w);
    let facts_h = facts_height(&rows);
    let button = 52.0 + insets.bottom + 24.0;
    // `nav` returns its height
    let area = Rect::new(0.0, r.y + top, v.w, v.h - r.y - top - button);
    p.ui.scroll_area(&format!("item:{mac_id}/{master}/{id}"), area, text_h + facts_h + 40.0, |ui, rect| {
        let mut p = P { ui, c, draw: true };
        let y = rect.y + 12.0;
        text_box(&mut p, "item", &item.text, x, y, w);
        facts(&mut p, &rows, x, y + text_h + 12.0, w);
    });

    let by = v.h - insets.bottom - 64.0;
    p.fill(x, by, w, 52.0, 14.0, c.primary);
    p.t("Send to master", x, by + 16.0, w, 16.0, true, c.on_primary, C);
    p.hit(x, by, w, 52.0, "Send to master", Action::AskMaster(mac_id.to_string(), master.to_string(), id.to_string()));
}

pub(super) fn text_height(text: &str, w: f32) -> f32 {
    let lines: usize = text.split('\n').map(|l| wrap(l, w - 28.0, 16.0, false).len().max(1)).sum();
    lines as f32 * 23.2 + 24.0
}

/// All of `text` in a box, its line breaks kept; a long press selects it.
pub(super) fn text_box(p: &mut P, id: &str, text: &str, x: f32, y: f32, w: f32) {
    let c = p.c;
    let h = text_height(text, w);
    p.boxed(x, y, w, h, 14.0, c.surface, c.line);
    let mut at = y + 12.0;
    let m = p.ui.snapshot();
    for l in text.split('\n') {
        // an empty line keeps its room
        let parts = wrap(l, w - 28.0, 16.0, false);
        let n = parts.len().max(1);
        for (i, part) in parts.into_iter().enumerate() {
            p.text_raw(part, Rect::new(x + 14.0, at + i as f32 * 23.2, w - 28.0, 23.2), 16.0, false, c.fg, L);
        }
        at += n as f32 * 23.2;
    }
    p.ui.selectable_since(m, id, Rect::new(x, y, w, h), text);
}

pub(super) fn facts_height(rows: &[(&str, String)]) -> f32 {
    rows.len() as f32 * 36.0 + 8.0
}

/// Name and value, one row each.
pub(super) fn facts(p: &mut P, rows: &[(&str, String)], x: f32, y: f32, w: f32) {
    let c = p.c;
    p.boxed(x, y, w, facts_height(rows), 14.0, c.surface, c.line);
    for (n, (name, value)) in rows.iter().enumerate() {
        let y = y + 4.0 + n as f32 * 36.0;
        if n > 0 {
            p.fill(x + 14.0, y, w - 28.0, 1.0, 0.0, c.line);
        }
        p.t(name, x + 14.0, y + 9.0, 90.0, 14.0, false, c.dim, L);
        p.t(value, x + 104.0, y + 9.0, w - 118.0, 14.0, true, c.fg, R);
    }
}
