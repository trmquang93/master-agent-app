use crate::config::{is_terminal_identity, Config};
use crate::detect::{self, Inputs, S1};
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
}

impl ApiErr {
    pub fn new(code: &'static str, msg: impl Into<String>) -> Self {
        ApiErr { code, msg: msg.into() }
    }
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
}

/// What an attach needs of one pane.
pub struct Snap {
    pub info: Value,
    pub ansi: Vec<u8>,
}

fn child_env(cfg: &Config, spec: &SpawnReq, id: u32) -> std::collections::BTreeMap<String, String> {
    let mut env: std::collections::BTreeMap<String, String> =
        spec.env.iter().filter(|(k, _)| !is_terminal_identity(k)).map(|(k, v)| (k.clone(), v.clone())).collect();
    env.insert("TERM".into(), cfg.term.clone().unwrap_or_else(|| "xterm-256color".into()));
    if cfg.truecolor {
        env.insert("COLORTERM".into(), cfg.colorterm.clone().unwrap_or_else(|| "truecolor".into()));
    }
    if cfg.hyperlinks {
        env.entry("FORCE_HYPERLINK".into()).or_insert_with(|| "1".into());
    }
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
                s1: S1::default(),
                hold: None,
                title: String::new(),
                carry: vec![],
                partial: vec![],
                ui_last: (Ui::Starting, Instant::now()),
                stopped: false,
                bell: false,
            }),
            input: Mutex::new(InputState { sending: false, pending: vec![] }),
            writer: Mutex::new(None),
            ctl: Mutex::new(None),
            tap: Mutex::new(tap),
            watchers: Mutex::new(vec![]),
            remote,
            cached: Mutex::new((json!({}), Instant::now())),
            mcp: AtomicBool::new(false),
            gate: Mutex::new(None),
            handed: AtomicBool::new(false),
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
        self.input.lock().unwrap().sending
    }

    /// Park the reader and stop writing: from here on the master fd has no user in this process. False: the reader did not park in time.
    pub fn freeze(&self, timeout: Duration) -> bool {
        let gate = self.gate.lock().unwrap().clone();
        let parked = gate.map_or(true, |g| g.pause(timeout));
        if parked {
            self.handed.store(true, Ordering::SeqCst);
        }
        parked
    }

    /// Undo `freeze` (the handoff failed): the reader goes on where it stopped.
    pub fn thaw(&self) {
        self.handed.store(false, Ordering::SeqCst);
        if let Some(g) = self.gate.lock().unwrap().as_ref() {
            g.resume();
        }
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
            st.s1 = snap.s1.clone().into_s1();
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
            st.s1.session_id = v["session_id"].as_str().map(String::from);
        }
        *self.cached.lock().unwrap() = (v.clone(), Instant::now());
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    /// (Re)start the child in this pane: fresh screen, fresh signals.
    pub fn start(self: &Arc<Self>, spec: SpawnReq) -> Result<(), ApiErr> {
        let (rows, cols) = (spec.rows.unwrap_or(self.cfg.default_size.0), spec.cols.unwrap_or(self.cfg.default_size.1));
        let env = child_env(&self.cfg, &spec, self.id);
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
            st.s1 = S1::default();
            st.hold = None;
            st.carry.clear();
            st.stopped = false;
            st.ui_last = (Ui::Starting, Instant::now());
        }
        if let Some(t) = self.tap.lock().unwrap().as_ref() {
            t.send(Frame::Json(json!({"ev": "reset", "pane": self.id, "rows": rows, "cols": cols})));
        }
        self.watch_send(|| Frame::Json(json!({"ev": "reset", "pane": self.id, "rows": rows, "cols": cols})));
        *self.writer.lock().unwrap() = Some(sp.writer);
        *self.ctl.lock().unwrap() = Some(sp.ctl);
        {
            let mut i = self.input.lock().unwrap();
            i.sending = false;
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
        if self.handed.load(Ordering::SeqCst) {
            return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the pane was handed to another process"));
        }
        let mut w = self.writer.lock().unwrap();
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
        self.write_internal(bytes);
    }

    fn set_sending(&self, on: bool) {
        let mut i = self.input.lock().unwrap();
        i.sending = on;
        if !on && !i.pending.is_empty() {
            let p = std::mem::take(&mut i.pending);
            let _ = self.write_raw(&p);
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
        if self.remote.is_some() {
            let (v, at) = &*self.cached.lock().unwrap();
            let mut v = v.clone();
            let since = at.elapsed().as_millis() as u64;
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
        let draft = detect::draft_shown(&*st.screen);
        let quiet_ms = st.last_output.elapsed().as_millis() as u64;
        let v = detect::ui(
            &Inputs {
                rows: &rows,
                s1: &st.s1,
                quiet_ms,
                since_send_ms: st.last_send.map(|t| t.elapsed().as_millis() as u64),
                draft,
            },
            &self.cfg.timing,
        );
        // "starting" means claude has not shown its prompt yet. A pane that was idle and now repaints (a resize or a zoom makes claude
        // redraw: the output resets quiet_ms and the input box may be gone for a moment) is not starting: keep idle until the output stops.
        let ui = if v.ui == Ui::Starting && st.ui_last.0 == Ui::Idle && quiet_ms < REPAINT_HOLD_MS { Ui::Idle } else { v.ui };
        if st.ui_last.0 != ui {
            st.ui_last = (ui, Instant::now());
        }
        json!({
            "pane": self.id, "name": self.name, "proc": st.proc, "ui": ui, "size": [st.screen.size().0, st.screen.size().1],
            "since_ms": st.ui_last.1.elapsed().as_millis() as u64,
            "dialog_title": detect::attention_title(&rows, ui),
            "dialog_options": detect::dialog_options(&rows, ui).iter().map(|o| json!({"n": o.n, "text": o.text, "cursor": o.cursor})).collect::<Vec<_>>(),
            "ended_ms": st.ended_at.map(|t| t.elapsed().as_millis() as u64),
            "exit_status": st.exit_status, "pid": st.pid,
            "session_id": st.s1.session_id, "transcript": st.s1.transcript,
            "draft": draft, "held": st.hold.is_some(), "title": st.title, "stopped": st.stopped,
            "mcp": self.mcp.load(Ordering::SeqCst),
            "signals": {"s1_busy": st.s1.busy, "s3_busy": v.s3_busy, "prompt": v.prompt, "healed": v.healed,
                        "quiet_ms": quiet_ms,
                        "submits": st.s1.submits, "stops": st.s1.stops, "attention": st.s1.attention},
        })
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
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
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

    /// Answer the dialog on screen by moving the highlight to choice `choice` and pressing Enter (arrows work whether or not the dialog takes digits).
    /// `title` and `text` are what the asker saw: when the screen shows another dialog, other options, or another text at that place, nothing is typed
    /// (a button tapped on a screen that has moved on must not answer a different question). Returns how many keys were sent.
    pub fn answer_dialog(&self, title: &str, choice: usize, text: &str) -> Result<usize, ApiErr> {
        let keys = {
            let st = self.st.lock().unwrap();
            if st.proc != Proc::Alive {
                return Err(ApiErr::new(code::DEAD, format!("pane {} is not running", self.id)));
            }
            let rows = st.screen.rows();
            let gone = || ApiErr::new(code::DIALOG, "the dialog changed: look again before answering".to_string());
            let Some(kind) = detect::dialog_kind(&rows) else { return Err(gone()) };
            let opts = detect::dialog_options(&rows, kind);
            let (Some(want), Some(at)) = (opts.get(choice), opts.iter().position(|o| o.cursor)) else { return Err(gone()) };
            if detect::attention_title(&rows, kind) != title || want.text != text {
                return Err(gone());
            }
            let mut keys: Vec<String> = vec![(if choice > at { "Down" } else { "Up" }).to_string(); choice.abs_diff(at)];
            keys.push("Enter".into());
            keys
        };
        self.send_keys(&keys)
    }

    // ---- send ------------------------------------------------------------------------------------------------

    /// Type one message (bracketed paste, pause, Enter) and wait for proof that the turn started.
    /// Refuses (never types) when the pane is dead, shows a dialog, is busy (unless queue), or holds a typed draft.
    pub fn send(&self, text: &str, queue: bool, force: bool) -> Result<&'static str, ApiErr> {
        let s = self.state();
        if s["proc"] != json!(Proc::Alive) {
            return Err(ApiErr::new(code::DEAD, format!("pane {} is not running", self.id)));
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
        }
        let was_busy = ui == Ui::Busy;
        let (before_sub, before_size, bracketed) = {
            let st = self.st.lock().unwrap();
            (st.s1.submits, transcript_size(&st.s1), st.screen.modes().bracketed_paste)
        };
        self.set_sending(true);
        let r = self.deliver(text, bracketed, before_sub, before_size, was_busy);
        self.set_sending(false);
        r
    }

    fn deliver(&self, text: &str, bracketed: bool, before_sub: u64, before_size: u64, was_busy: bool) -> Result<&'static str, ApiErr> {
        let io = |e: std::io::Error| ApiErr::new(code::DEAD, format!("write failed: {e}"));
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
        self.write_raw(b"\r").map_err(io)?;
        if let Some(a) = self.wait_ack(before_sub, before_size, was_busy) {
            return Ok(a);
        }
        self.write_raw(b"\r").map_err(io)?;
        if let Some(a) = self.wait_ack(before_sub, before_size, was_busy) {
            return Ok(a);
        }
        Err(ApiErr::new(code::NOT_SUBMITTED, "the pane did not start a turn"))
    }

    /// Proof that the Enter took: the hook said so, the transcript grew, the screen shows work (a pane that was
    /// already busy shows work anyway: there the proof is that the input box emptied).
    fn wait_ack(&self, before_sub: u64, before_size: u64, was_busy: bool) -> Option<&'static str> {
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
                if transcript_size(&st.s1) > before_size {
                    return Some("transcript");
                }
                if !was_busy && detect::busy_shown(&st.screen.rows()) {
                    return Some("screen");
                }
                if was_busy && start.elapsed() >= Duration::from_millis(150) && !detect::draft_shown(&*st.screen) {
                    return Some("box");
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
        let a = p.state();
        assert_eq!(a["dialog_title"], "Do you want to proceed?");
        std::thread::sleep(std::time::Duration::from_millis(120));
        let b = p.state();
        let (q0, q1) = (a["signals"]["quiet_ms"].as_u64().unwrap(), b["signals"]["quiet_ms"].as_u64().unwrap());
        let (e0, e1) = (a["ended_ms"].as_u64().unwrap(), b["ended_ms"].as_u64().unwrap());
        assert!((5000..5100).contains(&q0) && q1 >= q0 + 100 && q1 < q0 + 1000, "quiet_ms {q0} -> {q1}");
        assert!((1000..1100).contains(&e0) && e1 >= e0 + 100 && e1 < e0 + 1000, "ended_ms {e0} -> {e1}");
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
    fn a_dialog_is_answered_by_moving_the_highlight_and_only_when_the_screen_is_still_the_one_that_was_seen() {
        let p = local();
        p.st.lock().unwrap().proc = super::Proc::Alive; // no child behind it: the keys go nowhere, the count of bytes is what is checked
        p.feed(&fixture("permission"));
        let s = p.state();
        let opts = s["dialog_options"].as_array().unwrap();
        assert_eq!(opts.len(), 4);
        assert_eq!((opts[0]["cursor"].as_bool(), opts[0]["n"].as_u64(), opts[0]["text"].as_str()), (Some(true), Some(1), Some("Yes")));
        let title = s["dialog_title"].as_str().unwrap().to_string();
        let text = |i: usize| opts[i]["text"].as_str().unwrap().to_string();
        // the cursor is on 1: choice 3 is two Downs and Enter, choice 1 is just Enter
        assert_eq!(p.answer_dialog(&title, 2, &text(2)).unwrap(), b"\x1b[B\x1b[B\r".len());
        assert_eq!(p.answer_dialog(&title, 0, &text(0)).unwrap(), 1);
        // a button of another screen: nothing is typed
        assert_eq!(p.answer_dialog("Do you want to delete everything?", 0, "Yes").unwrap_err().code, ma_proto::code::DIALOG);
        assert_eq!(p.answer_dialog(&title, 0, "Yes, and wipe the disk").unwrap_err().code, ma_proto::code::DIALOG);
        assert_eq!(p.answer_dialog(&title, 9, "Yes").unwrap_err().code, ma_proto::code::DIALOG);
        // the highlight on the last choice: choice 1 is three Ups and Enter
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&fixture("trust_2_1_353_yes"));
        let s = p.state();
        assert_eq!(s["ui"], "trust");
        let o = s["dialog_options"].as_array().unwrap();
        assert_eq!((o[0]["text"].as_str(), o[1]["cursor"].as_bool()), (Some("No, exit"), Some(true)));
        assert_eq!(p.answer_dialog(s["dialog_title"].as_str().unwrap(), 0, "No, exit").unwrap(), b"\x1b[A\r".len());
        // no dialog on screen: refused
        p.feed(b"\x1b[2J\x1b[H");
        p.feed(&fixture("idle"));
        assert_eq!(p.answer_dialog("x", 0, "Yes").unwrap_err().code, ma_proto::code::DIALOG);
        assert_eq!(p.state()["dialog_options"].as_array().unwrap().len(), 0);
    }

    fn local() -> std::sync::Arc<super::Pane> {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let cfg = std::sync::Arc::new(crate::config::Config::default());
        let spec = ma_proto::SpawnReq { name: "w".into(), argv: vec![], rows: Some(40), cols: Some(120), ..ma_proto::SpawnReq::default() };
        super::Pane::build(1, spec, cfg, tx, None, None)
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/../../fixtures/screens/{name}.ansi", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// The pane's ui as the board reads it when the last output was `quiet_ms` ago.
    fn ui_after(p: &super::Pane, quiet_ms: u64) -> String {
        p.st.lock().unwrap().last_output = std::time::Instant::now() - std::time::Duration::from_millis(quiet_ms);
        p.state()["ui"].as_str().unwrap().to_string()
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
        // 250, not 299: the state is read a moment after the clock is set, and a stalled runner (CI) can add the missing millisecond
        assert_eq!(ui_after(&p, 250), "starting");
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
