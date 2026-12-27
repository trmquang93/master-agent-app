//! Dashboard data (pure: no App, no Manager, no PTY): which column a worker is in, what its card says, which cards a column
//! shows, and how the open items are ordered, dated and linked to a worker. The layout and the drawing are `dashboard.rs`.
use ma_proto::OpenItem;
use ratatui::style::Color;

/// The Done column shows the most recently ended workers only: older ones are not shown (no scroll, no aging timer).
pub const DONE_MAX: usize = 10;

/// The five columns, left to right (what needs attention moves left).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lane {
    /// open items (not workers: `column_of` never returns it)
    Items,
    Working,
    NeedsYou,
    Idle,
    Done,
}

impl Lane {
    pub const ALL: [Lane; 5] = [Lane::Items, Lane::Working, Lane::NeedsYou, Lane::Idle, Lane::Done];

    pub fn name(self) -> &'static str {
        match self {
            Lane::Items => "Open items",
            Lane::Working => "Working",
            Lane::NeedsYou => "Needs you",
            Lane::Idle => "Idle",
            Lane::Done => "Done",
        }
    }

    /// For a lane too narrow for the full name; Working, Idle and Done have no short form.
    pub fn short(self) -> &'static str {
        match self {
            Lane::Items => "Items",
            Lane::NeedsYou => "Needs",
            other => other.name(),
        }
    }

    /// The dot of the lane header (16-colour safe). Colour is never the only carrier: name, count and glyph say the same.
    pub fn color(self) -> Color {
        match self {
            Lane::Items => Color::Cyan,
            Lane::Working => Color::Yellow,
            Lane::NeedsYou => Color::Red,
            Lane::Idle => Color::Green,
            Lane::Done => Color::DarkGray,
        }
    }
}

/// What the window knows about one worker pane (what `Info` holds), nothing more.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Worker {
    pub id: u32,
    pub name: String,
    /// the child is not running
    pub dead: bool,
    /// `worker_stop` ended it on purpose
    pub stopped: bool,
    /// None: still running, or ended without a status (killed by a signal)
    pub exit_status: Option<i64>,
    /// `starting`, `idle`, `busy`, `trust`, `dialog`, `permission`, `held`; anything else is treated as starting
    pub ui: String,
    /// time since the pane last wrote
    pub quiet_ms: u64,
    /// time since the child ended (None while it runs, or when the state did not say)
    pub ended_ms: Option<u64>,
    /// time in its present state (working, idle, waiting)
    pub since_ms: u64,
    /// what it was asked to do: claude's title for the session, else the first line of its brief ("" when neither is known)
    pub task: String,
    /// the tool call it made last ("" when the hooks did not say)
    pub action: String,
    /// the command or file it asks permission for ("" when it asks for none)
    pub asking: String,
    /// the first line of its last answer
    pub answer: String,
    /// the folder of the project it works in, and the branch checked out there ("" when unknown)
    pub project: String,
    pub branch: String,
    /// the question of a dialog or permission prompt ("" when none was read)
    pub title: String,
    /// the agent and its permission mode when it is not Claude ("codex · ask"), else ""
    pub tag: String,
}

impl Worker {
    /// How long ago it ended; falls back to the quiet time when the state has no end time (the last output is the exit message).
    pub fn ended_age_ms(&self) -> u64 {
        self.ended_ms.unwrap_or(self.quiet_ms)
    }

    /// The age a card shows in row 1: how long it has been working, idle or waiting; for an ended worker, the time since it ended.
    pub fn age_ms(&self) -> u64 {
        if self.dead { self.ended_age_ms() } else { self.since_ms }
    }

    fn crashed(&self) -> bool {
        self.dead && !self.stopped && self.exit_status != Some(0)
    }
}

/// The column of a worker. Total: every input lands in exactly one of Working, NeedsYou, Idle, Done.
/// Order of the tests: dead first, then the dialogs, then busy / starting / unknown, else idle.
pub fn column_of(w: &Worker) -> Lane {
    if w.dead {
        // stopped on purpose, or finished well: quiet. A crash (non-zero or unknown status) is something to look at.
        return if w.crashed() { Lane::NeedsYou } else { Lane::Done };
    }
    match w.ui.as_str() {
        "trust" | "dialog" | "held" | "permission" => Lane::NeedsYou,
        "idle" => Lane::Idle,
        // busy, starting (also: a screen the build does not know)
        _ => Lane::Working,
    }
}

/// The card glyph and its colour.
pub fn glyph(w: &Worker) -> (char, Color) {
    if w.dead {
        return if w.crashed() { ('✗', Color::Red) } else { ('✓', Color::Green) };
    }
    match w.ui.as_str() {
        "busy" => ('●', Color::Yellow),
        "idle" => ('○', Color::Green),
        "trust" | "dialog" | "held" | "permission" => ('!', Color::Red),
        _ => ('◌', Color::DarkGray),
    }
}

/// Row 2 of a worker card. `last_line` is the last meaningful output line of the pane (`cards::last_line`), used where the
/// column shows output: Working, Idle.
pub fn line2(w: &Worker, last_line: &str) -> String {
    if w.dead {
        if w.stopped {
            return "stopped".into();
        }
        return match w.exit_status {
            Some(n) => format!("ended (status {n})"),
            None => "ended (no status)".into(),
        };
    }
    match w.ui.as_str() {
        "trust" | "dialog" | "held" | "permission" if !w.title.is_empty() => w.title.clone(),
        "trust" => "trust this folder?".into(),
        "permission" => "permission needed".into(),
        "held" => "Another Claude session sent a message".into(),
        "dialog" => "dialog".into(),
        _ => last_line.to_string(),
    }
}

/// "12s", "3m", "1h".
pub fn age(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 { format!("{s}s") } else if s < 3600 { format!("{}m", s / 60) } else { format!("{}h", s / 3600) }
}

/// Which workers each worker column shows (indexes into the slice given to `lanes`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Placed {
    pub working: Vec<usize>,
    pub needs_you: Vec<usize>,
    pub idle: Vec<usize>,
    /// the ended panes the Done column shows
    pub done: Vec<usize>,
    /// the ended records (workers stopped with a summary: no pane) the Done column shows, indexes into the slice given to `lanes_with`
    pub ended: Vec<usize>,
    /// the Done column's cards in order, panes and records together, newest end first
    pub done_order: Vec<DoneRef>,
    /// how many ended workers there are in all (the Done column shows at most `DONE_MAX` of them)
    pub done_total: usize,
}

/// One card of the Done column: an ended pane, or the record of a worker that was stopped with a summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoneRef {
    Worker(usize),
    Ended(usize),
}

impl Placed {
    /// The cards of a lane; the Items lane has no workers.
    pub fn of(&self, lane: Lane) -> &[usize] {
        match lane {
            Lane::Items => &[],
            Lane::Working => &self.working,
            Lane::NeedsYou => &self.needs_you,
            Lane::Idle => &self.idle,
            Lane::Done => &self.done,
        }
    }
}

/// Sort the workers into columns. Inside a column the worker order stays (a card never jumps under the pointer), except
/// Done: newest end first, at most `DONE_MAX`.
pub fn lanes(workers: &[Worker]) -> Placed {
    lanes_with(workers, &[])
}

/// `lanes`, with the workers that were stopped with a summary (`ended`: name and time since they ended). Their panes are gone, so their cards come
/// from the records; the `DONE_MAX` newest of panes and records together are shown. A record whose name still has a pane in Done is that pane's card
/// (one card, with the summary); one whose pane runs again or needs a look is not shown (the worker lives on).
pub fn lanes_with(workers: &[Worker], ended: &[(&str, u64)]) -> Placed {
    let mut p = Placed::default();
    let mut done = vec![];
    for (i, w) in workers.iter().enumerate() {
        match column_of(w) {
            Lane::Working => p.working.push(i),
            Lane::NeedsYou => p.needs_you.push(i),
            Lane::Idle => p.idle.push(i),
            Lane::Done => done.push(i),
            Lane::Items => unreachable!("column_of never returns Items"),
        }
    }
    let mut recs = vec![];
    let mut covered = vec![];
    for (j, (name, _)) in ended.iter().enumerate() {
        match workers.iter().position(|w| w.name == *name) {
            None => recs.push(j),
            Some(i) if done.contains(&i) => {
                covered.push(i);
                recs.push(j);
            }
            Some(_) => {}
        }
    }
    done.retain(|i| !covered.contains(i));
    // newest end first; equal times keep the worker order, panes before records
    let mut all: Vec<(u64, DoneRef)> = done
        .iter()
        .map(|&i| (workers[i].ended_age_ms(), DoneRef::Worker(i)))
        .chain(recs.iter().map(|&j| (ended[j].1, DoneRef::Ended(j))))
        .collect();
    all.sort_by_key(|(age, _)| *age);
    p.done_total = all.len();
    all.truncate(DONE_MAX);
    p.done_order = all.iter().map(|(_, d)| *d).collect();
    p.done = all.iter().filter_map(|(_, d)| if let DoneRef::Worker(i) = d { Some(*i) } else { None }).collect();
    p.ended = all.iter().filter_map(|(_, d)| if let DoneRef::Ended(j) = d { Some(*j) } else { None }).collect();
    p
}

// ---------------------------------------------------------------------------------------------------------------------
// Open items

/// The local date and time the due dates are compared with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Now {
    /// `YYYY-MM-DD`
    pub date: String,
    /// `HH:MM`
    pub time: String,
}

impl Now {
    pub fn local() -> Now {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&t, &mut tm) };
        Now { date: format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday), time: format!("{:02}:{:02}", tm.tm_hour, tm.tm_min) }
    }
}

/// What a card shows for a due date, and whether it is over. `17:00` when it is due today at a time, `today` for a date alone,
/// `12-19` for another day, nothing when there is none. A date alone is due from its start (as `items` itself counts it).
pub fn due_text(due: &str, now: &Now) -> (String, bool) {
    let due = due.trim();
    let (date, time) = match due.split_once(' ') {
        Some((d, t)) => (d, Some(t)),
        None => (due, None),
    };
    if date.len() != 10 {
        return (String::new(), false);
    }
    let over = match time {
        Some(t) => (date, t) <= (now.date.as_str(), now.time.as_str()),
        None => date <= now.date.as_str(),
    };
    let text = match (date == now.date, time) {
        (true, Some(t)) => t.to_string(),
        (true, None) => "today".to_string(),
        _ => date[5..].to_string(),
    };
    (text, over)
}

/// The local time of a unix time in milliseconds: `22:55` on the day of `now_ms`, `12-17 22:55` on another day.
pub fn local_when(ms: u64, now_ms: u64) -> String {
    let tm = |ms: u64| {
        let t = (ms / 1000) as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&t, &mut tm) };
        tm
    };
    let (a, n) = (tm(ms), tm(now_ms));
    let hm = format!("{:02}:{:02}", a.tm_hour, a.tm_min);
    if (a.tm_year, a.tm_yday) == (n.tm_year, n.tm_yday) { hm } else { format!("{:02}-{:02} {hm}", a.tm_mon + 1, a.tm_mday) }
}

fn kind_rank(kind: &str) -> u8 {
    match kind {
        "ask" => 0,
        "wait" => 1,
        _ => 2,
    }
}

fn id_number(id: &str) -> u64 {
    id.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(u64::MAX)
}

/// The items in the order of the lane: past due first, then `ask`, `wait`, `later`, then the oldest first.
pub fn sort_items(items: &[OpenItem], now: &Now) -> Vec<OpenItem> {
    let mut v: Vec<(bool, OpenItem)> = items.iter().map(|i| (due_text(&i.due, now).1, i.clone())).collect();
    v.sort_by(|(oa, a), (ob, b)| {
        (!oa, kind_rank(&a.kind), &a.since, id_number(&a.id)).cmp(&(!ob, kind_rank(&b.kind), &b.since, id_number(&b.id)))
    });
    v.into_iter().map(|(_, i)| i).collect()
}

/// A worker pane as an item looks for it: pane id, pane name, the claude session id of the pane ("" when none).
pub struct PaneRef<'a> {
    pub id: u32,
    pub name: &'a str,
    pub session_id: &'a str,
}

/// The pane an item belongs to: its worker's name (from the focus record) names a pane, else the item's `session` is `cli_<sid>` of a
/// pane's session. None: retired, in another window, or no worker at all.
pub fn link_worker(item: &OpenItem, panes: &[PaneRef]) -> Option<u32> {
    if !item.worker.is_empty() {
        if let Some(p) = panes.iter().find(|p| p.name == item.worker) {
            return Some(p.id);
        }
    }
    let sid = item.session.strip_prefix("cli_").filter(|s| !s.is_empty())?;
    panes.iter().find(|p| p.session_id == sid).map(|p| p.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(ui: &str) -> Worker {
        Worker { ui: ui.into(), ..Worker::default() }
    }
    fn dead(status: Option<i64>, stopped: bool) -> Worker {
        Worker { dead: true, exit_status: status, stopped, ui: "idle".into(), ..Worker::default() }
    }
    fn ended(id: u32, ago_ms: u64) -> Worker {
        Worker { id, dead: true, exit_status: Some(0), ended_ms: Some(ago_ms), quiet_ms: ago_ms + 5, ..Worker::default() }
    }

    /// The table of docs/dashboard/README.md, written out row by row (not derived from `column_of`).
    fn expected(dead: bool, stopped: bool, status: Option<i64>, ui: &str) -> Lane {
        match (dead, stopped, status, ui) {
            (true, true, _, _) => Lane::Done,
            (true, false, Some(0), _) => Lane::Done,
            (true, false, _, _) => Lane::NeedsYou,
            (false, _, _, "busy") => Lane::Working,
            (false, _, _, "trust" | "dialog" | "held" | "permission") => Lane::NeedsYou,
            (false, _, _, "idle") => Lane::Idle,
            (false, _, _, _) => Lane::Working, // starting, and any ui the build does not know
        }
    }

    #[test]
    fn column_of_is_total() {
        let uis = ["starting", "idle", "busy", "trust", "dialog", "permission", "held", "", "no claude", "wat"];
        let mut n = 0;
        for dead in [false, true] {
            for stopped in [false, true] {
                for status in [None, Some(0), Some(1), Some(-9), Some(137)] {
                    for ui in uis {
                        let wk = Worker { dead, stopped, exit_status: status, ui: ui.into(), ..Worker::default() };
                        let got = column_of(&wk);
                        assert_ne!(got, Lane::Items, "{wk:?}");
                        assert_eq!(got, expected(dead, stopped, status, ui), "{wk:?}");
                        // lanes() puts it in exactly that one column (a lone Done worker is within the cap)
                        let p = lanes(std::slice::from_ref(&wk));
                        let all: Vec<Lane> = Lane::ALL.into_iter().filter(|l| p.of(*l) == [0]).collect();
                        assert_eq!(all, vec![got], "{wk:?}");
                        n += 1;
                    }
                }
            }
        }
        assert_eq!(n, 2 * 2 * 5 * 10);
    }

    #[test]
    fn the_decisions_p2_p3_and_the_crash_cases() {
        // P2: a crash or a kill by signal needs you; stopped on purpose or status 0 is done
        assert_eq!(column_of(&dead(Some(1), false)), Lane::NeedsYou);
        assert_eq!(column_of(&dead(None, false)), Lane::NeedsYou);
        assert_eq!(column_of(&dead(Some(0), false)), Lane::Done);
        assert_eq!(column_of(&dead(None, true)), Lane::Done);
        assert_eq!(column_of(&dead(Some(137), true)), Lane::Done);
        // P3: still starting is working, not idle
        assert_eq!(column_of(&w("starting")), Lane::Working);
        assert_eq!(column_of(&w("")), Lane::Working);
        assert_eq!(column_of(&w("idle")), Lane::Idle);
        assert_eq!(column_of(&w("held")), Lane::NeedsYou);
    }

    #[test]
    fn glyph_and_row_2_follow_the_table() {
        assert_eq!(glyph(&w("busy")).0, '●');
        assert_eq!(glyph(&w("starting")).0, '◌');
        assert_eq!(glyph(&w("idle")).0, '○');
        for ui in ["trust", "dialog", "permission", "held"] {
            assert_eq!(glyph(&w(ui)), ('!', Color::Red));
        }
        assert_eq!(glyph(&dead(Some(1), false)), ('✗', Color::Red));
        assert_eq!(glyph(&dead(Some(0), false)), ('✓', Color::Green));
        assert_eq!(glyph(&dead(None, true)).0, '✓');

        assert_eq!(line2(&w("busy"), "Edited main.rs"), "Edited main.rs");
        assert_eq!(line2(&w("idle"), "done: 3 files"), "done: 3 files");
        let mut t = w("trust");
        t.title = "Is this a project you created or one you trust?".into();
        assert_eq!(line2(&t, "ignored"), t.title);
        t.title.clear();
        assert_eq!(line2(&t, "ignored"), "trust this folder?");
        let mut p = w("permission");
        p.title = "Do you want to proceed?".into();
        assert_eq!(line2(&p, ""), "Do you want to proceed?");
        assert_eq!(line2(&dead(Some(1), false), "x"), "ended (status 1)");
        assert_eq!(line2(&dead(None, false), "x"), "ended (no status)");
        assert_eq!(line2(&dead(Some(0), false), "x"), "ended (status 0)");
        assert_eq!(line2(&dead(Some(143), true), "x"), "stopped");
    }

    #[test]
    fn age_reads_12s_3m_1h() {
        assert_eq!([0, 999, 12_000, 59_999, 60_000, 185_000, 3_599_000, 3_600_000, 90_000_000].map(age), ["0s", "0s", "12s", "59s", "1m", "3m", "59m", "1h", "25h"]);
        // an ended card shows the time since it ended, a live one the time in its present state
        let mut e = dead(Some(0), false);
        e.quiet_ms = 5_000;
        e.ended_ms = Some(540_000);
        assert_eq!(e.age_ms(), 540_000);
        e.ended_ms = None;
        assert_eq!(e.age_ms(), 5_000);
        let mut l = w("busy");
        l.quiet_ms = 1_000;
        l.since_ms = 12_000;
        assert_eq!(l.age_ms(), 12_000, "not the time since its last output: a busy pane writes all the time");
    }

    #[test]
    fn done_shows_only_the_ten_most_recently_ended_newest_first() {
        // 14 ended workers, listed oldest first (id 0 ended longest ago): the 10 newest are ids 4..=13, newest id 13 first
        let ws: Vec<Worker> = (0..14).map(|i| ended(i, (14 - i as u64) * 60_000)).collect();
        let p = lanes(&ws);
        let ids: Vec<u32> = p.done.iter().map(|&i| ws[i].id).collect();
        assert_eq!(ids, (4..14).rev().collect::<Vec<u32>>());
        assert_eq!(p.done.len(), DONE_MAX);
        // the same, listed newest first and shuffled: only the end time counts, not the position
        let mut shuffled = ws.clone();
        shuffled.reverse();
        shuffled.swap(0, 7);
        let ids2: Vec<u32> = lanes(&shuffled).done.iter().map(|&i| shuffled[i].id).collect();
        assert_eq!(ids2, ids);
        // exactly 10 ended: all shown; 11: the oldest drops
        assert_eq!(lanes(&ws[..10]).done.len(), 10);
        assert_eq!(lanes(&ws[..11]).done.len(), 10);
        assert!(!lanes(&ws[..11]).done.iter().any(|&i| ws[i].id == 0));
    }

    #[test]
    fn done_ranks_by_the_end_time_not_by_the_last_output() {
        // "old" wrote its last line long ago but was stopped just now: it ended most recently
        let old = Worker { id: 1, dead: true, stopped: true, quiet_ms: 3_600_000, ended_ms: Some(1_000), ..Worker::default() };
        let other = ended(2, 60_000);
        let ws = [other, old];
        let ids: Vec<u32> = lanes(&ws).done.iter().map(|&i| ws[i].id).collect();
        assert_eq!(ids, [1, 2]);
        // no end time known: the quiet time stands in; equal times keep the worker order
        let a = Worker { id: 5, dead: true, exit_status: Some(0), quiet_ms: 10, ..Worker::default() };
        let b = Worker { id: 6, ..a.clone() };
        let ws = [a, b];
        let ids: Vec<u32> = lanes(&ws).done.iter().map(|&i| ws[i].id).collect();
        assert_eq!(ids, [5, 6]);
    }

    #[test]
    fn the_cap_is_for_done_only_and_other_columns_keep_the_worker_order() {
        let mut ws: Vec<Worker> = vec![];
        for i in 0..12u32 {
            ws.push(Worker { id: i, ui: "busy".into(), quiet_ms: 1000 * (12 - i as u64), ..Worker::default() });
        }
        for i in 12..24u32 {
            ws.push(Worker { id: i, dead: true, exit_status: Some(1), ended_ms: Some(i as u64), ..Worker::default() }); // 12 crashed
        }
        for i in 24..40u32 {
            ws.push(Worker { id: i, ui: "idle".into(), ..Worker::default() });
        }
        let p = lanes(&ws);
        assert_eq!(p.working, (0..12).collect::<Vec<usize>>(), "never re-sorted by time");
        assert_eq!(p.needs_you, (12..24).collect::<Vec<usize>>(), "12 crashed workers are all shown");
        assert_eq!(p.idle, (24..40).collect::<Vec<usize>>());
        assert!(p.done.is_empty());
        assert_eq!(p.of(Lane::Items), &[] as &[usize]);
    }

    // ---- workers stopped with a summary (no pane): their records share the Done column ------------------------------------------------

    #[test]
    fn records_and_ended_panes_share_one_cap_of_ten_ordered_by_the_end_time() {
        // 6 ended panes (ages 10 s, 20 s ... 60 s) and 6 records (ages 15 s, 25 s ... 65 s): the 10 youngest of the 12, newest first
        let ws: Vec<Worker> = (0..6).map(|i| Worker { name: format!("p{i}"), ..ended(i, (i as u64 + 1) * 10_000) }).collect();
        let names: Vec<String> = (0..6).map(|i| format!("r{i}")).collect();
        let ended: Vec<(&str, u64)> = names.iter().enumerate().map(|(i, n)| (n.as_str(), i as u64 * 10_000 + 15_000)).collect();
        let p = lanes_with(&ws, &ended);
        let order: Vec<String> = p.done_order.iter().map(|d| match d { DoneRef::Worker(i) => ws[*i].name.clone(), DoneRef::Ended(j) => ended[*j].0.to_string() }).collect();
        assert_eq!(order, ["p0", "r0", "p1", "r1", "p2", "r2", "p3", "r3", "p4", "r4"], "{order:?}");
        assert_eq!((p.done_total, p.done.len(), p.ended.len()), (12, 5, 5), "p5 and r5 are the two that dropped out");
        // only records: ten of fifteen
        let many: Vec<(&str, u64)> = (0..15).map(|i| ("x", i as u64 * 1000)).collect::<Vec<_>>();
        let names: Vec<String> = (0..15).map(|i| format!("x{i}")).collect();
        let many: Vec<(&str, u64)> = many.iter().enumerate().map(|(i, (_, a))| (names[i].as_str(), *a)).collect();
        let p = lanes_with(&[], &many);
        assert_eq!((p.done_order.len(), p.done_total), (DONE_MAX, 15));
        assert_eq!(p.done_order[0], DoneRef::Ended(0), "the youngest first");
        // no records: exactly lanes()
        assert_eq!(lanes_with(&ws, &[]), lanes(&ws));
    }

    #[test]
    fn a_record_stands_for_the_ended_pane_of_its_name_and_gives_way_to_a_pane_that_lives_or_crashed() {
        let gone = Worker { name: "gone".into(), ..ended(1, 60_000) };
        let live = Worker { id: 2, name: "live".into(), ui: "busy".into(), ..Worker::default() };
        let crashed = Worker { id: 3, name: "crashed".into(), dead: true, exit_status: Some(1), ended_ms: Some(1000), ..Worker::default() };
        let ws = [gone, live, crashed];
        let ended = [("gone", 5_000), ("live", 6_000), ("crashed", 7_000), ("nobody", 8_000)];
        let p = lanes_with(&ws, &ended);
        // "gone": its pane is in Done, so the record is its card (the pane's own card is not drawn twice); "nobody" has no pane: a card;
        // "live" runs again and "crashed" needs a look: no ended card for them
        assert_eq!(p.done_order, [DoneRef::Ended(0), DoneRef::Ended(3)]);
        assert!(p.done.is_empty());
        assert_eq!((p.working.clone(), p.needs_you.clone()), (vec![1], vec![2]));
        assert_eq!(p.done_total, 2);
    }

    #[test]
    fn lanes_are_in_reading_order_with_names() {
        assert_eq!(Lane::ALL.map(Lane::name), ["Open items", "Working", "Needs you", "Idle", "Done"]);
        assert_eq!(Lane::ALL.map(Lane::short), ["Items", "Working", "Needs", "Idle", "Done"]);
        assert_eq!(lanes(&[]), Placed::default());
    }

    fn item(id: &str, kind: &str, since: &str, due: &str) -> OpenItem {
        OpenItem { id: id.into(), kind: kind.into(), text: format!("text of {id}"), since: since.into(), due: due.into(), ..OpenItem::default() }
    }

    fn now() -> Now {
        Now { date: "2026-12-18".into(), time: "15:30".into() }
    }

    #[test]
    fn item_sort_and_due() {
        // 17:00 today and a date alone today, another day, none, and one already over
        assert_eq!(due_text("2026-12-18 17:00", &now()), ("17:00".to_string(), false));
        assert_eq!(due_text("2026-12-18 15:30", &now()), ("15:30".to_string(), true), "the minute itself is due");
        assert_eq!(due_text("2026-12-18 09:00", &now()), ("09:00".to_string(), true));
        assert_eq!(due_text("2026-12-18", &now()), ("today".to_string(), true), "a date alone is due from its start");
        assert_eq!(due_text("2026-12-19", &now()), ("12-19".to_string(), false));
        assert_eq!(due_text("2026-12-19 08:00", &now()), ("12-19".to_string(), false));
        assert_eq!(due_text("2026-12-17", &now()), ("12-17".to_string(), true));
        for none in ["", " ", "soon", "12-19"] {
            assert_eq!(due_text(none, &now()), (String::new(), false), "{none:?}");
        }
        let items = vec![
            item("i1", "later", "2026-12-10T09:00:00+07:00", ""),
            item("i2", "wait", "2026-12-11T09:00:00+07:00", ""),
            item("i3", "ask", "2026-12-12T09:00:00+07:00", ""),
            item("i10", "ask", "2026-12-12T09:00:00+07:00", ""),
            item("i4", "ask", "2026-12-09T09:00:00+07:00", ""),
            item("i5", "later", "2026-12-15T09:00:00+07:00", "2026-12-17"),
            item("i6", "wait", "2026-12-14T09:00:00+07:00", "2026-12-18 10:00"),
            item("i7", "ask", "2026-12-08T09:00:00+07:00", "2026-12-19"),
        ];
        let ids = |v: Vec<OpenItem>| v.into_iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(
            ids(sort_items(&items, &now())),
            ["i6", "i5", "i7", "i4", "i3", "i10", "i2", "i1"],
            "past due first (oldest first inside), then ask, wait, later, oldest first, equal times by id number"
        );
    }

    fn pane<'a>(id: u32, name: &'a str, sid: &'a str) -> PaneRef<'a> {
        PaneRef { id, name, session_id: sid }
    }

    #[test]
    fn item_link_resolution() {
        let panes = [pane(2, "ana", "sid-a"), pane(3, "bob", "sid-b"), pane(4, "cyd", "")];
        let it = |worker: &str, session: &str| OpenItem { id: "i1".into(), worker: worker.into(), session: session.into(), ..OpenItem::default() };
        assert_eq!(link_worker(&it("bob", "cli_sid-a"), &panes), Some(3), "the worker's name wins");
        assert_eq!(link_worker(&it("", "cli_sid-a"), &panes), Some(2), "no name: cli_<sid> of a pane's session");
        assert_eq!(link_worker(&it("gone", "cli_sid-b"), &panes), Some(3), "a name no pane has falls back to the session");
        assert_eq!(link_worker(&it("gone", "cli_zzz"), &panes), None, "retired: unlinked");
        assert_eq!(link_worker(&it("", ""), &panes), None, "no session: unlinked");
        assert_eq!(link_worker(&it("", "cli_"), &panes), None);
        assert_eq!(link_worker(&it("", "sid-a"), &panes), None, "a session without the cli_ prefix is not a worker id");
        assert_eq!(link_worker(&it("", "cli_"), &[pane(5, "x", "")]), None, "an empty session id never matches a pane without one");
    }
}
