//! The window: master pane left, workers right, status bar, prefix keys, mouse, copy mode, overlays.
use crate::account;
use crate::caps::Caps;
use crate::menu;
use crate::onboard;
use crate::copymode::{self, Copy};
use crate::keys;
use crate::outertty;
use crate::dashboard::{self, Cursor, Move, Moved};
use crate::project;
use crate::theme::{Ink, Theme};
use crate::layout::{self, Arrange, Layout, MasterAt, Opts};
use crate::overlay::{self, Overlay};
use crate::remote::{self, HubCtl};
use crate::{board, cards, clipboard, dots, infobox, openurl, prefs, render};
use base64::Engine;
use crossbeam_channel::{select, unbounded, Receiver, Sender};
use ma_core::desktop::{Notifier, Terminal};
use ma_core::detect;
use ma_core::screen::{MouseMode, ScreenEvent};
use ma_core::{Manager, UiEvent};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::crossterm::{execute, terminal as cterm};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::{DefaultTerminal, Frame};
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct UiOpts {
    pub prefix: u8,
    pub master: u32,
    pub caps: Caps,
    pub col_pct: u16,
    /// the master pane asks for the claude command first: while no claude shows in it, say so instead of "starting"
    pub ask_master: bool,
    /// Checked before a restart ends anything: Err(why) aborts it ("the new binary does not start"). None: always allowed.
    pub can_restart: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    /// where the grid / dashboard choice is kept (ui.toml); None = not kept
    pub arrange_file: Option<std::path::PathBuf>,
    /// The layout the window had before a restart (by names, see App::ui_state): applied as the panes appear. None: a plain start.
    pub restore_ui: Option<serde_json::Value>,
    /// a line that stays on the status bar until the first key (attach: the window restarted and the panes kept running; the daemon is of another version)
    pub notice: Option<String>,
    /// why the project notes were refused when the master opened (the home folder or "/"): shown as a pop-up at once, not only to the model
    pub refusal: Option<String>,
    /// the hub the phone app and the browser pair with (every window has one, attached or not)
    pub hub: Option<Arc<dyn HubCtl>>,
    /// notifications outside the window: `prefix b` shows, tests and switches them (the switch is kept in `arrange_file`, ui.toml)
    pub notifier: Option<Arc<Notifier>>,
    /// nothing of an earlier run is on this Mac: this window starts on the dashboard, which says what to try (not saved as the choice)
    pub first_run: bool,
}

/// How `run` ended. Restart: the panes are still running (standalone) or the daemon was told to restart (attach); the caller winds
/// down and starts the program again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Quit,
    /// attach mode: the window leaves, the daemon and its panes run on
    Detach,
    Restart,
    /// attach mode, prefix R then y: only the window is run again (the daemon, its panes and what runs in them are not touched); the caller
    /// saves the layout and execs itself, then attaches to the same daemon
    RestartWindow,
}

static STOP: AtomicBool = AtomicBool::new(false);

/// A window that goes on after a restart that did not happen (the panes could not be paused) starts a new `run`: a Ctrl-C typed while it waited
/// (the terminal was cooked, the handler of the first run still installed) is not a request to quit, and what was typed meanwhile is not for a pane.
/// A SIGTERM or SIGHUP that came meanwhile is kept: the new `run` ends at once, as it always does after one.
pub fn forget_input_and_signals() {
    STOP.store(false, Ordering::SeqCst);
    // (checked after the store: a SIGTERM that comes in between is not lost)
    if STOP_BY_OTHER.load(Ordering::SeqCst) {
        STOP.store(true, Ordering::SeqCst);
    }
    unsafe {
        libc::tcflush(0, libc::TCIFLUSH);
    }
}
/// The kitty keyboard flag was pushed on the outer terminal and still has to be popped (restore_modes also runs from the panic hook).
static KEYS_PUSHED: AtomicBool = AtomicBool::new(false);
/// SIGCONT arrived (the window was stopped and continued): whatever ran meanwhile may have changed the terminal, so it is checked at once.
static CONT: AtomicBool = AtomicBool::new(false);
/// STOP was raised by a signal other than SIGINT (a terminal that closed, a kill): that one is never forgotten.
static STOP_BY_OTHER: AtomicBool = AtomicBool::new(false);
extern "C" fn on_signal(sig: libc::c_int) {
    if sig != libc::SIGINT {
        STOP_BY_OTHER.store(true, Ordering::SeqCst);
    }
    STOP.store(true, Ordering::SeqCst);
}
extern "C" fn on_cont(_: libc::c_int) {
    CONT.store(true, Ordering::SeqCst);
}

enum Cmd {
    Layout(String, Option<u32>),
}

/// The thread that reads the terminal's input into the window's loop; dropping this ends it (and waits for it).
struct InputReader {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl InputReader {
    fn start(tx: crossbeam_channel::Sender<Event>) -> InputReader {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = std::thread::spawn(move || {
            while !s.load(Ordering::SeqCst) {
                match event::poll(Duration::from_millis(100)) {
                    Ok(true) => match event::read() {
                        Ok(ev) => {
                            if tx.send(ev).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    },
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        });
        InputReader { stop, thread: Some(thread) }
    }
}

impl Drop for InputReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

enum Mode {
    Normal,
    Copy(Copy, u32),
    Transcript(Overlay),
    Help,
    Quit,
    Restart,
    /// `u`, or a click on the update chip: what is installed, check now, restart to apply, auto-update on / off
    Update,
    /// `w` in the restart box: the restart happens when no pane is busy any more (Esc cancels)
    RestartWait(Instant),
    /// an open item with no live worker to open: its full text, read-only (the board never writes the notes); the item's id
    Item(String),
    /// a Done card of a worker that was stopped with a summary: its summary, when and how it ended; the worker's name
    Ended(String),
    /// `prefix m`: pair the phone app or a browser (the code, the paired devices)
    Remote(remote::View),
    /// `prefix b`: notifications on this Mac: on / off, send a test
    Notify,
    /// `prefix a`: open the master again with another saved command (another account)
    Account(account::View),
    /// `t` on the empty board: start the demo's two workers? Only y runs it
    Demo,
    /// the notes folder was refused when the master opened (home folder or "/"): why and what to do, until a key closes it
    Refusal(String),
}

/// What a restart's layout still has to put back, by pane name (the ids are new).
struct Restore {
    focus: Option<String>,
    zoom: Option<String>,
    last_worker: Option<String>,
    /// the board's cursor: a worker by name, an item by id; and whether the board had the keyboard
    cursor: Option<(bool, String)>,
    board_focus: bool,
    since: Instant,
}

/// An entry of the status bar: its text, what a click does (None: a label), and for the master's entry the session whose dot and state follow the text.
struct Entry {
    text: String,
    act: Option<BarAct>,
    tab: Option<Info>,
}

/// What a click on a status bar item does: the same as its key after the prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarAct {
    /// a session: the master's entry (1), or a worker named on the "+N more" row
    Focus(u32),
    /// a key of the menu, as typed after the prefix
    Key(KeyCode),
    /// the update chip (u)
    Update,
    /// the `[ grid ]` / `[ dash ]` chip (l)
    Layout,
}

/// A tab of a narrow window: a pane, or the dashboard's board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabId {
    Pane(u32),
    Board,
}

enum Drag {
    Divider,
    /// a press on the fullscreen button: the rest of that gesture (drag, release) belongs to nobody, the layout changed under the pointer
    Swallow,
    Select { pane: u32, from: (u16, u16), to: (u16, u16) },
}

#[derive(Clone, Default)]
struct Info {
    name: String,
    dead: bool,
    ui: String,
    since_ms: u64,
    exit_status: Option<i64>,
    stopped: bool,
    /// the input box holds text the user typed
    draft: bool,
    /// a cloud worker's pane: a restart cuts nothing of its turn
    cloud: bool,
    /// the dashboard's card data (`board::Worker`): time since the pane wrote, time since it ended, the dialog question
    quiet_ms: u64,
    ended_ms: Option<u64>,
    dialog_title: String,
    /// claude's session id ("" until its hook said): an open item names its worker `cli_<session id>`
    session_id: String,
    /// claude's title for the session, without its state mark ("" when it names no work)
    topic: String,
    /// what the hooks say it works on (empty from a daemon older than this window)
    work: ma_core::detect::Work,
    /// the agent and its permission mode when it is not Claude ("codex · ask"), the account of a worker on its own ("@work"), else ""
    tag: String,
    /// a worker on an account of its own: an account switch leaves it running
    own_account: bool,
}

/// What a pane's state says about an agent that is not Claude, or about an account that is not the master's.
fn agent_tag(state: &serde_json::Value) -> String {
    let base = if let Some(name) = state["account"].as_str() {
        format!("@{name}")
    } else {
        match (state["agent"].as_str(), state["mode"].as_str()) {
            (Some(agent), Some(mode)) => format!("{agent} · {mode}"),
            (Some(agent), None) => agent.to_string(),
            _ => String::new(),
        }
    };
    match (base.is_empty(), state["rule"].as_str()) {
        (_, None) => base,
        (true, Some(rule)) => format!("rule {rule}"),
        (false, Some(rule)) => format!("{base} · rule {rule}"),
    }
}

impl Info {
    /// What the board knows about this worker.
    fn worker(&self, id: u32, at: project::Project) -> board::Worker {
        board::Worker {
            id,
            name: self.name.clone(),
            dead: self.dead,
            stopped: self.stopped,
            exit_status: self.exit_status,
            ui: self.ui.clone(),
            quiet_ms: self.quiet_ms,
            ended_ms: self.ended_ms,
            title: self.dialog_title.clone(),
            since_ms: self.since_ms,
            task: if self.topic.is_empty() { self.work.task.clone() } else { self.topic.clone() },
            action: self.work.action.clone(),
            asking: self.work.asking.clone(),
            answer: self.work.answer.clone(),
            project: at.name,
            branch: at.branch,
            tag: self.tag.clone(),
        }
    }
}

struct App {
    m: Arc<Manager>,
    caps: Caps,
    prefix: u8,
    master: u32,
    ask_master: bool,
    /// the master pane shows the home screen (its title says so, see ma_core::HOME_TITLE): no claude in it yet, or any more
    home: bool,
    arrange_file: Option<std::path::PathBuf>,
    focus: u32,
    lopts: Opts,
    layout: Layout,
    /// the frame of the animated state dots
    clock: dots::Clock,
    mode: Mode,
    prefix_pending: bool,
    banner: Option<(String, Instant)>,
    /// the terminal may have changed under the window (focus gained, resize): the next loop turn checks that it is still raw
    check_tty: bool,
    /// how long the banner stays (4 s; the "Updated to" line 8 s)
    banner_ttl: Duration,
    /// (state, version) of the last `update` event: a change to "installed" is announced once
    update_seen: Option<(String, Option<String>)>,
    hub: Option<Arc<dyn HubCtl>>,
    notifier: Option<Arc<Notifier>>,
    /// the banner stays until a key (the restart report: a failure must not scroll away in 4 s)
    sticky: bool,
    restore: Option<Restore>,
    register: String,
    scroll: HashMap<u32, usize>,
    pending: HashMap<u32, ((u16, u16), Instant)>,
    sized: std::collections::HashSet<u32>,
    drag: Option<Drag>,
    /// the quick look on a worker's card (see `Popup`)
    popup: Option<Popup>,
    quit: bool,
    /// leaving ends every pane (false: a detach, the daemon's panes keep running)
    quit_all: bool,
    /// leaving is a restart: nothing is ended here, the caller does it and starts the program again
    restart: bool,
    /// leaving is a window-only restart (attach mode): the daemon is not told anything
    restart_window: bool,
    can_restart: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    /// the daemon went away, or another UI attached: why
    lost: Option<String>,
    info: HashMap<u32, Info>,
    info_at: Instant,
    /// dashboard: the board has the keyboard (else the master pane; the cursor stays drawn, dim)
    board_focus: bool,
    /// dashboard: the window is under [`layout::MASTER_HIDDEN_BELOW`] columns (and shows the board, not the home screen): the keyboard went to the
    /// board when it got there, and what the user does there (the master up by its key) is left alone until the window leaves and comes back
    small_dash: bool,
    /// dashboard: the card the cursor is on
    cursor: Option<Cursor>,
    /// the cursor moved: the next layout scrolls its lane just enough to show the card
    reveal: bool,
    dscroll: dashboard::Scroll,
    model: dashboard::Model,
    /// the first run's dashboard is on: it is there only while the window is wide enough to keep the master beside it, until the user picks a layout
    first_board: bool,
    /// the demo was confirmed and the keyboard stayed on the board: the cursor goes to the first worker that needs the user, unless a key or click came first
    follow_ask: bool,
    arranged: Option<dashboard::Arranged>,
    /// the rows of the empty board's samples and demo (empty: there are workers, or no room, or no board)
    onboard: Vec<onboard::Row>,
    /// the demo's brief on its way to the master
    demo_rx: Option<Receiver<Result<(), String>>>,
    /// the last output line of the worker cards on screen (Working, Idle), read at most every 150 ms
    last_lines: HashMap<u32, String>,
    /// the project folder and branch of each working directory, and when they were read
    projects: HashMap<String, (Instant, project::Project)>,
    lines_at: Instant,
    /// the open items as the board shows them: sorted, their cards, and what they were made from (items generation, minute)
    items: ma_proto::BoardItems,
    item_cards: Vec<dashboard::ItemCard>,
    items_seen: (u64, board::Now),
    /// where the pop-up of the mode was drawn last (a press outside it closes it; an ended worker's buttons are found from it)
    popup_box: std::cell::Cell<Rect>,
    /// how far the box of an ended worker or of an item is scrolled, and how far it can be (as drawn last)
    box_scroll: usize,
    box_max: std::cell::Cell<usize>,
    title: String,
    input_tx: Sender<(u32, Vec<u8>)>,
    column_visible: Arc<AtomicBool>,
    /// what `layout {action: "info"}` answers: size, focus, pane rectangles (tests and the terminal matrix click by it)
    info_json: Arc<Mutex<serde_json::Value>>,
    out: std::io::Stdout,
}

/// The state of a session's dot (glyph, colour and animation: dots.rs), the same in the status bar, the pane headers and the cards: done (ended
/// with status 0 or stopped on purpose) is a check mark, every other death a cross.
fn dot_state(i: &Info) -> dots::State {
    dots::State::of(&i.ui, i.dead, i.stopped || i.exit_status == Some(0))
}

/// The session waits for the user.
fn asks(i: &Info) -> bool {
    !i.dead && matches!(i.ui.as_str(), "trust" | "dialog" | "permission" | "held")
}

/// What the status bar writes after a session's name: "(done)" for one that ended well (its dot is the check mark), "(dead)" for the others that
/// ended, the dialog it is stuck at.
fn tab_extra(i: &Info) -> String {
    if i.dead {
        if i.stopped || i.exit_status == Some(0) { "(done)" } else { "(dead)" }.to_string()
    } else if asks(i) {
        format!("({})", i.ui)
    } else {
        String::new()
    }
}

fn bar_act_name(a: BarAct) -> String {
    let name = match a {
        BarAct::Focus(id) => return format!("focus:{id}"),
        BarAct::Key(KeyCode::Tab) => "next",
        BarAct::Key(KeyCode::Char(c)) => match c {
            'z' => "zoom",
            'l' => "menu:layout",
            'c' => "column",
            '[' => "copy",
            't' => "log",
            'p' => "paste",
            ']' => "send_prefix",
            'r' => "revive",
            'u' => "menu:update",
            'm' => "menu:phone",
            's' => "master_side",
            'b' => "menu:notify",
            'a' => "menu:account",
            'd' => "detach",
            'R' => "restart",
            'q' => "quit",
            _ => "help",
        },
        BarAct::Key(_) => "key",
        BarAct::Update => "update",
        BarAct::Layout => "layout",
    };
    name.into()
}

/// One press of a resize key, in percent of the window.
const SPLIT_STEP: u16 = 5;

fn arrange_name(a: Arrange) -> &'static str {
    if a == Arrange::Dashboard { "dashboard" } else { "grid" }
}

/// The chip's word (8 cells with the brackets, as wide as `[ grid ]`).
fn chip_word(a: Arrange) -> &'static str {
    if a == Arrange::Dashboard { "dash" } else { "grid" }
}

/// Unix time now, in milliseconds (an ended worker's record says when it ended in the same unit).
fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn ago(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 { format!("{s}s") } else if s < 3600 { format!("{}m", s / 60) } else { format!("{}h", s / 3600) }
}

/// The fullscreen button: the right end of a pane header, 8 cells ("[ full ]" / "[ back ]"). None when the header is too short
/// to keep its text next to it.
const BUTTON_W: u16 = 8;
const BUTTON_MIN_HEADER: u16 = 24;

/// The quick look: a worker's pane in a smaller window over the board (a click or Enter on its card). While it is open it is a pane of the
/// layout like any other: its pty has the size of the window's content, keys and mouse are the pane's, and a click outside closes it.
struct Popup {
    pane: u32,
    /// the pty's (rows, cols) before it opened: put back when the popup is dismissed (not when it goes fullscreen: that is a size of its own)
    restore: (u16, u16),
}

/// Where the quick look is drawn: the frame (the title row is its top edge, the hint its bottom edge), the pane's content inside it, and the two
/// buttons in the top edge (empty when the frame is too narrow to keep a title next to them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PopupGeom {
    frame: Rect,
    content: Rect,
    full: Rect,
    close: Rect,
}

/// The box is this share of the body in each direction, rounded to the nearest cell, but never smaller than POPUP_FLOOR (a pane needs room to be
/// read) and never larger than the body: a window below the floor gets the whole body. There is no upper cap: a big window gets a big box.
const POPUP_PERCENT: u32 = 70;
const POPUP_FLOOR: (u16, u16) = (80, 24);
/// A body smaller than this (columns, rows) cannot hold a frame with a row inside: no box.
const POPUP_FRAME_MIN: (u16, u16) = (4, 3);
const CLOSE_LABEL: &str = "[ x ]";

/// One side of the box: POPUP_PERCENT of `side` rounded, at least `floor`, at most `side`.
fn popup_side(side: u16, floor: u16) -> u16 {
    let share = (side as u32 * POPUP_PERCENT + 50) / 100;
    (share as u16).max(floor).min(side)
}

/// The box over `body`: POPUP_PERCENT of it, at least POPUP_FLOOR, at most the body, centred. None when the body cannot hold a frame with a row inside.
fn popup_geom(body: Rect) -> Option<PopupGeom> {
    if body.width < POPUP_FRAME_MIN.0 || body.height < POPUP_FRAME_MIN.1 {
        return None;
    }
    let (w, h) = (popup_side(body.width, POPUP_FLOOR.0), popup_side(body.height, POPUP_FLOOR.1));
    let frame = Rect { x: body.x + (body.width - w) / 2, y: body.y + (body.height - h) / 2, width: w, height: h };
    let content = Rect { x: frame.x + 1, y: frame.y + 1, width: w - 2, height: h - 2 };
    let (bw, cw) = (BUTTON_W, CLOSE_LABEL.len() as u16);
    // " [ full ] [ x ] " ends one cell before the corner's neighbour; a frame under 30 wide keeps its title instead
    let (full, close) = if w >= 30 {
        let close = Rect { x: frame.right() - 8, y: frame.y, width: cw, height: 1 };
        (Rect { x: close.x - 1 - bw, y: frame.y, width: bw, height: 1 }, close)
    } else {
        (Rect::default(), Rect::default())
    };
    Some(PopupGeom { frame, content, full, close })
}

fn button_label(zoom: bool) -> &'static str {
    if zoom { "[ back ]" } else { "[ full ]" }
}

fn button_rect(header: Rect) -> Option<Rect> {
    (header.height > 0 && header.width >= BUTTON_MIN_HEADER).then(|| Rect { x: header.x + header.width - BUTTON_W, width: BUTTON_W, height: 1, ..header })
}

impl App {
    /// Something to hide (more than one pane in the layout) or to restore (zoomed), and a mouse to click it with.
    fn button_rect(&self, header: Rect) -> Option<Rect> {
        if !self.caps.mouse || self.layout.tabbed || !(self.layout.panes.len() > 1 || self.layout.dashboard || self.lopts.zoom) {
            return None;
        }
        button_rect(header)
    }

    /// Fullscreen a pane (focus it first), or restore the split when it already is the fullscreen one. None: the focused pane.
    fn toggle_zoom(&mut self, pane: Option<u32>) {
        let p = pane.unwrap_or(self.focus);
        if !self.all().contains(&p) {
            return;
        }
        if self.lopts.zoom && self.focus == p {
            // back: the window is what it was before (the board keeps its cursor and the keyboard if it had it)
            self.lopts.zoom = false;
        } else {
            self.focus_pane(p);
            self.lopts.zoom = true;
            if self.lopts.arrange == Arrange::Dashboard && p != self.master {
                self.cursor = Some(Cursor::Worker(p));
                self.reveal = true;
            }
        }
    }

    /// The board has the keys: dashboard on screen, not fullscreen, keyboard on the board.
    fn board_keys(&self) -> bool {
        self.layout.dashboard && !self.lopts.zoom && self.board_focus && self.popup.is_none()
    }

    /// The pane that gets unprefixed keys, pastes and `prefix ]`. None: the board has the keyboard, or the focused worker is not on screen
    /// (a card is not a pane: nothing is ever typed into a worker you cannot see).
    fn typing_pane(&self) -> Option<u32> {
        if let Some(p) = &self.popup {
            return Some(p.pane); // the quick look is a pane: it gets the keys
        }
        if self.board_keys() || (self.layout.dashboard && !self.lopts.zoom && self.focus != self.master) {
            return None;
        }
        Some(self.focus)
    }

    /// Select a pane the way `prefix 1-9`, Tab, a tab or a status bar item does: a pane in the grid; in the dashboard the master gets the
    /// keyboard and a worker's card gets the cursor (it is not opened).
    fn goto(&mut self, id: u32) {
        if !self.all().contains(&id) {
            return;
        }
        self.focus_pane(id);
        // (the arrangement, not the layout on screen: with the column hidden there is no board yet, and the click that asks for this shows it)
        if self.lopts.arrange == Arrange::Dashboard && !self.lopts.zoom {
            if id == self.master {
                self.board_focus = false;
            } else {
                self.board_focus = true;
                self.cursor = Some(Cursor::Worker(id));
                self.reveal = true;
            }
        }
    }

    /// The dashboard's cursor to a card (a worker card also takes the focus: `focus` stays the worker under the cursor).
    fn set_cursor(&mut self, c: Cursor) {
        if let Cursor::Worker(id) = &c {
            self.focus_pane(*id);
        }
        self.cursor = Some(c);
        self.reveal = true;
    }

    /// The keyboard back to the master pane (the cursor stays, drawn dim).
    fn to_master(&mut self) {
        self.follow_ask = false;
        self.board_focus = false;
        let m = self.master;
        self.focus_pane(m);
    }

    /// Enter or Space on a card, or a click: a worker opens in the quick look (`fullscreen`: fullscreen at once, `prefix z`); an item opens its
    /// worker fullscreen, or a read-only box.
    fn open_cursor(&mut self, fullscreen: bool) {
        match self.cursor.clone() {
            Some(Cursor::Worker(id)) => {
                self.board_focus = true;
                if fullscreen {
                    self.toggle_zoom(Some(id));
                } else {
                    self.open_popup(id);
                }
            }
            Some(Cursor::Item(id)) => self.open_item(&id),
            Some(Cursor::Ended(name)) => self.open_ended(&name),
            None => {}
        }
    }

    /// The quick look on a worker: its pane in a smaller window over the board. The pty is resized to that window by the next layout.
    fn open_popup(&mut self, id: u32) {
        let Ok(p) = self.m.pane(id) else { return };
        if !self.all().contains(&id) || id == self.master || popup_geom(self.body()).is_none() {
            return;
        }
        let restore = p.st.lock().unwrap().screen.size();
        self.focus_pane(id);
        self.popup = Some(Popup { pane: id, restore });
    }

    /// Dismiss the quick look: the pty gets the size it had before (at once: the layout no longer knows this pane).
    fn close_popup(&mut self) {
        let Some(p) = self.popup.take() else { return };
        self.pending.remove(&p.pane);
        if let Ok(pane) = self.m.pane(p.pane) {
            if pane.st.lock().unwrap().screen.size() != p.restore {
                pane.resize(p.restore.0, p.restore.1);
            }
        }
    }

    /// The quick look's pane fullscreen (the pty takes the fullscreen size; there is nothing to put back).
    fn popup_fullscreen(&mut self) {
        let Some(p) = self.popup.take() else { return };
        self.pending.remove(&p.pane);
        self.board_focus = true;
        self.toggle_zoom(Some(p.pane));
    }

    /// The body of the window: everything above the status bar.
    fn body(&self) -> Rect {
        Rect { x: self.layout.status.x, y: 0, width: self.layout.status.width, height: self.layout.status.y }
    }

    fn popup_geom(&self) -> Option<PopupGeom> {
        self.popup.as_ref().and_then(|_| popup_geom(self.body()))
    }

    // ---- a Done card of a worker that was stopped with a summary: no pane, an info box like an open item's ----------------------------------

    fn ended_rec(&self, name: &str) -> Option<&ma_proto::EndedWorker> {
        self.items.done.iter().find(|d| d.name == name)
    }

    /// The pane the box may open fullscreen: one of that name still in the window (an ended pane that was not removed).
    fn ended_pane(&self, name: &str) -> Option<u32> {
        self.pane_named(name).filter(|id| *id != self.master)
    }

    fn ended_view(&self, name: &str) -> infobox::EndedBox {
        let width = (self.layout.status.width as usize).saturating_sub(10).clamp(20, 64);
        let max_rows = (self.layout.status.y as usize).saturating_sub(2);
        match self.ended_rec(name) {
            Some(rec) => infobox::ended_box(rec, unix_ms(), self.ended_pane(name).is_some(), width, max_rows, self.box_scroll),
            None => infobox::EndedBox { title: name.to_string(), lines: vec![format!("{}   Esc closes", infobox::CLOSE), String::new(), "This worker is no longer in the Done column.".into()], button_row: 0, has_full: false, max_scroll: 0 },
        }
    }

    fn open_ended(&mut self, name: &str) {
        if self.ended_rec(name).is_some() {
            self.board_focus = true;
            self.box_scroll = 0;
            self.mode = Mode::Ended(name.to_string());
        }
    }

    /// [ full ] of the box: the worker's pane fullscreen (the same call as a card's).
    fn ended_full(&mut self, name: &str) {
        self.mode = Mode::Normal;
        if let Some(p) = self.ended_pane(name) {
            self.board_focus = true;
            self.toggle_zoom(Some(p));
        }
    }

    /// The box a press outside of which closes it: the pop-up of the mode, else the quick look. One rule for every pop-up.
    fn top_box(&self) -> Option<Rect> {
        match &self.mode {
            Mode::Normal => self.popup_geom().map(|g| g.frame),
            // copy mode inside the quick look is still the quick look
            Mode::Copy(_, id) => self.popup.as_ref().filter(|p| p.pane == *id).and_then(|_| self.popup_geom()).map(|g| g.frame),
            _ => Some(self.popup_box.get()),
        }
    }

    /// Close the topmost pop-up as Esc / [ x ] does: nothing is answered or confirmed.
    fn dismiss(&mut self) {
        match self.mode {
            Mode::Normal | Mode::Copy(..) => {
                self.mode = Mode::Normal;
                self.close_popup();
            }
            Mode::RestartWait(_) => self.cancel_restart_wait(),
            Mode::Account(ref v) => {
                if matches!(v.step, account::Step::Wait(_)) {
                    self.set_drain(false);
                }
                self.mode = Mode::Normal;
            }
            // as Esc on the panel does: a code nobody is looking at is not left on offer
            Mode::Remote(_) => {
                if let Some(h) = &self.hub {
                    h.cancel();
                }
                self.mode = Mode::Normal;
            }
            _ => self.mode = Mode::Normal,
        }
    }

    fn cancel_restart_wait(&mut self) {
        self.mode = Mode::Normal;
        self.set_drain(false);
        self.banner("restart cancelled");
    }

    fn scroll_box(&mut self, by: isize) {
        self.box_scroll = self.box_scroll.min(self.box_max.get()).saturating_add_signed(by).min(self.box_max.get());
    }

    /// A press inside an ended worker's box: [ x ] closes it, [ full ] goes fullscreen, the rest of the box does nothing.
    fn ended_click(&mut self, name: &str, m: MouseEvent) {
        let b = self.popup_box.get();
        let at = |r: Rect| m.column >= r.x && m.column < r.x + r.width && m.row >= r.y && m.row < r.y + r.height;
        let v = self.ended_view(name);
        let (full, close) = infobox::buttons(b, v.button_row, v.has_full);
        if full.is_some_and(at) {
            self.ended_full(name);
            self.drag = Some(Drag::Swallow);
        } else if at(close) {
            self.dismiss();
            self.drag = Some(Drag::Swallow);
        }
    }

    /// [ send to master ] of an open item's box, as the phone app's: the item's id goes into the master's input box, after what is
    /// there (once), and the keyboard goes to the master. Nothing is sent. Typed only into an input box that is on screen: in a
    /// dialog the digits of an id would answer it.
    fn send_to_master(&mut self, id: &str) {
        self.mode = Mode::Normal;
        if !self.items.items.iter().any(|i| i.id == id) {
            return;
        }
        // (items.json can be edited by hand: nothing but a plain id is typed)
        if !id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
            return self.banner("this item's id cannot be typed");
        }
        let Ok(p) = self.m.pane(self.master) else { return };
        let state = p.state();
        let ui = state["ui"].as_str().unwrap_or("");
        if state["proc"] != "alive" {
            return self.banner("the master of this item is not running");
        }
        if ["trust", "dialog", "permission", "held"].contains(&ui) {
            return self.banner("the master waits at a dialog: answer it, then send the item");
        }
        let (rows, draft, spaced) = {
            let st = p.st.lock().unwrap();
            let (row, col) = st.screen.cursor();
            let before = col.checked_sub(1).and_then(|c| st.screen.cell(row, c));
            (st.screen.rows(), detect::draft_shown(&*st.screen), before.map_or(true, |c| c.text.trim().is_empty()))
        };
        // (the box on screen is the test, not idle: a claude that is repainting reads as "starting" for a moment)
        if !detect::input_box_shown(&rows) {
            return self.banner("the master is not at its input box");
        }
        if !(draft && detect::box_text(&rows).split_whitespace().any(|w| w == id)) {
            let gap = if draft && !spaced { " " } else { "" };
            self.scroll.remove(&self.master);
            let _ = self.input_tx.send((self.master, format!("{gap}{id} ").into_bytes()));
        }
        self.board_focus = false;
        self.goto(self.master);
    }

    fn open_item(&mut self, id: &str) {
        let Some(item) = self.items.items.iter().find(|i| i.id == id).cloned() else { return };
        self.board_focus = true;
        match self.item_worker(&item) {
            Some(w) => self.toggle_zoom(Some(w)),
            None => {
                self.box_scroll = 0;
                self.mode = Mode::Item(item.id);
            }
        }
    }

    /// The pane of an item's worker, in this window.
    fn item_worker(&self, item: &ma_proto::OpenItem) -> Option<u32> {
        let ids = self.workers();
        let refs: Vec<board::PaneRef> = ids.iter().filter_map(|id| self.info.get(id).map(|i| board::PaneRef { id: *id, name: &i.name, session_id: &i.session_id })).collect();
        board::link_worker(item, &refs)
    }

    /// Switch the arrangement of this window. Entering the dashboard with a worker focused hands the keyboard to the board (its pane is gone).
    fn set_arrange(&mut self, a: Arrange) {
        self.first_board = false;
        self.lopts.arrange = a;
        if a == Arrange::Dashboard && self.focus != self.master {
            self.board_focus = true;
            self.cursor = Some(Cursor::Worker(self.focus));
            self.reveal = true;
        } else {
            self.board_focus = false;
        }
    }

    fn workers(&self) -> Vec<u32> {
        self.m.panes().iter().map(|p| p.id).filter(|id| *id != self.master).collect()
    }

    fn anim(&self) -> dots::Anim {
        dots::Anim { frame: self.clock.frame, motion: self.caps.motion, color: self.caps.color, depth: self.caps.depth }
    }

    fn dot(&self, i: &Info) -> dots::Dot {
        dots::dot(dot_state(i), self.anim())
    }

    /// A timer tick: true when the screen has to be drawn for the dots (one is animated and its frame changed).
    fn tick_dots(&mut self, elapsed: Duration) -> bool {
        let animated = dots::animated(self.all().iter().filter_map(|id| self.info.get(id)).map(dot_state), self.caps.motion);
        self.clock.tick(elapsed, animated)
    }

    fn all(&self) -> Vec<u32> {
        let mut v = vec![self.master];
        v.extend(self.workers());
        v
    }

    fn banner(&mut self, s: impl Into<String>) {
        self.banner = Some((s.into(), Instant::now()));
        self.banner_ttl = Duration::from_secs(4);
        self.sticky = false;
    }

    /// A banner that stays a little longer (news the user should read, not an acknowledgement).
    fn banner_long(&mut self, s: impl Into<String>) {
        self.banner(s);
        self.banner_ttl = Duration::from_secs(8);
    }

    /// The updater's status, as the manager holds it (the daemon's, in attach mode).
    fn update_now(&self) -> Option<Upd> {
        self.m.update_status().map(|v| Upd::from(&v))
    }

    /// The chip at the right end of the status bar, left of the layout chip: `↻ v0.2.0` (installed, restart to apply) or `↑ v0.2.0` (on offer, this
    /// install cannot take it by itself); the glyph alone in a narrow bar. Hidden once dismissed (until the next version).
    fn update_chip(&self) -> Option<(Rect, String)> {
        let u = self.update_now().filter(|u| !u.dismissed)?;
        let glyph = match u.state.as_str() {
            "installed" => '↻',
            "notice" => '↑',
            _ => return None,
        };
        let s = self.chip_row();
        let label = if s.width < 64 { format!(" {glyph} ") } else { format!(" {glyph} v{} ", u.version.as_deref()?) };
        let w = label.chars().count() as u16;
        let layout_chip = self.layout_chip_w();
        (s.width >= 40 + w + layout_chip).then(|| (Rect { x: s.x + s.width - layout_chip - w, width: w, ..s }, label))
    }

    /// Ctrl-] m: pair the phone app or a browser with this Mac's hub.
    fn open_remote(&mut self) {
        let Some(h) = &self.hub else { return self.banner_long("this window has no hub: phones and browsers pair from one that has") };
        h.open();
        self.mode = Mode::Remote(remote::View::new());
    }

    fn on_remote_key(&mut self, k: KeyEvent) {
        let (c, arrow) = match k.code {
            KeyCode::Esc => ('\x1b', 0),
            KeyCode::Char(c) => (c, 0),
            KeyCode::Up => ('\0', -1),
            KeyCode::Down => ('\0', 1),
            _ => return,
        };
        let Some(h) = self.hub.clone() else { return self.mode = Mode::Normal };
        let Mode::Remote(v) = &mut self.mode else { return };
        match remote::key(v, &h.status(), c, arrow) {
            remote::Act::None => {}
            remote::Act::Close => {
                // a code nobody is looking at is not left on offer
                h.cancel();
                self.mode = Mode::Normal;
            }
            remote::Act::Choose(net) => h.choose(net),
            remote::Act::Pair(control) => h.pair(control),
            remote::Act::Copy(link) => {
                let how = clipboard::copy(&link, &self.caps, &mut self.out);
                self.banner(if how == "register" { "no clipboard path here: type the link".to_string() } else { format!("link copied via {how}: it pairs one browser, treat it as a secret") });
            }
            remote::Act::Revoke(id) => h.revoke(&id),
            remote::Act::RevokeAll => h.revoke_all(),
            remote::Act::SetControl(id, control) => h.set_control(&id, control),
            remote::Act::Anywhere(id, on) => h.set_anywhere(id.as_deref(), on),
        }
    }

    /// The panel: the code page (network, QR, keys) or the list of paired devices. The QR is painted cell by cell, black on white, whatever the
    /// theme; a window too small for it says how big it has to be (the browser link is there as text).
    fn draw_remote(&self, buf: &mut ratatui::buffer::Buffer, body: Rect, v: &remote::View) -> Rect {
        let Some(h) = &self.hub else { return Rect::default() };
        let st = h.status();
        if v.page == remote::Page::Devices {
            return popup_wrapped(buf, body, "paired devices", &remote::device_lines(&st, v), None);
        }
        // room for the QR: its rows and columns plus the text around it and the box's border; a low window drops the explanations first
        let modules = if v.web { v.web_link(&st).map(|w| &w.modules) } else { st.pairing.as_ref().map(|p| &p.modules) };
        let size = modules.map(|m| remote::qr_size(m));
        let short = size.is_some_and(|(rows, _)| body.height < rows + remote::ROWS_FULL);
        let fits = size.filter(|(rows, cols)| body.height >= rows + remote::ROWS_SHORT && body.width >= cols + 6);
        let qr = modules.and_then(|m| Some((m, fits?)));
        popup_wrapped(buf, body, "phone and browser", &remote::code_lines(&st, v, qr.map(|q| q.1), short), qr)
    }

    fn update_do(&mut self, action: &str) {
        if let Err(e) = self.m.update_action(action) {
            self.banner(format!("update: {e}"));
        }
    }

    /// An `update` event: announce a new install once; the state itself is read from the manager when drawn.
    fn on_update_event(&mut self, v: &serde_json::Value) {
        let state = v["state"].as_str().unwrap_or("").to_string();
        let version = v["version"].as_str().map(String::from);
        let prev = self.update_seen.replace((state.clone(), version.clone()));
        if v["first_run"] == true {
            self.banner(format!("Auto-update is on. {} u to change.", prefix_name(self.prefix)));
        }
        // the first event is the state the window started with (an update an earlier window installed is not news): only a change is
        if state == "installed" && prev.as_ref().map_or(false, |p| *p != (state.clone(), version.clone())) {
            let (v, p) = (version.unwrap_or_default(), prefix_name(self.prefix));
            if self.m.remote().is_some() {
                // attach mode: the window restarts alone, the daemon keeps the old binary until e
                self.banner_long(format!("Updated to v{v}. Restart to apply: {p} R, y = the window; {p} R, e = the daemon too."));
            } else {
                self.banner_long(format!("Updated to v{v}. Restart to apply ({p} R)."));
            }
        }
    }

    /// The lines of the update overlay.
    fn update_lines(&self) -> Vec<String> {
        let Some(u) = self.update_now() else { return vec!["No updater in this window.".into(), String::new(), "Esc  close".into()] };
        let ver = u.version.as_deref().unwrap_or("?");
        let mut l = vec![format!("master-agent {} (running)", u.running)];
        l.push(match u.state.as_str() {
            // attach mode: y in the box restarts the window only; the daemon keeps its old code until e
            "installed" if self.m.remote().is_some() => format!("installed: v{ver}, restart to apply (R then y: the window; R then e: the daemon too)"),
            "installed" => format!("installed: v{ver}, restart to apply"),
            "notice" => match (&u.cmd, &u.note) {
                (Some(_), _) => format!("v{ver} is out; this install cannot take it by itself"),
                (None, Some(n)) => format!("v{ver} is out ({n})"),
                _ => format!("v{ver} is out"),
            },
            "checking" => "checking for a newer release...".into(),
            "downloading" => format!("downloading v{ver}..."),
            "failed" => format!("the last check failed: {}", u.error.as_deref().unwrap_or("?")),
            "disabled" => format!("off: {}", u.note.as_deref().unwrap_or("")),
            _ => "up to date".into(),
        });
        l.push(format!("auto-update: {}    last check: {}", if u.auto { "on" } else { "off" }, last_check_text(u.last_check)));
        if let Some(c) = &u.cmd {
            l.push(format!("run: {c}"));
        }
        l.push(String::new());
        let mut keys = vec![];
        if u.state == "installed" {
            keys.push("R restart now");
        }
        if u.state != "disabled" || u.auto == false {
            keys.push("c check now");
        }
        keys.push(if u.auto { "a turn auto-update off" } else { "a turn auto-update on" });
        if matches!(u.state.as_str(), "installed" | "notice") && !u.dismissed {
            keys.push("x dismiss");
        }
        if u.cmd.is_some() {
            keys.push("Enter copy the command");
        }
        keys.push("Esc close");
        l.push(keys.iter().map(|k| format!("[{}] {}", k.split_once(' ').unwrap().0, k.split_once(' ').unwrap().1)).collect::<Vec<_>>().join("   "));
        l
    }

    fn on_update_key(&mut self, k: KeyEvent) {
        let u = self.update_now();
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            KeyCode::Char('R') if u.as_ref().map_or(false, |u| u.state == "installed") => self.open_restart_box(),
            KeyCode::Char('c') => self.update_do("check"),
            KeyCode::Char('a') => {
                let on = u.as_ref().map_or(true, |u| u.auto);
                self.update_do(if on { "auto_off" } else { "auto_on" });
            }
            KeyCode::Char('x') if u.as_ref().map_or(false, |u| matches!(u.state.as_str(), "installed" | "notice")) => {
                self.update_do("dismiss");
                self.mode = Mode::Normal;
            }
            KeyCode::Enter => {
                if let Some(c) = u.and_then(|u| u.cmd) {
                    self.mode = Mode::Normal;
                    let f = self.focus;
                    self.copy_text(&c, f);
                }
            }
            _ => {}
        }
    }

    fn on_notify_key(&mut self, k: KeyEvent) {
        let Some(n) = self.notifier.clone() else { return self.mode = Mode::Normal };
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            KeyCode::Char('a') => {
                let to = if n.why_off().is_none() { "false" } else { "true" };
                let r = self.arrange_file.as_ref().map(|f| ma_update::settings::set(f, "notify", to));
                if let Some(Err(e)) = r {
                    self.banner(format!("notifications: cannot write the setting: {e}"));
                }
            }
            KeyCode::Char('t') if n.why_off().is_none() => {
                // off the window's thread: osascript may take its time
                let m = self.m.clone();
                std::thread::spawn(move || m.notify(None, format!("test notification: {}", n.test()), "info".into()));
            }
            _ => {}
        }
    }

    fn pane_named(&self, name: &str) -> Option<u32> {
        self.info.iter().find(|(_, i)| i.name == name).map(|(id, _)| *id)
    }

    /// The layout by names, for the next start (a restart gives every pane a new id).
    fn ui_state(&self) -> serde_json::Value {
        let name = |id: u32| self.info.get(&id).map(|i| i.name.clone());
        serde_json::json!({
            "focus": name(self.focus),
            "zoom": if self.lopts.zoom { name(self.focus) } else { None },
            "column": self.lopts.column,
            "master_pct": self.lopts.master_pct,
            "rows_pct": self.lopts.rows_pct,
            "last_worker": if self.lopts.last_worker != 0 { name(self.lopts.last_worker) } else { None },
            "board": {
                "focus": self.board_focus,
                "cursor": match &self.cursor {
                    Some(Cursor::Worker(id)) => name(*id).map(|n| serde_json::json!({"worker": n})),
                    Some(Cursor::Item(id)) => Some(serde_json::json!({"item": id})),
                    Some(Cursor::Ended(_)) | None => None, // an ended worker's card is not put back by a restart: the cursor goes to the first card

                },
            },
        })
    }

    /// Put back what the old window had, as each named pane appears; the user's first key or click ends it, and so do 30 s.
    fn apply_restore(&mut self) {
        let Some(mut r) = self.restore.take() else { return };
        if r.since.elapsed() > Duration::from_secs(30) {
            return;
        }
        if let Some(id) = r.last_worker.as_deref().and_then(|n| self.pane_named(n)) {
            self.lopts.last_worker = id;
            r.last_worker = None;
        }
        match r.cursor.clone() {
            Some((false, id)) => {
                self.cursor = Some(Cursor::Item(id));
                self.board_focus = r.board_focus;
                r.cursor = None;
            }
            Some((true, n)) => {
                if let Some(id) = self.pane_named(&n) {
                    self.cursor = Some(Cursor::Worker(id));
                    self.board_focus = r.board_focus;
                    r.cursor = None;
                }
            }
            None => {}
        }
        if let Some(id) = r.focus.as_deref().and_then(|n| self.pane_named(n)) {
            self.focus_pane(id);
            r.focus = None;
        }
        if let Some(id) = r.zoom.as_deref().and_then(|n| self.pane_named(n)) {
            self.focus_pane(id);
            self.lopts.zoom = true;
            r.zoom = None;
        }
        if r.focus.is_some() || r.zoom.is_some() || r.last_worker.is_some() || r.cursor.is_some() {
            self.restore = Some(r);
        }
    }

    fn set_drain(&self, on: bool) {
        self.m.draining.store(on, Ordering::SeqCst);
        if let Some(r) = self.m.remote() {
            r.drain(on);
        }
    }

    /// The restart box lists busy panes and unsent drafts: it is drawn from the state as of now, not from the last refresh (up to a second old).
    fn open_restart_box(&mut self) {
        if self.m.asking_account.load(std::sync::atomic::Ordering::SeqCst) {
            return self.banner("answer the account question first");
        }
        self.info_at = Instant::now() - Duration::from_secs(10);
        self.mode = Mode::Restart;
    }

    /// Panes a restart would cut mid-turn.
    fn busy_names(&self) -> Vec<String> {
        self.busy_panes().map(|i| i.name.clone()).collect()
    }

    /// Panes an account switch would cut mid-turn.
    fn busy_on_the_master_account(&self) -> Vec<String> {
        self.busy_panes().filter(|i| !i.own_account).map(|i| i.name.clone()).collect()
    }

    fn busy_panes(&self) -> impl Iterator<Item = &Info> {
        self.all().into_iter().filter_map(|id| self.info.get(&id)).filter(|i| i.ui == "busy" && !i.cloud)
    }

    fn draft_names(&self) -> Vec<String> {
        self.all().iter().filter_map(|id| self.info.get(id)).filter(|i| i.draft && !i.dead).map(|i| i.name.clone()).collect()
    }

    /// While the restart waits: go when nothing is busy, give up after the cap (MASTER_AGENT_RESTART_WAIT_S, default 600 s).
    fn tick_restart_wait(&mut self) {
        let Mode::RestartWait(since) = self.mode else { return };
        let cap = std::env::var("MASTER_AGENT_RESTART_WAIT_S").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(600.0);
        if self.busy_names().is_empty() {
            self.mode = Mode::Normal;
            self.begin_restart();
            if !self.restart {
                self.set_drain(false);
            }
        } else if since.elapsed().as_secs_f64() >= cap {
            self.mode = Mode::Normal;
            self.set_drain(false);
            self.banner("gave up waiting for the busy panes: R asks again");
        }
    }

    /// Ask who every saved command is signed in to (off the window's thread).
    fn open_accounts(&mut self) {
        let mut v = account::View::new();
        v.rx = Some(self.ask_account(serde_json::json!({"action": "list"})));
        self.info_at = Instant::now() - Duration::from_secs(10);
        self.mode = Mode::Account(v);
    }

    fn ask_account(&self, args: serde_json::Value) -> Receiver<Result<serde_json::Value, String>> {
        let (tx, rx) = unbounded();
        let m = self.m.clone();
        std::thread::spawn(move || {
            let _ = tx.send(m.account_action(&args));
        });
        rx
    }

    fn account_act(&mut self, act: account::Act) {
        match act {
            account::Act::Nothing => {}
            account::Act::Close => self.mode = Mode::Normal,
            account::Act::Wait => self.set_drain(true),
            account::Act::Unwait => {
                self.set_drain(false);
                self.mode = Mode::Normal;
            }
            account::Act::Switch(name) => {
                self.set_drain(false);
                let rx = self.ask_account(account::switch_args(&name));
                if let Mode::Account(v) = &mut self.mode {
                    v.rx = Some(rx);
                }
            }
        }
    }

    /// The account box's answers, and its wait for the busy panes. True: the screen changed.
    fn tick_accounts(&mut self) -> bool {
        let idle = self.busy_on_the_master_account().is_empty();
        let cap = std::env::var("MASTER_AGENT_RESTART_WAIT_S").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(600.0);
        let Mode::Account(v) = &mut self.mode else { return false };
        if let account::Step::Wait(since) = v.step {
            if since.elapsed().as_secs_f64() >= cap {
                self.mode = Mode::Normal;
                self.set_drain(false);
                self.banner("gave up waiting for the busy panes: a asks again");
                return true;
            }
            if idle {
                let act = v.idle();
                self.account_act(act);
                return true;
            }
            return false;
        }
        if matches!(v.step, account::Step::Busy(_)) {
            // (they finished before the user said wait or cut: nothing is left to cut, the switch goes on)
            if idle {
                let act = v.idle();
                self.account_act(act);
                return true;
            }
            return false;
        }
        let Some(r) = v.rx.as_ref().and_then(|rx| rx.try_recv().ok()) else { return false };
        v.rx = None;
        match (&v.step, r) {
            (account::Step::Switching, Ok(ok)) => {
                self.mode = Mode::Normal;
                let name = ok["name"].as_str().unwrap_or("");
                self.banner(match ok["asked"] == true {
                    true => format!("{name}: answer the question in the master's pane (resume, or start fresh)"),
                    false => format!("the master opens with {name}: nothing of the old account is resumed"),
                });
            }
            (account::Step::Switching, Err(e)) => {
                v.step = account::Step::Choose;
                v.note = e;
            }
            (_, r) => v.listed(r),
        }
        true
    }

    fn refresh_info(&mut self) {
        if self.info_at.elapsed() < Duration::from_millis(150) && !self.info.is_empty() {
            return;
        }
        self.info_at = Instant::now();
        self.info.clear();
        self.home = false;
        for p in self.m.panes() {
            let s = p.state();
            if p.id == self.master {
                self.home = self.ask_master && s["title"] == ma_core::HOME_TITLE;
            }
            // the master pane asks for the claude command first: until a claude shows in it, it is not "starting"
            let plain = self.ask_master && p.id == self.master && s["ui"] == "starting";
            self.info.insert(
                p.id,
                Info {
                    name: if p.id == self.master { "master".into() } else { p.name.clone() },
                    dead: s["proc"] != "alive",
                    ui: if plain { "no claude".to_string() } else { s["ui"].as_str().unwrap_or("").to_string() },
                    since_ms: s["since_ms"].as_u64().unwrap_or(0),
                    exit_status: s["exit_status"].as_i64(),
                    stopped: s["stopped"].as_bool().unwrap_or(false),
                    draft: s["draft"] == serde_json::json!(true),
                    cloud: s["cloud"] == serde_json::json!(true),
                    quiet_ms: s["signals"]["quiet_ms"].as_u64().unwrap_or(0),
                    ended_ms: s["ended_ms"].as_u64(),
                    dialog_title: s["dialog_title"].as_str().unwrap_or("").to_string(),
                    session_id: s["session_id"].as_str().unwrap_or("").to_string(),
                    topic: match s["agent"].as_str() {
                        Some("codex") => cards::codex_topic(s["title"].as_str().unwrap_or("")),
                        _ => cards::topic(s["title"].as_str().unwrap_or("")),
                    },
                    tag: agent_tag(&s),
                    own_account: s["account"].is_string(),
                    work: serde_json::from_value(s["work"].clone()).unwrap_or_default(),
                },
            );
        }
    }

    fn send_keys(&mut self, id: u32, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.scroll.remove(&id);
            let _ = self.input_tx.send((id, bytes));
        }
    }

    fn focus_pane(&mut self, id: u32) {
        if self.all().contains(&id) {
            self.focus = id;
            if id != self.master {
                self.lopts.last_worker = id;
            }
        }
    }

    fn layout_body_h(&self) -> u16 {
        self.layout.status.y.max(1)
    }

    // ---- layout ----------------------------------------------------------------------------------------------

    fn relayout(&mut self, area: Rect) {
        if !self.all().contains(&self.focus) {
            self.focus = self.master;
        }
        if !self.lopts.column && self.focus != self.master && !self.lopts.zoom {
            self.focus = self.master;
        }
        // the home screen has the whole window: no board beside it (it is there as soon as a claude is)
        self.lopts.home = self.home;
        if self.home && self.lopts.arrange == Arrange::Dashboard && !self.lopts.zoom {
            self.focus = self.master;
        }
        if self.first_board {
            self.lopts.arrange = if area.width >= dashboard::DASH_SPLIT_MIN { Arrange::Dashboard } else { Arrange::Grid };
        }
        let ws = self.workers();
        self.refresh_items();
        self.lopts.items = self.item_cards.len() + self.items.done.len(); // (the board also stays for workers that ended and have no pane any more)
        // a small window hides the master: when the window gets there (resize, start, switch to the dashboard) the board has the keyboard, so the
        // master pane that had it is not the focus of a pane nobody sees; the master one key away (prefix 1) is the user's, and stays until they leave
        let small_dash = self.lopts.arrange == Arrange::Dashboard && area.width < layout::MASTER_HIDDEN_BELOW && !self.home && self.lopts.column
            && !layout::stacks(&self.lopts, area.width, area.height.saturating_sub(1));
        if small_dash && !self.small_dash {
            self.board_focus = true;
        }
        self.small_dash = small_dash;
        // narrow window: the tab the keyboard is on is the one shown
        self.lopts.board_view = self.board_focus;
        // the bar is as many rows as its menu needs at this width (the chips it leaves room for depend on the layout: computed with one row first)
        self.lopts.bar_rows = 1;
        self.layout = layout::compute(area, self.master, &ws, self.focus, &self.lopts);
        let rows = self.bar_flow(&self.bar_entries(), area.height).0;
        if rows > 1 {
            self.lopts.bar_rows = rows;
            self.layout = layout::compute(area, self.master, &ws, self.focus, &self.lopts);
        }
        // the quick look is a pane of the layout, first (the one under the pointer); it goes when what it needs goes (fullscreen, grid, the pane)
        if let Some(pane) = self.popup.as_ref().map(|p| p.pane) {
            match self.popup_geom() {
                Some(g) if self.layout.dashboard && !self.lopts.zoom && ws.contains(&pane) => {
                    self.layout.panes.insert(0, layout::PaneRect { id: pane, header: Rect { height: 0, ..g.frame }, content: g.content });
                }
                _ => self.close_popup(),
            }
        }
        if !self.layout.dashboard && !self.lopts.zoom {
            self.board_focus = false;
        } else if self.layout.dashboard && !self.lopts.zoom && !self.board_focus && self.focus != self.master {
            // the master has the keyboard, and a worker is not on screen in the dashboard: the focus is the master's
            self.focus = self.master;
        }
        self.build_board(&ws);
        let rect = |r: Rect| serde_json::json!({"x": r.x, "y": r.y, "w": r.width, "h": r.height});
        *self.info_json.lock().unwrap() = serde_json::json!({
            "cols": area.width, "rows": area.height, "focus": self.focus, "zoom": self.lopts.zoom, "column": self.lopts.column,
            "tabbed": self.layout.tabbed, "master_hidden": self.layout.master_hidden(), "scroll": self.scroll.iter().map(|(k, v)| (k.to_string(), serde_json::json!(*v))).collect::<serde_json::Map<_, _>>(), "mode": match self.mode { Mode::Normal => "normal", Mode::Copy(..) => "copy", Mode::Transcript(..) => "transcript", Mode::Help => "help", Mode::Quit => "quit", Mode::Demo => "demo", Mode::Restart => "restart", Mode::Update => "update", Mode::RestartWait(_) => "restart_wait", Mode::Item(_) => "item", Mode::Ended(_) => "ended", Mode::Remote(_) => "remote", Mode::Notify => "notify", Mode::Account(_) => "account", Mode::Refusal(_) => "refusal" },
            "panes": self.layout.panes.iter().map(|p| serde_json::json!({"pane": p.id, "header": rect(p.header), "content": rect(p.content), "button": self.button_rect(p.header).map_or(serde_json::Value::Null, rect)})).collect::<Vec<_>>(),
            "master_at": self.lopts.master_at.name(), "divider": self.layout.divider.map_or(serde_json::Value::Null, rect),
            "arrange": arrange_name(self.lopts.arrange), "grid": [self.layout.grid.0, self.layout.grid.1], "more": self.layout.more,
            "names": self.named_hits().into_iter().map(|(r, id)| serde_json::json!({"pane": id, "rect": rect(r)})).collect::<Vec<_>>(),
            "cards": self.layout.cards.iter().map(|c| serde_json::json!({"pane": c.id, "rect": rect(c.rect)})).collect::<Vec<_>>(),
            "board": self.layout.board.map(rect),
            "board_focus": self.board_keys(),
            "popup": match (&self.popup, self.popup_geom()) {
                (Some(p), Some(g)) => serde_json::json!({"pane": p.pane, "rect": rect(g.frame), "inner": rect(g.content), "full": rect(g.full), "close": rect(g.close)}),
                _ => serde_json::Value::Null,
            },
            "ended_box": match &self.mode {
                Mode::Ended(name) if self.popup_box.get().width > 0 => {
                    let v = self.ended_view(name);
                    let (full, close) = infobox::buttons(self.popup_box.get(), v.button_row, v.has_full);
                    serde_json::json!({"name": name, "rect": rect(self.popup_box.get()), "full": full.map(rect), "close": rect(close)})
                }
                _ => serde_json::Value::Null,
            },
            "cursor": match &self.cursor {
                Some(Cursor::Worker(id)) => serde_json::json!({"kind": "worker", "id": id}),
                Some(Cursor::Item(id)) => serde_json::json!({"kind": "item", "id": id}),
                Some(Cursor::Ended(name)) => serde_json::json!({"kind": "ended", "name": name}),
                None => serde_json::Value::Null,
            },
            "lanes": self.arranged.as_ref().map_or(vec![], |a| a.lanes.iter().map(|v| {
                let li = board::Lane::ALL.iter().position(|l| *l == v.lane).unwrap_or(0);
                serde_json::json!({
                    "name": v.lane.name(), "count": v.total, "scroll": v.above, "above": v.above, "below": v.below, "rect": rect(v.rect),
                    "cards": v.cards.iter().filter_map(|p| {
                        let c = self.model.lanes[li].get(p.row)?;
                        Some(match &c.key {
                            Cursor::Worker(id) => serde_json::json!({"kind": "worker", "id": id, "name": c.name, "rect": rect(p.rect)}),
                            Cursor::Item(id) => serde_json::json!({"kind": "item", "id": id, "rect": rect(p.rect)}),
                            Cursor::Ended(name) => serde_json::json!({"kind": "ended", "name": name, "rect": rect(p.rect)}),
                        })
                    }).collect::<Vec<_>>(),
                })
            }).collect::<Vec<_>>()),
            "done_hidden": self.model.done_hidden,
            "items_unreadable": self.items.unreadable,
            "rules": self.layout.rules.iter().map(|r| rect(*r)).collect::<Vec<_>>(),
            "hrules": self.layout.hrules.iter().map(|r| rect(*r)).collect::<Vec<_>>(),
            "chip": self.chip_rect().map(rect),
            "update_chip": self.update_chip().map(|(r, label)| serde_json::json!({"rect": rect(r), "label": label})),
            "bar": self.bar_hits().into_iter().map(|(r, act)| serde_json::json!({"act": bar_act_name(act), "rect": rect(r)})).collect::<Vec<_>>(),
        });
        let now = Instant::now();
        for pr in self.layout.panes.clone() {
            let Ok(p) = self.m.pane(pr.id) else { continue };
            let want = (pr.content.height.max(1), pr.content.width.max(1));
            if p.st.lock().unwrap().screen.size() == want {
                self.pending.remove(&pr.id);
                self.sized.insert(pr.id);
                continue;
            }
            match self.pending.get(&pr.id) {
                Some((w, since)) if *w == want && now.duration_since(*since) >= Duration::from_millis(50) => {
                    p.resize(want.0, want.1);
                    self.pending.remove(&pr.id);
                }
                Some((w, _)) if *w == want => {}
                _ if !self.sized.contains(&pr.id) => {
                    p.resize(want.0, want.1);
                    self.sized.insert(pr.id);
                }
                _ => {
                    self.pending.insert(pr.id, (want, now));
                }
            }
        }
    }

    /// The open items of the master's focus, sorted and dated for the lane. Read again when they changed or the minute did (a due date passes).
    fn refresh_items(&mut self) {
        let (gen, now) = (self.m.items_generation(), board::Now::local());
        if self.items_seen == (gen, now.clone()) {
            return;
        }
        let bi = self.m.board_items();
        let sorted = board::sort_items(&bi.items, &now);
        self.item_cards = sorted
            .iter()
            .map(|i| {
                let (due, over) = board::due_text(&i.due, &now);
                dashboard::ItemCard::new(&i.id, &i.kind, &i.text, &due, over)
            })
            .collect();
        self.items = ma_proto::BoardItems { items: sorted, ..bi };
        self.items_seen = (gen, now);
    }

    /// The cards and their placement for this frame; the cursor is kept on a card that exists. One model feeds the drawing, the keys and the mouse.
    fn build_board(&mut self, ws: &[u32]) {
        let workers: Vec<board::Worker> = ws
            .iter()
            .filter_map(|id| {
                let i = self.info.get(id)?;
                let cwd = i.work.cwd.clone();
                let read = self.projects.get(&cwd).filter(|p| p.0.elapsed() < Duration::from_secs(2)).map(|p| p.1.clone());
                let at = read.unwrap_or_else(|| {
                    let at = project::of(&cwd);
                    self.projects.insert(cwd, (Instant::now(), at.clone()));
                    at
                });
                let mut w = i.worker(*id, at);
                // (the state was read at info_at, a record's age below is taken now: without this two sessions that ended close together swap places)
                w.ended_ms = w.ended_ms.map(|ms| ms + self.info_at.elapsed().as_millis() as u64);
                Some(w)
            })
            .collect();
        self.last_lines.retain(|id, _| ws.contains(id));
        let now = unix_ms();
        let ended: Vec<dashboard::EndedCard> =
            self.items.done.iter().map(|d| dashboard::EndedCard { name: d.name.clone(), age_ms: now.saturating_sub(d.ended_ms), summary: d.summary.clone() }).collect();
        let build = |app: &App| {
            let lines: Vec<String> = workers.iter().map(|w| app.last_lines.get(&w.id).cloned().unwrap_or_default()).collect();
            dashboard::Model::build(&workers, &lines, &app.item_cards, &ended, app.items.legacy as usize, app.items.unreadable)
        };
        self.model = build(self);
        // a cursor on a worker that is gone, or on an item that is: the first card (a worker that is only not on the board, an old Done one, stays selectable)
        let gone = match &self.cursor {
            Some(Cursor::Worker(id)) => !ws.contains(id),
            Some(c @ (Cursor::Item(_) | Cursor::Ended(_))) => self.model.locate(c).is_none(),
            None => false,
        };
        if gone {
            self.cursor = None;
        }
        if self.follow_ask && self.board_focus && self.popup.is_none() {
            let asking = self.model.cards(board::Lane::NeedsYou).iter().find(|c| matches!(c.key, Cursor::Worker(_))).map(|c| c.key.clone());
            if let Some(c) = asking {
                self.follow_ask = false;
                self.set_cursor(c);
            }
        }
        if self.cursor.is_none() && self.board_focus && self.layout.dashboard {
            self.cursor = self.start_card();
            self.reveal = true;
        }
        self.onboard.clear();
        let Some(rect) = self.layout.board else {
            self.arranged = None;
            return;
        };
        // a narrow board shows the cursor's column, the workers when there is none
        self.dscroll.shown = self.cursor.as_ref().and_then(|c| self.model.column(c)).unwrap_or(dashboard::WORKERS);
        let mut a = dashboard::arrange(rect, &self.model, &self.dscroll);
        if self.reveal {
            if let Some(c) = self.cursor.clone() {
                dashboard::reveal(rect, &self.model, &mut self.dscroll, &c);
                a = dashboard::arrange(rect, &self.model, &self.dscroll);
            }
            self.reveal = false;
        }
        // what is scrolled out of range is clamped for good (a column that lost cards)
        self.dscroll = a.scroll;
        // the last output line of the worker cards on screen, at most every 150 ms (60 workers must not clone 60 screens per frame)
        let stale = self.lines_at.elapsed() >= Duration::from_millis(150);
        let mut changed = false;
        for v in a.lanes.iter().filter(|v| matches!(v.lane, board::Lane::Working | board::Lane::Idle)) {
            let li = board::Lane::ALL.iter().position(|l| *l == v.lane).unwrap_or(0);
            for p in &v.cards {
                let Some(Cursor::Worker(id)) = self.model.lanes[li].get(p.row).map(|c| c.key.clone()) else { continue };
                if stale || !self.last_lines.contains_key(&id) {
                    let line = match self.m.pane(id) {
                        Ok(pane) => {
                            let st = pane.st.lock().unwrap();
                            cards::last_line(&st.screen.rows(), &st.title)
                        }
                        Err(_) => String::new(),
                    };
                    changed |= self.last_lines.insert(id, line.clone()) != Some(line);
                }
            }
        }
        if stale {
            self.lines_at = Instant::now();
        }
        if changed {
            self.model = build(self);
        }
        let fresh = ws.is_empty() && self.model.count(dashboard::WORKERS) == 0 && self.model.count(dashboard::DONE) == 0;
        if let Some(column) = a.columns.iter().find(|c| fresh && c.column == dashboard::WORKERS && c.rect.width > 0) {
            self.onboard = onboard::rows(column.body, &prefix_name(self.prefix), self.board_keys());
        }
        self.arranged = Some(a);
    }

    // ---- drawing ---------------------------------------------------------------------------------------------

    fn render(&self, f: &mut Frame) {
        let area = f.area();
        let buf = f.buffer_mut();
        render::fill(buf, area, Style::default());
        if let (true, Some(row)) = (self.layout.tabbed, self.layout.tabs_row) {
            self.tab_bar(buf, row);
        }
        if let Some(row) = self.layout.hint_row {
            self.hint_bar(buf, row);
        }
        for pr in &self.layout.panes {
            if self.popup.as_ref().is_some_and(|p| p.pane == pr.id) {
                continue; // drawn over the board, below
            }
            let focused = pr.id == self.focus && !self.board_keys();
            if !self.layout.tabbed {
                self.header(buf, pr.header, pr.id, focused);
            }
            self.pane_content(buf, pr.id, pr.content);
        }
        // the master divider and the rules between grid panes: one dim line, joined where they meet
        for (x, y, g) in layout::rule_glyphs(&self.layout) {
            render::put(buf, x, y, x + 1, g.encode_utf8(&mut [0; 4]), Style::default().add_modifier(Modifier::DIM));
        }
        for c in &self.layout.cards {
            self.card(buf, c.rect, c.id);
        }
        if let (Some(r), Some(a)) = (self.layout.board, &self.arranged) {
            let theme = Theme::new(self.caps.depth, self.caps.color, self.caps.unicode, &self.m.cfg.colors.read().unwrap());
            dashboard::render(buf, a, &self.model, self.cursor.as_ref(), self.board_keys(), &theme);
            self.paint_dots(buf, a, &theme);
            onboard::draw(buf, &self.onboard, &theme);
            theme.flatten(buf, r);
            if !self.caps.color {
                // NO_COLOR / a mono terminal: the board's lane and glyph colours go, the glyphs, names and counts stay
                for y in r.y..r.y + r.height {
                    for x in r.x..r.x + r.width {
                        buf[(x, y)].set_fg(ratatui::style::Color::Reset).set_bg(ratatui::style::Color::Reset);
                    }
                }
            }
        }
        if self.layout.more > 0 {
            let m = self.layout.more_row;
            render::put(buf, m.x, m.y, m.x + m.width, &self.more_text(), Style::default().add_modifier(Modifier::DIM));
        }
        self.draw_named(buf);
        if let (Some(pu), Some(g)) = (&self.popup, self.popup_geom()) {
            self.draw_popup(buf, pu, &g);
        }
        let body = Rect { height: self.layout.status.y.saturating_sub(area.y), ..area };
        let popup = match &self.mode {
            Mode::Transcript(o) => {
                render::overlay_view(buf, body, o);
                Some(body)
            }
            Mode::Help => {
                Some(render::popup(buf, body, "master-agent keys", HELP))
            }
            Mode::Update => {
                let l = self.update_lines();
                Some(render::popup(buf, body, "update", &l.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Mode::Remote(v) => Some(self.draw_remote(buf, body, v)),
            Mode::Notify => {
                let l = notify_lines(self.notifier.as_ref().map(|n| n.why_off()), *self.m.terminal.lock().unwrap());
                Some(render::popup(buf, body, "notifications", &l.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Mode::Account(v) => {
                let l = v.lines(&self.busy_on_the_master_account());
                Some(render::popup(buf, body, "account", &l.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Mode::Demo => Some(render::popup(buf, body, onboard::CONFIRM_TITLE, &onboard::CONFIRM)),
            Mode::Refusal(msg) => {
                let width = (body.width as usize).saturating_sub(6).clamp(20, 88);
                let mut l = infobox::wrap(msg, width);
                l.push(String::new());
                l.push("press any key to close".to_string());
                Some(render::popup(buf, body, "cannot open master here", &l.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Mode::Quit => {
                let n = self.workers().len();
                let mut l = vec![format!("Ends the master and {n} worker(s) now.")];
                l.extend(self.busy_line());
                l.extend(["Worker sessions stay on disk: worker_start resume continues them.".into(), String::new(), "y  quit      any other key  stay".into()]);
                Some(render::popup(buf, body, "quit?", &l.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Mode::Restart if self.m.remote().is_some() => {
                // attach mode: R restarts the window, the daemon owns the panes and keeps them
                let n = self.workers().len();
                let mut l = vec![
                    "The new binary runs here; panes keep running: the daemon, turns, unsent text, tool processes.".to_string(),
                    String::new(),
                    format!("e  restart everything (daemon too): ends every pane; the master + {n} worker(s) resume."),
                ];
                let busy = self.busy_names();
                if !busy.is_empty() {
                    l.push(format!("   Busy: {} (their turn is cut, then continued once with a fixed message).", busy.join(", ")));
                }
                let drafts = self.draft_names();
                if !drafts.is_empty() {
                    l.push(format!("   Unsent text in: {}. It is NOT kept: send or clear it first.", drafts.join(", ")));
                }
                l.push(String::new());
                l.push("y  restart the window   e  restart everything   any other key  stay".into());
                if !busy.is_empty() {
                    l.push("w  wait for the busy ones, then restart everything".into());
                }
                Some(render::popup(buf, body, "restart?", &l.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Mode::Restart => {
                // standalone: y hands the panes to a daemon and runs the new binary here (they keep running); e ends them and resumes every session
                let n = self.workers().len();
                let mut l = vec![
                    "The new binary runs here; the panes go on in a daemon: turns, text, tool processes.".to_string(),
                    "Closing this terminal then leaves them running (how to attach: said after).".to_string(),
                    "If they cannot be handed over: as with e, and you are told why.".to_string(),
                    String::new(),
                    format!("e  restart everything: ends every pane; the master + {n} worker(s) resume."),
                ];
                let busy = self.busy_names();
                if !busy.is_empty() {
                    l.push(format!("   Busy: {} (their turn is cut, then continued once with a fixed message).", busy.join(", ")));
                }
                let drafts = self.draft_names();
                if !drafts.is_empty() {
                    l.push(format!("   Unsent text in: {}. It is NOT kept: send or clear it first.", drafts.join(", ")));
                }
                l.push(String::new());
                l.push("y  window only, panes keep running   e  restart everything   any other key  stay".into());
                if !busy.is_empty() {
                    l.push("w  wait for the busy ones, then restart everything".into());
                }
                Some(render::popup(buf, body, "restart?", &l.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Mode::RestartWait(_) => {
                let l = vec![format!("Waiting for {} to finish; nothing new is sent meanwhile.", self.busy_names().join(", ")), "The restart happens by itself at the first idle moment.".to_string(), String::new(), "Esc  cancel".into()];
                Some(render::popup(buf, body, "restart waits", &l.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Mode::Item(id) => {
                let (title, mut l) = self.item_lines(id);
                self.box_max.set(infobox::scrolled(&mut l, 2, (body.height as usize).saturating_sub(2), self.box_scroll));
                Some(render::popup(buf, body, &title, &l.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Mode::Ended(name) => {
                let v = self.ended_view(name);
                self.box_max.set(v.max_scroll);
                Some(render::popup(buf, body, &v.title, &v.lines.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Mode::Normal | Mode::Copy(..) => None,
        };
        if let Some(b) = popup {
            self.popup_box.set(b);
        }
        self.status(buf);
        crate::hyperlink::finish(buf);
        // the real cursor of the focused pane (the terminal's IME preedit appears there)
        if matches!(self.mode, Mode::Normal) && self.typing_pane() == Some(self.focus) && self.scroll.get(&self.focus).copied().unwrap_or(0) == 0 {
            if let (Some(pr), Ok(p)) = (self.layout.panes.iter().find(|p| p.id == self.focus), self.m.pane(self.focus)) {
                let st = p.st.lock().unwrap();
                if !st.screen.cursor_hidden() && st.proc == ma_proto::Proc::Alive {
                    let (r, c) = st.screen.cursor();
                    if r < pr.content.height && c < pr.content.width {
                        f.set_cursor_position((pr.content.x + c, pr.content.y + r));
                    }
                }
            }
        }
        if let Mode::Copy(c, id) = &self.mode {
            if let Some(pr) = self.layout.panes.iter().find(|p| p.id == *id) {
                let row = c.cur.0.saturating_sub(c.top) as u16;
                let col: usize = c.lines[c.cur.0].chars().take(c.cur.1).map(|ch| unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)).sum();
                if row < pr.content.height && (col as u16) < pr.content.width {
                    f.set_cursor_position((pr.content.x + col as u16, pr.content.y + row));
                }
            }
        }
    }

    /// A pane's cells (or its copy mode) into `content`.
    fn pane_content(&self, buf: &mut ratatui::buffer::Buffer, id: u32, content: Rect) {
        match &self.mode {
            Mode::Copy(c, cid) if *cid == id => render::copy_view(buf, content, c),
            _ => {
                if let Ok(p) = self.m.pane(id) {
                    let mut st = p.st.lock().unwrap();
                    let off = self.scroll.get(&id).copied().unwrap_or(0);
                    let sel = match &self.drag {
                        Some(Drag::Select { pane, from, to }) if *pane == id => Some((*from, *to)),
                        _ => None,
                    };
                    render::pane_cells(buf, content, &mut *st.screen, off, &self.caps, sel);
                }
            }
        }
    }

    /// The quick look over the board: the pop-up frame (name, state and age in its top edge, with the two buttons), the live pane inside it, and the
    /// keys that are the window's own in its bottom edge.
    fn draw_popup(&self, buf: &mut ratatui::buffer::Buffer, pu: &Popup, g: &PopupGeom) {
        let i = self.info.get(&pu.pane).cloned().unwrap_or_default();
        let who = if i.tag.is_empty() { i.name.clone() } else { format!("{}  {}", i.name, i.tag) };
        let title = format!("{who}  {}", if i.dead { format!("ended (status {})", i.exit_status.unwrap_or(-1)) } else { format!("{} {}", i.ui, ago(i.since_ms)) });
        render::popup_frame(buf, g.frame, &title);
        let st = render::popup_style();
        let right = g.frame.right();
        if g.full.width > 0 {
            render::put(buf, g.full.x - 1, g.frame.y, right - 1, " ", st);
            render::put(buf, g.close.x - 1, g.frame.y, g.close.x, " ", st);
            render::put(buf, g.full.x, g.frame.y, g.full.right(), button_label(false), st.add_modifier(Modifier::BOLD));
            render::put(buf, g.close.x, g.frame.y, g.close.right() + 1, CLOSE_LABEL, st.add_modifier(Modifier::BOLD));
            render::put(buf, g.close.right(), g.frame.y, right - 1, " ", st);
        }
        let p = prefix_name(self.prefix);
        render::put(buf, g.frame.x + 2, g.frame.bottom() - 1, right - 1, &format!(" {p} x close · {p} z full screen "), st);
        render::clear(buf, g.content);
        self.pane_content(buf, pu.pane, g.content);
    }

    /// The glyph of every worker card is the state dot of the status bar and the headers (same spinner and blink), over the
    /// card's own background and in the board's colours.
    fn paint_dots(&self, buf: &mut ratatui::buffer::Buffer, a: &dashboard::Arranged, theme: &Theme) {
        for v in &a.lanes {
            let li = board::Lane::ALL.iter().position(|l| *l == v.lane).unwrap_or(0);
            for p in &v.cards {
                let Some((x, y)) = p.dot else { continue };
                let Some(Cursor::Worker(id)) = self.model.lanes[li].get(p.row).map(|c| c.key.clone()) else { continue };
                let Some(i) = self.info.get(&id) else { continue };
                let d = self.dot(i);
                let color = match d.color {
                    Some(c) if !theme.tinted() => Some(c),
                    Some(_) => theme.fg(match d.glyph {
                        '!' | '✗' => Ink::Red,
                        '○' | '✓' => Ink::Green,
                        '◌' => Ink::Grey,
                        _ => Ink::Amber,
                    }),
                    None => theme.fg(Ink::Dim),
                };
                let cell = &mut buf[(x, y)];
                cell.set_char(d.glyph);
                cell.fg = color.unwrap_or(ratatui::style::Color::Reset);
                cell.modifier = d.mods;
            }
        }
    }

    /// The tab bar of a narrow window (one pane, or one of the master and the board, at a time).
    fn tab_bar(&self, buf: &mut ratatui::buffer::Buffer, r: Rect) {
        if r.height == 0 {
            return;
        }
        let base = Style::default().add_modifier(Modifier::REVERSED);
        render::fill(buf, r, base);
        let room = self.tabs_asking(r.width).0;
        let (spans, left, right) = self.tab_spans(room);
        let active = self.active_tab();
        for (t, x0, x1) in spans {
            let st = if t == active { Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD) } else { Style::default().add_modifier(Modifier::DIM) };
            match t {
                TabId::Pane(id) => {
                    let i = self.info.get(&id).cloned().unwrap_or_default();
                    let mut x = render::put(buf, r.x + x0, r.y, r.x + x1, " ", st);
                    x = dots::put(buf, x, r.y, r.x + x1, st, &self.dot(&i));
                    render::put(buf, x, r.y, r.x + x1, &format!(" {} ", i.name), st);
                }
                TabId::Board => {
                    render::put(buf, r.x + x0, r.y, r.x + x1, " ▦ board ", st);
                }
            }
        }
        if left {
            render::put(buf, r.x, r.y, r.x + 1, "‹", base);
        }
        if right {
            render::put(buf, r.x + room - 1, r.y, r.x + room, "›", base);
        }
    }

    /// The row above a small window's board: the master is hidden, and how to bring it up (its state is on the status bar).
    fn hint_bar(&self, buf: &mut ratatui::buffer::Buffer, r: Rect) {
        let base = Style::default().add_modifier(Modifier::REVERSED);
        render::fill(buf, r, base);
        render::put(buf, r.x, r.y, r.x + r.width, " ▦ board  master hidden: prefix 1", base.add_modifier(Modifier::DIM));
    }

    /// The lines of the box of an item that has no worker to open (read-only: the board never writes the notes).
    fn item_lines(&self, id: &str) -> (String, Vec<String>) {
        let Some(it) = self.items.items.iter().find(|i| i.id == id) else { return (format!("item {id}"), vec!["This item is no longer open.".into(), String::new(), "Esc  close".into()]) };
        let (_, over) = board::due_text(&it.due, &self.items_seen.1);
        let kind = match it.kind.as_str() {
            "ask" => "ask: waits on you",
            "wait" => "wait: waits on something else",
            _ => "later: parked",
        };
        let mut l = vec![format!("{}  {}   s sends · Esc closes", infobox::SEND, infobox::CLOSE), String::new(), kind.to_string()];
        l.push(if it.due.is_empty() { "due: none".to_string() } else { format!("due: {}{}", it.due, if over { " (over)" } else { "" }) });
        l.push(format!("since: {}", it.since.replace('T', " ")));
        l.push(match (it.worker.as_str(), it.session.as_str()) {
            ("", "") => "worker: none".to_string(),
            ("", s) => format!("worker: {s} (not in this window)"),
            (w, _) => format!("worker: {w} (not in this window)"),
        });
        l.push(String::new());
        // the text, wrapped to a box that fits a small window
        let width = (self.layout.status.width as usize).saturating_sub(10).clamp(20, 64);
        l.extend(infobox::wrap(&it.text.split_whitespace().collect::<Vec<_>>().join(" "), width));
        (id.to_string(), l)
    }

    /// "Busy: ana, bob (their turn is cut)." when a pane is in the middle of a turn
    fn busy_line(&self) -> Option<String> {
        let busy = self.busy_names();
        (!busy.is_empty()).then(|| format!("Busy: {} (their turn is cut).", busy.join(", ")))
    }

    /// What a pane's header says after its dot.
    fn header_text(&self, id: u32) -> String {
        let i = self.info.get(&id).cloned().unwrap_or_default();
        let who = if i.tag.is_empty() { i.name.clone() } else { format!("{}  {}", i.name, i.tag) };
        let mut t = format!(" {who}  {}", if i.dead { format!("ended (status {})", i.exit_status.unwrap_or(-1)) } else { format!("{} {}", i.ui, ago(i.since_ms)) });
        if let Some(off) = self.scroll.get(&id).filter(|o| **o > 0) {
            t.push_str(&format!("  [scroll +{off}]"));
        }
        if let Mode::Copy(_, cid) = &self.mode {
            if *cid == id {
                t.push_str("  [copy mode]");
            }
        }
        t
    }

    /// A pane's header row: its dot, name, state and age, and the fullscreen button.
    fn header(&self, buf: &mut ratatui::buffer::Buffer, r: Rect, id: u32, focused: bool) {
        if r.height == 0 {
            return;
        }
        let base = if focused { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default().add_modifier(Modifier::DIM) };
        render::fill(buf, r, base);
        let i = self.info.get(&id).cloned().unwrap_or_default();
        let t = self.header_text(id);
        let btn = self.button_rect(r);
        let end = btn.map_or(r.x + r.width, |b| b.x.saturating_sub(1));
        let x = render::put(buf, r.x, r.y, end, " ", base);
        let x = dots::put(buf, x, r.y, end, base, &self.dot(&i));
        render::put(buf, x, r.y, end, &t, base);
        if let Some(b) = btn {
            render::put(buf, b.x, b.y, b.x + b.width, button_label(self.lopts.zoom), base.add_modifier(Modifier::BOLD));
        }
    }

    /// The entries of the status bar, in the order drawn: the menu of the prefix key (every key of the help that is a command), the master's
    /// entry first with its dot and state. No worker is listed.
    fn bar_entries(&self) -> Vec<Entry> {
        let item = |text: &str, act: BarAct| Entry { text: text.to_string(), act: Some(act), tab: None };
        let key = |text: &str, c: char| item(text, BarAct::Key(KeyCode::Char(c)));
        let prefix = if self.prefix_pending { "PREFIX" } else { "prefix" };
        let mut v = vec![
            Entry { text: format!("{prefix}: {}", prefix_name(self.prefix)), act: None, tab: None },
            Entry { text: "1".into(), act: Some(BarAct::Focus(self.master)), tab: Some(self.info.get(&self.master).cloned().unwrap_or_default()) },
            item("Tab next", BarAct::Key(KeyCode::Tab)),
            key(if self.lopts.zoom { "z back" } else { "z full" }, 'z'),
            key("s side", 's'),
            key("c col", 'c'),
            key("[ copy", '['),
            key("t log", 't'),
            key("p paste", 'p'),
            key("] key", ']'),
            key("r revive", 'r'),
            key("u update", 'u'),
            key("m phone", 'm'),
            key("b bell", 'b'),
            key("a account", 'a'),
        ];
        // (the grid / dash chip is the "l" of the menu where there is one)
        if self.chip_rect().is_none() {
            v.insert(4, key("l layout", 'l'));
        }
        if self.m.remote().is_some() {
            v.push(key("d detach", 'd'));
        }
        v.extend([key("R restart", 'R'), key("q quit", 'q'), key("? help", '?')]);
        v
    }

    fn entry_tab<'a>(&self, id: u32, i: &'a Info) -> dots::Tab<'a> {
        dots::Tab { name: &i.name, extra: tab_extra(i), state: dot_state(i), focused: id == self.focus }
    }

    fn entry_width(&self, e: &Entry) -> u16 {
        let text = e.text.chars().count() as u16;
        e.tab.as_ref().map_or(text, |i| dots::tab_spans(0, u16::MAX, &[self.entry_tab(self.master, i)]).first().map_or(text, |s| text + s.1))
    }

    /// Where the entries go in a status bar of the window's width and at most a third of its height (`rows` of `menu::flow`).
    fn bar_flow(&self, entries: &[Entry], window_rows: u16) -> (u16, Vec<Option<(u16, u16)>>) {
        let chips = self.layout_chip_w() + self.update_chip().map_or(0, |(c, _)| c.width);
        let widths: Vec<u16> = entries.iter().map(|e| self.entry_width(e)).collect();
        // the prefix, the master and the help stay whatever the window
        menu::flow(&widths, self.layout.status.width, chips, window_rows / 3, &[0, 1, entries.len() - 1])
    }

    /// The last row of the status bar: the chips' row.
    fn chip_row(&self) -> Rect {
        let s = self.layout.status;
        Rect { y: (s.y + s.height).saturating_sub(1), height: s.height.min(1), ..s }
    }

    /// The banner to draw over the start of the bar: none while a key is awaited after the prefix (the "PREFIX" it would cover says so).
    fn shown_banner(&self) -> Option<&str> {
        self.banner.as_ref().filter(|_| !self.prefix_pending).map(|(b, _)| b.as_str())
    }

    /// The entries on screen, with their cells. A banner takes the start of the first row: what it covers is not there.
    fn bar_cells(&self) -> Vec<(Rect, Entry)> {
        let r = self.layout.status;
        if r.width == 0 || r.height == 0 || matches!(self.mode, Mode::Copy(..)) {
            return vec![];
        }
        let entries = self.bar_entries();
        let (_, at) = self.bar_flow(&entries, r.y + r.height);
        let banner = self.shown_banner().map_or(0, |b| unicode_width::UnicodeWidthStr::width(b) as u16 + 1 + menu::GAP);
        entries
            .into_iter()
            .zip(at)
            .filter_map(|(e, p)| {
                let (x, row) = p?;
                (row < r.height && !(row == 0 && x < banner)).then(|| (Rect { x: r.x + x, y: r.y + row, width: self.entry_width(&e), height: 1 }, e))
            })
            .collect()
    }

    /// Everything in the status bar that a click does something with, as drawn: the chips and the entries of the menu.
    fn bar_hits(&self) -> Vec<(Rect, BarAct)> {
        let r = self.layout.status;
        if r.width == 0 || r.height == 0 {
            return vec![];
        }
        let mut hits = vec![];
        hits.extend(self.update_chip().map(|(c, _)| (c, BarAct::Update)));
        hits.extend(self.chip_rect().map(|c| (c, BarAct::Layout)));
        hits.extend(self.chip_rect().map(|c| (Rect { x: c.x - 2, width: 2, ..c }, BarAct::Layout)));
        hits.extend(self.bar_cells().into_iter().filter_map(|(r, e)| e.act.map(|a| (r, a))));
        hits
    }

    /// The sessions named outside the status bar because nothing else on screen shows them, and where: (x, y, end of the row, the row's style,
    /// who). The workers of the grid with neither a pane nor a card, on the "+N more" row; and, with no worker side on screen (fullscreen, column
    /// hidden, the master's tab of a narrow dashboard), the workers that wait for the user, after the title of the shown pane; on the tab bar of
    /// a narrow grid, the ones that wait and whose tab is scrolled away.
    fn named(&self) -> Option<(u16, u16, u16, Style, Vec<(u32, Info)>)> {
        let l = &self.layout;
        let off_screen = || {
            self.workers()
                .into_iter()
                .filter(|w| !l.panes.iter().any(|p| p.id == *w) && !l.cards.iter().any(|c| c.id == *w))
                .map(|w| (w, self.info.get(&w).cloned().unwrap_or_default()))
        };
        if l.more > 0 {
            let m = l.more_row;
            let x = m.x + (self.more_text().chars().count() as u16).min(m.width);
            return Some((x, m.y, m.x + m.width, Style::default(), off_screen().collect()));
        }
        let row_style = |focused: bool| if focused { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default().add_modifier(Modifier::DIM) };
        if let Some(r) = l.tabs_row.filter(|_| l.tabbed && !l.dashboard) {
            let (room, who) = self.tabs_asking(r.width);
            return (!who.is_empty()).then(|| (r.x + room, r.y, r.x + r.width, row_style(true), who));
        }
        // the board shows every worker
        if l.board.is_some() {
            return None;
        }
        let asking: Vec<(u32, Info)> = off_screen().filter(|(_, i)| asks(i)).collect();
        if asking.is_empty() {
            return None;
        }
        if let Some(r) = l.tabs_row.filter(|_| l.tabbed) {
            let x = r.x + self.tab_spans(r.width).0.last().map_or(0, |t| t.2) + 2;
            return Some((x, r.y, r.x + r.width, row_style(true), asking));
        }
        let pane = l.panes.first()?;
        let h = pane.header;
        let x = h.x + 2 + self.header_text(pane.id).chars().count() as u16 + 2;
        let end = self.button_rect(h).map_or(h.x + h.width, |b| b.x.saturating_sub(1));
        Some((x, h.y, end, row_style(pane.id == self.focus && !self.board_keys()), asking))
    }

    fn more_text(&self) -> String {
        format!(" +{} more: Tab ", self.layout.more)
    }

    /// The cells of the names drawn by `draw_named`.
    fn named_hits(&self) -> Vec<(Rect, u32)> {
        let Some((x, y, end, _, who)) = self.named() else { return vec![] };
        let tabs: Vec<_> = who.iter().map(|(id, i)| self.entry_tab(*id, i)).collect();
        dots::tab_spans(x, end, &tabs).into_iter().zip(&who).filter(|((a, b), _)| b > a).map(|((x0, x1), (id, _))| (Rect { x: x0, y, width: x1 - x0, height: 1 }, *id)).collect()
    }

    fn draw_named(&self, buf: &mut ratatui::buffer::Buffer) {
        let Some((x, y, end, style, who)) = self.named() else { return };
        let tabs: Vec<_> = who.iter().map(|(id, i)| self.entry_tab(*id, i)).collect();
        dots::tabs(buf, x, y, end, style, &tabs, self.anim());
    }

    /// The cells the grid / dash chip takes at the right of the bar, with the "l " that names its key.
    fn layout_chip_w(&self) -> u16 {
        self.chip_rect().map_or(0, |c| c.width + 2)
    }

    /// A click on a bar item: what its key does after the prefix.
    fn bar_click(&mut self, act: BarAct) {
        match act {
            BarAct::Focus(id) => self.goto(id),
            BarAct::Key(code) => {
                self.prefix_pending = false;
                self.prefix_cmd(KeyEvent::new(code, KeyModifiers::NONE));
            }
            BarAct::Update => self.mode = Mode::Update,
            BarAct::Layout => self.toggle_arrange(),
        }
    }

    fn status(&self, buf: &mut ratatui::buffer::Buffer) {
        let r = self.layout.status;
        if r.width == 0 {
            return;
        }
        let bar = Style::default().add_modifier(Modifier::REVERSED);
        let bold = bar.add_modifier(Modifier::BOLD);
        render::fill(buf, r, bar);
        if let Mode::Copy(c, _) = &self.mode {
            let t = match &c.typing {
                Some((fwd, t)) => format!(" {}{} ", if *fwd { "/" } else { "?" }, t),
                None => " COPY  j/k move · v/V select · y copy · / search · q quit ".to_string(),
            };
            render::put(buf, r.x, r.y, r.x + r.width, &t, bar);
        }
        for (c, e) in self.bar_cells() {
            match &e.tab {
                Some(i) => {
                    let x = render::put(buf, c.x, c.y, c.right(), &e.text, bold);
                    dots::tabs(buf, x, c.y, c.right(), bar, &[self.entry_tab(self.master, i)], self.anim());
                }
                None => {
                    // the key in bold, its name plain; the "PREFIX" that waits for a key stands out from the bar
                    let style = match e.act {
                        Some(_) => bar,
                        None if self.prefix_pending => Style::default().add_modifier(Modifier::BOLD),
                        None => bar,
                    };
                    render::put(buf, c.x, c.y, c.right(), &e.text, style);
                    if let Some((key, _)) = e.act.and_then(|_| e.text.split_once(' ')) {
                        render::put(buf, c.x, c.y, c.right(), key, bold);
                    }
                }
            }
        }
        if let Some(b) = self.shown_banner() {
            let chips = if r.height == 1 { self.layout_chip_w() + self.update_chip().map_or(0, |(c, _)| c.width) } else { 0 };
            render::put(buf, r.x, r.y, (r.x + r.width).saturating_sub(chips), &format!(" {b}"), bold);
        }
        if let Some((c, label)) = self.update_chip() {
            render::put(buf, c.x, c.y, c.x + c.width, &label, bold);
        }
        if let Some(c) = self.chip_rect() {
            render::put(buf, c.x - 2, c.y, c.x, "l ", bold);
            render::put(buf, c.x, c.y, c.x + c.width, &format!("[ {} ]", chip_word(self.lopts.arrange)), bold);
        }
    }

    /// A worker without a live pane (the grid's overflow strip): icon, name, state; second row = what it says or asks.
    fn card(&self, buf: &mut ratatui::buffer::Buffer, r: Rect, id: u32) {
        if r.height == 0 || r.width < 4 {
            return;
        }
        let i = self.info.get(&id).cloned().unwrap_or_default();
        let base = Style::default();
        let (end, dim) = (r.x + r.width, base.add_modifier(Modifier::DIM));
        let name = if id == self.focus { base.add_modifier(Modifier::BOLD) } else { base };
        let state = if i.dead { "ended".to_string() } else { format!("{} {}", i.ui, ago(i.since_ms)) };
        let state = if i.tag.is_empty() { state } else { format!("{}  {state}", i.tag) };
        let mut x = render::put(buf, r.x, r.y, end, " ", base);
        x = dots::put(buf, x, r.y, end, base, &self.dot(&i));
        x = render::put(buf, x, r.y, end, &format!(" {}", i.name), name);
        render::put(buf, x, r.y, end, &format!("  {state}"), dim);
        if r.height >= 2 {
            let detail = match i.ui.as_str() {
                _ if i.dead => format!("ended (status {})", i.exit_status.unwrap_or(-1)),
                "trust" => "asks you: trust folder".to_string(),
                "permission" => "asks you: permission".to_string(),
                "dialog" | "held" => "asks you: dialog".to_string(),
                _ => match self.m.pane(id) {
                    Ok(p) => {
                        let st = p.st.lock().unwrap();
                        cards::last_line(&st.screen.rows(), &st.title)
                    }
                    Err(_) => String::new(),
                },
            };
            render::put(buf, r.x + 3, r.y + 1, end, &detail, dim);
        }
    }

    /// The grid / dash chip at the right end of the status bar: shown while the split view is, and while the dashboard is the arrangement (its board
    /// may fill the window, and the chip is then the way back to the grid).
    fn chip_rect(&self) -> Option<Rect> {
        let s = self.chip_row();
        (s.width >= 60 && (self.layout.divider.is_some() || self.layout.dashboard)).then(|| Rect { x: s.x + s.width - 8, width: 8, ..s })
    }

    /// What the tabs of a narrow window are: every pane (grid), or the master and the board (dashboard).
    fn tab_ids(&self) -> Vec<TabId> {
        if self.layout.dashboard {
            vec![TabId::Pane(self.master), TabId::Board]
        } else {
            self.all().into_iter().map(TabId::Pane).collect()
        }
    }

    /// The tab the keyboard is on.
    fn active_tab(&self) -> TabId {
        match (self.layout.dashboard, self.board_focus) {
            (true, true) => TabId::Board,
            (true, false) => TabId::Pane(self.master),
            _ => TabId::Pane(self.focus),
        }
    }

    /// The narrow grid's tab bar: the workers that wait for the user and have no whole tab on it, and the cells left for the tabs beside their names.
    fn tabs_asking(&self, width: u16) -> (u16, Vec<(u32, Info)>) {
        if self.layout.dashboard {
            return (width, vec![]);
        }
        let cells = |id: u32| format!(" ○ {} ", self.info.get(&id).map_or("", |i| i.name.as_str())).chars().count() as u16;
        // the focused tab stays whole, with its "‹ ›"
        let least = cells(self.focus) + 2;
        let mut room = width;
        loop {
            let spans = self.tab_spans(room).0;
            let who: Vec<(u32, Info)> = self
                .workers()
                .into_iter()
                .filter(|w| *w != self.focus && !spans.iter().any(|(t, x0, x1)| *t == TabId::Pane(*w) && x1 - x0 == cells(*w)))
                .map(|w| (w, self.info.get(&w).cloned().unwrap_or_default()))
                .filter(|(_, i)| asks(i))
                .collect();
            // less room for the tabs can scroll another one away: again until it holds
            let tabs: Vec<_> = who.iter().map(|(id, i)| self.entry_tab(*id, i)).collect();
            let names = dots::tab_spans(0, u16::MAX, &tabs).last().map_or(0, |s| s.1);
            let next = width.saturating_sub(names).max(least).min(room);
            if next == room {
                return (room, who);
            }
            room = next;
        }
    }

    /// The tab bar of a narrow window: (tab, x0, x1) of the tabs shown, windowed around the active one, and whether tabs are cut left / right.
    fn tab_spans(&self, width: u16) -> (Vec<(TabId, u16, u16)>, bool, bool) {
        let tabs = self.tab_ids();
        // every dot frame is one cell wide: "○" stands for any
        let w: Vec<u16> = tabs
            .iter()
            .map(|t| match t {
                TabId::Pane(id) => format!(" ○ {} ", self.info.get(id).map_or("", |i| i.name.as_str())).chars().count() as u16,
                TabId::Board => " ▦ board ".chars().count() as u16,
            })
            .collect();
        let active = self.active_tab();
        let fi = tabs.iter().position(|t| *t == active).unwrap_or(0);
        let mut s = 0;
        if w.iter().sum::<u16>() > width {
            while s < fi && 2 + w[s..=fi].iter().sum::<u16>() > width {
                s += 1;
            }
        }
        let (mut x, mut right, mut out) = (if s > 0 { 1 } else { 0 }, false, vec![]);
        for i in s..tabs.len() {
            if i > fi && x + w[i] > width - (i + 1 < tabs.len()) as u16 {
                right = true;
                break;
            }
            out.push((tabs[i], x, (x + w[i]).min(width)));
            x += w[i];
        }
        (out, s > 0, right)
    }

    /// A click on a tab of the narrow window.
    fn click_tab(&mut self, t: TabId) {
        match t {
            TabId::Pane(id) => self.goto(id),
            TabId::Board => {
                self.board_focus = true;
                self.reveal = true;
            }
        }
    }

    /// The user's key or click: switch grid <-> dashboard and keep the choice. (ctl / MCP switches do not write.)
    fn toggle_arrange(&mut self) {
        self.set_arrange(if self.lopts.arrange == Arrange::Grid { Arrange::Dashboard } else { Arrange::Grid });
        if let Some(f) = &self.arrange_file {
            let _ = prefs::save(f, self.lopts.arrange);
        }
        if self.lopts.arrange == Arrange::Grid && self.layout.status.width < layout::NARROW {
            self.banner(format!("layout: {} (applies at {}+ columns)", arrange_name(self.lopts.arrange), layout::NARROW));
        }
    }

    // ---- input -----------------------------------------------------------------------------------------------

    fn pane_at(&self, col: u16, row: u16) -> Option<(u32, Rect, bool)> {
        self.layout.panes.iter().find_map(|p| {
            let inside = |r: Rect| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height;
            if inside(p.content) { Some((p.id, p.content, false)) } else if inside(p.header) { Some((p.id, p.header, true)) } else { None }
        })
    }

    fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                if self.sticky {
                    self.banner = None;
                    self.sticky = false;
                }
                self.restore = None;
                self.on_key(k)
            }
            Event::Paste(s) => self.on_paste(s),
            Event::Mouse(m) => {
                self.restore = None;
                self.on_mouse(m)
            }
            Event::FocusGained | Event::Resize(..) => self.check_tty = true,
            _ => {}
        }
    }

    fn on_paste(&mut self, s: String) {
        if !matches!(self.mode, Mode::Normal) {
            return;
        }
        let Some(target) = self.typing_pane() else { return };
        let Ok(p) = self.m.pane(target) else { return };
        let bracketed = p.st.lock().unwrap().screen.modes().bracketed_paste;
        // bracketed when the child asked for it; else the markers are dropped (and the text typed as is)
        let clean = s.replace("\x1b[200~", "").replace("\x1b[201~", "");
        let mut bytes = Vec::with_capacity(clean.len() + 12);
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        bytes.extend_from_slice(clean.as_bytes());
        if bracketed {
            bytes.extend_from_slice(b"\x1b[201~");
        }
        for chunk in bytes.chunks(4096) {
            self.send_keys(target, chunk.to_vec());
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        let (width, body_h) = (self.layout_width(), self.layout_body_h());
        match &mut self.mode {
            Mode::Copy(c, id) => {
                let id = *id;
                match c.key(&k) {
                    copymode::Out::Exit => self.mode = Mode::Normal,
                    copymode::Out::Yank(t) => {
                        self.mode = Mode::Normal;
                        self.copy_text(&t, id);
                    }
                    copymode::Out::None => {}
                }
                return;
            }
            Mode::Transcript(o) => {
                let (total, h) = (o.lines(width).len(), body_h.saturating_sub(1) as usize);
                if o.key(&k, total, h) {
                    self.mode = Mode::Normal;
                }
                return;
            }
            Mode::Help | Mode::Refusal(_) => {
                self.mode = Mode::Normal;
                return;
            }
            // a box with more text than rows: the arrows and page keys scroll it; every other key closes it
            Mode::Item(_) | Mode::Ended(_) if self.box_max.get() > 0 && matches!(k.code, KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown) => {
                let page = body_h.saturating_sub(6).max(1) as isize;
                self.scroll_box(match k.code {
                    KeyCode::Up => -1,
                    KeyCode::Down => 1,
                    KeyCode::PageUp => -page,
                    _ => page,
                });
                return;
            }
            Mode::Item(id) => {
                // s: the item to the master; every other key closes the box
                let id = id.clone();
                if matches!(k.code, KeyCode::Char('s') | KeyCode::Char('S')) && !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                    self.send_to_master(&id);
                } else {
                    self.mode = Mode::Normal;
                }
                return;
            }
            Mode::Ended(name) => {
                // f: fullscreen the worker's pane when there is one; every other key closes the box
                let name = name.clone();
                if matches!(k.code, KeyCode::Char('f') | KeyCode::Char('F')) && !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                    self.ended_full(&name);
                } else {
                    self.mode = Mode::Normal;
                }
                return;
            }
            Mode::Update => {
                self.on_update_key(k);
                return;
            }
            Mode::Remote(_) => {
                self.on_remote_key(k);
                return;
            }
            Mode::Notify => {
                self.on_notify_key(k);
                return;
            }
            Mode::Account(_) => {
                // (a pane can have finished its turn since the last refresh: Enter must not see it busy when it is not)
                self.info_at = Instant::now() - Duration::from_secs(10);
                self.refresh_info();
                let busy = self.busy_on_the_master_account();
                let Mode::Account(v) = &mut self.mode else { return };
                let act = v.key(k.code, &busy);
                self.account_act(act);
                return;
            }
            Mode::Demo => {
                self.mode = Mode::Normal;
                if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    // (asked again: text can have reached the master's box from a phone while the box was up)
                    match self.demo_blocked() {
                        Some(why) => {
                            self.to_master();
                            self.banner(why);
                        }
                        None => self.run_demo(),
                    }
                }
                return;
            }
            Mode::Quit => {
                if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    self.quit = true;
                }
                self.mode = Mode::Normal;
                return;
            }
            Mode::Restart => {
                self.mode = Mode::Normal;
                match k.code {
                    // y: the window only, the panes keep running (attach mode: in their daemon; standalone: handed to a new one); e: everything
                    KeyCode::Char('y') | KeyCode::Char('Y') => self.begin_restart_window(),
                    KeyCode::Char('e') | KeyCode::Char('E') => self.begin_restart(),
                    KeyCode::Char('w') | KeyCode::Char('W') if !self.busy_names().is_empty() => match self.can_restart.as_ref().map_or(Ok(()), |f| f()) {
                        Ok(()) => {
                            self.set_drain(true);
                            self.mode = Mode::RestartWait(Instant::now());
                        }
                        Err(e) => self.banner(format!("restart aborted: {e}")),
                    },
                    _ => {}
                }
                return;
            }
            Mode::RestartWait(_) => {
                if k.code == KeyCode::Esc {
                    self.cancel_restart_wait();
                }
                return;
            }
            Mode::Normal => {}
        }
        if self.prefix_pending {
            self.prefix_pending = false;
            self.prefix_cmd(k);
            return;
        }
        if keys::is_prefix(&k, self.prefix) {
            self.prefix_pending = true;
            return;
        }
        if self.board_keys() {
            self.board_key(k);
            return;
        }
        let Some(target) = self.typing_pane() else { return };
        let Ok(p) = self.m.pane(target) else { return };
        let (modes, alive) = {
            let st = p.st.lock().unwrap();
            (st.screen.modes(), st.proc == ma_proto::Proc::Alive)
        };
        if alive {
            self.send_keys(target, keys::encode_key(&k, &modes));
        }
    }

    /// A key while the board has the keyboard: it moves the cursor or opens a card; nothing else does anything, and nothing reaches a worker.
    fn board_key(&mut self, k: KeyEvent) {
        self.follow_ask = false; // the user is choosing: the cursor is theirs
        let mv = match k.code {
            KeyCode::Left => Some(Move::Left),
            KeyCode::Right => Some(Move::Right),
            KeyCode::Up => Some(Move::Up),
            KeyCode::Down => Some(Move::Down),
            KeyCode::Home => Some(Move::Home),
            KeyCode::End => Some(Move::End),
            KeyCode::BackTab => Some(Move::Prev),
            KeyCode::Tab if k.modifiers.contains(KeyModifiers::SHIFT) => Some(Move::Prev),
            KeyCode::Tab => Some(Move::Next),
            _ => None,
        };
        if let Some(mv) = mv {
            self.board_move(mv);
            return;
        }
        let plain = !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match k.code {
            KeyCode::Enter | KeyCode::Char(' ') if plain => self.open_cursor(false),
            KeyCode::Esc => self.to_master(),
            KeyCode::Char(c @ '1'..='3') if plain && !self.onboard.is_empty() => self.pick(onboard::Pick::Sample(c as usize - '1' as usize)),
            KeyCode::Char('t') if plain && !self.onboard.is_empty() => self.pick(onboard::Pick::Try),
            _ => {}
        }
    }

    /// A choice of the empty board: a sample goes into the master's input box (unsent), "Try it" asks first.
    fn pick(&mut self, pick: onboard::Pick) {
        let Ok(p) = self.m.pane(self.master) else { return };
        match pick {
            onboard::Pick::Sample(i) => match p.offer(onboard::SAMPLES[i]) {
                Ok(()) => {
                    self.scroll.remove(&self.master);
                    self.board_focus = false;
                    self.goto(self.master);
                }
                Err(e) => self.banner(format!("not typed into the master: {}", e.msg)),
            },
            onboard::Pick::Try if self.demo_rx.is_some() => self.banner("the demo is already on its way to the master"),
            onboard::Pick::Try => match self.demo_blocked() {
                // (asked before the confirm box: a yes must not end in a refusal; the keyboard goes where the reason is)
                Some(why) => {
                    self.to_master();
                    self.banner(why);
                }
                None => self.mode = Mode::Demo,
            },
        }
    }

    /// Why the master cannot take the demo's brief now, in words for somebody new.
    fn demo_blocked(&self) -> Option<&'static str> {
        let Ok(p) = self.m.pane(self.master) else { return Some("the master is not running") };
        let s = p.state();
        let ui = s["ui"].as_str().unwrap_or("");
        if s["proc"] != "alive" {
            Some("the master is not running")
        } else if ["trust", "dialog", "permission", "held"].contains(&ui) {
            Some("first answer the question in the master's pane, then try again")
        } else if ui == "busy" {
            Some("the master is working: try again when it is idle")
        } else if s["draft"] == true {
            Some("send or clear the text in the master's box, then try again")
        } else if !p.input_box() {
            Some("the master is not ready yet: try again in a moment")
        } else {
            None
        }
    }

    /// The confirmed demo: its brief to the master, off this thread (a send waits for proof that the turn started).
    fn run_demo(&mut self) {
        let (m, master) = (self.m.clone(), self.master);
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.demo_rx = Some(rx);
        // the keyboard stays on the board, so Enter opens the question
        self.follow_ask = true;
        std::thread::spawn(move || {
            let sent = match m.remote() {
                // attach mode: the pane is the daemon's, so the brief goes in as typed and Enter follows it
                Some(_) => m.pane(master).and_then(|p| {
                    p.offer(onboard::DEMO_BRIEF)?;
                    std::thread::sleep(Duration::from_millis(500));
                    p.user_input(b"\r");
                    Ok(())
                }),
                None => m.send(master, None, onboard::DEMO_BRIEF.into(), false, false, false).map(|_| ()),
            };
            let _ = tx.send(sent.map_err(|e| e.msg));
        });
    }

    fn tick_demo(&mut self) -> bool {
        let Some(sent) = self.demo_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else { return false };
        self.demo_rx = None;
        if let Err(e) = sent {
            self.to_master();
            self.banner_long(format!("the demo did not start: {e}"));
        }
        true
    }

    fn board_move(&mut self, mv: Move) {
        match self.model.step(self.cursor.as_ref(), mv) {
            Moved::To(c) => self.set_cursor(c),
            Moved::Leave => self.to_master(),
        }
    }

    /// Where the cursor starts: the first card in reading order; on a narrow board, which shows one column, the first worker.
    fn start_card(&self) -> Option<Cursor> {
        let narrow = self.layout.board.is_some_and(|b| b.width < dashboard::COLLAPSE_BELOW);
        if narrow { self.model.first_worker() } else { self.model.first() }
    }

    /// `prefix Tab` in the dashboard: the master, then the cards in reading order, then the master again.
    fn dash_cycle(&mut self, back: bool) {
        if self.board_focus {
            self.board_move(if back { Move::Prev } else { Move::Next });
            return;
        }
        self.enter_board(back);
    }

    /// The keyboard to the board: on the card it was on, else the first (`back`: the last).
    fn enter_board(&mut self, back: bool) {
        let on_board = self.cursor.as_ref().is_some_and(|c| self.model.locate(c).is_some());
        let to = if on_board { self.cursor.clone() } else if back { self.model.last() } else { self.start_card() };
        if let Some(c) = to {
            self.board_focus = true;
            self.set_cursor(c);
        } else if !self.onboard.is_empty() {
            self.board_focus = true; // no card yet, but its keys (1-3, t) are there
        }
    }

    fn layout_width(&self) -> usize {
        self.layout.status.width as usize
    }

    fn prefix_cmd(&mut self, k: KeyEvent) {
        let all = self.all();
        let idx = all.iter().position(|i| *i == self.focus).unwrap_or(0);
        let board = self.layout.dashboard && !self.lopts.zoom;
        if self.popup.is_some() {
            match k.code {
                // the quick look's own keys (Esc and every other key belong to its session)
                KeyCode::Char('x') => return self.close_popup(),
                KeyCode::Char('z') => return self.popup_fullscreen(),
                // moving to another pane or card leaves it
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('o') | KeyCode::Char('n') | KeyCode::Char('1'..='9') | KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down => self.close_popup(),
                _ => {}
            }
        }
        match k.code {
            KeyCode::Tab | KeyCode::Char('o') | KeyCode::Char('n') if board => self.dash_cycle(false),
            KeyCode::BackTab if board => self.dash_cycle(true),
            KeyCode::Tab | KeyCode::Char('o') | KeyCode::Char('n') => self.focus_pane(all[(idx + 1) % all.len()]),
            KeyCode::BackTab | KeyCode::Char('p') if k.code == KeyCode::BackTab => self.focus_pane(all[(idx + all.len() - 1) % all.len()]),
            KeyCode::Char(c @ '1'..='9') => {
                if let Some(id) = all.get(c as usize - '1' as usize) {
                    self.goto(*id);
                }
            }
            // fullscreen: the card under the board's cursor (its worker), else the focused pane; again: back
            KeyCode::Char('z') if board && self.board_focus => self.open_cursor(true),
            KeyCode::Char('z') => self.toggle_zoom(None),
            KeyCode::Char('l') => self.toggle_arrange(),
            KeyCode::Char('s') => self.move_master(),
            // arrows: the keyboard goes that way on screen; with Shift the divider does
            KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down => {
                let way = match k.code {
                    KeyCode::Left => Move::Left,
                    KeyCode::Right => Move::Right,
                    KeyCode::Up => Move::Up,
                    _ => Move::Down,
                };
                if k.modifiers.contains(KeyModifiers::SHIFT) {
                    self.push_divider(way);
                } else {
                    self.focus_toward(way);
                }
            }
            KeyCode::Char('c') => {
                self.lopts.column = !self.lopts.column;
                self.column_visible.store(self.lopts.column, Ordering::SeqCst);
                if !self.lopts.column {
                    self.focus = self.master;
                    self.board_focus = false;
                }
            }
            KeyCode::Char('[') => self.enter_copy(),
            KeyCode::Char('t') => self.enter_transcript(),
            KeyCode::Char(']') => {
                if let Some(t) = self.typing_pane() {
                    self.send_keys(t, vec![self.prefix]);
                }
            }
            KeyCode::Char('p') => {
                let t = self.register.clone();
                if t.is_empty() {
                    self.banner("the register is empty (copy something first)");
                } else {
                    self.on_paste(t);
                }
            }
            KeyCode::Char('d') => {
                if self.m.remote().is_some() {
                    self.quit_all = false;
                    self.quit = true;
                } else {
                    self.banner("detach needs the daemon: start with master-agent attach");
                }
            }
            KeyCode::Char('q') => self.mode = Mode::Quit,
            KeyCode::Char('R') => self.open_restart_box(),
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('u') => self.mode = Mode::Update,
            KeyCode::Char('m') => self.open_remote(),
            KeyCode::Char('b') => self.mode = Mode::Notify,
            KeyCode::Char('a') => self.open_accounts(),
            KeyCode::Char('r') => {
                let dead = self.info.get(&self.focus).map_or(false, |i| i.dead);
                if dead && self.focus == self.master {
                    let argv = self.m.pane(self.master).map(|p| p.st.lock().unwrap().spec.argv.clone()).unwrap_or_default();
                    if self.m.respawn(self.master, argv, None, None).is_err() {
                        self.banner("could not restart the master");
                    }
                } else {
                    self.banner("r restarts the master pane when it has ended");
                }
            }
            KeyCode::Esc => {}
            _ => self.banner(format!("unknown prefix key (? for help)")),
        }
    }

    /// The divider lies flat: the window is split top / bottom as drawn.
    fn stacked_now(&self) -> bool {
        self.layout.divider.is_some_and(|d| d.width > 1)
    }

    /// The side the master pane is on as drawn: the user's choice, the left where top / bottom does not fit.
    fn master_side(&self) -> MasterAt {
        let at = self.lopts.master_at;
        if at.stacked() && !layout::stacks(&self.lopts, self.layout.status.width, self.layout.status.y) { MasterAt::Left } else { at }
    }

    /// `prefix s` or the menu: the master pane to its next side (left, right, top, bottom), and keep the choice.
    fn move_master(&mut self) {
        let at = self.lopts.master_at.next();
        self.lopts.master_at = at;
        if let Some(f) = &self.arrange_file {
            let _ = prefs::save_master_at(f, at);
        }
        let fits = at == self.master_side();
        let rows = if fits { String::new() } else { format!(" (applies at {}+ rows)", layout::stack_rows(self.lopts.arrange) + 1) };
        self.banner(format!("master: {}{rows}", at.name()));
    }

    /// `prefix Shift+arrow`: the divider one step that way, inside the range a drag of it has.
    fn push_divider(&mut self, way: Move) {
        let Some(m) = self.layout.panes.iter().find(|p| p.id == self.master) else { return };
        if self.layout.divider.is_none() {
            return;
        }
        let stacked = self.stacked_now();
        let grows = match (self.master_side(), way) {
            (MasterAt::Left, Move::Right) | (MasterAt::Right, Move::Left) | (MasterAt::Top, Move::Down) | (MasterAt::Bottom, Move::Up) => true,
            (MasterAt::Left, Move::Left) | (MasterAt::Right, Move::Right) | (MasterAt::Top, Move::Up) | (MasterAt::Bottom, Move::Down) => false,
            _ => return, // along the divider
        };
        // from the size on screen: a share the window could not give is not stepped through first
        let (size, total) = match stacked {
            true => (m.header.height + m.content.height, self.layout.status.y),
            false => (m.content.width, self.layout.status.width),
        };
        let now = (size as u32 * 100).div_ceil(total.max(1) as u32) as u16;
        let to = if grows { now + SPLIT_STEP } else { now.saturating_sub(SPLIT_STEP) }.clamp(20, 80);
        if stacked {
            self.lopts.rows_pct = to;
        } else {
            self.lopts.master_pct = to;
        }
    }

    /// `prefix arrow`: the keyboard to what is that way on screen (the master, the board, a worker's pane). Where one thing is
    /// shown at a time, the way to the master's side brings the master and the way from it the workers.
    fn focus_toward(&mut self, way: Move) {
        let frame = |p: &layout::PaneRect| Rect { height: p.header.height + p.content.height, ..p.header };
        let board = self.layout.dashboard && !self.lopts.zoom;
        let from = match self.layout.board {
            Some(b) if self.board_keys() => Some(b),
            _ => self.layout.panes.iter().find(|p| p.id == self.focus).map(frame),
        };
        let alone = self.layout.tabbed || self.layout.master_hidden() || self.lopts.zoom || !self.lopts.column;
        if alone {
            let to_master = match self.master_side() {
                MasterAt::Left => Move::Left,
                MasterAt::Right => Move::Right,
                MasterAt::Top => Move::Up,
                MasterAt::Bottom => Move::Down,
            };
            let from_master = match to_master {
                Move::Left => Move::Right,
                Move::Right => Move::Left,
                Move::Up => Move::Down,
                _ => Move::Up,
            };
            let on_master = self.focus == self.master && !self.board_keys();
            if way == to_master && !on_master {
                if board { self.to_master() } else { self.focus_pane(self.master) }
            } else if way == from_master && on_master {
                if board {
                    self.enter_board(false);
                } else if let Some(w) = [self.lopts.last_worker].into_iter().chain(self.workers()).find(|w| self.workers().contains(w)) {
                    self.focus_pane(w);
                }
            }
            return;
        }
        let Some(from) = from else { return };
        // how far a rectangle is that way, and how far off to the side; None: it is not that way
        let reach = |r: Rect| {
            let (gap, along) = match way {
                Move::Left => (from.x.checked_sub(r.right()), true),
                Move::Right => (r.x.checked_sub(from.right()), true),
                Move::Up => (from.y.checked_sub(r.bottom()), false),
                _ => (r.y.checked_sub(from.bottom()), false),
            };
            let (a, b) = if along { ((from.y, from.bottom()), (r.y, r.bottom())) } else { ((from.x, from.right()), (r.x, r.right())) };
            let apart = a.0.max(b.0) >= a.1.min(b.1);
            gap.map(|g| (apart, g, a.0.abs_diff(b.0)))
        };
        let mut to: Vec<((bool, u16, u16), Option<u32>)> =
            self.layout.panes.iter().filter(|p| self.board_keys() || p.id != self.focus).filter_map(|p| Some((reach(frame(p))?, Some(p.id)))).collect();
        if let (false, Some(b)) = (self.board_keys(), self.layout.board) {
            to.extend(reach(b).map(|d| (d, None)));
        }
        match to.into_iter().min_by_key(|t| t.0) {
            Some((_, Some(id))) => {
                self.focus_pane(id);
                self.board_focus = false;
            }
            Some((_, None)) => self.enter_board(false),
            None => {}
        }
    }

    /// Leave to run the window again, nothing else is ended (same preflight: the new binary must start).
    fn begin_restart_window(&mut self) {
        match self.can_restart.as_ref().map_or(Ok(()), |f| f()) {
            Ok(()) => {
                self.restart_window = true;
                self.quit = true;
            }
            Err(e) => self.banner(format!("restart aborted: {e}")),
        }
    }

    /// Leave for a restart, unless the program could not start again (then nothing is touched and the user is told why).
    fn begin_restart(&mut self) {
        match self.can_restart.as_ref().map_or(Ok(()), |f| f()) {
            Ok(()) => {
                self.restart = true;
                self.quit = true;
            }
            Err(e) => self.banner(format!("restart aborted: {e}")),
        }
    }

    fn enter_copy(&mut self) {
        if !self.layout.panes.iter().any(|p| p.id == self.focus) {
            self.banner("copy mode needs the pane on screen: open the card (Enter), or focus the master");
            return;
        }
        let Ok(p) = self.m.pane(self.focus) else { return };
        let lines = p.screen_text(200_000, true);
        let h = self.layout.panes.iter().find(|x| x.id == self.focus).map_or(20, |x| x.content.height as usize);
        self.mode = Mode::Copy(Copy::new(lines, h), self.focus);
    }

    fn enter_transcript(&mut self) {
        let Ok(p) = self.m.pane(self.focus) else { return };
        let path = p.st.lock().unwrap().s1.transcript.clone().filter(|t| !t.is_empty());
        let Some(path) = path else {
            self.banner("no transcript yet: no session hook seen for this pane");
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(t) => {
                let name = self.info.get(&self.focus).map(|i| i.name.clone()).unwrap_or_default();
                self.mode = Mode::Transcript(Overlay { title: format!("transcript: {name}"), entries: overlay::parse(&t), scroll: None });
            }
            Err(e) => self.banner(format!("cannot read the transcript: {e}")),
        }
    }

    fn copy_text(&mut self, text: &str, _pane: u32) {
        if text.is_empty() {
            return;
        }
        self.register = text.to_string();
        let how = clipboard::copy(text, &self.caps, &mut self.out);
        let hint = if how == "register" { " (no clipboard path here: prefix p pastes it)" } else { "" };
        self.banner(format!("copied {} chars via {how}{hint}", text.chars().count()));
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        // the rest of a gesture that opened, closed or resized something (drag, release) belongs to nobody
        if let Some(Drag::Swallow) = self.drag {
            match m.kind {
                MouseEventKind::Up(_) => {
                    self.drag = None;
                    return;
                }
                MouseEventKind::Down(_) => self.drag = None, // the release got lost: a new gesture
                _ => return,
            }
        }
        let at = |r: Rect| m.column >= r.x && m.column < r.x + r.width && m.row >= r.y && m.row < r.y + r.height;
        // a press outside the topmost pop-up closes it and goes no further
        if matches!(m.kind, MouseEventKind::Down(_)) && self.top_box().is_some_and(|b| !at(b)) {
            self.dismiss();
            self.drag = Some(Drag::Swallow);
            return;
        }
        let ended = if let Mode::Ended(n) = &self.mode { Some(n.clone()) } else { None };
        if ended.is_some() || matches!(self.mode, Mode::Item(_)) {
            match (m.kind, ended) {
                (MouseEventKind::Down(MouseButton::Left), Some(name)) => self.ended_click(&name, m),
                // an item's box has one button, [ send to master ]: a click anywhere else closes it
                (MouseEventKind::Down(MouseButton::Left), None) => {
                    match &self.mode {
                        Mode::Item(id) if at(infobox::send_button(self.popup_box.get())) => {
                            let id = id.clone();
                            self.send_to_master(&id);
                        }
                        _ => self.dismiss(),
                    }
                    self.drag = Some(Drag::Swallow);
                }
                (MouseEventKind::ScrollUp, _) => self.scroll_box(-3),
                (MouseEventKind::ScrollDown, _) => self.scroll_box(3),
                _ => {}
            }
            return;
        }
        if !matches!(self.mode, Mode::Normal) {
            return;
        }
        // the quick look's buttons (a press outside it was taken above)
        if let (Some(g), MouseEventKind::Down(MouseButton::Left)) = (self.popup_geom(), m.kind) {
            if at(g.full) {
                self.popup_fullscreen();
                self.drag = Some(Drag::Swallow);
                return;
            }
            if at(g.close) {
                self.close_popup();
                self.drag = Some(Drag::Swallow);
                return;
            }
        }
        // the frame's own cells (border, title, hint) belong to nobody: they lie over the master's pane and the board, which must not see them
        if let Some(g) = self.popup_geom() {
            let at = |r: Rect| m.column >= r.x && m.column < r.x + r.width && m.row >= r.y && m.row < r.y + r.height;
            let press_or_wheel = matches!(m.kind, MouseEventKind::Down(_) | MouseEventKind::ScrollUp | MouseEventKind::ScrollDown | MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight);
            if press_or_wheel && at(g.frame) && !at(g.content) {
                return;
            }
        }
        // divider drag
        if let Some(Drag::Divider) = self.drag {
            match m.kind {
                MouseEventKind::Drag(MouseButton::Left) if self.stacked_now() => {
                    // (the body is what is above the status bar; rounded up, so the divider lands under the pointer)
                    let h = self.layout.status.y.max(1) as u32;
                    let rows = if self.master_side() == MasterAt::Bottom { (h - 1).saturating_sub(m.row as u32) } else { m.row as u32 };
                    self.lopts.rows_pct = (rows * 100).div_ceil(h).clamp(20, 80) as u16;
                }
                MouseEventKind::Drag(MouseButton::Left) => {
                    let w = self.layout.status.width.max(1) as u32;
                    let pct = match self.master_side() {
                        MasterAt::Right => ((w - 1).saturating_sub(m.column as u32) * 100).div_ceil(w),
                        _ => m.column as u32 * 100 / w,
                    };
                    self.lopts.master_pct = pct.clamp(20, 80) as u16;
                }
                _ => self.drag = None,
            }
            return;
        }
        if let MouseEventKind::Down(MouseButton::Left) = m.kind {
            let at = |r: Rect| m.column >= r.x && m.column < r.x + r.width && m.row >= r.y && m.row < r.y + r.height;
            // the status bar: an item acts, the rest of the bar does nothing, and none of it reaches a pane
            if at(self.layout.status) {
                if let Some((_, act)) = self.bar_hits().into_iter().find(|(r, _)| at(*r)) {
                    self.bar_click(act);
                }
                return;
            }
            // a worker named on the "+N more" row or in a pane's title: it comes on screen (a hidden column too)
            if let Some((_, id)) = self.named_hits().into_iter().find(|(r, _)| at(*r)) {
                if !self.lopts.column {
                    self.lopts.column = true;
                    self.column_visible.store(true, Ordering::SeqCst);
                }
                // no board at the home screen: fullscreen is the one way to see a worker from the dashboard there
                if self.home && self.lopts.arrange == Arrange::Dashboard && !self.lopts.zoom {
                    self.toggle_zoom(Some(id));
                } else {
                    self.goto(id);
                }
                return;
            }
            // a card: that worker takes a pane (C) or the large pane (B)
            if let Some(id) = self.layout.cards.iter().find(|c| at(c.rect)).map(|c| c.id) {
                self.focus_pane(id);
                return;
            }
            // narrow window: a click on a tab focuses it
            if let (true, Some(tr)) = (self.layout.tabbed, self.layout.tabs_row) {
                if at(tr) {
                    let x = m.column - tr.x;
                    if let Some(t) = self.tab_spans(self.tabs_asking(tr.width).0).0.iter().find(|(_, x0, x1)| x >= *x0 && x < *x1).map(|t| t.0) {
                        self.click_tab(t);
                    }
                    return;
                }
            }
        }
        // the board: a card opens (worker: fullscreen, like [ full ]), the wheel scrolls the lane under it
        if let Some(b) = self.layout.board.filter(|b| self.popup.is_none() && m.column >= b.x && m.column < b.x + b.width && m.row >= b.y && m.row < b.y + b.height) {
            let (hit, column) = match &self.arranged {
                Some(a) => (a.hit(&self.model, m.column, m.row), a.column_at(m.column, m.row)),
                None => (dashboard::Hit::None, None),
            };
            match m.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    self.board_focus = true;
                    self.follow_ask = false;
                    if let Some(pick) = onboard::hit(&self.onboard, m.column, m.row) {
                        self.drag = Some(Drag::Swallow);
                        self.pick(pick);
                        return;
                    }
                    match hit {
                        dashboard::Hit::Card(c) => {
                            self.set_cursor(c);
                            self.open_cursor(false);
                            if self.lopts.zoom || self.popup.is_some() {
                                self.drag = Some(Drag::Swallow); // the release belongs to nobody: the window changed under the pointer
                            }
                        }
                        // the count of a collapsed column: it comes to the front
                        dashboard::Hit::Count(column) => {
                            if let Some(c) = self.model.start_of(column) {
                                self.set_cursor(c);
                            }
                        }
                        dashboard::Hit::None => {}
                    }
                }
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                    if let Some(c) = column {
                        let d = if m.kind == MouseEventKind::ScrollUp { -3 } else { 3 };
                        dashboard::wheel(b, &self.model, &mut self.dscroll, c, d);
                    }
                }
                _ => {}
            }
            return;
        }
        let hit = self.pane_at(m.column, m.row);
        if let MouseEventKind::Down(MouseButton::Left) = m.kind {
            let under_popup = self.popup_geom().is_some_and(|g| m.column >= g.frame.x && m.column < g.frame.right() && m.row >= g.frame.y && m.row < g.frame.bottom());
            if !under_popup && self.layout.divider.is_some_and(|d| m.column >= d.x && m.column < d.x + d.width && m.row >= d.y && m.row < d.y + d.height) {
                self.drag = Some(Drag::Divider);
                return;
            }
            if let Some((id, _, true)) = hit {
                let on_button = self.layout.panes.iter().find(|p| p.id == id).and_then(|p| self.button_rect(p.header)).map_or(false, |b| m.column >= b.x && m.column < b.x + b.width);
                if on_button {
                    self.toggle_zoom(Some(id));
                    self.drag = Some(Drag::Swallow);
                    return;
                }
            }
            if let Some((id, _, _)) = hit {
                if id != self.focus {
                    self.focus_pane(id);
                }
                if self.layout.dashboard && !self.lopts.zoom && self.popup.is_none() {
                    self.board_focus = false;
                }
            }
        }
        // an ongoing selection drag
        if let Some(Drag::Select { pane, from, .. }) = &self.drag {
            let (pane, from) = (*pane, *from);
            if let Some(pr) = self.layout.panes.iter().find(|p| p.id == pane) {
                let c = pr.content;
                let to = (m.column.clamp(c.x, c.x + c.width - 1) - c.x, m.row.clamp(c.y, c.y + c.height - 1) - c.y);
                match m.kind {
                    MouseEventKind::Drag(MouseButton::Left) => self.drag = Some(Drag::Select { pane, from, to }),
                    MouseEventKind::Up(MouseButton::Left) => {
                        self.drag = None;
                        // a click (no drag) on a link opens it; a drag over one still selects and copies
                        if from == to && self.open_link_at(pane, from) {
                            return;
                        }
                        let text = self.selection_text(pane, from, to);
                        self.copy_text(&text, pane);
                    }
                    _ => {}
                }
            } else {
                self.drag = None;
            }
            return;
        }
        let Some((id, rect, header)) = hit else { return };
        if header {
            return;
        }
        if id != self.focus {
            // the wheel scrolls the pane under the pointer without moving the focus (its own scrollback; the
            // focused pane is the one whose program gets mouse reports)
            if let Ok(p) = self.m.pane(id) {
                let sb_len = p.st.lock().unwrap().screen.scrollback_len();
                match m.kind {
                    MouseEventKind::ScrollUp => {
                        let o = self.scroll.entry(id).or_insert(0);
                        *o = (*o + 3).min(sb_len);
                    }
                    MouseEventKind::ScrollDown => {
                        let o = self.scroll.entry(id).or_insert(0);
                        *o = o.saturating_sub(3);
                    }
                    _ => {}
                }
            }
            return;
        }
        let Ok(p) = self.m.pane(id) else { return };
        let (modes, sb_len) = {
            let st = p.st.lock().unwrap();
            (st.screen.modes(), st.screen.scrollback_len())
        };
        let (lc, lr) = (m.column - rect.x, m.row - rect.y);
        if modes.mouse != MouseMode::None && !m.modifiers.contains(KeyModifiers::SHIFT) {
            if let Some(b) = keys::encode_mouse(&m, lc, lr, &modes) {
                self.send_keys(id, b);
            }
            return;
        }
        match m.kind {
            MouseEventKind::ScrollUp => {
                let o = self.scroll.entry(id).or_insert(0);
                *o = (*o + 3).min(sb_len);
            }
            MouseEventKind::ScrollDown => {
                let o = self.scroll.entry(id).or_insert(0);
                *o = o.saturating_sub(3);
            }
            MouseEventKind::Down(MouseButton::Left) => self.drag = Some(Drag::Select { pane: id, from: (lc, lr), to: (lc, lr) }),
            _ => {}
        }
    }

    /// The link under a pane cell (column, row), as the pane shows it now (scrolled back or not): a web link in the browser, a folder in the file manager,
    /// with a banner saying what was opened, or why not (the text of an OSC 8 link can say one thing and point at another). False when there is no link there.
    fn open_link_at(&mut self, pane: u32, (col, row): (u16, u16)) -> bool {
        let Ok(p) = self.m.pane(pane) else { return false };
        let url = {
            let mut st = p.st.lock().unwrap();
            let off = self.scroll.get(&pane).copied().unwrap_or(0);
            if off > 0 {
                st.screen.set_scrollback(off);
            }
            let url = st.screen.link_at(row, col);
            if off > 0 {
                st.screen.set_scrollback(0);
            }
            url
        };
        let Some(url) = url else { return false };
        let shown: String = if url.chars().count() > 90 { url.chars().take(89).chain(std::iter::once('…')).collect() } else { url.clone() };
        match openurl::open(&url) {
            Ok(()) => self.banner(format!("opened {shown}")),
            Err(why) => self.banner(format!("not opened {shown}: {why}")),
        }
        true
    }

    fn selection_text(&self, pane: u32, a: (u16, u16), b: (u16, u16)) -> String {
        let Ok(p) = self.m.pane(pane) else { return String::new() };
        let mut st = p.st.lock().unwrap();
        let off = self.scroll.get(&pane).copied().unwrap_or(0);
        if off > 0 {
            st.screen.set_scrollback(off);
        }
        let (a, b) = if (a.1, a.0) <= (b.1, b.0) { (a, b) } else { (b, a) };
        let mut lines = Vec::new();
        for y in a.1..=b.1 {
            let (x0, x1) = (if y == a.1 { a.0 } else { 0 }, if y == b.1 { b.0 } else { u16::MAX });
            let mut line = String::new();
            let mut x = x0;
            while x <= x1 {
                match st.screen.cell(y, x) {
                    Some(c) => {
                        if !c.cont {
                            line.push_str(if c.text.is_empty() { " " } else { &c.text });
                        }
                    }
                    None => break,
                }
                x += 1;
            }
            lines.push(line.trim_end().to_string());
        }
        if off > 0 {
            st.screen.set_scrollback(0);
        }
        lines.join("\n")
    }

    fn on_ui(&mut self, e: UiEvent) -> bool {
        match e {
            UiEvent::Dirty(_) | UiEvent::Added(_) => true,
            // the updater's status is read from the manager when it is drawn
            UiEvent::Update(v) => {
                self.on_update_event(&v);
                true
            }
            UiEvent::Removed(id) => {
                self.scroll.remove(&id);
                self.pending.remove(&id);
                if self.lopts.zoom && self.focus == id {
                    // the fullscreen pane is gone: back to the split, not a silent fullscreen master
                    self.lopts.zoom = false;
                    self.focus = self.master;
                }
                true
            }
            UiEvent::Exit(id) => {
                if let Some(i) = self.info.get(&id).map(|i| i.name.clone()) {
                    self.banner(format!("{i} ended"));
                }
                true
            }
            UiEvent::Detached(why) => {
                self.lost = Some(why);
                self.quit = true;
                self.quit_all = false;
                true
            }
            UiEvent::Notify { text, level, .. } => {
                let _ = self.out.write_all(b"\x07");
                self.banner(text);
                self.sticky = level == "report";
                true
            }
            UiEvent::Alert(a) => {
                let t = *self.m.terminal.lock().unwrap();
                if let Some(t) = t.filter(|_| a.take()) {
                    let _ = self.out.write_all(t.sequence(&a.title, &a.body, ma_core::manager::now_ms()).as_bytes());
                    let _ = self.out.flush();
                }
                false
            }
            UiEvent::Screen(id, ev) => {
                match ev {
                    ScreenEvent::Title(t) if id == self.focus => {
                        let t = format!("master-agent: {}", t.chars().filter(|c| !c.is_control()).collect::<String>());
                        if t != self.title {
                            let _ = write!(self.out, "\x1b]2;{t}\x07");
                            self.title = t;
                        }
                    }
                    ScreenEvent::Clipboard(b64) => {
                        // child copy (OSC 52 write): same path as ours; reads never get through
                        if b64 != "?" && b64.len() <= clipboard::OSC52_MAX * 2 {
                            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.as_bytes()) {
                                if let Ok(t) = String::from_utf8(bytes) {
                                    self.copy_text(&t, id);
                                }
                            }
                        }
                    }
                    ScreenEvent::Bell => {
                        let _ = self.out.write_all(b"\x07");
                    }
                    _ => {}
                }
                false
            }
        }
    }

    fn on_cmd(&mut self, c: Cmd) {
        match c {
            Cmd::Layout(action, pane) => match action.as_str() {
                "column_show" => {
                    self.lopts.column = true;
                    self.column_visible.store(true, Ordering::SeqCst);
                }
                "column_hide" => {
                    self.lopts.column = false;
                    self.column_visible.store(false, Ordering::SeqCst);
                    self.focus = self.master;
                    self.board_focus = false;
                }
                "focus" => {
                    if let Some(p) = pane {
                        // a focused worker is on screen: hidden, the column comes back (relayout would hand the focus to the master)
                        if self.all().contains(&p) && p != self.master && !self.lopts.column {
                            self.lopts.column = true;
                            self.column_visible.store(true, Ordering::SeqCst);
                        }
                        self.focus_pane(p);
                        // the dashboard shows the worker as a card: the cursor goes to it and the board has the keyboard
                        if self.lopts.arrange == Arrange::Dashboard {
                            self.board_focus = p != self.master;
                            if p != self.master {
                                self.cursor = Some(Cursor::Worker(p));
                                self.reveal = true;
                            }
                        }
                    }
                }
                "zoom" => self.toggle_zoom(pane),
                // the request was checked (preflight) where it came in; no box: an explicit request
                "restart" => {
                    self.restart = true;
                    self.quit = true;
                }
                "restart_window" => {
                    self.restart_window = true;
                    self.quit = true;
                }
                // from a master (worker_view): changes the window now, never the user's saved choice
                "arrange_grid" => self.set_arrange(Arrange::Grid),
                // `arrange_rail`: what a master's saved prompt may still send; it means the dashboard
                "arrange_rail" | "arrange_dashboard" => self.set_arrange(Arrange::Dashboard),
                "arrange_toggle" => self.set_arrange(if self.lopts.arrange == Arrange::Grid { Arrange::Dashboard } else { Arrange::Grid }),
                _ => {}
            },
        }
    }
}

/// The lines of the notifications overlay. `off`: None, no notifier; Some(None), on; Some(Some(why)), off.
fn notify_lines(off: Option<Option<String>>, terminal: Option<Terminal>) -> Vec<String> {
    let mut l: Vec<String> = vec![];
    let keys = match off {
        None => return vec!["No notifications in this window.".into(), String::new(), "[Esc] close".into()],
        Some(None) => {
            l.push("Notifications on this Mac are ON.".into());
            "[a] turn off   [t] send a test   [Esc] close"
        }
        Some(Some(why)) => {
            l.push(format!("Notifications on this Mac are OFF ({why})."));
            "[a] turn on   [Esc] close"
        }
    };
    l.extend(
        [
            "",
            "From the master: it needs your decision, is blocked, or finished your task.",
            "From the window: the master is stuck at a dialog or died.",
            "No server is involved. One short line, secrets removed.",
            "",
        ]
        .map(String::from),
    );
    match terminal {
        Some(t) => {
            l.push(format!("They go through {}, with its name and icon.", t.name()));
            l.push(format!("Nothing shows? {} may hide them while its window is in front;", t.name()));
            l.push("macOS: System Settings > Notifications; no Focus.".into());
            if matches!(t, Terminal::ITerm2 { .. }) {
                l.push("iTerm2: Settings > Profiles > Terminal: Notification Center alerts on,".into());
                l.push("and in Filter Alerts \"Send escape sequence-generated alerts\" on.".into());
            }
        }
        None => {
            l.push("They go through osascript: macOS lists them as Script Editor.".into());
            l.push("Nothing shows? System Settings > Notifications > Script Editor; Focus.".into());
        }
    }
    l.push(String::new());
    l.push(keys.into());
    l
}

/// A box of the phone overlays: its lines cut to the window, and the QR painted over the first run of blank-filled lines.
fn popup_wrapped(buf: &mut ratatui::buffer::Buffer, body: Rect, title: &str, lines: &[String], qr: Option<(&Vec<Vec<bool>>, (u16, u16))>) -> Rect {
    let maxw = (body.width as usize).saturating_sub(6).max(20);
    let lines: Vec<String> = lines.iter().flat_map(|l| fit_line(l, maxw)).collect();
    let b = render::popup(buf, body, title, &lines.iter().map(String::as_str).collect::<Vec<_>>());
    let Some((modules, (rows, cols))) = qr else { return b };
    let Some(top) = lines.iter().position(|l| !l.is_empty() && l.trim().is_empty()) else { return b };
    let x0 = b.x + b.width.saturating_sub(cols) / 2;
    for r in 0..rows {
        let y = b.y + 1 + (top as u16) + r;
        for c in 0..cols {
            let (upper, lower) = (modules[2 * r as usize][c as usize], modules.get(2 * r as usize + 1).is_some_and(|row| row[c as usize]));
            let color = |dark: bool| if dark { ratatui::style::Color::Black } else { ratatui::style::Color::White };
            if x0 + c < b.right() && y < b.bottom() {
                let cell = &mut buf[(x0 + c, y)];
                cell.reset();
                cell.set_symbol("▀").set_fg(color(upper)).set_bg(color(lower));
            }
        }
    }
    b
}

/// A line of the phone overlay cut to `w` cells: at the spaces when it has some, else (the address) at any character.
fn fit_line(l: &str, w: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthStr;
    if l.width() <= w {
        return vec![l.to_string()];
    }
    if l.contains(' ') {
        return infobox::wrap(l, w);
    }
    l.chars().collect::<Vec<_>>().chunks(w).map(|c| c.iter().collect()).collect()
}

const HELP: &[&str] = &[
    "prefix (default Ctrl-]) then:",
    "  Tab / o     next pane (dashboard: next card)   1-9  pane by number (1 = master)",
    "  z           fullscreen the focused pane / the card's worker / the quick look (again: back)",
    "  l / s       grid of panes / dashboard board (or click the chip) · master: left, right, top, bottom",
    "  arrows      the keyboard that way on screen · with Shift: move the divider",
    "  dashboard:  arrows Home End · Tab card · Enter / Space / click: quick look (x closes) · Esc master",
    "  c           show / hide the worker column     b  bell: notifications on this Mac (on / off, test)",
    "  [           copy mode: j k h l  Ctrl-u Ctrl-d  g G  v V  y  / ? n N  q",
    "  t           transcript of the focused session (clean history)",
    "  ]           send the prefix key itself to the pane     p  paste the in-app register (last copy)",
    "  r           restart an ended master pane   q  quit: ends the master and every worker (asks first)",
    "  R           restart the app, asks first. y: new binary here, panes keep running; e: all resume",
    "  u           update: what is installed, check now, restart to apply, auto-update on / off",
    "  m           phone or browser: the pairing code, the paired devices     a  account",
    "  d           detach (attach mode): panes keep running     ?  this help",
    "",
    "mouse: click focuses · wheel scrolls (or goes to claude) · drag selects and copies",
    "       click [ full ] (header, quick look) = fullscreen ([ back ] = restore) · [ x ] closes it",
    "       status bar: click a command above = prefix + its key; 1 = the master",
    "       drag the divider to resize · hold Shift (Option in iTerm2) for the terminal's own selection",
    "other keys go to the focused pane unchanged.",
    "Shift+Enter = newline needs the kitty keyboard protocol; otherwise Option+Enter or Ctrl-J.",
    "Terminal.app: enable 'Use Option as Meta key'; iTerm2: Esc+ for Option.",
    "OSC 52 clipboard over ssh: iTerm2 needs 'Applications may access clipboard'.",
    "",
];

/// The updater's status (the `update` event's fields).
struct Upd {
    state: String,
    version: Option<String>,
    cmd: Option<String>,
    note: Option<String>,
    error: Option<String>,
    auto: bool,
    running: String,
    last_check: u64,
    dismissed: bool,
}

impl Upd {
    fn from(v: &serde_json::Value) -> Upd {
        let s = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
        Upd { state: s("state").unwrap_or_default(), version: s("version"), cmd: s("cmd"), note: s("note"), error: s("error"), auto: v["auto"].as_bool().unwrap_or(true), running: s("running").unwrap_or_default(), last_check: v["last_check"].as_u64().unwrap_or(0), dismissed: v["dismissed"].as_bool().unwrap_or(false) }
    }
}

fn last_check_text(at: u64) -> String {
    if at == 0 {
        return "never".into();
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let s = now.saturating_sub(at);
    if s < 60 { "just now".into() } else if s < 3600 { format!("{} min ago", s / 60) } else if s < 86400 { format!("{} h ago", s / 3600) } else { format!("{} d ago", s / 86400) }
}

fn prefix_name(p: u8) -> String {
    if p < 0x20 { format!("Ctrl-{}", (p + 0x40) as char) } else { (p as char).to_string() }
}

fn restore_modes(out: &mut impl Write) {
    if KEYS_PUSHED.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, event::PopKeyboardEnhancementFlags);
    }
    let _ = execute!(
        out,
        event::DisableMouseCapture,
        event::DisableBracketedPaste,
        event::DisableFocusChange,
        cterm::EndSynchronizedUpdate
    );
}

/// The input modes the window asks the outer terminal for (again, when the terminal was found changed).
fn enable_modes(out: &mut impl Write, caps: &Caps) -> std::io::Result<()> {
    if caps.paste {
        execute!(out, event::EnableBracketedPaste)?;
    }
    if caps.mouse {
        execute!(out, event::EnableMouseCapture)?;
    }
    execute!(out, event::EnableFocusChange)
}

/// The terminal is gone, or is the shell's again: give it back what can still be given.
fn last_words() {
    let mut out = std::io::stdout();
    restore_modes(&mut out);
    let _ = execute!(out, cterm::LeaveAlternateScreen, ratatui::crossterm::cursor::Show);
}

/// Run the window until quit. The caller has spawned the master pane (id = opts.master) and the control server.
pub fn run(m: Arc<Manager>, opts: UiOpts) -> anyhow::Result<Exit> {
    unsafe {
        for s in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            libc::signal(s, on_signal as *const () as usize);
        }
        libc::signal(libc::SIGCONT, on_cont as *const () as usize);
    }
    // ratatui::init() installs a panic hook that gives the terminal back (raw mode off, alternate screen left) when ANY thread panics. A thread
    // other than this one dying does not end the window, which then ran on with a cooked terminal (nothing typed reached it). The hook below
    // replaces it: the terminal is given back only when this thread panics (the window ends); a panic elsewhere is reported, not acted on.
    let ui_thread = std::thread::current().id();
    let orig = std::panic::take_hook();
    let mut terminal = ratatui::init();
    outertty::watch_gone(last_words);
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == ui_thread {
            restore_modes(&mut std::io::stdout());
            ratatui::restore();
            orig(info);
        } else {
            outertty::background_panic(info);
        }
    }));
    let mut out = std::io::stdout();
    // Without this the terminal sends Shift+Enter as a plain CR. Only a terminal that answers the kitty query gets the flag:
    // the answer comes with DA1, so a real terminal is instant and a silent one costs crossterm's 2 s once.
    let tty = unsafe { libc::isatty(0) != 0 && libc::isatty(1) != 0 };
    if tty && std::env::var_os("MASTER_AGENT_NO_PROBE").is_none() && cterm::supports_keyboard_enhancement().unwrap_or(false) {
        execute!(out, event::PushKeyboardEnhancementFlags(event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES))?;
        KEYS_PUSHED.store(true, Ordering::SeqCst);
    }
    enable_modes(&mut out, &opts.caps)?;
    // notifications go through this terminal while the window runs (none it knows: osascript)
    *m.terminal.lock().unwrap() = Terminal::from_env();
    let r = run_loop(&mut terminal, m.clone(), opts);
    *m.terminal.lock().unwrap() = None;
    // before anything is written to it: a print to a terminal that is gone fails, and a failed eprintln panics past the caller's cleanup
    outertty::check_gone(last_words);
    restore_modes(&mut std::io::stdout());
    ratatui::restore();
    r
}

fn run_loop(terminal: &mut DefaultTerminal, m: Arc<Manager>, opts: UiOpts) -> anyhow::Result<Exit> {
    let (in_tx, in_rx) = unbounded::<Event>();
    // The reader of the terminal's input ends with this loop (it looks every 100 ms): a window that goes on after a restart that did not happen
    // starts a loop of its own, and a reader left behind would take its first key.
    let _input = InputReader::start(in_tx);
    let (key_tx, key_rx) = unbounded::<(u32, Vec<u8>)>();
    {
        // writes to a child can block when it does not read: never on the UI thread
        let m = m.clone();
        std::thread::spawn(move || {
            while let Ok((id, bytes)) = key_rx.recv() {
                if let Ok(p) = m.pane(id) {
                    p.user_input(&bytes);
                }
            }
        });
    }
    let ui_rx: Receiver<UiEvent> = m.take_events().expect("one UI per manager");
    let (cmd_tx, cmd_rx) = unbounded::<Cmd>();
    let column_visible = Arc::new(AtomicBool::new(true));
    let info_json = Arc::new(Mutex::new(serde_json::json!({})));
    {
        let cv = column_visible.clone();
        let ij = info_json.clone();
        let can_restart = opts.can_restart.clone();
        *m.layout.lock().unwrap() = Some(Box::new(move |action, pane| {
            if action == "info" {
                return Ok(ij.lock().unwrap().clone());
            }
            if action == "restart" || action == "restart_window" {
                can_restart.as_ref().map_or(Ok(()), |f| f()).map_err(|e| format!("restart aborted: {e}"))?;
            }
            let was = cv.load(Ordering::SeqCst);
            cmd_tx.send(Cmd::Layout(action.to_string(), pane)).map_err(|e| e.to_string())?;
            // a focus the window did not take is an error, not a success: wait (briefly) until the layout shows it
            if let (true, Some(p)) = (action == "focus", pane) {
                let end = Instant::now() + Duration::from_secs(2);
                while ij.lock().unwrap()["focus"].as_u64() != Some(p as u64) {
                    if Instant::now() >= end {
                        return Err(format!("the window did not focus pane {p}"));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            Ok(serde_json::json!({"was_visible": was}))
        }));
    }
    let opts_restore = opts.restore_ui.clone();
    let mut app = App {
        m: m.clone(),
        caps: opts.caps,
        prefix: opts.prefix,
        master: opts.master,
        ask_master: opts.ask_master,
        home: false,
        arrange_file: opts.arrange_file.clone(),
        focus: opts.master,
        lopts: Opts { master_pct: opts.col_pct, arrange: prefs::load(opts.arrange_file.as_deref()), master_at: prefs::master_at(opts.arrange_file.as_deref()), ..Opts::default() },
        layout: Layout::default(),
        clock: dots::Clock::default(),
        mode: Mode::Normal,
        prefix_pending: false,
        banner: None,
        check_tty: false,
        banner_ttl: Duration::from_secs(4),
        update_seen: None,
        hub: opts.hub.clone(),
        notifier: opts.notifier.clone(),
        sticky: false,
        restore: None,
        register: String::new(),
        scroll: HashMap::new(),
        pending: HashMap::new(),
        sized: Default::default(),
        drag: None,
        popup: None,
        quit: false,
        quit_all: true,
        restart: false,
        restart_window: false,
        can_restart: opts.can_restart,
        lost: None,
        info: HashMap::new(),
        info_at: Instant::now() - Duration::from_secs(10),
        board_focus: false,
        small_dash: false,
        cursor: None,
        reveal: false,
        dscroll: dashboard::Scroll::default(),
        model: dashboard::Model::default(),
        arranged: None,
        // (a first run in a narrow window stays the grid, also when it grows)
        first_board: opts.first_run && opts.restore_ui.is_none() && cterm::size().is_ok_and(|(w, _)| w >= dashboard::DASH_SPLIT_MIN),
        follow_ask: false,
        onboard: vec![],
        demo_rx: None,
        last_lines: HashMap::new(),
        projects: HashMap::new(),
        lines_at: Instant::now() - Duration::from_secs(10),
        items: ma_proto::BoardItems::default(),
        item_cards: vec![],
        items_seen: (u64::MAX, board::Now { date: String::new(), time: String::new() }),
        popup_box: Default::default(),
        box_scroll: 0,
        box_max: Default::default(),
        title: String::new(),
        input_tx: key_tx,
        column_visible,
        info_json,
        out: std::io::stdout(),
    };
    if let Some(st) = &opts_restore {
        if let Some(c) = st["column"].as_bool() {
            app.lopts.column = c;
        }
        if let Some(p) = st["master_pct"].as_u64() {
            app.lopts.master_pct = (p as u16).clamp(20, 80);
        }
        if let Some(p) = st["rows_pct"].as_u64() {
            app.lopts.rows_pct = (p as u16).clamp(20, 80);
        }
        let s = |k: &str| st[k].as_str().map(String::from);
        // `rail` is what a manifest of an older version calls the last focused worker
        let cursor = st["board"]["cursor"]["worker"].as_str().map(|n| (true, n.to_string())).or_else(|| st["board"]["cursor"]["item"].as_str().map(|i| (false, i.to_string())));
        app.restore = Some(Restore {
            focus: s("focus").filter(|n| n != "master"),
            zoom: s("zoom"),
            last_worker: s("last_worker").or_else(|| s("rail")),
            cursor,
            board_focus: st["board"]["focus"].as_bool().unwrap_or(false),
            since: Instant::now(),
        });
    }
    if let Some(n) = opts.notice {
        app.banner = Some((n, Instant::now()));
        app.sticky = true;
    }
    if let Some(msg) = opts.refusal {
        app.mode = Mode::Refusal(msg);
    }
    let started = Instant::now();
    let test_panic = std::env::var_os("MASTER_AGENT_TEST_PANIC").is_some(); // test hook: proves the terminal is restored after a panic
    if std::env::var_os("MASTER_AGENT_TEST_THREAD_PANIC").is_some() {
        // test hook: a thread other than the window's own panics while the window goes on
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(1500));
            panic!("MASTER_AGENT_TEST_THREAD_PANIC");
        });
    }
    let frame_gap = Duration::from_millis(16);
    let mut last_draw = Instant::now() - frame_gap;
    let mut dirty = true;
    let mut last_tick = Instant::now();
    let mut last_heal = Instant::now();
    // a screen that cannot be drawn ends the window the same way as a quit: its panes must not be left behind
    let mut failed: Option<std::io::Error> = None;
    while !app.quit && !STOP.load(Ordering::SeqCst) && !m.shutdown.load(Ordering::SeqCst) && !outertty::gone() {
        let wait = if dirty { frame_gap.saturating_sub(last_draw.elapsed()) } else if app.pending.is_empty() { Duration::from_millis(100) } else { Duration::from_millis(25) };
        select! {
            recv(in_rx) -> ev => { if let Ok(ev) = ev { app.on_event(ev); dirty = true; } else { break; } }
            recv(ui_rx) -> e => { if let Ok(e) = e { dirty |= app.on_ui(e); } }
            recv(cmd_rx) -> c => { if let Ok(c) = c { app.on_cmd(c); dirty = true; } }
            default(wait) => {}
        }
        while let Ok(ev) = in_rx.try_recv() {
            app.on_event(ev);
            dirty = true;
        }
        while let Ok(e) = ui_rx.try_recv() {
            dirty |= app.on_ui(e);
        }
        while let Ok(c) = cmd_rx.try_recv() {
            app.on_cmd(c);
            dirty = true;
        }
        if last_tick.elapsed() >= Duration::from_millis(100) {
            last_tick = Instant::now();
            if !app.sticky && app.banner.as_ref().map_or(false, |(_, t)| t.elapsed() > app.banner_ttl) {
                app.banner = None;
                dirty = true;
            }
            app.apply_restore();
            app.tick_restart_wait();
            dirty |= app.tick_accounts();
            dirty |= app.tick_demo();
            dirty |= app.tick_dots(started.elapsed());
            // headers and the status bar show state and age: keep them fresh (faster while a pane is not settled)
            let settled = app.info.values().all(|i| i.ui == "idle" || i.ui == "no claude" || i.dead);
            if !app.pending.is_empty() || app.info_at.elapsed() > Duration::from_millis(if settled { 1000 } else { 250 }) {
                dirty = true;
            }
        }
        // the outer terminal must still be raw (cheap: one tcgetattr): at once after a focus-in, a resize or a SIGCONT, else once a second
                if app.check_tty || CONT.swap(false, Ordering::SeqCst) || last_heal.elapsed() >= Duration::from_secs(1) {
            app.check_tty = false;
            last_heal = Instant::now();
            if let Some(back) = outertty::heal() {
                let why = back.join(" ");
                outertty::log_line(&format!("the outer terminal had left raw mode ({why}): raw mode put back"));
                let _ = enable_modes(&mut std::io::stdout(), &app.caps);
                // what the cooked terminal echoed is on the screen: wipe it and repaint everything (Terminal::clear would ask the terminal
                // where the cursor is and wait up to 2 s for the answer)
                let _ = execute!(std::io::stdout(), cterm::Clear(cterm::ClearType::All));
                terminal.swap_buffers();
                app.banner_long(format!("terminal had left raw mode ({why}): restored (see ui.log)"));
                dirty = true;
            }
        }
        if let Some(msg) = outertty::take_background_panic() {
            app.banner_long(msg);
            dirty = true;
        }
        if test_panic && started.elapsed() > Duration::from_millis(1500) {
            panic!("MASTER_AGENT_TEST_PANIC");
        }
        if dirty && last_draw.elapsed() >= frame_gap {
            app.refresh_info();
            let size = match terminal.size() {
                Ok(s) => s,
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            };
            app.relayout(Rect { x: 0, y: 0, width: size.width, height: size.height });
            let _ = execute!(std::io::stdout(), cterm::BeginSynchronizedUpdate);
            let drawn = terminal.draw(|f| {
                // the window may have been resized between size() and draw(): lay out for the buffer being drawn
                let area = f.area();
                if area.width != size.width || area.height != size.height {
                    app.relayout(area);
                }
                app.render(f)
            });
            if let Err(e) = drawn {
                failed = Some(e);
                break;
            }
            let _ = execute!(std::io::stdout(), cterm::EndSynchronizedUpdate);
            last_draw = Instant::now();
            dirty = false;
        }
    }
    app.close_popup(); // a quick look still open: its worker gets its own size back before the window lets go of it
    if app.restart_window && app.lost.is_none() {
        app.info_at = Instant::now() - Duration::from_secs(10);
        app.refresh_info();
        *m.ui_state.lock().unwrap() = Some(app.ui_state());
        // the daemon is not told: it keeps every pane; the caller runs this binary again and attaches to it. (Standalone, the panes are handed to
        // a daemon, and when that is refused the window goes on: it takes the event stream again.)
        m.return_events(ui_rx);
        return Ok(Exit::RestartWindow);
    }
    if app.restart && app.lost.is_none() {
        app.info_at = Instant::now() - Duration::from_secs(10);
        app.refresh_info();
        *m.ui_state.lock().unwrap() = Some(app.ui_state());
        // restart: the daemon is told (attach), or the caller ends the panes itself (standalone); nothing is ended here
        if let Some(remote) = m.remote() {
            remote.restart();
        }
        return Ok(Exit::Restart);
    }
    if let Some(remote) = m.remote() {
        // attached to a daemon: leaving is a detach; only quit (prefix q, y) ends the daemon and its panes
        if app.quit && app.quit_all && app.lost.is_none() {
            remote.shutdown();
        }
        return match (app.lost.take(), failed) {
            (Some(why), _) => Err(anyhow::anyhow!("{why}")),
            (None, Some(e)) if !outertty::gone() => Err(e.into()),
            _ => Ok(if app.quit_all { Exit::Quit } else { Exit::Detach }),
        };
    }
    // quit: no pane-ended events for what we end now; every pane gets SIGTERM at once (claude exits cleanly), then the process ends
    m.quitting(); // what is running is written down first (the "Resume the last work" state)
    m.shutdown.store(true, Ordering::SeqCst);
    let handles: Vec<_> = m.panes().into_iter().map(|p| std::thread::spawn(move || p.kill(true))).collect();
    for h in handles {
        let _ = h.join();
    }
    match failed {
        Some(e) if !outertty::gone() => Err(e.into()),
        _ => Ok(Exit::Quit),
    }
}

#[cfg(test)]
mod session_state_tests {
    use super::*;

    fn ended(status: Option<i64>, stopped: bool) -> Info {
        Info { dead: true, exit_status: status, stopped, ..Info::default() }
    }

    #[test]
    fn a_session_that_ended_well_is_done_and_the_others_that_ended_are_dead_in_the_bar_as_on_the_cards() {
        for (i, state, extra) in [
            (ended(Some(0), false), dots::State::Done, "(done)"),
            (ended(None, true), dots::State::Done, "(done)"), // stopped on purpose
            (ended(Some(1), false), dots::State::Dead, "(dead)"),
            (ended(None, false), dots::State::Dead, "(dead)"), // killed by a signal
        ] {
            assert_eq!((dot_state(&i), tab_extra(&i).as_str()), (state, extra), "dead {} status {:?} stopped {}", i.dead, i.exit_status, i.stopped);
        }
    }

    #[test]
    fn a_session_that_is_running_says_nothing_but_the_dialog_it_waits_at() {
        let at = |ui: &str| Info { ui: ui.into(), ..Info::default() };
        assert_eq!(tab_extra(&at("idle")), "");
        assert_eq!(tab_extra(&at("busy")), "");
        assert_eq!(tab_extra(&at("trust")), "(trust)");
        assert_eq!(tab_extra(&at("permission")), "(permission)");
    }
}

#[cfg(test)]
mod fullscreen_button_tests {
    use super::*;

    fn h(x: u16, w: u16) -> Rect {
        Rect { x, y: 3, width: w, height: 1 }
    }

    #[test]
    fn button_rect_is_the_right_end_of_the_header_8_wide() {
        let b = button_rect(h(89, 71)).unwrap();
        assert_eq!((b.x, b.y, b.width, b.height), (89 + 71 - 8, 3, 8, 1));
        assert_eq!(b.x + b.width, 89 + 71, "flush with the header's right edge");
    }

    #[test]
    fn button_rect_is_hidden_when_the_header_cannot_keep_its_text_next_to_it() {
        assert!(button_rect(h(0, BUTTON_MIN_HEADER)).is_some());
        assert!(button_rect(h(0, BUTTON_MIN_HEADER - 1)).is_none());
        assert!(button_rect(Rect { height: 0, ..h(0, 80) }).is_none());
    }

    #[test]
    fn button_label_names_the_next_state_and_both_labels_are_as_wide_as_the_button() {
        assert_eq!(button_label(false), "[ full ]");
        assert_eq!(button_label(true), "[ back ]");
        assert_eq!(button_label(false).len() as u16, BUTTON_W);
        assert_eq!(button_label(true).len() as u16, BUTTON_W);
    }
}

#[cfg(test)]
mod popup_geom_tests {
    use super::*;

    fn body(w: u16, h: u16) -> Rect {
        Rect { x: 0, y: 0, width: w, height: h }
    }

    #[test]
    fn the_box_is_centred_inside_the_body_at_every_size_and_its_buttons_sit_in_the_top_edge() {
        for (w, h) in [(80, 23), (120, 39), (200, 49), (60, 19), (36, 10)] {
            let g = popup_geom(body(w, h)).unwrap();
            let b = body(w, h);
            assert!(g.frame.x + g.frame.width <= b.width && g.frame.y + g.frame.height <= b.height, "{w}x{h}: {g:?}");
            assert_eq!(g.content, Rect { x: g.frame.x + 1, y: g.frame.y + 1, width: g.frame.width - 2, height: g.frame.height - 2 }, "{w}x{h}");
            assert!(g.frame.width <= b.width && g.frame.height <= b.height, "{w}x{h}: {g:?}");
            assert_eq!((g.full.y, g.close.y, g.full.width, g.close.width), (g.frame.y, g.frame.y, BUTTON_W, 5), "{w}x{h}");
            assert!(g.full.right() < g.close.x && g.close.right() < g.frame.right() - 1 && g.full.x > g.frame.x + 8, "{w}x{h}: both buttons inside the top edge, apart, with room for a title: {g:?}");
        }
    }

    /// (body, frame w x h): 70% of the body rounded, at least the floor (80 x 24), never more than the body; the frame is centred (the odd cell goes right / down).
    #[test]
    fn the_box_is_70_percent_of_the_body_with_a_floor_and_never_larger_than_the_body_and_has_no_other_cap() {
        for ((bw, bh), (w, h)) in [
            ((80, 24), (80, 24)),   // 70% is 56 x 17: the floor takes 80 x 24, the whole body
            ((100, 30), (80, 24)),  // 70 x 21: the floor
            ((120, 40), (84, 28)),
            ((190, 57), (133, 40)), // a big window: no 102 x 38 cap
            ((200, 50), (140, 35)),
            ((250, 70), (175, 49)),
            ((60, 19), (60, 19)),   // smaller than the floor: the body
            ((36, 10), (36, 10)),
            ((200, 20), (140, 20)), // each side on its own: wide enough, too short
            ((70, 50), (70, 35)),
            ((101, 33), (80, 24)),  // 70.7 -> 80 (floor), 23.1 -> 24 (floor)
            ((151, 41), (106, 29)), // 105.7 -> 106, 28.7 -> 29: rounded, not cut
        ] {
            let b = body(bw, bh);
            let g = popup_geom(b).unwrap();
            assert_eq!((g.frame.width, g.frame.height), (w, h), "{bw}x{bh}: {g:?}");
            assert_eq!((g.frame.x, g.frame.y), ((bw - w) / 2, (bh - h) / 2), "{bw}x{bh}: centred");
            assert_eq!(g.content, Rect { x: g.frame.x + 1, y: g.frame.y + 1, width: w - 2, height: h - 2 }, "{bw}x{bh}: the content is the frame minus its border");
            let off = Rect { x: 7, y: 3, ..b };
            let go = popup_geom(off).unwrap();
            assert_eq!((go.frame.x, go.frame.y), (7 + (bw - w) / 2, 3 + (bh - h) / 2), "{bw}x{bh}: a body that does not start at 0,0");
        }
    }

    #[test]
    fn a_body_too_small_for_a_frame_has_no_box_and_a_narrow_frame_keeps_its_title_instead_of_buttons() {
        assert!(popup_geom(body(3, 20)).is_none() && popup_geom(body(80, 2)).is_none());
        let g = popup_geom(body(20, 8)).unwrap();
        assert!(g.frame.width < 30 && g.full.width == 0 && g.close.width == 0, "{g:?}");
    }
}
