//! The Open items tab: which master, then what asks, waits and is parked, one line each.
use super::*;
use crate::model::{Item, Master};
use crate::native::native;
use crate::{now_ms, Mac};

/// The kinds items.json holds (ma-notes, items.rs), each with the heading of its section. Any other kind is parked.
const SECTIONS: [&str; 3] = ["Asks you", "Waiting", "Later"];
/// The switcher's scroll area.
pub(crate) const STRIP: &str = "items-masters";

/// A master and the Mac it runs on.
type Win<'a> = (&'a Mac, &'a Master);

fn windows(app: &Phone) -> Vec<Win<'_>> {
    app.macs.iter().flat_map(|mac| mac.saved.masters.iter().map(move |w| (mac, w))).collect()
}

/// The master the switcher is on; `None` is all of them, which is also the answer with one master or when the picked one is gone.
fn picked(app: &Phone, all: &[Win]) -> Option<usize> {
    if all.len() < 2 {
        return None;
    }
    let pick = app.items_pick()?;
    let mine = || all.iter().enumerate().filter(|(_, (mac, _))| mac.saved.id == pick.mac);
    // a restarted window has a new id: the same folder on the same Mac is the same master
    mine().find(|(_, (_, w))| w.id == pick.master).or_else(|| mine().find(|(_, (_, w))| !pick.path.is_empty() && w.path == pick.path)).map(|x| x.0)
}

fn twins<'a, 'b>(all: &'b [Win<'a>], name: &'b str) -> impl Iterator<Item = &'b Win<'a>> {
    all.iter().filter(move |o| o.1.name == name)
}

/// The folder over a master's own.
fn parent(path: &str) -> &str {
    path.trim_end_matches('/').rsplit_once('/').map_or("", |x| x.0)
}

/// The line under a chip's name: the folder, or the Mac when the folder tells nothing apart.
fn chip_sub(all: &[Win], (mac, w): Win) -> String {
    let same = twins(all, &w.name).filter(|o| o.1.path == w.path).count() > 1;
    if w.path.is_empty() || same {
        mac.saved.name.clone()
    } else {
        fit_path(&w.path, 220.0, 11.0)
    }
}

/// Whose row it is, in the All view: the name, and for namesakes the folder their folders are in.
fn row_master(all: &[Win], (mac, w): Win) -> String {
    if twins(all, &w.name).count() < 2 {
        return w.name.clone();
    }
    let up = parent(&w.path);
    let apart = if up.is_empty() || twins(all, &w.name).filter(|o| parent(&o.1.path) == up).count() > 1 { mac.saved.name.clone() } else { fit_path(up, 180.0, 11.5) };
    format!("{} · {apart}", w.name)
}

struct Chip {
    label: String,
    sub: String,
    pick: Option<(String, String)>,
    /// from the start of the strip
    x: f32,
    w: f32,
}

/// The chips of the switcher, their height and how wide the strip is. Two lines each as soon as two masters share a name.
fn chips(all: &[Win]) -> (Vec<Chip>, f32, f32) {
    let two = all.iter().any(|w| twins(all, &w.1.name).count() > 1);
    let total: usize = all.iter().map(|w| w.1.items.len()).sum();
    let mut list = vec![(format!("All {total}"), format!("{} masters", all.len()), None)];
    list.extend(all.iter().map(|&(mac, w)| (format!("{} {}", w.name, w.items.len()), chip_sub(all, (mac, w)), Some((mac.saved.id.clone(), w.id.clone())))));
    let mut x = 16.0;
    let chips = list
        .into_iter()
        .map(|(label, sub, pick)| {
            let sub = if two { sub } else { String::new() };
            let w = measure(&label, 13.0, true).min(220.0).max(measure(&sub, 11.0, false)) + 28.0;
            let chip = Chip { label, sub, pick, x, w };
            x += w + 8.0;
            chip
        })
        .collect();
    (chips, if two { 46.0 } else { 34.0 }, x + 8.0)
}

/// How far the switcher has to move for the picked chip to be in sight when the tab is first shown.
pub(crate) fn reveal(app: &Phone) -> Option<f32> {
    let all = windows(app);
    let chip = chips(&all).0.into_iter().nth(picked(app, &all)? + 1)?;
    let screen = app.screen_size.get().0;
    let view = if class(screen) > 1 { widths(screen).1 } else { screen.min(ONE_W) };
    (view > 0.0 && chip.x + chip.w + 16.0 > view).then(|| chip.x + chip.w / 2.0 - view / 2.0)
}

fn strip(p: &mut P, r: Rect, y: f32, all: &[Win], pick: Option<usize>) -> f32 {
    let c = p.c;
    let (chips, h, width) = chips(all);
    let on = pick.map_or(0, |i| i + 1);
    // taller than the chips, for the finger
    p.ui.hscroll_area_bare(STRIP, Rect::new(r.x, r.y + y, r.w, h + 12.0), width, |ui, rect| {
        let mut p = P { ui, c, draw: true };
        let y = rect.y + 6.0;
        for (i, chip) in chips.iter().enumerate() {
            let (x, radius) = (rect.x + chip.x, if h > 34.0 { 14.0 } else { 17.0 });
            if i == on {
                p.fill(x, y, chip.w, h, radius, c.primary);
            } else {
                p.boxed(x, y, chip.w, h, radius, c.surface, c.line);
            }
            let (fg, under) = if i == on { (c.on_primary, c.primary) } else { (c.dim, c.surface) };
            if chip.sub.is_empty() {
                p.t(&chip.label, x + 13.0, y + 8.2, chip.w - 26.0, 13.0, true, fg, C);
            } else {
                p.t(&chip.label, x + 14.0, y + 6.5, chip.w - 27.0, 13.0, true, fg, L);
                p.t(&chip.sub, x + 14.0, y + 24.0, chip.w - 27.0, 11.0, false, mix(fg, under, 0.75), L);
            }
            let said = if chip.sub.is_empty() { chip.label.clone() } else { format!("{} · {}", chip.label, chip.sub) };
            p.hit(x, rect.y, chip.w, rect.h, &said, Action::ItemsOf(chip.pick.clone()));
        }
    });
    h
}

/// The one line of an item: its first, without a leading tag like `[a1b2 i12]`. The item's own screen keeps all of it.
fn row_title(text: &str) -> &str {
    let text = text.trim();
    let rest = text.strip_prefix('[').and_then(|t| t.split_once(']')).filter(|(tag, rest)| tag.chars().count() <= 24 && !tag.contains(['[', '\n']) && !rest.starts_with('(')).map(|x| x.1.trim_start());
    rest.filter(|r| !r.is_empty()).unwrap_or(text).lines().next().unwrap_or("").trim_end()
}

/// Days since 1970 of a text that starts with `YYYY-MM-DD`.
fn day_of(s: &str) -> Option<i64> {
    let mut parts = s.get(..10)?.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    Some(y.div_euclid(400) * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
}

/// Also the order within a section.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tone {
    Over,
    Today,
    Plain,
}

/// The right end of a row: when it is due, else how long it has been open. `now` is the phone's local time in seconds since 1970.
/// Due and since are the Mac's local `YYYY-MM-DD`, maybe with a time.
fn when(due: &str, since: &str, now: i64) -> (String, Tone) {
    let today = now.div_euclid(86_400);
    if let Some(day) = day_of(due) {
        let date = || due[5..10].to_string();
        let time = due.get(11..16).filter(|t| t.len() == 5);
        return match time {
            _ if day < today => (date(), Tone::Over),
            _ if day > today => (date(), Tone::Plain),
            // "HH:MM" compares as text
            Some(t) => (t.to_string(), if t <= format!("{:02}:{:02}", now.rem_euclid(86_400) / 3600, now.rem_euclid(3600) / 60).as_str() { Tone::Over } else { Tone::Today }),
            None => ("today".into(), Tone::Today),
        };
    }
    if !due.is_empty() {
        return (due.to_string(), if due == "today" { Tone::Today } else { Tone::Plain });
    }
    let age = day_of(since).map(|day| match today - day {
        ..=0 => "new".to_string(),
        n => format!("{n}d"),
    });
    (age.unwrap_or_default(), Tone::Plain)
}

struct Row<'a> {
    win: Win<'a>,
    item: &'a Item,
    section: usize,
    when: String,
    tone: Tone,
}

/// The items of the masters shown: overdue, today, then the newest.
fn rows<'a>(all: &[Win<'a>], pick: Option<usize>) -> Vec<Row<'a>> {
    let shown = pick.map_or(all, |i| &all[i..=i]);
    let now = (now_ms() / 1000) as i64 + i64::from(native().utc_offset());
    let mut rows: Vec<Row> = shown
        .iter()
        .flat_map(|&win| {
            win.1.items.iter().map(move |item| {
                let section = match item.kind.as_str() {
                    "ask" => 0,
                    "wait" => 1,
                    _ => 2,
                };
                let (when, tone) = when(&item.due, &item.since, now);
                Row { win, item, section, when, tone }
            })
        })
        .collect();
    rows.sort_by(|a, b| a.tone.cmp(&b.tone).then_with(|| b.item.since.cmp(&a.item.since)));
    rows
}

/// The row at the top of the list, as (mac, master, item): what stands beside the list when nothing was opened.
pub(crate) fn first(app: &Phone) -> Option<(String, String, String)> {
    let all = windows(app);
    let rows = rows(&all, picked(app, &all));
    let top = (0..SECTIONS.len()).find_map(|s| rows.iter().find(|r| r.section == s))?;
    Some((top.win.0.saved.id.clone(), top.win.1.id.clone(), top.item.id.clone()))
}

pub fn draw(app: &Phone, p: &mut P, r: Rect, bottom: f32, head: Head, selected: Option<(&str, &str, &str)>) {
    let c = p.c;
    let all = windows(app);
    let pick = picked(app, &all);
    let shown = pick.map_or(&all[..], |i| &all[i..=i]);
    let total: usize = shown.iter().map(|w| w.1.items.len()).sum();
    let sub = match pick {
        Some(i) => {
            let (mac, w) = all[i];
            let head = format!("{total} in {} · ", w.name);
            let apart = if twins(&all, &w.name).count() > 1 && !w.path.is_empty() { fit_path(&w.path, r.w - 32.0 - measure(&head, 13.0, false), 13.0) } else { mac.saved.name.clone() };
            head + &apart
        }
        None => format!("{total} across {}", super::home::count(all.iter().filter(|w| !w.1.items.is_empty()).count(), "master")),
    };
    let under = match head {
        Head::Large => {
            super::home::title(p, r, "Open items", &sub, 16.0);
            62.0
        }
        Head::Toggle(badge) => toggle_bar(p, r, "Open items", &sub, badge, 0.0) + 2.0,
    };
    let top = if all.len() > 1 { under + 16.0 + strip(p, r, under, &all, pick) } else { under };

    let rows = rows(&all, pick);
    // a row says whose it is only where rows of several masters mix
    let whose = pick.is_none() && all.len() > 1;
    let rh = if whose { 52.0 } else { 44.0 };
    let area = Rect::new(r.x, r.y + top, r.w, r.h - top);
    let (x, w) = (r.x + 16.0, r.w - 32.0);
    let body = |p: &mut P, mut y: f32| -> f32 {
        let start = y;
        y += 6.0;
        for (section, name) in SECTIONS.iter().enumerate() {
            let list: Vec<&Row> = rows.iter().filter(|r| r.section == section).collect();
            if list.is_empty() {
                continue;
            }
            p.lane(name, &list.len().to_string(), x, y, w, section == 0);
            y += 23.0;
            p.boxed(x, y, w, list.len() as f32 * rh, 14.0, c.surface, c.line);
            for (n, row) in list.into_iter().enumerate() {
                if n > 0 {
                    p.fill(x + 41.0, y, w - 56.0, 1.0, 0.0, c.line);
                }
                if selected == Some((row.win.0.saved.id.as_str(), row.win.1.id.as_str(), row.item.id.as_str())) {
                    p.fill(x + 1.0, y + 1.0, w - 2.0, rh - 2.0, 12.0, mix(c.accent, c.surface, 0.18));
                }
                let mark = p.ui.snapshot();
                let (bg, line, ink, glyph) = match section {
                    0 => (mix(c.alert, c.surface, 0.16), mix(c.alert, c.surface, 0.16), c.alert_t, "?"),
                    1 => (c.raised, c.raised, c.dim, "~"),
                    _ => (c.surface, c.line2, c.faint, "–"),
                };
                p.boxed(x + 11.5, y + (rh - 19.0) / 2.0, 19.0, 19.0, 6.0, bg, line);
                p.t(glyph, x + 11.5, y + (rh - 16.2) / 2.0, 19.0, 12.0, true, ink, C);
                let loud = row.tone != Tone::Plain;
                let col = match row.tone {
                    Tone::Over => c.bad_t,
                    Tone::Today => c.busy_t,
                    Tone::Plain => c.faint,
                };
                let rw = if row.when.is_empty() { 0.0 } else { measure(&row.when, 12.0, loud).min(w * 0.3) + 1.0 };
                p.t(&row.when, x + w - 13.0 - rw, y + (rh - 16.2) / 2.0, rw, 12.0, loud, col, R);
                let room = w - 54.0 - if rw > 0.0 { rw + 10.0 } else { 0.0 };
                let (mac, m) = row.win;
                if whose {
                    p.t(row_title(&row.item.text), x + 41.0, y + 8.0, room, 15.0, false, c.fg, L);
                    p.t(&row_master(&all, row.win), x + 41.0, y + 29.0, room, 11.5, false, c.faint, L);
                } else {
                    p.t(row_title(&row.item.text), x + 41.0, y + 12.0, room, 15.0, false, c.fg, L);
                }
                p.hit(x, y, w, rh, &row.item.text, Action::OpenItem(mac.saved.id.clone(), m.id.clone(), row.item.id.clone()));
                p.ui.selectable_since(mark, &format!("open:{}/{}/{}", mac.saved.id, m.id, row.item.id), Rect::new(x, y, w, rh), &row.item.text);
                y += rh;
            }
            y += 14.0;
        }
        if rows.is_empty() {
            y += 40.0;
            p.t("Nothing open here.", x, y, w, 15.0, false, c.dim, C);
            y += 30.0;
        }
        y - start
    };
    // each view keeps its own place in its list
    let id = pick.map_or_else(|| "items".to_string(), |i| format!("items:{}/{}", all[i].0.saved.id, all[i].1.id));
    let content = body(&mut P { ui: p.ui, c, draw: false }, 0.0);
    p.ui.scroll_area_padded(&id, area, 0.0, bottom, content, |ui, rect| {
        body(&mut P { ui, c, draw: true }, rect.y);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_drops_the_leading_tag_and_keeps_one_line() {
        assert_eq!(row_title("[a1b2 i12] flaky test\nmore"), "flaky test");
        assert_eq!(row_title("[a1b2 i12]\nflaky test"), "flaky test");
        assert_eq!(row_title("[the run](https://x.test) failed"), "[the run](https://x.test) failed");
        assert_eq!(row_title("[only a tag]"), "[only a tag]");
        assert_eq!(row_title("[a sentence in brackets that is no tag] x"), "[a sentence in brackets that is no tag] x");
        assert_eq!(row_title("no tag [here]"), "no tag [here]");
    }

    #[test]
    fn a_due_date_says_overdue_today_or_the_day() {
        // 2026-12-24 15:00
        let now = day_of("2026-12-24").unwrap() * 86_400 + 15 * 3600;
        assert_eq!(day_of("1970-01-01"), Some(0));
        assert_eq!(day_of("2000-03-01"), Some(11_017));
        let of = |due, since| {
            let (text, tone) = when(due, since, now);
            (text, tone as u8)
        };
        assert_eq!(of("2026-12-23", ""), ("12-23".into(), Tone::Over as u8));
        assert_eq!(of("2026-12-24", ""), ("today".into(), Tone::Today as u8));
        assert_eq!(of("2026-12-24 17:00", ""), ("17:00".into(), Tone::Today as u8));
        assert_eq!(of("2026-12-24 09:30", ""), ("09:30".into(), Tone::Over as u8));
        assert_eq!(of("2027-01-02", ""), ("01-02".into(), Tone::Plain as u8));
        assert_eq!(of("", "2026-12-21T23:59:00"), ("3d".into(), Tone::Plain as u8));
        assert_eq!(of("", "2026-12-24T01:00:00"), ("new".into(), Tone::Plain as u8));
        assert_eq!(of("", ""), ("".into(), Tone::Plain as u8));
        assert_eq!(of("26 Dec", ""), ("26 Dec".into(), Tone::Plain as u8));
    }
}
