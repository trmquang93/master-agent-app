//! A pane's chat: what was said and done, then either the answer card or the composer.
use super::*;
use super::sideways::{Fixed, Row, Sideways};
use std::collections::HashSet;
use crate::model::{Entry, Master, Pane, Suggestion};
use crate::outbox::{Outgoing, Sent};
use crate::{now_ms, Chat, Key, Mac, Net};

pub fn scroll_id(key: &Key) -> String {
    format!("chat:{}/{}/{}", key.mac, key.master, key.pane)
}

fn field_id(key: &Key) -> String {
    format!("composer:{}/{}/{}", key.mac, key.master, key.pane)
}

pub fn draw(app: &Phone, p: &mut P, key: &Key) {
    let v = p.ui.viewport;
    let r = Rect::new(0.0, p.ui.insets.top, v.w, v.h - p.ui.insets.top);
    panel(app, p, r, key, false);
}

pub fn panel(app: &Phone, p: &mut P, r: Rect, key: &Key, tablet: bool) {
    let c = p.c;
    p.fill(r.x, r.y - p.ui.insets.top, r.w, r.h + p.ui.insets.top, 0.0, c.chat);
    let Some((mac, master, pane)) = app.pane(key) else {
        nav(p, r, "Gone", "This pane is closed", c.dim, !tablet, 0.0);
        return;
    };
    let is_master = pane.pane == master.master_pane;
    let (state, col) = if mac.net != Net::Online {
        ("Offline", c.busy_t)
    } else if pane.ask.is_some() {
        ("Needs you", c.alert_t)
    } else if !pane.alive() {
        ("Ended", c.faint)
    } else if pane.busy() {
        ("Working", c.busy_t)
    } else {
        ("Idle", c.idle_t)
    };
    // the master's chat wears the master's own header: its name, Mac and folder, the link's pill and the usage ring
    let (top0, ring_x) = if tablet {
        let cls = super::shown_class(app, app.screen_size.get().0);
        let sub = if is_master {
            if !pane.alive() {
                format!("Ended · {} · {}", mac.saved.name, fit_path(&master.path, f32::MAX, 12.0))
            } else {
                format!("{} · {}", mac.saved.name, fit_path(&master.path, f32::MAX, 12.0))
            }
        } else {
            format!("{state} · {} · {}", master.name, mac.saved.name)
        };
        let (title, sub_c) = if is_master { (master.name.as_str(), if pane.alive() { c.dim } else { c.faint }) } else { (pane.name.as_str(), col) };
        tablet_header(app, p, r, cls, mac, master, key, title, &sub, sub_c)
    } else if is_master {
        let (word, state, ms) = super::master::conn_of(mac);
        // a narrow phone keeps the word and the dot: with the round trip the folder under the name would be cut
        let rtt = if r.w < 420.0 { "" } else { ms.as_str() };
        let pill_w = measure(word, 12.0, true) + if rtt.is_empty() { 0.0 } else { measure(rtt, 12.0, false) + 5.0 } + 34.0;
        let right = pill_w + 8.0 + super::usage::RING_W;
        let sub = if !pane.alive() {
            format!("Ended · {} · {}", mac.saved.name, fit_path(&master.path, f32::MAX, 12.0))
        } else {
            format!("{} · {}", mac.saved.name, fit_path(&master.path, f32::MAX, 12.0))
        };
        let top = nav(p, r, &master.name, &sub, if pane.alive() { c.dim } else { c.faint }, true, right);
        p.conn(word, rtt, state, r.right() - 14.0, r.y + 13.0);
        (top, r.right() - 14.0 - pill_w - super::usage::RING_W)
    } else {
        let ring = super::usage::RING_W + 8.0;
        let top = nav(p, r, &pane.name, &format!("{state} · {} · {}", master.name, mac.saved.name), col, true, ring);
        (top, r.right() - ring)
    };
    // beside the columns the ring is what the bar knows before anything is opened; the session itself stays hidden
    if tablet {
        super::usage::ring(app, p, ring_x, r.y, mac, &key.master);
    }
    if app.locked() {
        return locked(p, r, key, app.android);
    }
    if !tablet {
        super::usage::ring(app, p, ring_x, r.y, mac, &key.master);
    }
    let mut under = top0;
    if is_master && !tablet {
        let sy = r.y + under + 10.0;
        let sh = super::master::strip(app, p, &key.mac, &key.master, r.x + 16.0, sy, r.w - 32.0);
        under += 10.0 + sh + 10.0;
    }
    let mut area_top = r.y + under;
    if is_master {
        if tablet {
            area_top += 10.0;
        }
        if mac.net != Net::Online {
            let bh = super::master::offline(p, r.x + 16.0, area_top, r.w - 32.0, mac);
            area_top += bh + 10.0;
        }
        if mac.upgrade.is_some() {
            let who = if mac.upgrade.as_deref() == Some("mac") { "master-agent on this Mac" } else { "This app" };
            let h = p.para(&format!("{who} is too old: you can read, not answer."), r.x + 20.0, area_top, r.w - 40.0, 13.0, false, c.busy_t, 3, L);
            area_top += h + 10.0;
        }
    }
    let top = area_top - r.y;
    let bottom_inset = p.ui.insets.bottom;
    // the message box and what is over it: no wider than they read well
    let cw = (r.w - 24.0).min(COMPOSER_W);
    let cx = r.x + ((r.w - cw) / 2.0).floor();
    let chat = app.chats.get(key);

    // the lower block first: it says how much room the chat has
    let height = if pane.ask.is_some() {
        answer_block(app, &mut P { ui: p.ui, c, draw: false }, r, 0.0, key, mac, master, pane, chat)
    } else {
        // the "/" list takes the key row's place over the message box, and its room from the chat: a swipe on it moves only it
        let above = slash_height(app, key, r.h - top).map_or(tool_height(pane, switchable(mac, master, pane)), |h| h + 8.0);
        composer_height(app, p, key, cw + 24.0) + above + 12.0 + bottom_inset
    };
    if let Some(ask) = pane.ask.as_ref().filter(|_| height > r.h - top) {
        // a window too low for the card: all of it scrolls under the header
        let area = Rect::new(r.x, r.y + top, r.w, r.h - top);
        p.ui.scroll_area(&format!("card:{}/{}", pane.pane, ask.content()), area, height, |ui, rect| {
            answer_block(app, &mut P { ui, c, draw: true }, r, rect.y, key, mac, master, pane, chat);
        });
        return;
    }
    let area = Rect::new(r.x, r.y + top, r.w, r.h - top - height);
    history(app, p, area, key, mac, pane, chat);
    let y = area.bottom();
    if pane.ask.is_some() {
        answer_block(app, p, r, y, key, mac, master, pane, chat);
    } else {
        let above = match slash_height(app, key, r.h - top) {
            Some(h) => {
                slash_list(app, p, cx, y + 6.0, cw, h);
                h + 8.0
            }
            None => {
                tool_row(app, p, key, cx, y + 4.0, cw);
                tool_height(pane, switchable(mac, master, pane))
            }
        };
        composer(app, p, key, cx, y + above, cw, "Message");
    }
}

/// The header of the chat column in a wide window: the sidebar button at two columns, the master's or the worker's name,
/// the Workers button that puts its sidebar away, the link's pill and the usage ring.
#[allow(clippy::too_many_arguments)]
fn tablet_header(app: &Phone, p: &mut P, r: Rect, cls: u8, mac: &Mac, master: &Master, key: &Key, title: &str, sub: &str, sub_c: u32) -> (f32, f32) {
    let c = p.c;
    let (word, state, ms) = super::master::conn_of(mac);
    let rtt = if r.w < 360.0 { "" } else { ms.as_str() };
    // at two columns a narrow chat column has no room for the pill: the ring and the Workers button stay
    let pill_w = if cls == 2 && r.w < 520.0 {
        0.0
    } else {
        measure(word, 12.0, true) + if rtt.is_empty() { 0.0 } else { measure(rtt, 12.0, false) + 5.0 } + 34.0
    };
    let asks = if mac.net != Net::Online { 0 } else { master.workers().filter(|x| x.alive() && x.ask.is_some()).count() };
    let tw = 9.0 + 16.0 + 6.0 + measure("Workers", 13.0, true) + 8.0 + if asks > 0 { 18.0 + 8.0 } else { 12.0 };
    let ring_x = r.right() - 14.0 - super::usage::RING_W;
    let pill_right = ring_x - 8.0;
    let t_right = (if pill_w > 0.0 { pill_right - pill_w - 8.0 } else { pill_right }) - 8.0;
    let t_left = t_right - tw;
    let x = if cls == 2 {
        let bx = r.x + lead(p, 10.0);
        p.fill(bx, r.y + 8.0, 36.0, 36.0, 10.0, c.raised);
        p.ic("sidebar", bx + 8.0, r.y + 16.0, 20.0, c.fg);
        p.hit(bx - 4.0, r.y + 4.0, 44.0, 44.0, "Masters", Action::Sidebar);
        bx + 46.0
    } else {
        r.x + lead(p, 18.0)
    };
    let room = (t_left - 8.0 - x).max(0.0);
    p.t(title, x, r.y + 5.0, room, 17.0, true, c.fg, L);
    p.t(sub, x, r.y + 27.0, room, 13.0, false, sub_c, L);
    // the Workers button: toggles the right sidebar; orange while it is put away and a worker waits
    let hot = !app.workers_open && asks > 0;
    let ty = r.y + 9.0;
    p.boxed(t_left, ty, tw, 36.0, 18.0, if hot { mix(c.alert, c.surface, 0.09) } else { c.surface }, if hot { mix(c.alert, c.line, 0.40) } else { c.line2 });
    p.ic("items", t_left + 9.0, ty + 10.0, 16.0, c.fg);
    p.t("Workers", t_left + 31.0, ty + 9.0, 70.0, 13.0, true, c.fg, L);
    if asks > 0 {
        p.dot(t_left + tw - 26.0, ty + 9.0, 18.0, c.alert);
        p.t(&asks.min(99).to_string(), t_left + tw - 26.0, ty + 9.5, 18.0, 11.0, true, 0xFFFFFFFF, C);
    }
    let label = if asks > 0 { format!("Workers, {asks} need you") } else { "Workers".to_string() };
    p.hit(t_left, ty, tw, 36.0, &label, Action::Workers(key.mac.clone(), key.master.clone()));
    p.fill(r.x, r.y + 52.0, r.w, 1.0, 0.0, c.line);
    if pill_w > 0.0 {
        p.conn(word, rtt, state, pill_right, r.y + 13.0);
    }
    (53.0, ring_x)
}

/// A session Face ID has not opened: nothing of it is drawn.
pub fn locked(p: &mut P, r: Rect, key: &Key, android: bool) {
    let c = p.c;
    let y = r.y + r.h * 0.34;
    p.ic(if android { "lock" } else { "face" }, r.x + r.w / 2.0 - 24.0, y, 48.0, c.dim);
    p.t("Locked", r.x, y + 68.0, r.w, 17.0, true, c.fg, C);
    let opens = if android { "Your screen lock opens this session." } else { "Face ID opens this session." };
    p.t(opens, r.x, y + 94.0, r.w, 14.0, false, c.dim, C);
    p.fill(r.x + r.w / 2.0 - 90.0, y + 130.0, 180.0, 46.0, 14.0, c.primary);
    p.t("Unlock", r.x + r.w / 2.0 - 90.0, y + 143.0, 180.0, 15.0, true, c.on_primary, C);
    p.hit(r.x + r.w / 2.0 - 90.0, y + 130.0, 180.0, 46.0, "Unlock", Action::Unlock(key.clone()));
}

/// The widest the messages, the message box and the answer card get.
const TEXT_W: f32 = 720.0;
const COMPOSER_W: f32 = 744.0;
const CARD_W: f32 = 600.0;
/// In a window lower than this the answer card is drawn tighter.
const LOW_H: f32 = 560.0;

/// Where a chat was at its last drawing: the width, the top block, how far into it the top edge was, and whether it rested at its end.
pub(crate) struct Spot {
    w: f32,
    block: String,
    into: f32,
    end: bool,
}

/// At another width the lines wrap anew: the same message stays at the top. A chat at its end stays at the end by itself.
fn keep_place(app: &Phone, p: &mut P, id: &str, area: Rect, w: f32, blocks: &[Block], heights: &[f32], content: f32) {
    let mut places = app.place.borrow_mut();
    let mut at = p.ui.scroll_offsets.get(id).copied().unwrap_or(0.0);
    if let Some(was) = places.get(id).filter(|was| was.w != w && !was.end) {
        if let Some(n) = blocks.iter().enumerate().position(|(n, b)| name(b, n) == was.block) {
            let top: f32 = heights[..n].iter().map(|h| h + 12.0).sum();
            let to = (top + was.into.min(heights[n])).clamp(0.0, (content - area.h).max(0.0));
            p.ui.scroll_shifts.insert(id.to_string(), to - at);
            p.ui.scroll_offsets.insert(id.to_string(), to);
            at = to;
        }
    }
    let mut top = 0.0;
    for (n, (b, h)) in blocks.iter().zip(heights).enumerate() {
        if top + h + 12.0 > at {
            places.insert(id.to_string(), Spot { w, block: name(b, n), into: at - top, end: at >= content - area.h - 1.0 });
            return;
        }
        top += h + 12.0;
    }
}

const SLASH_ROW: f32 = 48.0;

/// The height of the "/" list of this pane, if it is open: a few rows, fewer when the keyboard leaves little room.
pub fn slash_height(app: &Phone, key: &Key, room: f32) -> Option<f32> {
    let slash = app.slash.as_ref().filter(|s| s.key == *key && !s.dismissed)?;
    let query = crate::slash_query(app.drafts.get(key)?)?;
    let found = crate::fuzzy::rank(slash.all.iter().map(|c| &c.name[1..]), query).len();
    let fits = ((room - 190.0) / SLASH_ROW).floor().clamp(1.0, 5.0) as usize;
    Some(found.clamp(1, fits) as f32 * SLASH_ROW + 8.0)
}

/// The commands that match what was typed after the "/", best first, the typed letters marked.
pub fn slash_list(app: &Phone, p: &mut P, x: f32, y: f32, w: f32, h: f32) {
    let c = p.c;
    let Some(slash) = app.slash.as_ref() else { return };
    let Some(query) = app.drafts.get(&slash.key).and_then(|d| crate::slash_query(d)) else { return };
    let found = crate::fuzzy::rank(slash.all.iter().map(|c| &c.name[1..]), query);
    p.boxed(x, y, w, h, 16.0, c.surface, c.line2);
    if found.is_empty() {
        let why = if slash.loading { "Asking the Mac…" } else { "No command matches" };
        p.t(why, x + 16.0, y + 18.0, w - 32.0, 14.0, false, c.dim, L);
        return;
    }
    let area = Rect::new(x, y + 4.0, w, h - 8.0);
    p.ui.list("slash", area, SLASH_ROW, found.len(), |ui, i, r| {
        let mut p = P { ui, c, draw: true };
        let (n, at) = &found[i];
        let command = &slash.all[*n];
        let mut tx = r.x + 16.0;
        let mut run = String::new();
        let mut marked = false;
        // runs of typed and untyped letters; place 0 of the name is the "/"
        let letters: Vec<(char, bool)> = command.name.chars().enumerate().map(|(k, ch)| (ch, k > 0 && at.contains(&(k - 1)))).collect();
        for k in 0..=letters.len() {
            let next = letters.get(k);
            if next.is_none_or(|l| l.1 != marked) && !run.is_empty() {
                let rw = measure(&run, 15.0, true);
                p.t(&run, tx, r.y + 6.0, (r.right() - 12.0 - tx).max(0.0).min(rw + 1.0), 15.0, true, if marked { c.cyan } else { c.fg }, L);
                tx += rw;
                run.clear();
            }
            if let Some(&(ch, m)) = next {
                marked = m;
                run.push(ch);
            }
        }
        p.t(&command.desc, r.x + 16.0, r.y + 27.0, r.w - 32.0, 12.5, false, c.dim, L);
        p.hit(r.x, r.y, r.w, r.h, &command.name, Action::Pick(*n));
    });
}

// ---- history ---------------------------------------------------------------------------------------------------------------------------

enum Block<'a> {
    Older,
    User(&'a Entry),
    /// the window's events: a card each
    Events(&'a Entry),
    /// a message on its way, not in the transcript yet
    Outgoing(&'a Outgoing),
    Text(&'a Entry),
    Tools(Vec<(&'a Entry, Option<&'a Entry>)>),
    Plan(&'a Entry),
    Note(String, bool),
    /// the pictures of one turn, one row; true: those the person sent, in a row on their side
    Pics(Vec<&'a Entry>, bool),
    /// the files a message lists, under it; true: the person's
    Files(&'a Entry, bool),
    /// what claude suggests saying next, there until a double tap sends it or it goes
    Suggestion(&'a Suggestion),
}

/// `working`: what is on its way waits under all that happens meanwhile; else it stands where it was sent.
fn blocks<'a>(chat: &'a Chat, sent: &[&'a Outgoing], working: bool) -> Vec<Block<'a>> {
    let pinned = |o: &Outgoing| working && !o.settled;
    let here = |o: &Outgoing, e: &Entry| !pinned(o) && o.after == Some((e.o, e.i));
    let results: std::collections::HashMap<&str, &Entry> = chat.items.iter().filter(|e| e.k == "result").map(|e| (e.id.as_str(), e)).collect();
    let last_plan = chat.items.iter().rev().find(|e| e.k == "tool" && e.cat == "todo").map(|e| (e.o, e.i));
    let mut out = Vec::new();
    if chat.more {
        out.push(Block::Older);
    }
    let mut run: Vec<(&Entry, Option<&Entry>)> = Vec::new();
    fn flush<'a>(out: &mut Vec<Block<'a>>, run: &mut Vec<(&'a Entry, Option<&'a Entry>)>) {
        if !run.is_empty() {
            out.push(Block::Tools(std::mem::take(run)));
        }
    }
    // the entries whose pictures wait for their row: of the turn, and of the message the person just sent
    let (mut turn, mut own): (Vec<&Entry>, Vec<&Entry>) = (Vec::new(), Vec::new());
    fn row<'a>(out: &mut Vec<Block<'a>>, list: &mut Vec<&'a Entry>, mine: bool) {
        if !list.is_empty() {
            out.push(Block::Pics(std::mem::take(list), mine));
        }
    }
    // a turn runs from one prompt to the next; a record of a prompt may hold its pictures before its words
    let prompts: HashSet<u64> = chat.items.iter().filter(|e| e.k == "user").map(|e| e.o).collect();
    let mut prompt = None;
    for e in &chat.items {
        if prompts.contains(&e.o) && prompt != Some(e.o) {
            prompt = Some(e.o);
            flush(&mut out, &mut run);
            row(&mut out, &mut own, true);
            row(&mut out, &mut turn, false);
        }
        // a picture the person sent: with their words, on their side
        let mine = e.k == "note" && crate::pictures::stands_for_one(e) && (!own.is_empty() || prompts.contains(&e.o) || matches!(out.last(), Some(Block::User(_))));
        if !mine && own.first().is_some_and(|u| u.o != e.o) {
            row(&mut out, &mut own, true);
        }
        match e.k.as_str() {
            "tool" => {
                let result = results.get(e.id.as_str()).copied();
                if e.cat == "todo" {
                    if Some((e.o, e.i)) == last_plan {
                        flush(&mut out, &mut run);
                        out.push(Block::Plan(e));
                    }
                } else {
                    run.push((e, result));
                }
                // what a tool saw goes to the turn's row
                turn.extend(result.filter(|r| crate::pictures::stands_for_one(r)));
            }
            "user" => {
                flush(&mut out, &mut run);
                // files sent with no words are their cards alone
                let bare = !crate::files::listed(e).is_empty() && crate::files::words(e).is_empty();
                if !bare {
                    out.push(if crate::events::is_events(e.from.as_str(), &e.text) { Block::Events(e) } else { Block::User(e) });
                }
                if !crate::files::listed(e).is_empty() {
                    out.push(Block::Files(e, true));
                }
            }
            "assistant" => {
                flush(&mut out, &mut run);
                out.push(Block::Text(e));
                if !crate::files::listed(e).is_empty() {
                    out.push(Block::Files(e, false));
                }
                // the image files it names go to the turn's row
                if !crate::pictures::listed(e).is_empty() {
                    turn.push(e);
                }
            }
            "note" => {
                flush(&mut out, &mut run);
                if mine {
                    own.push(e);
                } else if crate::pictures::stands_for_one(e) {
                    turn.push(e);
                } else {
                    out.push(Block::Note(e.text.clone(), e.err));
                }
            }
            _ => {}
        }
        if sent.iter().any(|o| here(o, e)) {
            flush(&mut out, &mut run);
            row(&mut out, &mut own, true);
            row(&mut out, &mut turn, false);
            out.extend(sent.iter().copied().filter(|o| here(o, e)).map(Block::Outgoing));
        }
    }
    flush(&mut out, &mut run);
    row(&mut out, &mut own, true);
    row(&mut out, &mut turn, false);
    out.extend(sent.iter().copied().filter(|o| !chat.items.iter().any(|e| here(o, e))).map(Block::Outgoing));
    out
}

fn history(app: &Phone, p: &mut P, area: Rect, key: &Key, mac: &Mac, pane: &Pane, chat: Option<&Chat>) {
    let c = p.c;
    let id = scroll_id(key);
    let w = (area.w - 32.0).min(TEXT_W);
    let x = area.x + ((area.w - w) / 2.0).floor();
    let sent: Vec<&Outgoing> = app.outbox.iter().filter(|o| o.key == *key).collect();
    let empty: &str = match chat {
        _ if !pane.chat || !sent.is_empty() => "",
        Some(ch) if !ch.items.is_empty() => "",
        Some(ch) if ch.error.is_some() => ch.error.as_deref().unwrap_or(""),
        Some(ch) if ch.loading => "Loading…",
        _ if mac.net != Net::Online => "Its messages are not stored here. They load when the Mac answers.",
        _ => "No messages yet.",
    };
    if !empty.is_empty() {
        let m = p.ui.snapshot();
        let h = p.para(empty, x, area.y + 40.0, w, 15.0, false, c.faint, 4, C);
        p.ui.selectable_since(m, "empty", Rect::new(x, area.y + 40.0, w, h), empty);
        return;
    }
    let Some(chat) = chat else { return };
    if !pane.chat {
        // no transcript: the pane's screen
        let lh = 17.0;
        let content = chat.rows.len() as f32 * lh + 30.0;
        p.ui.follow_end(&id);
        p.ui.scroll_dismisses_keyboard(&id);
        p.ui.scroll_area(&id, area, content, |ui, rect| {
            let mut p = P { ui, c, draw: true };
            let m = p.ui.snapshot();
            let mut wide = Sideways::new(&app.slid, id.clone());
            let rows = chat.rows.iter().enumerate().map(|(i, row)| Row { dy: i as f32 * lh, text: row.clone(), size: 11.5, color: c.dim }).collect();
            wide.add(&mut p, Rect::new(x, rect.y + 12.0, w, chat.rows.len() as f32 * lh + 8.0), 0.0, c.chat, rows, Vec::new());
            p.ui.selectable_since(m, "screen", area, "");
            wide.draw(&mut p, area);
        });
        return;
    }
    let mut blocks = blocks(chat, &sent, pane.busy());
    blocks.extend(app.offered(key).map(Block::Suggestion));
    let measure_p = &mut P { ui: p.ui, c, draw: false };
    let heights: Vec<f32> = blocks.iter().map(|b| block(app, measure_p, b, x, 0.0, w, &mut Sideways::new(&app.slid, String::new()))).collect();
    let content = heights.iter().map(|h| h + 12.0).sum::<f32>() + 12.0;
    // older messages arrived above: how far down the old first line now is
    if let Some((k, entry)) = &app.anchor {
        if k == key {
            let has = |b: &Block| match b {
                Block::User(e) | Block::Events(e) => (e.o, e.i) == *entry,
                Block::Tools(run) => run.iter().any(|(e, _)| (e.o, e.i) == *entry),
                Block::Plan(e) => (e.o, e.i) == *entry,
                Block::Text(e) => (e.o, e.i) == *entry,
                _ => false,
            };
            if let Some(n) = blocks.iter().position(has) {
                let above: f32 = heights[..n].iter().map(|h| h + 12.0).sum();
                // it sat right under the "Load earlier" button (36 + 12)
                app.anchor_dy.set(Some(above - 48.0));
            }
        }
    }
    p.ui.follow_end(&id);
    p.ui.scroll_dismisses_keyboard(&id);
    keep_place(app, p, &id, area, w, &blocks, &heights, content);
    // what was just opened grows downward: a list resting at its end must not run after it. Just off the end, it stays.
    if app.opened.take() {
        p.ui.scroll_shifts.insert(id.clone(), -2.0);
    }
    app.pinned.replace(None);
    p.ui.scroll_area(&id, area, content, |ui, rect| {
        let mut p = P { ui, c, draw: true };
        let mut y = rect.y + 12.0;
        // the open group that began above the top edge: its title stays there
        let mut pinned = None;
        for (n, (b, h)) in blocks.iter().zip(&heights).enumerate() {
            if y + h >= area.y && y <= area.bottom() {
                let m = p.ui.snapshot();
                let mut wide = Sideways::new(&app.slid, format!("{}/{}", scroll_id(key), name(b, n)));
                block(app, &mut p, b, x, y, w, &mut wide);
                // a row of pictures swipes; there is nothing in it to select
                if !matches!(b, Block::Older | Block::Pics(..) | Block::Files(..) | Block::Suggestion(..)) {
                    let (id, source) = match b {
                        // the paths under a person's words are not drawn, so they are not what a selection is of
                        Block::User(e) if e.files.is_null() => (format!("said:{}-{}", e.o, e.i), e.text.as_str()),
                        Block::Text(e) => (format!("said:{}-{}", e.o, e.i), e.text.as_str()),
                        _ => (format!("block:{n}"), ""),
                    };
                    p.ui.selectable_since(m, &id, Rect::new(x, y, w, *h), source);
                }
                wide.draw(&mut p, area);
            }
            if let Block::Tools(run) = b {
                if y < area.y && y + h > area.y && app.expanded.contains(&group_id(run)) {
                    pinned = Some((run, y, *h));
                }
            }
            y += h + 12.0;
        }
        // last, so it lies over the rows and takes their taps; the end of its group pushes it out
        if let Some((run, top, h)) = pinned {
            let at = area.y.min(top + h - HEAD);
            app.pinned.replace(Some((group_id(run), area.y - top)));
            p.fill(x, at, w, HEAD, 0.0, c.chat);
            p.boxed(x, at, w, HEAD, 12.0, c.surface, c.line2);
            tool_head(&mut p, run, x, at, w, true);
        }
    });
}

/// A name a block keeps when older messages arrive above it.
fn name(b: &Block, n: usize) -> String {
    let e = match b {
        Block::User(e) | Block::Events(e) | Block::Text(e) | Block::Plan(e) => e,
        Block::Pics(list, mine) => return format!("pics{}-{}-{}", u8::from(*mine), list[0].o, list[0].i),
        Block::Files(e, _) => return format!("files{}-{}", e.o, e.i),
        Block::Tools(run) => run[0].0,
        _ => return n.to_string(),
    };
    format!("{}-{}", e.o, e.i)
}

/// Draws one block; returns its height.
fn block(app: &Phone, p: &mut P, b: &Block, x: f32, y: f32, w: f32, wide: &mut Sideways) -> f32 {
    let c = p.c;
    match b {
        Block::Older => {
            p.boxed(x + w / 2.0 - 110.0, y, 220.0, 36.0, 18.0, c.surface, c.line);
            p.t("Load earlier messages", x + w / 2.0 - 110.0, y + 9.0, 220.0, 13.0, true, c.dim, C);
            p.hit(x + w / 2.0 - 110.0, y, 220.0, 36.0, "Load earlier messages", Action::LoadOlder);
            36.0
        }
        // from another session: say whom
        Block::User(e) => bubble(p, &crate::files::words(e), e.from.as_str().filter(|f| !f.is_empty() && *f != "you"), x, y, w),
        Block::Files(e, mine) => file_cards(app, p, e, *mine, x, y, w),
        Block::Outgoing(o) => {
            let photos = match o.images.len() {
                0 => String::new(),
                1 => "1 photo".to_string(),
                n => format!("{n} photos"),
            };
            let mut with: Vec<String> = if photos.is_empty() { Vec::new() } else { vec![photos] };
            with.extend(o.files.iter().map(|f| format!("{} ({})", f.name, crate::files::size_words(f.size))));
            let with = with.join("\n+ ");
            let text = match (o.text.is_empty(), with.is_empty()) {
                (true, _) => with,
                (false, true) => o.text.clone(),
                (false, false) => format!("{}\n+ {with}", o.text),
            };
            let h = bubble(p, &text, None, x, y, w);
            if o.uploading.is_some() {
                let online = app.mac(&o.key.mac).is_some_and(|m| m.net == Net::Online);
                let done = crate::files::percent(&o.files);
                let note = if online { format!("Uploading {done}% · Cancel") } else { format!("Waiting for your Mac · {done}% · Cancel") };
                p.fill(x + w - 160.0, y + h + 4.0, 160.0, 3.0, 1.5, c.line2);
                p.fill(x + w - 160.0, y + h + 4.0, 1.6 * done as f32, 3.0, 1.5, c.primary);
                p.t(&note, x, y + h + 11.0, w, 12.0, false, c.faint, R);
                p.hit(x + w - 220.0, y + h, 220.0, 34.0, "Cancel the upload", Action::CancelUpload(o.rid));
                return h + 32.0;
            }
            let working = app.pane(&o.key).is_some_and(|(_, _, pane)| pane.busy());
            let note = match o.state {
                Sent::Sending => "Sending…",
                Sent::Delivered if working && !o.settled => "Sent. Claude reads it at its next step",
                Sent::Delivered => return h,
                Sent::Unsure => "Not confirmed. Tap to put it back",
            };
            let unsure = o.state == Sent::Unsure;
            p.t(note, x, y + h + 3.0, w, 12.0, false, if unsure { c.busy_t } else { c.faint }, R);
            if unsure {
                p.hit(x, y, w, h + 22.0, note, Action::Recall(o.rid));
            }
            h + 20.0
        }
        Block::Events(e) => super::events::draw(app, p, e, x, y, w, wide),
        Block::Text(e) => {
            let pictures = crate::pictures::listed(e);
            let files = crate::files::listed(e);
            let text = crate::links::prune(&e.text, |to| pictures.iter().any(|x| x.path == Some(to)) || files.iter().any(|f| f.written == to) || crate::paths::is_file(to));
            markdown(p, &linked(&text), x, y, w, wide)
        }
        Block::Tools(run) => tools(app, p, run, x, y, w, wide),
        Block::Plan(e) => plan(p, e, x, y, w),
        Block::Pics(list, mine) => pictures(app, p, list, *mine, x, y, w, &name(b, 0)),
        Block::Suggestion(s) => suggestion(app, p, s, x, y, w),
        Block::Note(text, err) => {
            let col = if *err { c.bad_t } else { c.faint };
            p.para(text, x, y, w, 13.0, false, col, 6, C)
        }
    }
}

/// The height of one file's card, and the room after it.
const CARD_H: f32 = 56.0;
const CARD_GAP: f32 = 8.0;

/// The files a message lists, one card each: a tap fetches it, if it is not here, and opens it.
fn file_cards(app: &Phone, p: &mut P, e: &Entry, mine: bool, x: f32, y: f32, w: f32) -> f32 {
    let c = p.c;
    let files = crate::files::listed(e);
    let cw = (w * 0.86).min(320.0);
    let cx = if mine { x + w - cw } else { x };
    let key = app.open_chat();
    for (n, f) in files.iter().enumerate() {
        let cy = y + n as f32 * (CARD_H + CARD_GAP);
        p.boxed(cx, cy, cw, CARD_H, 14.0, c.surface, c.line2);
        p.dot(cx + 10.0, cy + 10.0, 36.0, c.raised);
        let play = matches!(f.kind, "video" | "audio");
        p.ic(if play { "play" } else { "file" }, cx + 18.0, cy + 18.0, 20.0, c.cyan);
        p.t(f.name, cx + 56.0, cy + 9.0, cw - 68.0, 14.0, true, c.fg, L);
        let going = key.and_then(|k| app.downloading(k, f.id));
        let sub = match going {
            Some(d) if d.size > 0 => format!("Downloading {}% · tap to cancel", d.got * 100 / d.size),
            Some(_) => "Downloading… tap to cancel".to_string(),
            None => format!("{} · {} · {}", crate::files::kind_word(f.kind), crate::files::size_words(f.size), if play { "tap to play" } else { "tap to open" }),
        };
        p.t(&sub, cx + 56.0, cy + 31.0, cw - 68.0, 12.0, false, c.dim, L);
        if let Some(d) = going.filter(|d| d.size > 0) {
            p.fill(cx + 56.0, cy + CARD_H - 6.0, (cw - 68.0) * (d.got as f32 / d.size as f32), 2.5, 1.25, c.primary);
        }
        p.hit(cx, cy, cw, CARD_H, &format!("Open {}", f.name), Action::OpenFile(e.o, e.i, f.id.to_string()));
    }
    (files.len() as f32 * (CARD_H + CARD_GAP) - CARD_GAP).max(0.0)
}

/// What the person, or another session, said: a bubble on the right. Returns the height.
fn bubble(p: &mut P, text: &str, from: Option<&str>, x: f32, y: f32, w: f32) -> f32 {
    let c = p.c;
    let bw = w * 0.86;
    let said = bubble_lines(text, bw - 26.0);
    let (lines, tw) = (&said.0, said.1 + 28.0);
    let head = if from.is_some() { 18.0 } else { 0.0 };
    let bh = lines.len() as f32 * 22.4 + 18.0;
    if let Some(f) = from {
        p.t(&format!("from {f}"), x, y, w, 12.0, false, c.faint, R);
    }
    p.boxed(x + w - tw, y + head, tw, bh, 16.0, c.bubble, mix(c.fg, c.bubble, 0.05));
    for (i, l) in lines.iter().enumerate() {
        p.text_raw(l.clone(), Rect::new(x + w - tw + 13.0, y + head + 9.0 + i as f32 * 22.4, bw - 26.0, 22.4), 16.0, false, c.fg, L);
    }
    head + bh
}

/// The suggested prompt: where the person's next bubble would be, drawn as one that is not said yet. Returns the height.
fn suggestion(app: &Phone, p: &mut P, s: &Suggestion, x: f32, y: f32, w: f32) -> f32 {
    let c = p.c;
    let bw = w * 0.86;
    let said = bubble_lines(&s.text, bw - 26.0);
    let (lines, tw) = (&said.0, (said.1 + 28.0).max(48.0));
    let bh = lines.len() as f32 * 22.4 + 18.0;
    p.boxed(x + w - tw, y, tw, bh, 16.0, c.chat, mix(c.fg, c.chat, 0.35));
    for (i, l) in lines.iter().enumerate() {
        p.text_raw(l.clone(), Rect::new(x + w - tw + 13.0, y + 9.0 + i as f32 * 22.4, bw - 26.0, 22.4), 16.0, false, c.dim, L);
    }
    p.t("Double click to send", x, y + bh + 4.0, w, 12.0, false, c.faint, R);
    let h = bh + 22.0;
    if let Some(key) = app.open_chat() {
        // as wide as the longer of the two lines
        let hw = tw.max(150.0);
        p.hit(x + w - hw, y, hw, h.max(44.0), &format!("Suggestion: {}. Double click to send", s.text), Action::Suggestion(key.clone(), s.turn));
    }
    h
}

impl Phone {
    /// The Mac's suggestion as the chat offers it: only while a double tap could send it now, and nothing of the person's own is
    /// being written or on its way there.
    pub(crate) fn offered(&self, key: &Key) -> Option<&Suggestion> {
        let (_, _, pane) = self.pane(key)?;
        let s = pane.suggestion.as_ref().filter(|s| !s.text.is_empty())?;
        let writing = self.drafts.get(key).is_some_and(|d| !d.is_empty())
            || (!(self.photos.is_empty() && self.attached.is_empty()) && self.composer_key().as_ref() == Some(key));
        let done = self.answered_suggestion.get(key) == Some(s) || self.outbox.iter().any(|o| o.key == *key && !o.settled && o.state != Sent::Delivered);
        (blocked(self, key).is_none() && !pane.busy() && !writing && !done).then_some(s)
    }
}

/// A picture and the entry it is listed by.
pub(crate) type Shot<'a> = ((u64, u64), crate::pictures::Listed<'a>);

/// The pictures of one row, each once; a copy that has its bytes stands for one that does not. True: an entry stands for one the Mac did not send.
fn once<'a>(list: &[&'a Entry]) -> (Vec<Shot<'a>>, bool) {
    let mut shown: Vec<Shot> = Vec::new();
    let mut missing = false;
    for e in list {
        let listed = crate::pictures::listed(e);
        missing |= listed.is_empty();
        for new in listed {
            match shown.iter_mut().find(|(_, s)| (!new.id.is_empty() && s.id == new.id) || (new.d.is_some() && s.d == new.d)) {
                Some(s) if s.1.name.is_none() && new.name.is_some() => *s = ((e.o, e.i), new),
                Some(_) => {}
                None => shown.push(((e.o, e.i), new)),
            }
        }
    }
    (shown, missing)
}

/// The set the full screen swipes through: the pictures of the row that `entry`'s are in (those of one turn, or of one message of the
/// person's), less any the canvas cannot draw.
pub(crate) fn gallery<'a>(chat: &'a Chat, entry: (u64, u64), held: &std::collections::HashMap<String, (u32, u32)>) -> Vec<Shot<'a>> {
    let row = blocks(chat, &[], false).into_iter().find_map(|b| match b {
        Block::Pics(list, _) if list.iter().any(|e| (e.o, e.i) == entry) => Some(once(&list).0),
        _ => None,
    });
    let mut row = row.unwrap_or_default();
    row.retain(|(_, s)| s.name.as_ref().and_then(|n| held.get(n)) != Some(&(0, 0)));
    row
}

/// A place in a row: its width and height, and the picture in it with its drawn size (None: what the Mac did not send).
type Place<'a> = (f32, f32, Option<(crate::pictures::Listed<'a>, (f32, f32))>);

/// The height of a row of several pictures.
const ROW_H: f32 = 200.0;

/// The pictures of a turn, small, in one row that swipes sideways, each once: a tap opens one full screen. One picture alone is as large as
/// the chat lets it be. Those without their bytes are asked for as they come into view. Returns the height.
#[allow(clippy::too_many_arguments)]
fn pictures(app: &Phone, p: &mut P, list: &[&Entry], mine: bool, x: f32, y: f32, w: f32, id: &str) -> f32 {
    let c = p.c;
    let (most_w, most_h) = ((w * 0.78).min(320.0), 260.0);
    let (shown, mut missing) = once(list);
    let row = shown.len() + usize::from(missing) > 1;
    let mut boxes: Vec<Place> = Vec::new();
    for (_, s) in shown {
        let held = s.name.as_ref().and_then(|n| app.pictures.get(n)).copied();
        // the canvas could not draw it
        if held == Some((0, 0)) {
            missing = true;
            continue;
        }
        let (pw, ph) = held.or(Some(s.size).filter(|s| s.0 > 0 && s.1 > 0)).unwrap_or((4, 3));
        let (pw, ph) = (pw as f32, ph as f32);
        let tall = if row { ROW_H } else { most_h };
        let scale = (most_w / pw).min(tall / ph).min(1.0);
        let pic = (pw * scale, ph * scale);
        let size = if row { (pic.0.max(72.0), ROW_H) } else { (pic.0.max(44.0), pic.1.max(44.0)) };
        boxes.push((size.0, size.1, Some((s, pic))));
    }
    if missing || boxes.is_empty() {
        boxes.push((most_w.min(260.0), if boxes.is_empty() { 56.0 } else { ROW_H }, None));
    }
    let h = boxes.iter().map(|b| b.1).fold(0.0, f32::max) + 2.0;
    let total = boxes.iter().map(|b| b.0 + 2.0).sum::<f32>() + 8.0 * (boxes.len() - 1) as f32;
    if !p.draw {
        return h;
    }
    let screen = p.ui.viewport;
    let slid = total > w;
    let draw = |p: &mut P, left: f32| {
        let mut px = left;
        for (bw, bh, what) in &boxes {
            let (bx, bw, bh) = (px, *bw, *bh);
            px += bw + 10.0;
            // off the screen: nothing to draw, nothing to ask for
            if bx > screen.w * 1.5 || bx + bw < -screen.w * 0.5 {
                continue;
            }
            match what {
                Some((s, (pw, ph))) => {
                    p.boxed(bx, y, bw + 2.0, bh + 2.0, 4.0, c.surface, c.line2);
                    match &s.name {
                        Some(name) if app.pictures.contains_key(name) => {
                            p.ui.sprite(name, Rect::new(bx + 1.0 + (bw - pw) / 2.0, y + 1.0 + (bh - ph) / 2.0, *pw, *ph));
                            p.hit(bx, y, bw + 2.0, bh + 2.0, "Open the picture", Action::ViewPic(name.clone()));
                        }
                        _ => {
                            p.ic("image", bx + bw / 2.0 - 11.0, y + bh / 2.0 - 20.0, 24.0, c.faint);
                            let say = if s.gone { "Not available" } else { "Loading…" };
                            p.t(say, bx + 2.0, y + bh / 2.0 + 10.0, bw - 2.0, 12.0, false, c.faint, C);
                            if !s.gone && s.name.is_none() && y < screen.h && y + bh > 0.0 && bx < screen.w && bx + bw > 0.0 {
                                if let Some(e) = list.iter().find(|e| crate::pictures::listed(e).iter().any(|l| l.id == s.id)) {
                                    app.want_picture(p.ui, (e.o, e.i), s.id);
                                }
                            }
                        }
                    }
                }
                None => {
                    p.boxed(bx, y, bw + 2.0, bh, 12.0, c.surface, c.line);
                    p.ic("image", bx + 14.0, y + bh / 2.0 - 12.0, 24.0, c.faint);
                    p.t(&crate::native::worded("Picture not sent to this phone"), bx + 48.0, y + bh / 2.0 - 9.0, bw - 56.0, 13.0, false, c.faint, L);
                }
            }
        }
    };
    if slid {
        p.ui.hscroll_area_bare(id, Rect::new(x, y, w, h), total, |ui, rect| draw(&mut P { ui, c, draw: true }, rect.x));
    } else {
        draw(p, if mine { x + w - total } else { x });
    }
    h
}

pub(super) fn markdown(p: &mut P, s: &str, x: f32, y: f32, w: f32, wide: &mut Sideways) -> f32 {
    let c = p.c;
    let mut at = y;
    let mut para: Vec<&str> = Vec::new();
    let mut lines = s.lines().peekable();
    let flush = |p: &mut P, para: &mut Vec<&str>, at: &mut f32| {
        if !para.is_empty() {
            *at += p.rich(&para.join(" "), x, *at, w, 16.0, c.fg, false) + 8.0;
            para.clear();
        }
    };
    let mut mono_box = |p: &mut P, rows: &[&str], at: &mut f32| {
        let h = rows.len() as f32 * 17.0 + 20.0;
        p.boxed(x, *at, w, h, 10.0, c.inset, c.line);
        let rows = rows.iter().enumerate().map(|(i, r)| Row { dy: 9.0 + i as f32 * 17.0, text: r.to_string(), size: 12.0, color: c.fg }).collect();
        wide.add(p, Rect::new(x + 1.0, *at + 1.0, w - 2.0, h - 2.0), 9.0, c.inset, rows, Vec::new());
        *at += h + 8.0;
    };
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        if t.starts_with("```") {
            flush(p, &mut para, &mut at);
            let code: Vec<&str> = lines.by_ref().take_while(|l| !l.trim_start().starts_with("```")).collect();
            mono_box(p, &code, &mut at);
        } else if let Some(align) = lines.peek().and_then(|next| super::table::starts(line, next)) {
            flush(p, &mut para, &mut at);
            lines.next();
            let mut body = Vec::new();
            while lines.peek().is_some_and(|l| l.contains('|') && !l.trim_start().starts_with("```")) {
                body.extend(lines.next());
            }
            at += super::table::draw(p, line, &align, &body, x, at, w) + 8.0;
        } else if t.starts_with('|') {
            // pipes that make no table: as they are written
            flush(p, &mut para, &mut at);
            let mut rows = vec![line];
            while lines.peek().is_some_and(|l| l.trim_start().starts_with('|')) {
                rows.extend(lines.next());
            }
            mono_box(p, &rows, &mut at);
        } else if t.is_empty() {
            flush(p, &mut para, &mut at);
        } else if let Some(h) = t.strip_prefix("# ").or_else(|| t.strip_prefix("## ")).or_else(|| t.strip_prefix("### ")).or_else(|| t.strip_prefix("#### ")) {
            flush(p, &mut para, &mut at);
            at += p.rich(h, x, at + 2.0, w, 17.0, c.fg, true) + 8.0;
        } else {
            let indent = (line.len() - t.len()).min(8) as f32 * 4.0;
            let number = t.split_once(". ").filter(|(n, _)| !n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()));
            if let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
                flush(p, &mut para, &mut at);
                p.dot(x + indent + 4.0, at + 9.0, 5.0, c.dim);
                at += p.rich(item, x + indent + 16.0, at, w - indent - 16.0, 16.0, c.fg, false) + 4.0;
            } else if let Some((n, item)) = number {
                flush(p, &mut para, &mut at);
                p.t(&format!("{n}."), x + indent, at + 1.0, 24.0, 15.0, false, c.dim, L);
                at += p.rich(item, x + indent + 24.0, at, w - indent - 24.0, 16.0, c.fg, false) + 4.0;
            } else {
                para.push(t);
            }
        }
    }
    flush(p, &mut para, &mut at);
    (at - y - 8.0).max(0.0)
}

/// "Read 2 files", "ran 3 commands"
fn verb(cat: &str, n: usize, one: &str, running: bool, failed: bool) -> String {
    let (past, now, inf, noun) = match cat {
        "read" => ("Read", "Reading", "read", "file"),
        "edit" => ("Edited", "Editing", "edit", "file"),
        "search" => ("Searched", "Searching", "search", "time"),
        "list" => ("Listed", "Listing", "list", "folder"),
        "run" => ("Ran", "Running", "run", "command"),
        "fetch" => ("Fetched", "Fetching", "fetch", "page"),
        "web" => ("Searched the web", "Searching the web", "search the web", "time"),
        "agent" => ("Ran", "Running", "run", "agent"),
        "ask" => ("Asked you", "Asking you", "ask you", "time"),
        _ => ("Used", "Using", "use", "tool"),
    };
    let v = if failed { format!("Tried to {inf}") } else if running { now.to_string() } else { past.to_string() };
    if n == 1 && !one.is_empty() {
        format!("{v} {one}")
    } else {
        format!("{v} {n} {noun}{}", if n == 1 { "" } else { "s" })
    }
}

/// The height of the title row of a group of calls.
const HEAD: f32 = 42.0;

fn group_id(run: &[(&Entry, Option<&Entry>)]) -> String {
    format!("{}-{}", run[0].0.o, run[0].0.i)
}

/// The change a call made to a file, if it is an edit that did not fail.
fn diff_of<'a>(e: &'a Entry, r: Option<&'a Entry>) -> Option<&'a serde_json::Value> {
    if e.cat != "edit" || r.is_some_and(|r| r.err) {
        return None;
    }
    r.map(|r| &r.diff).filter(|d| d.is_object()).or(Some(&e.diff).filter(|d| d.is_object()))
}

/// The title of a group of calls: what was done, the lines edits added and removed, how it went. A tap opens or closes the group.
fn tool_head(p: &mut P, run: &[(&Entry, Option<&Entry>)], x: f32, y: f32, w: f32, open: bool) {
    let c = p.c;
    let mut cats: Vec<&str> = Vec::new();
    for (e, _) in run {
        if !cats.contains(&e.cat.as_str()) {
            cats.push(&e.cat);
        }
    }
    let words: Vec<String> = cats
        .iter()
        .map(|cat| {
            let of: Vec<_> = run.iter().filter(|(e, _)| e.cat == *cat).collect();
            let one = if of.len() == 1 { if of[0].0.target.is_empty() { &of[0].0.name } else { &of[0].0.target } } else { "" };
            verb(cat, of.len(), one, of.iter().any(|(_, r)| r.is_none()), of.iter().all(|(_, r)| r.is_some_and(|r| r.err)))
        })
        .collect();
    let mut first = words.first().cloned().unwrap_or_default();
    // one call alone: the verb stands out, what it acted on follows quietly
    let single = match run {
        [(e, _)] => Some(if e.target.is_empty() { &e.name } else { &e.target }).filter(|t| !t.is_empty() && first.ends_with(t.as_str())),
        _ => None,
    };
    if let Some(t) = single {
        first.truncate(first.len() - t.len());
        first.truncate(first.trim_end().len());
    }
    let rest = words[1..].iter().map(|s| {
        let mut ch = s.chars();
        ch.next().map(|f| f.to_lowercase().chain(ch).collect::<String>()).unwrap_or_default()
    });
    let rest = rest.collect::<Vec<_>>();
    let rest = match rest.len() {
        0 => single.cloned().unwrap_or_default(),
        1 => format!("and {}", rest[0]),
        _ => format!(", {}", rest.join(", ")),
    };
    let running = run.iter().any(|(_, r)| r.is_none());
    let failed = run.iter().any(|(_, r)| r.is_some_and(|r| r.err));

    p.ic(if open { "down" } else { "right" }, x + 10.0, y + 14.0, 14.0, c.faint);
    let diffs: Vec<_> = run.iter().filter_map(|(e, r)| diff_of(e, *r)).collect();
    // room for "+12 −3" at the right, kept only by a group that edited
    let counts = if diffs.is_empty() {
        0.0
    } else {
        let (add, del) = diffs.iter().fold((0, 0), |n, d| (n.0 + d["add"].as_u64().unwrap_or(0), n.1 + d["del"].as_u64().unwrap_or(0)));
        counts_of(p, add, del, x + w - 34.0, y + 12.2) + 8.0
    };
    let aw = measure(&first, 13.0, true).min(w - 70.0 - counts);
    p.t(&first, x + 32.0, y + 12.2, aw + 2.0, 13.0, true, c.fg, L);
    if !rest.is_empty() {
        p.t(&rest, x + 38.0 + aw, y + 12.2, (w - aw - 72.0 - counts).max(0.0), 13.0, false, c.dim, L);
    }
    if running {
        p.dot(x + w - 24.0, y + 17.0, 8.0, c.busy);
    } else if failed {
        p.ic("warn", x + w - 28.0, y + 13.0, 16.0, c.bad_t);
    } else {
        p.ic("check", x + w - 28.0, y + 13.0, 16.0, c.idle);
    }
    p.hit(x, y, w, HEAD, &format!("{first} {rest}"), Action::Expand(group_id(run)));
}

/// "+2 −1", ending at `right`; returns its width.
fn counts_of(p: &mut P, add: u64, del: u64, right: f32, y: f32) -> f32 {
    let c = p.c;
    let (add, del) = (format!("+{add}"), format!("−{del}"));
    let dw = measure(&del, 12.5, true) + 2.0;
    let aw = measure(&add, 12.5, true) + 2.0;
    p.t(&del, right - dw, y, dw, 12.5, true, c.del, R);
    p.t(&add, right - dw - 6.0 - aw, y, aw, 12.5, true, c.add, R);
    dw + 6.0 + aw
}

#[allow(clippy::too_many_arguments)]
fn tools(app: &Phone, p: &mut P, run: &[(&Entry, Option<&Entry>)], x: f32, y: f32, w: f32, wide: &mut Sideways) -> f32 {
    let c = p.c;
    let open = app.expanded.contains(&group_id(run));
    let mut h = HEAD;
    // the calls inside, when open: an edit shows its change whole, the others what was asked and what came back
    let mut inner: Vec<(Inside, f32)> = Vec::new();
    if open {
        for (e, r) in run {
            let (call, tall) = match diff_of(e, *r) {
                Some(d) => (Inside::Diff(d, &e.target), diff_h(d)),
                None => {
                    let what = e.input.as_str().filter(|s| !s.is_empty()).unwrap_or(if e.target.is_empty() { &e.name } else { &e.target });
                    let out: Vec<String> = r.map(|r| r.text.lines().take(8).map(String::from).collect()).unwrap_or_default();
                    let what: Vec<String> = what.lines().map(String::from).collect();
                    let tall = call_h(what.len(), out.len());
                    (Inside::Call(what, out, r.is_some_and(|r| r.err)), tall)
                }
            };
            h += tall;
            inner.push((call, tall));
        }
        h += 4.0;
    }
    p.boxed(x, y, w, h, 12.0, c.surface, c.line);
    // only words and a tap target: a measure needs neither
    if p.draw {
        tool_head(p, run, x, y, w, open);
    }
    let mut at = y + HEAD;
    for (call, tall) in inner {
        p.fill(x, at, w, 1.0, 0.0, c.line);
        match call {
            Inside::Diff(d, target) => diff(p, d, target, x, at, w, wide),
            Inside::Call(what, out, err) => {
                let under = what.len().max(1) as f32 * 17.0 + 5.0;
                let rows = what
                    .into_iter()
                    .enumerate()
                    .map(|(i, text)| Row { dy: 4.0 + i as f32 * 17.0, text, size: 12.0, color: c.fg })
                    .chain(out.into_iter().enumerate().map(|(i, text)| Row { dy: under + i as f32 * 16.0, text, size: 11.5, color: if err { c.bad_t } else { c.dim } }))
                    .collect();
                wide.add(p, Rect::new(x + 1.0, at + 1.0, w - 2.0, tall - 1.0), 11.0, c.surface, rows, Vec::new());
            }
        }
        at += tall;
    }
    h
}

/// A call inside an open group.
enum Inside<'a> {
    Call(Vec<String>, Vec<String>, bool),
    /// the change, and the file it was made to if the change does not say
    Diff(&'a serde_json::Value, &'a str),
}

/// The height of one call of an open run: what it was asked, what came back.
fn call_h(what: usize, out: usize) -> f32 {
    what.max(1) as f32 * 17.0 + out as f32 * 16.0 + 11.0
}

/// The most lines of one change that are drawn.
const DIFF_ROWS: usize = 400;

fn diff_h(d: &serde_json::Value) -> f32 {
    30.0 + d["rows"].as_array().map_or(0, |r| r.len().min(DIFF_ROWS)) as f32 * 20.0 + 14.0
}

/// A change to a file under `y`: its path and counts, then every line.
fn diff(p: &mut P, d: &serde_json::Value, target: &str, x: f32, y: f32, w: f32, wide: &mut Sideways) {
    let c = p.c;
    let rows = d["rows"].as_array().map(Vec::as_slice).unwrap_or_default();
    let shown = rows.len().min(DIFF_ROWS);
    let hh = 30.0;
    let path = d["path"].as_str().unwrap_or(target);
    let short: Vec<&str> = path.rsplit('/').take(2).collect();
    let short = short.into_iter().rev().collect::<Vec<_>>().join("/");
    p.mono_line(&short, x + 12.0, y + 8.0, w - 110.0, 12.0, c.dim);
    counts_of(p, d["add"].as_u64().unwrap_or(0), d["del"].as_u64().unwrap_or(0), x + w - 12.0, y + 7.5);
    let (mut code, mut gutter) = (Vec::new(), Vec::new());
    for (i, row) in rows.iter().take(shown).enumerate() {
        let ry = y + hh + 4.0 + i as f32 * 20.0;
        let dy = i as f32 * 20.0 + 2.0;
        let op = row[0].as_str().unwrap_or(" ");
        let col = match op {
            "+" => c.add,
            "-" => c.del,
            _ => c.dim,
        };
        if op == "+" || op == "-" {
            p.fill(x + 1.0, ry, w - 2.0, 20.0, 0.0, mix(col, c.surface, 0.13));
        }
        if let Some(n) = row[1].as_u64() {
            gutter.push(Fixed { dx: -44.0, dy: dy + 0.3, text: n.to_string(), size: 11.5, bold: false, color: c.faint });
        }
        if op != " " {
            gutter.push(Fixed { dx: -14.0, dy, text: op.to_string(), size: 12.0, bold: true, color: col });
        }
        code.push(Row { dy, text: row[2].as_str().unwrap_or("").to_string(), size: 12.0, color: if op == " " { c.dim } else { c.fg } });
    }
    // the numbers and signs stay put, the code swipes beside them
    wide.add(p, Rect::new(x + 54.0, y + hh + 4.0, w - 55.0, shown as f32 * 20.0 + 6.0), 0.0, c.surface, code, gutter);
}

fn plan(p: &mut P, e: &Entry, x: f32, y: f32, w: f32) -> f32 {
    let c = p.c;
    let todos = e.todos.as_array().map(Vec::as_slice).unwrap_or_default();
    // every word of a step: the plan is nowhere else on the phone
    let tall: Vec<f32> = todos.iter().map(|t| wrapped(t["text"].as_str().unwrap_or(""), w - 50.0, 14.0, t["status"] == "in_progress").len().max(1) as f32 * 19.6 + 8.4).collect();
    let h = 38.0 + tall.iter().sum::<f32>() + 6.0;
    let done = todos.iter().filter(|t| t["status"] == "completed").count();
    p.boxed(x, y, w, h, 12.0, c.surface, c.line);
    p.t("Plan", x + 12.0, y + 10.0, 80.0, 13.0, true, c.fg, L);
    p.t(&format!("{done} of {}", todos.len()), x + w - 92.0, y + 10.0, 80.0, 13.0, false, c.dim, R);
    p.fill(x, y + 36.0, w, 1.0, 0.0, c.line);
    let mut ry = y + 42.0;
    for (t, tall) in todos.iter().zip(&tall) {
        let st = t["status"].as_str().unwrap_or("");
        match st {
            "completed" => p.ic("check", x + 11.0, ry + 4.0, 17.0, c.idle),
            "in_progress" => p.dot(x + 14.5, ry + 7.5, 10.0, c.busy),
            _ => {
                p.dot(x + 14.0, ry + 7.0, 11.0, c.faint);
                p.dot(x + 15.6, ry + 8.6, 7.8, c.surface);
            }
        }
        p.para(t["text"].as_str().unwrap_or(""), x + 38.0, ry + 3.0, w - 50.0, 14.0, st == "in_progress", if st == "completed" { c.dim } else { c.fg }, usize::MAX, L);
        ry += tall;
    }
    h
}

// ---- answering -------------------------------------------------------------------------------------------------------------------------

/// The card with the question, and what is around it, at the bottom of the chat. Returns its height; `y` is its top.
#[allow(clippy::too_many_arguments)]
fn answer_block(app: &Phone, p: &mut P, r: Rect, y: f32, key: &Key, mac: &Mac, master: &Master, pane: &Pane, chat: Option<&Chat>) -> f32 {
    let c = p.c;
    let Some(ask) = &pane.ask else { return 0.0 };
    let sending = app.answering(key, &ask.id);
    let can = mac.can_control() && mac.net == Net::Online && !sending;
    let blind = match ask.blind.as_str() {
        "" => None,
        "cut" => Some("Not all of this fits on the Mac's screen, so it cannot be approved here. Answer on the Mac."),
        "redacted" => Some("Something that looks like a secret is hidden, so this cannot be approved here. Answer on the Mac."),
        _ => Some("This holds characters nobody can see, so it cannot be approved here. Answer on the Mac."),
    };
    let w = (r.w - 20.0).min(CARD_W);
    let x = r.x + ((r.w - w) / 2.0).floor();
    let stale = chat.is_some_and(|ch| ch.stale);

    // claude's question tool draws its own card; a Mac that says nothing of it, or cannot show all of it, is drawn as before
    let form = ask.form.as_ref().filter(|f| blind.is_none() && f.rows.len() == ask.options.len());
    let form_head = form.map(super::form::head);
    // the question's parts
    let head = form_head.as_deref().or(ask.body.first().map(String::as_str).filter(|_| ask.kind == "permission")).unwrap_or(match ask.kind.as_str() {
        // in a git worktree claude asks about the repository
        "trust" if ask.title.contains("this repository") => "Trust this repository?",
        "trust" => "Trust this folder?",
        "held" => "A message waits",
        _ => "Question",
    });
    // every line, wrapped, none cut: which one is the command and which one says what it does differs between claude's versions
    let mut lines: Vec<&str> = ask.body.iter().skip(if ask.kind == "permission" { 1 } else { 0 }).map(String::as_str).collect();
    while lines.first().is_some_and(|l| *l == ask.title) {
        lines.remove(0);
    }
    if form.is_some() {
        lines.clear();
    }
    let mono = ask.kind == "permission";
    let inner_w = w - 52.0;
    let body_lines: Vec<String> = lines.iter().flat_map(|l| if mono { wrap_code(l, inner_w, 13.0, false) } else { wrap(l, inner_w, 14.0, false) }).collect();
    let body_full = body_lines.len() as f32 * 20.0 + if body_lines.is_empty() { 0.0 } else { 20.0 };

    // a choice and the question are never cut short: "always allow" says how far it goes at its end
    let low = p.ui.viewport.h < LOW_H;
    let (pad, gap, head_h) = if low { (19.0, 6.0, 38.0) } else { (29.0, 8.0, 46.0) };
    let option_h: Vec<f32> = ask.options.iter().map(|o| pad + wrap(&o.text, w - 78.0, 15.0, false).len().max(1) as f32 * 21.0).collect();
    let blind_h = blind.map_or(0.0, |why| wrap(why, w - 32.0, 14.0, false).len() as f32 * 19.6 + 10.0);
    let options_h = if blind.is_some() { blind_h + 58.0 } else if ask.options.is_empty() { 58.0 } else { option_h.iter().map(|h| h + gap).sum() };
    let title_h = wrap(&ask.title, w - 32.0, 15.0, false).len().max(1) as f32 * 21.0 + 10.0;
    let view_h = if can { 0.0 } else { 34.0 };
    let fixed = match form {
        Some(f) => head_h + view_h + 10.0 + super::form::draw(app, &mut P { ui: p.ui, c, draw: false }, x, 0.0, w, key, ask, f, can),
        None => head_h + title_h + options_h + view_h + 10.0,
    };
    let bottom = p.ui.insets.bottom;
    let asks = app.asks();
    let next_h = if asks.len() > 1 { if low { 50.0 } else { 56.0 } } else { 8.0 };
    let stale_h = if stale { 72.0 } else { 0.0 };
    // a long command scrolls inside the card: it is never cut off, the buttons stay on screen
    let left = r.h - 53.0 - fixed - stale_h - next_h - bottom;
    let room = if low { left - 2.0 } else { (left - 60.0).max(80.0) };
    // too low even so: the caller scrolls the whole card, and the command does not scroll inside it
    let body_h = if low && room < 40.0 { body_full } else { body_full.min(room) };
    let card = fixed + body_h;
    let total = stale_h + card + next_h + bottom;
    if !p.draw {
        return total;
    }
    p.fill(r.x, y, r.w, total, 0.0, c.chat);
    if stale {
        p.boxed(x, y + 2.0, w, 62.0, 14.0, mix(c.bad, c.chat, 0.10), mix(c.bad, c.line, 0.5));
        p.ic("warn", x + 14.0, y + 21.0, 22.0, c.bad_t);
        p.para("The question changed while you tapped. Nothing was sent: read it again.", x + 48.0, y + 13.0, w - 62.0, 14.0, true, c.fg, 2, L);
    }
    let y = y + stale_h;
    p.boxed(x, y, w, card, 20.0, c.answer, c.answer_line);
    p.dot(x + 16.0, y + 20.0, 9.0, c.alert);
    p.t(head, x + 33.0, y + 14.0, w - 150.0, 15.0, true, c.fg, L);
    let since = age(master.age(pane, now_ms()));
    p.t(&if since == "now" { "asked just now".to_string() } else { format!("asked {since} ago") }, x + w - 136.0, y + 15.5, 120.0, 12.5, false, c.dim, R);
    let mut at = y + head_h - 4.0;
    if !body_lines.is_empty() {
        p.fill(x + 14.0, at, w - 28.0, body_h - 4.0, 12.0, c.inset);
        let area = Rect::new(x + 14.0, at + 6.0, w - 28.0, body_h - 16.0);
        let content = body_full - 20.0;
        p.ui.scroll_area(&format!("ask:{}:{}", pane.pane, ask.content()), area, content, |ui, rect| {
            let mut p = P { ui, c, draw: true };
            let mut ly = rect.y + 2.0;
            let m = p.ui.snapshot();
            for l in &body_lines {
                if mono {
                    p.mono(l, x + 26.0, ly + 2.0, 13.0, false, c.fg);
                } else {
                    p.text_raw(l.clone(), Rect::new(x + 26.0, ly, inner_w, 20.0), 14.0, false, c.fg, L);
                }
                ly += 20.0;
            }
            p.ui.selectable_since(m, &format!("command:{}", ask.id), Rect::new(x + 14.0, rect.y, w - 28.0, body_full - 16.0), &lines.join("\n"));
        });
        at += body_h;
    }
    // the question and its choices: a long press on a choice selects, it never answers
    let (asked, asked_at) = (p.ui.snapshot(), at);
    if form.is_none() {
        let th = p.para(&ask.title, x + 16.0, at + 6.0, w - 32.0, 15.0, true, c.fg, usize::MAX, L);
        at += th + 16.0;
    }
    if !can {
        let why = if mac.net != Net::Online { "Offline: answer when the Mac is back." } else if mac.upgrade.is_some() { "Update needed to answer." } else if sending { "Sending to the Mac…" } else { "View only: answer on the Mac." };
        p.t(why, x + 16.0, at, w - 32.0, 13.0, false, c.busy_t, L);
        at += view_h;
    }
    if let Some(f) = form {
        super::form::draw(app, p, x, at, w, key, ask, f, can);
    } else if let Some(why) = blind {
        at += p.para(why, x + 16.0, at, w - 32.0, 14.0, false, c.busy_t, usize::MAX, L) + 10.0;
        p.fill(x + 12.0, at, w - 24.0, 50.0, 12.0, c.row);
        p.t("Cancel the question (Esc)", x + 12.0, at + 15.0, w - 24.0, 15.0, true, if can { c.fg } else { c.faint }, C);
        if can {
            p.hit(x + 12.0, at, w - 24.0, 50.0, "Cancel the question", Action::Key("Esc".into(), Some(ask.id.clone())));
        }
    } else if ask.options.is_empty() {
        // the choices cannot be read for certain: plain keys
        let keys = [("↑", "Up"), ("↓", "Down"), ("Enter", "Enter"), ("Esc", "Esc")];
        let kw = (w - 24.0 - 3.0 * 8.0) / 4.0;
        for (i, (label, k)) in keys.into_iter().enumerate() {
            let kx = x + 12.0 + i as f32 * (kw + 8.0);
            p.fill(kx, at, kw, 50.0, 12.0, c.row);
            p.t(label, kx, at + 15.0, kw, 15.0, true, if can { c.fg } else { c.faint }, C);
            if can {
                p.hit(kx, at, kw, 50.0, k, Action::Key(k.into(), Some(ask.id.clone())));
            }
        }
    } else {
        // the one Enter would take on the Mac: a question whose safe answer is not the first says so here too
        let at_cursor = ask.options.iter().position(|o| o.cursor).unwrap_or(0);
        let picked = app.picked_choice(key, &ask.id);
        let at_cursor = picked.unwrap_or(at_cursor);
        for (i, (o, h)) in ask.options.iter().zip(&option_h).enumerate() {
            let first = i == at_cursor && can;
            if first {
                p.boxed(x + 12.0, at, w - 24.0, *h, 12.0, mix(c.idle, c.answer, 0.16), mix(c.idle, c.answer, 0.7));
            } else {
                p.fill(x + 12.0, at, w - 24.0, *h, 12.0, c.row);
            }
            if picked == Some(i) && can {
                super::form::ring(p, x + 12.0, at, w - 24.0, *h);
            }
            if let Some(n) = o.n {
                p.t(&n.to_string(), x + 24.0, at + h / 2.0 - 10.0, 14.0, 15.0, true, c.dim, L);
            }
            let n = wrap(&o.text, w - 78.0, 15.0, false).len().max(1) as f32;
            p.para(&o.text, x + 48.0, at + (h - n * 21.0) / 2.0, w - 78.0, 15.0, first, if can { c.fg } else { c.faint }, usize::MAX, L);
            if can {
                p.hit(x + 12.0, at, w - 24.0, *h, &o.text, Action::Answer(i, ask.id.clone()));
            }
            at += h + gap;
        }
    }
    p.ui.selectable_since(asked, &format!("ask:{}", ask.id), Rect::new(x, asked_at, w, y + card - asked_at), &ask.title);
    let ny = y + card + 8.0;
    if asks.len() > 1 {
        let n = asks.iter().position(|a| a.0 == *key).unwrap_or(0);
        p.t(&format!("{} of {} waiting", n + 1, asks.len()), x + 10.0, ny + 13.0, 130.0, 13.0, false, c.dim, L);
        let (next, _, m, np) = &asks[(n + 1) % asks.len()];
        let who = if np.pane == m.master_pane { format!("{} master", m.name) } else { np.name.clone() };
        let s = fit(&format!("Next: {who}"), w - 180.0, 14.0, true);
        let sw = measure(&s, 14.0, true) + 44.0;
        // a window's corner holds its resize handle
        let grab = if crate::native::window_lead() > 0.0 && r.right() - (x + w) < 24.0 { 22.0 } else { 0.0 };
        let right = x + w - 2.0 - grab;
        p.boxed(right - sw, ny, sw, 44.0, 22.0, c.raised, c.line);
        p.t(&s, right - sw + 16.0, ny + 12.5, sw - 36.0, 14.0, true, c.fg, L);
        p.ic("right", right - 24.0, ny + 15.0, 14.0, c.dim);
        p.hit(right - sw, ny, sw, 44.0, &s, Action::OpenChat(next.clone()));
    }
    total
}

// ---- composing -------------------------------------------------------------------------------------------------------------------------

const LINE_H: f32 = 21.0;

/// The room over the message box: the model pill and Stop, else only a gap.
pub fn tool_height(pane: &Pane, account: bool) -> f32 {
    if pane.busy() {
        46.0
    } else if pane.alive() && (pane.model.is_some() || account) {
        42.0
    } else {
        8.0
    }
}

/// The account pill is there: the master's pane of a window that can be opened with another saved command, on a phone that may
/// control. A question on screen is answered first.
pub fn switchable(mac: &Mac, master: &Master, pane: &Pane) -> bool {
    mac.can_control() && pane.pane == master.master_pane && pane.alive() && pane.ask.is_none() && master.account.is_some()
}

/// Right above the message box: what the session runs on at the left, the account beside it for a master, and Stop while this agent
/// is working.
pub fn tool_row(app: &Phone, p: &mut P, key: &Key, x: f32, y: f32, w: f32) {
    let Some((mac, master, pane)) = app.pane(key) else { return };
    let c = p.c;
    let on = mac.can_control() && mac.net == Net::Online;
    let word = if app.stopping(key) { "Stopping…" } else { "Stop" };
    let stop_w = if pane.busy() { measure(word, 14.0, true) + 48.0 } else { 0.0 };
    let account = switchable(mac, master, pane).then(|| master.account.as_ref()).flatten();
    // where the next pill starts
    let mut at = x;
    if let Some(m) = pane.model.as_ref().filter(|_| pane.alive()) {
        let switching = app.switching.as_ref() == Some(key);
        let name = if switching { "Switching…" } else { m.name.as_str() };
        let effort = m.effort.as_deref().filter(|_| !switching).map(crate::model::effort_name).unwrap_or("");
        let nw = measure(name, 14.0, true);
        let ew = if effort.is_empty() { 0.0 } else { measure(effort, 14.0, false) + 6.0 };
        let pw = (nw + ew + 30.0).min(w - 130.0);
        p.boxed(x, y, pw, 36.0, 18.0, c.surface, c.line2);
        p.t(name, x + 15.0, y + 9.0, nw + 2.0, 14.0, true, if on && !switching { c.fg } else { c.faint }, L);
        if ew > 0.0 {
            p.t(effort, x + 15.0 + nw + 6.0, y + 9.0, ew, 14.0, false, c.dim, L);
        }
        // a phone that only views reads it
        if on && !switching {
            let spoken = format!("Model: {name} {effort}");
            p.hit(x, y - 4.0, pw, 44.0, spoken.trim_end(), Action::Models(key.clone()));
        }
        at = x + pw + 8.0;
    }
    if let Some(a) = account {
        let name = if a.waiting.is_some() { "Waiting…" } else if a.name.is_empty() { "Account" } else { a.name.as_str() };
        let room = x + w - at - if stop_w > 0.0 { stop_w + 8.0 } else { 0.0 };
        let pw = (measure(name, 14.0, true) + 46.0).min(room);
        p.boxed(at, y, pw, 36.0, 18.0, c.surface, c.line2);
        p.t(name, at + 15.0, y + 9.0, pw - 42.0, 14.0, true, if on { c.fg } else { c.faint }, L);
        p.ic("down", at + pw - 27.0, y + 11.0, 15.0, c.dim);
        if on {
            p.hit(at, y - 4.0, pw, 44.0, &format!("Account: {name}"), Action::Accounts(key.clone()));
        }
    }
    if !pane.busy() {
        return;
    }
    let bw = stop_w;
    let bx = x + w - bw;
    p.boxed(bx, y, bw, 36.0, 18.0, c.surface, c.line2);
    p.fill(bx + 14.0, y + 12.5, 11.0, 11.0, 2.5, if on { c.bad } else { c.faint });
    p.t(word, bx + 33.0, y + 9.0, bw - 36.0, 14.0, true, if on && !app.stopping(key) { c.fg } else { c.faint }, L);
    if on && !app.stopping(key) {
        p.hit(bx, y - 4.0, bw, 44.0, "Stop", Action::Stop(key.clone()));
    }
}

/// Why nothing can be sent to this pane, if nothing can.
pub(crate) fn blocked(app: &Phone, key: &Key) -> Option<&'static str> {
    let Some((mac, _, pane)) = app.pane(key) else { return Some("This pane is closed") };
    if mac.net != Net::Online {
        Some("Sending is off until the Mac is back")
    } else if mac.upgrade.is_some() {
        Some("Update needed to send")
    } else if mac.saved.mode != "control" {
        Some("View only: set on the Mac")
    } else if !pane.alive() {
        Some("This pane has ended")
    } else if pane.ask.is_some() {
        Some("Answer the question first")
    } else {
        None
    }
}

/// The row of previews above the message box, while pictures are attached.
const THUMB_ROW: f32 = 66.0;

fn draft_lines(app: &Phone, key: &Key, w: f32) -> usize {
    app.drafts.get(key).map_or(1, |d| if d.is_empty() { 1 } else { wrap(d, w - 145.0, 16.0, false).len() }).clamp(1, 5)
}

pub fn composer_height(app: &Phone, p: &P, key: &Key, w: f32) -> f32 {
    let _ = p;
    let photos = if (app.photos.is_empty() && app.attached.is_empty()) || app.composer_key().as_ref() != Some(key) { 0.0 } else { THUMB_ROW };
    (draft_lines(app, key, w - 24.0) as f32 * LINE_H + 29.0).max(50.0) + photos
}

pub fn composer(app: &Phone, p: &mut P, key: &Key, x: f32, y: f32, w: f32, hint: &str) {
    let c = p.c;
    let off = blocked(app, key);
    let mut y = y;
    if (!app.photos.is_empty() || !app.attached.is_empty()) && app.composer_key().as_ref() == Some(key) {
        let mut px = x + 4.0;
        for (i, d) in app.photos.iter().enumerate() {
            p.boxed(px, y, 58.0, 58.0, 8.0, c.surface, c.line2);
            let name = crate::pictures::thumb_name(d);
            if app.pictures.get(&name).is_some_and(|size| *size != (0, 0)) {
                if p.draw {
                    p.ui.sprite(&name, Rect::new(px + 1.0, y + 1.0, 56.0, 56.0));
                }
            } else {
                p.ic("image", px + 17.0, y + 17.0, 24.0, c.faint);
            }
            p.dot(px + 40.0, y - 4.0, 22.0, c.raised);
            p.ic("x", px + 45.0, y + 1.0, 12.0, c.fg);
            p.hit(px, y - 4.0, 62.0, 62.0, &format!("Remove Photo {}", i + 1), Action::DropPhoto(i));
            px += 68.0;
        }
        // files share what is left of the row
        if !app.attached.is_empty() {
            let n = app.attached.len() as f32;
            let fw = ((x + w - px - 10.0 * (n - 1.0)) / n).min(170.0);
            for (i, f) in app.attached.iter().enumerate() {
                p.boxed(px, y, fw, 58.0, 8.0, c.surface, c.line2);
                p.ic("file", px + 8.0, y + 8.0, 18.0, c.cyan);
                p.t(&f.name, px + 8.0, y + 27.0, fw - 14.0, 12.0, true, c.fg, L);
                p.t(&crate::files::size_words(f.size), px + 8.0, y + 42.0, fw - 14.0, 11.0, false, c.dim, L);
                p.dot(px + fw - 18.0, y - 4.0, 22.0, c.raised);
                p.ic("x", px + fw - 13.0, y + 1.0, 12.0, c.fg);
                p.hit(px, y - 4.0, fw + 4.0, 62.0, &format!("Remove File {}", i + 1), Action::DropFile(i));
                px += fw + 10.0;
            }
        }
        y += THUMB_ROW;
    }
    let lines = draft_lines(app, key, w);
    let h = (lines as f32 * LINE_H + 29.0).max(50.0);
    p.boxed(x, y, w, h, 25.0, c.composer, c.line2);
    if let Some(why) = off {
        p.t(why, x + 20.0, y + h / 2.0 - 10.5, w - 40.0, 15.5, false, c.faint, L);
        return;
    }
    p.dot(x + 7.0, y + h - 43.0, 36.0, c.raised);
    p.ic("plus", x + 15.0, y + h - 35.0, 20.0, c.fg);
    p.hit(x + 3.0, y + h - 46.0, 44.0, 44.0, "Add", Action::Attach);
    let draft = app.drafts.get(key).map(String::as_str).unwrap_or("");
    // dictation: the microphone left of Send, which becomes Stop while it listens; a build built without the models'
    // base URL has no dictation, so no microphone
    let dictation = app.stt.available();
    if dictation {
        let mx = x + w - 83.0;
        let (mdot, micon, mink, mlabel) = if app.stt.active(key) {
            (c.badge, c.on_primary, "stop", if app.stt.listening(key) { "Stop Dictation" } else { "Starting Dictation" })
        } else if app.stt.transcribing(key) {
            (c.raised, c.faint, "mic", "")
        } else {
            (c.raised, c.fg, "mic", "Dictate")
        };
        p.dot(mx, y + h - 43.0, 36.0, mdot);
        p.ic(mink, mx + 8.0, y + h - 35.0, 20.0, micon);
        if !mlabel.is_empty() {
            p.hit(mx - 4.0, y + h - 47.0, 44.0, 44.0, mlabel, Action::Mic);
        }
    }
    let hint = if draft.is_empty() && app.stt.listening(key) {
        "Listening…"
    } else if draft.is_empty() && app.stt.transcribing(key) {
        "Transcribing…"
    } else {
        hint
    };
    // the field is as tall as the box, so a long press or a cursor drag anywhere beside the text is the field's
    let area = Rect::new(x + 50.0, y, if dictation { w - 137.0 } else { w - 101.0 }, h);
    p.ui.text_area(&field_id(key), area, draft, hint, AreaStyle { size: 16.0, line_h: LINE_H, pad_x: 4.0, pad_y: (h - lines as f32 * LINE_H) / 2.0, max_lines: lines, color: c.fg, placeholder: c.faint });
    let on = !draft.trim().is_empty() || !app.photos.is_empty() || !app.attached.is_empty();
    p.dot(x + w - 43.0, y + h - 43.0, 36.0, if on { c.primary } else { c.raised });
    p.ic("up", x + w - 34.5, y + h - 34.5, 19.0, if on { c.on_primary } else { c.faint });
    p.hit(x + w - 47.0, y + h - 47.0, 44.0, 44.0, "Send", Action::Send);
}
