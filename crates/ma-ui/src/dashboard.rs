//! The dashboard board (pure: no App, no Manager, no PTY): three columns of cards, laid out from a window rectangle and
//! drawn into a ratatui [`Buffer`]: Open items and Done at the sides, one wide Workers column between them.
//!
//! * [`Model`]: the cards of each lane (workers from [`board::lanes`], open items as given by the caller).
//! * [`split`]: where the board sits next to the master pane.
//! * [`arrange`]: the columns; under [`COLLAPSE_BELOW`] cells only the cursor's column is shown, the others are counts at
//!   the bottom. The Workers column has the sections Needs you, Working, Idle (an empty one is hidden); its cards shrink
//!   until they all fit, and when even the compact ones do not, the column scrolls by whole cards. Every worker stays a
//!   card of its own (a blank or half-block row between two). There are no pages.
//! * [`Model::step`], [`reveal`], [`wheel`]: cursor moves and scroll; the offsets live in the caller ([`Scroll`]).
//! * [`render`]: draw an [`Arranged`] board with a [`Theme`]; the selected card has a border.
use crate::board::{self, Lane, Worker};
use crate::theme::{Fill, Ink, Theme};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The narrowest board next to the master pane.
pub const MIN_BOARD: u16 = 79;
/// The master pane never gets less than this in the split.
pub const MIN_MASTER: u16 = 40;
/// From this window width the master and the board sit side by side; below it the board takes the whole window.
pub const DASH_SPLIT_MIN: u16 = 120;
/// Under this board width the side columns collapse into counts at the bottom.
pub const COLLAPSE_BELOW: u16 = MIN_BOARD;
/// Smaller than this and one line says the window is too small.
pub const MIN_ROWS: u16 = 7;
pub const MIN_COLS: u16 = 24;
const SIDE_MIN: u16 = 19;
const SIDE_MAX: u16 = 30;
/// Text lines of a side card under its first row.
const SIDE_LINES: usize = 2;

// ---------------------------------------------------------------------------------------------------------------------
// Split

/// Master width and board width side by side; the divider is the one cell between them (at x = master).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Split {
    pub master: u16,
    pub board: u16,
}

/// `master = clamp(pct% of width, 40, width - 80)`, `board = max(79, width - 1 - master)`; None below [`DASH_SPLIT_MIN`].
pub fn split(width: u16, master_pct: u16) -> Option<Split> {
    if width < DASH_SPLIT_MIN {
        return None;
    }
    let wanted = (width as u32 * master_pct as u32 / 100).min(u16::MAX as u32) as u16;
    let master = clamp_master(width, wanted);
    Some(Split { master, board: width.saturating_sub(1 + master).max(MIN_BOARD) })
}

/// A master width (a dragged divider included) clamped so the master keeps [`MIN_MASTER`] and the board keeps [`MIN_BOARD`].
pub fn clamp_master(width: u16, wanted: u16) -> u16 {
    wanted.min(width.saturating_sub(MIN_BOARD + 1)).max(MIN_MASTER)
}

// ---------------------------------------------------------------------------------------------------------------------
// Cards

/// What an open item waits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// waiting on you
    Ask,
    /// waiting on something else
    Wait,
    /// parked
    Later,
}

impl ItemKind {
    fn glyph(self) -> char {
        match self {
            ItemKind::Ask => '?',
            ItemKind::Wait => '~',
            ItemKind::Later => '-',
        }
    }
    fn word(self) -> &'static str {
        match self {
            ItemKind::Ask => "ask",
            ItemKind::Wait => "wait",
            ItemKind::Later => "later",
        }
    }
}

/// One open item as the board draws it (lane B supplies the real `OpenItem`; `ItemCard::new` is the only place it is converted).
/// The caller sorts them (overdue, kind, oldest first); the lane keeps the order given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemCard {
    pub id: String,
    pub kind: ItemKind,
    pub text: String,
    /// ready to show: `17:00` today, `12-19` another day, empty when none
    pub due: String,
    pub overdue: bool,
}

impl ItemCard {
    /// `kind` is the notes' word: `ask`, `wait`, `later` (anything else is parked).
    pub fn new(id: &str, kind: &str, text: &str, due: &str, overdue: bool) -> ItemCard {
        let kind = match kind {
            "ask" => ItemKind::Ask,
            "wait" => ItemKind::Wait,
            _ => ItemKind::Later,
        };
        ItemCard { id: id.into(), kind, text: text.into(), due: due.into(), overdue }
    }
}

/// A worker that was stopped with a summary and has no pane any more, as the Done column draws it (`Card::ended`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndedCard {
    pub name: String,
    /// time since it ended
    pub age_ms: u64,
    /// what the master said it did; the card shows the first line
    pub summary: String,
}

/// Which card the cursor is on: a worker by pane id, an item by item id, an ended worker (no pane) by name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Cursor {
    Worker(u32),
    Item(String),
    Ended(String),
}

impl Default for Cursor {
    fn default() -> Self {
        Cursor::Worker(0)
    }
}

/// A card ready to draw (the model of a worker or of an item).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Card {
    pub key: Cursor,
    pub glyph: char,
    /// worker name or item id
    pub name: String,
    /// items: `ask`/`wait`/`later`; workers: empty
    pub word: &'static str,
    /// right-aligned in row 1: a worker's time in its state, or an item's due
    pub right: String,
    /// the right part is red and bold (an overdue item)
    pub alert: bool,
    /// the main text: a worker's task or question, an item's text, a finished worker's summary
    pub line2: String,
    /// what a working worker is doing now, or the command a waiting one asks about
    pub detail: String,
    /// project folder and branch
    pub project: String,
    pub branch: String,
    /// an ended pane (its card can be opened, not answered)
    pub dead: bool,
    /// shown after the name: the agent and mode of a worker that is not Claude's
    pub tag: String,
}

impl Card {
    pub fn worker(w: &Worker, last_line: &str) -> Card {
        let lane = board::column_of(w);
        // (a line taken off claude's screen starts with its own bullet: the card has one already)
        let last_line = last_line.trim_start_matches(['⏺', '⎿', ' ']);
        let (line2, detail) = match lane {
            Lane::NeedsYou => (board::line2(w, last_line), if w.dead { w.task.clone() } else { w.asking.clone() }),
            Lane::Working => {
                let now = if w.action.is_empty() { last_line } else { &w.action };
                match w.task.is_empty() {
                    true => (now.to_string(), String::new()),
                    false => (w.task.clone(), now.to_string()),
                }
            }
            Lane::Idle => (
                [w.answer.as_str(), last_line, w.task.as_str()].into_iter().find(|s| !s.is_empty()).unwrap_or("").to_string(),
                String::new(),
            ),
            _ => (board::line2(w, last_line), String::new()),
        };
        Card {
            key: Cursor::Worker(w.id),
            glyph: board::glyph(w).0,
            name: w.name.clone(),
            word: "",
            right: board::age(w.age_ms()),
            alert: false,
            line2,
            detail,
            project: w.project.clone(),
            branch: w.branch.clone(),
            dead: w.dead,
            tag: w.tag.clone(),
        }
    }

    pub fn ended(e: &EndedCard) -> Card {
        Card {
            key: Cursor::Ended(e.name.clone()),
            glyph: '✓',
            name: e.name.clone(),
            right: board::age(e.age_ms),
            line2: e.summary.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string(),
            dead: true,
            tag: String::new(),
            ..Card::default()
        }
    }

    pub fn item(i: &ItemCard) -> Card {
        Card {
            key: Cursor::Item(i.id.clone()),
            glyph: i.kind.glyph(),
            name: i.id.clone(),
            word: i.kind.word(),
            right: i.due.clone(),
            alert: i.overdue,
            line2: i.text.clone(),
            ..Card::default()
        }
    }
}

fn ix(lane: Lane) -> usize {
    Lane::ALL.iter().position(|l| *l == lane).unwrap_or(0)
}

/// The columns, left to right.
pub const ITEMS: usize = 0;
pub const WORKERS: usize = 1;
pub const DONE: usize = 2;

/// The lanes (indexes into `Lane::ALL`) a column shows, top to bottom.
fn lanes_of(column: usize) -> &'static [usize] {
    match column {
        ITEMS => &[0],
        WORKERS => &[2, 1, 3], // Needs you, Working, Idle
        _ => &[4],
    }
}

fn column_of_lane(lane: usize) -> usize {
    match lane {
        0 => ITEMS,
        4 => DONE,
        _ => WORKERS,
    }
}

/// The cards of every lane, in lane order `Lane::ALL`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    pub lanes: [Vec<Card>; 5],
    /// hand-written legacy rows, counted not shown (a last dim line of the Items column)
    pub legacy: usize,
    /// `items.json` could not be read (the Items column says so)
    pub unreadable: bool,
    /// ended workers (panes and records) the Done column does not show: older than the last ten
    pub done_hidden: usize,
}

impl Model {
    /// `last_lines[i]` is the last output line of `workers[i]` ("" when not read); the Done cap and the worker order are `board::lanes`.
    pub fn build(workers: &[Worker], last_lines: &[String], items: &[ItemCard], ended: &[EndedCard], legacy: usize, unreadable: bool) -> Model {
        let times: Vec<(&str, u64)> = ended.iter().map(|e| (e.name.as_str(), e.age_ms)).collect();
        let placed = board::lanes_with(workers, &times);
        let mut m = Model { legacy, unreadable, done_hidden: placed.done_total - placed.done_order.len(), ..Model::default() };
        m.lanes[0] = items.iter().map(Card::item).collect();
        let worker_card = |i: usize| Card::worker(&workers[i], last_lines.get(i).map(String::as_str).unwrap_or(""));
        m.lanes[ix(Lane::Done)] = placed
            .done_order
            .iter()
            .map(|d| match *d {
                board::DoneRef::Worker(i) => worker_card(i),
                board::DoneRef::Ended(j) => Card::ended(&ended[j]),
            })
            .collect();
        for lane in [Lane::Working, Lane::NeedsYou, Lane::Idle] {
            m.lanes[ix(lane)] = placed.of(lane).iter().map(|&i| worker_card(i)).collect();
        }
        m
    }

    pub fn cards(&self, lane: Lane) -> &[Card] {
        &self.lanes[ix(lane)]
    }

    pub fn total(&self) -> usize {
        self.lanes.iter().map(Vec::len).sum()
    }

    /// (lane index, row) of a card, None when it is not on the board (any more).
    pub fn locate(&self, c: &Cursor) -> Option<(usize, usize)> {
        self.lanes.iter().enumerate().find_map(|(l, cards)| cards.iter().position(|k| &k.key == c).map(|r| (l, r)))
    }

    pub fn key_at(&self, lane: usize, row: usize) -> Option<Cursor> {
        self.lanes.get(lane)?.get(row).map(|c| c.key.clone())
    }

    /// The column a card is in.
    pub fn column(&self, c: &Cursor) -> Option<usize> {
        self.locate(c).map(|(l, _)| column_of_lane(l))
    }

    /// The cards of a column, top to bottom.
    fn keys(&self, column: usize) -> Vec<Cursor> {
        lanes_of(column).iter().flat_map(|&l| self.lanes[l].iter().map(|c| c.key.clone())).collect()
    }

    pub(crate) fn count(&self, column: usize) -> usize {
        lanes_of(column).iter().map(|&l| self.lanes[l].len()).sum()
    }

    /// The top card of a column.
    pub fn start_of(&self, column: usize) -> Option<Cursor> {
        self.keys(column).first().cloned()
    }

    /// First / last card in reading order (column by column, top to bottom).
    pub fn first(&self) -> Option<Cursor> {
        (0..3).find_map(|c| self.keys(c).first().cloned())
    }
    pub fn last(&self) -> Option<Cursor> {
        (0..3).rev().find_map(|c| self.keys(c).last().cloned())
    }
    /// The first worker, else the first card: where a board that shows one column starts.
    pub fn first_worker(&self) -> Option<Cursor> {
        self.keys(WORKERS).first().cloned().or_else(|| self.first())
    }

    /// The cursor after a key. A cursor that is no longer on the board (or none) goes to the first card, Shift-Tab to the last.
    pub fn step(&self, cur: Option<&Cursor>, mv: Move) -> Moved {
        let Some(first) = self.first() else { return Moved::Leave };
        let at = cur.and_then(|c| {
            let col = self.column(c)?;
            let keys = self.keys(col);
            keys.iter().position(|k| k == c).map(|r| (col, r, keys))
        });
        let Some((col, r, keys)) = at else {
            return Moved::To(if mv == Move::Prev { self.last().unwrap_or(first) } else { first });
        };
        let here = |row: usize| Moved::To(keys[row.min(keys.len() - 1)].clone());
        match mv {
            Move::Up => here(r.saturating_sub(1)),
            Move::Down => here(r + 1),
            Move::Home => here(0),
            Move::End => here(keys.len() - 1),
            Move::Left | Move::Right => {
                let order: Vec<usize> = if mv == Move::Left { (0..col).rev().collect() } else { (col + 1..3).collect() };
                match order.into_iter().map(|k| self.keys(k)).find(|k| !k.is_empty()) {
                    Some(k) => Moved::To(k[r.min(k.len() - 1)].clone()),
                    None => here(r),
                }
            }
            Move::Next if r + 1 < keys.len() => here(r + 1),
            Move::Next => (col + 1..3).find_map(|k| self.keys(k).first().cloned()).map_or(Moved::Leave, Moved::To),
            Move::Prev if r > 0 => here(r - 1),
            Move::Prev => (0..col).rev().find_map(|k| self.keys(k).last().cloned()).map_or(Moved::Leave, Moved::To),
        }
    }
}

/// A key on the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    /// Tab
    Next,
    /// Shift-Tab
    Prev,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Moved {
    To(Cursor),
    /// Tab past the last card (or Shift-Tab before the first, or no card at all): the keyboard goes back to the master
    Leave,
}

// ---------------------------------------------------------------------------------------------------------------------
// Arranging

/// What is scrolled, kept by the caller and clamped by [`arrange`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scroll {
    /// per column: the side columns by cards, the Workers column by rows
    pub at: [usize; 3],
    /// the column a narrow board shows (the cursor's)
    pub shown: usize,
}

impl Default for Scroll {
    fn default() -> Self {
        Scroll { at: [0; 3], shown: WORKERS }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Geometry {
    /// three columns side by side
    Columns,
    /// one column, the others as counts at the bottom
    One,
    /// nothing fits: one line says so
    TooSmall,
}

/// How much of a worker card is drawn, roomiest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// padded, with chips and the answer key
    Full,
    /// padded, without them
    Padded,
    /// no padding: name, task and action, a blank row between cards
    Compact,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedCard {
    /// index into `Model::lanes[lane]`
    pub row: usize,
    pub rect: Rect,
    /// where the state glyph of a worker is (the window draws its animated dot there)
    pub dot: Option<(u16, u16)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneView {
    pub lane: Lane,
    /// the column (items, done) or the section (its heading and cards)
    pub rect: Rect,
    pub total: usize,
    /// cards hidden above and below the visible ones
    pub above: usize,
    pub below: usize,
    pub cards: Vec<PlacedCard>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnView {
    pub column: usize,
    /// empty when the column is collapsed
    pub rect: Rect,
    /// under the column's heading
    pub body: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arranged {
    pub area: Rect,
    pub geometry: Geometry,
    /// the size of the worker cards
    pub level: Level,
    pub columns: Vec<ColumnView>,
    /// one per lane, in `Lane::ALL` order
    pub lanes: Vec<LaneView>,
    /// the section headings on screen
    pub headings: Vec<(Lane, Rect)>,
    /// the counts of the collapsed columns
    pub counts: Vec<(usize, Rect)>,
    /// the scroll offsets as used (clamped)
    pub scroll: Scroll,
    /// cards hidden above / below, per column
    pub hidden: [(usize, usize); 3],
    /// the dim line "+N legacy rows"
    pub foot: Option<Rect>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Card(Cursor),
    /// the count of a collapsed column
    Count(usize),
    None,
}

fn inside(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

impl Arranged {
    pub fn lane(&self, lane: Lane) -> Option<&LaneView> {
        self.lanes.iter().find(|v| v.lane == lane)
    }

    /// What is under a cell (for the mouse).
    pub fn hit(&self, model: &Model, x: u16, y: u16) -> Hit {
        for v in &self.lanes {
            for c in &v.cards {
                if inside(c.rect, x, y) {
                    if let Some(k) = model.key_at(ix(v.lane), c.row) {
                        return Hit::Card(k);
                    }
                }
            }
        }
        self.counts.iter().find(|(_, r)| inside(*r, x, y)).map_or(Hit::None, |(c, _)| Hit::Count(*c))
    }

    /// The column under a cell (for the wheel).
    pub fn column_at(&self, x: u16, y: u16) -> Option<usize> {
        self.columns.iter().find(|c| inside(c.rect, x, y)).map(|c| c.column)
    }
}

/// One thing of the Workers column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Gap,
    Heading(usize),
    /// lane, row, height
    Card(usize, usize, u16),
}

impl Entry {
    fn rows(self) -> u16 {
        match self {
            Entry::Card(_, _, h) => h,
            _ => 1,
        }
    }
}

fn worker_rows(c: &Card, lane: usize, level: Level) -> u16 {
    let some = |s: &str| u16::from(!s.is_empty());
    if lane == ix(Lane::Idle) {
        return 1;
    }
    let body = some(&c.line2) + some(&c.detail);
    if lane == ix(Lane::NeedsYou) {
        match level {
            Level::Full => 4 + body,
            Level::Padded => 3 + body,
            Level::Compact => 1 + body,
        }
    } else {
        match level {
            Level::Full => 3 + body + u16::from(!c.project.is_empty()),
            Level::Padded => 3 + body,
            Level::Compact => 1 + body,
        }
    }
}

fn entries(model: &Model, level: Level) -> Vec<Entry> {
    let mut out = vec![];
    for &l in lanes_of(WORKERS) {
        if model.lanes[l].is_empty() {
            continue;
        }
        out.push(Entry::Gap);
        out.push(Entry::Heading(l));
        for (row, c) in model.lanes[l].iter().enumerate() {
            // never a solid block: padded cards bring their half rows, the others get a blank one
            if row > 0 && (level == Level::Compact || l == ix(Lane::Idle)) {
                out.push(Entry::Gap);
            }
            out.push(Entry::Card(l, row, worker_rows(c, l, level)));
        }
    }
    out
}

/// The roomiest level at which every worker fits in `rows`; else compact cards, which scroll.
fn fit_level(model: &Model, rows: u16) -> (Level, Vec<Entry>) {
    for level in [Level::Full, Level::Padded] {
        let e = entries(model, level);
        if e.iter().map(|e| e.rows() as usize).sum::<usize>() <= rows as usize {
            return (level, e);
        }
    }
    (Level::Compact, entries(model, Level::Compact))
}

/// What of `all` is on screen when card `first` (counted over the sections) is the top one, each with its row below the
/// top. Its section's heading stays above it. Only whole cards; the top one is clipped when the column is lower than it.
fn window(all: &[Entry], first: usize, rows: u16) -> Vec<(Entry, u16)> {
    let cards = all.iter().enumerate().filter(|(_, e)| matches!(e, Entry::Card(..)));
    let Some((from, lane)) = cards.map(|(k, e)| (k, if let Entry::Card(l, ..) = *e { l } else { 0 })).nth(first) else { return vec![] };
    let top = [Entry::Gap, Entry::Heading(lane)];
    let (mut y, mut heading, mut out) = (0u16, None, vec![]);
    for &e in top.iter().chain(&all[from..]) {
        match e {
            Entry::Gap => y += 1,
            Entry::Heading(_) => {
                heading = Some((e, y));
                y += 1;
            }
            Entry::Card(l, row, h) => {
                let h = if out.is_empty() { h.min(rows.saturating_sub(y)) } else { h };
                if h == 0 || y + h > rows {
                    break;
                }
                // (a heading is drawn only with a card under it)
                out.extend(heading.take());
                out.push((Entry::Card(l, row, h), y));
                y += h;
            }
        }
    }
    out
}

fn place_workers(model: &Model, body: Rect, scroll: usize, a: &mut Arranged) {
    let (level, all) = fit_level(model, body.height);
    let total = model.count(WORKERS);
    let shown = |first| window(&all, first, body.height).iter().filter(|(e, _)| matches!(e, Entry::Card(..))).count();
    // scrolled no further than the first position that reaches the last card
    let max = (0..total).find(|&s| s + shown(s) >= total).unwrap_or(total.saturating_sub(1));
    let first = scroll.min(max);
    a.level = level;
    a.scroll.at[WORKERS] = first;
    for (e, y) in window(&all, first, body.height) {
        match e {
            Entry::Card(l, row, h) => {
                let rect = Rect::new(body.x, body.y + y, body.width, h);
                let pad = u16::from(h > 2 && level <= Level::Padded);
                let dot = Some((rect.x + 3, rect.y + pad));
                a.lanes[l].cards.push(PlacedCard { row, rect, dot });
                grow(&mut a.lanes[l].rect, rect);
            }
            Entry::Heading(l) => {
                let rect = Rect::new(body.x, body.y + y, body.width, 1);
                a.headings.push((Lane::ALL[l], rect));
                grow(&mut a.lanes[l].rect, rect);
            }
            Entry::Gap => {}
        }
    }
    let last = first + a.lanes.iter().filter(|v| column_of_lane(ix(v.lane)) == WORKERS).map(|v| v.cards.len()).sum::<usize>();
    a.hidden[WORKERS] = (first, total - last);
    let mut start = 0;
    for &l in lanes_of(WORKERS) {
        let n = model.lanes[l].len();
        a.lanes[l].above = first.saturating_sub(start).min(n);
        a.lanes[l].below = (start + n).saturating_sub(last).min(n);
        start += n;
    }
}

fn grow(r: &mut Rect, with: Rect) {
    *r = if r.width == 0 { with } else { r.union(with) };
}

/// Rows of a side card: its first row and up to two of text.
fn side_rows(c: &Card, width: u16) -> u16 {
    1 + wrap(&c.line2, side_text_width(width), SIDE_LINES).len() as u16
}

fn side_text_width(card: u16) -> usize {
    card.saturating_sub(4) as usize
}

/// The side cards from `first` that fit in `rows` (a blank row above each, one under the last).
fn side_fit(heights: &[u16], first: usize, rows: u16) -> usize {
    let mut used = 1u16;
    heights[first..].iter().take_while(|&&h| {
        used = used.saturating_add(h + 1);
        used <= rows
    }).count()
}

fn place_side(model: &Model, column: usize, body: Rect, scroll: usize, a: &mut Arranged) {
    let l = lanes_of(column)[0];
    let cards = &model.lanes[l];
    let mut rows = body.height;
    if column == ITEMS && model.legacy > 0 && rows >= 2 {
        a.foot = Some(Rect::new(body.x, body.y + rows - 1, body.width, 1));
        rows -= 1;
    }
    if cards.is_empty() {
        return;
    }
    let mut heights: Vec<u16> = cards.iter().map(|c| side_rows(c, body.width)).collect();
    // too low for even one padded card: one row each
    if rows < 5 {
        heights = vec![1; cards.len()];
    } else if side_fit(&heights, 0, rows) < cards.len() {
        // they do not all fit with two lines of text: one line each, and scroll from there
        heights.iter_mut().for_each(|h| *h = (*h).min(2));
    }
    let flat = rows < 5;
    let fits = |first: usize, rows: u16| if flat { (cards.len() - first).min(rows as usize) } else { side_fit(&heights, first, rows) };
    // not everything fits: the last row counts what is hidden
    if fits(0, rows) < cards.len() && rows >= 2 {
        rows -= 1;
    }
    let max = (0..cards.len()).find(|&s| s + fits(s, rows) >= cards.len()).unwrap_or(cards.len() - 1);
    let first = scroll.min(max);
    let n = fits(first, rows).max(1).min(cards.len() - first);
    let mut y = body.y;
    for row in first..first + n {
        y += u16::from(!flat);
        let h = heights[row].min(body.y + body.height - y.min(body.y + body.height));
        if h == 0 {
            break;
        }
        let rect = Rect::new(body.x, y, body.width, h);
        let dot = matches!(cards[row].key, Cursor::Worker(_)).then(|| (rect.x + 2, rect.y));
        a.lanes[l].cards.push(PlacedCard { row, rect, dot });
        y += h;
    }
    a.scroll.at[column] = first;
    let placed = a.lanes[l].cards.len();
    a.lanes[l].above = first;
    a.lanes[l].below = cards.len() - first - placed;
    a.hidden[column] = (first, cards.len() - first - placed);
}

/// Lay the board out in `area`. Pure: the same model, scroll and area always give the same placement.
pub fn arrange(area: Rect, model: &Model, scroll: &Scroll) -> Arranged {
    let geometry = if area.width < MIN_COLS || area.height < MIN_ROWS {
        Geometry::TooSmall
    } else if area.width >= COLLAPSE_BELOW {
        Geometry::Columns
    } else {
        Geometry::One
    };
    let mut a = Arranged {
        area,
        geometry,
        level: Level::Full,
        columns: vec![],
        lanes: Lane::ALL.iter().map(|&lane| LaneView { lane, rect: Rect::default(), total: model.cards(lane).len(), above: 0, below: 0, cards: vec![] }).collect(),
        headings: vec![],
        counts: vec![],
        scroll: *scroll,
        hidden: [(0, 0); 3],
        foot: None,
    };
    let rects: [Rect; 3] = match geometry {
        Geometry::TooSmall => return a,
        Geometry::Columns => {
            let side = (area.width as u32 * 20 / 100).clamp(SIDE_MIN as u32, SIDE_MAX as u32) as u16;
            let mid = area.width - 2 * side - 2;
            [
                Rect::new(area.x, area.y, side, area.height),
                Rect::new(area.x + side + 1, area.y, mid, area.height),
                Rect::new(area.x + side + mid + 2, area.y, side, area.height),
            ]
        }
        Geometry::One => {
            let shown = scroll.shown.min(2);
            let footer = area.y + area.height - 1;
            let mut x = area.x + 1;
            for c in (0..3).filter(|&c| c != shown) {
                let w = (count_label(model, c).width() as u16).min((area.x + area.width).saturating_sub(x));
                a.counts.push((c, Rect::new(x, footer, w, 1)));
                x = (x + w + 3).min(area.x + area.width);
            }
            std::array::from_fn(|c| if c == shown { Rect::new(area.x, area.y, area.width, area.height - 1) } else { Rect::default() })
        }
    };
    for (column, rect) in rects.into_iter().enumerate() {
        let body = if rect.width == 0 { Rect::default() } else { Rect::new(rect.x + 1, rect.y + 2, rect.width - 2, rect.height - 3) };
        a.columns.push(ColumnView { column, rect, body });
        if rect.width == 0 {
            continue;
        }
        if column == WORKERS {
            place_workers(model, body, scroll.at[column], &mut a);
        } else {
            place_side(model, column, body, scroll.at[column], &mut a);
            a.lanes[lanes_of(column)[0]].rect = rect;
        }
    }
    a
}

/// Show the cursor's column and scroll it just enough that its card is on screen.
pub fn reveal(area: Rect, model: &Model, scroll: &mut Scroll, cur: &Cursor) {
    let Some((l, row)) = model.locate(cur) else { return };
    let column = column_of_lane(l);
    scroll.shown = column;
    let a = arrange(area, model, scroll);
    if a.geometry == Geometry::TooSmall {
        return;
    }
    scroll.at[column] = a.scroll.at[column];
    // the card's place among the column's cards: the offsets count cards
    let at = match column {
        WORKERS => lanes_of(WORKERS).iter().take_while(|&&x| x != l).map(|&x| model.lanes[x].len()).sum::<usize>() + row,
        _ => row,
    };
    let on = |s: &Scroll| arrange(area, model, s).lanes[l].cards.iter().any(|p| p.row == row);
    if at < scroll.at[column] {
        scroll.at[column] = at;
    }
    while scroll.at[column] < at && !on(scroll) {
        scroll.at[column] += 1;
    }
}

/// The wheel: scroll a column by `delta` cards, kept inside its range. A worker card is tall: one a notch.
pub fn wheel(area: Rect, model: &Model, scroll: &mut Scroll, column: usize, delta: isize) {
    let delta = if column == WORKERS { delta.signum() } else { delta };
    scroll.at[column] = (scroll.at[column] as isize + delta).max(0) as usize;
    scroll.at[column] = arrange(area, model, scroll).scroll.at[column];
}

// ---------------------------------------------------------------------------------------------------------------------
// Text

fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Display width of the longest prefix of `s` that ends between two glyphs and is at most `w` wide: a combining mark, a
/// variation selector or a joiner stays with its base, and the prefix never ends on a joiner.
fn cut_at(s: &str, w: usize) -> usize {
    let ends: Vec<usize> = s.char_indices().map(|(i, _)| i).skip(1).chain([s.len()]).collect();
    for &k in ends.iter().rev() {
        let next_joins = s[k..].chars().next().is_some_and(|c| c.width() == Some(0));
        let ends_on_joiner = s[..k].ends_with('\u{200d}');
        if !next_joins && !ends_on_joiner && s[..k].width() <= w {
            return k;
        }
    }
    0
}

/// `s` cut with `…` so it is at most `w` cells wide (control characters become spaces).
pub fn fit(s: &str, w: usize) -> String {
    let s = clean(s);
    if s.width() <= w {
        return s;
    }
    if w == 0 {
        return String::new();
    }
    let k = cut_at(&s, w - 1);
    format!("{}…", &s[..k])
}

fn put(buf: &mut Buffer, x: u16, y: u16, w: u16, s: &str, style: Style) -> u16 {
    if w == 0 {
        return 0;
    }
    let t = fit(s, w as usize);
    let used = t.width() as u16;
    buf.set_stringn(x, y, &t, w as usize, style);
    used
}

fn hline(buf: &mut Buffer, x: u16, y: u16, w: u16, ch: char, style: Style) {
    for i in 0..w {
        buf[(x + i, y)].set_char(ch).set_style(style);
    }
}

/// `text` in at most `lines` lines of `width` cells, broken at blanks; the last one ends in `…` when there is more.
pub fn wrap(text: &str, width: usize, lines: usize) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    if width == 0 {
        return out;
    }
    let text = clean(text);
    let mut words = text.split_whitespace().peekable();
    while out.len() < lines && words.peek().is_some() {
        if out.len() + 1 == lines {
            let rest: Vec<&str> = words.by_ref().collect();
            out.push(fit(&rest.join(" "), width));
            break;
        }
        let mut line = String::new();
        while let Some(w) = words.peek() {
            if line.is_empty() {
                line = w.to_string();
            } else if line.width() + 1 + w.width() <= width {
                line.push(' ');
                line.push_str(w);
            } else {
                break;
            }
            words.next();
        }
        out.push(fit(&line, width));
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------------
// Drawing

struct Paint<'a> {
    buf: &'a mut Buffer,
    theme: &'a Theme,
}

impl Paint<'_> {
    /// Text in `style` over what is already there; returns the cells used.
    fn text(&mut self, x: u16, y: u16, w: u16, s: &str, style: Style) -> u16 {
        put(self.buf, x, y, w, s, style)
    }

    fn fill(&mut self, r: Rect, fill: Fill) {
        if let Some(bg) = self.theme.bg(fill) {
            self.buf.set_style(r, Style::new().bg(bg));
        }
    }

    /// A box over the edge of `r`; `fill` colours the whole of it but the corners.
    fn frame(&mut self, r: Rect, style: Style, heavy: bool) {
        if r.width < 2 || r.height < 2 {
            return;
        }
        let [tl, tr, bl, br, h, v] = if heavy { ['┏', '┓', '┗', '┛', '━', '┃'] } else { ['╭', '╮', '╰', '╯', '─', '│'] };
        let (x1, y1) = (r.x + r.width - 1, r.y + r.height - 1);
        hline(self.buf, r.x, r.y, r.width, h, style);
        hline(self.buf, r.x, y1, r.width, h, style);
        self.sides(Rect::new(r.x, r.y + 1, r.width, r.height - 2), v, style);
        for (x, y, c) in [(r.x, r.y, tl), (x1, r.y, tr), (r.x, y1, bl), (x1, y1, br)] {
            self.buf[(x, y)].set_char(c);
        }
    }

    fn sides(&mut self, r: Rect, ch: char, style: Style) {
        for y in r.y..r.y + r.height {
            for x in [r.x, r.x + r.width - 1] {
                self.buf[(x, y)].set_char(ch).set_style(style);
            }
        }
    }
}

struct Look {
    /// the cursor is on this card
    selected: bool,
    /// the board has the keyboard (else the selected card is only marked)
    focused: bool,
    level: Level,
}

fn glyph_ink(glyph: char) -> Ink {
    match glyph {
        '!' | '✗' => Ink::Red,
        '●' => Ink::Amber,
        '○' | '✓' => Ink::Green,
        _ => Ink::Grey,
    }
}

/// A card's background, then its border when it has one. `ring` is the card's rectangle with its border cells: one blank
/// column at each side, and the padding rows of a padded card.
fn card_base(p: &mut Paint, ring: Rect, fill: Fill, accent: Ink, boxed: bool, heavy: bool, padded: bool, l: &Look) {
    let inner = Rect::new(ring.x + 1, ring.y, ring.width.saturating_sub(2), ring.height);
    let bs = if l.selected && !l.focused { p.theme.ink(Ink::Grey) } else { p.theme.ink(accent) };
    let bs = if l.selected && l.focused { bs.add_modifier(Modifier::BOLD) } else { bs };
    let fill = if l.selected && fill != Fill::Need { Fill::Selected } else { fill };
    if !padded {
        p.fill(inner, fill);
        if l.selected {
            p.sides(ring, if heavy { '┃' } else { '│' }, bs);
        }
        return;
    }
    if boxed {
        // (as the columns: the colour stays inside the line)
        p.fill(Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(2)), fill);
        p.frame(ring, bs, heavy);
        return;
    }
    let body = Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(2));
    p.fill(body, fill);
    // half blocks: the card's colour reaches half a row further, above and below
    if let (Some(c), true) = (p.theme.bg(fill), p.theme.unicode) {
        let mut s = Style::new().fg(c);
        if let Some(panel) = p.theme.bg(Fill::Panel) {
            s = s.bg(panel);
        }
        hline(p.buf, inner.x, ring.y, inner.width, '▄', s);
        hline(p.buf, inner.x, ring.y + ring.height - 1, inner.width, '▀', s);
    }
}

/// `glyph name … right` on row `y` of a card whose text runs from `x` to `end`.
fn title_row(p: &mut Paint, c: &Card, x: u16, y: u16, end: u16, l: &Look) -> u16 {
    let w = end.saturating_sub(x);
    if w < 3 {
        return 0;
    }
    p.buf[(x, y)].set_char(c.glyph).set_style(p.theme.ink(glyph_ink(c.glyph)).add_modifier(Modifier::BOLD));
    let room = w - 2;
    let rw = c.right.width() as u16;
    let keep = rw > 0 && room > rw + 3;
    let name_w = if keep { room - rw - 1 } else { room };
    let mut ns = p.theme.ink(Ink::Bright).add_modifier(Modifier::BOLD);
    if l.selected && l.focused && !p.theme.color {
        ns = ns.add_modifier(Modifier::REVERSED);
    }
    let mut used = p.text(x + 2, y, name_w, &c.name, ns);
    let tag_w = c.tag.width() as u16;
    if tag_w > 0 && used + 2 + tag_w <= name_w {
        used += 2 + p.text(x + 2 + used + 2, y, tag_w, &c.tag, p.theme.ink(Ink::Dim));
    }
    if keep {
        p.text(end - rw, y, rw, &c.right, p.theme.ink(Ink::Dim));
    }
    used + 2
}

fn draw_worker(p: &mut Paint, c: &Card, lane: Lane, r: Rect, l: &Look) {
    let (fill, accent) = match lane {
        Lane::NeedsYou => (Fill::Need, Ink::Red),
        Lane::Working => (Fill::Work, Ink::Amber),
        _ => (Fill::Idle, Ink::Green),
    };
    let padded = r.height > 2 && l.level <= Level::Padded;
    let need = lane == Lane::NeedsYou;
    card_base(p, r, fill, accent, l.selected || need, need && l.selected, padded, l);
    if r.width < 8 {
        return;
    }
    let pad = u16::from(padded);
    let (top, rows) = (r.y + pad, r.height - 2 * pad);
    let bar = p.theme.ink(accent);
    for y in top..top + rows {
        p.buf[(r.x + 1, y)].set_char('▎').set_style(bar);
    }
    let (x, end) = (r.x + 3, r.x + r.width - 3);
    let used = title_row(p, c, x, top, end, l);
    if rows == 1 {
        // `glyph name  summary   time`
        let from = x + used + 2;
        let to = end.saturating_sub(c.right.width() as u16 + 1);
        // (a worker that asks: the command it asks about says more than "Do you want to proceed?")
        let summary = if c.line2.is_empty() || (need && !c.detail.is_empty()) { &c.detail } else { &c.line2 };
        if to > from + 3 {
            p.text(from, top, to - from, summary, p.theme.ink(Ink::Dim));
        }
        return;
    }
    let (tx, tw) = (x + 2, end.saturating_sub(x + 2));
    let mut y = top + 1;
    let last = top + rows;
    let (text, dim) = (p.theme.ink(Ink::Text), p.theme.ink(Ink::Dim));
    if !c.line2.is_empty() && y < last {
        p.text(tx, y, tw, &c.line2, text);
        y += 1;
    }
    if !c.detail.is_empty() && y < last {
        if lane == Lane::Working {
            p.text(tx, y, 1, "▸", p.theme.ink(Ink::Blue));
            p.text(tx + 2, y, tw.saturating_sub(2), &c.detail, dim);
        } else {
            p.text(tx, y, tw, &c.detail, dim);
        }
        y += 1;
    }
    if l.level == Level::Full && y < last {
        if need {
            let label = if c.dead { " ↵ open " } else { " ↵ open and answer " };
            let mut s = p.theme.ink(Ink::Red);
            if let Some(bg) = p.theme.bg(Fill::AskTag) {
                s = s.bg(bg);
            }
            p.text(x, y, end.saturating_sub(x), label, s);
        } else {
            chips(p, c, x, y, end);
        }
    }
}

/// The project folder and the branch as two labels.
fn chips(p: &mut Paint, c: &Card, mut x: u16, y: u16, end: u16) {
    let branch = if c.branch.is_empty() { String::new() } else { format!("⎇ {}", c.branch) };
    for label in [&c.project, &branch] {
        if label.is_empty() || end <= x + 5 {
            continue;
        }
        let room = end - x;
        let mut s = p.theme.ink(Ink::Dim);
        let shown = match p.theme.bg(Fill::Chip) {
            Some(bg) => {
                s = s.bg(bg);
                format!(" {} ", fit(label, room as usize - 2))
            }
            None => format!("[{}]", fit(label, room as usize - 2)),
        };
        x += p.text(x, y, room, &shown, s) + 1;
    }
}

fn draw_side(p: &mut Paint, c: &Card, column: usize, r: Rect, l: &Look) {
    let done = column == DONE;
    let fill = if done { Fill::Done } else { Fill::Card };
    let inner = Rect::new(r.x + 1, r.y, r.width.saturating_sub(2), r.height);
    p.fill(inner, if l.selected { Fill::Selected } else { fill });
    if l.selected {
        // the border takes the blank cells around the card
        let accent = if !l.focused { Ink::Grey } else if done { Ink::Green } else { Ink::Cyan };
        let bs = p.theme.ink(accent).add_modifier(if l.focused { Modifier::BOLD } else { Modifier::empty() });
        let area = p.buf.area;
        if r.y > area.y && r.y + r.height < area.y + area.height && r.height > 1 {
            p.frame(Rect::new(r.x, r.y - 1, r.width, r.height + 2), bs, false);
        } else {
            p.sides(r, '│', bs);
        }
    }
    let (x, end) = (r.x + 2, r.x + r.width.saturating_sub(2));
    if end <= x + 2 {
        return;
    }
    let w = end - x;
    let (text, dim) = (p.theme.ink(Ink::Text), p.theme.ink(Ink::Dim));
    if done || matches!(c.key, Cursor::Worker(_)) {
        title_row(p, c, x, r.y, end, l);
    } else {
        // `id due        kind`: the id is never dropped; the kind goes first, then the due
        let (id_w, due_w, word_w) = (c.name.width() as u16, c.right.width() as u16, c.word.width() as u16);
        let due = due_w > 0 && id_w + 1 + due_w <= w;
        let used = id_w + u16::from(due) * (due_w + 1) + 1;
        // the tag loses its padding before it is left out
        let tag_w = if used + word_w + 2 <= w { word_w + 2 } else { word_w };
        let tag = used + tag_w <= w;
        let mut ns = p.theme.ink(Ink::Bright).add_modifier(Modifier::BOLD);
        if l.selected && l.focused && !p.theme.color {
            ns = ns.add_modifier(Modifier::REVERSED);
        }
        p.text(x, r.y, w, &c.name, ns);
        if due {
            let s = if c.alert { p.theme.ink(Ink::Red).add_modifier(Modifier::BOLD) } else { dim };
            p.text(x + id_w + 1, r.y, due_w, &c.right, s);
        }
        if tag {
            let (ink, bg) = match c.word {
                "ask" => (Ink::Red, Fill::AskTag),
                "wait" => (Ink::Cyan, Fill::WaitTag),
                _ => (Ink::Grey, Fill::Chip),
            };
            let mut s = p.theme.ink(ink);
            if let Some(bg) = p.theme.bg(bg) {
                s = s.bg(bg);
            }
            let label = if tag_w > word_w { format!(" {} ", c.word) } else { c.word.to_string() };
            p.text(end - tag_w, r.y, tag_w, &label, s);
        }
    }
    for (i, line) in wrap(&c.line2, side_text_width(r.width), r.height.saturating_sub(1) as usize).iter().enumerate() {
        let s = if done || i > 0 { dim } else { text };
        p.text(x, r.y + 1 + i as u16, w, line, s);
    }
}

fn column_name(column: usize) -> &'static str {
    ["Open items", "Workers", "Done"][column]
}

fn column_ink(column: usize) -> Ink {
    [Ink::Cyan, Ink::Purple, Ink::Grey][column]
}

fn count_label(model: &Model, column: usize) -> String {
    format!("● {} {}", column_name(column), model.count(column))
}

fn draw_column(p: &mut Paint, a: &Arranged, v: &ColumnView, model: &Model) {
    let r = v.rect;
    let col = v.column;
    // inside the border only: a background on the border's own cells would reach past its line
    p.fill(Rect::new(r.x + 1, r.y + 1, r.width.saturating_sub(2), r.height.saturating_sub(2)), Fill::Panel);
    let border = p.theme.ink(Ink::Border);
    p.frame(r, border, false);
    let (x, y) = (r.x + 2, r.y + 1);
    let n = format!(" {} ", model.count(col));
    let nw = n.width() as u16;
    // the count keeps a cell from the name: in a tight column it moves over to the border
    let tight = column_name(col).len() as u16 + 2 + nw >= r.width.saturating_sub(4);
    let end = r.x + r.width - if tight { 1 } else { 2 };
    p.text(x, y, 1, "●", p.theme.ink(column_ink(col)));
    let name_style = p.theme.ink(if col == DONE { Ink::Dim } else { Ink::Bright }).add_modifier(Modifier::BOLD);
    p.text(x + 2, y, (end - x).saturating_sub(2 + nw), column_name(col), name_style);
    let mut ns = p.theme.ink(Ink::Text);
    if let Some(bg) = p.theme.bg(Fill::Chip) {
        ns = ns.bg(bg);
    }
    p.text(end - nw, y, nw, &n, ns);
    // not everything fits: a thumb on the right border, and how many cards are above and below on the top and bottom ones
    let (above, below) = a.hidden[col];
    if above + below > 0 && r.height > 2 {
        let total = a.lanes.iter().filter(|v| column_of_lane(ix(v.lane)) == col).map(|v| v.total).sum::<usize>();
        let track = (r.height - 2) as usize;
        let len = (track * (total - above - below) / total).clamp(1, track);
        let at = (track - len) * above / (above + below);
        for y in 0..len {
            p.buf[(r.x + r.width - 1, r.y + 1 + (at + y) as u16)].set_char('┃').set_style(p.theme.ink(Ink::Bright));
        }
    }
    for (hidden, y, mark) in [(above, r.y, '▲'), (below, r.y + r.height - 1, '▼')] {
        let t = format!(" {mark} {hidden} more ");
        let w = t.width() as u16;
        if hidden > 0 && r.width > w + 2 {
            p.text(r.x + r.width - 1 - w, y, w, &t, p.theme.ink(Ink::Dim));
        }
    }
}

fn draw_heading(p: &mut Paint, lane: Lane, n: usize, r: Rect) {
    let ink = match lane {
        Lane::NeedsYou => Ink::Red,
        Lane::Working => Ink::Amber,
        _ => Ink::Green,
    };
    let t = format!("{} · {n}", lane.name().to_uppercase());
    let used = p.text(r.x + 1, r.y, r.width.saturating_sub(2), &t, p.theme.ink(ink).add_modifier(Modifier::BOLD));
    let from = r.x + 2 + used;
    if r.x + r.width > from + 1 {
        hline(p.buf, from, r.y, r.x + r.width - 1 - from, '─', p.theme.ink(ink).add_modifier(Modifier::DIM));
    }
}

/// Draw the board. `cursor` is the selected card; `focused` says the board has the keyboard (accent border), else the
/// selection is only marked (grey border).
pub fn render(buf: &mut Buffer, a: &Arranged, model: &Model, cursor: Option<&Cursor>, focused: bool, theme: &Theme) {
    if a.geometry == Geometry::TooSmall {
        if a.area.width > 0 && a.area.height > 0 {
            put(buf, a.area.x, a.area.y, a.area.width, "window too small: prefix l for the grid", theme.ink(Ink::Dim));
        }
        return;
    }
    let mut p = Paint { buf, theme };
    for v in a.columns.iter().filter(|v| v.rect.width > 0) {
        draw_column(&mut p, a, v, model);
        let note = match v.column {
            ITEMS if model.unreadable => "items unreadable",
            ITEMS => "none open",
            WORKERS => "no workers running",
            _ => "nothing yet",
        };
        if model.count(v.column) == 0 && v.body.height > 1 {
            p.text(v.body.x + 1, v.body.y + 1, v.body.width.saturating_sub(2), note, theme.ink(Ink::Dim));
        }
    }
    for (lane, r) in &a.headings {
        draw_heading(&mut p, *lane, model.cards(*lane).len(), *r);
    }
    for v in &a.lanes {
        let li = ix(v.lane);
        for placed in &v.cards {
            let c = &model.lanes[li][placed.row];
            let look = Look { selected: cursor == Some(&c.key), focused, level: a.level };
            match column_of_lane(li) {
                WORKERS => draw_worker(&mut p, c, v.lane, placed.rect, &look),
                column => draw_side(&mut p, c, column, placed.rect, &look),
            }
        }
    }
    if let Some(r) = a.foot {
        p.text(r.x + 1, r.y, r.width.saturating_sub(2), &format!("+{} legacy rows", model.legacy), theme.ink(Ink::Dim));
    }
    for &(column, r) in &a.counts {
        p.text(r.x, r.y, r.width, &count_label(model, column), theme.ink(Ink::Dim));
        p.text(r.x, r.y, 1.min(r.width), "●", theme.ink(column_ink(column)));
    }
    theme.flatten(p.buf, a.area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::Depth;
    use ma_core::palette::TermColors;
    use ratatui::style::Color;

    // ---- fixtures --------------------------------------------------------------------------------------------------

    fn worker(id: u32, name: &str, ui: &str, since_ms: u64) -> Worker {
        Worker { id, name: name.into(), ui: ui.into(), since_ms, ..Worker::default() }
    }

    fn busy(id: u32, name: &str, task: &str, action: &str, project: &str, branch: &str) -> Worker {
        Worker { task: task.into(), action: action.into(), project: project.into(), branch: branch.into(), ..worker(id, name, "busy", 720_000) }
    }

    /// The scene of the approved mock: one worker waiting for a permission, two working, one idle, open items, finished ones.
    fn scene() -> (Vec<Worker>, Vec<ItemCard>, Vec<EndedCard>) {
        let ws = vec![
            busy(1, "mobile-release", "Fix approvals in the browser remote", "cargo test -p master-agent", "master-agent", "fix/remote-approval"),
            busy(2, "render-fix", "Measure cut-mode frame rate on iPhone", "Edit src/cut.rs", "game-engine", "fix/cut-lag"),
            Worker { title: "Deploy the web build to hosting?".into(), asking: "firebase deploy --only hosting".into(), ..worker(3, "publish-build", "permission", 60_000) },
            Worker { answer: "Done: 12 strings, 3 need you".into(), ..worker(4, "copy-review", "idle", 480_000) },
        ];
        let items = vec![
            ItemCard::new("i30", "ask", "Submit the mobile app to App Store?", "", false),
            ItemCard::new("i10", "wait", "Beta tester list for launch", "", false),
            ItemCard::new("i12", "wait", "Flaky restart test in master-agent", "", false),
            ItemCard::new("i13", "later", "Browser approval matches the wrong ask", "17:00", true),
        ];
        let done = [("sec-review", 12, "Security review: all fixed"), ("cut-lag", 12, "Fixed START and finish freezes"), ("release-hard", 13, "PR #51 merged, signed releases")]
            .map(|(n, h, s)| EndedCard { name: n.into(), age_ms: h * 3_600_000, summary: s.into() })
            .to_vec();
        (ws, items, done)
    }

    fn scene_model() -> Model {
        let (ws, items, done) = scene();
        Model::build(&ws, &[], &items, &done, 0, false)
    }

    /// `n` busy, idle and asking workers in turn.
    fn crowd(n: u32) -> Model {
        let ws: Vec<Worker> = (0..n)
            .map(|i| match i % 3 {
                0 => busy(i, &format!("w{i:02}"), "a task", "a command", "proj", "feat/x"),
                1 => worker(i, &format!("w{i:02}"), "idle", 1000),
                _ => Worker { title: "Proceed?".into(), asking: "rm -rf build".into(), ..worker(i, &format!("w{i:02}"), "permission", 1000) },
            })
            .collect();
        Model::build(&ws, &[], &scene().1, &[], 0, false)
    }

    fn dark() -> TermColors {
        TermColors { bg: Some("rgb:2121/2525/2b2b".into()), fg: Some("rgb:c8c8/cccc/d4d4".into()), ..TermColors::default() }
    }

    fn draw(w: u16, h: u16, m: &Model, scroll: &Scroll, cur: Option<&Cursor>, theme: &Theme) -> (Buffer, Arranged) {
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let a = arrange(area, m, scroll);
        render(&mut buf, &a, m, cur, true, theme);
        (buf, a)
    }

    fn dump(buf: &Buffer) -> String {
        let a = buf.area;
        (0..a.height)
            .map(|y| {
                let (mut s, mut skip) = (String::new(), 0);
                for x in 0..a.width {
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    let sym = buf[(x, y)].symbol();
                    skip = sym.width().saturating_sub(1);
                    s.push_str(sym);
                }
                s.trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    const SIZES: [(u16, u16); 9] = [(30, 10), (60, 20), (78, 24), (80, 24), (89, 49), (134, 40), (240, 80), (80, 18), (200, 19)];

    fn workers_of(m: &Model) -> Vec<Cursor> {
        m.keys(WORKERS)
    }

    // ---- split ----------------------------------------------------------------------------------------------------

    #[test]
    fn split_rule() {
        assert_eq!(split(119, 55), None);
        for (w, master, board) in [(120, 40, 79), (160, 80, 79), (200, 110, 89), (240, 132, 107), (300, 165, 134)] {
            assert_eq!(split(w, 55), Some(Split { master, board }), "width {w}");
        }
        assert_eq!(clamp_master(160, 5), 40);
        assert_eq!(clamp_master(160, 120), 80);
    }

    // ---- placement ------------------------------------------------------------------------------------------------

    #[test]
    fn three_columns_with_a_wide_workers_column_and_one_column_when_narrow() {
        let m = scene_model();
        let a = arrange(Rect::new(0, 0, 89, 40), &m, &Scroll::default());
        assert_eq!(a.geometry, Geometry::Columns);
        let w: Vec<u16> = a.columns.iter().map(|c| c.rect.width).collect();
        assert_eq!(w, [19, 49, 19]);
        let w: Vec<u16> = arrange(Rect::new(0, 0, 134, 40), &m, &Scroll::default()).columns.iter().map(|c| c.rect.width).collect();
        assert_eq!(w, [26, 80, 26], "the workers column is about three side columns");
        let a = arrange(Rect::new(0, 0, MIN_BOARD, 40), &m, &Scroll::default());
        assert_eq!(a.geometry, Geometry::Columns);
        assert!(a.columns[WORKERS].rect.width >= 2 * a.columns[ITEMS].rect.width);
        // narrow: only the workers, the side columns are counts at the bottom
        let (buf, a) = draw(60, 30, &m, &Scroll::default(), None, &Theme::default());
        assert_eq!(a.geometry, Geometry::One);
        assert_eq!(a.columns[WORKERS].rect, Rect::new(0, 0, 60, 29));
        assert!(a.columns[ITEMS].rect.width == 0 && a.columns[DONE].rect.width == 0);
        let last = dump(&buf).lines().last().unwrap().to_string();
        assert!(last.contains("● Open items 4") && last.contains("● Done 3"), "{last}");
        // a click on a count brings that column up, and the workers become a count
        let (c, r) = a.counts[0];
        assert_eq!((c, a.hit(&m, r.x + 2, r.y)), (ITEMS, Hit::Count(ITEMS)));
        let mut s = Scroll::default();
        reveal(Rect::new(0, 0, 60, 30), &m, &mut s, &m.start_of(ITEMS).unwrap());
        let (buf, _) = draw(60, 30, &m, &s, None, &Theme::default());
        let t = dump(&buf);
        assert!(t.contains("Submit the mobile app") && t.contains("● Workers 4") && !t.contains("publish-build"), "{t}");
        // nothing fits: one line says so
        let (buf, a) = draw(20, 6, &m, &Scroll::default(), None, &Theme::default());
        assert_eq!(a.geometry, Geometry::TooSmall);
        assert!(dump(&buf).starts_with("window too small"));
    }

    #[test]
    fn sections_come_as_needs_you_working_idle_and_an_empty_one_is_hidden() {
        let (buf, a) = draw(89, 40, &scene_model(), &Scroll::default(), None, &Theme::default());
        let t = dump(&buf);
        let at = |s: &str| t.lines().position(|l| l.contains(s)).unwrap_or_else(|| panic!("{s}:\n{t}"));
        let order = ["NEEDS YOU · 1", "publish-build", "Deploy the web build", "firebase deploy", "↵ open and answer", "WORKING · 2", "mobile-release", "Fix approvals", "▸ cargo test", "⎇ fix/remote", "IDLE · 1", "copy-review"].map(at);
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}\n{t}");
        assert_eq!(a.headings.len(), 3);
        let m = Model::build(&[worker(1, "solo", "idle", 0)], &[], &[], &[], 0, false);
        let (buf, _) = draw(89, 40, &m, &Scroll::default(), None, &Theme::default());
        let t = dump(&buf);
        assert!(t.contains("IDLE · 1") && !t.contains("NEEDS YOU") && !t.contains("WORKING"), "{t}");
    }

    /// The workers column's cards, top to bottom.
    fn stack(a: &Arranged) -> Vec<(Lane, Rect)> {
        let mut out: Vec<(Lane, Rect)> = a.lanes.iter().filter(|v| column_of_lane(ix(v.lane)) == WORKERS).flat_map(|v| v.cards.iter().map(|c| (v.lane, c.rect))).collect();
        out.sort_by_key(|(_, r)| r.y);
        out
    }

    #[test]
    fn cards_shrink_then_the_column_scrolls_and_stay_apart() {
        let area = Rect::new(0, 0, 89, 40);
        let level = |n| arrange(area, &crowd(n), &Scroll::default()).level;
        let ladder: Vec<Level> = (1..=40).map(level).collect();
        assert!(ladder.windows(2).all(|w| w[0] <= w[1]), "{ladder:?}");
        for l in [Level::Full, Level::Padded, Level::Compact] {
            assert!(ladder.contains(&l), "{l:?} is never used: {ladder:?}");
        }
        for n in 1..=60 {
            let a = arrange(area, &crowd(n), &Scroll::default());
            if a.hidden[WORKERS] != (0, 0) {
                assert_eq!(a.level, Level::Compact, "{n}: it scrolls only when the compact cards do not fit");
            }
            // every card is one of its own: a row between two of them, or the half rows of padded cards
            for w in stack(&a).windows(2) {
                let ((la, above), (lb, below)) = (w[0], w[1]);
                let padded = a.level <= Level::Padded && la != Lane::Idle && lb != Lane::Idle;
                assert!(below.y >= above.bottom() + u16::from(!padded), "{n} {:?}: {above:?} touches {below:?}", a.level);
            }
            // and none is squashed: name, task and action however many there are
            for (lane, r) in stack(&a) {
                assert_eq!(r.height == 1, lane == Lane::Idle, "{n} {lane:?}: {r:?}");
                assert!(lane == Lane::Idle || r.height >= 3, "{n} {lane:?}: {r:?}");
            }
        }
    }

    #[test]
    fn a_scrolled_column_keeps_the_section_heading_and_shows_where_it_is() {
        let area = Rect::new(0, 0, 89, 20);
        let m = crowd(60);
        let col = arrange(area, &m, &Scroll::default()).columns[WORKERS].rect;
        let thumb = |s: &Scroll| {
            let (buf, a) = draw(89, 20, &m, s, None, &Theme::default());
            let rows: Vec<u16> = (col.y + 1..col.bottom() - 1).filter(|&y| buf[(col.right() - 1, y)].symbol() == "┃").collect();
            (rows, a, dump(&buf))
        };
        let (top, a, t) = thumb(&Scroll::default());
        assert_eq!(top.first(), Some(&(col.y + 1)), "{t}");
        assert!(t.contains(&format!("▼ {} more", a.hidden[WORKERS].1)) && !t.contains('▲'), "{t}");
        let mut s = Scroll::default();
        s.at[WORKERS] = 5;
        let (mid, a, t) = thumb(&s);
        assert!(mid.first() > top.first(), "{t}");
        assert!(t.contains("▲ 5 more"), "{t}");
        // the first card on screen has its section's heading over it
        assert_eq!(a.headings.first().map(|(l, _)| *l), stack(&a).first().map(|(l, _)| *l), "{t}");
        s.at[WORKERS] = 999;
        let (end, _, t) = thumb(&s);
        assert_eq!(end.last(), Some(&(col.bottom() - 2)), "{t}");
        // nothing hidden: no thumb
        let (buf, _) = draw(89, 40, &scene_model(), &Scroll::default(), None, &Theme::default());
        assert!(!dump(&buf).contains('┃'));
    }

    #[test]
    fn every_card_is_reachable_without_pages_at_any_size() {
        for (w, h) in SIZES {
            let area = Rect::new(0, 0, w, h);
            for n in [0, 1, 3, 7, 20, 60] {
                let m = crowd(n);
                let mut s = Scroll::default();
                let Some(mut cur) = m.first() else { continue };
                loop {
                    reveal(area, &m, &mut s, &cur);
                    let a = arrange(area, &m, &s);
                    let (l, row) = m.locate(&cur).unwrap();
                    let p = a.lanes[l].cards.iter().find(|p| p.row == row).unwrap_or_else(|| panic!("{w}x{h} n={n}: {cur:?} is off screen"));
                    let col = a.columns[column_of_lane(l)].body;
                    assert!(p.rect.y >= col.y && p.rect.bottom() <= col.bottom() && p.rect.x >= col.x && p.rect.right() <= col.right(), "{w}x{h} n={n}: {:?} outside {col:?}", p.rect);
                    // the cards of a column never lie on each other, and the hidden counts are exact
                    let placed: Vec<Rect> = a.lanes.iter().flat_map(|v| v.cards.iter().map(|c| c.rect)).collect();
                    for (i, r) in placed.iter().enumerate() {
                        assert!(placed[i + 1..].iter().all(|q| !r.intersects(*q)), "{w}x{h} n={n}");
                    }
                    for v in &a.lanes {
                        if a.columns[column_of_lane(ix(v.lane))].rect.width > 0 {
                            assert_eq!(v.above + v.cards.len() + v.below, v.total, "{w}x{h} n={n} {:?}", v.lane);
                        }
                    }
                    match m.step(Some(&cur), Move::Next) {
                        Moved::To(k) => cur = k,
                        Moved::Leave => break,
                    }
                }
                assert_eq!(Some(cur), m.last());
                // an offset past the end is clamped, not an empty column
                let far = arrange(area, &m, &Scroll { at: [999; 3], shown: WORKERS });
                if !workers_of(&m).is_empty() && far.geometry != Geometry::TooSmall {
                    assert!(far.lanes.iter().any(|v| v.lane != Lane::Items && !v.cards.is_empty()), "{w}x{h} n={n}");
                }
            }
        }
    }

    #[test]
    fn the_wheel_scrolls_one_card_and_stops_at_both_ends() {
        let area = Rect::new(0, 0, 89, 20);
        let m = crowd(60);
        let mut s = Scroll::default();
        wheel(area, &m, &mut s, WORKERS, 3);
        assert_eq!(s.at[WORKERS], 1);
        wheel(area, &m, &mut s, WORKERS, -3);
        wheel(area, &m, &mut s, WORKERS, -3);
        assert_eq!(s.at[WORKERS], 0);
        for _ in 0..99 {
            wheel(area, &m, &mut s, WORKERS, 3);
        }
        let end = arrange(area, &m, &s);
        assert!(end.hidden[WORKERS].0 > 0 && end.hidden[WORKERS].1 == 0 && s.at[WORKERS] == end.hidden[WORKERS].0);
        let t = dump(&draw(89, 20, &m, &s, None, &Theme::default()).0);
        assert!(t.contains(&format!("▲ {} more", end.hidden[WORKERS].0)) && !t.to_lowercase().contains("page"), "{t}");
    }

    // ---- cursor ---------------------------------------------------------------------------------------------------

    #[test]
    fn arrows_walk_the_three_columns_and_tab_reads_them_in_order() {
        let m = scene_model();
        let w = |id| Cursor::Worker(id);
        let item = |id: &str| Cursor::Item(id.into());
        let to = |c| Moved::To(c);
        // up and down run through the sections of the workers column
        assert_eq!(m.step(Some(&w(3)), Move::Down), to(w(1)));
        assert_eq!(m.step(Some(&w(1)), Move::Up), to(w(3)));
        assert_eq!(m.step(Some(&w(2)), Move::Down), to(w(4)));
        assert_eq!(m.step(Some(&w(4)), Move::Down), to(w(4)));
        assert_eq!(m.step(Some(&w(4)), Move::Home), to(w(3)));
        assert_eq!(m.step(Some(&w(3)), Move::End), to(w(4)));
        // left and right change the column, the row clamped
        assert_eq!(m.step(Some(&w(1)), Move::Left), to(item("i10")));
        assert_eq!(m.step(Some(&w(4)), Move::Right), to(Cursor::Ended("release-hard".into())));
        assert_eq!(m.step(Some(&item("i30")), Move::Right), to(w(3)));
        assert_eq!(m.step(Some(&item("i30")), Move::Left), to(item("i30")));
        let mut order = vec![m.first().unwrap()];
        while let Moved::To(k) = m.step(order.last(), Move::Next) {
            order.push(k);
        }
        assert_eq!(order.len(), m.total());
        assert_eq!(&order[4..8], [w(3), w(1), w(2), w(4)]);
        assert_eq!(m.first_worker(), Some(w(3)));
        assert_eq!(m.step(None, Move::Prev), to(m.last().unwrap()));
        assert_eq!(Model::default().step(None, Move::Down), Moved::Leave);
    }

    // ---- what a card says ------------------------------------------------------------------------------------------

    #[test]
    fn a_working_card_says_the_task_and_the_current_action() {
        let w = busy(1, "api", "Fix the parser", "cargo test", "app", "fix/x");
        let c = Card::worker(&w, "a screen line");
        assert_eq!((c.line2.as_str(), c.detail.as_str(), c.right.as_str()), ("Fix the parser", "cargo test", "12m"));
        // no hook word yet: the last real line of the screen is the action
        let c = Card::worker(&Worker { action: String::new(), ..w.clone() }, "⏺ Read main.rs");
        assert_eq!(c.detail, "Read main.rs", "without claude's own bullet");
        let c = Card::worker(&Worker { task: String::new(), action: String::new(), ..w }, "⏺ Read main.rs");
        assert_eq!((c.line2.as_str(), c.detail.as_str()), ("Read main.rs", ""));
    }

    // ---- look ------------------------------------------------------------------------------------------------------

    #[test]
    fn the_selected_card_has_a_border_and_tints_follow_the_depth() {
        let m = scene_model();
        let row = |buf: &Buffer, needle: &str| dump(buf).lines().position(|l| l.contains(needle)).unwrap() as u16;
        for depth in [Depth::True, Depth::C256, Depth::C16] {
            let theme = Theme::new(depth, true, true, &dark());
            let (buf, a) = draw(89, 40, &m, &Scroll::default(), Some(&Cursor::Worker(1)), &theme);
            let p = &a.lanes[1].cards[0];
            assert_eq!(buf[(p.rect.x, p.rect.y)].symbol(), "╭", "{depth:?}");
            assert_eq!(buf[(p.rect.x, p.rect.y + 1)].symbol(), "│");
            let other = &a.lanes[1].cards[1];
            assert_ne!(buf[(other.rect.x, other.rect.y + 1)].symbol(), "│", "only the cursor's card");
            let y = row(&buf, "Fix approvals");
            let bg = buf[(p.rect.x + 8, y)].bg;
            match depth {
                Depth::True => assert!(matches!(bg, Color::Rgb(..)), "{bg:?}"),
                Depth::C256 => assert!(matches!(bg, Color::Indexed(n) if n >= 16), "{bg:?}"),
                Depth::C16 => {
                    for y in 0..40 {
                        for x in 0..89 {
                            let c = &buf[(x, y)];
                            assert!(!matches!(c.fg, Color::Rgb(..) | Color::Indexed(_)) && c.bg == Color::Reset, "({x},{y}) {:?} {:?}", c.fg, c.bg);
                        }
                    }
                }
            }
        }
        // a side card: the border takes the blank cells around it
        let (buf, a) = draw(89, 40, &m, &Scroll::default(), Some(&Cursor::Item("i10".into())), &Theme::default());
        let p = &a.lanes[0].cards[1];
        assert_eq!((buf[(p.rect.x, p.rect.y - 1)].symbol(), buf[(p.rect.x, p.rect.bottom())].symbol()), ("╭", "╰"));
        // a selected waiting card stands apart from the red border it has anyway
        let (buf, a) = draw(89, 40, &m, &Scroll::default(), Some(&Cursor::Worker(3)), &Theme::default());
        let p = &a.lanes[2].cards[0];
        assert_eq!(buf[(p.rect.x, p.rect.y)].symbol(), "┏");
    }

    #[test]
    fn without_unicode_the_board_is_plain_ascii_and_without_colour_it_sets_none() {
        let m = crowd(5);
        let theme = Theme::new(Depth::C16, true, false, &TermColors::default());
        for (w, h) in SIZES {
            let (buf, _) = draw(w, h, &m, &Scroll::default(), Some(&Cursor::Worker(0)), &theme);
            assert!(dump(&buf).is_ascii(), "{w}x{h}:\n{}", dump(&buf));
        }
        let none = Theme::new(Depth::True, false, true, &dark());
        let (buf, _) = draw(89, 40, &scene_model(), &Scroll::default(), Some(&Cursor::Worker(1)), &none);
        assert!(buf.content().iter().all(|c| c.fg == Color::Reset && c.bg == Color::Reset));
    }

    #[test]
    fn wide_glyphs_stay_inside_their_column() {
        let ws = vec![
            busy(1, "日本語の名前です日本語の名前です", &"予定を確認する".repeat(12), &"🚀".repeat(60), "プロジェクト", &"枝".repeat(40)),
            worker(2, &"👨\u{200d}👩\u{200d}👧".repeat(9), "idle", 0),
        ];
        let items = vec![ItemCard::new("日本", "ask", &"予定を確認する".repeat(5), "12-19", false), ItemCard::new("i😀", "wait", &"😀".repeat(30), "17:00", true)];
        let m = Model::build(&ws, &[], &items, &[], 3, false);
        for (w, h) in SIZES {
            let (buf, a) = draw(w, h, &m, &Scroll::default(), Some(&Cursor::Worker(1)), &Theme::default());
            for c in a.columns.iter().filter(|c| c.rect.width > 0) {
                for y in c.rect.y + 1..c.rect.bottom() - 1 {
                    for x in [c.rect.x, c.rect.right() - 1] {
                        // (the right one may carry the scrollbar's thumb)
                        let s = buf[(x, y)].symbol();
                        assert!(s == "│" || (s == "┃" && x > c.rect.x && a.hidden[c.column] != (0, 0)), "{w}x{h}: border broken at ({x},{y})\n{}", dump(&buf));
                    }
                }
            }
        }
    }

    #[test]
    fn text_is_cut_and_wrapped_by_cells() {
        assert_eq!(fit("hello world", 8), "hello w…");
        assert_eq!(fit("日本語", 5), "日本…");
        assert_eq!(fit("e\u{301}e\u{301}e\u{301}x", 3), "e\u{301}e\u{301}…");
        assert_eq!(fit("a\tb\nc", 9), "a b c");
        assert_eq!(wrap("Submit the mobile app to App Store?", 17, 2), ["Submit the mobile", "app to App Store?"]);
        assert_eq!(wrap("one two three four five", 9, 2), ["one two", "three fo…"]);
        assert_eq!(wrap("", 9, 2), Vec::<String>::new());
    }

    #[test]
    fn render_snapshots() {
        let m = scene_model();
        let theme = Theme::default();
        let sel = Cursor::Worker(1);
        for (w, h, name) in [(89, 40, "dashboard_wide"), (80, 24, "dashboard_80x24"), (60, 30, "dashboard_narrow")] {
            insta::assert_snapshot!(name, dump(&draw(w, h, &m, &Scroll::default(), Some(&sel), &theme).0));
        }
        insta::assert_snapshot!("dashboard_empty", dump(&draw(89, 16, &Model::default(), &Scroll::default(), None, &theme).0));
        let (ws, items, _) = scene();
        let m2 = Model::build(&ws[..1], &[], &items, &[], 4, false);
        insta::assert_snapshot!("dashboard_legacy_rows", dump(&draw(89, 30, &m2, &Scroll::default(), None, &theme).0));
        let m3 = Model::build(&ws, &[], &[], &[], 2, true);
        insta::assert_snapshot!("dashboard_items_unreadable", dump(&draw(89, 30, &m3, &Scroll::default(), None, &theme).0));
        let many = crowd(40);
        let mut s = Scroll::default();
        reveal(Rect::new(0, 0, 89, 24), &many, &mut s, &Cursor::Worker(30));
        insta::assert_snapshot!("dashboard_many_scrolled", dump(&draw(89, 24, &many, &s, Some(&Cursor::Worker(30)), &theme).0));
        insta::assert_snapshot!("dashboard_many", dump(&draw(89, 40, &crowd(12), &Scroll::default(), None, &theme).0));
        insta::assert_snapshot!("dashboard_too_small", dump(&draw(20, 6, &m, &Scroll::default(), None, &theme).0));
    }

    /// A Codex worker says what it is and how much it may do without asking.
    #[test]
    fn a_codex_workers_card_names_its_agent_and_mode() {
        let ws = [
            Worker { tag: "codex · ask".into(), ..busy(1, "parser", "Fix the parser", "cargo test", "proj", "fix/parser") },
            busy(2, "render-fix", "Measure the frame rate", "Edit src/cut.rs", "game-engine", "fix/cut-lag"),
        ];
        let m = Model::build(&ws, &[], &[], &[], 2, false);
        insta::assert_snapshot!("dashboard_codex", dump(&draw(80, 16, &m, &Scroll::default(), None, &Theme::default()).0));
    }

    // ---- cards of workers stopped with a summary ---------------------------------------------------------------------

    #[test]
    fn an_ended_worker_is_a_done_card_with_the_first_line_of_its_summary() {
        let ws = vec![worker(1, "ana", "idle", 5_000), Worker { id: 2, name: "fin".into(), dead: true, exit_status: Some(0), ended_ms: Some(30_000), ..Worker::default() }];
        let ended = vec![
            EndedCard { name: "api".into(), age_ms: 90_000, summary: "Fixed the parser.\nAll 12 tests pass.".into() },
            EndedCard { name: "web".into(), age_ms: 10_000, summary: "Shipped it.".into() },
        ];
        let m = Model::build(&ws, &[], &[], &ended, 0, false);
        let done: Vec<(&str, &str, &str, char)> = m.cards(Lane::Done).iter().map(|c| (c.name.as_str(), c.line2.as_str(), c.right.as_str(), c.glyph)).collect();
        assert_eq!(done, [("web", "Shipped it.", "10s", '✓'), ("fin", "ended (status 0)", "30s", '✓'), ("api", "Fixed the parser.", "1m", '✓')]);
        assert_eq!(m.done_hidden, 0);
        let many: Vec<EndedCard> = (0..12).map(|i| EndedCard { name: format!("r{i}"), age_ms: i * 1000, summary: "s".into() }).collect();
        let m = Model::build(&[], &[], &[], &many, 0, false);
        assert_eq!((m.cards(Lane::Done).len(), m.done_hidden), (10, 2));
    }
}
