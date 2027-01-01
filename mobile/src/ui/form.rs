//! The card of claude's question tool: the question, its choices with what each means, the other questions of the call, a typed
//! answer and the way to send or cancel. Nothing of the Mac's screen.
use super::*;
use crate::model::{Form, FormRow};

/// The field of a typed answer, as the host names it.
pub(crate) fn field_id(key: &Key) -> String {
    format!("reply:{}", key.id())
}

const PAD: f32 = 12.0;
const BUTTON_H: f32 = 50.0;
const LINE: f32 = 21.0;

/// Whether `text` can go as the answer to `f`: not longer than the Mac can take; empty only to take out what a multiple choice holds.
pub(crate) fn sendable(f: &Form, text: &str) -> bool {
    let n = text.trim().chars().count();
    n <= f.longest() && (n > 0 || (f.multi && !f.text.is_empty()))
}

/// What heads the card: where in the call's questions this is.
pub(super) fn head(f: &Form) -> String {
    match f.at {
        _ if f.review => "Review your answers".into(),
        Some(at) if !f.tabs.is_empty() => format!("Question {} of {}", at + 1, f.tabs.len()),
        _ => "Question".into(),
    }
}

/// The card's content from `y` down; returns its height. `ask`: the id every tap names.
pub(super) fn draw(app: &Phone, p: &mut P, x: f32, y: f32, w: f32, key: &Key, ask: &Ask, f: &Form, can: bool) -> f32 {
    let c = p.c;
    let (lx, lw) = (x + PAD, w - 2.0 * PAD);
    let ink = if can { c.fg } else { c.faint };
    let typing = app.typed(key, &f.question);
    let mut at = y;
    if typing.is_none() && (!f.tabs.is_empty() || f.review) {
        at += tabs(p, lx, at, lw, ask, f, can);
    }
    at += p.para(&f.question, lx + 4.0, at, lw - 8.0, 16.0, true, c.fg, usize::MAX, L) + 10.0;

    if let Some(text) = typing {
        return at + field(p, lx, at, lw, key, ask, f, text, can) - y;
    }
    for a in &f.answers {
        at += p.para(&a.h, lx + 4.0, at, lw - 8.0, 12.5, true, c.dim, usize::MAX, L);
        at += p.para(&a.a, lx + 4.0, at, lw - 8.0, 15.0, false, c.fg, usize::MAX, L) + 8.0;
    }
    if f.multi {
        p.t("Pick any number", lx + 4.0, at - 4.0, lw, 12.5, false, c.dim, L);
        at += 18.0;
    }
    for (i, row) in f.rows.iter().enumerate() {
        let top = at;
        at += match row.kind.as_str() {
            "cancel" => secondary(p, lx, at, lw, "Cancel the question", can.then(|| Action::Answer(i, ask.id.clone()))),
            "next" => primary(p, lx, at, lw, "Next question", can.then(|| Action::Answer(i, ask.id.clone()))),
            "submit" => primary(p, lx, at, lw, "Submit", can.then(|| Action::Answer(i, ask.id.clone()))),
            _ if f.review && row.label == "Submit answers" => primary(p, lx, at, lw, "Submit answers", can.then(|| Action::Answer(i, ask.id.clone()))),
            _ if f.review => secondary(p, lx, at, lw, "Cancel the question", can.then(|| Action::Answer(i, ask.id.clone()))),
            "other" => {
                let typed = (!f.text.is_empty()).then_some(f.text.as_str());
                let other = FormRow { label: typed.map_or("Type something else", |t| t).into(), desc: typed.map_or(String::new(), |_| "Your own answer · tap to change".into()), ..row.clone() };
                choice(p, lx, at, lw, &other, f.multi, ink, can.then(|| Action::Other(ask.id.clone())))
            }
            _ => choice(p, lx, at, lw, row, f.multi, ink, can.then(|| Action::Answer(i, ask.id.clone()))),
        };
        if can && app.picked_choice(key, &ask.id) == Some(i) {
            // a row's own gap under it is not part of it
            let gap = if matches!(row.kind.as_str(), "cancel") || f.review && row.label != "Submit answers" { 0.0 } else { 8.0 };
            ring(p, lx, top, lw, at - top - gap);
        }
    }
    at - y
}

/// Round the choice the keyboard picked: Return answers with it.
pub(super) fn ring(p: &mut P, x: f32, y: f32, w: f32, h: f32) {
    let c = p.c;
    for (x, y, w, h) in [(x - 3.0, y - 3.0, w + 6.0, 2.5), (x - 3.0, y + h + 0.5, w + 6.0, 2.5), (x - 3.0, y - 3.0, 2.5, h + 6.0), (x + w + 0.5, y - 3.0, 2.5, h + 6.0)] {
        p.fill(x, y, w, h, 1.0, c.accent);
    }
}

/// The call's questions, ticked when answered; a tap goes to one. A Mac that cannot tell which is shown gets back and on instead.
fn tabs(p: &mut P, x: f32, y: f32, w: f32, ask: &Ask, f: &Form, can: bool) -> f32 {
    let c = p.c;
    const H: f32 = 32.0;
    let Some(now) = f.at else {
        let half = (w - 8.0) / 2.0;
        for (i, (label, by)) in [("‹ Previous", -1), ("Next ›", 1)].into_iter().enumerate() {
            let cx = x + i as f32 * (half + 8.0);
            p.fill(cx, y, half, H, 10.0, c.row);
            p.t(label, cx, y + 7.0, half, 13.5, true, if can { c.fg } else { c.faint }, C);
            if can {
                p.hit(cx, y, half, H, label, Action::Turn(by, ask.id.clone()));
            }
        }
        return H + 12.0;
    };
    let names = f.tabs.iter().map(|t| (if t.done { format!("✓ {}", t.h) } else { t.h.clone() }, t.h.clone()));
    let names: Vec<(String, String)> = names.chain((!f.tabs.is_empty()).then(|| ("Submit".to_string(), "Submit".to_string()))).collect();
    let (mut cx, mut cy) = (x, y);
    for (i, (shown, name)) in names.iter().enumerate() {
        let cw = (measure(shown, 13.0, true) + 22.0).min(w);
        if cx + cw > x + w && cx > x {
            (cx, cy) = (x, cy + H + 6.0);
        }
        if i == now {
            p.boxed(cx, cy, cw, H, 10.0, mix(c.accent, c.answer, 0.22), c.accent);
        } else {
            p.fill(cx, cy, cw, H, 10.0, c.row);
        }
        p.t(shown, cx, cy + 7.0, cw, 13.0, true, if i == now { c.fg } else { c.dim }, C);
        if can && i != now {
            p.hit(cx, cy, cw, H, &format!("Show {name}"), Action::Turn(i as isize - now as isize, ask.id.clone()));
        }
        cx += cw + 6.0;
    }
    if names.is_empty() {
        return 0.0;
    }
    cy + H + 12.0 - y
}

/// A choice: its mark, its name and all of what it means.
fn choice(p: &mut P, x: f32, y: f32, w: f32, row: &FormRow, multi: bool, ink: u32, tap: Option<Action>) -> f32 {
    let c = p.c;
    let tw = w - 52.0;
    let name = wrap(&row.label, tw, 15.0, true).len().max(1) as f32 * LINE;
    let desc = if row.desc.is_empty() { 0.0 } else { wrap(&row.desc, tw, 13.5, false).len().max(1) as f32 * 18.9 + 2.0 };
    let h = name + desc + 22.0;
    if row.on {
        p.boxed(x, y, w, h, 12.0, mix(c.accent, c.answer, 0.18), c.accent);
    } else {
        p.fill(x, y, w, h, 12.0, c.row);
    }
    // a box for any number, a circle for one
    let (mx, my) = (x + 12.0, y + 13.0);
    let radius = if multi { 5.0 } else { 9.0 };
    if row.on {
        p.fill(mx, my, 18.0, 18.0, radius, c.accent);
        p.ic("check", mx + 2.0, my + 2.0, 14.0, c.bg);
    } else {
        p.boxed(mx, my, 18.0, 18.0, radius, c.inset, c.line2);
    }
    p.para(&row.label, x + 40.0, y + 11.0, tw, 15.0, true, ink, usize::MAX, L);
    if desc > 0.0 {
        p.para(&row.desc, x + 40.0, y + 13.0 + name, tw, 13.5, false, c.dim, usize::MAX, L);
    }
    if let Some(action) = tap {
        p.hit(x, y, w, h, &row.label, action);
    }
    h + 8.0
}

fn primary(p: &mut P, x: f32, y: f32, w: f32, label: &str, tap: Option<Action>) -> f32 {
    let c = p.c;
    p.fill(x, y, w, BUTTON_H, 12.0, if tap.is_some() { c.primary } else { c.row });
    p.t(label, x, y + 15.0, w, 15.0, true, if tap.is_some() { c.on_primary } else { c.faint }, C);
    if let Some(action) = tap {
        p.hit(x, y, w, BUTTON_H, label, action);
    }
    BUTTON_H + 8.0
}

fn secondary(p: &mut P, x: f32, y: f32, w: f32, label: &str, tap: Option<Action>) -> f32 {
    let c = p.c;
    p.t(label, x, y + 11.0, w, 14.0, true, if tap.is_some() { c.dim } else { c.faint }, C);
    if let Some(action) = tap {
        p.hit(x, y, w, 44.0, label, action);
    }
    44.0
}

/// The typed answer in place of the choices: low enough to stay over the keyboard.
fn field(p: &mut P, x: f32, y: f32, w: f32, key: &Key, ask: &Ask, f: &Form, text: &str, can: bool) -> f32 {
    let c = p.c;
    let lines = wrap(text, w - 24.0, 16.0, false).len().clamp(1, 5);
    let h = lines as f32 * LINE + 26.0;
    p.boxed(x, y, w, h, 14.0, c.composer, c.line2);
    if p.draw {
        let style = AreaStyle { size: 16.0, line_h: LINE, pad_x: 4.0, pad_y: 13.0, max_lines: lines, color: c.fg, placeholder: c.faint };
        p.ui.text_area(&field_id(key), Rect::new(x + 8.0, y, w - 16.0, h), text, "Your answer", style);
    }
    let mut at = y + h + 8.0;
    let other = f.rows.iter().position(|r| r.kind == "other");
    let send = other.filter(|_| can && sendable(f, text)).map(|i| Action::Reply(i, ask.id.clone()));
    let n = text.trim().chars().count();
    let label = match f.multi {
        _ if n > f.longest() => format!("Too long: {n} of {} characters", f.longest()),
        true if n == 0 && !f.text.is_empty() => "Remove this answer".into(),
        true => "Add this answer".into(),
        false => "Send answer".into(),
    };
    at += primary(p, x, at, w, &label, send);
    at += secondary(p, x, at, w, "Back to the choices", Some(Action::Other(String::new())));
    at - y
}
