//! SPIKE (feature "remote-web", off by default): the window's panes on a phone's browser, no install on the phone.
//!
//! One tiny HTTP + WebSocket server in the window / daemon process. The page (web/) is a static file set served from it. A WebSocket is one more
//! viewer of the panes (Manager::watch: the attached UI is not cut off). Pairing: a one-time token (128 bit, short TTL) in the URL fragment of a QR;
//! the first message of a connection redeems it for a session secret. With a key in the fragment too (e2e) every message is a NaCl secretbox, so a
//! relay in the middle sees ciphertext only. A relay leg is the same connection handler dialled out (--remote-web-relay).
use base64::Engine as _;
use crossbeam_channel::{Receiver, RecvTimeoutError};
use crypto_secretbox::aead::{Aead, KeyInit};
use crypto_secretbox::XSalsa20Poly1305;
use ma_core::tap::{Frame, Tap};
use ma_core::Manager;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
const B64URL: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// sees the panes, types nothing (enforced here, not by the page)
    View,
    Control,
}
impl Mode {
    pub fn parse(s: &str) -> Result<Mode, String> {
        match s {
            "view" => Ok(Mode::View),
            "control" => Ok(Mode::Control),
            _ => Err(format!("mode: view or control, not {s:?}")),
        }
    }
    fn name(self) -> &'static str {
        if self == Mode::View { "view" } else { "control" }
    }
}

#[derive(Clone, Debug)]
pub struct Opts {
    /// where to listen, e.g. 0.0.0.0:7788 (port 0: any)
    pub bind: String,
    pub mode: Mode,
    /// how long the one-time pairing token lives
    pub token_ttl: Duration,
    /// every message is encrypted with a key that only the QR carries
    pub e2e: bool,
    /// dial out to this relay (ws://host:port) instead of / as well as listening
    pub relay: Option<String>,
    /// the host name or IP the QR shows (default: this Mac's LAN address)
    pub host: Option<String>,
}

static OPTS: OnceLock<Opts> = OnceLock::new();
pub fn set_opts(o: Opts) {
    let _ = OPTS.set(o);
}
pub fn opts() -> Option<&'static Opts> {
    OPTS.get()
}
/// SIGUSR1: mint a new pairing token (the spike's stand-in for a key in the window that shows a new QR).
pub static REPAIR: AtomicBool = AtomicBool::new(false);
pub extern "C" fn on_usr1(_: libc::c_int) {
    REPAIR.store(true, Ordering::SeqCst);
}
/// SIGUSR2: forget every paired phone (live connections end within a second).
pub static REVOKE: AtomicBool = AtomicBool::new(false);
pub extern "C" fn on_usr2(_: libc::c_int) {
    REVOKE.store(true, Ordering::SeqCst);
}

fn random(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
    b
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
/// no early exit on the first differing byte
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

// ---- pairing, sessions, rate limit -------------------------------------------------------------------------------------------------------

struct Pairing {
    token: String,
    expires: Instant,
    mode: Mode,
}
struct Session {
    expires: Instant,
    mode: Mode,
}
#[derive(Default)]
struct AuthState {
    pairing: Option<Pairing>,
    sessions: HashMap<String, Session>,
    fails: VecDeque<Instant>,
    locked_until: Option<Instant>,
}
pub struct Auth {
    st: Mutex<AuthState>,
    session_ttl: Duration,
}
const MAX_FAILS: usize = 5;
const FAIL_WINDOW: Duration = Duration::from_secs(60);
const LOCKOUT: Duration = Duration::from_secs(60);

impl Auth {
    pub fn new(session_ttl: Duration) -> Auth {
        Auth { st: Mutex::new(AuthState::default()), session_ttl }
    }
    /// A new pairing token replaces the old one (one at a time).
    pub fn new_pairing(&self, ttl: Duration, mode: Mode) -> String {
        let token = hex(&random(16));
        self.st.lock().unwrap().pairing = Some(Pairing { token: token.clone(), expires: Instant::now() + ttl, mode });
        token
    }
    fn fail(s: &mut AuthState, now: Instant) {
        s.fails.push_back(now);
        while s.fails.front().map_or(false, |t| now.duration_since(*t) > FAIL_WINDOW) {
            s.fails.pop_front();
        }
        if s.fails.len() >= MAX_FAILS {
            s.locked_until = Some(now + LOCKOUT);
            s.fails.clear();
        }
    }
    fn locked(s: &AuthState, now: Instant) -> bool {
        s.locked_until.map_or(false, |t| now < t)
    }
    /// The token is consumed by the first right use (under the lock: two at once cannot both win). Wrong ones count toward a lockout.
    pub fn redeem(&self, token: &str) -> Result<(String, Mode), &'static str> {
        let now = Instant::now();
        let mut s = self.st.lock().unwrap();
        if Self::locked(&s, now) {
            return Err("locked: too many wrong tokens, wait a minute");
        }
        let ok = s.pairing.as_ref().map_or(false, |p| now < p.expires && same(&p.token, token));
        if !ok {
            Self::fail(&mut s, now);
            return Err("refused");
        }
        let p = s.pairing.take().unwrap();
        let session = hex(&random(32));
        s.sessions.insert(session.clone(), Session { expires: now + self.session_ttl, mode: p.mode });
        Ok((session, p.mode))
    }
    pub fn resume(&self, session: &str) -> Result<Mode, &'static str> {
        let now = Instant::now();
        let mut s = self.st.lock().unwrap();
        if Self::locked(&s, now) {
            return Err("locked: too many wrong tokens, wait a minute");
        }
        s.sessions.retain(|_, v| now < v.expires);
        let found = s.sessions.iter().find(|(k, _)| same(k, session)).map(|(_, v)| v.mode);
        match found {
            Some(m) => Ok(m),
            None => {
                Self::fail(&mut s, now);
                Err("refused")
            }
        }
    }
    pub fn alive(&self, session: &str) -> bool {
        self.st.lock().unwrap().sessions.get(session).map_or(false, |v| Instant::now() < v.expires)
    }
    pub fn revoke(&self, session: &str) {
        self.st.lock().unwrap().sessions.remove(session);
    }
    pub fn revoke_all(&self) {
        let mut s = self.st.lock().unwrap();
        s.sessions.clear();
        s.pairing = None;
    }
}

// ---- end-to-end layer ---------------------------------------------------------------------------------------------------------------------

/// base64(nonce || secretbox). nonce = dir(1) || connection salt(15) || counter(8, big endian). The receiver pins the salt of the first message and wants
/// a rising counter: no replay, no reorder inside a connection (a replay into another connection has another salt; the hello also carries the server's challenge).
pub struct Cipher {
    sb: XSalsa20Poly1305,
    send_dir: u8,
    salt: [u8; 15],
    ctr: u64,
    peer_salt: Option<[u8; 15]>,
    peer_ctr: Option<u64>,
}
impl Cipher {
    /// dir: 1 for the server's messages, 2 for the browser's
    pub fn new(key: &[u8; 32], send_dir: u8) -> Cipher {
        let mut salt = [0u8; 15];
        salt.copy_from_slice(&random(15));
        Cipher { sb: XSalsa20Poly1305::new(key.into()), send_dir, salt, ctr: 0, peer_salt: None, peer_ctr: None }
    }
    pub fn seal(&mut self, plain: &str) -> String {
        let mut n = [0u8; 24];
        n[0] = self.send_dir;
        n[1..16].copy_from_slice(&self.salt);
        n[16..].copy_from_slice(&self.ctr.to_be_bytes());
        self.ctr += 1;
        let ct = self.sb.encrypt((&n).into(), plain.as_bytes()).expect("seal");
        let mut out = n.to_vec();
        out.extend(ct);
        B64.encode(out)
    }
    pub fn open(&mut self, msg: &str) -> Result<String, &'static str> {
        let b = B64.decode(msg.trim()).map_err(|_| "not base64")?;
        if b.len() < 24 + 16 {
            return Err("short");
        }
        let (n, ct) = b.split_at(24);
        let want_dir = if self.send_dir == 1 { 2 } else { 1 };
        if n[0] != want_dir {
            return Err("wrong direction");
        }
        let salt: [u8; 15] = n[1..16].try_into().unwrap();
        let ctr = u64::from_be_bytes(n[16..].try_into().unwrap());
        if self.peer_salt.map_or(false, |s| s != salt) || self.peer_ctr.map_or(false, |c| ctr <= c) {
            return Err("replayed or out of order");
        }
        let plain = self.sb.decrypt(n.into(), ct).map_err(|_| "bad key or tampered")?;
        self.peer_salt = Some(salt);
        self.peer_ctr = Some(ctr);
        String::from_utf8(plain).map_err(|_| "not utf-8")
    }
}

// ---- the connection -----------------------------------------------------------------------------------------------------------------------

pub struct Shared {
    pub m: Arc<Manager>,
    pub auth: Auth,
    pub opts: Opts,
    /// the key the QR carries (e2e or relay): every message of a connection is sealed with it
    pub key: Option<[u8; 32]>,
}

type Ws = WebSocket<TcpStream>;

fn put(ws: &mut Ws, c: &mut Option<Cipher>, v: &Value) -> bool {
    let s = v.to_string();
    let s = match c {
        Some(c) => c.seal(&s),
        None => s,
    };
    ws.write(Message::text(s)).is_ok()
}
fn is_timeout(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}
/// The next text message (decrypted), None on timeout, Err on close / failure.
fn get(ws: &mut Ws, c: &mut Option<Cipher>) -> Result<Option<Value>, ()> {
    match ws.read() {
        Ok(Message::Text(t)) => {
            let plain = match c {
                Some(c) => c.open(t.as_str()).map_err(|_| ())?,
                None => t.as_str().to_string(),
            };
            Ok(Some(serde_json::from_str(&plain).map_err(|_| ())?))
        }
        Ok(Message::Close(_)) => Err(()),
        Ok(_) => Ok(None),
        Err(e) if is_timeout(&e) => Ok(None),
        Err(_) => Err(()),
    }
}

fn init_message(m: &Arc<Manager>, tap: &Arc<Tap>) -> Value {
    let panes: Vec<Value> = m
        .watch(tap.clone())
        .into_iter()
        .map(|(snap, state)| {
            let mut i = snap.info;
            i["snap"] = B64.encode(&snap.ansi).into();
            i["state"] = state;
            i
        })
        .collect();
    json!({"t": "init", "panes": panes, "master": m.master.load(Ordering::SeqCst), "ask_master": m.ask_master.load(Ordering::SeqCst), "items": serde_json::to_value(m.board_items()).unwrap_or_default()})
}

/// One browser (or relay leg) from the first message to the end. The socket's read timeout is the poll interval: read, then drain the viewer's queue.
pub fn serve_ws(sh: &Arc<Shared>, mut ws: Ws) {
    let mut cipher = sh.key.as_ref().map(|k| Cipher::new(k, 1));
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(30)));
    let _ = ws.get_ref().set_nodelay(true);
    // a phone that stops reading must not hold this thread for ever
    let _ = ws.get_ref().set_write_timeout(Some(Duration::from_secs(10)));
    // the server speaks first, with a challenge the hello must repeat: a recorded hello is useless on another connection
    let challenge = hex(&random(16));
    if !put(&mut ws, &mut cipher, &json!({"t": "challenge", "c": challenge})) || ws.flush().is_err() {
        return;
    }
    // hello within 5 s
    let began = Instant::now();
    let (session, mode, fresh) = loop {
        if began.elapsed() > Duration::from_secs(5) {
            return;
        }
        let Ok(msg) = get(&mut ws, &mut cipher) else { return };
        let Some(v) = msg else { continue };
        let denied = |ws: &mut Ws, cipher: &mut Option<Cipher>, why: &str| {
            let _ = put(ws, cipher, &json!({"t": "denied", "reason": why}));
            let _ = ws.flush();
            let _ = ws.close(None);
            let _ = ws.flush();
        };
        if v["t"] != "hello" || v["c"].as_str() != Some(challenge.as_str()) {
            denied(&mut ws, &mut cipher, "refused");
            return;
        }
        if let Some(tok) = v["token"].as_str() {
            match sh.auth.redeem(tok) {
                Ok((s, m)) => break (s, m, true),
                Err(why) => return denied(&mut ws, &mut cipher, why),
            }
        } else if let Some(s) = v["session"].as_str() {
            match sh.auth.resume(s) {
                Ok(m) => break (s.to_string(), m, false),
                Err(why) => return denied(&mut ws, &mut cipher, why),
            }
        }
        return denied(&mut ws, &mut cipher, "refused");
    };
    let (tap, rx) = Tap::new(8192);
    let mut hello_ok = json!({"t": "hello_ok", "mode": mode.name()});
    if fresh {
        hello_ok["session"] = session.clone().into();
    }
    let init = init_message(&sh.m, &tap);
    if !put(&mut ws, &mut cipher, &hello_ok) || !put(&mut ws, &mut cipher, &init) || ws.flush().is_err() {
        sh.m.unwatch(&tap);
        return;
    }
    run_session(sh, &mut ws, &mut cipher, &session, mode, &tap, &rx);
    sh.m.unwatch(&tap);
    let _ = ws.close(None);
    let _ = ws.flush();
}

const MAX_INPUT: usize = 64 * 1024;

fn run_session(sh: &Arc<Shared>, ws: &mut Ws, cipher: &mut Option<Cipher>, session: &str, mode: Mode, tap: &Arc<Tap>, rx: &Receiver<Frame>) {
    let mut last_alive = Instant::now();
    let mut last_state = Instant::now() - Duration::from_secs(1);
    loop {
        // the worker list (name, proc, ui, dialog): the window's state ticker only runs for an attached UI, so each viewer asks for its own
        if last_state.elapsed() > Duration::from_millis(500) {
            last_state = Instant::now();
            let states: Vec<Value> = sh.m.panes().iter().map(|p| p.state()).collect();
            tap.send(Frame::Json(json!({"ev": "state", "panes": states})));
        }
        match get(ws, cipher) {
            Err(()) => return,
            Ok(Some(v)) => {
                if let Some(reply) = handle_client(sh, session, mode, tap, &v) {
                    if reply == "logout" {
                        return;
                    }
                }
            }
            Ok(None) => {}
        }
        let mut n = 0;
        loop {
            match rx.recv_timeout(Duration::from_millis(if n == 0 { 1 } else { 0 })) {
                Ok(frame) => {
                    let line = match frame {
                        Frame::Out(pane, bytes) => json!({"ev": "out", "pane": pane, "b64": B64.encode(&bytes)}),
                        Frame::Json(v) => v,
                    };
                    let bye = line["ev"] == "bye" || line["ev"] == "quit";
                    if !put(ws, cipher, &line) {
                        return;
                    }
                    if bye {
                        let _ = ws.flush();
                        return;
                    }
                    n += 1;
                    if n >= 512 {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if ws.flush().is_err() {
            return;
        }
        if tap.overflow.load(Ordering::SeqCst) {
            let _ = put(ws, cipher, &json!({"ev": "bye", "reason": "too slow: connect again"}));
            let _ = ws.flush();
            return;
        }
        if last_alive.elapsed() > Duration::from_secs(1) {
            last_alive = Instant::now();
            if !sh.auth.alive(session) {
                let _ = put(ws, cipher, &json!({"ev": "bye", "reason": "session revoked"}));
                let _ = ws.flush();
                return;
            }
        }
    }
}

/// Browser -> window. Returns "logout" when the connection should end.
fn handle_client(sh: &Arc<Shared>, session: &str, mode: Mode, tap: &Arc<Tap>, v: &Value) -> Option<&'static str> {
    let reply = |t: &str, why: String| {
        tap.send(Frame::Json(json!({"ev": "error", "for": t, "error": why})));
    };
    let t = v["t"].as_str().unwrap_or("");
    if t == "logout" {
        sh.auth.revoke(session);
        return Some("logout");
    }
    if !matches!(t, "input" | "keys" | "send") {
        return None;
    }
    if mode != Mode::Control {
        reply(t, "view only".into());
        return None;
    }
    let Some(pane) = v["pane"].as_u64().and_then(|p| sh.m.pane(p as u32).ok()) else {
        reply(t, "no such pane".into());
        return None;
    };
    match t {
        "input" => match v["b64"].as_str().and_then(|s| B64.decode(s).ok()) {
            Some(b) if b.len() <= MAX_INPUT => pane.user_input(&b),
            _ => reply(t, "bad or too long input".into()),
        },
        "keys" => {
            let keys: Vec<String> = v["keys"].as_array().map(|a| a.iter().filter_map(|k| k.as_str().map(String::from)).collect()).unwrap_or_default();
            if let Err(e) = pane.send_keys(&keys) {
                reply(t, e.msg);
            }
        }
        "send" => {
            // the same guarded send the master's tools use (refuses a dialog, a busy pane, a typed draft); it waits for proof, so not on this thread
            let text = v["text"].as_str().unwrap_or("").to_string();
            let (m, tap, id, force) = (sh.m.clone(), tap.clone(), pane.id, v["force"].as_bool().unwrap_or(false));
            std::thread::spawn(move || {
                let r = match m.send(id, None, text, false, force, false) {
                    Ok(v) => json!({"ev": "sent", "pane": id, "ok": true, "result": v}),
                    Err(e) => json!({"ev": "sent", "pane": id, "ok": false, "code": e.code, "error": e.msg}),
                };
                tap.send(Frame::Json(r));
            });
        }
        _ => {}
    }
    None
}

// ---- HTTP ----------------------------------------------------------------------------------------------------------------------------------

const INDEX: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const XTERM_JS: &str = include_str!("../web/xterm.js");
const XTERM_CSS: &str = include_str!("../web/xterm.css");
const NACL_JS: &str = include_str!("../web/nacl.js");

fn asset(path: &str) -> Option<(&'static str, &'static str)> {
    Some(match path {
        "/" | "/index.html" => ("text/html; charset=utf-8", INDEX),
        "/app.js" => ("application/javascript", APP_JS),
        "/xterm.js" => ("application/javascript", XTERM_JS),
        "/xterm.css" => ("text/css", XTERM_CSS),
        "/nacl.js" => ("application/javascript", NACL_JS),
        _ => return None,
    })
}

struct Head {
    path: String,
    host: String,
    origin: Option<String>,
    upgrade: bool,
}

/// Peek the request head without consuming it (a WebSocket upgrade is handed to tungstenite untouched).
fn peek_head(s: &TcpStream) -> Option<(Head, usize)> {
    let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
    let began = Instant::now();
    let mut buf = vec![0u8; 8192];
    loop {
        let n = s.peek(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        let mut hs = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut hs);
        match req.parse(&buf[..n]) {
            Ok(httparse::Status::Complete(len)) => {
                let h = |name: &str| req.headers.iter().find(|h| h.name.eq_ignore_ascii_case(name)).and_then(|h| std::str::from_utf8(h.value).ok()).map(str::to_string);
                if req.method != Some("GET") {
                    return None;
                }
                let upgrade = h("upgrade").map_or(false, |u| u.eq_ignore_ascii_case("websocket"));
                return Some((Head { path: req.path?.split('?').next()?.to_string(), host: h("host")?, origin: h("origin"), upgrade }, len));
            }
            Ok(httparse::Status::Partial) if n < buf.len() && began.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(10)),
            _ => return None,
        }
    }
}

/// A Host that is an IP literal, localhost or a .local name: a DNS name pointed at this server by an attacker (rebinding) is refused.
fn host_ok(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') { rest.split(']').next().unwrap_or("") } else { host.rsplit_once(':').map_or(host, |(h, _)| h) };
    name.parse::<IpAddr>().is_ok() || name == "localhost" || name.ends_with(".local")
}

fn respond(mut s: TcpStream, status: &str, ctype: &str, body: &[u8], len: usize) {
    use std::io::Write;
    // the head was only peeked: read it off the socket now
    let mut sink = vec![0u8; len];
    let _ = s.read_exact(&mut sink);
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'self'; connect-src 'self' ws: wss:; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(body);
}

fn handle_conn(sh: Arc<Shared>, s: TcpStream) {
    let Some((head, len)) = peek_head(&s) else { return };
    if !host_ok(&head.host) {
        return respond(s, "421 Misdirected Request", "text/plain", b"bad host", len);
    }
    if head.upgrade {
        if head.path != "/ws" {
            return respond(s, "404 Not Found", "text/plain", b"not found", len);
        }
        // a page of another origin must not drive this socket (the secrets live in this origin's storage anyway)
        let same_origin = head.origin.as_deref().map_or(true, |o| o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")) == Some(head.host.as_str()));
        if !same_origin {
            return respond(s, "403 Forbidden", "text/plain", b"bad origin", len);
        }
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let cfg = WebSocketConfig::default().max_message_size(Some(256 * 1024));
        if let Ok(ws) = tungstenite::accept_with_config(s, Some(cfg)) {
            serve_ws(&sh, ws);
        }
        return;
    }
    match asset(&head.path) {
        Some((ct, body)) => respond(s, "200 OK", ct, body.as_bytes(), len),
        None => respond(s, "404 Not Found", "text/plain", b"not found", len),
    }
}

// ---- start ---------------------------------------------------------------------------------------------------------------------------------

fn lan_ip() -> IpAddr {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr()))
        .map(|a| a.ip())
        .unwrap_or_else(|_| "127.0.0.1".parse().unwrap())
}

pub fn qr_text(url: &str) -> String {
    use qrcode::render::unicode::Dense1x2;
    qrcode::QrCode::new(url.as_bytes()).map(|q| q.render::<Dense1x2>().quiet_zone(true).build()).unwrap_or_else(|e| format!("(no QR: {e})"))
}

/// The fragment never leaves the browser: not in the request line, not in a Referer, not in any server's log.
fn fragment(token: &str, key: Option<&[u8; 32]>, relay_path: Option<&str>) -> String {
    let mut f = format!("t={token}");
    if let Some(k) = key {
        f += &format!("&k={}", B64URL.encode(k));
    }
    if let Some(p) = relay_path {
        f += &format!("&p={p}");
    }
    f
}

/// Start the server (or the relay leg). Prints the pairing QR to stdout and writes the URL to <dir>/remote-web-<pid>.url (mode 0600).
pub fn start(m: Arc<Manager>, o: &Opts) -> std::io::Result<()> {
    let key = (o.e2e || o.relay.is_some()).then(|| {
        let mut k = [0u8; 32];
        k.copy_from_slice(&random(32));
        k
    });
    let sh = Arc::new(Shared { m, auth: Auth::new(Duration::from_secs(24 * 3600)), opts: o.clone(), key });
    let (ttl, mode) = (o.token_ttl, o.mode);
    let url_file = ma_core::server::socket_dir().join(format!("remote-web-{}.url", std::process::id()));
    let room = hex(&random(8));
    let base = if let Some(relay) = &o.relay {
        relay.replacen("ws://", "http://", 1).replacen("wss://", "https://", 1)
    } else {
        let listener = TcpListener::bind(&o.bind)?;
        let la = listener.local_addr()?;
        let host = o.host.clone().unwrap_or_else(|| if la.ip().is_unspecified() { lan_ip().to_string() } else { la.ip().to_string() });
        println!("REMOTE-WEB listening on {la} (page and /ws), e2e={}", o.e2e);
        let sh = sh.clone();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let sh = sh.clone();
                std::thread::spawn(move || handle_conn(sh, s));
            }
        });
        format!("http://{host}:{}", la.port())
    };
    if let Some(relay) = &o.relay {
        relay_legs(sh.clone(), relay.clone(), room.clone());
        println!("REMOTE-WEB dialling {relay} (room {room}); the relay sees ciphertext only");
    }
    let announce = {
        let sh = sh.clone();
        move || {
            let token = sh.auth.new_pairing(ttl, mode);
            let path = sh.opts.relay.as_ref().map(|_| format!("/r/{room}/c"));
            let url = format!("{base}/#{}", fragment(&token, sh.key.as_ref(), path.as_deref()));
            println!("REMOTE-WEB pairing ({} mode, one use, {}s): {url}\n{}", mode.name(), ttl.as_secs(), qr_text(&url));
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::write(&url_file, format!("{url}\n"));
            let _ = std::fs::set_permissions(&url_file, std::fs::Permissions::from_mode(0o600));
        }
    };
    announce();
    let sh2 = sh.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(200));
        if REVOKE.swap(false, Ordering::SeqCst) {
            sh2.auth.revoke_all();
            println!("REMOTE-WEB all paired phones revoked");
        }
        if REPAIR.swap(false, Ordering::SeqCst) {
            announce();
        }
    });
    Ok(())
}

fn tcp_to(url: &str) -> std::io::Result<TcpStream> {
    let hostport = url.trim_start_matches("ws://").trim_start_matches("http://").split('/').next().unwrap_or("");
    TcpStream::connect(hostport)
}

/// Keep one idle leg dialled out to the relay. When a browser arrives the relay says "paired"; this leg then serves it like a local connection,
/// and the next leg is dialled. The relay forwards opaque frames only. (Spike: ws:// to a local fake relay; a real relay is wss://.)
fn relay_legs(sh: Arc<Shared>, relay: String, room: String) {
    std::thread::spawn(move || loop {
        let url = format!("{}/r/{room}/h", relay.trim_end_matches('/'));
        let Ok(tcp) = tcp_to(&relay) else {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        let Ok((mut ws, _)) = tungstenite::client(url.as_str(), tcp) else {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        let _ = ws.get_ref().set_read_timeout(Some(Duration::from_secs(24 * 3600)));
        match ws.read() {
            Ok(Message::Text(t)) if t.as_str() == "paired" => {}
            _ => {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        }
        let sh = sh.clone();
        std::thread::spawn(move || serve_ws(&sh, ws));
    });
}

// ---- the spike's fake relay (hidden subcommand fake-relay): pairs a host leg with a browser and forwards text frames, nothing else ------------

type Pair = (crossbeam_channel::Sender<String>, Receiver<String>);

pub fn fake_relay(listen: &str) -> std::io::Result<()> {
    let listener = TcpListener::bind(listen)?;
    println!("FAKE-RELAY listening on {}", listener.local_addr()?);
    let rooms: Arc<Mutex<HashMap<String, Vec<crossbeam_channel::Sender<Pair>>>>> = Arc::default();
    for s in listener.incoming().flatten() {
        let rooms = rooms.clone();
        std::thread::spawn(move || {
            let Some((head, len)) = peek_head(&s) else { return };
            let parts: Vec<&str> = head.path.split('/').collect();
            if head.upgrade && parts.len() == 4 && parts[1] == "r" {
                let (room, role) = (parts[2].to_string(), parts[3].to_string());
                let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                let Ok(mut ws) = tungstenite::accept(s) else { return };
                let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(30)));
                if role == "h" {
                    let (ready_tx, ready_rx) = crossbeam_channel::bounded::<Pair>(1);
                    rooms.lock().unwrap().entry(room).or_default().push(ready_tx);
                    loop {
                        match ready_rx.recv_timeout(Duration::from_millis(30)) {
                            Ok((tx, rx)) => {
                                let _ = ws.write(Message::text("paired"));
                                let _ = ws.flush();
                                return pump(ws, tx, rx);
                            }
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(_) => return,
                        }
                        match ws.read() {
                            Err(e) if is_timeout(&e) => {}
                            Ok(Message::Text(_)) | Ok(Message::Binary(_)) | Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => {}
                            _ => return, // the idle leg closed: its slot is dropped with it
                        }
                    }
                } else {
                    let (c2h_tx, c2h_rx) = crossbeam_channel::unbounded::<String>();
                    let (h2c_tx, h2c_rx) = crossbeam_channel::unbounded::<String>();
                    let slots = rooms.lock().unwrap().get_mut(&room).map(std::mem::take).unwrap_or_default();
                    let mut left = slots.into_iter();
                    let mut paired = false;
                    while let Some(slot) = left.next() {
                        if slot.send((h2c_tx.clone(), c2h_rx.clone())).is_ok() {
                            paired = true;
                            break;
                        }
                    }
                    // legs not used stay for the next browser
                    let rest: Vec<_> = left.collect();
                    if !rest.is_empty() {
                        rooms.lock().unwrap().entry(room).or_default().extend(rest);
                    }
                    if !paired {
                        let _ = ws.close(None);
                        let _ = ws.flush();
                        return;
                    }
                    drop(h2c_tx);
                    return pump(ws, c2h_tx, h2c_rx);
                }
            }
            match asset(&head.path) {
                Some((ct, body)) if host_ok(&head.host) => respond(s, "200 OK", ct, body.as_bytes(), len),
                _ => respond(s, "404 Not Found", "text/plain", b"not found", len),
            }
        });
    }
    Ok(())
}

/// Forward text frames between a socket and a channel pair until either side ends.
fn pump(mut ws: Ws, tx: crossbeam_channel::Sender<String>, rx: Receiver<String>) {
    // FAKE_RELAY_LOG: every frame the relay forwards, as it sees it (the proof that it sees ciphertext only)
    let log = std::env::var("FAKE_RELAY_LOG").ok();
    let note = |dir: &str, s: &str| {
        if let Some(p) = &log {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = f.write_all(format!("{dir} {s}\n").as_bytes()); // one write: two pump threads append to the same file
            }
        }
    };
    loop {
        match ws.read() {
            Ok(Message::Text(t)) => {
                note("in", t.as_str());
                if tx.send(t.as_str().to_string()).is_err() {
                    break;
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(e) if is_timeout(&e) => {}
            Err(_) => break,
        }
        loop {
            match rx.try_recv() {
                Ok(s) => {
                    note("out", &s);
                    if ws.write(Message::text(s)).is_err() {
                        return;
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(_) => {
                    let _ = ws.flush();
                    let _ = ws.close(None);
                    let _ = ws.flush();
                    return;
                }
            }
        }
        if ws.flush().is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_token_works_once() {
        let a = Auth::new(Duration::from_secs(60));
        let t = a.new_pairing(Duration::from_secs(60), Mode::Control);
        assert!(a.redeem(&t).is_ok());
        assert!(a.redeem(&t).is_err(), "the second use of the same token is refused");
    }

    #[test]
    fn a_wrong_or_expired_token_is_refused_and_does_not_burn_the_good_one() {
        let a = Auth::new(Duration::from_secs(60));
        let t = a.new_pairing(Duration::from_secs(60), Mode::Control);
        assert!(a.redeem("00").is_err());
        assert!(a.redeem(&t).is_ok(), "one wrong guess does not spend the token");
        let e = a.new_pairing(Duration::from_millis(0), Mode::Control);
        std::thread::sleep(Duration::from_millis(5));
        assert!(a.redeem(&e).is_err(), "past its TTL");
    }

    #[test]
    fn five_wrong_tokens_lock_pairing_for_a_while() {
        let a = Auth::new(Duration::from_secs(60));
        let t = a.new_pairing(Duration::from_secs(60), Mode::Control);
        for _ in 0..MAX_FAILS {
            assert_eq!(a.redeem("bad"), Err("refused"));
        }
        assert!(a.redeem(&t).unwrap_err().starts_with("locked"), "even the right token waits out the lockout");
    }

    #[test]
    fn a_revoked_session_does_not_resume() {
        let a = Auth::new(Duration::from_secs(60));
        let t = a.new_pairing(Duration::from_secs(60), Mode::View);
        let (s, m) = a.redeem(&t).unwrap();
        assert_eq!(m, Mode::View);
        assert_eq!(a.resume(&s), Ok(Mode::View));
        a.revoke_all();
        assert!(!a.alive(&s));
        assert!(a.resume(&s).is_err());
    }

    #[test]
    fn the_e2e_layer_round_trips_and_refuses_replay_tamper_and_a_wrong_key() {
        let key = [7u8; 32];
        let (mut server, mut browser) = (Cipher::new(&key, 1), Cipher::new(&key, 2));
        let m1 = browser.seal("{\"t\":\"hello\"}");
        let m2 = browser.seal("{\"t\":\"input\"}");
        assert!(!m1.contains("hello"), "ciphertext, not the text");
        assert_eq!(server.open(&m1).unwrap(), "{\"t\":\"hello\"}");
        assert_eq!(server.open(&m2).unwrap(), "{\"t\":\"input\"}");
        assert!(server.open(&m1).is_err(), "a replayed message");
        let m3 = browser.seal("x");
        let mut bytes = B64.decode(&m3).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        assert!(server.open(&B64.encode(bytes)).is_err(), "a flipped bit");
        let mut other = Cipher::new(&[8u8; 32], 2);
        assert!(server.open(&other.seal("x")).is_err(), "another key");
        let mut reflected = Cipher::new(&key, 1);
        assert!(server.open(&reflected.seal("hi")).is_err(), "a server message reflected back at the server (wrong direction)");
    }

    #[test]
    fn only_ip_literals_localhost_and_dot_local_are_hosts() {
        for ok in ["127.0.0.1:7788", "192.168.1.5", "[::1]:80", "localhost:1", "mac.local:8080"] {
            assert!(host_ok(ok), "{ok}");
        }
        for bad in ["evil.example.com", "evil.example.com:80", "rebind.attacker.net"] {
            assert!(!host_ok(bad), "{bad}");
        }
    }
}
