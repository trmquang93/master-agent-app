//! The window's events in the master's chat: one card each, two lines until it is opened.
use super::sideways::Sideways;
use super::*;
use crate::events::{Card, Tone};
use crate::model::Entry;

const LH: f32 = 20.0;

/// The start of `s` that fits `w`, cut at a space when there is one, and the rest.
fn split(s: &str, w: f32) -> (&str, &str) {
    let mut end = s.len();
    for (at, ch) in s.char_indices() {
        if measure(&s[..at + ch.len_utf8()], 14.0, false) > w && at > 0 {
            end = s[..at].rfind(' ').filter(|&k| k > 0).unwrap_or(at);
            break;
        }
    }
    (&s[..end], s[end..].trim_start())
}

/// Draws the cards of an entry; returns their height.
pub fn draw(app: &Phone, p: &mut P, e: &Entry, x: f32, y: f32, w: f32, wide: &mut Sideways) -> f32 {
    let mut at = y;
    for (n, card) in crate::events::parse(&e.text).iter().enumerate() {
        let id = format!("ev-{}-{}-{n}", e.o, e.i);
        at += one(p, card, id.clone(), app.expanded.contains(&id), x, at, w, wide) + 8.0;
    }
    (at - y - 8.0).max(0.0)
}

#[allow(clippy::too_many_arguments)]
fn one(p: &mut P, card: &Card, id: String, open: bool, x: f32, y: f32, w: f32, wide: &mut Sideways) -> f32 {
    let c = p.c;
    let (tx, tw) = (x + 38.0, w - 52.0);
    let text = crate::events::summary(&card.body);
    let lines = card_lines(if open { "" } else { &text }, tw, || {
        if open || text.is_empty() {
            return Vec::new();
        }
        let (first, rest) = split(&text, tw);
        let mut lines = vec![first.to_string()];
        if !rest.is_empty() {
            lines.push(fit(rest, tw, 14.0, false));
        }
        lines
    });
    let mut body = |p: &mut P, at: f32| -> f32 {
        if card.plain {
            // a command: as it is written
            p.para(&card.body.replace('\t', " "), x + 14.0, at, w - 28.0, 14.0, false, c.fg, 200, L)
        } else {
            super::chat::markdown(p, &crate::links::prune(&crate::events::readable(&card.body), |_| false), x + 14.0, at, w - 28.0, wide)
        }
    };
    let h = if open {
        let inner = body(&mut P { ui: p.ui, c, draw: false }, y + 40.0);
        40.0 + inner + 14.0
    } else {
        40.0 + lines.len() as f32 * LH + if lines.is_empty() { 0.0 } else { 6.0 }
    };
    p.boxed(x, y, w, h, 14.0, c.surface, c.line);
    let ink = match card.tone {
        Tone::Done => c.idle_t,
        Tone::Ask => c.alert_t,
        Tone::Bad => c.bad_t,
        Tone::Info => c.faint,
    };
    p.ic(card.icon, x + 13.0, y + 12.0, 17.0, ink);
    p.t(&card.title, tx, y + 11.0, w - 68.0, 15.0, true, c.fg, L);
    p.ic(if open { "down" } else { "right" }, x + w - 26.0, y + 14.0, 13.0, c.faint);
    if open {
        body(p, y + 40.0);
    } else {
        for (i, l) in lines.iter().enumerate() {
            p.t(l, tx, y + 36.0 + i as f32 * LH, tw, 14.0, false, c.dim, L);
        }
    }
    // open, only the title closes it: the links of the text are tapped themselves
    p.hit(x, y, w, if open { 40.0 } else { h }, &card.title, Action::Expand(id));
    h
}
