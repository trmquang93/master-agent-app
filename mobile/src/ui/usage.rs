//! The ring in a master's bar with the current session's percent (the week's, marked "wk", for an account with no 5-hour limit), and
//! the sheet it opens: every limit of the account that master runs under, when each resets and when they were read.

use super::kit::{mix, C, L, P, R};
use super::sheet;
use rustcanvas::text::wrap;
use crate::usage::{clock, resets, Limit, Usage};
use crate::{native::native, now_ms, Action, Mac, Net, Phone};
use rustcanvas::*;

pub(super) const RING_W: f32 = 40.0;
const CARD_H: f32 = 92.0;

/// The colour of a limit: the one claude grades it with.
fn ink(p: &P, l: &Limit, old: bool) -> u32 {
    if old {
        return p.c.faint;
    }
    match l.severity.as_deref() {
        None | Some("normal") => p.c.accent,
        Some("warning") => p.c.busy,
        _ => p.c.bad,
    }
}

fn arc(p: &mut P, cx: f32, cy: f32, r: f32, part: f32, color: u32) {
    if !p.draw || part <= 0.0 {
        return;
    }
    let steps = (48.0 * part).ceil() as usize;
    let points: Vec<(f32, f32)> = (0..=steps)
        .map(|i| {
            let a = (-90.0 + 360.0 * part * i as f32 / steps as f32).to_radians();
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect();
    p.ui.path(&points, PathOpts { closed: false, fill: 0, stroke: color, width: 3.0 });
}

/// The limit that is shown (`Report::headline`) as held for `master`, and whether it may be out of date. Asking is what has it read.
fn seen<'a>(app: &'a Phone, mac: &Mac, master: &str, now: u64) -> (Option<&'a Limit>, bool) {
    let key = (mac.saved.id.clone(), master.to_string());
    let report = app.usage.get(&key).and_then(|u| u.report.as_ref());
    app.usage_seen.borrow_mut().push(key);
    let old = mac.net != Net::Online || report.is_some_and(|r| r.stale(now));
    (report.and_then(|r| r.headline()).filter(|l| !l.over(now)), old)
}

/// What a master's card says of that limit, and its colour: a dash while there is no number.
pub(super) fn line(app: &Phone, p: &P, mac: &Mac, master: &str) -> (String, u32) {
    match seen(app, mac, master, now_ms()) {
        (Some(l), old) => (format!("{:.0}% {}", l.percent, if l.session() { "used" } else { "week" }), if old { p.c.faint } else if l.severity.as_deref().is_none_or(|s| s == "normal") { p.c.dim } else { ink(p, l, false) }),
        (None, _) => ("usage –".to_string(), p.c.faint),
    }
}

/// The ring, its left edge at `x`, in a bar that starts at `top`. Drawing it is what asks for the numbers.
pub(super) fn ring(app: &Phone, p: &mut P, x: f32, top: f32, mac: &Mac, master: &str) {
    if !p.draw {
        return;
    }
    let c = p.c;
    let now = now_ms();
    let (limit, old) = seen(app, mac, master, now);
    let (cx, cy, r) = (x + RING_W / 2.0, top + 26.0, 14.5);
    arc(p, cx, cy, r, 1.0, c.line2);
    let week = limit.is_some_and(|l| !l.session());
    let (text, label) = match limit {
        Some(l) => {
            let color = ink(p, l, old);
            arc(p, cx, cy, r, (l.percent / 100.0).clamp(0.0, 1.0), color);
            let n = format!("{:.0}", l.percent);
            let of = if week { "of the weekly limit used, no 5-hour limit reported" } else { "of the current session used" };
            (n.clone(), format!("Usage: {n}% {of}{}", if old { ", may be out of date" } else { "" }))
        }
        None => ("–".to_string(), "Usage: not available".to_string()),
    };
    let ink = if old || limit.is_none() { c.faint } else { c.fg };
    if week {
        // the week's number says so inside the ring, so it is not read as the 5-hour one
        p.t(&text, x, cy - 10.5, RING_W, 11.0, true, ink, C);
        p.t("wk", x, cy + 1.5, RING_W, 8.5, false, if old { c.faint } else { c.dim }, C);
    } else {
        p.t(&text, x, cy - 7.5, RING_W, 11.5, true, ink, C);
    }
    p.hit(x, top + 4.0, RING_W, 44.0, &label, Action::Usage(mac.saved.id.clone(), master.to_string()));
}

/// "Pro · Acme"
fn plan(u: &Usage) -> String {
    let Some(a) = &u.account else { return String::new() };
    let mut plan = a.plan.clone().unwrap_or_default();
    if let Some(first) = plan.get(..1) {
        plan = format!("{} plan", first.to_uppercase() + &plan[1..]);
    }
    let org = a.org.clone().filter(|o| !a.email.as_ref().is_some_and(|e| o.contains(e.as_str())));
    [Some(plan).filter(|p| !p.is_empty()), org].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

fn card(p: &mut P, l: &Limit, x: f32, y: f32, w: f32, old: bool, now: u64) {
    let c = p.c;
    p.boxed(x, y, w, CARD_H - 10.0, 16.0, c.raised, c.line);
    let over = l.over(now);
    let used = if over { "–".to_string() } else { format!("{:.0}% used", l.percent) };
    p.t(&l.name(), x + 16.0, y + 13.0, w - 130.0, 15.0, true, c.fg, L);
    p.t(&used, x + w - 116.0, y + 14.0, 100.0, 14.0, false, c.dim, R);
    let bar = w - 32.0;
    p.fill(x + 16.0, y + 40.0, bar, 8.0, 4.0, c.line2);
    if !over && l.percent > 0.0 {
        let color = ink(p, l, old);
        p.fill(x + 16.0, y + 40.0, (bar * (l.percent / 100.0).clamp(0.0, 1.0)).max(8.0), 8.0, 4.0, color);
    }
    let when = l.resets_at.map(|at| resets(at, now, native().utc_offset())).unwrap_or_default();
    p.t(&when, x + 16.0, y + 57.0, w - 32.0, 13.0, false, c.dim, L);
}

pub(super) fn draw(app: &Phone, p: &mut P, mac_id: &str, master_id: &str, left: f32, width: f32) {
    let v = p.ui.viewport;
    let c = p.c;
    let bottom = p.ui.insets.bottom;
    let now = now_ms();
    let empty = Usage::default();
    let u = app.usage.get(&(mac_id.to_string(), master_id.to_string())).unwrap_or(&empty);
    let mac = app.mac(mac_id);
    let online = mac.is_some_and(|m| m.net == Net::Online);
    let name = mac.map(|m| m.saved.name.clone()).unwrap_or_default();
    let master = mac.and_then(|m| m.master(master_id)).map(|w| w.name.clone()).unwrap_or_default();

    // who the numbers belong to
    let who = u.account.as_ref().and_then(|a| a.email.clone()).unwrap_or_else(|| if u.account.is_some() { "Account without an email".into() } else { "Account not known yet".into() });
    let folder = u.account.as_ref().map(|a| if a.folder.is_empty() { String::new() } else { format!(" · {}", a.folder) }).unwrap_or_default();
    // a window closed with the sheet open has no name left to give
    let used_by = if master.is_empty() { format!("Used on {name}{folder}") } else { format!("Used by {master} on {name}{folder}") };
    let plan = plan(u);

    // what is wrong, if anything: said, never left to look like a fresh read
    let mut warnings: Vec<String> = Vec::new();
    if !online {
        warnings.push(format!("{name} is not answering."));
    }
    if let Some(e) = &u.error {
        warnings.push(if u.report.is_some() { format!("Could not refresh: {e}") } else { e.clone() });
    }
    let old = !online || u.report.as_ref().is_some_and(|r| r.stale(now));
    if old && u.report.is_some() {
        warnings.push("These numbers may be out of date.".into());
    }
    if u.report.is_none() && warnings.is_empty() {
        warnings.push(if u.loading { "Reading from claude on the Mac…".into() } else { "Not read yet.".into() });
    }
    let text_w = width - 40.0;
    let warned: Vec<f32> = warnings.iter().map(|w| wrap(w, text_w, 13.5, false).len() as f32 * 19.0 + 6.0).collect();

    let (session, weekly): (Vec<&Limit>, Vec<&Limit>) = u.report.iter().flat_map(|r| &r.limits).partition(|l| l.session());
    // an account with no 5-hour limit: said where that limit would be, so the week is not taken for it
    let none = u.report.as_ref().filter(|r| r.session().is_none()).map(|r| {
        let ring = if r.headline().is_some() { " The ring shows the week, all models." } else { "" };
        wrap(&format!("claude reports none for this account.{ring}"), width - 64.0, 13.0, false)
    });
    let none_h = none.as_ref().map_or(0.0, |lines| 50.0 + lines.len() as f32 * 18.0);
    let cards_h = none_h + (session.len() + weekly.len()) as f32 * CARD_H + if weekly.is_empty() { 0.0 } else { 26.0 };
    let read = u.report.as_ref().map(|r| {
        let ago = super::age(now.saturating_sub(r.at));
        let ago = if ago == "now" { "just now".to_string() } else { format!("{ago} ago") };
        format!("Read {ago}, at {}{}", clock(r.at, native().utc_offset()), if u.loading { " · refreshing…" } else { "" })
    });
    let body_h = warned.iter().sum::<f32>() + cards_h + if read.is_some() { 24.0 } else { 0.0 };
    let head = 132.0;
    let list_h = body_h.min(v.h - p.ui.insets.top - 24.0 - head - bottom - 12.0);
    let y = sheet(p, left, width, head + list_h + 12.0 + bottom);

    p.t("Usage", left + 60.0, y + 18.0, width - 120.0, 17.0, true, c.fg, C);
    p.ic("x", left + 20.0, y + 18.0, 20.0, c.fg);
    p.hit(left + 8.0, y + 6.0, 44.0, 44.0, "Close usage", Action::CloseSheet);
    let can = online && !u.loading;
    p.ic("refresh", left + width - 42.0, y + 17.0, 22.0, if can { c.fg } else { c.faint });
    if can {
        p.hit(left + width - 52.0, y + 6.0, 44.0, 44.0, "Refresh usage", Action::RefreshUsage);
    }
    p.t(&who, left + 20.0, y + 58.0, width - 40.0, 15.0, true, c.fg, L);
    p.t(&plan, left + 20.0, y + 80.0, width - 40.0, 13.0, false, c.dim, L);
    p.t(&used_by, left + 20.0, y + if plan.is_empty() { 80.0 } else { 100.0 }, width - 40.0, 13.0, false, c.dim, L);

    let area = Rect::new(left, y + head, width, list_h);
    let body = |p: &mut P, mut y: f32| {
        for (w, h) in warnings.iter().zip(&warned) {
            p.para(w, left + 20.0, y, text_w, 13.5, false, if u.report.is_some() || u.error.is_some() { c.busy_t } else { c.dim }, 6, L);
            y += h;
        }
        if let Some(lines) = &none {
            p.boxed(left + 16.0, y, width - 32.0, none_h - 10.0, 16.0, c.raised, c.line);
            p.t("5-hour limit", left + 32.0, y + 13.0, width - 160.0, 15.0, true, c.fg, L);
            p.t("None reported", left + width - 148.0, y + 14.0, 116.0, 14.0, false, c.dim, R);
            for (i, line) in lines.iter().enumerate() {
                p.t(line, left + 32.0, y + 35.0 + i as f32 * 18.0, width - 64.0, 13.0, false, c.dim, L);
            }
            y += none_h;
        }
        for l in &session {
            card(p, l, left + 16.0, y, width - 32.0, old, now);
            y += CARD_H;
        }
        if !weekly.is_empty() {
            p.t("Weekly limits", left + 20.0, y + 2.0, width - 40.0, 13.0, true, c.dim, L);
            y += 26.0;
            for l in &weekly {
                card(p, l, left + 16.0, y, width - 32.0, old, now);
                y += CARD_H;
            }
        }
        if let Some(read) = &read {
            p.t(read, left + 20.0, y + 4.0, width - 40.0, 12.5, false, mix(c.dim, c.faint, 0.5), L);
        }
    };
    let pal = p.c;
    p.ui.scroll_area_padded("usage", area, 0.0, 0.0, body_h, |ui, rect| {
        body(&mut P { ui, c: pal, draw: true }, rect.y);
    });
}
