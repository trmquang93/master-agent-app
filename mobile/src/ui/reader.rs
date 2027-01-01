//! A markdown file on the full screen, drawn as the chat draws an answer (`chat::markdown`).
use super::chat::markdown;
use super::kit::*;
use super::lead;
use super::sideways::Sideways;
use crate::{Action, Phone};
use rustcanvas::*;

const HEAD: f32 = 52.0;
/// The widest column of words that still reads well.
const WIDEST: f32 = 720.0;

pub(super) fn draw(app: &Phone, p: &mut P) {
    let Some(doc) = &app.reader else { return };
    let (c, v, insets) = (p.c, p.ui.viewport, p.ui.insets);
    p.fill(0.0, 0.0, v.w, v.h, 0.0, c.chat);
    let (x0, top) = (lead(p, 8.0), insets.top);
    // a phone on its side has its cutout at one end
    let (left, safe) = (insets.left, v.w - insets.left - insets.right);
    let end = v.w - insets.right;
    p.ic("x", x0 + 8.0, top + 14.0, 24.0, c.fg);
    p.hit(x0, top, 44.0, HEAD, "Close the file", Action::CloseDoc);
    p.t(&doc.name, x0 + 48.0, top + 16.0, (end - x0 - 136.0).max(0.0), 16.0, true, c.fg, L);
    p.t("Share", end - 76.0, top + 17.0, 60.0, 15.0, true, c.cyan, C);
    p.hit(end - 84.0, top, 84.0, HEAD, "Share the file", Action::ShareDoc);
    p.fill(0.0, top + HEAD, v.w, 1.0, 0.0, c.line);

    let area = Rect::new(0.0, top + HEAD + 1.0, v.w, v.h - top - HEAD - 1.0);
    let width = safe.min(WIDEST);
    let (x, w) = (left + (safe - width) / 2.0 + 16.0, width - 32.0);
    // web links alone: a path inside a file has no answer that names it
    let text = crate::links::prune(&doc.text, |_| false);
    let id = format!("doc:{}", doc.path);
    let h = markdown(&mut P { ui: p.ui, c, draw: false }, &text, x, 0.0, w, &mut Sideways::new(&app.slid, id.clone()));
    p.ui.scroll_area(&id, area, h + 28.0 + insets.bottom, |ui, rect| {
        let mut p = P { ui, c, draw: true };
        let y = rect.y + 14.0;
        let m = p.ui.snapshot();
        let mut wide = Sideways::new(&app.slid, id.clone());
        markdown(&mut p, &text, x, y, w, &mut wide);
        p.ui.selectable_since(m, &id, Rect::new(x, y, w, h), &doc.text);
        wide.draw(&mut p, area);
    });
}
