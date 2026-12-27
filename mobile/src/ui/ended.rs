//! One worker of a master's Done section: all of its summary, and how and when it ended. A stopped worker's pane is gone from the
//! Mac, so this is all there is of it.
use super::item::{facts, facts_height, text_box, text_height};
use super::kit::*;
use super::{age, nav, wide};
use crate::{now_ms, Key, Phone};
use rustcanvas::text::wrap;
use rustcanvas::*;

pub fn draw(app: &Phone, p: &mut P, mac_id: &str, master: &str, name: &str) {
    let c = p.c;
    let v = p.ui.viewport;
    let insets = p.ui.insets;
    let r = Rect::new(0.0, insets.top, v.w, v.h - insets.top);
    let mac = app.mac(mac_id);
    let window = mac.and_then(|m| m.master(master));
    let done = window.and_then(|w| w.done.iter().find(|d| d.name == name));
    let (Some(mac), Some(window), Some(done)) = (mac, window, done) else {
        let top = nav(p, r, name, "Done worker", c.dim, true, 0.0);
        p.para("This worker is no longer in the Done list. The Mac keeps the last 10, and drops one that runs again.", 32.0, r.y + top + 40.0, v.w - 64.0, 15.0, false, c.faint, 4, C);
        return;
    };
    let top = nav(p, r, name, &format!("Done · {} · {}", window.name, mac.saved.name), c.dim, true, 0.0);
    // on a phone the master's screen, which led here, is behind Face ID: so is this, after the app was away
    let session = Key::new(mac_id, master, window.master_pane);
    // beside the list of workers it follows the list, which columns show without the check
    if !wide(app, app.screen_size.get().0) && app.locked(&session) {
        return super::chat::locked(p, r, &session, app.android);
    }
    let width = v.w.min(640.0);
    let (x, w) = ((v.w - width) / 2.0 + 16.0, width - 32.0);

    let how = match done.how.as_str() {
        "stopped" => "Stopped by the master",
        "ended" => "Ended by itself",
        other => other,
    };
    let when = match (done.ended_ms, age(now_ms().saturating_sub(done.ended_ms))) {
        (0, _) => String::new(),
        (_, a) if a == "now" => "Just now".into(),
        (_, a) => format!("{a} ago"),
    };
    let status = done.status.map(|s| s.to_string()).unwrap_or_default();
    let rows: Vec<(&str, String)> = [("How", how.to_string()), ("Exit status", status), ("Ended", when), ("Master", window.name.clone()), ("Mac", mac.saved.name.clone())]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .collect();
    let summary = done.summary.trim();
    let none = "No summary was kept for this worker.";
    let text = if summary.is_empty() { none } else { summary };
    let note = "Its chat and screen closed with it: this is all the Mac keeps of a stopped worker.";
    let note_h = wrap(note, w - 8.0, 13.0, false).len() as f32 * 18.2;

    let text_h = text_height(text, w);
    let content = 12.0 + 22.0 + text_h + 12.0 + facts_height(&rows) + 12.0 + note_h + insets.bottom + 24.0;
    // `nav` returns its height
    let area = Rect::new(0.0, r.y + top, v.w, v.h - r.y - top);
    p.ui.scroll_area(&format!("done:{mac_id}/{master}/{name}"), area, content, |ui, rect| {
        let mut p = P { ui, c, draw: true };
        let mut y = rect.y + 12.0;
        p.lane("Summary", "", x, y, w, false);
        y += 22.0;
        text_box(&mut p, "summary", text, x, y, w);
        y += text_h + 12.0;
        facts(&mut p, &rows, x, y, w);
        y += facts_height(&rows) + 12.0;
        p.para(note, x + 4.0, y, w - 8.0, 13.0, false, c.faint, 3, L);
    });
}
