//! The account switch of a master: the Mac's saved commands with who each is signed in to. The Mac does the work and asks, as an
//! ordinary question, before anything is resumed.

use super::kit::{C, L, P};
use super::sheet;
use crate::model::AccountRow;
use crate::{Action, AccountSheet, Phone};
use rustcanvas::text::wrap;
use rustcanvas::*;

const ROW_H: f32 = 56.0;
const BUTTON_H: f32 = 52.0;

/// Why this one cannot be picked, or who it is.
fn under(r: &AccountRow) -> String {
    match r.state.as_str() {
        "current" => [r.email.as_str(), "in use"].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · "),
        "other" => r.email.clone(),
        "signed_out" => crate::native::worded("Not signed in: /login with it on the Mac"),
        "unsupported" => "Not supported".into(),
        _ => "Did not say who it is signed in as".into(),
    }
}

pub(super) fn draw(app: &Phone, p: &mut P, s: &AccountSheet, left: f32, width: f32) {
    let v = p.ui.viewport;
    let c = p.c;
    let bottom = p.ui.insets.bottom;
    let text_w = width - 40.0;
    let lines = |t: &str| wrap(t, text_w, 13.5, false).len() as f32 * 19.0;
    let waiting = app.pane(&s.key).and_then(|(_, m, _)| m.account.as_ref()).and_then(|a| a.waiting.as_ref().map(|to| (to.clone(), a.busy.clone())));

    if let Some((to, busy)) = waiting {
        let text = if busy.is_empty() { format!("Switching to {to}…") } else { format!("Waiting for {} to finish, then switching to {to}. Nothing new is sent meanwhile.", busy.join(", ")) };
        let h = 58.0 + lines(&text) + 16.0 + BUTTON_H + 16.0 + bottom;
        let y = sheet(p, left, width, h);
        p.t("Account", left + 20.0, y + 18.0, 200.0, 17.0, true, c.fg, L);
        p.para(&text, left + 20.0, y + 52.0, text_w, 13.5, false, c.busy_t, 6, L);
        p.button("Cancel the switch", left + 16.0, y + 58.0 + lines(&text) + 10.0, width - 32.0, BUTTON_H, false, Action::CancelSwitch);
        return;
    }

    let intro = "The master opens again with the command you pick. You are asked before anything is resumed.";
    let head = 52.0 + lines(intro) + 10.0;
    let Some(list) = &s.list else {
        let text = s.error.clone().unwrap_or_else(|| "Asking each command who it is signed in to…".into());
        let y = sheet(p, left, width, head + lines(&text) + 40.0 + bottom);
        p.t("Account", left + 20.0, y + 18.0, 200.0, 17.0, true, c.fg, L);
        p.para(intro, left + 20.0, y + 46.0, text_w, 13.5, false, c.dim, 4, L);
        p.para(&text, left + 20.0, y + head + 8.0, text_w, 13.5, false, if s.error.is_some() { c.busy_t } else { c.fg }, 6, L);
        return;
    };

    let picked = s.pick.and_then(|n| list.get(n));
    let note = if !s.busy.is_empty() {
        Some((format!("Working now: {}. Switching closes their panes.", s.busy.join(", ")), c.busy_t))
    } else {
        s.error.clone().map(|e| (e, c.busy_t)).or_else(|| (picked.is_none()).then(|| (if list.iter().any(|r| r.state == "other") { "Pick an account.".to_string() } else { "No other account to switch to. Sign one in on the Mac.".to_string() }, c.dim)))
    };
    let note_h = note.as_ref().map_or(0.0, |(t, _)| lines(t) + 10.0);
    let buttons = if picked.is_none() { 0.0 } else if !s.busy.is_empty() && !s.sending { 2.0 * BUTTON_H + 10.0 } else { BUTTON_H };
    let fixed = head + note_h + buttons + 20.0 + bottom;
    let list_h = (list.len() as f32 * ROW_H).min(v.h - p.ui.insets.top - 24.0 - fixed);
    let y = sheet(p, left, width, fixed + list_h);
    p.t("Account", left + 20.0, y + 18.0, 200.0, 17.0, true, c.fg, L);
    p.para(intro, left + 20.0, y + 46.0, text_w, 13.5, false, c.dim, 4, L);

    let area = Rect::new(left, y + head, width, list_h);
    let body = |p: &mut P, mut y: f32| {
        for (i, r) in list.iter().enumerate() {
            let on = s.pick == Some(i);
            let can = r.state == "other";
            if on {
                p.fill(left + 10.0, y + 2.0, width - 20.0, ROW_H - 4.0, 12.0, c.raised);
            }
            let title = if r.plan.is_empty() { r.name.clone() } else { format!("{} · {}", r.name, r.plan) };
            let ink = if can || r.state == "current" { c.fg } else { c.faint };
            p.t(&title, left + 20.0, y + 9.0, width - 70.0, 15.0, true, ink, L);
            p.t(&under(r), left + 20.0, y + 31.0, width - 70.0, 12.5, false, if can { c.dim } else { c.faint }, L);
            if on {
                p.ic("check", left + width - 44.0, y + 18.0, 20.0, c.cyan);
            }
            if can {
                p.hit(left, y, width, ROW_H, &format!("{title}, {}", under(r)), Action::PickAccount(i));
            }
            y += ROW_H;
        }
    };
    let ink = p.c;
    p.ui.scroll_area_padded("accounts", area, 0.0, 0.0, list.len() as f32 * ROW_H, |ui, rect| {
        body(&mut P { ui, c: ink, draw: true }, rect.y);
    });

    let mut y = y + head + list_h + 8.0;
    if let Some((text, color)) = &note {
        p.para(text, left + 20.0, y, text_w, 13.5, false, *color, 6, L);
        y += note_h;
    }
    let Some(row) = picked else { return };
    let (x, w) = (left + 16.0, width - 32.0);
    if s.sending {
        p.boxed(x, y, w, BUTTON_H, 12.0, c.surface, c.line2);
        p.t("Switching…", x, y + 16.0, w, 16.0, true, c.dim, C);
    } else if s.busy.is_empty() {
        p.button(&format!("Switch to {}", row.name), x, y, w, BUTTON_H, true, Action::SwitchAccount(String::new()));
    } else {
        p.button("Wait for them, then switch", x, y, w, BUTTON_H, true, Action::SwitchAccount("wait".into()));
        p.button("Switch now (cuts them off)", x, y + BUTTON_H + 10.0, w, BUTTON_H, false, Action::SwitchAccount("cut".into()));
    }
}
