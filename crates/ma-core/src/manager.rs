use crate::config::Config;
use crate::pane::{ApiErr, Pane};
use crate::pane::Snap;
use crate::screen::ScreenEvent;
use crate::tap::{Frame, Remote, Tap};
use crossbeam_channel::{bounded, Receiver, Sender};
use ma_proto::{code, BoardItems, SpawnReq};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use crate::handoff::ManagerSnap;
use std::os::fd::{OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// What the UI (or any in-process client) hears about; the headless server drops them.
#[derive(Debug, Clone)]
pub enum UiEvent {
    Dirty(u32),
    Exit(u32),
    Added(u32),
    Removed(u32),
    Screen(u32, ScreenEvent),
    Notify { pane: Option<u32>, text: String, level: String },
    /// The updater's status changed (see `Manager::set_update`)
    Update(Value),
    /// UI side of an attach: the daemon is gone, or another UI took over (the reason)
    Detached(String),
}

/// What the window's updater does when the UI asks (`check`, `auto_on`, `auto_off`, `dismiss`).
pub type UpdateFn = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

pub type LayoutFn = Box<dyn Fn(&str, Option<u32>) -> Result<Value, String> + Send + Sync>;

/// What the window does when the home screen chooses "Resume the last work": the answer says what was resumed.
pub type ResumeFn = Box<dyn Fn() -> Result<Value, String> + Send + Sync>;

pub struct Manager {
    pub cfg: Arc<Config>,
    panes: Mutex<BTreeMap<u32, Arc<Pane>>>,
    next: AtomicU32,
    tx: Sender<UiEvent>,
    rx: Mutex<Option<Receiver<UiEvent>>>,
    sent: Mutex<HashMap<(u32, String), Arc<Mutex<Option<Value>>>>>,
    pub layout: Mutex<Option<LayoutFn>>,
    /// daemon: the attached UI's queue
    attach: Mutex<Option<Arc<Tap>>>,
    /// extra viewers (the remote web page), next to the attached UI
    watchers: Mutex<Vec<Arc<Tap>>>,
    /// daemon: layout requests waiting for the attached UI's answer
    pending_layout: Mutex<HashMap<u64, Sender<Result<Value, String>>>>,
    next_rid: AtomicU64,
    /// daemon: the pane the UI treats as the master
    pub master: AtomicU32,
    /// daemon: the master pane starts at the "type the claude command" prompt (the UI labels it "no claude" until claude shows)
    pub ask_master: AtomicBool,
    /// daemon: the CLAUDE_CONFIG_DIR of the master's claude ('' = default), read from the process of its last tool call: a worker runs under it
    pub master_account: Mutex<Option<String>>,
    /// daemon: a client asked to end the daemon
    pub shutdown: AtomicBool,
    /// daemon: the shutdown is a restart (the manifest is written before the panes end)
    pub restart: AtomicBool,
    /// This process is a daemon (attach mode): its windows restart without it, so what a window restart applies differs (master_status's UPDATE line)
    pub is_daemon: AtomicBool,
    /// A restart waits for the busy panes (restart box, `w`): tools and events start no new turn until it happens or is cancelled.
    pub draining: AtomicBool,
    /// The window's own layout (names, not pane ids), left here by the UI when it ends for a restart: focus, zoom, column, divider, last worker.
    pub ui_state: Mutex<Option<Value>>,
    /// The updater's last status (the `update` event's fields), None before the first one.
    update: Mutex<Option<Value>>,
    /// The report of the last restart's restore (what came back, what did not), for master_status; None when this process was not started by one.
    restore_report: Mutex<Option<String>>,
    /// The open items of the master's focus (see `set_items`), and how often they changed.
    items: Mutex<(u64, BoardItems)>,
    /// The process that owns the tool layer installs this; the UI's requests reach the updater through it.
    pub update_hook: Mutex<Option<UpdateFn>>,
    /// The process that owns the tool layer installs this; the home screen's "Resume the last work" reaches it through the control socket.
    pub resume_hook: Mutex<Option<ResumeFn>>,
    /// Run once, before the panes are ended on purpose (quit, restart): the last chance to write down what is running.
    pub quit_hook: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// UI side: this manager mirrors a daemon
    remote: Option<Arc<dyn Remote>>,
    /// requests being answered, and whether new ones wait (a handoff of the panes to another process is under way)
    reqs: Mutex<(bool, usize)>,
    reqs_cv: Condvar,
    /// the control socket's listener (set by `server::serve_with`): it goes along with a handoff
    pub listener_fd: AtomicI32,
}

/// A request in progress (see `Manager::enter`).
pub struct ReqGuard<'a>(&'a Manager);

impl Drop for ReqGuard<'_> {
    fn drop(&mut self) {
        let mut g = self.0.reqs.lock().unwrap();
        g.1 -= 1;
        self.0.reqs_cv.notify_all();
    }
}

/// The manager as it was frozen for a handoff: what travels, and what to undo if it does not.
pub struct Frozen {
    pub snap: ManagerSnap,
    /// the master fds of the running panes, in the order the snapshot names them (ours: the receiver gets copies)
    pub fds: Vec<RawFd>,
    panes: Vec<Arc<Pane>>,
    was_draining: bool,
}

impl Manager {
    pub fn new(cfg: Config) -> Arc<Manager> {
        Manager::build(cfg, None)
    }

    /// The UI side of a daemon: panes are added by the attach stream, keys and resizes go to `remote`.
    pub fn new_mirror(cfg: Config, remote: Arc<dyn Remote>) -> Arc<Manager> {
        Manager::build(cfg, Some(remote))
    }

    fn build(cfg: Config, remote: Option<Arc<dyn Remote>>) -> Arc<Manager> {
        let (tx, rx) = bounded(4096);
        Arc::new(Manager {
            cfg: Arc::new(cfg),
            panes: Mutex::new(BTreeMap::new()),
            next: AtomicU32::new(1),
            tx,
            rx: Mutex::new(Some(rx)),
            sent: Mutex::new(HashMap::new()),
            layout: Mutex::new(None),
            attach: Mutex::new(None),
            watchers: Mutex::new(vec![]),
            pending_layout: Mutex::new(HashMap::new()),
            next_rid: AtomicU64::new(1),
            master: AtomicU32::new(0),
            ask_master: AtomicBool::new(false),
            master_account: Mutex::new(None),
            shutdown: AtomicBool::new(false),
            restart: AtomicBool::new(false),
            is_daemon: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            ui_state: Mutex::new(None),
            update: Mutex::new(None),
            restore_report: Mutex::new(None),
            items: Mutex::new((0, BoardItems::default())),
            update_hook: Mutex::new(None),
            resume_hook: Mutex::new(None),
            quit_hook: Mutex::new(None),
            remote,
            reqs: Mutex::new((false, 0)),
            reqs_cv: Condvar::new(),
            listener_fd: AtomicI32::new(-1),
        })
    }

    // ---- handoff of the panes to another process --------------------------------------------------------------------

    /// A request of the control socket is answered while the guard lives; waits while the manager is frozen.
    pub fn enter(&self) -> ReqGuard<'_> {
        let mut g = self.reqs.lock().unwrap();
        while g.0 {
            g = self.reqs_cv.wait(g).unwrap();
        }
        g.1 += 1;
        ReqGuard(self)
    }

    /// Like `enter`, but None while frozen: the caller answers "send it again" (code `handoff`) instead of waiting for a process that is about to be replaced.
    pub fn try_enter(&self) -> Option<ReqGuard<'_>> {
        let mut g = self.reqs.lock().unwrap();
        if g.0 {
            return None;
        }
        g.1 += 1;
        Some(ReqGuard(self))
    }

    /// New connections and requests wait (a handoff is under way).
    pub fn frozen(&self) -> bool {
        self.reqs.lock().unwrap().0
    }

    /// Freeze this manager for a handoff: no new request starts, no message is typed, every reader is parked and nothing is written to a pane
    /// from here on. Waits up to `timeout` for what is in flight. Err (nothing changed): why not.
    pub fn handoff_freeze(&self, timeout: Duration) -> Result<Frozen, String> {
        let end = Instant::now() + timeout;
        let was_draining = self.draining.swap(true, Ordering::SeqCst);
        let undo = |m: &Manager, panes: &[Arc<Pane>], msg: String| {
            for p in panes {
                p.thaw();
            }
            m.reqs.lock().unwrap().0 = false;
            m.reqs_cv.notify_all();
            m.draining.store(was_draining, Ordering::SeqCst);
            Err(msg)
        };
        {
            let mut g = self.reqs.lock().unwrap();
            g.0 = true;
            while g.1 > 0 {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    drop(g);
                    return undo(self, &[], "a tool call is still running".into());
                }
                g = self.reqs_cv.wait_timeout(g, left).unwrap().0;
            }
        }
        let panes = self.panes();
        while let Some(p) = panes.iter().find(|p| p.is_sending()) {
            if Instant::now() >= end {
                return undo(self, &[], format!("a message is being typed into {}", p.name));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // park the readers in parallel (each notices within one poll timeout)
        let left = end.saturating_duration_since(Instant::now()).max(Duration::from_millis(500));
        let results: Vec<bool> = std::thread::scope(|s| {
            let hs: Vec<_> = panes.iter().map(|p| s.spawn(move || p.freeze(left))).collect();
            hs.into_iter().map(|h| h.join().unwrap_or(false)).collect()
        });
        if let Some(i) = results.iter().position(|ok| !ok) {
            return undo(self, &panes, format!("the output of {} could not be paused", panes[i].name));
        }
        let mut fds = vec![];
        let mut snaps = vec![];
        for p in &panes {
            let alive = p.st.lock().unwrap().proc == ma_proto::Proc::Alive;
            let fd = if alive { p.master_fd() } else { None };
            if alive && fd.is_none() {
                return undo(self, &panes, format!("{} has no master fd to hand over", p.name));
            }
            let idx = fd.map(|f| {
                fds.push(f);
                fds.len() - 1
            });
            snaps.push(p.snapshot(idx));
        }
        let snap = ManagerSnap {
            v: crate::handoff::HANDOFF_V,
            next: self.next.load(Ordering::SeqCst),
            master: self.master.load(Ordering::SeqCst),
            ask_master: self.ask_master.load(Ordering::SeqCst),
            master_account: self.master_account.lock().unwrap().clone(),
            restore_report: self.restore_report(),
            panes: snaps,
        };
        Ok(Frozen { snap, fds, panes, was_draining })
    }

    /// The handoff failed: everything goes on as it was.
    pub fn handoff_thaw(&self, f: Frozen) {
        for p in &f.panes {
            p.thaw();
        }
        self.reqs.lock().unwrap().0 = false;
        self.reqs_cv.notify_all();
        self.draining.store(f.was_draining, Ordering::SeqCst);
    }

    /// The other side: this (new) manager takes over the panes of a frozen one. `fds` are the master fds in the order the snapshot names them.
    pub fn adopt(&self, snap: ManagerSnap, fds: Vec<OwnedFd>) -> Result<(), String> {
        if snap.v != crate::handoff::HANDOFF_V {
            return Err(format!("the snapshot is version {}, this binary reads version {}", snap.v, crate::handoff::HANDOFF_V));
        }
        let mut fds: Vec<Option<OwnedFd>> = fds.into_iter().map(Some).collect();
        let mut made = vec![];
        for ps in snap.panes {
            let fd = ps.fd.and_then(|i| fds.get_mut(i).and_then(Option::take));
            let id = ps.id;
            let pane = Pane::adopt(ps, fd, self.cfg.clone(), self.tx.clone()).map_err(|e| format!("pane {id}: {}", e.msg))?;
            made.push(pane);
        }
        let mut panes = self.panes.lock().unwrap();
        let top = made.iter().map(|p| p.id).max().unwrap_or(0);
        for p in made {
            panes.insert(p.id, p);
        }
        drop(panes);
        self.next.store(snap.next.max(top + 1), Ordering::SeqCst);
        self.master.store(snap.master, Ordering::SeqCst);
        self.ask_master.store(snap.ask_master, Ordering::SeqCst);
        *self.master_account.lock().unwrap() = snap.master_account;
        if let Some(r) = snap.restore_report {
            self.set_restore_report(r);
        }
        Ok(())
    }

    pub fn remote(&self) -> Option<&Arc<dyn Remote>> {
        self.remote.as_ref()
    }

    pub fn event_sender(&self) -> Sender<UiEvent> {
        self.tx.clone()
    }

    pub fn mirror_add(&self, pane: Arc<Pane>) {
        self.panes.lock().unwrap().insert(pane.id, pane.clone());
        let _ = self.tx.try_send(UiEvent::Added(pane.id));
    }

    pub fn mirror_remove(&self, id: u32) {
        self.panes.lock().unwrap().remove(&id);
        let _ = self.tx.try_send(UiEvent::Removed(id));
    }

    // ---- daemon: the attached UI ---------------------------------------------------------------------------------

    /// Daemon: a UI takes over. Every pane's snapshot and its tap are taken together; a UI that was attached is told and cut off.
    pub fn attach(&self, tap: Arc<Tap>) -> Vec<(Snap, Value)> {
        let panes = self.panes.lock().unwrap();
        let mut slot = self.attach.lock().unwrap();
        if let Some(old) = slot.replace(tap.clone()) {
            old.send(Frame::Json(json!({"ev": "bye", "reason": "another master-agent attach took over"})));
            old.cut();
        }
        panes.values().map(|p| (p.attach(tap.clone()), p.state())).collect()
    }

    /// Daemon: the UI went away (only if it is still the attached one); the panes keep running.
    pub fn detach(&self, tap: &Arc<Tap>) {
        let panes = self.panes.lock().unwrap();
        let mut slot = self.attach.lock().unwrap();
        if slot.as_ref().map_or(false, |t| Arc::ptr_eq(t, tap)) {
            *slot = None;
            for p in panes.values() {
                p.untap();
            }
        }
    }

    pub fn broadcast(&self, v: Value) {
        {
            let mut w = self.watchers.lock().unwrap();
            if !w.is_empty() {
                w.retain(|t| t.send(Frame::Json(v.clone())));
            }
        }
        if let Some(t) = self.attach.lock().unwrap().clone() {
            t.send(Frame::Json(v));
        }
    }

    /// An event for the extra viewers only (the remote page's own state ticker: the attached UI has its own).
    pub fn broadcast_watchers(&self, v: Value) {
        let mut w = self.watchers.lock().unwrap();
        if !w.is_empty() {
            w.retain(|t| t.send(Frame::Json(v.clone())));
        }
    }

    /// An extra viewer (the remote web page): every pane's snapshot, then frames until it is cut. The attached UI is not touched.
    pub fn watch(&self, tap: Arc<Tap>) -> Vec<(Snap, Value)> {
        let panes = self.panes.lock().unwrap();
        self.watchers.lock().unwrap().push(tap.clone());
        panes.values().map(|p| (p.watch(tap.clone()), p.state())).collect()
    }

    pub fn unwatch(&self, tap: &Arc<Tap>) {
        let panes = self.panes.lock().unwrap();
        self.watchers.lock().unwrap().retain(|t| !Arc::ptr_eq(t, tap));
        for p in panes.values() {
            p.unwatch(tap);
        }
    }

    pub fn watched(&self) -> bool {
        !self.watchers.lock().unwrap().is_empty()
    }

    pub fn attached(&self) -> bool {
        self.attach.lock().unwrap().is_some()
    }

    /// Daemon: send the panes' state to the attached UI every now and then (headers, status).
    pub fn spawn_state_ticker(self: &Arc<Self>) {
        let m = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if m.shutdown.load(Ordering::SeqCst) {
                return;
            }
            if m.attached() {
                let states: Vec<Value> = m.panes().iter().map(|p| p.state()).collect();
                m.broadcast(json!({"ev": "state", "panes": states}));
            }
        });
    }

    /// A layout action for the UI that is attached to this daemon: it runs there, the answer comes back as a layout_reply.
    pub fn remote_layout(&self, action: &str, pane: Option<u32>) -> Result<Value, String> {
        let tap = self.attach.lock().unwrap().clone().ok_or("no UI attached: layout is not available")?;
        let rid = self.next_rid.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = bounded(1);
        self.pending_layout.lock().unwrap().insert(rid, tx);
        tap.send(Frame::Json(json!({"ev": "layout", "rid": rid, "action": action, "pane": pane})));
        let r = rx.recv_timeout(std::time::Duration::from_secs(3)).map_err(|_| "the attached UI did not answer".to_string());
        self.pending_layout.lock().unwrap().remove(&rid);
        r?
    }

    pub fn layout_reply(&self, rid: u64, r: Result<Value, String>) {
        if let Some(tx) = self.pending_layout.lock().unwrap().get(&rid) {
            let _ = tx.try_send(r);
        }
    }

    pub fn notify(&self, pane: Option<u32>, text: String, level: String) {
        self.broadcast(json!({"ev": "notify", "pane": pane, "text": text, "level": level}));
        let _ = self.tx.try_send(UiEvent::Notify { pane, text, level });
    }

    /// The updater's status changed: remember it (a UI that attaches later gets it in the attach reply), tell the attached UI, and the in-process one.
    pub fn set_update(&self, v: Value) {
        *self.update.lock().unwrap() = Some(v.clone());
        let mut ev = v.clone();
        if let Value::Object(o) = &mut ev {
            o.insert("ev".into(), "update".into());
        }
        self.broadcast(ev);
        let _ = self.tx.try_send(UiEvent::Update(v));
    }

    /// UI side of an attach: the daemon's status arrived (no broadcast, there is nobody behind us).
    pub fn mirror_update(&self, v: Value) {
        *self.update.lock().unwrap() = Some(v.clone());
        let _ = self.tx.try_send(UiEvent::Update(v));
    }

    pub fn set_restore_report(&self, report: String) {
        *self.restore_report.lock().unwrap() = Some(report);
    }

    pub fn restore_report(&self) -> Option<String> {
        self.restore_report.lock().unwrap().clone()
    }

    /// The master's open items changed: remember them (a UI that attaches later gets them in the attach reply), tell the attached UI, and
    /// redraw the in-process one. Same items as before: nothing happens.
    pub fn set_items(&self, v: BoardItems) {
        {
            let mut g = self.items.lock().unwrap();
            if g.1 == v {
                return;
            }
            *g = (g.0 + 1, v.clone());
        }
        self.broadcast(self.items_event(&v));
        let _ = self.tx.try_send(UiEvent::Dirty(self.master.load(Ordering::SeqCst)));
    }

    /// UI side of an attach: the daemon's items arrived (no broadcast, there is nobody behind us).
    pub fn mirror_items(&self, v: BoardItems) {
        {
            let mut g = self.items.lock().unwrap();
            if g.1 == v {
                return;
            }
            *g = (g.0 + 1, v);
        }
        let _ = self.tx.try_send(UiEvent::Dirty(self.master.load(Ordering::SeqCst)));
    }

    /// The open items of the master's focus (empty until the first `set_items`).
    pub fn board_items(&self) -> BoardItems {
        self.items.lock().unwrap().1.clone()
    }

    /// How many times the items changed: a drawing that cached them knows when to read again.
    pub fn items_generation(&self) -> u64 {
        self.items.lock().unwrap().0
    }

    /// `{"ev":"items","focus","items":[...],"legacy":N,"unreadable":bool,"done":[...]}`, also the attach reply's `"items"` (without `ev`).
    pub fn items_event(&self, v: &BoardItems) -> Value {
        let mut ev = serde_json::to_value(v).unwrap_or_else(|_| json!({}));
        ev["ev"] = "items".into();
        ev
    }

    pub fn update_status(&self) -> Option<Value> {
        self.update.lock().unwrap().clone()
    }

    /// The UI asks the updater for something: through the daemon when this window is attached to one, else to the hook of this process.
    pub fn update_action(&self, action: &str) -> Result<(), String> {
        if let Some(r) = &self.remote {
            r.update(action);
            return Ok(());
        }
        match self.update_hook.lock().unwrap().as_ref() {
            Some(f) => f(action),
            None => Err("no updater in this process".into()),
        }
    }

    /// The home screen asks this window to resume the last saved work (see master-agent's resume.rs).
    pub fn resume_last(&self) -> Result<Value, String> {
        match self.resume_hook.lock().unwrap().as_ref() {
            Some(f) => f(),
            None => Err("this window cannot resume saved work".into()),
        }
    }

    /// The panes are about to be ended on purpose (quit, restart): runs the quit hook.
    pub fn quitting(&self) {
        if let Some(f) = self.quit_hook.lock().unwrap().as_ref() {
            f();
        }
    }

    /// The single event stream for the UI; None after the first call.
    pub fn take_events(&self) -> Option<Receiver<UiEvent>> {
        self.rx.lock().unwrap().take()
    }

    pub fn sender(&self) -> Sender<UiEvent> {
        self.tx.clone()
    }

    pub fn pane(&self, id: u32) -> Result<Arc<Pane>, ApiErr> {
        self.panes.lock().unwrap().get(&id).cloned().ok_or_else(|| ApiErr::new(code::NO_PANE, format!("no pane {id}")))
    }

    pub fn panes(&self) -> Vec<Arc<Pane>> {
        self.panes.lock().unwrap().values().cloned().collect()
    }

    pub fn spawn(&self, spec: SpawnReq) -> Result<Arc<Pane>, ApiErr> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        // the panes lock is held across the start so an attach cannot slip in between the tap and the insert
        let mut panes = self.panes.lock().unwrap();
        let tap = self.attach.lock().unwrap().clone();
        let pane = Pane::new(id, spec, self.cfg.clone(), self.tx.clone(), tap)?;
        // the extra viewers get the pane's snapshot with its "added", taken as they are registered: no byte lost or doubled
        for w in self.watchers.lock().unwrap().iter() {
            let snap = pane.watch(w.clone());
            let mut i = snap.info;
            i["ev"] = "added".into();
            i["snap"] = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &snap.ansi).into();
            w.send(Frame::Json(i));
        }
        panes.insert(id, pane.clone());
        drop(panes);
        let _ = self.tx.try_send(UiEvent::Added(id));
        Ok(pane)
    }

    pub fn respawn(&self, id: u32, argv: Vec<String>, env: Option<BTreeMap<String, String>>, cwd: Option<String>) -> Result<Arc<Pane>, ApiErr> {
        let pane = self.pane(id)?;
        if let Some(r) = &self.remote {
            r.respawn(id, argv);
            return Ok(pane);
        }
        let mut spec = pane.st.lock().unwrap().spec.clone();
        spec.argv = argv;
        if let Some(e) = env {
            spec.env = e;
        }
        if let Some(c) = cwd {
            spec.cwd = c;
        }
        pane.kill(true);
        spec.rows = Some(pane.st.lock().unwrap().screen.size().0);
        spec.cols = Some(pane.st.lock().unwrap().screen.size().1);
        pane.start(spec)?;
        Ok(pane)
    }

    pub fn kill(&self, id: u32, remove: bool, drop_hold: bool) -> Result<(), ApiErr> {
        let pane = self.pane(id)?;
        pane.kill(drop_hold);
        if remove {
            self.panes.lock().unwrap().remove(&id);
            self.broadcast(json!({"ev": "removed", "pane": id}));
            let _ = self.tx.try_send(UiEvent::Removed(id));
        }
        Ok(())
    }

    /// One message, once: a repeat of the same msg_id (a retry after a socket error) returns the first result.
    pub fn send(&self, id: u32, msg_id: Option<String>, text: String, queue: bool, force: bool, buffered: bool) -> Result<Value, ApiErr> {
        let pane = self.pane(id)?;
        if self.draining.load(Ordering::SeqCst) {
            return Err(ApiErr::new(code::BUSY, "the window is restarting after the current turns: nothing new is sent"));
        }
        let slot = msg_id.as_ref().map(|m| {
            let mut sent = self.sent.lock().unwrap();
            if sent.len() > 512 {
                sent.clear();
            }
            sent.entry((id, m.clone())).or_default().clone()
        });
        let mut guard = slot.as_ref().map(|s| s.lock().unwrap());
        if let Some(Some(done)) = guard.as_deref() {
            return Ok(done.clone());
        }
        let text = if buffered {
            pane.st.lock().unwrap().hold.clone().ok_or_else(|| ApiErr::new(code::NO_HOLD, "nothing is held"))?
        } else {
            text
        };
        let ack = pane.send(&text, queue, force)?;
        if buffered {
            pane.st.lock().unwrap().hold = None;
        }
        let r = json!({"delivered": true, "ack": ack});
        if let Some(g) = guard.as_deref_mut() {
            *g = Some(r.clone());
        }
        Ok(r)
    }

    /// Named keys into a pane, no Enter added (see [`crate::keys`]); the bytes written.
    pub fn keys(&self, id: u32, keys: &[String]) -> Result<usize, ApiErr> {
        self.pane(id)?.send_keys(keys)
    }

    pub fn hook_settings(&self) -> String {
        let q = format!("'{}'", self.cfg.exe.display().to_string().replace('\'', r"'\''"));
        let mut hooks = serde_json::Map::new();
        for ev in ["UserPromptSubmit", "PreToolUse", "PostToolUse", "Notification", "Stop", "SessionStart", "SessionEnd"] {
            hooks.insert(ev.into(), json!([{"hooks": [{"type": "command", "command": format!("{q} hook {ev}")}]}]));
        }
        json!({"hooks": hooks}).to_string()
    }
}
