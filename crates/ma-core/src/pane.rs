use crate::config::{is_terminal_identity, Config};
use crate::detect::{self, Inputs, S1};
use crate::model_use;
use crate::picker;
use crate::question::{self, RowKind, MAX_ANSWER};
use crate::pty::{self, PtyCtl};
use crate::tap::{Frame, Remote, Tap};
use crate::screen::{text_with_scrollback, Screen, ScreenEvent, Vt100Screen};
use crate::UiEvent;
use crossbeam_channel::Sender;
use ma_proto::{code, Proc, SpawnReq, Ui};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A pane that was idle and now has no prompt on screen stays idle while its output is younger than this (a repaint), not "starting".
const REPAINT_HOLD_MS: u64 = 1000;

#[derive(Debug)]
pub struct ApiErr {
    pub code: &'static str,
    pub msg: String,
    /// a refusal over typed text that could not be kept: passing this back to [`Pane::send_discarding`] deletes that text and sends.
    /// It names one state of the input box.
    pub discard: Option<String>,
}

impl ApiErr {
    pub fn new(code: &'static str, msg: impl Into<String>) -> Self {
        ApiErr { code, msg: msg.into(), discard: None }
    }
}

/// Why a pane could not be frozen for a handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreezeStop {
    /// its reader did not park in time (busy, or stuck in a write its child does not read)
    Reader,
    /// a write into it is still going on (its child does not read its input)
    Writing,
}

struct InputState {
    /// a send (paste + Enter + ack wait) is in flight: user keys and query replies wait here
    sending: bool,
    pending: Vec<u8>,
}

pub struct PaneState {
    pub screen: Box<dyn Screen>,
    pub spec: SpawnReq,
    pub pid: u32,
    gen: u64,
    pub proc: Proc,
    pub exit_status: Option<i32>,
    /// when the child ended (None while it runs or before it ever ran)
    pub ended_at: Option<Instant>,
    pub last_output: Instant,
    pub last_send: Option<Instant>,
    pub s1: S1,
    pub hold: Option<String>,
    pub title: String,
    carry: Vec<u8>,
    /// the end of the output that the screen's parser has taken but not finished (an escape sequence or a UTF-8 character cut by a read): an attach hands
    /// it to the mirror after the snapshot, so the mirror's parser is in the same state when the rest arrives
    partial: Vec<u8>,
    ui_last: (Ui, Instant),
    pub stopped: bool,
    pub bell: bool,
    /// the question on the last complete frame, and since when it has been there
    asked: (Option<String>, Instant),
}

pub struct Pane {
    pub id: u32,
    pub name: String,
    cfg: Arc<Config>,
    tx: Sender<UiEvent>,
    pub st: Mutex<PaneState>,
    input: Mutex<InputState>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    ctl: Mutex<Option<Box<dyn PtyCtl>>>,
    /// daemon side: the attached UI's queue (lock order: st, then tap)
    tap: Mutex<Option<Arc<Tap>>>,
    /// daemon side: extra read-mostly viewers (the remote web page); any number, none of them cuts the attached UI off (lock order: st, tap, watchers)
    watchers: Mutex<Vec<Arc<Tap>>>,
    /// UI side: this pane lives in a daemon; keys and resizes go there, the screen is fed from its stream
    remote: Option<Arc<dyn Remote>>,
    /// the daemon's last state() and when it arrived (its ages are counted on from there)
    cached: Mutex<(Value, Instant)>,
    /// the pane's claude has an MCP connection to this window (set by the first whoami / tool call from a process of this pane)
    pub mcp: AtomicBool,
    /// parks the reader (a handoff of the master fd to another process)
    gate: Mutex<Option<Arc<crate::pty::Gate>>>,
    /// the pane was handed to another process: nothing is written to it from here any more
    handed: AtomicBool,
    /// a send is in flight (a copy of `InputState::sending` that can be read without waiting for a write that does not end)
    sending_now: AtomicBool,
    /// one message at a time: a second paste must not land in the box before the first one's Enter
    one_send: Mutex<()>,
    /// the window itself has claude's model menu open: that menu is nothing for anybody to answer
    switching: AtomicBool,
    /// the model and effort claude is on, as far as its transcript has been read (see [`Pane::model`])
    model: Mutex<model_use::Tracker>,
    /// the same for a Codex pane, from its rollout
    codex: Mutex<ma_agent::codex::history::Settings>,
    /// when this process started the child, unix ms; 0 for a child it took over
    born_ms: std::sync::atomic::AtomicU64,
    /// one answer or key press from away at a time: the look at the screen and the typing go together
    away: Mutex<()>,
    /// the question last answered from away, until the screen has moved on: a second answer to it (a double tap, another device) types nothing
    answered: Mutex<Option<(String, Instant)>>,
    /// how many times the person has typed into the pane, and when last
    typed: Mutex<(u64, Instant)>,
    /// what the last send has to tell its sender besides "sent"
    note: Mutex<Option<String>>,
}

/// A key the person typed this long ago is on the screen by now.
const KEYS_SETTLE: Duration = Duration::from_millis(200);

mod retype;

/// After this long the same question on screen may be answered again: the first Enter did not take.
const ANSWERED: Duration = Duration::from_secs(5);
/// How much of a typed answer is typed before the screen is read again: a field that has grown past the pane shows only its end, so
/// each piece must be seen while it is that end. The check reaches back `OVERLAP` characters into what was seen before.
const PIECE: usize = 120;
const OVERLAP: usize = 40;
/// Characters deleted before the screen is read again.
const ERASE: usize = crate::keys::MAX_KEYS;

/// What an attach needs of one pane.
pub struct Snap {
    pub info: Value,
    pub ansi: Vec<u8>,
}

fn child_env(cfg: &Config, spec: &SpawnReq, id: u32) -> std::collections::BTreeMap<String, String> {
    let mut env: std::collections::BTreeMap<String, String> =
        spec.env.iter().filter(|(k, _)| !is_terminal_identity(k) && k.as_str() != "MASTER_AGENT_TOKEN").map(|(k, v)| (k.clone(), v.clone())).collect();
    env.insert("TERM".into(), cfg.term.clone().unwrap_or_else(|| "xterm-256color".into()));
    if cfg.truecolor {
        env.insert("COLORTERM".into(), cfg.colorterm.clone().unwrap_or_else(|| "truecolor".into()));
    }
    if cfg.hyperlinks {
        env.entry("FORCE_HYPERLINK".into()).or_insert_with(|| "1".into());
    }
    // claude then marks where each frame begins and ends, so that half a dialog is never read as a question
    env.entry("CLAUDE_CODE_FORCE_SYNC_OUTPUT".into()).or_insert_with(|| "1".into());
    env.insert("MASTER_AGENT_PANE".into(), id.to_string());
    if let Some(s) = &cfg.sock {
        env.insert("MASTER_AGENT_SOCK".into(), s.display().to_string());
    }
    env
}

impl Pane {
    pub fn new(id: u32, spec: SpawnReq, cfg: Arc<Config>, tx: Sender<UiEvent>, tap: Option<Arc<Tap>>) -> Result<Arc<Pane>, ApiErr> {
        let pane = Pane::build(id, spec.clone(), cfg, tx, tap, None);
        if let Some(t) = pane.tap.lock().unwrap().as_ref() {
            let mut info = pane.info();
            info["ev"] = "added".into();
            t.send(Frame::Json(info));
        }
        pane.start(spec)?;
        Ok(pane)
    }

    /// The UI's copy of a daemon pane: no child, its screen starts from the snapshot.
    pub fn mirror(id: u32, name: &str, argv: Vec<String>, rows: u16, cols: u16, remote: Arc<dyn Remote>, cfg: Arc<Config>, tx: Sender<UiEvent>) -> Arc<Pane> {
        let spec = SpawnReq { name: name.to_string(), argv, rows: Some(rows), cols: Some(cols), ..SpawnReq::default() };
        Pane::build(id, spec, cfg, tx, None, Some(remote))
    }

    fn build(id: u32, spec: SpawnReq, cfg: Arc<Config>, tx: Sender<UiEvent>, tap: Option<Arc<Tap>>, remote: Option<Arc<dyn Remote>>) -> Arc<Pane> {
        let (rows, cols) = (spec.rows.unwrap_or(cfg.default_size.0), spec.cols.unwrap_or(cfg.default_size.1));
        Arc::new(Pane {
            id,
            name: spec.name.clone(),
            cfg: cfg.clone(),
            tx,
            st: Mutex::new(PaneState {
                screen: Box::new(Vt100Screen::new(rows, cols, cfg.scrollback)),
                spec: spec.clone(),
                pid: 0,
                gen: 0,
                proc: Proc::Dead,
                exit_status: None,
                ended_at: None,
                last_output: Instant::now(),
                last_send: None,
                s1: S1 { agent: spec.agent, ..S1::default() },
                hold: None,
                title: String::new(),
                carry: vec![],
                partial: vec![],
                ui_last: (Ui::Starting, Instant::now()),
                stopped: false,
                bell: false,
                asked: (None, Instant::now()),
            }),
            input: Mutex::new(InputState { sending: false, pending: vec![] }),
            one_send: Mutex::new(()),
            switching: AtomicBool::new(false),
            model: Mutex::default(),
            codex: Mutex::default(),
            born_ms: Default::default(),
            writer: Mutex::new(None),
            ctl: Mutex::new(None),
            tap: Mutex::new(tap),
            watchers: Mutex::new(vec![]),
            remote,
            cached: Mutex::new((json!({}), Instant::now())),
            mcp: AtomicBool::new(false),
            gate: Mutex::new(None),
            handed: AtomicBool::new(false),
            sending_now: AtomicBool::new(false),
            away: Mutex::new(()),
            answered: Mutex::new(None),
            typed: Mutex::new((0, Instant::now())),
            note: Mutex::new(None),
        })
    }

    pub fn info(&self) -> Value {
        let st = self.st.lock().unwrap();
        let (rows, cols) = st.screen.size();
        json!({"pane": self.id, "name": self.name, "argv": st.spec.argv, "rows": rows, "cols": cols})
    }

    /// Daemon: hand this pane to an attached UI. The snapshot and the tap are taken under one lock, so no byte is lost or doubled.
    pub fn attach(&self, tap: Arc<Tap>) -> Snap {
        let mut st = self.st.lock().unwrap();
        let (rows, cols) = st.screen.size();
        let mut ansi = st.screen.scrollback_ansi();
        ansi.extend(st.screen.state_ansi());
        ansi.extend_from_slice(&st.partial);
        let info = json!({"pane": self.id, "name": self.name, "argv": st.spec.argv, "rows": rows, "cols": cols});
        *self.tap.lock().unwrap() = Some(tap);
        Snap { info, ansi }
    }

    pub fn untap(&self) {
        *self.tap.lock().unwrap() = None;
    }

    /// Like [attach], but an extra viewer: the attached UI keeps its tap. Snapshot and registration happen under the screen lock.
    pub fn watch(&self, tap: Arc<Tap>) -> Snap {
        let mut st = self.st.lock().unwrap();
        let (rows, cols) = st.screen.size();
        let mut ansi = st.screen.scrollback_ansi();
        ansi.extend(st.screen.state_ansi());
        ansi.extend_from_slice(&st.partial);
        let info = json!({"pane": self.id, "name": self.name, "argv": st.spec.argv, "rows": rows, "cols": cols});
        self.watchers.lock().unwrap().push(tap);
        Snap { info, ansi }
    }

    pub fn unwatch(&self, tap: &Arc<Tap>) {
        self.watchers.lock().unwrap().retain(|t| !Arc::ptr_eq(t, tap));
    }

    /// Send one frame to every watcher; a watcher that is gone or too slow is dropped (it re-attaches and gets a fresh snapshot).
    fn watch_send(&self, mk: impl Fn() -> Frame) {
        let mut w = self.watchers.lock().unwrap();
        if !w.is_empty() {
            w.retain(|t| t.send(mk()));
        }
    }

    // ---- handoff to another process -----------------------------------------------------------------------------

    /// A message is being typed into the pane (a send is in flight).
    pub fn is_sending(&self) -> bool {
        self.sending_now.load(Ordering::SeqCst)
    }

    /// Park the reader and stop writing: from here on the master fd has no user in this process. Err: why not (the pane is left as it was,
    /// call `thaw`): its reader did not park in time (it sits in a write its child does not read), or a write is still going on.
    pub fn freeze(&self, timeout: Duration) -> Result<(), FreezeStop> {
        let end = Instant::now() + timeout;
        // A write in flight first, while the reader still runs: its child may have to print before it reads again (its output fills the pty
        // when nobody reads it), so parking the reader first could keep the write from ever ending.
        while self.writer.try_lock().is_err() {
            if Instant::now() >= end {
                return Err(FreezeStop::Writing);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let gate = self.gate.lock().unwrap().clone();
        if !gate.map_or(true, |g| g.pause(end.saturating_duration_since(Instant::now()).max(Duration::from_millis(500)))) {
            return Err(FreezeStop::Reader);
        }
        // a write that is in flight holds the writer: wait for it (its bytes must reach the child before the new owner writes), then close
        // the door while holding it, so no write can start after this
        loop {
            if let Ok(_w) = self.writer.try_lock() {
                self.handed.store(true, Ordering::SeqCst);
                return Ok(());
            }
            if Instant::now() >= end {
                return Err(FreezeStop::Writing);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Undo `freeze` (the handoff failed): the reader goes on where it stopped.
    pub fn thaw(&self) {
        self.handed.store(false, Ordering::SeqCst);
        if let Some(g) = self.gate.lock().unwrap().as_ref() {
            g.resume();
        }
    }

    /// The child is gone (its output ended) but the pane does not know yet: its waiter is still reading the status. A snapshot taken now would
    /// say "alive" for a child nobody can wait for any more, and the new owner could only report -1.
    pub fn end_not_recorded(&self) -> bool {
        let closed = self.gate.lock().unwrap().as_ref().is_some_and(|g| g.is_closed());
        closed && self.st.lock().unwrap().proc == Proc::Alive
    }

    /// The master fd of a running child (ours: a receiver gets its own copy).
    pub fn master_fd(&self) -> Option<std::os::fd::RawFd> {
        self.ctl.lock().unwrap().as_ref().and_then(|c| c.master_fd())
    }

    /// Everything another process needs to carry on with this pane. Call it after `freeze`.
    pub fn snapshot(&self, fd: Option<usize>) -> crate::handoff::PaneSnap {
        use crate::handoff::{b64, PaneSnap, S1Snap};
        let mut st = self.st.lock().unwrap();
        let (rows, cols) = st.screen.size();
        let mut ansi = st.screen.scrollback_ansi();
        ansi.extend(st.screen.state_ansi());
        ansi.extend_from_slice(&st.partial);
        let ms = |t: Instant| t.elapsed().as_millis() as u64;
        PaneSnap {
            id: self.id,
            spec: st.spec.clone(),
            pid: st.pid,
            alive: st.proc == Proc::Alive,
            exit_status: st.exit_status,
            ended_ms: st.ended_at.map(ms),
            rows,
            cols,
            ansi: b64(&ansi),
            partial: b64(&st.partial),
            carry: b64(&st.carry),
            quiet_ms: ms(st.last_output),
            since_send_ms: st.last_send.map(ms),
            ui: st.ui_last.0,
            ui_since_ms: ms(st.ui_last.1),
            s1: S1Snap::of(&st.s1),
            hold: st.hold.clone(),
            title: st.title.clone(),
            stopped: st.stopped,
            bell: st.bell,
            mcp: self.mcp.load(Ordering::SeqCst),
            fd,
        }
    }

    /// The other side of `snapshot`: this pane carries on with a child that runs already, behind `master`.
    pub fn adopt(snap: crate::handoff::PaneSnap, master: Option<std::os::fd::OwnedFd>, cfg: Arc<Config>, tx: Sender<UiEvent>) -> Result<Arc<Pane>, ApiErr> {
        use crate::handoff::{ago, unb64};
        let mut spec = snap.spec.clone();
        spec.rows = Some(snap.rows);
        spec.cols = Some(snap.cols);
        let pane = Pane::build(snap.id, spec, cfg.clone(), tx, None, None);
        {
            let mut st = pane.st.lock().unwrap();
            st.screen = Box::new(Vt100Screen::new(snap.rows, snap.cols, cfg.scrollback));
            st.screen.process(&unb64(&snap.ansi));
            st.screen.take_events();
            st.pid = snap.pid;
            st.gen = 1;
            st.proc = if snap.alive { Proc::Alive } else { Proc::Dead };
            st.exit_status = snap.exit_status;
            st.ended_at = snap.ended_ms.map(ago);
            st.last_output = ago(snap.quiet_ms);
            st.last_send = snap.since_send_ms.map(ago);
            st.ui_last = (snap.ui, ago(snap.ui_since_ms));
            st.s1 = S1 { agent: snap.spec.agent, ..snap.s1.clone().into_s1() };
            st.hold = snap.hold.clone();
            st.title = snap.title.clone();
            st.carry = unb64(&snap.carry);
            st.partial = unb64(&snap.partial);
            st.stopped = snap.stopped;
            st.bell = snap.bell;
        }
        pane.mcp.store(snap.mcp, Ordering::SeqCst);
        if snap.alive {
            let fd = master.ok_or_else(|| ApiErr::new(code::SPAWN_FAILED, format!("pane {}: no master fd came with it", snap.id)))?;
            let sp = pty::adopt(fd, snap.pid).map_err(|e| ApiErr::new(code::SPAWN_FAILED, e))?;
            *pane.writer.lock().unwrap() = Some(sp.writer);
            *pane.ctl.lock().unwrap() = Some(sp.ctl);
            pane.run(sp.reader, sp.waiter, sp.gate, 1);
        }
        Ok(pane)
    }

    // ---- UI side (mirror) --------------------------------------------------------------------------------------

    pub fn is_mirror(&self) -> bool {
        self.remote.is_some()
    }

    /// Bytes from the daemon: the screen only (the daemon answers the child's terminal queries).
    pub fn feed(&self, bytes: &[u8]) {
        let events = {
            let mut st = self.st.lock().unwrap();
            st.screen.process(bytes);
            st.last_output = Instant::now();
            let events = st.screen.take_events();
            for e in &events {
                match e {
                    ScreenEvent::Title(t) => st.title = t.clone(),
                    ScreenEvent::Bell => st.bell = true,
                    _ => {}
                }
            }
            events
        };
        self.moved_on();
        for e in events {
            let _ = self.tx.try_send(UiEvent::Screen(self.id, e));
        }
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    /// The daemon restarted the child: a fresh screen.
    pub fn reset_screen(&self, rows: u16, cols: u16) {
        self.st.lock().unwrap().screen = Box::new(Vt100Screen::new(rows, cols, self.cfg.scrollback));
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    /// The daemon's state() of this pane (what the header shows).
    pub fn apply_state(&self, v: &Value) {
        {
            let mut st = self.st.lock().unwrap();
            if let Ok(p) = serde_json::from_value::<Proc>(v["proc"].clone()) {
                st.proc = p;
            }
            st.exit_status = v["exit_status"].as_i64().map(|x| x as i32);
            st.pid = v["pid"].as_u64().unwrap_or(0) as u32;
            st.s1.transcript = v["transcript"].as_str().map(String::from);
            st.s1.agent = serde_json::from_value(v["agent"].clone()).unwrap_or_default();
            st.s1.agent_session = v["agent_session"].as_str().map(String::from);
            st.s1.session_id = v["session_id"].as_str().map(String::from);
        }
        *self.cached.lock().unwrap() = (v.clone(), Instant::now());
        // the daemon's word can make a screen that is already drawn a question
        self.moved_on();
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    /// (Re)start the child in this pane: fresh screen, fresh signals.
    pub fn start(self: &Arc<Self>, mut spec: SpawnReq) -> Result<(), ApiErr> {
        retype::editor_env(&mut spec, self.id);
        let (rows, cols) = (spec.rows.unwrap_or(self.cfg.default_size.0), spec.cols.unwrap_or(self.cfg.default_size.1));
        let env = child_env(&self.cfg, &spec, self.id);
        let born = model_use::unix_ms();
        let sp = pty::spawn(&spec.argv, &spec.cwd, &env, rows, cols).map_err(|e| ApiErr::new(code::SPAWN_FAILED, e))?;
        let gen;
        {
            let mut st = self.st.lock().unwrap();
            st.gen += 1;
            gen = st.gen;
            st.screen = Box::new(Vt100Screen::new(rows, cols, self.cfg.scrollback));
            st.spec = spec;
            st.pid = sp.pid;
            st.proc = Proc::Alive;
            st.exit_status = None;
            st.ended_at = None;
            st.last_output = Instant::now();
            st.last_send = None;
            st.s1 = S1 { agent: st.spec.agent, ..S1::default() };
            st.hold = None;
            st.carry.clear();
            st.stopped = false;
            st.ui_last = (Ui::Starting, Instant::now());
        }
        *self.model.lock().unwrap() = model_use::Tracker::default();
        *self.codex.lock().unwrap() = Default::default();
        self.born_ms.store(born, Ordering::SeqCst);
        if let Some(t) = self.tap.lock().unwrap().as_ref() {
            t.send(Frame::Json(json!({"ev": "reset", "pane": self.id, "rows": rows, "cols": cols})));
        }
        self.watch_send(|| Frame::Json(json!({"ev": "reset", "pane": self.id, "rows": rows, "cols": cols})));
        *self.writer.lock().unwrap() = Some(sp.writer);
        *self.ctl.lock().unwrap() = Some(sp.ctl);
        {
            let mut i = self.input.lock().unwrap();
            i.sending = false;
            self.sending_now.store(false, Ordering::SeqCst);
            i.pending.clear();
        }
        self.run(sp.reader, sp.waiter, sp.gate, gen);
        Ok(())
    }

    /// The threads of a running child: its output into the screen, its end into the pane's state.
    fn run(self: &Arc<Self>, reader: Box<dyn Read + Send>, waiter: Box<dyn FnOnce() -> i32 + Send>, gate: Arc<crate::pty::Gate>, gen: u64) {
        *self.gate.lock().unwrap() = Some(gate);
        let reader_done = Arc::new(AtomicBool::new(false));
        let (me, rd_done) = (self.clone(), reader_done.clone());
        let gate_end = self.gate.lock().unwrap().clone();
        let mut reader = reader;
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 16384];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                if !me.on_output(gen, &buf[..n]) {
                    break;
                }
            }
            rd_done.store(true, Ordering::SeqCst);
            // nobody reads this pane any more: a freeze has nothing to wait for (an ended pane is not a reason to refuse a handoff)
            if let Some(g) = gate_end {
                g.close();
            }
        });
        let me = self.clone();
        std::thread::spawn(move || {
            let status = waiter();
            let t = Instant::now();
            while !reader_done.load(Ordering::SeqCst) && t.elapsed() < Duration::from_millis(500) {
                std::thread::sleep(Duration::from_millis(10));
            }
            me.on_exit(gen, status);
        });
    }

    fn on_output(&self, gen: u64, data: &[u8]) -> bool {
        let mut replies = Vec::new();
        let events;
        {
            let mut st = self.st.lock().unwrap();
            if st.gen != gen {
                return false;
            }
            let mut carry = std::mem::take(&mut st.carry);
            let found = crate::responder::scan(&mut carry, data);
            st.carry = carry;
            let mut last = 0;
            for f in found {
                let end = f.end.min(data.len()).max(last);
                st.screen.process(&data[last..end]);
                last = end;
                if let Some(r) = crate::responder::reply(&f.seq, st.screen.cursor(), st.screen.size(), &self.cfg.colors.read().unwrap()) {
                    replies.push(r);
                }
            }
            st.screen.process(&data[last..]);
            let partial = std::mem::take(&mut st.partial);
            st.partial = unfinished_tail(partial, data);
            st.last_output = Instant::now();
            events = st.screen.take_events();
            for e in &events {
                match e {
                    ScreenEvent::Title(t) => st.title = t.clone(),
                    ScreenEvent::Bell => st.bell = true,
                    _ => {}
                }
            }
            let mut tap = self.tap.lock().unwrap();
            if let Some(t) = tap.as_ref() {
                if !t.send(Frame::Out(self.id, data.to_vec())) {
                    *tap = None;
                }
            }
            self.watch_send(|| Frame::Out(self.id, data.to_vec()));
        }
        self.moved_on();
        for r in replies {
            self.write_internal(&r);
        }
        for e in events {
            let _ = self.tx.try_send(UiEvent::Screen(self.id, e));
        }
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
        true
    }

    fn on_exit(&self, gen: u64, status: i32) {
        let (on_exit, stopped, name) = {
            let mut st = self.st.lock().unwrap();
            if st.gen != gen {
                return;
            }
            st.proc = Proc::Dead;
            st.exit_status = Some(status);
            st.ended_at = Some(Instant::now());
            (st.spec.on_exit.clone(), st.stopped, st.spec.name.clone())
        };
        if let Some(t) = self.tap.lock().unwrap().as_ref() {
            t.send(Frame::Json(json!({"ev": "exit", "pane": self.id, "status": status})));
        }
        self.watch_send(|| Frame::Json(json!({"ev": "exit", "pane": self.id, "status": status})));
        let _ = self.tx.try_send(UiEvent::Exit(self.id));
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
        if let (Some(argv), false) = (on_exit, stopped) {
            if let Some((prog, rest)) = argv.split_first() {
                let rest: Vec<String> = rest.iter().map(|a| a.replace("{status}", &status.to_string())).collect();
                let mut c = std::process::Command::new(prog);
                c.args(rest).env("MASTER_AGENT_PANE", self.id.to_string()).env("MASTER_AGENT_NAME", name);
                c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
                if let Ok(mut child) = c.spawn() {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
            }
        }
    }

    // ---- input -----------------------------------------------------------------------------------------------

    fn write_raw(&self, bytes: &[u8]) -> std::io::Result<()> {
        let mut w = self.writer.lock().unwrap();
        // (checked under the writer: `freeze` closes the door while it holds it)
        if self.handed.load(Ordering::SeqCst) {
            return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the pane was handed to another process"));
        }
        match w.as_mut() {
            Some(w) => {
                w.write_all(bytes)?;
                w.flush()
            }
            None => Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "no pty")),
        }
    }

    /// Bytes from the user's keyboard, or a reply to a terminal query: held while a send is in flight, then replayed.
    pub fn write_internal(&self, bytes: &[u8]) {
        if let Some(r) = &self.remote {
            r.input(self.id, bytes);
            return;
        }
        let mut i = self.input.lock().unwrap();
        if i.sending {
            i.pending.extend_from_slice(bytes);
        } else {
            let _ = self.write_raw(bytes);
        }
    }

    pub fn user_input(&self, bytes: &[u8]) {
        {
            let mut t = self.typed.lock().unwrap();
            *t = (t.0 + 1, Instant::now());
        }
        self.write_internal(bytes);
    }

    fn set_sending(&self, on: bool) {
        let mut i = self.input.lock().unwrap();
        i.sending = on;
        if on {
            self.sending_now.store(true, Ordering::SeqCst);
        }
        if !on && !i.pending.is_empty() {
            let p = std::mem::take(&mut i.pending);
            let _ = self.write_raw(&p);
        }
        // (after the flush: a freeze must not see the send as over while the keys held back are still to be written)
        if !on {
            self.sending_now.store(false, Ordering::SeqCst);
        }
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        {
            let mut st = self.st.lock().unwrap();
            if st.screen.size() == (rows, cols) {
                return;
            }
            st.screen.set_size(rows, cols);
        }
        if let Some(r) = &self.remote {
            r.resize(self.id, rows, cols);
        }
        if let Some(c) = self.ctl.lock().unwrap().as_ref() {
            c.resize(rows, cols);
        }
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    // ---- state -----------------------------------------------------------------------------------------------

    /// proc, ui and the raw signals. `dialog_title`: the question a pane in trust / dialog / held / permission waits on ("" otherwise).
    /// `ended_ms`: time since the child ended (null while it runs). In attach mode `signals.quiet_ms` and `ended_ms` keep counting
    /// between the daemon's pushes (a cached age would freeze for 250 ms and then jump).
    pub fn state(&self) -> Value {
        self.state_at(Instant::now())
    }

    /// `state` read at `now`: every age in it is measured to the same instant (the tests pass one of their own instead of sleeping).
    fn state_at(&self, now: Instant) -> Value {
        let age = |t: Instant| now.saturating_duration_since(t).as_millis() as u64;
        if self.remote.is_some() {
            let (mut v, at) = self.cached.lock().unwrap().clone();
            let since = age(at);
            // from this copy's own screen, which is what an answer is checked against
            let ask = shown(self.ask());
            if !ask.is_null() || v.get("ask").is_some() {
                v["ask"] = ask;
            }
            if let Some(q) = v["signals"]["quiet_ms"].as_u64() {
                v["signals"]["quiet_ms"] = (q + since).into();
            }
            if let Some(e) = v["ended_ms"].as_u64() {
                v["ended_ms"] = (e + since).into();
            }
            return v;
        }
        let mut st = self.st.lock().unwrap();
        let rows = st.screen.rows();
        let rules = detect::rules(st.s1.agent);
        let draft = detect::draft_of(st.s1.agent, &*st.screen);
        let quiet_ms = age(st.last_output);
        let v = detect::ui(
            &Inputs {
                rows: &rows,
                s1: &st.s1,
                quiet_ms,
                since_send_ms: st.last_send.map(age),
                draft,
            },
            &self.cfg.timing,
        );
        // "starting" means claude has not shown its prompt yet. A pane that was idle and now repaints (a resize or a zoom makes claude
        // redraw: the output resets quiet_ms and the input box may be gone for a moment) is not starting: keep idle until the output stops.
        let ui = if v.ui == Ui::Starting && st.ui_last.0 == Ui::Idle && quiet_ms < REPAINT_HOLD_MS { Ui::Idle } else { v.ui };
        // while the window drives the model menu the screen is not claude asking anything
        let switching = self.is_switching();
        let ui = if switching { st.ui_last.0 } else { ui };
        let draft = draft && !switching;
        if st.ui_last.0 != ui {
            st.ui_last = (ui, now);
        }
        let mut out = json!({
            "pane": self.id, "name": self.name, "proc": st.proc, "ui": ui, "size": [st.screen.size().0, st.screen.size().1],
            "since_ms": age(st.ui_last.1),
            "ask": shown(if switching { None } else { detect::ask(&rows, &st.s1) }),
            "dialog_title": rules.title(&rows, ui),
            "dialog_options": rules.options(&rows, ui).iter().map(|o| json!({"n": o.n, "text": o.text, "cursor": o.cursor})).collect::<Vec<_>>(),
            "ended_ms": st.ended_at.map(age),
            "exit_status": st.exit_status, "pid": st.pid,
            "session_id": st.s1.session_id, "transcript": st.s1.transcript,
            "draft": draft, "held": st.hold.is_some(), "title": st.title, "stopped": st.stopped,
            "work": detect::Work { cwd: if st.s1.work.cwd.is_empty() { st.spec.cwd.clone() } else { st.s1.work.cwd.clone() }, ..st.s1.work.clone() },
            "mcp": self.mcp.load(Ordering::SeqCst),
            "cloud": st.s1.cloud,
            "signals": {"s1_busy": st.s1.busy, "s3_busy": v.s3_busy, "prompt": v.prompt, "healed": v.healed,
                        "quiet_ms": quiet_ms,
                        "submits": st.s1.submits, "stops": st.s1.stops, "attention": st.s1.attention},
        });
        // only of a worker on an account of its own (absent: it runs on its master's)
        if let Some(name) = st.spec.env.get(crate::account::PANE_ENV) {
            out["account"] = name.as_str().into();
        }
        // the worker rule it was started by, when one matched
        if let Some(rule) = st.spec.env.get(crate::account::RULE_ENV).filter(|r| !r.is_empty()) {
            out["rule"] = rule.as_str().into();
        }
        // (absent for Claude Code: what older readers have always seen)
        if !st.s1.agent.is_claude() {
            out["agent"] = st.s1.agent.as_str().into();
            out["agent_session"] = st.s1.agent_session.clone().into();
            // what the rollout last said (read by [`Pane::model`]), else what it was started with
            let said = self.codex.lock().unwrap().last().map(|s| s.2);
            out["mode"] = said.unwrap_or_else(|| ma_agent::codex::launch::mode_of(&st.spec.argv)).name().into();
        }
        out
    }

    /// The prompt claude suggests in its input box (see [`detect::suggestion_shown`]), from a finished frame only.
    pub fn suggestion(&self) -> Option<String> {
        let st = self.st.lock().unwrap();
        (st.proc == Proc::Alive && st.s1.agent.is_claude() && !st.screen.drawing()).then(|| detect::suggestion_shown(&*st.screen)).flatten()
    }

    /// Which agent runs here.
    pub fn agent(&self) -> ma_proto::AgentKind {
        self.st.lock().unwrap().s1.agent
    }

    /// The model and effort this pane's claude is on, read from its transcript; `None` while that has not said, or with no claude.
    pub fn model(&self) -> Option<Value> {
        if !self.agent().is_claude() {
            return self.codex_model();
        }
        let (path, pid, argv, env) = {
            let st = self.st.lock().unwrap();
            if st.proc != Proc::Alive {
                return None;
            }
            (st.s1.transcript.clone()?, st.pid, st.spec.argv.clone(), st.spec.env.clone())
        };
        let resumed = model_use::resumed_session(&argv, &env);
        let born = || match self.born_ms.load(Ordering::SeqCst) {
            0 => model_use::born_ms(pid),
            ms => ms,
        };
        self.model.lock().unwrap().read(path.as_ref(), born, resumed).map(model_use::Model::json)
    }

    /// The model, effort and permission mode of a Codex pane: what its rollout last said, else the mode it was started with.
    fn codex_model(&self) -> Option<Value> {
        let (path, pid, argv) = {
            let st = self.st.lock().unwrap();
            if st.proc != Proc::Alive {
                return None;
            }
            (st.s1.transcript.clone(), st.pid, st.spec.argv.clone())
        };
        // a resumed session's rollout also says what its earlier runs ran with
        let born = match self.born_ms.load(Ordering::SeqCst) {
            0 if argv.iter().any(|a| a == "resume") => {
                let at = model_use::born_ms(pid);
                self.born_ms.store(at, Ordering::SeqCst);
                at
            }
            at => at,
        };
        let said = path.and_then(|p| self.codex.lock().unwrap().read(p.as_ref(), born));
        Some(match said {
            Some((model, effort, mode)) => json!({"id": model, "name": model, "effort": effort, "mode": mode.name()}),
            None => json!({"mode": ma_agent::codex::launch::mode_of(&argv).name()}),
        })
    }

    /// The window has just set this through claude's menu: [`Pane::model`] says so until the transcript says otherwise.
    pub fn chose_model(&self, model: model_use::Model) {
        self.model.lock().unwrap().chose(model);
    }

    /// The model menu is open because the window is changing the model (see [`Pane::switch_model`]).
    pub fn is_switching(&self) -> bool {
        self.switching.load(Ordering::SeqCst)
    }

    pub fn screen_text(&self, lines: usize, scrollback: bool) -> Vec<String> {
        let mut st = self.st.lock().unwrap();
        let mut rows = if scrollback { text_with_scrollback(&mut *st.screen, lines.max(1)) } else { st.screen.rows() };
        while rows.last().map_or(false, |r| r.is_empty()) {
            rows.pop();
        }
        let n = rows.len();
        rows.split_off(n.saturating_sub(lines))
    }

    pub fn on_hook(&self, event: &str, payload: &Value) {
        self.st.lock().unwrap().s1.on_hook(event, payload);
        // a hook alone can make a screen that is already drawn a question
        self.moved_on();
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    /// The environment the pane's child was started with.
    pub fn env(&self) -> std::collections::BTreeMap<String, String> {
        self.st.lock().unwrap().spec.env.clone()
    }

    /// Where the pane was started: its folder and the Claude config folder it was given ("" env: none).
    pub fn launch(&self) -> (std::path::PathBuf, Option<std::path::PathBuf>) {
        let (cwd, env, pid) = {
            let st = self.st.lock().unwrap();
            (st.spec.cwd.clone(), st.spec.env.get("CLAUDE_CONFIG_DIR").cloned(), st.pid)
        };
        let dir = env.or_else(|| crate::procenv::proc_env_var(pid, "CLAUDE_CONFIG_DIR").flatten()).filter(|d| !d.is_empty());
        (cwd.into(), dir.map(Into::into))
    }

    pub fn hold(&self, text: String) {
        self.st.lock().unwrap().hold = Some(text);
    }

    // ---- keys ------------------------------------------------------------------------------------------------

    /// Type named keys (see [`crate::keys`]) without an Enter of their own, encoded for the keyboard mode the pane's program asked for.
    /// Refuses a pane that is not running, and any entry that cannot be typed (then nothing is typed). Returns the bytes written.
    /// Whether the pane may be typed into (a dialog needs the user's word) is the caller's rule, as for `send`.
    pub fn send_keys(&self, keys: &[String]) -> Result<usize, ApiErr> {
        let bytes = {
            let st = self.st.lock().unwrap();
            if st.proc != Proc::Alive {
                return Err(ApiErr::new(code::DEAD, format!("pane {} is not running", self.id)));
            }
            crate::keys::encode(keys, &st.screen.modes()).map_err(|e| ApiErr::new(code::BAD_REQUEST, e))?
        };
        self.write_internal(&bytes);
        Ok(bytes.len())
    }

    /// The question the pane waits on, with an identity of its content; None when it waits for nothing.
    pub fn ask(&self) -> Option<detect::Ask> {
        // a window's copy of a daemon's pane gets no hooks: the daemon's word says that a question without a title line is up
        let told = self.remote.is_some() && self.cached.lock().unwrap().0["ui"] == "dialog";
        let st = self.st.lock().unwrap();
        if st.proc != Proc::Alive {
            return None;
        }
        let rows = st.screen.rows();
        let agent = st.s1.agent;
        detect::ask(&rows, &st.s1).or_else(|| (told && !detect::rules(agent).input_box(&rows)).then(|| detect::ask_for(agent, &rows, Ui::Dialog)))
    }

    /// Whether somebody away from the screen may act on the question `id`: it is what the screen asks, the frame is complete, and it has
    /// stood for `question_settle_ms`. A dialog arrives in pieces, and the first of them can read like a whole question that it is not
    /// (the line saying it is cut off comes after the choices).
    pub fn settled(&self, id: &str) -> bool {
        let now = self.note_question();
        let st = self.st.lock().unwrap();
        now.as_deref() == Some(id) && st.asked.1.elapsed() >= Duration::from_millis(self.cfg.question_settle_ms)
    }

    /// Note since when the screen asks what it asks. None: nothing, or a frame that is not finished (which is no change yet).
    fn note_question(&self) -> Option<String> {
        let now = self.ask().map(|a| a.id);
        let mut st = self.st.lock().unwrap();
        if st.screen.drawing() {
            return None;
        }
        if st.asked.0 != now {
            st.asked = (now.clone(), Instant::now());
        }
        now
    }

    /// The guard of everything that types on behalf of somebody who is not at this screen: `seen` is the id of the question they were shown
    /// (None: they were shown none). Refused when the screen asks anything else by now, and then nothing may be typed.
    fn check_seen(&self, seen: Option<&str>) -> Result<Option<detect::Ask>, ApiErr> {
        if self.st.lock().unwrap().proc != Proc::Alive {
            return Err(ApiErr::new(code::DEAD, format!("pane {} is not running", self.id)));
        }
        let ask = self.ask();
        if ask.as_ref().map(|a| a.id.as_str()) != seen {
            return Err(changed());
        }
        if ask.as_ref().is_some_and(|a| !self.settled(&a.id)) {
            return Err(ApiErr::new(code::BUSY, "the question is still being drawn: try again"));
        }
        // keys are held back while a message is being typed, and would reach a later screen
        if ask.is_some() && self.is_sending() {
            return Err(ApiErr::new(code::BUSY, "a message is being typed into the pane: try again"));
        }
        Ok(ask)
    }

    /// Answer the question with identity `id` by moving the highlight to its choice `choice` and pressing Enter (arrows work whether or
    /// not the dialog takes digits). Another command under the same title and choices is another question: nothing is typed. Returns how
    /// many keys were sent.
    pub fn answer_ask(&self, id: &str, choice: usize) -> Result<usize, ApiErr> {
        self.answer_ask_with(id, choice, None)
    }

    /// [`Pane::answer_ask`] for a form of claude's question tool: its "Cancel" row is Esc, and its text field takes `text` (without one
    /// only the highlight goes there: an Enter on an empty field answers nothing; an empty one takes out what the field holds). A text
    /// longer than the field may take is refused before a key is typed: never a part of it.
    pub fn answer_ask_with(&self, id: &str, choice: usize, text: Option<&str>) -> Result<usize, ApiErr> {
        let _one = self.away.lock().unwrap();
        let ask = self.check_seen(Some(id))?.ok_or_else(changed)?;
        let form = ask.form.as_ref();
        let kind = form.and_then(|f| f.rows.get(choice)).map(|r| r.kind);
        let text = text.filter(|_| kind == Some(RowKind::Other)).map(one_line);
        let max = form.map(|f| f.max).filter(|m| *m > 0).unwrap_or(MAX_ANSWER);
        if text.as_ref().is_some_and(|t| t.chars().count() > max) {
            return Err(ApiErr::new(code::BAD_REQUEST, format!("the answer is too long: at most {max} characters here. Nothing was typed")));
        }
        if kind == Some(RowKind::Cancel) {
            return self.send_keys(&["Esc".to_string()]);
        }
        let (Some(_), Some(at)) = (ask.options.get(choice), ask.options.iter().position(|o| o.cursor)) else { return Err(changed()) };
        let mut keys: Vec<String> = vec![(if choice > at { "Down" } else { "Up" }).to_string(); choice.abs_diff(at)];
        if kind == Some(RowKind::Other) {
            let moved = if keys.is_empty() { 0 } else { self.send_keys(&keys)? };
            // nothing to type, and nothing to take out
            let held = form.is_some_and(|f| !f.text.is_empty() || f.rows[choice].on);
            let Some(text) = text.filter(|t| !t.is_empty() || held) else { return Ok(moved) };
            return self.type_answer(&ask, choice, &text).map(|n| moved + n);
        }
        keys.push("Enter".into());
        self.confirm(&ask.id, &keys)
    }

    /// Put `text` in the form's text field, where the highlight was just sent. Every step waits for the screen to show the one before it:
    /// typed anywhere else, the words would choose by their digits, or go to claude as a message.
    fn type_answer(&self, ask: &detect::Ask, row: usize, text: &str) -> Result<usize, ApiErr> {
        let lost = || ApiErr::new(code::BUSY, "the answer could not be typed: look at the question again");
        let input = self.st.lock().unwrap().s1.question.clone();
        let same = |f: &question::Form| ask.form.as_ref().is_some_and(|a| a.question == f.question && a.at == f.at);
        // the highlight is on the field: the form says so, or the field has grown past the pane and only its end is left to read
        let on_field = |rows: &[String]| match question::read(rows, input.as_ref()) {
            Some(r) => (same(&r.form) && r.form.rows.get(row).is_some_and(|x| x.cursor && x.kind == RowKind::Other))
                .then(|| Field::Form { text: question::bare(&r.form.text), whole: r.whole }),
            None => question::field_tail(rows).map(Field::End),
        };
        let mut field = self.until(&on_field).ok_or_else(lost)?;
        let mut sent = 0;
        if !field.empty() {
            (field, sent) = self.erase(&on_field).ok_or_else(lost)?;
        }
        if text.is_empty() {
            return Ok(sent);
        }
        let chars: Vec<char> = text.chars().collect();
        let mut typed = String::new();
        for piece in chars.chunks(PIECE) {
            let piece: String = piece.iter().collect();
            typed.push_str(&piece);
            self.write_internal(piece.as_bytes());
            sent += piece.len();
            let (want, reach) = (question::bare(&typed), question::bare(&piece).chars().count() + OVERLAP);
            let Some(seen) = self.until(|rows| on_field(rows).filter(|f| f.holds(&want, reach))) else {
                // a part of an answer is not left in the box, where an Enter on the Mac would send it
                let _ = self.erase(&on_field);
                return Err(lost());
            };
            field = seen;
        }
        if ask.form.as_ref().is_some_and(|f| f.multi) {
            // a multiple choice ticks what is typed and is sent by its "Next" or "Submit" row, so the form must go on reading
            if !matches!(field, Field::Form { whole: true, .. }) {
                let _ = self.erase(&on_field);
                return Err(ApiErr::new(code::BAD_REQUEST, "the answer is too long for the pane on the Mac: nothing was added"));
            }
        } else {
            sent += self.send_keys(&["Enter".to_string()])?;
        }
        Ok(sent)
    }

    /// Take out all that stands in the text field the highlight is on, however much of it the pane shows. None: it would not go.
    fn erase(&self, on_field: &impl Fn(&[String]) -> Option<Field>) -> Option<(Field, usize)> {
        // the caret can be anywhere: to the end of the text, then back over it
        let mut sent = self.send_keys(&["C-e".to_string()]).ok()?;
        // (far past the longest answer taken from a device: somebody at the Mac may have typed more)
        for _ in 0..10 * MAX_ANSWER / ERASE {
            let before = self.st.lock().unwrap().screen.rows();
            on_field(&before)?;
            sent += self.send_keys(&vec!["Backspace".to_string(); ERASE]).ok()?;
            let now = self.until(|rows| on_field(rows).filter(|f| f.empty() || rows != before.as_slice()))?;
            if now.empty() {
                return Some((now, sent));
            }
        }
        None
    }

    /// Type keys that confirm the question `id`, once.
    fn confirm(&self, id: &str, keys: &[String]) -> Result<usize, ApiErr> {
        {
            let mut done = self.answered.lock().unwrap();
            if done.as_ref().is_some_and(|(a, t)| a == id && t.elapsed() < ANSWERED) {
                return Err(ApiErr::new(code::DIALOG, "this question was already answered"));
            }
            // before the keys: the screen they change is what forgets it
            *done = Some((id.to_string(), Instant::now()));
        }
        self.send_keys(keys).inspect_err(|_| *self.answered.lock().unwrap() = None)
    }

    /// The screen changed: an answered question that gave way to the input box or to another question is forgotten.
    fn moved_on(&self) {
        note_screen(&mut self.st.lock().unwrap());
        let now = self.note_question();
        if self.answered.lock().unwrap().is_none() || self.st.lock().unwrap().screen.drawing() {
            return;
        }
        let back = self.input_box();
        let mut done = self.answered.lock().unwrap();
        if done.as_ref().is_some_and(|(id, _)| back || now.as_ref().is_some_and(|n| n != id)) {
            *done = None;
        }
    }

    /// claude's input box is on screen (a dialog, a question or a menu takes its place).
    pub fn input_box(&self) -> bool {
        let st = self.st.lock().unwrap();
        detect::rules(st.s1.agent).input_box(&st.screen.rows())
    }

    /// A typed, unsent text is in the input box.
    fn draft_up(&self) -> bool {
        let st = self.st.lock().unwrap();
        detect::draft_of(st.s1.agent, &*st.screen)
    }

    /// [`Pane::send_keys`] for somebody who is not at this screen (see [`Pane::check_seen`]).
    pub fn send_keys_seen(&self, seen: Option<&str>, keys: &[String]) -> Result<usize, ApiErr> {
        let _one = self.away.lock().unwrap();
        match self.check_seen(seen)? {
            Some(ask) if keys.iter().any(|k| k == "Enter") => self.confirm(&ask.id, keys),
            _ => self.send_keys(keys),
        }
    }

    /// [`Pane::user_input`] for somebody who is not at this screen (see [`Pane::check_seen`]).
    pub fn input_seen(&self, seen: Option<&str>, bytes: &[u8]) -> Result<(), ApiErr> {
        self.check_seen(seen)?;
        self.user_input(bytes);
        Ok(())
    }

    // ---- model -----------------------------------------------------------------------------------------------

    /// Change what this session runs on through claude's own `/model` menu, **for this session only**: `/model <name>`, and Enter on
    /// a row, would save the choice as the default of every new session, so Enter is pressed only on "More models" and on the "Yes"
    /// of the question claude asks afterwards. `row`: the model's name as the menu lists it. Every key is typed only once the
    /// screen shows what it is for; a dialog, a question or typed text on the Mac refuses it, as they refuse a message.
    /// The effort the menu showed when the choice was made (`None`: the model has none).
    pub fn switch_model(&self, row: &str, effort: Option<&str>) -> Result<Option<String>, ApiErr> {
        let _one = self.one_send.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let s = self.state();
        if s["proc"] != json!(Proc::Alive) {
            return Err(ApiErr::new(code::DEAD, format!("pane {} is not running", self.id)));
        }
        if !ma_agent::caps(self.agent()).model_menu {
            return Err(ApiErr::new(code::BAD_REQUEST, "the window does not change a Codex session's model: type /model in its pane"));
        }
        let ui: Ui = serde_json::from_value(s["ui"].clone()).unwrap_or(Ui::Starting);
        if ui == Ui::Starting {
            return Err(ApiErr::new(code::BUSY, "claude is still starting"));
        }
        if matches!(ui, Ui::Trust | Ui::Dialog | Ui::Permission | Ui::Held) || !self.input_box() {
            return Err(ApiErr::new(code::DIALOG, "the pane is asking something: answer it first"));
        }
        if s["draft"] == json!(true) {
            return Err(ApiErr::new(code::DRAFT, "the input box holds a typed draft"));
        }
        self.switching.store(true, Ordering::SeqCst);
        self.set_sending(true);
        let r = self.drive_menu(row, effort);
        if r.is_err() {
            // Esc only while the menu is what is on screen: anywhere else it would interrupt the turn
            for _ in 0..3 {
                if self.screen_says(|s| picker::picker(&s.rows()).is_none() && picker::confirm(&s.rows()).is_none()) {
                    break;
                }
                let _ = self.write_raw(b"\x1b");
                std::thread::sleep(Duration::from_millis(300));
            }
        }
        self.set_sending(false);
        self.switching.store(false, Ordering::SeqCst);
        r
    }

    /// Wait (a few seconds at most) until `f` says something about the screen.
    fn until<T>(&self, f: impl Fn(&[String]) -> Option<T>) -> Option<T> {
        let end = Instant::now() + Duration::from_millis(3000);
        loop {
            let rows = self.st.lock().unwrap().screen.rows();
            if let Some(v) = f(&rows) {
                return Some(v);
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn drive_menu(&self, row: &str, effort: Option<&str>) -> Result<Option<String>, ApiErr> {
        let io = |e: std::io::Error| ApiErr::new(code::DEAD, format!("write failed: {e}"));
        let lost = || ApiErr::new(code::NOT_SUBMITTED, "the model menu did not answer as expected: nothing was changed");
        let press = |name: &str| {
            let modes = self.st.lock().unwrap().screen.modes();
            let bytes = crate::keys::encode(&[name.to_string()], &modes).map_err(|e| ApiErr::new(code::BAD_REQUEST, e))?;
            self.write_raw(&bytes).map_err(io)
        };
        // a key inside the menu, and the menu as it is once it has taken it
        let step = |name: &str, seen: &picker::Picker| {
            press(name)?;
            self.until(|r| picker::picker(r).filter(|p| p != seen)).ok_or_else(lost)
        };

        if self.st.lock().unwrap().screen.modes().bracketed_paste {
            self.write_raw(b"\x1b[200~/model\x1b[201~").map_err(io)?;
        } else {
            self.write_raw(b"/model").map_err(io)?;
        }
        std::thread::sleep(Duration::from_millis(self.cfg.paste_pause_ms));
        if !self.input_box() {
            return Err(ApiErr::new(code::DIALOG, "a question opened while the command was typed: nothing was confirmed"));
        }
        // (no `last_send`: the command starts no turn, and the pane must not read as working for it)
        press("Enter")?;
        let Some(mut menu) = self.until(picker::picker) else {
            // the command is still in the box: take it out, it would block every later message
            if self.screen_says(|s| detect::box_line(&s.rows()) == Some("/model")) {
                for _ in 0.."/model".len() {
                    press("Backspace")?;
                }
            }
            return Err(lost());
        };

        let is = |r: &picker::Row| r.kind == picker::Kind::Model && r.name == row;
        for _ in 0..80 {
            let at = menu.rows.iter().position(|r| r.cursor).ok_or_else(lost)?;
            if is(&menu.rows[at]) {
                break;
            }
            let more = menu.rows.iter().position(|r| r.kind == picker::Kind::More(false));
            let to = match menu.rows.iter().position(is).or(more) {
                Some(to) => to,
                None => return Err(ApiErr::new(code::BAD_REQUEST, format!("the menu on the Mac does not offer {row}"))),
            };
            menu = step(if to > at { "Down" } else if to < at { "Up" } else { "Enter" }, &menu)?;
        }
        if !menu.rows.iter().any(|r| r.cursor && is(r)) {
            return Err(lost());
        }

        if let Some(want) = effort {
            let level = |e: &str| picker::EFFORTS.iter().position(|x| *x == e);
            for _ in 0..picker::EFFORTS.len() * 2 {
                let have = menu.effort.as_deref().and_then(level).ok_or_else(|| ApiErr::new(code::BAD_REQUEST, format!("{row} has no effort levels")))?;
                let want = level(want).ok_or_else(|| ApiErr::new(code::BAD_REQUEST, format!("no effort level {want}")))?;
                if have == want {
                    break;
                }
                menu = step(if want > have { "Right" } else { "Left" }, &menu)?;
            }
            if menu.effort.as_deref() != Some(want) {
                return Err(ApiErr::new(code::BAD_REQUEST, format!("{row} does not offer {want} effort")));
            }
        }

        let key = menu.session_key.filter(|k| k.len() == 1).ok_or_else(|| ApiErr::new(code::BAD_REQUEST, "this claude has no \"this session only\" key in its model menu: change it on the Mac"))?;
        self.write_raw(key.as_bytes()).map_err(io)?;
        // the menu closes; in a conversation with a cache claude asks first whether to read it all again
        let asked = self.until(|r| picker::confirm(r).map(Some).or_else(|| picker::picker(r).is_none().then_some(None))).ok_or_else(lost)?;
        let asked = asked.or_else(|| {
            std::thread::sleep(Duration::from_millis(250));
            picker::confirm(&self.st.lock().unwrap().screen.rows())
        });
        match asked {
            None => {}
            Some(false) => return Err(lost()),
            Some(true) => {
                press("Enter")?;
                self.until(|r| picker::confirm(r).is_none().then_some(())).ok_or_else(lost)?;
            }
        }
        Ok(menu.effort)
    }

    // ---- send ------------------------------------------------------------------------------------------------

    /// Put `text` into the input box and leave it there, unsent (a sample the window offers). Refused, with nothing typed, when the pane
    /// cannot take it: not running, a dialog, typed text in the box, or a message on its way in. Never waits for one.
    pub fn offer(&self, text: &str) -> Result<(), ApiErr> {
        let Ok(_one) = self.one_send.try_lock() else { return Err(ApiErr::new(code::BUSY, "a message is being typed into the pane: try again")) };
        self.holding_keys(|| {
            let s = self.state();
            if s["proc"] != json!(Proc::Alive) {
                return Err(ApiErr::new(code::DEAD, format!("pane {} is not running", self.id)));
            }
            if self.at_home() {
                return Err(no_claude(self.id));
            }
            let ui: Ui = serde_json::from_value(s["ui"].clone()).unwrap_or(Ui::Starting);
            if matches!(ui, Ui::Trust | Ui::Dialog | Ui::Permission | Ui::Held) || !self.input_box() {
                return Err(ApiErr::new(code::DIALOG, "it is not at its input box"));
            }
            if s["draft"] == json!(true) {
                return Err(ApiErr::new(code::DRAFT, "the input box holds a typed draft"));
            }
            let bytes = if self.st.lock().unwrap().screen.modes().bracketed_paste { format!("\x1b[200~{text}\x1b[201~") } else { text.to_string() };
            match &self.remote {
                Some(r) => r.input(self.id, bytes.as_bytes()),
                None => self.write_raw(bytes.as_bytes()).map_err(|e| ApiErr::new(code::DEAD, format!("write failed: {e}")))?,
            }
            // as if typed: the next reader of the box waits until it is on the screen
            let mut t = self.typed.lock().unwrap();
            *t = (t.0 + 1, Instant::now());
            Ok(())
        })
    }

    /// Type one message (bracketed paste, pause, Enter) and wait for proof that the turn started.
    /// Refuses (never types) when the pane is dead, shows a dialog, is busy (unless queue), or holds a typed draft.
    pub fn send(&self, text: &str, queue: bool, force: bool) -> Result<&'static str, ApiErr> {
        let _one = self.one_send.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.holding_keys(|| {
            // an agent with no stash of its own: its draft is taken out and typed back around the message
            if !force && !ma_agent::caps(self.agent()).prompt_stash && self.draft_in_the_way(queue) {
                return self.send_retyped(text, queue);
            }
            self.send_checked(text, queue, force, false)
        })
    }

    /// The box holds typed text, and nothing else stands against a send.
    fn draft_in_the_way(&self, queue: bool) -> bool {
        let s = self.state();
        let ui: Ui = serde_json::from_value(s["ui"].clone()).unwrap_or(Ui::Starting);
        // every other refusal (dead, dialog, busy) is `send_checked`'s, and comes before the box is touched
        let refuses = matches!(ui, Ui::Trust | Ui::Dialog | Ui::Permission | Ui::Held) || (ui == Ui::Busy && !queue);
        s["draft"] == json!(true) && s["proc"] == json!(Proc::Alive) && !refuses
    }

    /// What the last send has to tell its sender, once.
    pub fn take_note(&self) -> Option<String> {
        self.note.lock().unwrap().take()
    }

    /// Run `f` with the person's keys held back: they are replayed when it is done.
    fn holding_keys<T>(&self, f: impl FnOnce() -> T) -> T {
        self.set_sending(true);
        // a key typed a moment ago may not be on the screen yet, and the box must be read as it is
        let since = self.typed.lock().unwrap().1.elapsed();
        if let Some(rest) = KEYS_SETTLE.checked_sub(since) {
            std::thread::sleep(rest);
        }
        let r = f();
        self.set_sending(false);
        r
    }

    /// `around_stash`: a prompt of the person's is stashed and comes back the moment this one is submitted.
    fn send_checked(&self, text: &str, queue: bool, force: bool, around_stash: bool) -> Result<&'static str, ApiErr> {
        let s = self.state();
        if s["proc"] != json!(Proc::Alive) {
            return Err(ApiErr::new(code::DEAD, format!("pane {} is not running", self.id)));
        }
        // there is no claude to read it, and the Enter after it would run the highlighted command: a claude nobody asked for
        if self.at_home() {
            return Err(no_claude(self.id));
        }
        let ui: Ui = serde_json::from_value(s["ui"].clone()).unwrap_or(Ui::Starting);
        if !force {
            if matches!(ui, Ui::Trust | Ui::Dialog | Ui::Permission | Ui::Held) {
                return Err(ApiErr::new(code::DIALOG, format!("{}", s["ui"].as_str().unwrap_or("dialog"))));
            }
            if ui == Ui::Busy && !queue {
                return Err(ApiErr::new(code::BUSY, "the pane is working"));
            }
            if s["draft"] == json!(true) {
                return Err(ApiErr::new(code::DRAFT, "the input box holds a typed draft"));
            }
            // Codex's menus ask nothing, but an Enter into one picks its choice
            if !self.agent().is_claude() && ui != Ui::Busy && !self.input_box() {
                return Err(ApiErr::new(code::BUSY, "its input box is not on screen (a menu is open, or it is still starting)"));
            }
        }
        let was_busy = ui == Ui::Busy;
        let (before_sub, before_size, bracketed) = {
            let st = self.st.lock().unwrap();
            (st.s1.submits, transcript_size(&st.s1), st.screen.modes().bracketed_paste)
        };
        self.deliver(text, bracketed, before_sub, before_size, was_busy, around_stash)
    }

    /// `send` for a person writing from another device while the input box holds text of its own: the box is set aside (Claude Code's
    /// own prompt stash, Ctrl+S; for an agent without one the window remembers the text, empties the box and types it back), the
    /// message is submitted as an ordinary prompt, and the text is in the box again. Refuses, leaving the box as it was, when it cannot
    /// be sure the text is safe: such a refusal carries the token that [`Pane::send_discarding`] takes. A working pane takes a message
    /// the same way, with `queue`.
    pub fn send_around_draft(&self, text: &str, queue: bool) -> Result<&'static str, ApiErr> {
        let _one = self.one_send.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.draft_in_the_way(queue) {
            return self.holding_keys(|| self.send_checked(text, queue, false, false));
        }
        if !ma_agent::caps(self.agent()).prompt_stash {
            return self.holding_keys(|| self.send_retyped(text, queue));
        }
        // from the first Ctrl+S on: a key typed into the box while it is set aside would go out with the message
        self.holding_keys(|| self.send_stashed(text, queue))
    }

    /// Set the box aside, submit `text`, and see the box's own text back. The person's keys are held back by the caller.
    fn send_stashed(&self, text: &str, queue: bool) -> Result<&'static str, ApiErr> {
        let refused = |why: &str| Err(self.cannot_keep(why));
        if self.screen_says(detect::stash_shown) {
            return refused("another text is already stashed there (Ctrl+S)");
        }
        if self.screen_says(detect::menu_over_note) {
            self.look_under_menu()?;
        }
        // written past the hold on the person's keys
        let stash = || -> Result<(), ApiErr> {
            let modes = self.st.lock().unwrap().screen.modes();
            let key = crate::keys::encode(&["C-s".to_string()], &modes).map_err(|e| ApiErr::new(code::BAD_REQUEST, e))?;
            self.write_raw(&key).map_err(|e| ApiErr::new(code::DEAD, format!("write failed: {e}")))
        };
        stash()?;
        let set_aside = self.wait_screen(|s| !detect::draft_shown(s) && detect::stash_shown(s));
        if !set_aside {
            // the box emptied without the note: the same key puts it back
            if !self.screen_says(detect::draft_shown) && self.input_box() {
                stash()?;
            }
            return refused("it could not be set aside (Ctrl+S)");
        }
        let sent = self.send_checked(text, queue, false, true).map_err(|e| {
            if e.code == code::NOT_SUBMITTED {
                return ApiErr::new(e.code, "the pane did not start a turn. The text that was in the Mac's box is stashed: Ctrl+S in the empty box brings it back");
            }
            // nothing was typed: put the text back (never into a question that took the box's place: the stash then comes back by itself
            // after the next submit)
            if self.input_box() {
                let _ = stash();
            }
            e
        })?;
        // the hooks can tell of the submit before claude has drawn the box again: the next message must find the text in it, not an
        // empty box that it would be typed into
        let back = self.wait_screen(|s| detect::draft_shown(s) && !detect::stash_shown(s));
        // claude puts plain text back by itself, but not a slash command or a shell-mode line (2.1.358): the same key does that
        if !back && self.input_box() && self.screen_says(|s| detect::stash_shown(s) && !detect::draft_shown(s)) && stash().is_ok() {
            self.wait_screen(detect::draft_shown);
        }
        Ok(sent)
    }

    /// A menu of what is typed hides the note of a stash. A space closes most such menus (2.1.358) and one Backspace takes it back;
    /// where the menu stays, a second Ctrl+S could overwrite a text nobody can see, so the box is left alone.
    fn look_under_menu(&self) -> Result<(), ApiErr> {
        let before = self.box_now();
        self.press(b" ")?;
        let closed = self.wait_screen(|s| !detect::menu_over_note(s));
        std::thread::sleep(Duration::from_millis(100));
        let stashed = self.screen_says(detect::stash_shown);
        self.press(b"\x7f")?;
        // the box as it was, before anything else is pressed (and before a token is taken of it)
        let end = Instant::now() + Duration::from_millis(1500);
        while self.box_now() != before && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(100));
        if stashed {
            return Err(self.cannot_keep("another text is already stashed there (Ctrl+S)"));
        }
        if !closed {
            return Err(self.cannot_keep("a menu is open over its box, which hides whether a text is already stashed there (Ctrl+S)"));
        }
        Ok(())
    }

    fn screen_says(&self, f: fn(&dyn Screen) -> bool) -> bool {
        f(&*self.st.lock().unwrap().screen)
    }

    /// Wait (about a second and a half) for the screen to show `f`.
    fn wait_screen(&self, f: fn(&dyn Screen) -> bool) -> bool {
        let end = Instant::now() + Duration::from_millis(1500);
        while !self.screen_says(f) {
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        true
    }

    /// The home screen is up (the master pane, before its claude or after it ended).
    fn at_home(&self) -> bool {
        self.st.lock().unwrap().title == crate::HOME_TITLE
    }

    /// A question has taken the place of the input box (a message that quotes one stands inside the box).
    fn question_up(&self) -> bool {
        self.ask().is_some() && !self.input_box()
    }

    fn deliver(&self, text: &str, bracketed: bool, before_sub: u64, before_size: u64, was_busy: bool, around_stash: bool) -> Result<&'static str, ApiErr> {
        let io = |e: std::io::Error| ApiErr::new(code::DEAD, format!("write failed: {e}"));
        let asked = self.question_up();
        // like tmux paste-buffer: a newline in the text is typed as CR
        let body = text.replace("\r\n", "\n").replace('\n', "\r");
        if bracketed {
            self.write_raw(b"\x1b[200~").map_err(io)?;
        }
        for chunk in body.as_bytes().chunks(4096) {
            self.write_raw(chunk).map_err(io)?;
        }
        if bracketed {
            self.write_raw(b"\x1b[201~").map_err(io)?;
        }
        std::thread::sleep(Duration::from_millis(self.cfg.paste_pause_ms));
        self.st.lock().unwrap().last_send = Some(Instant::now());
        // an Enter would answer a question nobody has seen: one that was not up when the message was accepted
        let opened = || !asked && self.question_up();
        let unconfirmed = || ApiErr::new(code::NOT_SUBMITTED, "a question opened while the message was typed: it was not confirmed");
        if opened() {
            return Err(unconfirmed());
        }
        // claude ended while the message was typed: no Enter into the home screen
        if self.at_home() {
            return Err(no_claude(self.id));
        }
        self.write_raw(b"\r").map_err(io)?;
        // a slash command may open a menu and leave no other proof: the box letting go of it is one, and a blind Enter would confirm the menu
        let slash = text.starts_with('/');
        if let Some(a) = self.wait_ack(before_sub, before_size, was_busy, around_stash) {
            return Ok(a);
        }
        if slash && !self.draft_up() {
            return Ok("box");
        }
        if opened() {
            return Err(unconfirmed());
        }
        // the second Enter: around a stash only while the note says it is still set aside, or it would submit the person's text
        // (Codex: only while the text still stands in its box, else the Enter could land on whatever came after it)
        let held = self.agent().is_claude() || (self.draft_up() && self.input_box());
        if held && !self.at_home() && (!around_stash || self.screen_says(detect::stash_shown)) {
            self.write_raw(b"\r").map_err(io)?;
        }
        if let Some(a) = self.wait_ack(before_sub, before_size, was_busy, around_stash) {
            return Ok(a);
        }
        Err(ApiErr::new(code::NOT_SUBMITTED, "the pane did not start a turn"))
    }

    /// Proof that the Enter took: the hook said so, the transcript grew, the screen shows work. A pane that was
    /// already busy writes its transcript and shows work anyway: there the proof is that the input box emptied.
    fn wait_ack(&self, before_sub: u64, before_size: u64, was_busy: bool, around_stash: bool) -> Option<&'static str> {
        let start = Instant::now();
        let end = start + Duration::from_millis(self.cfg.ack_wait_ms);
        loop {
            {
                let st = self.st.lock().unwrap();
                if st.proc != Proc::Alive {
                    return Some("exit");
                }
                if st.s1.submits > before_sub {
                    return Some("hook");
                }
                if !was_busy && transcript_size(&st.s1) > before_size {
                    return Some("transcript");
                }
                if !was_busy && detect::rules(st.s1.agent).busy(&st.screen.rows()) {
                    return Some("screen");
                }
                if was_busy && start.elapsed() >= Duration::from_millis(150) && !detect::draft_of(st.s1.agent, &*st.screen) {
                    return Some("box");
                }
                // Claude Code puts a stashed prompt back only after a submit
                if around_stash && start.elapsed() >= Duration::from_millis(150) && !detect::stash_shown(&*st.screen) {
                    return Some("restored");
                }
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    // ---- kill ------------------------------------------------------------------------------------------------

    /// SIGTERM (P0: claude exits cleanly on it; a hard kill of a fresh claude counts as a fullscreen-renderer strike),
    /// SIGKILL after the grace.
    pub fn kill(&self, drop_hold: bool) {
        if self.remote.is_some() {
            return; // the daemon owns the child; ending it is the daemon's shutdown
        }
        {
            let mut st = self.st.lock().unwrap();
            st.stopped = true;
            if drop_hold {
                st.hold = None;
            }
            if st.proc != Proc::Alive {
                return;
            }
        }
        if let Some(c) = self.ctl.lock().unwrap().as_ref() {
            c.signal(libc::SIGTERM);
        }
        let end = Instant::now() + Duration::from_millis(self.cfg.kill_grace_ms);
        while Instant::now() < end {
            if self.st.lock().unwrap().proc != Proc::Alive {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if let Some(c) = self.ctl.lock().unwrap().as_mut() {
            c.kill();
        }
        let end = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < end && self.st.lock().unwrap().proc == Proc::Alive {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Tell the hooks' side what the screen shows now, once a frame is complete.
fn note_screen(st: &mut PaneState) {
    if st.s1.pending() && !st.screen.drawing() {
        let rows = st.screen.rows();
        st.s1.screen_shows(&rows);
    }
}

/// The question as a state carries it to whoever answers it from elsewhere: its identity and what it asks about.
fn shown(ask: Option<detect::Ask>) -> Value {
    ask.map_or(Value::Null, |a| {
        let blind = a.blind();
        // no choices to tap on a question that cannot be approved
        let options: Vec<Value> = a.options.iter().filter(|_| blind.is_none()).map(|o| json!({"n": o.n, "text": o.text, "cursor": o.cursor})).collect();
        let mut v = json!({"id": a.id, "lines": a.body, "title": a.title, "options": options});
        if let Some(form) = a.form.as_ref().filter(|_| blind.is_none()) {
            v["form"] = serde_json::to_value(form).unwrap_or_default();
        }
        if let Some(why) = blind {
            v["blind"] = why.into();
        }
        v
    })
}

/// The words of a typed answer as they can be typed: one line, no control characters.
fn one_line(text: &str) -> String {
    let words: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    words.trim().to_string()
}

/// The text field of a question as the screen shows it, while the highlight is on it. The texts are [`question::bare`].
enum Field {
    /// the form reads; `whole`: with nothing of it out of sight that matters
    Form { text: String, whole: bool },
    /// only the end of the field's text is on screen
    End(String),
}

impl Field {
    fn empty(&self) -> bool {
        matches!(self, Field::Form { text, .. } if text.is_empty())
    }

    /// The field holds `want`: all of it where the form reads; else the screen ends with its last `reach` characters.
    fn holds(&self, want: &str, reach: usize) -> bool {
        match self {
            Field::Form { text, .. } => text == want,
            Field::End(shown) => {
                let skip = want.chars().count().saturating_sub(reach);
                shown.ends_with(&want.chars().skip(skip).collect::<String>())
            }
        }
    }
}

fn no_claude(pane: u32) -> ApiErr {
    ApiErr::new(code::DEAD, format!("pane {pane} has no claude: it shows the home screen"))
}

fn changed() -> ApiErr {
    ApiErr::new(code::DIALOG, "the question changed: look again before answering".to_string())
}

fn transcript_size(s1: &S1) -> u64 {
    s1.transcript.as_ref().and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len())
}

/// The bytes at the end of `prev ++ data` that a terminal parser has consumed without finishing: an escape sequence without its final byte, a string
/// (OSC, DCS, ...) without its terminator, or a UTF-8 character without its last bytes. Empty when the output ends at a boundary.
fn unfinished_tail(prev: Vec<u8>, data: &[u8]) -> Vec<u8> {
    const MAX: usize = 1 << 16; // a longer string is not worth carrying (and not a screen update)
    let joined;
    let b: &[u8] = if prev.is_empty() {
        data
    } else {
        joined = [prev.as_slice(), data].concat();
        &joined
    };
    let mut start = b.len();
    // a UTF-8 character cut short
    for back in 1..=3.min(b.len()) {
        let c = b[b.len() - back];
        if c & 0xC0 == 0x80 {
            continue;
        }
        let need = match c {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => 1,
        };
        if need > back {
            start = b.len() - back;
        }
        break;
    }
    // an escape sequence cut short: only the last ESC can be unfinished
    if let Some(p) = b.iter().rposition(|c| *c == 0x1b) {
        let rest = &b[p + 1..];
        let open = match rest.first() {
            None => true,
            Some(b'[') => !rest[1..].iter().any(|c| (0x40..=0x7e).contains(c) || *c >= 0x80 || *c == 0x18 || *c == 0x1a),
            Some(b']') => !rest[1..].iter().any(|c| matches!(c, 0x07 | 0x18 | 0x1a)),
            Some(b'P' | b'X' | b'^' | b'_') => !rest[1..].iter().any(|c| matches!(c, 0x18 | 0x1a)),
            Some(0x20..=0x2f) => rest.iter().all(|c| (0x20..=0x2f).contains(c)),
            Some(_) => false,
        };
        if open {
            start = start.min(p);
        }
    }
    if b.len() - start > MAX {
        return vec![];
    }
    b[start..].to_vec()
}



#[cfg(test)]
mod tests {
    use super::unfinished_tail as tail;

    fn env_of(cfg: &crate::config::Config, spec_env: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
        let spec = ma_proto::SpawnReq { env: spec_env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), ..ma_proto::SpawnReq::default() };
        super::child_env(cfg, &spec, 3)
    }

    #[test]
    fn a_pane_asks_claude_to_mark_its_frames() {
        let cfg = crate::config::Config::default();
        assert_eq!(env_of(&cfg, &[]).get("CLAUDE_CODE_FORCE_SYNC_OUTPUT").map(String::as_str), Some("1"));
        assert_eq!(env_of(&cfg, &[("CLAUDE_CODE_FORCE_SYNC_OUTPUT", "0")]).get("CLAUDE_CODE_FORCE_SYNC_OUTPUT").map(String::as_str), Some("0"), "the user's own value wins");
    }

    /// claude shows its OSC 8 links only when it believes the terminal has them, and the terminal-identity variables that tell it are dropped
    /// from a pane's environment: so a window whose terminal passes links on says so with FORCE_HYPERLINK. Nothing is added otherwise, and a
    /// value the user set is theirs.
    #[test]
    fn a_pane_is_told_to_show_links_only_when_the_window_passes_them_on_and_the_user_has_not_said_otherwise() {
        let on = crate::config::Config { hyperlinks: true, ..crate::config::Config::default() };
        assert_eq!(env_of(&on, &[("TERM_PROGRAM", "iTerm.app")]).get("FORCE_HYPERLINK").map(String::as_str), Some("1"));
        assert_eq!(env_of(&on, &[("FORCE_HYPERLINK", "0")]).get("FORCE_HYPERLINK").map(String::as_str), Some("0"), "the user's own value wins");
        assert_eq!(env_of(&crate::config::Config::default(), &[]).get("FORCE_HYPERLINK"), None, "off: nothing invented");
    }

    fn t(prev: &[u8], data: &[u8]) -> Vec<u8> {
        tail(prev.to_vec(), data)
    }

    struct Stub;
    impl crate::tap::Remote for Stub {
        fn account(&self, _: &serde_json::Value) -> Result<serde_json::Value, String> {
            Err("stub".into())
        }
        fn input(&self, _: u32, _: &[u8]) {}
        fn resize(&self, _: u32, _: u16, _: u16) {}
        fn respawn(&self, _: u32, _: Vec<String>) {}
        fn shutdown(&self) {}
        fn restart(&self) {}
        fn drain(&self, _: bool) {}
        fn update(&self, _: &str) {}
        fn layout_reply(&self, _: u64, _: Result<serde_json::Value, String>) {}
    }

    fn mirror() -> std::sync::Arc<super::Pane> {
        let (tx, _rx) = crossbeam_channel::unbounded();
        super::Pane::mirror(7, "w", vec![], 24, 80, std::sync::Arc::new(Stub), std::sync::Arc::new(crate::config::Config::default()), tx)
    }

    #[test]
    fn an_attached_pane_keeps_counting_the_ages_the_daemon_pushed() {
        let p = mirror();
        p.apply_state(&serde_json::json!({"proc": "dead", "ui": "idle", "ended_ms": 1000, "signals": {"quiet_ms": 5000}, "dialog_title": "Do you want to proceed?"}));
        // read at the push and 120 ms after it (a clock of the test's own: a loaded machine cannot add to it)
        let pushed = p.cached.lock().unwrap().1;
        let a = p.state_at(pushed);
        assert_eq!(a["dialog_title"], "Do you want to proceed?");
        let b = p.state_at(pushed + std::time::Duration::from_millis(120));
        let ages = |v: &serde_json::Value| (v["signals"]["quiet_ms"].as_u64().unwrap(), v["ended_ms"].as_u64().unwrap());
        assert_eq!((ages(&a), ages(&b)), ((5000, 1000), (5120, 1120)), "quiet_ms and ended_ms count on from what the daemon pushed");
        // a pane that has not ended has no ended_ms to count
        p.apply_state(&serde_json::json!({"proc": "alive", "ended_ms": null, "signals": {"quiet_ms": 10}}));
        assert!(p.state()["ended_ms"].is_null());
        // an empty first state (before the daemon pushed one) stays empty
        assert_eq!(mirror().state(), serde_json::json!({}));
    }

    #[test]
    fn state_carries_the_question_of_a_waiting_pane_and_the_end_time() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let cfg = std::sync::Arc::new(crate::config::Config::default());
        let spec = ma_proto::SpawnReq { name: "w".into(), argv: vec![], rows: Some(40), cols: Some(120), ..ma_proto::SpawnReq::default() };
        let p = super::Pane::build(1, spec, cfg, tx, None, None);
        let screen = |name: &str| std::fs::read(format!("{}/../../fixtures/screens/{name}.ansi", env!("CARGO_MANIFEST_DIR"))).unwrap();
        p.feed(&screen("permission"));
        let s = p.state();
        assert_eq!(s["ui"], "permission");
        assert_eq!(s["dialog_title"], "Do you want to proceed?");
        assert!(s["ended_ms"].is_null());
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&screen("trust"));
        let s = p.state();
        assert_eq!(s["ui"], "trust");
        assert!(s["dialog_title"].as_str().unwrap().starts_with("Quick safety check"));
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&screen("idle"));
        assert_eq!(p.state()["dialog_title"], "");
        // the end time starts when the child ends and counts from there
        p.on_exit(0, 3);
        std::thread::sleep(std::time::Duration::from_millis(30));
        let s = p.state();
        assert_eq!(s["proc"], "dead");
        assert_eq!(s["exit_status"], 3);
        assert!(s["ended_ms"].as_u64().unwrap() >= 30);
    }

    #[test]
    fn a_dialog_is_answered_by_moving_the_highlight_and_only_for_the_question_that_was_seen() {
        let p = local();
        p.st.lock().unwrap().proc = super::Proc::Alive; // no child behind it: the keys go nowhere, the count of bytes is what is checked
        p.feed(&fixture("permission"));
        let s = p.state();
        let opts = s["dialog_options"].as_array().unwrap();
        assert_eq!(opts.len(), 4);
        assert_eq!((opts[0]["cursor"].as_bool(), opts[0]["n"].as_u64(), opts[0]["text"].as_str()), (Some(true), Some(1), Some("Yes")));
        let id = s["ask"]["id"].as_str().unwrap().to_string();
        assert!(s["ask"]["lines"].to_string().contains("echo hello > out.txt"));
        // the cursor is on 1: choice 3 is two Downs and Enter, choice 1 is just Enter
        assert_eq!(p.answer_ask(&id, 2).unwrap(), b"\x1b[B\x1b[B\r".len());
        // the same question again (a double tap, a second device), even after its highlight moved: nothing is typed
        p.feed(b"\x1b[s\x1b[u");
        assert_eq!(p.answer_ask(&id, 0).unwrap_err().code, ma_proto::code::DIALOG);
        assert_eq!(p.send_keys_seen(Some(&id), &["Enter".into()]).unwrap_err().code, ma_proto::code::DIALOG);
        // the screen moved on and the question is back: a new one, which may be answered
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&fixture("idle"));
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&fixture("permission"));
        assert_eq!(p.answer_ask(&id, 0).unwrap(), 1);
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&fixture("idle"));
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&fixture("permission"));
        // another question, no such choice, keys or bytes without the id of this one: nothing is typed
        assert_eq!(p.answer_ask("0123", 0).unwrap_err().code, ma_proto::code::DIALOG);
        assert_eq!(p.answer_ask(&id, 9).unwrap_err().code, ma_proto::code::DIALOG);
        for seen in [None, Some("0123")] {
            assert_eq!(p.send_keys_seen(seen, &["Enter".into()]).unwrap_err().code, ma_proto::code::DIALOG);
            assert_eq!(p.input_seen(seen, b"\r").unwrap_err().code, ma_proto::code::DIALOG);
        }
        assert_eq!(p.send_keys_seen(Some(&id), &["Enter".into()]).unwrap(), 1);
        // the highlight on the last choice: choice 1 is three Ups and Enter
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&fixture("trust_2_1_353_yes"));
        let s = p.state();
        assert_eq!(s["ui"], "trust");
        let o = s["dialog_options"].as_array().unwrap();
        assert_eq!((o[0]["text"].as_str(), o[1]["cursor"].as_bool()), (Some("No, exit"), Some(true)));
        assert_eq!(p.answer_ask(&id, 0).unwrap_err().code, ma_proto::code::DIALOG, "the earlier question's id");
        assert_eq!(p.answer_ask(s["ask"]["id"].as_str().unwrap(), 0).unwrap(), b"\x1b[A\r".len());
        // no dialog on screen: an answer is refused, and keys go without an id only
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&fixture("idle"));
        assert_eq!(p.answer_ask(&id, 0).unwrap_err().code, ma_proto::code::DIALOG);
        assert_eq!(p.send_keys_seen(Some(&id), &["Enter".into()]).unwrap_err().code, ma_proto::code::DIALOG);
        assert_eq!(p.send_keys_seen(None, &["Enter".into()]).unwrap(), 1);
        assert_eq!((p.state()["ask"].is_null(), p.state()["dialog_options"].as_array().unwrap().len()), (true, 0));
    }

    #[test]
    fn the_countdown_and_the_repository_trust_question_take_the_answer_that_was_seen() {
        let p = local();
        p.st.lock().unwrap().proc = super::Proc::Alive;
        let show = |name: &str| {
            let text = std::fs::read_to_string(format!("{}/../../fixtures/asks/{name}.txt", env!("CARGO_MANIFEST_DIR"))).unwrap();
            p.feed(b"\x1b[2J\x1b[H");
            p.feed(text.replace('\n', "\r\n").as_bytes());
            p.state()
        };
        // the phone was shown the question; seconds pass; it taps Yes
        let seen = show("bash_countdown")["ask"]["id"].as_str().expect("a question").to_string();
        show("bash_countdown_later");
        assert_eq!(p.answer_ask(&seen, 0).map_err(|e| e.msg), Ok(1), "Enter on Yes");
        // trust: Down to Yes, Enter. The id of the question before types nothing.
        let s = show("trust_repository");
        assert_eq!(s["ui"], "trust", "{s}");
        assert_eq!(p.answer_ask(&seen, 1).unwrap_err().code, ma_proto::code::DIALOG);
        assert_eq!(p.answer_ask(s["ask"]["id"].as_str().unwrap(), 1).map_err(|e| e.msg), Ok(b"\x1b[B\r".len()));
    }

    /// The PTY hands a frame over in pieces (1 KB at a time on macOS), and claude says near the end of one that the dialog is cut off: the
    /// piece before it reads like a whole question.
    #[test]
    fn a_question_still_being_drawn_cannot_be_approved_from_away() {
        let head = "\x1b[2J\x1b[H────────────────────\r\n Bash command\r\n rm -rf build\r\n\r\n Do you want to proceed?\r\n ❯ 1. Yes\r\n   2. No\r\n";
        // a program that does not mark its frames, caught right after the first piece; and claude, which does, stalled inside one
        for (open, stall_ms) in [("", 0), ("\x1b[?2026h", 400)] {
            let p = strict();
            p.st.lock().unwrap().proc = super::Proc::Alive;
            p.feed(format!("{open}{head}").as_bytes());
            std::thread::sleep(std::time::Duration::from_millis(stall_ms));
            let half = p.ask().expect("the half reads like a question").id;
            assert!(p.answer_ask(&half, 0).is_err(), "approved while still being drawn (marked: {})", !open.is_empty());
            assert!(p.send_keys_seen(Some(&half), &["Enter".into()]).is_err(), "Enter typed while still being drawn");
            p.feed(" ↑ 38 more lines\r\n".as_bytes());
            assert!(!p.ask().unwrap().whole);
        }
    }

    /// A question the hooks name appears with no output: it stands from the hook, not from the first time somebody looks.
    #[test]
    fn a_question_that_only_a_hook_names_stands_from_the_hook() {
        let p = strict();
        p.st.lock().unwrap().proc = super::Proc::Alive;
        p.on_hook("UserPromptSubmit", &serde_json::json!({}));
        p.feed("\x1b[2J\x1b[H────────────────────\r\n Which one?\r\n ❯ 1. A\r\n   2. B\r\n".as_bytes());
        assert!(p.ask().is_none());
        p.on_hook("Notification", &serde_json::json!({"message": "Claude needs your attention"}));
        let id = p.ask().expect("the question").id;
        assert_eq!(p.st.lock().unwrap().asked.0.as_deref(), Some(id.as_str()));
    }

    /// The same pane takes the answer once the whole question has stood, and not while claude redraws it.
    #[test]
    fn a_question_that_has_stood_is_answered_and_a_redraw_in_progress_is_not() {
        let p = strict();
        p.st.lock().unwrap().proc = super::Proc::Alive;
        p.feed(&fixture("permission"));
        let id = p.ask().unwrap().id;
        let stand = |p: &super::Pane| p.st.lock().unwrap().asked.1 -= std::time::Duration::from_secs(120);
        assert_eq!(p.answer_ask(&id, 0).unwrap_err().code, ma_proto::code::BUSY, "it has only just appeared");
        stand(&p);
        assert!(p.settled(&id));
        p.feed(b"\x1b[?2026h");
        assert!(!p.settled(&id), "claude is drawing: what is on screen may be half of the next frame");
        p.feed(b"\x1b[?2026l");
        assert!(p.settled(&id), "the same question after a redraw has not gone away");
        // gone and back again: it starts over
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&fixture("permission"));
        assert!(!p.settled(&id));
        stand(&p);
        assert_eq!(p.answer_ask(&id, 0).unwrap(), 1);
    }

    fn draw(p: &super::Pane, text: &str) {
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(text.replace('\n', "\r\n").as_bytes());
    }

    fn asked(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../../fixtures/asks/{name}.txt", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// claude's question tool: a device is shown the question's own choices, not the screen, and its taps move the highlight to them.
    #[test]
    fn a_question_form_is_answered_by_its_rows_and_cancelled_by_its_last_one() {
        let p = local();
        p.st.lock().unwrap().proc = super::Proc::Alive;
        p.on_hook("UserPromptSubmit", &serde_json::json!({}));
        draw(&p, &asked("form_multi"));
        let ask = p.state()["ask"].clone();
        assert_eq!(ask["title"], "Which formats should it write?", "{ask}");
        let texts: Vec<&str> = ask["options"].as_array().unwrap().iter().map(|o| o["text"].as_str().unwrap()).collect();
        assert_eq!(texts[..3], ["[ ] CSV: For spreadsheets", "[ ] JSON: For other programs", "[ ] PDF: For printing"]);
        assert_eq!(texts[4..], ["Next question", "Cancel the question"]);
        assert_eq!((ask["form"]["multi"].as_bool(), ask["form"]["rows"].as_array().unwrap().len()), (Some(true), 6));
        let id = ask["id"].as_str().unwrap().to_string();
        // the highlight moved on the Mac: the same question
        draw(&p, &asked("form_multi_next"));
        assert_eq!(p.ask().unwrap().id, id);
        // from "Next" back up to JSON, and Enter ticks it
        assert_eq!(p.answer_ask(&id, 1).unwrap(), b"\x1b[A\x1b[A\x1b[A\r".len());
        draw(&p, &asked("form_multi"));
        let id = p.ask().unwrap().id;
        p.answered.lock().unwrap().take();
        assert_eq!(p.answer_ask(&id, 5).unwrap(), 1, "the Cancel row is Esc");
        // the text field with nothing to type: the highlight goes there, and no Enter
        assert_eq!(p.answer_ask(&id, 3).unwrap(), b"\x1b[B\x1b[B\x1b[B".len());
    }

    #[test]
    fn a_typed_answer_is_sent_only_once_the_screen_shows_it_in_the_field() {
        let p = local();
        p.st.lock().unwrap().proc = super::Proc::Alive;
        p.on_hook("UserPromptSubmit", &serde_json::json!({}));
        // a single question with the highlight on its empty field
        let empty = asked("form_single_narrow").replace("❯ 1.", "  1.").replace("    4.", "  ❯ 4.");
        draw(&p, &empty);
        let id = p.ask().unwrap().id;
        // nothing shows the words: no Enter
        assert_eq!(p.answer_ask_with(&id, 3, Some("Once 4 items are saved")).unwrap_err().code, ma_proto::code::BUSY);
        draw(&p, &empty);
        let claude = {
            let (p, empty) = (p.clone(), empty.clone());
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(200));
                draw(&p, &empty.replace("Type something else", "Once 4 items are saved"));
            })
        };
        let typed = "Once 4 items are saved";
        assert_eq!(p.answer_ask_with(&id, 3, Some("Once 4\nitems are saved")).unwrap(), typed.len() + 1, "one line, then Enter");
        claude.join().unwrap();
    }

    /// claude's question tool as 2.1.358 draws a single choice on an 80x24 pane (fixtures/asks/form_long_field.txt): a text field that
    /// has grown past the pane shows only its end, with no number and no highlight mark.
    #[derive(Default)]
    struct FieldModel {
        at: usize,
        text: Vec<char>,
        entered: Vec<String>,
        /// the nth write of text is lost (0: none)
        loses: usize,
        writes: usize,
        keys: usize,
    }

    #[derive(Default)]
    struct FieldClaude {
        pane: std::sync::OnceLock<std::sync::Weak<super::Pane>>,
        model: std::sync::Mutex<FieldModel>,
    }

    const CHOICES: [&str; 3] = ["On click", "After 1 minute", "At midnight"];
    const ASKED: &str = "When should the export start?";

    impl FieldClaude {
        fn draw_now(&self) {
            let m = self.model.lock().unwrap();
            let mark = |i: usize| if m.at == i { "  ❯ " } else { "    " };
            let mut lines = vec!["─".repeat(80), format!("  {ASKED}")];
            lines.extend(CHOICES.iter().enumerate().map(|(i, c)| format!("{}{}. {c}", mark(i), i + 1)));
            let text: Vec<String> = m.text.chunks(70).map(|c| c.iter().collect()).collect();
            lines.push(format!("{}4. {}", mark(3), text.first().map_or("Type something else", String::as_str)));
            lines.extend(text.iter().skip(1).map(|l| format!("       {l}")));
            if m.at == 3 && lines.len() + 2 > 24 {
                let gone = lines.len() - 21;
                lines.drain(..gone);
                lines.push(format!(" ↑ {gone} more lines · +3 more options"));
            } else {
                lines.truncate(22);
                lines.push(String::new());
            }
            lines.push(if m.at == 3 { "  enter to submit · ctrl+g to edit in VS Code · esc to cancel" } else { "  ↑/↓ to navigate · enter to select · esc to cancel" }.into());
            drop(m);
            let pane = self.pane.get().unwrap().upgrade().unwrap();
            draw(&pane, &lines.join("\n"));
        }
    }

    impl crate::tap::Remote for FieldClaude {
        fn input(&self, _: u32, bytes: &[u8]) {
            {
                let mut m = self.model.lock().unwrap();
                m.keys += 1;
                let text = std::str::from_utf8(bytes).unwrap();
                if text.starts_with('\x1b') {
                    for k in text.split('\x1b').skip(1) {
                        m.at = if k.ends_with('A') { m.at.saturating_sub(1) } else { (m.at + 1).min(3) };
                    }
                } else if text == "\r" {
                    let said = m.text.iter().collect();
                    m.entered.push(said);
                } else if text.starts_with('\x7f') {
                    let left = m.text.len().saturating_sub(bytes.len());
                    m.text.truncate(left);
                } else if m.at == 3 && text != "\x05" {
                    m.writes += 1;
                    if m.writes != m.loses {
                        m.text.extend(text.chars());
                    }
                }
            }
            self.draw_now();
        }
        fn resize(&self, _: u32, _: u16, _: u16) {}
        fn respawn(&self, _: u32, _: Vec<String>) {}
        fn shutdown(&self) {}
        fn restart(&self) {}
        fn drain(&self, _: bool) {}
        fn update(&self, _: &str) {}
        fn layout_reply(&self, _: u64, _: Result<serde_json::Value, String>) {}
        fn account(&self, _: &serde_json::Value) -> Result<serde_json::Value, String> {
            Err("fake".into())
        }
    }

    /// A pane on that fake, stopped on its question with `held` already in the field.
    fn field_pane(held: &str, loses: usize) -> (std::sync::Arc<super::Pane>, std::sync::Arc<FieldClaude>, String) {
        let claude = std::sync::Arc::new(FieldClaude::default());
        *claude.model.lock().unwrap() = FieldModel { text: held.chars().collect(), loses, ..FieldModel::default() };
        let (tx, _rx) = crossbeam_channel::unbounded();
        let spec = ma_proto::SpawnReq { name: "w".into(), argv: vec![], rows: Some(24), cols: Some(80), ..ma_proto::SpawnReq::default() };
        let cfg = crate::config::Config { question_settle_ms: 0, ..Default::default() };
        let p = super::Pane::build(1, spec, std::sync::Arc::new(cfg), tx, None, Some(claude.clone()));
        claude.pane.set(std::sync::Arc::downgrade(&p)).ok().unwrap();
        p.st.lock().unwrap().proc = super::Proc::Alive;
        p.on_hook("UserPromptSubmit", &serde_json::json!({}));
        let options: Vec<_> = CHOICES.iter().map(|c| serde_json::json!({"label": c})).collect();
        p.on_hook("PreToolUse", &serde_json::json!({"tool_name": "AskUserQuestion", "tool_input": {"questions": [{"question": ASKED, "header": "Start", "options": options}]}}));
        claude.draw_now();
        let id = p.ask().unwrap().id;
        (p, claude, id)
    }

    fn words(n: usize) -> String {
        let all: String = (0..n / 20 + 1).map(|i| format!("w{i:03} is a demo word. ")).collect();
        all[..n].trim().to_string()
    }

    #[test]
    fn an_answer_far_longer_than_the_pane_is_typed_whole_and_sent_once() {
        let (p, claude, id) = field_pane("", 0);
        let answer = words(2000);
        p.answer_ask_with(&id, 3, Some(&answer)).unwrap();
        assert_eq!(claude.model.lock().unwrap().entered, [answer]);
    }

    /// Text left in the field (typed on the Mac, or by a try that failed) shows only its end: all of it goes before the new answer.
    #[test]
    fn all_of_a_long_text_in_the_field_is_taken_out_first() {
        let (p, claude, id) = field_pane(&words(1800), 0);
        p.answer_ask_with(&id, 3, Some("Only this")).unwrap();
        assert_eq!(claude.model.lock().unwrap().entered, ["Only this"]);
    }

    #[test]
    fn an_answer_that_did_not_arrive_whole_is_neither_sent_nor_left_in_the_field() {
        let (p, claude, id) = field_pane("", 9);
        assert_eq!(p.answer_ask_with(&id, 3, Some(&words(1800))).unwrap_err().code, ma_proto::code::BUSY);
        let m = claude.model.lock().unwrap();
        assert!(m.entered.is_empty() && m.text.is_empty(), "{:?} {}", m.entered, m.text.len());
    }

    #[test]
    fn an_answer_over_the_limit_is_refused_before_a_key() {
        let (p, claude, id) = field_pane("", 0);
        assert_eq!(p.answer_ask_with(&id, 3, Some(&"x".repeat(2001))).unwrap_err().code, ma_proto::code::BAD_REQUEST);
        assert_eq!(claude.model.lock().unwrap().keys, 0);
        // a multiple choice takes what its pane can go on showing
        let p = local();
        p.st.lock().unwrap().proc = super::Proc::Alive;
        p.on_hook("UserPromptSubmit", &serde_json::json!({}));
        draw(&p, &asked("form_multi"));
        let ask = p.ask().unwrap();
        let max = ask.form.as_ref().unwrap().max;
        assert!(max > 0 && max < 2000, "{max}");
        assert_eq!(p.answer_ask_with(&ask.id, 3, Some(&"x".repeat(max + 1))).unwrap_err().code, ma_proto::code::BAD_REQUEST);
        assert_eq!(p.ask().unwrap().id, ask.id);
    }

    /// `local` as it runs for real: a question must stand before it is acted on (here a minute, so no clock can pass it by itself).
    fn strict() -> std::sync::Arc<super::Pane> {
        with_config(crate::config::Config { question_settle_ms: 60_000, ..Default::default() })
    }

    fn with_config(cfg: crate::config::Config) -> std::sync::Arc<super::Pane> {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let spec = ma_proto::SpawnReq { name: "w".into(), argv: vec![], rows: Some(40), cols: Some(120), ..ma_proto::SpawnReq::default() };
        super::Pane::build(1, spec, std::sync::Arc::new(cfg), tx, None, None)
    }

    fn local() -> std::sync::Arc<super::Pane> {
        with_config(crate::config::Config { question_settle_ms: 0, ..Default::default() })
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/../../fixtures/screens/{name}.ansi", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// The pane's ui as the board reads it when the last output was exactly `quiet_ms` ago (read at a fixed instant: no stall of the
    /// machine between setting the output time and reading the state can add to it).
    fn ui_after(p: &super::Pane, quiet_ms: u64) -> String {
        let now = std::time::Instant::now();
        p.st.lock().unwrap().last_output = now - std::time::Duration::from_millis(quiet_ms);
        p.state_at(now)["ui"].as_str().unwrap().to_string()
    }

    /// An idle pane (the idle screen, silent for a second, polled once) with or without a finished turn behind it.
    fn idle_pane(turn_done: bool) -> std::sync::Arc<super::Pane> {
        let p = local();
        p.feed(&fixture("idle"));
        if turn_done {
            let mut st = p.st.lock().unwrap();
            st.s1.on_hook("UserPromptSubmit", &serde_json::Value::Null);
            st.s1.on_hook("Stop", &serde_json::Value::Null);
        }
        assert_eq!(ui_after(&p, 1000), "idle");
        p
    }

    #[test]
    fn a_resize_repaint_does_not_flip_an_idle_pane_to_starting() {
        for turn_done in [false, true] {
            let p = idle_pane(turn_done);
            p.resize(24, 80);
            for q in [0, 100, 299] {
                assert_eq!(ui_after(&p, q), "idle", "turn_done={turn_done} quiet_ms={q}");
            }
        }
    }

    #[test]
    fn a_clear_and_partial_redraw_does_not_flip_an_idle_pane_to_starting() {
        for turn_done in [false, true] {
            let p = idle_pane(turn_done);
            p.resize(24, 80);
            // claude clears the screen and redraws top-down: the input box is not back yet
            p.feed(b"\x1b[2J\x1b[H  Claude Code\r\n  ~/proj\r\n");
            for q in [0, 50, 299, 999] {
                assert_eq!(ui_after(&p, q), "idle", "turn_done={turn_done} quiet_ms={q}");
            }
        }
    }

    #[test]
    fn starting_is_reported_again_after_a_second_of_silence_without_a_prompt() {
        let p = idle_pane(true);
        p.feed(b"\x1b[2J\x1b[H  $ \r\n");
        assert_eq!(ui_after(&p, 0), "idle");
        assert_eq!(ui_after(&p, 1000), "starting");
        assert_eq!(p.state()["ui"], "starting", "and it stays starting");
    }

    #[test]
    fn a_fresh_pane_starts_as_starting_while_its_prompt_repaints() {
        let p = local();
        assert_eq!(ui_after(&p, 0), "starting");
        p.feed(&fixture("idle"));
        assert_eq!(ui_after(&p, 0), "starting", "no idle yet, so nothing to hold");
        assert_eq!(ui_after(&p, 299), "starting");
        assert_eq!(ui_after(&p, 300), "idle");
    }

    #[test]
    fn real_busy_wins_over_the_repaint_hold() {
        let p = idle_pane(true);
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&fixture("busy"));
        assert_eq!(ui_after(&p, 0), "busy", "busy screen");
        let p = idle_pane(true);
        p.resize(24, 80);
        p.st.lock().unwrap().s1.on_hook("UserPromptSubmit", &serde_json::Value::Null);
        assert_eq!(ui_after(&p, 0), "busy", "hook says busy");
    }

    #[test]
    fn output_that_ends_at_a_boundary_has_no_unfinished_tail() {
        assert!(t(b"", b"plain text\r\n").is_empty());
        assert!(t(b"", b"\x1b[31mred\x1b[0m").is_empty());
        assert!(t(b"", "日本語 ế".as_bytes()).is_empty());
        assert!(t(b"", b"\x1b]0;title\x07").is_empty());
        assert!(t(b"", b"\x1b]0;title\x1b\\").is_empty());
        assert!(t(b"", b"\x1b7\x1b(B").is_empty());
    }

    #[test]
    fn a_cut_escape_sequence_or_character_is_the_tail() {
        assert_eq!(t(b"", b"abc\x1b"), b"\x1b");
        assert_eq!(t(b"", b"abc\x1b[3"), b"\x1b[3");
        assert_eq!(t(b"", b"x\x1b[38;2;1"), b"\x1b[38;2;1");
        assert_eq!(t(b"", b"x\x1b]0;tit"), b"\x1b]0;tit");
        assert_eq!(t(b"", b"x\x1b("), b"\x1b(");
        assert_eq!(t(b"", b"x\x1bPq#0"), b"\x1bPq#0");
        assert_eq!(t(b"", &"日".as_bytes()[..2]), &"日".as_bytes()[..2]);
        assert_eq!(t(b"", &"ế".as_bytes()[..1]), &"ế".as_bytes()[..1]);
        // a cut character after a finished sequence
        let mut d = b"\x1b[0m".to_vec();
        d.extend_from_slice(&"日".as_bytes()[..1]);
        assert_eq!(t(b"", &d), &"日".as_bytes()[..1]);
    }

    #[test]
    fn the_tail_carries_over_until_the_sequence_is_finished() {
        let first = t(b"", b"line \x1b[3");
        assert_eq!(first, b"\x1b[3");
        let second = tail(first, b"1");
        assert_eq!(second, b"\x1b[31");
        assert!(tail(second, b"mred").is_empty());
    }
}
