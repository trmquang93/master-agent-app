//! The home screen of the master pane: logo, name, version, a menu of saved start commands (see commands.rs), "New command…",
//! "Run a one-off command…" and "Quit". It runs as `master-agent home --out <file>` inside the master pane (the prompt script starts it and
//! runs what it chose): it writes the chosen command line to the file and exits 0, or asks the window to quit. Default and indexed
//! colours only (dim, bold, reverse), so the user's palette applies.
use crate::commands::{Entry, Store};
use crate::resume::{age_text, Offer};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget};
use std::path::Path;
use std::time::Duration;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// 32x32 braille dots: a ring that thins out towards a worker dot, an M for the master in it.
const LOGO: [&str; 8] = [
    "    ⡀⠤⠐⠂⠒⠐⠄   ⣀⠂",
    "  ⡰⠊        ⢠⡌  ",
    " ⡎  ⢠⣤⡀  ⢀⣤⡄    ",
    "⢸   ⢸⡏⠻⣄⣠⠟⢹⡇   ⡁",
    "⢸   ⢸⡇ ⠉⠋ ⢸⡇   ⡅",
    " ⢇  ⠸⠇    ⠸⠇  ⡘ ",
    "  ⠳⣄        ⡠⠎  ",
    "    ⠑⠒⠤⠤⠤⠤⠒⠊    ",
];
const LOGO_W: u16 = 16;
const LOGO_H: u16 = 8;
/// the logo needs this much width of the pane (below: menu only)
const LOGO_MIN_W: u16 = 60;
const TAGLINE: &str = "Start an agent in this folder.";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Item {
    /// "Resume the last work" (only when there is saved work to resume)
    Resume,
    Saved(usize),
    New,
    OneOff,
    Quit,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    Run(String),
    Resume,
    Quit,
}

/// What the home screen ends with.
#[derive(Debug, PartialEq, Eq)]
pub enum Choice {
    /// run this command line
    Run(String),
    /// run this command line with `--resume <sid>` (the window brought the workers back already)
    Resume { line: String, sid: String },
    Quit,
}

/// What the window answered to "resume the last work".
#[derive(Debug, PartialEq, Eq)]
pub struct Resumed {
    pub sid: Option<String>,
    pub line: Option<String>,
    pub workers: Vec<String>,
    /// another account than the work ran on: the line runs afresh
    pub switched: bool,
    /// the window is asking whether to resume on that account (in the master's pane, which it takes over)
    pub asked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    New,
    Edit(usize),
    OneOff,
}

#[derive(Debug)]
struct Field {
    label: &'static str,
    text: Vec<char>,
    cur: usize,
}

#[derive(Debug)]
struct Form {
    kind: Kind,
    fields: Vec<Field>,
    focus: usize,
    error: Option<String>,
}

enum FormAct {
    Stay,
    Cancel,
    Submit,
}

impl Form {
    fn new(kind: Kind, name: &str, line: &str) -> Form {
        let f = |label, s: &str| Field { label, text: s.chars().collect(), cur: s.chars().count() };
        let fields = if kind == Kind::OneOff { vec![f("command", line)] } else { vec![f("name", name), f("command", line)] };
        Form { kind, fields, focus: 0, error: None }
    }

    fn value(&self, i: usize) -> String {
        self.fields[i].text.iter().collect()
    }

    fn insert(&mut self, s: &str) {
        let f = &mut self.fields[self.focus];
        for c in s.chars().filter(|c| !c.is_control()) {
            f.text.insert(f.cur, c);
            f.cur += 1;
        }
        self.error = None;
    }

    fn key(&mut self, k: KeyEvent) -> FormAct {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let last = self.focus + 1 == self.fields.len();
        let f = &mut self.fields[self.focus];
        match k.code {
            KeyCode::Esc => return FormAct::Cancel,
            KeyCode::Enter if last => return FormAct::Submit,
            KeyCode::Enter | KeyCode::Tab | KeyCode::Down => self.focus = (self.focus + 1) % self.fields.len(),
            KeyCode::BackTab | KeyCode::Up => self.focus = (self.focus + self.fields.len() - 1) % self.fields.len(),
            KeyCode::Left => f.cur = f.cur.saturating_sub(1),
            KeyCode::Right => f.cur = (f.cur + 1).min(f.text.len()),
            KeyCode::Home => f.cur = 0,
            KeyCode::End => f.cur = f.text.len(),
            KeyCode::Char('a') if ctrl => f.cur = 0,
            KeyCode::Char('e') if ctrl => f.cur = f.text.len(),
            KeyCode::Char('u') if ctrl => {
                f.text.drain(..f.cur);
                f.cur = 0;
            }
            KeyCode::Char('k') if ctrl => f.text.truncate(f.cur),
            KeyCode::Char('w') if ctrl => {
                let mut i = f.cur;
                while i > 0 && f.text[i - 1] == ' ' {
                    i -= 1;
                }
                while i > 0 && f.text[i - 1] != ' ' {
                    i -= 1;
                }
                f.text.drain(i..f.cur);
                f.cur = i;
            }
            KeyCode::Backspace if f.cur > 0 => {
                f.cur -= 1;
                f.text.remove(f.cur);
            }
            KeyCode::Delete if f.cur < f.text.len() => {
                f.text.remove(f.cur);
            }
            KeyCode::Char(c) if !ctrl && !k.modifiers.contains(KeyModifiers::ALT) => self.insert(&c.to_string()),
            _ => {}
        }
        self.error = None;
        FormAct::Stay
    }
}

enum Mode {
    Menu,
    Form(Form),
    ConfirmDelete(usize),
}

pub struct Home {
    pub store: Store,
    offer: Option<Offer>,
    sel: usize,
    mode: Mode,
    /// first menu row shown (the menu scrolls when the pane is short)
    top: usize,
    hits: Vec<(Rect, Item)>,
    /// a message under the menu (a rejected save, a skipped config line)
    msg: Option<(String, bool)>,
}

fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}
fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// `s` cut to `w` columns, ending in … when it was cut.
fn fit(s: &str, w: usize) -> String {
    if width(s) <= w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = UnicodeWidthChar::width(c).unwrap_or(0);
        if used + cw + 1 > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    if w > 0 {
        out.push('…');
    }
    out
}

fn clip(r: Rect, area: Rect) -> Rect {
    r.intersection(area)
}

impl Home {
    #[cfg(test)]
    pub fn new(store: Store) -> Home {
        Home::with_offer(store, None)
    }

    /// With saved work to resume, the first row is "Resume the last work" and it is the selected one.
    pub fn with_offer(store: Store, offer: Option<Offer>) -> Home {
        let sel = if offer.is_some() { 0 } else { store.preselect() };
        let msg = store.notice.clone().map(|n| (n, true));
        Home { store, offer, sel, mode: Mode::Menu, top: 0, hits: vec![], msg }
    }

    /// rows in front of the saved commands
    fn lead(&self) -> usize {
        self.offer.is_some() as usize
    }

    fn items(&self) -> Vec<Item> {
        self.offer.iter().map(|_| Item::Resume).chain((0..self.store.entries.len()).map(Item::Saved)).chain([Item::New, Item::OneOff, Item::Quit]).collect()
    }

    fn selected(&self) -> Item {
        let it = self.items();
        it[self.sel.min(it.len() - 1)]
    }

    fn sync_msg(&mut self) {
        if let Some(n) = self.store.notice.take() {
            self.msg = Some((n, true));
        }
    }

    fn activate(&mut self, it: Item) -> Outcome {
        match it {
            Item::Resume => Outcome::Resume,
            Item::Saved(i) => {
                let line = self.store.entries[i].line.clone();
                self.store.used(i);
                self.sync_msg();
                Outcome::Run(line)
            }
            Item::New => {
                self.mode = Mode::Form(Form::new(Kind::New, "", ""));
                self.msg = None;
                Outcome::Stay
            }
            Item::OneOff => {
                self.mode = Mode::Form(Form::new(Kind::OneOff, "", ""));
                self.msg = None;
                Outcome::Stay
            }
            Item::Quit => Outcome::Quit,
        }
    }

    fn submit(&mut self) -> Outcome {
        let Mode::Form(f) = &mut self.mode else { return Outcome::Stay };
        let kind = f.kind;
        match kind {
            Kind::OneOff => {
                let line = f.value(0).trim().to_string();
                if line.is_empty() {
                    f.error = Some("the command cannot be empty".into());
                    return Outcome::Stay;
                }
                return Outcome::Run(line);
            }
            Kind::New | Kind::Edit(_) => {
                let editing = if let Kind::Edit(i) = kind { Some(i) } else { None };
                match self.store.validate(&f.value(0), &f.value(1), editing) {
                    Err(e) => {
                        f.focus = if e.contains("command cannot") { 1 } else { 0 };
                        f.error = Some(e);
                    }
                    Ok((name, line)) => {
                        self.sel = self.lead() + self.store.upsert(editing, name.clone(), line);
                        self.mode = Mode::Menu;
                        self.msg = None;
                        self.sync_msg();
                        if self.msg.is_none() {
                            self.msg = Some((format!("saved {name}"), false));
                        }
                    }
                }
            }
        }
        Outcome::Stay
    }

    pub fn key(&mut self, k: KeyEvent) -> Outcome {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match &mut self.mode {
            Mode::Form(f) => {
                match f.key(k) {
                    FormAct::Cancel => self.mode = Mode::Menu,
                    FormAct::Submit => return self.submit(),
                    FormAct::Stay => {}
                }
                Outcome::Stay
            }
            Mode::ConfirmDelete(i) => {
                let i = *i;
                self.mode = Mode::Menu;
                if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) && i < self.store.entries.len() {
                    let name = self.store.entries[i].name.clone();
                    self.store.remove(i);
                    self.sel = self.sel.min(self.items().len() - 1);
                    self.msg = None;
                    self.sync_msg();
                    if self.msg.is_none() {
                        self.msg = Some((format!("deleted {name}"), false));
                    }
                } else {
                    self.msg = None;
                }
                Outcome::Stay
            }
            Mode::Menu => {
                let n = self.items().len();
                self.msg = self.msg.take().filter(|(_, sticky)| *sticky);
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') if !ctrl => self.sel = (self.sel + n - 1) % n,
                    KeyCode::Down | KeyCode::Char('j') if !ctrl => self.sel = (self.sel + 1) % n,
                    KeyCode::Char('p') if ctrl => self.sel = (self.sel + n - 1) % n,
                    KeyCode::Home => self.sel = 0,
                    KeyCode::End => self.sel = n - 1,
                    KeyCode::Enter => return self.activate(self.selected()),
                    KeyCode::Char(d @ '1'..='9') if !ctrl => {
                        let i = d as usize - '1' as usize;
                        if i < self.store.entries.len() {
                            self.sel = self.lead() + i;
                            return self.activate(Item::Saved(i));
                        }
                    }
                    KeyCode::Char('r') if !ctrl && self.offer.is_some() => {
                        self.sel = 0;
                        return self.activate(Item::Resume);
                    }
                    KeyCode::Char('n') if ctrl => return self.activate(Item::New),
                    KeyCode::Char('o') if ctrl => return self.activate(Item::OneOff),
                    KeyCode::Char('q') if ctrl => return Outcome::Quit,
                    KeyCode::Char('e') if ctrl => {
                        if let Item::Saved(i) = self.selected() {
                            let e: Entry = self.store.entries[i].clone();
                            self.mode = Mode::Form(Form::new(Kind::Edit(i), &e.name, &e.line));
                            self.msg = None;
                        }
                    }
                    KeyCode::Char('d') if ctrl => {
                        if let Item::Saved(i) = self.selected() {
                            self.mode = Mode::ConfirmDelete(i);
                        }
                    }
                    _ => {}
                }
                Outcome::Stay
            }
        }
    }

    pub fn mouse(&mut self, m: MouseEvent) -> Outcome {
        if !matches!(self.mode, Mode::Menu) {
            return Outcome::Stay;
        }
        let n = self.items().len();
        match m.kind {
            MouseEventKind::ScrollUp => self.sel = self.sel.saturating_sub(1),
            MouseEventKind::ScrollDown => self.sel = (self.sel + 1).min(n - 1),
            MouseEventKind::Down(MouseButton::Left) => {
                let hit = self.hits.iter().find(|(r, _)| r.contains(Position::new(m.column, m.row))).map(|(_, it)| *it);
                if let Some(it) = hit {
                    if let Some(p) = self.items().iter().position(|x| *x == it) {
                        self.sel = p;
                    }
                    self.msg = self.msg.take().filter(|(_, sticky)| *sticky);
                    return self.activate(it);
                }
            }
            _ => {}
        }
        Outcome::Stay
    }

    pub fn paste(&mut self, s: &str) {
        if let Mode::Form(f) = &mut self.mode {
            f.insert(s);
        }
    }

    // ---- drawing ------------------------------------------------------------------------------------------------

    fn row(&self, it: Item, selected: bool, w: usize) -> Line<'static> {
        let (name, cmd, hints): (String, Option<String>, Vec<String>) = match it {
            Item::Resume => {
                let o = self.offer.as_ref();
                ("Resume the last work".into(), o.map(|o| format!("saved {} · {}", age_text(o.age_s), o.what())), vec!["r".into()])
            }
            Item::Saved(i) => {
                let e = &self.store.entries[i];
                let hints = if selected {
                    vec!["ctrl+e edit  ctrl+d delete".into(), "ctrl+e  ctrl+d".into()]
                } else if i < 9 {
                    vec![(i + 1).to_string()]
                } else {
                    vec![]
                };
                (e.name.clone(), (e.line != e.name).then(|| e.line.clone()), hints)
            }
            Item::New => ("New command…".into(), None, vec!["ctrl+n".into()]),
            Item::OneOff => ("Run a one-off command…".into(), None, vec!["ctrl+o".into()]),
            Item::Quit => ("Quit".into(), None, vec!["ctrl+q".into()]),
        };
        let marker = if selected { "▸ " } else { "  " };
        // a hint is shown only when it fits after the whole command line; otherwise the command gets the room (cut with … if it must)
        let need = 2 + width(&name) + cmd.as_ref().map_or(0, |c| 2 + width(c));
        let hint = hints.iter().find(|h| w >= need + 2 + width(h)).cloned().unwrap_or_default();
        let hint_w = width(&hint);
        let left = w.saturating_sub(2 + if hint_w > 0 { hint_w + 2 } else { 0 });
        let name_s = fit(&name, left);
        let rest = left.saturating_sub(width(&name_s));
        let cmd_s = cmd.filter(|_| rest > 4).map(|c| format!("  {}", fit(&c, rest - 2))).unwrap_or_default();
        let pad = w.saturating_sub(2 + width(&name_s) + width(&cmd_s) + hint_w);
        if selected {
            let sel = Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD).fg(Color::Yellow);
            Line::from(Span::styled(format!("{marker}{name_s}{cmd_s}{}{hint}", " ".repeat(pad)), sel))
        } else {
            Line::from(vec![Span::raw(marker), Span::styled(name_s, bold()), Span::styled(cmd_s, dim()), Span::raw(" ".repeat(pad)), Span::styled(hint, dim())])
        }
    }

    /// Draw into `area`; returns where the text cursor goes (form fields), if anywhere.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer) -> Option<Position> {
        self.hits.clear();
        let mut cursor = None;
        if area.width < 4 || area.height < 2 {
            return None;
        }
        let menu_total = self.items().len();
        let form_rows = match &self.mode {
            Mode::Form(f) => Some(f.fields.len()),
            _ => None,
        };
        let msg_row = !matches!(self.mode, Mode::Form(_)) && (self.msg.is_some() || matches!(self.mode, Mode::ConfirmDelete(_)));
        // rows of the body under the title: the menu (or the form: heading, fields, message) and the message row
        let body = form_rows.map_or(menu_total + msg_row as usize, |n| 1 + n + 1);
        let want_logo = area.width >= LOGO_MIN_W;
        let (head_full, head_min) = (4, 1);
        // the box: 1 column margin, at most 100 wide; its height follows the content (and the logo)
        let box_w = if area.width >= 24 { (area.width - 2).min(100) } else { area.width };
        let max_inner = area.height.saturating_sub(2) as usize;
        let mut head = head_full;
        let mut content = head + body;
        if content > max_inner {
            head = head_min;
            content = head + body;
        }
        let logo = want_logo && max_inner >= LOGO_H as usize;
        let mut inner_h = if logo { content.max(LOGO_H as usize) } else { content };
        // breathing room: a blank row above and below, and a key hint line, when the pane has the height
        let hint_row = inner_h + 2 <= max_inner && head == head_full && matches!(self.mode, Mode::Menu);
        if hint_row {
            inner_h += 2;
        }
        let pad = (inner_h + 2 <= max_inner) as usize;
        let inner_h = (inner_h + 2 * pad).min(max_inner);
        let box_h = (inner_h + 2) as u16;
        let outer = Rect { x: area.x + (area.width - box_w) / 2, y: area.y + (area.height - box_h.min(area.height)) / 2, width: box_w, height: box_h.min(area.height) };
        Block::default().borders(Borders::ALL).border_type(BorderType::Rounded).border_style(dim()).render(outer, buf);
        let inner = Rect { x: outer.x + 1, y: outer.y + 1, width: outer.width.saturating_sub(2), height: outer.height.saturating_sub(2) };
        let left_pad = if inner.width >= 20 { 2 } else { 0 };
        let mut tx = inner.x + left_pad;
        if logo {
            let lx = inner.x + left_pad;
            let ly = inner.y + (inner.height.saturating_sub(LOGO_H)) / 2;
            for (i, r) in LOGO.iter().enumerate() {
                let rect = clip(Rect { x: lx, y: ly + i as u16, width: LOGO_W, height: 1 }, area);
                Paragraph::new(Span::styled(*r, dim())).render(rect, buf);
            }
            tx = lx + LOGO_W + 3;
        }
        let tw = (inner.x + inner.width).saturating_sub(left_pad.min(2)).saturating_sub(tx) as usize;
        if tw == 0 {
            return None;
        }
        let mut y = inner.y + pad as u16;
        let mut put = |y: u16, line: Line<'_>| {
            if y < inner.y + inner.height {
                Paragraph::new(line).render(clip(Rect { x: tx, y, width: tw as u16, height: 1 }, area), buf);
            }
        };
        put(y, Line::from(vec![Span::styled("master-agent", bold()), Span::styled(format!("  {}", env!("CARGO_PKG_VERSION")), dim())]));
        y += 1;
        if head == head_full {
            put(y + 1, Line::from(Span::styled(fit(TAGLINE, tw), dim())));
            y += 3;
        }
        match &self.mode {
            Mode::Form(f) => {
                let heading = match f.kind {
                    Kind::New => "New command",
                    Kind::Edit(_) => "Edit command",
                    Kind::OneOff => "Run a one-off command",
                };
                put(y, Line::from(Span::styled(heading, bold())));
                y += 1;
                let lw = 9usize;
                for (i, fld) in f.fields.iter().enumerate() {
                    let vw = tw.saturating_sub(lw + 1).max(1);
                    let start = fld.cur.saturating_sub(vw - 1);
                    let shown: String = fld.text.iter().skip(start).collect();
                    let shown = fit_cols(&shown, vw);
                    let focus = i == f.focus;
                    let lab = Span::styled(format!("{:<lw$}", fld.label), if focus { bold() } else { dim() });
                    put(y, Line::from(vec![lab, Span::styled(shown, if focus { bold().add_modifier(Modifier::UNDERLINED) } else { Style::default() })]));
                    if focus {
                        let before: String = fld.text[start..fld.cur].iter().collect();
                        cursor = Some(Position::new(tx + (lw + width(&before)) as u16, y));
                    }
                    y += 1;
                }
                let (txt, st) = match &f.error {
                    Some(e) => (e.clone(), Style::default().fg(Color::Red)),
                    None => ("enter next/save · tab switch field · esc cancel".to_string(), dim()),
                };
                put(y, Line::from(Span::styled(fit(&txt, tw), st)));
            }
            _ => {
                let items = self.items();
                let avail = (inner.y + inner.height).saturating_sub(y + pad as u16) as usize;
                let vis = avail.saturating_sub(msg_row as usize).max(1).min(items.len());
                if self.sel < self.top {
                    self.top = self.sel;
                }
                if self.sel >= self.top + vis {
                    self.top = self.sel + 1 - vis;
                }
                self.top = self.top.min(items.len() - vis);
                for (k, it) in items.iter().enumerate().skip(self.top).take(vis) {
                    let r = clip(Rect { x: tx, y, width: tw as u16, height: 1 }, area);
                    self.hits.push((r, *it));
                    let line = self.row(*it, k == self.sel, tw);
                    put(y, line);
                    y += 1;
                }
                if msg_row {
                    let (txt, st) = match (&self.mode, &self.msg) {
                        (Mode::ConfirmDelete(i), _) => (format!("Delete {}?  y delete · any other key keeps it", self.store.entries.get(*i).map_or("", |e| e.name.as_str())), Style::default().fg(Color::Yellow)),
                        (_, Some((m, true))) => (m.clone(), Style::default().fg(Color::Yellow)),
                        (_, Some((m, false))) => (m.clone(), dim()),
                        _ => (String::new(), dim()),
                    };
                    put(y, Line::from(Span::styled(fit(&txt, tw), st)));
                    y += 1;
                }
                if hint_row {
                    // most important first; the lowest-priority items go first on a narrow pane
                    let mut items = vec!["↑↓ select", "enter run"];
                    if self.offer.is_some() {
                        items.push("r resume");
                    }
                    if !self.store.entries.is_empty() {
                        items.extend(["ctrl+e edit", "ctrl+d delete"]);
                    }
                    items.extend(["1-9 quick start", "click a row"]);
                    while items.len() > 2 && width(&items.join(" · ")) > tw {
                        items.pop();
                    }
                    let joined = items.join(" · ");
                    let hint = if width(&joined) <= tw { joined } else { "↑↓ · enter".to_string() };
                    put(y + 1, Line::from(Span::styled(hint, dim())));
                }
            }
        }
        cursor
    }
}

fn fit_cols(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = UnicodeWidthChar::width(c).unwrap_or(0);
        if used + cw > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    out
}

struct Guard;
impl Guard {
    fn new() -> std::io::Result<Guard> {
        use ratatui::crossterm::{cursor, execute, terminal};
        terminal::enable_raw_mode()?;
        execute!(std::io::stdout(), terminal::EnterAlternateScreen, event::EnableMouseCapture, event::EnableBracketedPaste, cursor::Hide)?;
        Ok(Guard)
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        use ratatui::crossterm::{cursor, execute, terminal};
        let _ = execute!(std::io::stdout(), cursor::Show, event::DisableBracketedPaste, event::DisableMouseCapture, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

/// Run the home screen on the terminal this process has: the line to run (with --resume when the last work was resumed), or quit. `resume` asks the
/// window to resume the saved work; with no master command to start the home screen stays, without the row.
pub fn run(store: Store, offer: Option<Offer>, resume: &mut dyn FnMut() -> Result<Resumed, String>) -> anyhow::Result<Choice> {
    use ratatui::backend::CrosstermBackend;
    let mut home = Home::with_offer(store, offer);
    let guard = Guard::new()?;
    ma_ui::outertty::watch_gone(|| {});
    let mut term = ratatui::Terminal::new(CrosstermBackend::new(std::io::stdout()))?;
    // (a draw writes the cursor's position and visibility again even when no cell changed: a screen that draws on a clock is never quiet, and the window,
    // which reads a pane that keeps writing as one that repaints, would keep calling the pane idle after its claude has gone. Draw when something happened.)
    let mut dirty = true;
    let out = loop {
        if ma_ui::outertty::gone() {
            // not Choice::Quit: that ends the whole window, and only this pane's terminal is gone
            std::process::exit(0);
        }
        if std::mem::take(&mut dirty) {
            term.draw(|f| {
                let area = f.area();
                if let Some(p) = home.render(area, f.buffer_mut()) {
                    f.set_cursor_position(p);
                }
            })?;
        }
        let mut oc = Outcome::Stay;
        // drain what is queued so a burst of keys (or a paste) draws once
        let mut first = true;
        while event::poll(if first { Duration::from_millis(500) } else { Duration::ZERO })? {
            first = false;
            dirty = true;
            oc = match event::read()? {
                Event::Key(k) if k.kind != KeyEventKind::Release => home.key(k),
                Event::Mouse(m) => home.mouse(m),
                Event::Paste(s) => {
                    home.paste(&s);
                    Outcome::Stay
                }
                Event::Resize(..) => {
                    // repaint everything: a frame drawn between two quick resizes can have landed on the old size of the pane's screen
                    term.clear()?;
                    Outcome::Stay
                }
                _ => Outcome::Stay,
            };
            if oc != Outcome::Stay {
                break;
            }
        }
        match oc {
            Outcome::Stay => {}
            Outcome::Run(l) => break Choice::Run(l),
            Outcome::Quit => break Choice::Quit,
            Outcome::Resume => {
                home.offer = None;
                home.sel = home.store.preselect();
                match resume() {
                    Ok(Resumed { asked: true, .. }) => home.msg = Some(("another account: answer the question here".into(), false)),
                    Ok(Resumed { sid: Some(sid), line: Some(line), .. }) => break Choice::Resume { line, sid },
                    Ok(Resumed { line: Some(line), switched: true, .. }) => break Choice::Run(line),
                    Ok(r) => home.msg = Some((format!("resumed workers: {} · master: one-off, not kept", r.workers.join(", ")), true)),
                    Err(e) => home.msg = Some((format!("cannot resume: {e}"), true)),
                }
            }
        }
    };
    drop(term);
    drop(guard);
    Ok(out)
}

/// The command on the first line; a resumed master adds `--resume <sid>` on a second one (the prompt script runs both, the saved state reads the first).
pub fn write_choice(out: &Path, line: &str, resume: Option<&str>) -> std::io::Result<()> {
    match resume {
        Some(sid) => std::fs::write(out, format!("{line}\n--resume {sid}\n")),
        None => std::fs::write(out, format!("{line}\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(n: usize) -> Store {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("ma-home-unit-{}-{}", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = Store::load(dir.join("commands.toml"));
        s.entries.clear();
        for i in 0..n {
            s.entries.push(Entry { name: format!("agent-{i}"), line: format!("CLAUDE_CONFIG_DIR=~/.c{i} claude --flag-{i}") });
        }
        s
    }

    fn draw(h: &mut Home, w: u16, rows: u16) -> Vec<String> {
        let area = Rect::new(0, 0, w, rows);
        let mut buf = Buffer::empty(area);
        h.render(area, &mut buf);
        (0..rows).map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>().trim_end().to_string()).collect()
    }

    fn press(h: &mut Home, c: KeyCode) -> Outcome {
        h.key(KeyEvent::new(c, KeyModifiers::NONE))
    }
    fn ctrl(h: &mut Home, c: char) -> Outcome {
        h.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
    }
    fn typ(h: &mut Home, s: &str) {
        for c in s.chars() {
            press(h, KeyCode::Char(c));
        }
    }

    #[test]
    fn the_logo_needs_60_columns_the_menu_never_goes_away_and_nothing_panics_at_any_size() {
        let braille = |t: &[String]| t.iter().any(|l| l.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)));
        for (w, r) in [(60u16, 20u16), (100, 30), (200, 50), (60, 10)] {
            assert!(braille(&draw(&mut Home::new(store(3)), w, r)), "logo at {w}x{r}");
        }
        for (w, r) in [(59u16, 20u16), (40, 15), (24, 8), (60, 9)] {
            let t = draw(&mut Home::new(store(3)), w, r);
            assert!(!braille(&t), "no logo at {w}x{r}:\n{}", t.join("\n"));
            assert!(t.iter().any(|l| l.contains("▸ agent-0")), "the selected row shows at {w}x{r}:\n{}", t.join("\n"));
        }
        for w in 0..=130u16 {
            for r in 0..=34u16 {
                let mut h = Home::new(store(2));
                draw(&mut h, w, r);
                ctrl(&mut h, 'n');
                typ(&mut h, "a long name 日本語 that does not fit");
                draw(&mut h, w, r);
            }
        }
    }

    #[test]
    fn the_selected_row_is_always_on_screen_in_a_short_pane() {
        let mut h = Home::new(store(14));
        for i in 0..17 {
            let t = draw(&mut h, 60, 9);
            assert!(t.iter().filter(|l| l.contains('▸')).count() == 1, "step {i}:\n{}", t.join("\n"));
            press(&mut h, KeyCode::Down);
        }
    }

    #[test]
    fn keys_select_run_and_never_run_by_accident() {
        let mut h = Home::new(store(3));
        assert_eq!(press(&mut h, KeyCode::Char('j')), Outcome::Stay);
        assert_eq!(press(&mut h, KeyCode::Char('j')), Outcome::Stay);
        assert_eq!(press(&mut h, KeyCode::Char('k')), Outcome::Stay);
        assert_eq!(press(&mut h, KeyCode::Enter), Outcome::Run("CLAUDE_CONFIG_DIR=~/.c1 claude --flag-1".into()));
        assert_eq!(press(&mut h, KeyCode::Char('3')), Outcome::Run("CLAUDE_CONFIG_DIR=~/.c2 claude --flag-2".into()));
        assert_eq!(press(&mut h, KeyCode::Char('4')), Outcome::Stay, "no fourth command");
        assert_eq!(press(&mut h, KeyCode::Char('x')), Outcome::Stay);
        assert_eq!(ctrl(&mut h, 'c'), Outcome::Stay, "ctrl+c does not quit");
        assert_eq!(ctrl(&mut h, 'q'), Outcome::Quit);
        let mut h = Home::new(store(1));
        press(&mut h, KeyCode::Up); // wraps to Quit
        assert_eq!(press(&mut h, KeyCode::Enter), Outcome::Quit);
    }

    #[test]
    fn form_rejects_empty_and_duplicate_then_saves_and_edit_delete_confirm() {
        let mut h = Home::new(store(2));
        ctrl(&mut h, 'n');
        press(&mut h, KeyCode::Enter); // to the command field
        press(&mut h, KeyCode::Enter);
        assert!(draw(&mut h, 100, 30).join("\n").contains("the name cannot be empty"));
        typ(&mut h, "agent-1");
        press(&mut h, KeyCode::Enter);
        typ(&mut h, "x");
        press(&mut h, KeyCode::Enter);
        assert!(draw(&mut h, 100, 30).join("\n").contains("already a command named"));
        assert_eq!(h.store.entries.len(), 2);
        ctrl(&mut h, 'u'); // clear the name (focus is back on it)
        typ(&mut h, "fresh");
        press(&mut h, KeyCode::Enter);
        press(&mut h, KeyCode::Enter);
        assert_eq!(h.store.entries.len(), 3);
        assert_eq!(h.store.entries[2], Entry { name: "fresh".into(), line: "x".into() });
        assert_eq!(h.selected(), Item::Saved(2));
        // edit
        ctrl(&mut h, 'e');
        h.paste("-2\nsecond line is dropped"); // a paste goes into the focused field, newlines are control chars and dropped
        press(&mut h, KeyCode::Enter);
        press(&mut h, KeyCode::Enter);
        assert_eq!(h.store.entries[2].name, "fresh-2second line is dropped");
        // delete asks first
        ctrl(&mut h, 'd');
        press(&mut h, KeyCode::Char('n'));
        assert_eq!(h.store.entries.len(), 3);
        ctrl(&mut h, 'd');
        press(&mut h, KeyCode::Char('y'));
        assert_eq!(h.store.entries.len(), 2);
        assert_eq!(h.selected(), Item::New, "the selection stays in range");
        ctrl(&mut h, 'd'); // nothing to delete on a fixed row
        assert!(matches!(h.mode, Mode::Menu));
    }

    #[test]
    fn a_click_runs_the_row_it_hits() {
        let mut h = Home::new(store(3));
        let t = draw(&mut h, 100, 30);
        let (y, line) = t.iter().enumerate().find(|(_, l)| l.contains("agent-2")).unwrap();
        let x = line.chars().position(|c| c == 'a').unwrap() as u16;
        let click = |x, y| MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x, row: y, modifiers: KeyModifiers::NONE };
        assert_eq!(h.mouse(click(x, y as u16)), Outcome::Run("CLAUDE_CONFIG_DIR=~/.c2 claude --flag-2".into()));
        assert_eq!(h.mouse(click(0, 0)), Outcome::Stay, "a click outside the rows does nothing");
    }
}
