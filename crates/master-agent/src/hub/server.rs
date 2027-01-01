//! The hub: one per Mac. Devices reach it on one port; every master-agent window and daemon dials its unix socket and says what it holds.
//! The hub keeps the paired devices, checks what each may do and passes a device's requests to the window that owns the pane.
//!
//! ```text
//! device ── WebSocket, sealed ──> hub <── hub.sock (this user only) ── window, window, daemon (link.rs)
//!                                  ^───── hub.sock ── the window's panel, `master-agent hub ...` (admin)
//! ```
//! It listens on the network only while a device is paired or a code is on offer, and without either it ends (`Options::wait`).
use super::net;
use super::relay;
use super::store::{Config, Device, Store};
use super::secret;
use super::summary;
use super::unlock::{self, Lock};
use super::wire::{self, B64, B64URL};
use crate::remote::{self, auth::clean_label, Mode, Tailnet};
use base64::Engine as _;
use crossbeam_channel::{after, bounded, select, unbounded, Receiver, Sender};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};
use zeroize::Zeroizing;

/// The version of the windows' link; the hub takes this one and the one before.
pub const LINK: u64 = 1;
const HELLO_WAIT: Duration = Duration::from_secs(5);
/// A device pings every few seconds: one that said nothing for this long is gone.
const IDLE: Duration = Duration::from_secs(40);
/// Paired devices connected at once.
const MAX_CONNS: usize = 64;
/// Connections that have not proved a key yet, all together and from one address. Full: the oldest is dropped for the newest, so that
/// somebody who holds connections open cannot keep a paired phone out.
const MAX_WAITING: usize = 32;
const MAX_WAITING_IP: usize = 8;
/// A bound on threads while dropped connections wind down.
const MAX_THREADS: usize = 256;
/// Connections through the relay that have not proved a key yet. They have no address of their own: the relay is their one bucket.
const MAX_WAITING_RELAY: usize = 8;
/// Over a phone's connection the hello may take longer.
const HELLO_WAIT_RELAY: Duration = Duration::from_secs(10);
/// The most devices the relay is told of (its limit): the most recently seen.
const MAX_ALLOW: usize = 64;
/// The longest relay address an app is believed to be built with.
const MAX_RELAY_URL: usize = 300;
/// The biggest message the relay passes to a phone.
const MAX_RELAY_DOWN: usize = 2 << 20;
const MAX_PER_SEC: u32 = 300;
/// Tried first when this hub has no port yet; taken: any free one. Kept from then on (hub.json).
const PORT: u16 = 47832;
/// Behind `tailscale serve`: the only address the web page is served from.
const WEB_ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 47833);
pub const WEB_TARGET: &str = "http://127.0.0.1:47833";
const PLAIN_PAGE: &str = "The web page is served over HTTPS only. On the Mac, open the hub panel (Ctrl-] m) and press s, then w, for its link.";
/// A window that did not answer a request in this long never will.
const ANSWER_WAIT: Duration = Duration::from_secs(60);
/// A relay's ticket is a few hundred bytes; an FCM one, the longest, stays under this.
const MAX_TICKET: usize = 2048;
/// Frames a slow device may fall behind before it is dropped.
const QUEUE: usize = 1024;

/// How long a master stays idle after working before its turn counts as over. claude is idle for a moment between two turns of one
/// stop (a queued event is typed, a Stop hook sends it back to work): that is not a stop to tell of.
const SETTLE: Duration = Duration::from_secs(6);
/// How long a window has to say what its master reported: then the stop is told without it.
const SAID_WAIT: Duration = Duration::from_secs(3);

/// A pane began to wait for an answer, or a master's turn ended: the seam for the notification relay.
pub struct Attention<'a> {
    pub devices: &'a [Device],
    pub mac_id: &'a str,
    pub mac: &'a str,
    pub master_id: &'a str,
    pub master: &'a str,
    pub pane: u64,
    pub worker: &'a str,
    /// "master" or "worker"
    pub role: &'a str,
    /// the question's id; of a turn that ended, the stop's
    pub ask: &'a str,
    /// no question: the master's turn is over. Only for a device that asked for these.
    pub stop: bool,
    /// of a stop: what the master reported, as plain text with no secret in it; empty when it is not known
    pub text: &'a str,
    /// every question of this window that still waits, "pane:ask", and the master's last stop
    pub open: &'a [String],
}

/// Questions stopped waiting, with nothing new to tell of: the phone removes their notifications.
pub struct Over<'a> {
    pub devices: &'a [Device],
    pub mac_id: &'a str,
    /// None: every window of this Mac
    pub master_id: Option<&'a str>,
    /// what still waits there, "pane:ask"
    pub open: &'a [String],
}

/// How a phone that is not looking hears it is needed: through the relay ([super::push]), or not at all ([NoPush]).
pub trait Push: Send + Sync {
    /// Called with the hub's state locked: it must not wait.
    fn attention(&self, what: &Attention);
    /// Called with the hub's state locked, like `attention`.
    fn over(&self, _what: &Over) {}
    /// Wait a little for what is queued to leave; the process is about to end.
    fn flush(&self) {}
    /// The relay a phone registers with for this hub; None: this hub sends no notifications.
    fn url(&self) -> Option<&str> {
        None
    }
    /// Tickets that turned out to be dead since the last call: the hub forgets them.
    fn gone(&self) -> Vec<String> {
        vec![]
    }
}
pub struct NoPush;
impl Push for NoPush {
    fn attention(&self, _: &Attention) {}
}

pub struct Options {
    pub dir: PathBuf,
    pub sock: PathBuf,
    /// the one address to listen on, instead of this Mac's
    pub listen: Option<SocketAddr>,
    /// where the HTTPS front of the web page sends its requests: WEB_ADDR when Tailscale serves it; with `listen`, only what is named here
    pub web_listen: Option<SocketAddr>,
    /// how long a pairing code lives
    pub pair_ttl: Duration,
    /// how long a hub with no paired device waits for its first code before it ends (zero: it does not start); None: it stays (the demo)
    pub wait: Option<Duration>,
    /// the code stays good after a device used it (the sample hub of `hub demo` only)
    pub reusable_code: bool,
    /// what a device calls this Mac, instead of its own name
    pub name: Option<String>,
    /// the screen `unlock` types into
    pub screen: Arc<dyn unlock::Screen>,
}

struct Code {
    secret: [u8; 32],
    mode: Mode,
    until: Instant,
    /// it offers the relay: the QR carries it, and a phone that takes it may use it
    remote: bool,
}

enum Out {
    Msg(Value),
    Bye(&'static str),
}

struct Phone {
    device: String,
    tx: Sender<Out>,
    /// for a device that stopped reading: its socket is shut, which ends its threads
    sock: TcpStream,
    /// it came through the relay
    relayed: bool,
    /// the phone app, not a browser: it alone may lock and unlock the screen
    app: bool,
    /// what it was last told of the screen ([tell_screen]); None: nothing
    told: Option<&'static str>,
    /// a widget looking by itself: it is not the person using the phone, so it keeps no pairing alive and no window awake
    probe: bool,
}

impl Phone {
    fn send(&self, o: Out) {
        if self.tx.try_send(o).is_err() {
            let _ = self.sock.shutdown(Shutdown::Both);
        }
    }
}

struct Source {
    conn: u64,
    pid: Option<u32>,
    tx: Sender<Value>,
    kind: String,
    name: String,
    path: String,
    state: Value,
    /// the questions already told to [Push]
    asked: HashSet<String>,
    /// the master worked since its last stop, and since when it has been idle
    worked: bool,
    idle_since: Option<Instant>,
    /// the id of the last stop told of: a device keeps that notification until it has read the chat
    stop: Option<String>,
    /// the reply the last stop's notification told, as (where it stands, its words): a turn that said nothing does not repeat it
    said: Option<(u64, String)>,
    /// the window is this program: what it says of its panes is believed when a secret is asked for
    ours: bool,
}

impl Source {
    fn panes(&self) -> impl Iterator<Item = &Value> {
        self.state["panes"].as_array().into_iter().flatten()
    }

    fn master_pane(&self) -> Option<&Value> {
        self.panes().find(|p| p["role"] == "master")
    }

    /// The questions that wait, as (their "pane:ask", the pane, the question's id).
    fn waiting(&self) -> impl Iterator<Item = (String, &Value, &str)> {
        self.panes().filter_map(|p| p["ask"]["id"].as_str().map(|ask| (format!("{}:{ask}", p["pane"]), p, ask)))
    }

    /// What a note says must stay on the phone: the waiting questions and the master's last stop.
    fn open(&self) -> Vec<String> {
        let stop = self.stop.as_ref().and_then(|s| self.master_pane().map(|p| format!("{}:{s}", p["pane"])));
        self.waiting().map(|w| w.0).chain(stop).collect()
    }

    /// Follows the master through its turn. A turn that stops on a question is told of by the question.
    fn follow(&mut self) {
        let Some((alive, ui, asks)) = self.master_pane().map(|p| (p["proc"] == "alive", p["ui"].as_str().unwrap_or("").to_string(), !p["ask"].is_null())) else { return };
        if alive && asks {
            (self.worked, self.idle_since) = (false, None);
        } else if alive && ui == "busy" {
            (self.worked, self.idle_since) = (true, None);
        } else if alive && ui == "idle" && self.worked {
            self.idle_since.get_or_insert_with(Instant::now);
        } else {
            self.idle_since = None;
        }
    }

    fn master(&self, id: &str) -> Value {
        let mut m = match &self.state {
            Value::Object(o) => o.clone(),
            _ => Map::new(),
        };
        if let (Some(stop), Some(panes)) = (&self.stop, m.get_mut("panes").and_then(Value::as_array_mut)) {
            for p in panes.iter_mut().filter(|p| p["role"] == "master") {
                p["stop"] = stop.clone().into();
            }
        }
        m.insert("id".into(), id.into());
        m.insert("kind".into(), self.kind.clone().into());
        m.insert("name".into(), self.name.clone().into());
        m.insert("path".into(), self.path.clone().into());
        Value::Object(m)
    }
}

/// A stop not told yet: its window is asked what the master reported.
struct Telling {
    source: String,
    stop: String,
    at: Instant,
}

struct Pending {
    phone: u64,
    rid: Value,
    source: String,
    at: Instant,
}

struct State {
    cfg: Config,
    devices: Vec<Device>,
    /// last-seen times not yet written
    dirty: bool,
    code: Option<Code>,
    sources: BTreeMap<String, Source>,
    phones: HashMap<u64, Phone>,
    watchers: HashMap<u64, Sender<Value>>,
    pending: HashMap<u64, Pending>,
    /// by the request id the window answers to
    telling: HashMap<u64, Telling>,
    listeners: Vec<(SocketAddr, bool, Arc<AtomicBool>)>,
    /// the loopback listener behind the HTTPS page
    web: Option<(SocketAddr, Arc<AtomicBool>)>,
    /// the Host the page is served under, or why there is no page
    web_host: Result<String, String>,
    plan: net::Plan,
    bind_error: Option<String>,
    tail: Result<Tailnet, String>,
    tail_at: Option<Instant>,
    next: u64,
    /// there is a relay to send notifications through
    notifications: bool,
    /// its address
    push_at: Option<String>,
    /// a secret is being asked for: one at a time
    asking: bool,
    /// secret requests still waiting to learn which pane they come from
    naming: usize,
    secret: Option<Asked>,
    /// when each pane asked (by the pid of the pane's process; 0: not from a pane)
    asks: HashMap<u32, Vec<Instant>>,
    /// when a request was refused after its target was looked at
    refused: Vec<Instant>,
    /// panes a phone refused to hear from again, until the hub restarts
    blocked: HashSet<u32>,
    /// the relay's address and this Mac's room there; None: no relay is set up
    relay_at: Option<(String, String)>,
    /// what the watchers were last told of the relay
    relay_state: relay::State,
    unlock: unlock::Limits,
    /// the screen as last looked at, while unlocking from the phone is on
    screen: Lock,
    /// the screen is being locked: one at a time
    locking: bool,
    can_type: bool,
    /// a device was paired or a code on offer at some time: once neither is, the hub ends without waiting
    had_one: bool,
}

/// The secret a phone is asked for now.
struct Asked {
    id: String,
    /// what a device with control is told, without the time left
    event: Value,
    /// a whole form: its answers are sealed under their own label
    form: bool,
    /// the hub's one-time key of this request
    key: Zeroizing<[u8; 32]>,
    until: Instant,
    /// taken by the first answer
    tx: Option<Sender<Answer>>,
}

impl Asked {
    fn event(&self) -> Value {
        let mut e = self.event.clone();
        e["left_ms"] = (self.until.saturating_duration_since(Instant::now()).as_millis() as u64).into();
        e
    }
}

enum Answer {
    Value(Zeroizing<String>),
    Cancelled(&'static str),
    Blocked,
    /// no dialog could be shown and no phone is there to ask
    Nobody,
}

struct Hub {
    started: Instant,
    opts: Options,
    store: Store,
    name: String,
    local: Option<String>,
    push: Box<dyn Push>,
    st: Mutex<State>,
    conns: AtomicUsize,
    /// connections before their hello: id, address, the socket to shut it by (oldest first)
    waiting: Mutex<Vec<(u64, IpAddr, TcpStream)>>,
    quit: AtomicBool,
    /// watched by a device: the windows look more often
    watched: AtomicBool,
    relay: OnceLock<relay::Remote>,
    /// relay connections before their hello (oldest first), apart from the LAN's
    waiting_relay: Mutex<Vec<(u64, TcpStream)>>,
    /// keeps the Mac from sleeping while it is to be reached through the relay
    awake: Mutex<Option<std::process::Child>>,
    /// macOS was asked for Accessibility in this run, at most once
    ask: unlock::AskOnce,
}

fn now_ms() -> u64 {
    remote::unix_ms()
}

/// Run until told to quit (`hub.sock`) or `stop` says so. Returns at once when another hub already answers on the socket.
pub fn run(opts: Options, push: Box<dyn Push>, stop: &dyn Fn() -> bool) -> std::io::Result<()> {
    let store = Store::open(&opts.dir)?;
    if opts.wait == Some(Duration::ZERO) && !store.devices().iter().any(|d| !d.expired(now_ms())) {
        eprintln!("hub: no paired device: not running (`master-agent hub pair` starts it)");
        return Ok(());
    }
    // one hub per folder, whoever starts it: windows that find none may start several at once
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(opts.dir.join("hub.lock"))?;
    let mut free = false;
    // a hub that is just ending has given up its socket and not yet its lock: a moment's patience
    for _ in 0..20 {
        free = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        if free || UnixStream::connect(&opts.sock).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !free || UnixStream::connect(&opts.sock).is_ok() {
        eprintln!("hub: already running ({})", opts.sock.display());
        return Ok(());
    }
    let cfg = store.config()?;
    let devices = store.devices();
    let listener = ma_core::server::bind(&opts.sock)?;
    let hub = Arc::new(Hub {
        started: Instant::now(),
        name: opts.name.clone().unwrap_or_else(net::computer_name),
        local: net::local_name(),
        st: Mutex::new(State {
            cfg,
            devices,
            dirty: false,
            code: None,
            sources: BTreeMap::new(),
            phones: HashMap::new(),
            watchers: HashMap::new(),
            pending: HashMap::new(),
            telling: HashMap::new(),
            listeners: vec![],
            web: None,
            web_host: Err(remote::NO_HTTPS.into()),
            plan: net::Plan::default(),
            bind_error: None,
            tail: Err("Tailscale has not been asked yet".into()),
            tail_at: None,
            next: 0,
            notifications: push.url().is_some(),
            push_at: push.url().map(String::from),
            asking: false,
            secret: None,
            naming: 0,
            asks: HashMap::new(),
            refused: Vec::new(),
            blocked: HashSet::new(),
            relay_at: None,
            relay_state: relay::State::Off,
            unlock: unlock::Limits::default(),
            screen: Lock::Unknown,
            locking: false,
            can_type: false,
            had_one: false,
        }),
        push,
        conns: AtomicUsize::new(0),
        waiting: Mutex::new(vec![]),
        quit: AtomicBool::new(false),
        watched: AtomicBool::new(false),
        relay: OnceLock::new(),
        waiting_relay: Mutex::new(vec![]),
        awake: Mutex::new(None),
        ask: unlock::AskOnce::default(),
        store,
        opts,
    });
    // the relay of remote access is the one of notifications, unless `remote.url` names another
    if let Some(url) = super::push::remote_relay(&hub.opts.dir, hub.push.url()) {
        let weak = Arc::downgrade(&hub);
        let identity = relay::Identity::new(&hub.st.lock().unwrap().cfg.identity);
        let remote = relay::Remote::start(&url, identity, move |data| {
            if let Some(hub) = weak.upgrade() {
                relayed(&hub, data);
            }
        });
        if let Some(remote) = remote {
            hub.st.lock().unwrap().relay_at = Some((remote.url.clone(), remote.room.clone()));
            let _ = hub.relay.set(remote);
        }
    }
    {
        let hub = hub.clone();
        std::thread::spawn(move || local_accept(hub, listener));
    }
    let mut binary = Binary::now();
    let mut ticks = 0u64;
    while !hub.quit.load(Ordering::SeqCst) && !stop() {
        hub.tick();
        if hub.quit.load(Ordering::SeqCst) {
            break;
        }
        if ticks.is_multiple_of(5) {
            hub.look_at_screen();
        }
        ticks += 1;
        if ticks.is_multiple_of(50) {
            if binary.replaced() {
                hub.shutdown();
                binary.exec();
            }
            // a /tmp sweeper took the socket file: make it again (the connections that are up stay)
            if !hub.opts.sock.exists() && !hub.quit.load(Ordering::SeqCst) {
                match ma_core::server::bind(&hub.opts.sock) {
                    Ok(listener) => {
                        let hub = hub.clone();
                        std::thread::spawn(move || local_accept(hub, listener));
                    }
                    Err(e) => eprintln!("hub: cannot make {} again: {e}", hub.opts.sock.display()),
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    hub.shutdown();
    // the next hub may start while the last notes leave (the removal of a revoked phone's notifications)
    drop(lock);
    hub.push.flush();
    Ok(())
}

/// The binary this hub runs from: an update replaces it, and the hub then runs the new one.
struct Binary {
    path: PathBuf,
    stamp: Option<(std::time::SystemTime, u64, u64)>,
    seen: Option<(std::time::SystemTime, u64, u64)>,
}

impl Binary {
    fn stamp(path: &std::path::Path) -> Option<(std::time::SystemTime, u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path).ok()?;
        Some((m.modified().ok()?, m.len(), m.ino()))
    }
    fn now() -> Binary {
        let path = std::env::current_exe().unwrap_or_default();
        Binary { stamp: Binary::stamp(&path), seen: None, path }
    }
    /// Another file, the same at two looks in a row, that runs.
    fn replaced(&mut self) -> bool {
        let now = Binary::stamp(&self.path);
        if now.is_none() || now == self.stamp {
            return false;
        }
        if now != self.seen {
            self.seen = now;
            return false;
        }
        std::process::Command::new(&self.path).arg("--version").stdout(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
    }
    fn exec(&self) {
        use std::os::unix::process::CommandExt;
        let e = std::process::Command::new(&self.path).args(std::env::args_os().skip(1)).exec();
        eprintln!("hub: cannot run the new binary: {e}");
    }
}

impl Hub {
    fn tick(self: &Arc<Self>) {
        self.look_for_tailscale();
        let mut guard = self.st.lock().unwrap();
        let st = &mut *guard;
        let now = now_ms();
        let connected: HashSet<String> = st.phones.values().filter(|p| !p.probe).map(|p| p.device.clone()).collect();
        for ticket in self.push.gone() {
            for d in st.devices.iter_mut().filter(|d| d.push.as_ref() == Some(&ticket)) {
                d.push = None;
                st.dirty = true;
            }
        }
        let before = st.devices.len();
        st.devices.retain(|d| connected.contains(&d.id) || !d.expired(now));
        for d in st.devices.iter_mut().filter(|d| connected.contains(&d.id)) {
            if now.saturating_sub(d.last_seen_ms) > 60_000 {
                d.last_seen_ms = now;
                st.dirty = true;
            }
        }
        if st.devices.len() != before {
            st.dirty = true;
        }
        stopped(self, st);
        let spent = st.code.as_ref().is_some_and(|c| Instant::now() >= c.until);
        if spent {
            st.code = None;
        }
        if st.dirty {
            self.save(st);
        }
        let late: Vec<u64> = st.pending.iter().filter(|(_, p)| p.at.elapsed() > ANSWER_WAIT).map(|(k, _)| *k).collect();
        for k in late {
            if let Some(p) = st.pending.remove(&k) {
                refuse(st, p.phone, &p.rid, "gone", "the window did not answer");
            }
        }
        let changed = self.listen(st);
        let relay_state = self.relay.get().map_or(relay::State::Off, |r| r.state());
        let relay_changed = std::mem::replace(&mut st.relay_state, relay_state) != relay_state;
        if changed || spent || relay_changed || st.devices.len() != before {
            tell_watchers(st);
        }
        self.leave_if_idle(st);
    }

    /// The hub is there for a paired device or a code on offer (and finishes a secret it is asking for). With neither it ends: at once when
    /// it had one before, else after the wait for a first code.
    fn leave_if_idle(&self, st: &mut State) {
        let Some(wait) = self.opts.wait else { return };
        if (st.asking || st.naming > 0) && st.devices.is_empty() && st.code.is_none() {
            return;
        }
        if !st.devices.is_empty() || st.code.is_some() {
            st.had_one = true;
        } else if (st.had_one || self.started.elapsed() >= wait) && !self.quit.load(Ordering::SeqCst) {
            eprintln!("hub: no paired device and no code on offer: stopping");
            self.leave();
        }
    }

    /// End the main loop. The socket goes at once: whoever asks next starts a new hub rather than talk to this one.
    fn leave(&self) {
        self.quit.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.opts.sock);
    }

    /// Ask Tailscale every half minute, when its addresses are served (its command can take seconds: never under the lock).
    fn look_for_tailscale(&self) {
        {
            let mut st = self.st.lock().unwrap();
            let wanted = self.opts.listen.is_none();
            if !wanted || st.tail_at.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
                return;
            }
            st.tail_at = Some(Instant::now());
        }
        let t = remote::tailnet();
        let web = remote::web_host(WEB_TARGET);
        let mut st = self.st.lock().unwrap();
        (st.tail, st.web_host) = (t, web);
    }

    /// Ask macOS once per run for the permission unlocking needs, while it is missing.
    fn ask_permission(&self) {
        if self.ask.request(&*self.opts.screen) {
            eprintln!("hub: asked macOS for Accessibility: System Settings > Privacy & Security > Accessibility");
        }
    }

    /// Once a second while the owner has unlocking on: what the devices that may unlock are told.
    fn look_at_screen(&self) {
        if !self.st.lock().unwrap().cfg.unlock {
            return;
        }
        self.ask_permission();
        let (lock, can_type) = (self.opts.screen.lock(), self.opts.screen.permitted());
        let mut st = self.st.lock().unwrap();
        (st.screen, st.can_type) = (lock, can_type);
        if lock == Lock::Unlocked {
            st.unlock.forgive();
        }
        tell_screen(&mut st);
    }

    fn save(&self, st: &mut State) {
        match self.store.save_devices(&st.devices) {
            Ok(()) => st.dirty = false,
            Err(e) => eprintln!("hub: cannot save the paired devices: {e}"),
        }
    }

    /// Listeners as the plan says: none without a device or a code. Returns whether what a device is told changed.
    fn listen(self: &Arc<Self>, st: &mut State) -> bool {
        let wanted = !st.devices.is_empty() || st.code.is_some();
        let lan = if self.opts.listen.is_some() { vec![] } else { crate::remote::interfaces() };
        let plan = net::plan(net::parse(st.cfg.net.as_deref()), self.opts.listen, &lan, &st.tail, self.local.as_deref());
        let binds = if wanted { plan.binds.clone() } else { vec![] };
        // an address that is gone, or not wanted: its accept loop is woken to end
        st.listeners.retain(|(addr, _, stop)| {
            let keep = binds.iter().any(|b| b.0 == addr.ip());
            if !keep {
                stop.store(true, Ordering::SeqCst);
                let _ = TcpStream::connect_timeout(addr, Duration::from_millis(200));
            }
            keep
        });
        let mut error = None;
        for (ip, tailnet) in binds {
            if st.listeners.iter().any(|(a, _, _)| a.ip() == ip) {
                continue;
            }
            // the port named with --listen, else the one this hub chose the first time
            let port = self.opts.listen.map(|a| a.port()).filter(|p| *p != 0).unwrap_or(st.cfg.port);
            let bound = match port {
                0 if self.opts.listen.is_none() => TcpListener::bind((ip, PORT)).or_else(|_| TcpListener::bind((ip, 0))),
                p => TcpListener::bind((ip, p)),
            };
            match bound.and_then(|l| l.local_addr().map(|a| (l, a))) {
                Ok((l, addr)) => {
                    if st.cfg.port != addr.port() {
                        st.cfg.port = addr.port();
                        let _ = self.store.save_config(&st.cfg);
                    }
                    let stop = Arc::new(AtomicBool::new(false));
                    st.listeners.push((addr, tailnet, stop.clone()));
                    let hub = self.clone();
                    std::thread::spawn(move || accept(hub, l, stop, tailnet, false));
                }
                Err(e) => error = Some(format!("cannot listen on {ip}:{port}: {e}")),
            }
        }
        // the page's own listener: up while something is served and there is an HTTPS front to send it here
        let at = if self.opts.listen.is_some() { self.opts.web_listen } else { st.web_host.is_ok().then_some(WEB_ADDR) };
        match at.filter(|_| wanted) {
            Some(at) if st.web.is_none() => match TcpListener::bind(at).and_then(|l| l.local_addr().map(|a| (l, a))) {
                Ok((l, addr)) => {
                    if self.opts.listen.is_some() {
                        st.web_host = Ok(addr.to_string());
                    }
                    let stop = Arc::new(AtomicBool::new(false));
                    st.web = Some((addr, stop.clone()));
                    let hub = self.clone();
                    std::thread::spawn(move || accept(hub, l, stop, true, true));
                }
                Err(e) => error = Some(format!("the web page: cannot listen on {at}: {e}")),
            },
            Some(_) => {}
            None => stop_web(st),
        }
        st.bind_error = error;
        self.sync_relay(st);
        let changed = st.plan != plan;
        if changed {
            st.plan = plan;
            let addrs = addrs(st);
            for p in st.phones.values() {
                p.send(Out::Msg(json!({"ev": "addrs", "addrs": addrs})));
            }
        }
        changed
    }

    /// Tell the relay link who may come in, and keep the Mac awake while anybody may.
    fn sync_relay(&self, st: &State) {
        let Some(relay) = self.relay.get() else { return };
        let now = now_ms();
        let mut devices: Vec<&Device> = st.devices.iter().filter(|d| d.remote && !d.expired(now)).collect();
        devices.sort_by_key(|d| std::cmp::Reverse(d.last_seen_ms));
        let allow: Vec<String> = devices.iter().take(MAX_ALLOW).map(|d| wire::token_hash(&wire::relay_token(&d.key))).collect();
        let pair = st.code.as_ref().filter(|c| c.remote && Instant::now() < c.until).map(|c| wire::token_hash(&wire::pair_token(&c.secret)));
        let want = (!allow.is_empty() || pair.is_some()).then_some(relay::Want { allow, pair });
        self.keep_awake(want.is_some());
        relay.want(want);
    }

    /// `caffeinate -s`: no sleep while plugged in, and no say on battery. It watches this process, so that it never outlives the hub.
    fn keep_awake(&self, on: bool) {
        let mut awake = self.awake.lock().unwrap();
        let running = awake.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if on == running {
            return;
        }
        if !on {
            if let Some(mut c) = awake.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            return;
        }
        // a test names a stand-in
        let named = std::env::var_os("MASTER_AGENT_CAFFEINATE").filter(|_| cfg!(debug_assertions));
        let Some(program) = named.or_else(|| cfg!(target_os = "macos").then(|| "/usr/bin/caffeinate".into())) else { return };
        let null = std::process::Stdio::null;
        *awake = std::process::Command::new(program).args(["-s", "-w", &std::process::id().to_string()]).stdin(null()).stdout(null()).stderr(null()).spawn().ok();
    }

    /// Remote access on or off: for every device and the codes to come (`device` None), or for one device.
    fn set_remote(&self, st: &mut State, device: Option<&str>, on: bool) {
        if device.is_none() {
            st.cfg.remote = Some(on);
            let _ = self.store.save_config(&st.cfg);
            let relay = st.relay_at.is_some();
            if let Some(c) = st.code.as_mut() {
                c.remote = on && relay;
            }
        }
        let mut changed = vec![];
        for d in st.devices.iter_mut().filter(|d| device.is_none_or(|id| id == d.id) && d.remote != on) {
            d.remote = on;
            changed.push(d.id.clone());
        }
        for id in changed {
            let remote = st.devices.iter().find(|d| d.id == id).map_or(Value::Null, |d| remote_of(st, d.remote));
            for p in st.phones.values().filter(|p| p.device == id) {
                p.send(Out::Msg(json!({"ev": "remote", "remote": remote})));
                // switched off, the Mac closes what came through the relay: the app looks for it on the network
                if !on && p.relayed {
                    p.send(Out::Bye("restarting"));
                }
            }
        }
        self.save(st);
    }

    fn shutdown(&self) {
        if let Some(r) = self.relay.get() {
            r.want(None);
        }
        self.keep_awake(false);
        let mut st = self.st.lock().unwrap();
        if st.dirty {
            self.save(&mut st);
        }
        for p in st.phones.values() {
            p.send(Out::Bye("restarting"));
        }
        for (addr, _, stop) in st.listeners.drain(..) {
            stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(200));
        }
        stop_web(&mut st);
        drop(st);
        self.quit.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.opts.sock);
        std::thread::sleep(Duration::from_millis(100)); // the byes leave
    }

    /// A connection is no longer waiting for its hello: it proved a key, or it ended.
    fn proved(&self, ticket: u64) {
        self.waiting.lock().unwrap().retain(|w| w.0 != ticket);
        self.waiting_relay.lock().unwrap().retain(|w| w.0 != ticket);
    }

    fn set_watched(&self, st: &State) {
        let on = watched(st);
        if self.watched.swap(on, Ordering::SeqCst) != on {
            for s in st.sources.values() {
                let _ = s.tx.send(json!({"t": "watched", "on": on}));
            }
        }
    }

    fn revoke(&self, st: &mut State, id: Option<&str>) {
        let gone = |d: &str| id.is_none_or(|id| id == d);
        // the last thing this Mac tells them: what it announced goes away
        let leaving: Vec<Device> = st.devices.iter().filter(|d| gone(&d.id)).cloned().collect();
        self.push.over(&Over { devices: &leaving, mac_id: &st.cfg.id, master_id: None, open: &[] });
        st.devices.retain(|d| !gone(&d.id));
        for p in st.phones.values().filter(|p| gone(&p.device)) {
            p.send(Out::Bye("revoked"));
        }
        st.phones.retain(|_, p| !gone(&p.device));
        if id.is_none() {
            st.code = None;
        }
        self.save(st);
        self.sync_relay(st);
        self.set_watched(st);
    }

    fn set_mode(&self, st: &mut State, id: &str, mode: Mode) {
        let Some(d) = st.devices.iter_mut().find(|d| d.id == id) else { return };
        d.mode = mode;
        for p in st.phones.values().filter(|p| p.device == id) {
            p.send(Out::Msg(json!({"ev": "mode", "mode": mode.name()})));
        }
        tell_screen(st);
        self.save(st);
    }
}

fn addrs(st: &State) -> Vec<String> {
    st.plan.hosts.iter().map(|h| format!("{}:{}", h.name, st.cfg.port)).collect()
}

/// What a device is told of the relay: where it is and this Mac's room, when it may use it.
fn remote_of(st: &State, allowed: bool) -> Value {
    st.relay_at.as_ref().filter(|_| allowed).map_or(Value::Null, |(url, room)| json!({"url": url, "room": room}))
}

/// The URL of the code on offer: the secret, the port and every address. Built only for a window that asked to show it.
fn code_url(st: &State, code: &Code) -> Option<String> {
    if st.listeners.is_empty() {
        return None;
    }
    let hosts: Vec<&str> = st.plan.hosts.iter().map(|h| h.name.as_str()).collect();
    let relay = st.relay_at.as_ref().filter(|_| code.remote).map_or_else(String::new, |(url, room)| format!("&r={url}&m={room}"));
    Some(format!("masteragent://pair#v=1&p={}&k={}&a={}{relay}", st.cfg.port, B64URL.encode(code.secret), hosts.join(",")))
}

fn stop_web(st: &mut State) {
    if let Some((addr, stop)) = st.web.take() {
        stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(200));
    }
}

/// The same code for a browser: the page is the hub's own, over HTTPS only, and the secret is in the fragment, which a browser never sends.
fn web_urls(st: &State, code: &Code) -> Vec<String> {
    let k = B64URL.encode(code.secret);
    st.web.iter().filter_map(|_| st.web_host.as_ref().ok()).map(|h| format!("https://{h}/#v=1&k={k}")).collect()
}

/// The relay a phone's app says it was built with.
fn app_relay(said: &Value) -> Option<String> {
    said["relay"].as_str().filter(|url| url.len() <= MAX_RELAY_URL).map(String::from)
}

/// The relay of this Mac that the device's app was not built for, and so will not use; None: it was built for what this Mac uses, or
/// it does not say.
fn relay_needed<'a>(st: &'a State, d: &Device) -> Option<&'a str> {
    let remote = st.relay_at.as_ref().filter(|_| d.remote).map(|(url, _)| url.as_str());
    not_built_for(d.app_relay.as_deref(), [remote, st.push_at.as_deref()])
}

/// The first of this Mac's relays that an app built for `app` will not use.
fn not_built_for<'a>(app: Option<&str>, mine: [Option<&'a str>; 2]) -> Option<&'a str> {
    let app = app?;
    mine.into_iter().flatten().find(|url| *url != app)
}

/// What a device has to know about Tailscale: nothing, that it needs it (no other address is served), or that it did last time.
fn tailscale_need(plan: &net::Plan, d: &Device) -> Option<&'static str> {
    if !plan.hosts.is_empty() && plan.hosts.iter().all(|h| h.tailnet) {
        Some("needs")
    } else {
        d.tailnet.then_some("away")
    }
}

fn device_list(st: &State, you: Option<&str>) -> Vec<Value> {
    st.devices
        .iter()
        .map(|d| {
            let connected = st.phones.values().filter(|p| p.device == d.id && !p.probe).count();
            let relayed = d.remote && st.relay_at.is_some();
            let mut v = json!({"id": d.id, "label": d.label, "mode": d.mode.name(), "connected": connected, "created_ms": d.created_ms, "last_seen_ms": d.last_seen_ms,
                   // with the relay it needs no Tailscale, whatever it last came over
                   "tailscale": tailscale_need(&st.plan, d).filter(|_| !relayed), "remote": d.remote, "you": you == Some(d.id.as_str())});
            // only where there is something to say
            if let Some(url) = relay_needed(st, d) {
                v["relay_needed"] = url.into();
            }
            v
        })
        .collect()
}

fn status(st: &State) -> Value {
    let pairing = st.code.as_ref().and_then(|c| Some(json!({"url": code_url(st, c)?, "web": web_urls(st, c), "mode": c.mode.name(), "left_s": c.until.saturating_duration_since(Instant::now()).as_secs()})));
    json!({
        "t": "status",
        "net": net::name(st.plan.net),
        "listening": st.listeners.iter().map(|l| l.0.to_string()).collect::<Vec<_>>(),
        "addrs": addrs(st),
        "error": st.bind_error.clone().or_else(|| st.plan.error.clone()),
        "masters": st.sources.len(),
        "notifications": st.notifications,
        "remote": {"on": st.cfg.remote.unwrap_or(true), "relay": st.relay_at.is_some(), "state": st.relay_state.name()},
        "unlock": st.cfg.unlock,
        "can_type": st.can_type,
        "pairing": pairing,
        "web_error": st.web.is_none().then(|| st.web_host.as_ref().err().map_or(remote::NO_HTTPS, String::as_str)),
        "devices": device_list(st, None),
    })
}

/// A device is at the hub: the windows look more often.
fn watched(st: &State) -> bool {
    st.phones.values().any(|p| !p.probe)
}

/// What this connection may hear of the screen: the phone app with control, while the owner has unlocking on. None: nothing.
fn screen_for(on: bool, screen: Lock, devices: &[Device], device: &str, app: bool) -> Option<&'static str> {
    (on && app && devices.iter().any(|d| d.id == device && d.mode == Mode::Control)).then(|| screen.word())
}

/// `locked` is what an app from before `state` reads.
fn screen_event(state: &str) -> Value {
    json!({"ev": "screen", "locked": state == "locked", "state": state})
}

/// Said only when it changes, so a hub with the feature off says nothing. `off`: it may no longer hear of the screen.
fn tell_screen(st: &mut State) {
    for p in st.phones.values_mut() {
        let now = screen_for(st.cfg.unlock, st.screen, &st.devices, &p.device, p.app);
        if p.told != now {
            p.told = now;
            p.send(Out::Msg(screen_event(now.unwrap_or("off"))));
        }
    }
}

fn tell_watchers(st: &State) {
    if st.watchers.is_empty() {
        return;
    }
    let s = status(st);
    for w in st.watchers.values() {
        let _ = w.send(s.clone());
    }
}

fn refuse(st: &State, phone: u64, rid: &Value, code: &str, error: &str) {
    if let Some(p) = st.phones.get(&phone) {
        p.send(Out::Msg(json!({"ev": "reply", "rid": rid, "ok": false, "code": code, "error": error})));
    }
}

// ---- windows and admin, on hub.sock ------------------------------------------------------------------------------

fn local_accept(hub: Arc<Hub>, listener: UnixListener) {
    for s in listener.incoming() {
        if hub.quit.load(Ordering::SeqCst) {
            return;
        }
        let Ok(s) = s else { continue };
        if !ma_core::server::peer_is_me(&s) {
            continue;
        }
        let hub = hub.clone();
        std::thread::spawn(move || local(hub, s));
    }
}

fn local(hub: Arc<Hub>, s: UnixStream) {
    // the lines are read on by another thread while a phone is asked for a secret
    let pid = ma_core::server::peer_pid(&s);
    let Ok(mut out) = s.try_clone() else { return };
    let (tx, rx) = unbounded::<Value>();
    std::thread::spawn(move || {
        while let Ok(v) = rx.recv() {
            if writeln!(out, "{v}").is_err() {
                break;
            }
        }
    });
    let mut lines = BufReader::new(s).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str::<Value>(&l).ok());
    let Some(first) = lines.next() else { return };
    let conn = {
        let mut st = hub.st.lock().unwrap();
        st.next += 1;
        st.next
    };
    match first["t"].as_str() {
        Some("source") => source(&hub, conn, pid, tx, &first, lines),
        Some("secret" | "form") => secret_request(&hub, pid, &tx, &first, lines),
        Some("admin") => {
            admin(&hub, conn, pid, &tx, &first);
            for v in lines {
                admin(&hub, conn, pid, &tx, &v);
            }
            hub.st.lock().unwrap().watchers.remove(&conn);
        }
        _ => {}
    }
}

/// A process started inside a pane of a window: a claude, or what it ran. It may not pair devices or change them. Known by its parents, and,
/// once it let its parent die, by the environment a pane gives (defence in depth, not a sandbox: a process that sets out to can shed both).
fn from_a_pane(st: &State, hub_sock: &Path, pid: Option<u32>) -> bool {
    let sources: HashSet<u32> = st.sources.values().filter_map(|s| s.pid).collect();
    let Some(mut cur) = pid else { return true };
    // a window's own panel connects as the window, whatever started the window
    if !sources.contains(&cur) && has_pane_env(hub_sock, cur) {
        return true;
    }
    for _ in 0..64 {
        match ma_core::server::parent_of(cur) {
            Some(p) if sources.contains(&p) => return true,
            Some(p) if p > 1 => cur = p,
            _ => return false,
        }
    }
    false
}

/// Its environment names the socket of a window that this hub serves (one in the hub's folder), or cannot be read at all.
fn has_pane_env(hub_sock: &Path, pid: u32) -> bool {
    let Some(env) = ma_core::procenv::proc_env(pid) else { return true };
    let dir = |p: &Path| p.parent().and_then(|d| std::fs::canonicalize(d).ok());
    env.iter().find_map(|v| v.strip_prefix("MASTER_AGENT_SOCK=")).is_some_and(|s| dir(Path::new(s)) == dir(hub_sock))
}

fn admin(hub: &Arc<Hub>, conn: u64, pid: Option<u32>, tx: &Sender<Value>, v: &Value) {
    let cmd = v["cmd"].as_str().unwrap_or("");
    let mut st = hub.st.lock().unwrap();
    if !matches!(cmd, "status" | "watch") && from_a_pane(&st, &hub.opts.sock, pid) {
        let _ = tx.send(json!({"t": "error", "error": "a pane of a master-agent window may not manage the paired devices: use the window's own panel (Ctrl-] m) or a shell outside it"}));
        return;
    }
    match cmd {
        "status" => {}
        "watch" => {
            st.watchers.insert(conn, tx.clone());
        }
        "pair" => {
            let Ok(mode) = Mode::parse(v["mode"].as_str().unwrap_or("control")) else { return };
            // remote access is offered with a new code unless it was switched off
            let remote = st.cfg.remote.unwrap_or(true) && st.relay_at.is_some();
            st.code = Some(Code { secret: wire::random(), mode, until: Instant::now() + hub.opts.pair_ttl, remote });
            // the port and the addresses must exist before the code that carries them
            drop(st);
            hub.look_for_tailscale();
            st = hub.st.lock().unwrap();
            hub.listen(&mut st);
        }
        "cancel" => st.code = None,
        "net" => {
            let Some(n) = net::parse(v["net"].as_str()) else { return };
            st.cfg.net = Some(net::name(n).into());
            let _ = hub.store.save_config(&st.cfg);
            st.tail_at = None;
            drop(st);
            hub.look_for_tailscale();
            st = hub.st.lock().unwrap();
            hub.listen(&mut st);
        }
        "remote" => {
            let Some(on) = v["on"].as_bool() else { return };
            hub.set_remote(&mut st, v["device"].as_str(), on);
        }
        "revoke" => {
            if let Some(id) = v["device"].as_str() {
                hub.revoke(&mut st, Some(id));
            }
        }
        "revoke_all" => hub.revoke(&mut st, None),
        "mode" => {
            if let (Some(id), Ok(mode)) = (v["device"].as_str(), Mode::parse(v["mode"].as_str().unwrap_or(""))) {
                hub.set_mode(&mut st, id, mode);
            }
        }
        "quit" => hub.leave(),
        "unlock" => {
            let Some(on) = v["on"].as_bool() else { return };
            st.cfg.unlock = on;
            if let Err(e) = hub.store.save_config(&st.cfg) {
                let _ = tx.send(json!({"t": "error", "error": format!("cannot save the setting: {e}")}));
                return;
            }
            st.unlock.forgive();
            drop(st);
            hub.look_at_screen();
            st = hub.st.lock().unwrap();
            tell_screen(&mut st);
        }
        _ => {
            let _ = tx.send(json!({"t": "error", "error": format!("unknown command {cmd:?}")}));
            return;
        }
    }
    // what is served follows at once (the last device revoked: nothing listens)
    if !matches!(cmd, "status" | "watch" | "quit") {
        hub.listen(&mut st);
    }
    // before the answer: after it, the caller must not find a hub that is about to end
    hub.leave_if_idle(&mut st);
    let _ = tx.send(status(&st));
    if !matches!(cmd, "status" | "watch") {
        for (id, w) in &st.watchers {
            if *id != conn {
                let _ = w.send(status(&st));
            }
        }
    }
}

fn source(hub: &Arc<Hub>, conn: u64, pid: Option<u32>, tx: Sender<Value>, hello: &Value, lines: impl Iterator<Item = Value>) {
    let link = hello["link"].as_u64().unwrap_or(0);
    let Some(id) = hello["id"].as_str().filter(|i| !i.is_empty()).map(String::from) else { return };
    if link > LINK || link + 1 < LINK.max(2) {
        let _ = tx.send(json!({"t": "error", "error": format!("this hub speaks link {LINK}, the window {link}: restart the older one")}));
        return;
    }
    let text = |k: &str| hello[k].as_str().unwrap_or("").to_string();
    let ours = is_this_program(pid);
    {
        let mut st = hub.st.lock().unwrap();
        let _ = tx.send(json!({"t": "ok", "link": link}));
        let _ = tx.send(json!({"t": "watched", "on": watched(&st)}));
        st.sources.insert(id.clone(), Source { conn, pid, tx, kind: text("kind"), name: text("name"), path: text("path"), state: Value::Null, asked: HashSet::new(), worked: false, idle_since: None, stop: None, said: None, ours });
        tell_watchers(&st);
    }
    for v in lines {
        let mut st = hub.st.lock().unwrap();
        match v["t"].as_str() {
            Some("state") => told(hub, &mut st, &id, conn, v["state"].clone()),
            Some("res") => {
                let rid = v["rid"].as_u64().unwrap_or(0);
                if st.telling.get(&rid).is_some_and(|t| t.source == id) {
                    let t = st.telling.remove(&rid).expect("just seen");
                    let items = v["res"]["items"].as_array().map_or(&[][..], Vec::as_slice);
                    announce(hub, &mut st, t, summary::reply(items));
                    continue;
                }
                let Some(p) = v["rid"].as_u64().and_then(|r| st.pending.remove(&r)) else { continue };
                if let Some(phone) = st.phones.get(&p.phone) {
                    let mut reply = v["res"].clone();
                    reply["ev"] = "reply".into();
                    reply["rid"] = p.rid;
                    phone.send(Out::Msg(reply));
                }
            }
            _ => {}
        }
    }
    let mut st = hub.st.lock().unwrap();
    // the same window dialled again already: that one stays
    if st.sources.get(&id).map(|s| s.conn) != Some(conn) {
        return;
    }
    if st.sources.remove(&id).is_some_and(|s| !s.asked.is_empty() || s.stop.is_some()) {
        hub.push.over(&Over { devices: &st.devices, mac_id: &st.cfg.id, master_id: Some(&id), open: &[] });
    }
    let lost: Vec<u64> = st.pending.iter().filter(|(_, p)| p.source == id).map(|(k, _)| *k).collect();
    for k in lost {
        if let Some(p) = st.pending.remove(&k) {
            refuse(&st, p.phone, &p.rid, "gone", "the window closed");
        }
    }
    for p in st.phones.values() {
        p.send(Out::Msg(json!({"ev": "gone", "master": id})));
    }
    tell_watchers(&st);
}

/// A window said what it holds now: every connected device hears it, and [Push] hears of questions that are new.
fn told(hub: &Hub, st: &mut State, id: &str, conn: u64, state: Value) {
    let Some(s) = st.sources.get_mut(id).filter(|s| s.conn == conn) else { return };
    s.state = state;
    s.follow();
    let open = s.open();
    let mut told_of_new = false;
    for (_, p, ask) in s.waiting().filter(|w| !s.asked.contains(&w.0)) {
        let text = |k: &str| p[k].as_str().unwrap_or("");
        let (devices, mac_id, pane) = (&st.devices[..], st.cfg.id.as_str(), p["pane"].as_u64().unwrap_or(0));
        hub.push.attention(&Attention { devices, mac_id, mac: &hub.name, master_id: id, master: &s.name, pane, worker: text("name"), role: text("role"), ask, stop: false, text: "", open: &open });
        told_of_new = true;
    }
    let now: HashSet<String> = s.waiting().map(|w| w.0).collect();
    // a new question's note carries what still waits: no second push for the ones it ended
    if !told_of_new && !s.asked.is_subset(&now) {
        hub.push.over(&Over { devices: &st.devices, mac_id: &st.cfg.id, master_id: Some(id), open: &open });
    }
    s.asked = now;
    tell_master(st, id);
}

fn tell_master(st: &State, id: &str) {
    let Some(s) = st.sources.get(id) else { return };
    let ev = json!({"ev": "master", "master": s.master(id)});
    for p in st.phones.values() {
        p.send(Out::Msg(ev.clone()));
    }
}

/// The masters whose turn is over: idle long enough after working.
fn stopped(hub: &Hub, st: &mut State) {
    let late: Vec<u64> = st.telling.iter().filter(|(_, t)| t.at.elapsed() >= SAID_WAIT).map(|(k, _)| *k).collect();
    for k in late {
        if let Some(t) = st.telling.remove(&k) {
            announce(hub, st, t, None);
        }
    }
    let due: Vec<String> = st.sources.iter().filter(|(_, s)| s.idle_since.is_some_and(|t| t.elapsed() >= SETTLE)).map(|(id, _)| id.clone()).collect();
    for id in due {
        let Some(s) = st.sources.get_mut(&id) else { continue };
        (s.worked, s.idle_since) = (false, None);
        let stop = format!("stop-{}", crate::remote::unix_ms());
        s.stop = Some(stop.clone());
        let Some(pane) = s.master_pane().map(|p| p["pane"].clone()) else { continue };
        let t = Telling { source: id.clone(), stop, at: Instant::now() };
        // the window reads its own transcript, as for a phone's chat; asked only when some phone is to be told
        let wanted = st.devices.iter().any(|d| d.stops && d.push.is_some());
        st.next += 1;
        let rid = st.next;
        if wanted && s.tx.send(json!({"t": "req", "rid": rid, "req": {"op": "feed", "pane": pane}, "proto": wire::PROTO})).is_ok() {
            st.telling.insert(rid, t);
        } else {
            announce(hub, st, t, None);
        }
        tell_master(st, &id);
    }
}

/// Tells [Push] of a stop, with what the master reported when its window said.
fn announce(hub: &Hub, st: &mut State, t: Telling, reply: Option<(u64, String)>) {
    // the window closed, or a newer stop took its place
    let Some(s) = st.sources.get_mut(&t.source).filter(|s| s.stop.as_ref() == Some(&t.stop)) else { return };
    let said = reply.map(|(at, reply)| (at, summary::summary(&reply)));
    let text = match &said {
        Some(new) if s.said.as_ref() != Some(new) => new.1.clone(),
        _ => String::new(),
    };
    s.said = said.or(s.said.take());
    let open = s.open();
    let Some(p) = s.master_pane() else { return };
    let (pane, worker) = (p["pane"].as_u64().unwrap_or(0), p["name"].as_str().unwrap_or(""));
    hub.push.attention(&Attention { devices: &st.devices, mac_id: &st.cfg.id, mac: &hub.name, master_id: &t.source, master: &s.name, pane, worker, role: "master", ask: &t.stop, stop: true, text: &text, open: &open });
}

// ---- secrets ------------------------------------------------------------------------------------------------------

/// Any process of this user can dial in and call itself a window: only one that runs this program's file is taken for one here.
fn is_this_program(pid: Option<u32>) -> bool {
    let real = |p: std::path::PathBuf| std::fs::canonicalize(&p).unwrap_or(p);
    pid.and_then(ma_core::server::exe_of).zip(std::env::current_exe().ok()).is_some_and(|(theirs, mine)| real(theirs) == real(mine))
}

/// Which pane the asking process is in: walked up its parents, never taken from what it says. ("", 0): none that is known.
fn who(st: &State, pid: Option<u32>) -> (String, u32) {
    let mut chain: Vec<u32> = vec![];
    let mut cur = pid;
    while let Some(p) = cur.filter(|p| *p > 1 && chain.len() < 64) {
        chain.push(p);
        cur = ma_core::server::parent_of(p);
    }
    for (i, p) in chain.iter().enumerate() {
        // a window can only speak for panes it started
        for s in st.sources.values().filter(|s| s.ours && s.pid.is_some_and(|w| chain[i..].contains(&w))) {
            if let Some(pane) = s.state["panes"].as_array().into_iter().flatten().find(|pane| pane["pid"].as_u64() == Some(u64::from(*p))) {
                let window = secret::clean(&s.name, 60);
                let name = secret::clean(pane["name"].as_str().unwrap_or(""), 60);
                return (if pane["role"] == "master" { format!("the master of {window}") } else { format!("worker {name} of {window}") }, *p);
            }
        }
    }
    let window = st.sources.values().find(|s| s.ours && s.pid.is_some_and(|w| chain.contains(&w)));
    (window.map(|s| format!("a pane of {}", secret::clean(&s.name, 60))).unwrap_or_default(), 0)
}

/// The window names its panes in the report after it dials in (a hub just started), and a pane just opened in its next one.
const NAMING: Duration = Duration::from_secs(10);

/// [who], for a process that carries a pane's environment but is not in the panes the window last reported: waits to hear of it. Named
/// too early, the person cannot tell who asks, and the request escapes what is counted and blocked per pane.
fn asker(hub: &Hub, pid: Option<u32>) -> (String, u32) {
    let in_a_pane = pid.is_some_and(|p| has_pane_env(&hub.opts.sock, p));
    let until = Instant::now() + NAMING;
    let mut found = who(&hub.st.lock().unwrap(), pid);
    if found.1 != 0 || !in_a_pane {
        return found;
    }
    // a hub with no paired device would otherwise end while it waits
    hub.st.lock().unwrap().naming += 1;
    while found.1 == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        found = who(&hub.st.lock().unwrap(), pid);
    }
    hub.st.lock().unwrap().naming -= 1;
    found
}

fn controls(st: &State) -> Vec<Device> {
    let now = now_ms();
    st.devices.iter().filter(|d| d.mode == Mode::Control && !d.expired(now)).cloned().collect()
}

/// To every connected device that may control.
fn tell_controls(st: &State, v: &Value) {
    for p in st.phones.values().filter(|p| !p.probe && st.devices.iter().any(|d| d.id == p.device && d.mode == Mode::Control)) {
        p.send(Out::Msg(v.clone()));
    }
}

/// One request for a secret on `hub.sock`: ask on the Mac and on the phones at once, take the first answer, put the value where it goes
/// and do what was declared, say how it went. The answer never holds the value.
fn secret_request(hub: &Arc<Hub>, pid: Option<u32>, tx: &Sender<Value>, first: &Value, lines: impl Iterator<Item = Value> + Send + 'static) {
    let t = if first["t"] == "form" { "form" } else { "secret" };
    let end = |status: &str, error: &str, mut more: Value| {
        more["t"] = t.into();
        more["ok"] = (status == "done").into();
        more["status"] = status.into();
        if !error.is_empty() {
            more["error"] = error.into();
        }
        let _ = tx.send(more);
    };
    let request = match secret::Request::parse(first) {
        Ok(r) => r,
        Err(e) => return end("refused", &e, json!({})),
    };
    // noted while the asker is surely there
    let session = secret::Session::of(pid);
    let (from, key) = asker(hub, pid);
    let (from, key) = {
        let mut st = hub.st.lock().unwrap();
        if st.blocked.contains(&key) {
            return end("refused", "the phone blocked requests from this pane", json!({}));
        }
        if st.asking {
            return end("busy", "another secret is being asked for: try again when it is done", json!({}));
        }
        st.asks.values_mut().for_each(|t| t.retain(|t| t.elapsed() < secret::WINDOW));
        if st.asks.get(&key).map_or(0, Vec::len) >= secret::PER_WINDOW {
            return end("refused", "too many requests for a secret from this pane: wait some minutes", json!({}));
        }
        if st.asks.values().map(Vec::len).sum::<usize>() >= secret::PER_WINDOW_ALL {
            return end("refused", "too many requests for a secret in a short while: wait some minutes", json!({}));
        }
        st.refused.retain(|t| t.elapsed() < secret::WINDOW);
        if st.refused.len() >= secret::REFUSED_PER_WINDOW {
            return end("refused", "too many requests for a secret that could not be asked: wait some minutes", json!({}));
        }
        st.asking = true;
        (from, key)
    };
    // from here on, every way out gives the turn back
    let done = |status: &str, error: &str, more: Value| {
        let mut st = hub.st.lock().unwrap();
        st.asking = false;
        if let Some(a) = st.secret.take() {
            let mut ev = json!({"ev": "secret_done", "id": a.id, "status": status});
            if !error.is_empty() {
                ev["error"] = error.into();
            }
            tell_controls(&st, &ev);
        }
        eprintln!("hub: a secret for {}: {status}", if from.is_empty() { "an unknown process" } else { &from });
        drop(st);
        end(status, error, more);
    };
    // looked at first: what cannot be done is said before anybody types
    let ready = match request.ready(&session) {
        Ok(r) => r,
        Err(e) => {
            hub.st.lock().unwrap().refused.push(Instant::now());
            return done("refused", &e, json!({}));
        }
    };
    let fields = ready.fields();
    let (answer_tx, answer) = bounded::<Answer>(1);
    let id = wire::hex(&wire::random::<8>());
    let one_time = Zeroizing::new(wire::random::<32>());
    {
        let mut st = hub.st.lock().unwrap();
        st.asks.entry(key).or_default().push(Instant::now());
        let public = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(*one_time));
        let mut event = json!({"ev": "secret", "id": id, "kind": request.kind, "from": from, "title": ready.title, "rows": ready.rows,
                           "warnings": ready.warnings, "note": request.note, "belongs_to": request.belongs_to, "after": request.after, "key": B64.encode(public.as_bytes())});
        if let Some(fields) = &fields {
            // an event of its own: an app from before forms hears nothing it would take for one secret
            event["ev"] = "form".into();
            event["fields"] = fields.clone();
        }
        let asked = Asked { id: id.clone(), event, form: fields.is_some(), key: one_time, until: Instant::now() + request.wait, tx: Some(answer_tx) };
        tell_controls(&st, &asked.event());
        let devices = controls(&st);
        let mac_id = st.cfg.id.clone();
        st.secret = Some(asked);
        if !devices.is_empty() {
            hub.push.attention(&Attention { devices: &devices, mac_id: &mac_id, mac: &hub.name, master_id: "", master: "An agent", pane: 0, worker: &from, role: "secret", ask: &id, stop: false, text: "", open: &[] });
        }
    }
    // the person at the Mac is asked at the same time: whoever answers first is heard
    let dialog = {
        let (hub, id) = (hub.clone(), id.clone());
        let then = move |typed| {
            let mut st = hub.st.lock().unwrap();
            let phones = !controls(&st).is_empty();
            let Some(a) = st.secret.as_mut().filter(|a| a.id == id) else { return };
            let answer = match typed {
                secret::Typed::Value(v) => Answer::Value(v),
                secret::Typed::Cancelled => Answer::Cancelled("refused on the Mac"),
                secret::Typed::Nothing if !phones => Answer::Nobody,
                secret::Typed::Nothing => return,
            };
            if let Some(tx) = a.tx.take() {
                let _ = tx.send(answer);
            }
        };
        let message = ready.message(&from, &request);
        match &fields {
            Some(fields) => super::form::dialog(&message, fields, request.wait, then),
            None => secret::Dialog::show(&message, request.wait, then),
        }
    };
    let dialog = match dialog {
        Ok(d) => Some(d),
        Err(e) => {
            eprintln!("hub: cannot show the dialog on the Mac: {e}");
            None
        }
    };
    if dialog.is_none() && controls(&hub.st.lock().unwrap()).is_empty() {
        return done("failed", "no dialog can be shown on the Mac and no iPhone with control is paired", json!({}));
    }
    // the asker gone: nobody waits for the value
    let (gone_tx, gone) = bounded::<()>(1);
    std::thread::spawn(move || {
        lines.for_each(drop);
        let _ = gone_tx.send(());
    });
    let mut asker_left = false;
    let answered = select! {
        recv(answer) -> a => a.ok(),
        recv(gone) -> _ => {
            asker_left = true;
            None
        }
        recv(after(request.wait)) -> _ => None,
    };
    // answered one way or not at all: the other way of asking goes away
    if let Some(d) = &dialog {
        d.close();
    }
    if let Some(a) = hub.st.lock().unwrap().secret.as_mut() {
        a.tx = None;
    }
    match answered {
        Some(Answer::Value(value)) => {
            // an answer given is not one of the asks that wear a person down
            if let Some(t) = hub.st.lock().unwrap().asks.get_mut(&key) {
                t.pop();
            }
            match ready.put(&value) {
                Ok(more) => done("done", "", more),
                Err(e) => done("failed", &e, json!({})),
            }
        }
        Some(Answer::Cancelled(where_)) => done("cancelled", where_, json!({})),
        Some(Answer::Blocked) => {
            hub.st.lock().unwrap().blocked.insert(key);
            done("cancelled", "refused on the phone, and no more requests from this pane", json!({}))
        }
        Some(Answer::Nobody) => done("failed", "no dialog can be shown on the Mac and no iPhone with control is paired", json!({})),
        None if asker_left => done("cancelled", "whoever asked went away", json!({})),
        None => done("timed_out", "no answer on the Mac or the phone", json!({})),
    }
}

/// A device's answer to the request it was told of.
fn secret_answer(st: &mut State, device: &str, v: &Value) -> Value {
    let no = |code: &str, error: &str| json!({"ok": false, "code": code, "error": error});
    let Some(device_key) = st.devices.iter().find(|d| d.id == device).map(|d| d.key) else { return no("gone", "signed out") };
    let now = Instant::now();
    let Some(a) = st.secret.as_mut().filter(|a| v["id"].as_str() == Some(a.id.as_str()) && now < a.until && a.tx.is_some()) else {
        return no("gone", "that request is over");
    };
    let answer = if v["block"] == true {
        Answer::Blocked
    } else if v["cancel"] == true {
        Answer::Cancelled("refused on the phone")
    } else {
        let open = if a.form { super::form::open } else { secret::open };
        match open(&a.key, &device_key, &a.id, v["epk"].as_str().unwrap_or(""), v["sealed"].as_str().unwrap_or("")) {
            Some(value) => Answer::Value(value),
            None => return no("bad_request", "that does not open"),
        }
    };
    if let Some(tx) = a.tx.take() {
        let _ = tx.send(answer);
    }
    json!({"ok": true})
}

// ---- devices -----------------------------------------------------------------------------------------------------

fn accept(hub: Arc<Hub>, listener: TcpListener, stop: Arc<AtomicBool>, tailnet: bool, web: bool) {
    for s in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(s) = s else { continue };
        let (Ok(peer), Ok(kill)) = (s.peer_addr(), s.try_clone()) else { continue };
        if hub.conns.fetch_add(1, Ordering::SeqCst) >= MAX_THREADS {
            hub.conns.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let ticket = {
            let id = {
                let mut st = hub.st.lock().unwrap();
                st.next += 1;
                st.next
            };
            let mut waiting = hub.waiting.lock().unwrap();
            let ips: Vec<IpAddr> = waiting.iter().map(|w| w.1).collect();
            if let Some(i) = to_drop(&ips, peer.ip()) {
                let _ = waiting.remove(i).2.shutdown(Shutdown::Both);
            }
            waiting.push((id, peer.ip(), kill));
            id
        };
        let hub = hub.clone();
        std::thread::spawn(move || {
            device(&hub, s, tailnet, ticket, web);
            hub.proved(ticket);
            hub.conns.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// Which waiting connection (`ips` oldest first) makes room for one from `new`, if the pool or that address's share of it is full.
fn to_drop(ips: &[IpAddr], new: IpAddr) -> Option<usize> {
    if ips.iter().filter(|ip| **ip == new).count() >= MAX_WAITING_IP {
        return ips.iter().position(|ip| *ip == new);
    }
    (ips.len() >= MAX_WAITING).then_some(0)
}

/// How a device's messages travel: its own socket on the LAN, or the data socket the hub dialled to the relay.
enum Way {
    Lan(Box<WebSocket<remote::Pipe>>),
    Relay { socket: relay::Socket, queued: VecDeque<Vec<u8>>, max: usize },
}

struct Ws {
    way: Way,
    channel: Option<wire::Channel>,
    /// the device puts a big message together from parts
    parts: bool,
}

/// The most of a message's text in one part. A phone gives up a link it has heard nothing on for 40 s: one this small gets there in that
/// time at a little over 2 KB a second, where a reply with a photo needed 15.
const PART: usize = 64 * 1024;

/// A message as it is sealed for a device that takes parts: whole when it is small, else "+" and a piece, the last one "=" and the rest.
fn pieces(plain: String) -> Vec<String> {
    if plain.len() <= PART {
        return vec![plain];
    }
    let (mut rest, mut out) = (plain.as_str(), vec![]);
    while rest.len() > PART {
        let mut at = PART;
        while !rest.is_char_boundary(at) {
            at -= 1;
        }
        out.push(format!("+{}", &rest[..at]));
        rest = &rest[at..];
    }
    out.push(format!("={rest}"));
    out
}

impl Ws {
    /// What the reader thread handed over: bytes of the LAN's socket, or one whole message from the relay.
    fn feed(&mut self, chunk: Vec<u8>) {
        match &mut self.way {
            Way::Lan(ws) => ws.get_mut().feed(chunk),
            Way::Relay { queued, .. } => queued.push_back(chunk),
        }
    }
    /// A message of the hello, before there is a key.
    fn plain(&mut self, v: &Value) -> bool {
        match &mut self.way {
            Way::Lan(ws) => ws.send(Message::text(v.to_string())).is_ok(),
            Way::Relay { socket, .. } => socket.send(v.to_string()),
        }
    }
    fn put(&mut self, v: &Value) -> bool {
        let Some(c) = &mut self.channel else { return false };
        let mut plain = v.to_string();
        // the relay cuts a connection for a message this big: a request that cannot be answered through it says so instead
        if matches!(self.way, Way::Relay { .. }) && plain.len() / 3 * 4 + 32 > MAX_RELAY_DOWN {
            if v["ev"] != "reply" {
                return true;
            }
            plain = json!({"ev": "reply", "rid": v["rid"], "ok": false, "code": "too_big", "error": "too much to send through the relay: open it on the same Wi-Fi"}).to_string();
        }
        let pieces = if self.parts { pieces(plain) } else { vec![plain] };
        pieces.iter().all(|piece| {
            let s = c.seal(piece);
            match &mut self.way {
                Way::Lan(ws) => ws.write(Message::text(s)).is_ok(),
                Way::Relay { socket, .. } => socket.send(s),
            }
        })
    }
    /// The next whole text message of what was fed; None: nothing yet; Err: over.
    fn text(&mut self) -> Result<Option<String>, ()> {
        match &mut self.way {
            Way::Lan(ws) => match ws.read() {
                Ok(Message::Text(t)) => Ok(Some(t.as_str().to_string())),
                Ok(Message::Close(_)) => Err(()),
                Ok(_) => Ok(None),
                Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                Err(_) => Err(()),
            },
            Way::Relay { queued, max, .. } => match queued.pop_front() {
                Some(m) if m.len() <= *max => String::from_utf8(m).map(Some).map_err(|_| ()),
                Some(_) => Err(()),
                None => Ok(None),
            },
        }
    }
    /// false: the connection is over.
    fn flush(&mut self) -> bool {
        match &mut self.way {
            Way::Lan(ws) => ws.flush().is_ok(),
            Way::Relay { .. } => true,
        }
    }
    fn close(&mut self) {
        match &mut self.way {
            Way::Lan(ws) => {
                let _ = ws.close(None);
                let _ = ws.flush();
            }
            Way::Relay { socket, .. } => socket.close(),
        }
    }
    fn limit(&mut self, mode: Mode) {
        let n = if mode == Mode::Control { remote::MAX_FRAME } else { remote::SMALL_FRAME };
        match &mut self.way {
            Way::Lan(ws) => ws.set_config(|c| {
                c.max_message_size = Some(n);
                c.max_frame_size = Some(n);
            }),
            Way::Relay { max, .. } => *max = n,
        }
    }
}

/// One phone's connection through the relay, from the data socket to its end.
fn relayed(hub: &Arc<Hub>, data: relay::Data) {
    let Ok(kill) = data.kill.try_clone() else { return };
    if hub.conns.fetch_add(1, Ordering::SeqCst) >= MAX_THREADS {
        hub.conns.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    let ticket = {
        let mut st = hub.st.lock().unwrap();
        st.next += 1;
        st.next
    };
    {
        let mut waiting = hub.waiting_relay.lock().unwrap();
        if waiting.len() >= MAX_WAITING_RELAY {
            let _ = waiting.remove(0).1.shutdown(Shutdown::Both);
        }
        waiting.push((ticket, kill));
    }
    let way = Way::Relay { socket: data.socket, queued: VecDeque::new(), max: remote::SMALL_FRAME };
    let mut ws = Ws { way, channel: None, parts: false };
    session(hub, &mut ws, &data.incoming, data.kill, From { tailnet: false, relayed: true, browser: false }, ticket);
    ws.close();
    hub.proved(ticket);
    hub.conns.fetch_sub(1, Ordering::SeqCst);
}

/// One device's connection, from its HTTP upgrade to its end.
fn device(hub: &Arc<Hub>, mut tcp: TcpStream, tailnet: bool, ticket: u64, web: bool) {
    let _ = tcp.set_nodelay(true);
    let mut head = vec![];
    let Some(h) = remote::read_head(&mut tcp, &mut head) else { return };
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(10)));
    // the page is served on its own listener, behind HTTPS, under one name: another Host is a name pointed at this Mac (DNS rebinding)
    let host = web.then(|| hub.st.lock().unwrap().web_host.clone().ok()).flatten();
    if web && host.is_none() {
        return;
    }
    let named = host.as_ref().is_some_and(|w| remote::host_ok(std::slice::from_ref(w), &h.host));
    if !h.upgrade {
        // the browser page: its own files, nothing else; never over a plain address
        match remote::asset(&h.path).filter(|_| named) {
            Some((ctype, body)) => remote::respond(&mut tcp, "200 OK", ctype, body.as_bytes(), &h.host),
            None if !web && h.path == "/" => remote::respond(&mut tcp, "403 Forbidden", "text/plain; charset=utf-8", PLAIN_PAGE.as_bytes(), ""),
            None => remote::respond(&mut tcp, "404 Not Found", "text/plain; charset=utf-8", b"not found", ""),
        }
        return;
    }
    // the app sends no Origin; a browser always does, and only the HTTPS page may open the socket
    if h.path != "/hub" || !remote::socket_ok(host.as_deref(), h.origin.as_deref()) {
        remote::respond(&mut tcp, "404 Not Found", "text/plain; charset=utf-8", b"not found", "");
        return;
    }
    let _ = tcp.set_read_timeout(None);
    let (Ok(mut rd), Ok(out), Ok(kill)) = (tcp.try_clone(), tcp.try_clone(), tcp.try_clone()) else { return };
    let (btx, brx) = bounded::<Vec<u8>>(64);
    std::thread::spawn(move || {
        let mut b = [0u8; 16 * 1024];
        while let Ok(n) = rd.read(&mut b) {
            if n == 0 || btx.send(b[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let cfg = WebSocketConfig::default().max_message_size(Some(remote::SMALL_FRAME)).max_frame_size(Some(remote::SMALL_FRAME));
    if let Ok(ws) = tungstenite::accept_with_config(remote::Pipe::new(head, out), Some(cfg)) {
        let mut ws = Ws { way: Way::Lan(Box::new(ws)), channel: None, parts: false };
        session(hub, &mut ws, &brx, kill, From { tailnet, relayed: false, browser: h.origin.is_some() }, ticket);
        ws.close();
    }
    let _ = tcp.shutdown(Shutdown::Both);
}

struct Paired {
    conn: u64,
    device: String,
    proto: u32,
    /// too old a side: it reads, it changes nothing
    readonly: bool,
    /// the phone app, not a browser
    app: bool,
    rx: Receiver<Out>,
}

fn deny<T>(ws: &mut Ws, why: &str) -> Option<T> {
    let _ = ws.plain(&json!({"t": "denied", "reason": why}));
    None
}

/// Which way a connection came.
#[derive(Clone, Copy)]
struct From {
    tailnet: bool,
    relayed: bool,
    /// a browser opened it: it sent an Origin, which it cannot leave out
    browser: bool,
}

/// The hub's half of a one-time X25519 exchange with `theirs`: its public key and the shared secret. None: not a key to use.
fn ephemeral(theirs: &str) -> Option<([u8; 32], [u8; 32])> {
    let theirs: [u8; 32] = B64.decode(theirs).ok()?.try_into().ok()?;
    let mine = x25519_dalek::StaticSecret::from(wire::random::<32>());
    let shared = mine.diffie_hellman(&x25519_dalek::PublicKey::from(theirs));
    shared.was_contributory().then(|| (x25519_dalek::PublicKey::from(&mine).to_bytes(), shared.to_bytes()))
}

/// The hello: who the device is (a paired one by its key, a new one by the code), the welcome, and everything the windows hold.
fn hello(hub: &Arc<Hub>, ws: &mut Ws, brx: &Receiver<Vec<u8>>, sock: TcpStream, from: From) -> Option<Paired> {
    let nonce = wire::random::<32>();
    if !ws.plain(&json!({"t": "hub", "proto": [wire::PROTO_MIN, wire::PROTO], "nonce": B64.encode(nonce)})) {
        return None;
    }
    let deadline = after(if from.relayed { HELLO_WAIT_RELAY } else { HELLO_WAIT });
    let auth: Value = loop {
        select! {
            recv(brx) -> chunk => ws.feed(chunk.ok()?),
            recv(deadline) -> _ => return None,
        }
        if let Some(t) = ws.text().ok()? {
            break serde_json::from_str(&t).ok()?;
        }
    };
    let theirs = B64.decode(auth["nonce"].as_str().unwrap_or("")).unwrap_or_default();
    let (Some("auth"), 32) = (auth["t"].as_str(), theirs.len()) else { return deny(ws, "refused") };
    let salt = wire::salt(&nonce, &theirs);
    let sealed = auth["box"].as_str().unwrap_or("");
    let pairing = auth["pair"] == true;

    let mut st = hub.st.lock().unwrap();
    let now = now_ms();
    if st.phones.len() >= MAX_CONNS {
        return deny(ws, "busy");
    }
    let psk = if pairing {
        match st.code.as_ref().filter(|c| Instant::now() < c.until) {
            Some(c) => c.secret,
            None => return deny(ws, "code"),
        }
    } else {
        match st.devices.iter().find(|d| Some(d.id.as_str()) == auth["device"].as_str() && !d.expired(now)) {
            Some(d) => d.key,
            None => return deny(ws, "unpaired"),
        }
    };
    let mut channel = wire::Channel::new(&psk, &salt, true);
    let Some(said) = channel.open(sealed).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
        return deny(ws, if pairing { "code" } else { "unpaired" });
    };
    let range = (said["proto"][0].as_u64().unwrap_or(1) as u32, said["proto"][1].as_u64().unwrap_or(1) as u32);
    let (proto, upgrade) = wire::negotiate((wire::PROTO_MIN, wire::PROTO), range);
    let mut welcome = json!({"t": "welcome", "proto": proto, "upgrade": upgrade, "mac": {"id": st.cfg.id, "name": hub.name}, "addrs": addrs(&st), "relay": hub.push.url(), "version": env!("CARGO_PKG_VERSION")});
    // this hub says the screen's state before `ready`, and can lock it
    welcome["screen_state"] = true.into();
    // a pairing is the person's own doing
    let probe = !pairing && said["probe"] == true;

    let tailnet = from.tailnet;
    let (device, mode, next) = if pairing {
        let Some((public, shared)) = ephemeral(auth["epk"].as_str().unwrap_or("")) else { return deny(ws, "refused") };
        let code = st.code.as_ref()?;
        let (secret, mode, remote) = (code.secret, code.mode, code.remote);
        if from.relayed && !remote {
            return deny(ws, "code");
        }
        let key = wire::device_key(&shared, &secret, &salt);
        let id = wire::hex(&wire::random::<8>());
        st.devices.push(Device { id: id.clone(), key, label: clean_label(said["name"].as_str().unwrap_or("")), mode, created_ms: now, last_seen_ms: now, tailnet, push: None, clears: false, stops: false, remote, app_relay: app_relay(&said) });
        if !hub.opts.reusable_code {
            st.code = None;
        }
        welcome["epk"] = B64.encode(public).into();
        let label = st.devices.last().map(|d| d.label.clone()).unwrap_or_default();
        eprintln!("hub: a new device was paired: {label} ({}), id {id}", mode.name());
        for s in st.sources.values() {
            let _ = s.tx.send(json!({"t": "paired", "label": label, "mode": mode.name()}));
        }
        (id, mode, Some(wire::Channel::new(&key, &salt, true)))
    } else {
        let d = st.devices.iter_mut().find(|d| Some(d.id.as_str()) == auth["device"].as_str())?;
        if from.relayed && !d.remote {
            return deny(ws, "refused");
        }
        if !probe {
            (d.last_seen_ms, d.tailnet) = (now, tailnet);
        }
        d.app_relay = app_relay(&said);
        let (id, mode, key) = (d.id.clone(), d.mode, d.key);
        // forward secrecy: asked for by the device, and required of one that comes through the relay
        let next = match auth["epk"].as_str() {
            Some(theirs) => {
                let Some((public, shared)) = ephemeral(theirs) else { return deny(ws, "refused") };
                welcome["epk"] = B64.encode(public).into();
                Some(wire::Channel::new(&wire::session_key(&shared, &key, &salt), &salt, true))
            }
            None if from.relayed => return deny(ws, "refused"),
            None => None,
        };
        (id, mode, next)
    };
    welcome["device"] = device.clone().into();
    welcome["mode"] = mode.name().into();
    welcome["remote"] = remote_of(&st, st.devices.iter().any(|d| d.id == device && d.remote));
    hub.save(&mut st);
    hub.sync_relay(&st);

    // the welcome is sealed with the key the device already has; a new device switches to its own key after it
    ws.channel = Some(channel);
    ws.limit(mode);
    if !ws.put(&welcome) {
        return None;
    }
    if next.is_some() {
        ws.channel = next;
    }
    ws.parts = said["parts"] == true;
    // pairing through the relay needs no subscription, so it carries nothing: the phone comes back as a paired one
    if pairing && from.relayed {
        let _ = ws.put(&json!({"ev": "bye", "reason": "restarting"}));
        tell_watchers(&st);
        return None;
    }
    st.next += 1;
    let conn = st.next;
    let (tx, rx) = bounded::<Out>(QUEUE);
    // under the same lock as the snapshot: no change falls between them
    for (id, s) in &st.sources {
        let _ = tx.try_send(Out::Msg(json!({"ev": "master", "master": s.master(id)})));
    }
    // a browser says what it likes in `platform`, but it cannot leave out its Origin
    let app = !from.browser && said["platform"] == "ios";
    // before `ready`: a widget that has seen `ready` without it knows that it will not come
    let told = screen_for(st.cfg.unlock, st.screen, &st.devices, &device, app);
    if let Some(state) = told {
        let _ = tx.try_send(Out::Msg(screen_event(state)));
    }
    let _ = tx.try_send(Out::Msg(json!({"ev": "ready"})));
    if let Some(a) = st.secret.as_ref().filter(|a| a.tx.is_some() && mode == Mode::Control && upgrade.is_none() && !probe) {
        let _ = tx.try_send(Out::Msg(a.event()));
    }
    st.phones.insert(conn, Phone { device: device.clone(), tx, sock, relayed: from.relayed, app, told, probe });
    hub.set_watched(&st);
    tell_watchers(&st);
    Some(Paired { conn, device, proto, readonly: upgrade.is_some(), app, rx })
}

fn session(hub: &Arc<Hub>, ws: &mut Ws, brx: &Receiver<Vec<u8>>, sock: TcpStream, from: From, ticket: u64) {
    let Some(me) = hello(hub, ws, brx, sock, from) else { return };
    hub.proved(ticket);
    let mut last_in = Instant::now();
    let mut rate = (Instant::now(), 0u32);
    'conn: while ws.flush() {
        select! {
            recv(brx) -> chunk => {
                let Ok(chunk) = chunk else { break };
                // a big message (an image) takes a while: bytes arriving are a connection that lives
                last_in = Instant::now();
                ws.feed(chunk);
                loop {
                    let text = match ws.text() {
                        Ok(Some(t)) => t,
                        Ok(None) => break,
                        Err(()) => break 'conn,
                    };
                    // a message that does not open ends the connection without an answer
                    let Some(mut plain) = ws.channel.as_mut().and_then(|c| c.open(&text).ok()) else { break 'conn };
                    let parsed = serde_json::from_str::<Value>(&plain);
                    // it may hold the Mac's password
                    unlock::wipe(&mut plain);
                    let Ok(mut v) = parsed else { break 'conn };
                    if rate.0.elapsed() >= Duration::from_secs(1) {
                        rate = (Instant::now(), 0);
                    }
                    rate.1 += 1;
                    if rate.1 > MAX_PER_SEC {
                        let _ = ws.put(&json!({"ev": "bye", "reason": "too many requests"}));
                        break 'conn;
                    }
                    let go_on = request(hub, ws, &me, &v);
                    if let Some(Value::String(password)) = v.get_mut("password") {
                        unlock::wipe(password);
                    }
                    if !go_on {
                        break 'conn;
                    }
                }
            }
            recv(me.rx) -> out => match out {
                Ok(Out::Msg(v)) => {
                    if v["ev"] == "mode" {
                        ws.limit(if v["mode"] == "control" { Mode::Control } else { Mode::View });
                    }
                    if !ws.put(&v) {
                        break;
                    }
                }
                Ok(Out::Bye(why)) => {
                    let _ = ws.put(&json!({"ev": "bye", "reason": why}));
                    break;
                }
                // revoked and forgotten: what was queued is out
                Err(_) => break,
            },
            recv(after(IDLE.saturating_sub(last_in.elapsed()))) -> _ => break,
        }
    }
    let mut st = hub.st.lock().unwrap();
    let probe = st.phones.remove(&me.conn).is_some_and(|p| p.probe);
    st.pending.retain(|_, p| p.phone != me.conn);
    if let Some(d) = st.devices.iter_mut().find(|d| d.id == me.device && !probe) {
        d.last_seen_ms = now_ms();
        st.dirty = true;
    }
    hub.set_watched(&st);
    tell_watchers(&st);
}

/// The fields of a request that a window gets: nothing else of what the device wrote.
const FORWARDED: [&str; 28] = ["pane", "after", "before", "lines", "text", "images", "queue", "discard", "keys", "ask", "choice", "value", "effort", "o", "i", "pic", "full", "refresh", "name", "running", "cancel", "upload", "size", "at", "d", "file", "path", "files"];

fn reply(ws: &mut Ws, rid: &Value, mut a: Value) -> bool {
    a["ev"] = "reply".into();
    a["rid"] = rid.clone();
    ws.put(&a)
}

/// One message of a paired device. false: the connection ends.
fn request(hub: &Arc<Hub>, ws: &mut Ws, me: &Paired, v: &Value) -> bool {
    let op = v["op"].as_str().unwrap_or("");
    let rid = v["rid"].clone();
    let mut st = hub.st.lock().unwrap();
    // revoked a moment ago
    let Some(mode) = st.devices.iter().find(|d| d.id == me.device).map(|d| d.mode) else {
        let _ = ws.put(&json!({"ev": "bye", "reason": "revoked"}));
        return false;
    };
    let no = |code: &str, error: &str| json!({"ok": false, "code": code, "error": error});
    let done = json!({"ok": true});
    let writes = matches!(op, "send" | "upload" | "keys" | "answer" | "commands" | "models" | "model" | "secret" | "accounts" | "switch");
    match op {
        "ping" => return reply(ws, &rid, json!({"ok": true, "ts": v["ts"]})),
        "devices" => return reply(ws, &rid, json!({"ok": true, "devices": device_list(&st, Some(&me.device))})),
        // the device's own settings: its name, and going down to view only (never up: that takes the Mac)
        "rename" => {
            let label = clean_label(v["label"].as_str().unwrap_or(""));
            if let Some(d) = st.devices.iter_mut().find(|d| d.id == me.device) {
                d.label = label;
            }
            hub.save(&mut st);
            tell_watchers(&st);
            return reply(ws, &rid, done);
        }
        "view_only" => {
            let ok = reply(ws, &rid, done);
            hub.set_mode(&mut st, &me.device, Mode::View);
            tell_watchers(&st);
            return ok;
        }
        "logout" => {
            let _ = reply(ws, &rid, done);
            hub.revoke(&mut st, Some(&me.device));
            tell_watchers(&st);
            return false;
        }
        "revoke" => {
            if me.readonly {
                return reply(ws, &rid, no("version", "one side is too old to change anything"));
            }
            if mode != Mode::Control {
                return reply(ws, &rid, no("view_only", "this device may only view"));
            }
            let Some(id) = v["device"].as_str() else { return reply(ws, &rid, no("bad_request", "no device")) };
            let ok = reply(ws, &rid, done);
            hub.revoke(&mut st, Some(id));
            tell_watchers(&st);
            return ok && id != me.device;
        }
        "feed" | "pic" | "file" | "screen" | "usage" | "send" | "upload" | "keys" | "answer" | "commands" | "models" | "model" | "secret" | "accounts" | "switch" => {}
        // hearing of questions is reading: a view-only device may, too
        "push_register" => {
            let ticket = match &v["ticket"] {
                Value::Null => None,
                Value::String(t) if !t.is_empty() && t.len() <= MAX_TICKET => Some(t.clone()),
                _ => return reply(ws, &rid, no("bad_request", "not a ticket")),
            };
            // one phone, one ticket: a phone that paired again must not hear everything twice
            for d in st.devices.iter_mut() {
                if d.id == me.device {
                    d.push = ticket.clone();
                    d.clears = v["clears"] == true;
                    d.stops = v["stops"] == true;
                } else if d.push == ticket {
                    d.push = None;
                }
            }
            hub.save(&mut st);
            return reply(ws, &rid, done);
        }
        // the hub's own, under the same switch and the same rules as unlocking
        "lock" => {
            if me.readonly {
                return reply(ws, &rid, no("version", "one side is too old to change anything"));
            }
            if mode != Mode::Control {
                return reply(ws, &rid, no("view_only", "this device may only view"));
            }
            if !me.app {
                return reply(ws, &rid, no("app_only", "only the phone app can lock the Mac"));
            }
            if !st.cfg.unlock {
                return reply(ws, &rid, no("off", "Locking from the phone is off. On the Mac: master-agent hub unlock on"));
            }
            if st.locking || st.unlock.typing() {
                return reply(ws, &rid, no("busy", "The Mac is being locked or unlocked."));
            }
            st.locking = true;
            let label = st.devices.iter().find(|d| d.id == me.device).map(|d| d.label.clone()).unwrap_or_default();
            // the screen takes a moment to say it is locked: never on the connection's thread, never under the lock
            let (hub, conn, device) = (hub.clone(), me.conn, me.device.clone());
            std::thread::spawn(move || {
                let outcome = unlock::lock_screen(&*hub.opts.screen);
                eprintln!("hub: lock asked by {label} ({device}): {}", outcome.map_or_else(|(code, _)| code, |()| "locked"));
                let mut st = hub.st.lock().unwrap();
                st.locking = false;
                if let Some(phone) = st.phones.get(&conn) {
                    let mut a = match outcome {
                        Ok(()) => json!({"ok": true}),
                        Err((code, error)) => json!({"ok": false, "code": code, "error": error}),
                    };
                    a["ev"] = "reply".into();
                    a["rid"] = rid;
                    phone.send(Out::Msg(a));
                }
                drop(st);
                hub.look_at_screen();
            });
            return true;
        }
        // typed by the hub itself: the password reaches no window, no file and no log
        "unlock" => {
            if me.readonly {
                return reply(ws, &rid, no("version", "one side is too old to change anything"));
            }
            if mode != Mode::Control {
                return reply(ws, &rid, no("view_only", "this device may only view"));
            }
            if !me.app {
                return reply(ws, &rid, no("app_only", "only the phone app can unlock the Mac"));
            }
            if !st.cfg.unlock {
                return reply(ws, &rid, no("off", "Unlocking from the phone is off. On the Mac: master-agent hub unlock on"));
            }
            let Some(password) = v["password"].as_str().filter(|p| unlock::usable(p)) else { return reply(ws, &rid, no("bad_request", "not a password this Mac can type")) };
            if st.locking {
                return reply(ws, &rid, no("busy", "The Mac is being locked."));
            }
            if let Err((code, error)) = st.unlock.begin(Instant::now()) {
                return reply(ws, &rid, no(code, error));
            }
            let label = st.devices.iter().find(|d| d.id == me.device).map(|d| d.label.clone()).unwrap_or_default();
            // typing takes seconds: never on the connection's thread, never under the lock
            let (hub, conn, device, mut password) = (hub.clone(), me.conn, me.device.clone(), password.to_string());
            std::thread::spawn(move || {
                let outcome = unlock::attempt(&*hub.opts.screen, &password);
                unlock::wipe(&mut password);
                if outcome == unlock::Outcome::Permission {
                    hub.ask_permission();
                }
                eprintln!("hub: unlock asked by {label} ({device}): {outcome:?}");
                let mut st = hub.st.lock().unwrap();
                st.unlock.end(outcome);
                if let Some(phone) = st.phones.get(&conn) {
                    let mut a = match outcome.error() {
                        None => json!({"ok": true}),
                        Some((code, error)) => json!({"ok": false, "code": code, "error": error}),
                    };
                    a["ev"] = "reply".into();
                    a["rid"] = rid;
                    phone.send(Out::Msg(a));
                }
                drop(st);
                hub.look_at_screen();
            });
            return true;
        }
        _ => return reply(ws, &rid, no("unknown_op", "this Mac does not know this request")),
    }
    if writes && me.readonly {
        return reply(ws, &rid, no("version", "one side is too old: reading only"));
    }
    if writes && mode != Mode::Control {
        return reply(ws, &rid, no("view_only", "this device may only view"));
    }
    // the hub's own: no window has a say in it
    if op == "secret" {
        let answer = secret_answer(&mut st, &me.device, v);
        return reply(ws, &rid, answer);
    }
    let master = v["master"].as_str().unwrap_or("");
    let Some(tx) = st.sources.get(master).map(|s| s.tx.clone()) else { return reply(ws, &rid, no("gone", "that window is closed")) };
    let mut req: Map<String, Value> = FORWARDED.iter().filter(|k| !v[**k].is_null()).map(|k| (k.to_string(), v[*k].clone())).collect();
    req.insert("op".into(), op.into());
    // pictures only for a device that may control: redaction cannot read pixels
    req.insert("pics".into(), (mode == Mode::Control).into());
    // a big file is not carried through the relay
    req.insert("relayed".into(), st.phones.get(&me.conn).is_some_and(|p| p.relayed).into());
    st.next += 1;
    let id = st.next;
    st.pending.insert(id, Pending { phone: me.conn, rid: rid.clone(), source: master.into(), at: Instant::now() });
    if tx.send(json!({"t": "req", "rid": id, "req": req, "proto": me.proto})).is_err() {
        st.pending.remove(&id);
        return reply(ws, &rid, no("gone", "that window is closed"));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_warning_about_the_relay_is_only_for_an_app_that_says_it_was_built_for_another() {
        let (mine, other) = ("https://mine.example", "https://other.example");
        let needed = |said: Value, remote, push| not_built_for(app_relay(&said).as_deref(), [remote, push]).map(String::from);
        // an app from before this and a browser do not say: no warning
        assert_eq!(needed(json!({}), Some(mine), Some(mine)), None);
        // the store's app at an official Mac, and a build of one's own at its own relay
        assert_eq!(needed(json!({"relay": mine}), Some(mine), Some(mine)), None);
        assert_eq!(needed(json!({"relay": other}), Some(mine), Some(mine)), Some(mine.to_string()));
        assert_eq!(needed(json!({"relay": ""}), None, Some(mine)), Some(mine.to_string()), "built with none");
        assert_eq!(needed(json!({"relay": mine}), Some(other), Some(mine)), Some(other.to_string()), "`remote.url` names another");
        assert_eq!(needed(json!({"relay": other}), None, None), None, "a Mac with no relay has nothing to build for");
    }

    fn plan(hosts: &[bool]) -> net::Plan {
        net::Plan { hosts: hosts.iter().map(|t| net::Host { name: "h".into(), tailnet: *t }).collect(), ..Default::default() }
    }

    #[test]
    fn the_device_list_says_when_the_phone_needs_tailscale() {
        let mut d = Device { id: "a".into(), key: [0; 32], label: "p".into(), mode: Mode::View, created_ms: 0, last_seen_ms: 0, tailnet: false, push: None, clears: false, stops: false, remote: false, app_relay: None };
        assert_eq!(tailscale_need(&plan(&[true, true]), &d), Some("needs"), "no other address is served");
        assert_eq!(tailscale_need(&plan(&[false, true]), &d), None, "it came over the LAN");
        d.tailnet = true;
        assert_eq!(tailscale_need(&plan(&[false, true]), &d), Some("away"), "it came over Tailscale last time");
        assert_eq!(tailscale_need(&plan(&[]), &Device { tailnet: false, ..d }), None);
    }

    #[test]
    fn a_big_message_is_cut_into_parts_between_characters() {
        assert_eq!(pieces("{}".into()), ["{}"]);
        // two bytes a letter and one odd byte in front: a cut at the size alone would be inside a letter
        let whole = format!("x{}", "đ".repeat(PART));
        let got = pieces(whole.clone());
        assert_eq!(got.len(), 3);
        assert!(got.iter().all(|p| p.len() <= PART + 1), "{:?}", got.iter().map(String::len).collect::<Vec<_>>());
        assert!(got[..2].iter().all(|p| p.starts_with('+')) && got[2].starts_with('='));
        assert_eq!(got.iter().map(|p| &p[1..]).collect::<String>(), whole);
    }

    #[test]
    fn a_waiting_connection_makes_room_from_its_own_address_first() {
        let ip = |n: u8| IpAddr::from([10, 0, 0, n]);
        let mut full: Vec<IpAddr> = (0..MAX_WAITING as u8).map(|i| ip(i / 8)).collect();
        assert_eq!(to_drop(&full[..7], ip(0)), None);
        assert_eq!(to_drop(&full, ip(2)), Some(16), "its own oldest");
        assert_eq!(to_drop(&full, ip(9)), Some(0), "all full: the oldest");
        full.truncate(9);
        assert_eq!(to_drop(&full, ip(1)), None, "one address at its share does not cost another its place");
    }
}
