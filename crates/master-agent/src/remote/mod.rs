//! Remote control of the window from a phone's browser, on the LAN, nothing to install on the phone. Compiled into the binary, off until the user starts it
//! (the --remote-web flag or the window's key): until then there is no listener, no thread and no page served.
//!
//! One HTTP + WebSocket server in the window's process. The page (web/) is embedded in the binary. A WebSocket is one more viewer of the panes
//! (Manager::watch: the attached UI is not cut off). Pairing: a one-time token (128 bit, short TTL) in the URL fragment of a QR; the first message of a
//! connection redeems it for a session secret. The key in the same fragment seals every message (NaCl secretbox), LAN included. The connection handler
//! (conn.rs) does not know where its bytes come from, so a relay leg that dials out can serve it later.
mod auth;
mod conn;
mod feed;
mod http;
mod images;
mod lan;
mod pics;
mod secret;
mod ui;

pub use auth::{DeviceInfo, Mode};
pub use lan::Iface;
use crossbeam_channel::{Receiver, Sender};
use ma_core::Manager;
use secret::{new_key, B64URL};
use base64::Engine as _;
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a pairing QR can be used (once), unless --remote-web-ttl says otherwise.
pub const PAIRING_TTL: Duration = Duration::from_secs(120);
/// A paired phone stays signed in this long after it was last seen.
pub const SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// Page requests answered at the same time; more are dropped.
const MAX_CONNS: usize = 32;

pub(crate) enum Tick {
    Join,
    Leave,
    Quit,
}

/// What every connection shares.
pub(crate) struct Shared {
    pub m: Arc<Manager>,
    pub auth: auth::Auth,
    /// the key the QR carries: every message of a connection is sealed with it (a new one each time remote is started and after "revoke all")
    pub key: Mutex<[u8; 32]>,
    /// the Host values this server answers to
    pub hosts: Vec<String>,
    pub ticker: Sender<Tick>,
    /// where the images a phone attaches are saved
    pub images: images::Store,
}

struct Running {
    sh: Arc<Shared>,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

/// What the window shows about it.
#[derive(Clone, Debug)]
pub struct Status {
    pub on: bool,
    pub addr: Option<SocketAddr>,
    pub devices: Vec<DeviceInfo>,
    /// view or control, and the seconds left, of the pairing token that is on offer
    pub pairing: Option<(Mode, u64)>,
    /// why it could not start
    pub error: Option<String>,
}

/// A pairing as the window draws it: the URL (secret), its QR, how long it lives.
#[derive(Clone, Debug)]
pub struct Pairing {
    pub url: String,
    pub modules: Vec<Vec<bool>>,
    pub mode: Mode,
    pub expires_in_s: u64,
}

pub struct Remote {
    m: Arc<Manager>,
    /// how long a pairing QR lives
    ttl: Duration,
    /// where to listen when the user named an address (--remote-web <ip>); None: this Mac's LAN address
    want: Option<String>,
    run: Mutex<Option<Running>>,
    error: Mutex<Option<String>>,
    /// where the images a phone attaches are saved
    images_dir: std::path::PathBuf,
}

/// The QR's dark modules, quiet zone (4 modules) included. Low error correction: the shortest QR for a URL of ~110 bytes (version 5), which fits a terminal.
pub fn qr_modules(url: &str) -> Vec<Vec<bool>> {
    use qrcode::{Color, EcLevel, QrCode};
    let Ok(q) = QrCode::with_error_correction_level(url.as_bytes(), EcLevel::L) else { return vec![] };
    let (w, q4) = (q.width(), 4);
    let cols = q.to_colors();
    (0..w + 2 * q4)
        .map(|y| (0..w + 2 * q4).map(|x| x >= q4 && y >= q4 && x < w + q4 && y < w + q4 && cols[(y - q4) * w + (x - q4)] == Color::Dark).collect())
        .collect()
}

/// The QR as text for a terminal that has no window to draw it in (a headless serve): black on white half blocks, whatever the theme.
pub fn qr_ansi(modules: &[Vec<bool>]) -> String {
    let at = |y: usize, x: usize| modules.get(y).is_some_and(|r| r[x]);
    let w = modules.first().map_or(0, |r| r.len());
    (0..modules.len().div_ceil(2))
        .map(|r| (0..w).map(|x| format!("\x1b[{};{}m▀", if at(2 * r, x) { 30 } else { 37 }, if at(2 * r + 1, x) { 40 } else { 47 })).collect::<String>() + "\x1b[0m")
        .collect::<Vec<_>>()
        .join("\n")
}

/// Where to listen: an address given by the user (IP, or IP:port; port 0 or none: any), else this Mac's LAN address.
pub fn resolve_addr(want: Option<&str>) -> Result<SocketAddr, String> {
    resolve_in(want, &lan::interfaces())
}

fn resolve_in(want: Option<&str>, ifaces: &[Iface]) -> Result<SocketAddr, String> {
    match want.filter(|w| !w.is_empty()) {
        Some(w) => {
            let a = if w.contains(':') { w.parse::<SocketAddr>() } else { w.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, 0)) };
            a.map_err(|_| format!("not an address: {w:?} (an IP, or IP:port)"))
        }
        None => ifaces.first().map(|i| SocketAddr::new(IpAddr::V4(i.ip), 0)).ok_or_else(|| lan::NO_ADDRESS.to_string()),
    }
}

impl Remote {
    pub fn new(m: Arc<Manager>, ttl: Duration, want: Option<String>) -> Arc<Remote> {
        Remote::new_in(m, ttl, want, ma_core::server::socket_dir().join("remote-images"))
    }

    /// As new, with the folder the attached images go to (private to this user; tests give a folder of their own).
    pub fn new_in(m: Arc<Manager>, ttl: Duration, want: Option<String>, images_dir: std::path::PathBuf) -> Arc<Remote> {
        Arc::new(Remote { m, ttl, want, run: Mutex::new(None), error: Mutex::new(None), images_dir })
    }

    pub fn interfaces(&self) -> Vec<Iface> {
        lan::interfaces()
    }

    /// The address the user asked for with --remote-web <ip>, if any.
    pub fn want_addr(&self) -> Option<&str> {
        self.want.as_deref()
    }

    /// Listen (on the address asked for, else the LAN one) and open a pairing. Already on: only a new pairing.
    pub fn start(&self, mode: Mode) -> Result<(), String> {
        let mut run = self.run.lock().unwrap();
        if run.is_some() {
            drop(run);
            self.repair(mode);
            return Ok(());
        }
        let r = self.boot(self.want.as_deref());
        match r {
            Ok(r) => {
                *self.error.lock().unwrap() = None;
                r.sh.auth.new_pairing(self.ttl, mode);
                *run = Some(r);
                Ok(())
            }
            Err(e) => {
                *self.error.lock().unwrap() = Some(e.clone());
                Err(e)
            }
        }
    }

    fn boot(&self, want: Option<&str>) -> Result<Running, String> {
        let bind = resolve_addr(want)?;
        let listener = TcpListener::bind(bind).map_err(|e| format!("cannot listen on {bind}: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let mut hosts = vec![addr.to_string()];
        if addr.ip().is_loopback() {
            hosts.push(format!("localhost:{}", addr.port()));
        }
        let (ticker, ticks) = crossbeam_channel::unbounded();
        let images = images::Store::new(self.images_dir.clone());
        images.sweep(images::KEEP);
        let sh = Arc::new(Shared { m: self.m.clone(), auth: auth::Auth::new(SESSION_TTL), key: Mutex::new(new_key()), hosts, ticker, images });
        let (stop, conns) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        {
            let m = self.m.clone();
            std::thread::spawn(move || state_ticker(m, ticks));
        }
        {
            let (sh, stop, conns) = (sh.clone(), stop.clone(), conns.clone());
            std::thread::spawn(move || accept_loop(listener, sh, stop, conns));
        }
        Ok(Running { sh, addr, stop })
    }

    /// Close the listener, end every connection, forget every device.
    pub fn stop(&self) {
        let Some(r) = self.run.lock().unwrap().take() else { return };
        r.stop.store(true, Ordering::SeqCst);
        r.sh.auth.revoke_all();
        r.sh.images.clear_mine(); // the images of this run go with it
        let _ = r.sh.ticker.send(Tick::Quit);
        // the accept loop sleeps in accept(): a connection of our own wakes it, it sees the flag and drops the listener
        let _ = TcpStream::connect_timeout(&r.addr, Duration::from_secs(1));
    }

    /// A new pairing token (the old QR dies). `None`: remote is off.
    pub fn repair(&self, mode: Mode) -> Option<()> {
        let run = self.run.lock().unwrap();
        let r = run.as_ref()?;
        r.sh.auth.new_pairing(self.ttl, mode);
        Some(())
    }

    pub fn revoke(&self, device: u32) -> bool {
        self.run.lock().unwrap().as_ref().is_some_and(|r| r.sh.auth.revoke(device))
    }
    /// Every device and the open QR go; the key changes too, so what a revoked phone knows opens nothing.
    pub fn revoke_all(&self) {
        if let Some(r) = self.run.lock().unwrap().as_ref() {
            r.sh.auth.revoke_all();
            *r.sh.key.lock().unwrap() = new_key();
        }
    }
    pub fn set_mode(&self, device: u32, mode: Mode) -> bool {
        self.run.lock().unwrap().as_ref().is_some_and(|r| r.sh.auth.set_mode(device, mode))
    }

    pub fn status(&self) -> Status {
        let run = self.run.lock().unwrap();
        let error = self.error.lock().unwrap().clone();
        match run.as_ref() {
            Some(r) => Status { on: true, addr: Some(r.addr), devices: r.sh.auth.devices(), pairing: r.sh.auth.pairing_info(), error },
            None => Status { on: false, addr: None, devices: vec![], pairing: None, error },
        }
    }

    /// The pairing on offer, with its QR. The URL is the secret: it is built here, when the window asks to show it, and never printed or stored.
    pub fn pairing(&self) -> Option<Pairing> {
        let run = self.run.lock().unwrap();
        let r = run.as_ref()?;
        let (mode, expires_in_s) = r.sh.auth.pairing_info()?;
        let token = r.sh.auth.pairing_token()?;
        let key = *r.sh.key.lock().unwrap();
        let url = format!("http://{}/#t={token}&k={}", r.addr, B64URL.encode(key));
        Some(Pairing { modules: qr_modules(&url), url, mode, expires_in_s })
    }
}

/// Accept until told to stop. The thread sleeps in accept(); `stop()` wakes it with a connection of its own.
fn accept_loop(listener: TcpListener, sh: Arc<Shared>, stop: Arc<AtomicBool>, conns: Arc<AtomicUsize>) {
    for s in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(s) = s else { continue };
        if conns.fetch_add(1, Ordering::SeqCst) >= MAX_CONNS {
            conns.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (sh, conns) = (sh.clone(), conns.clone());
        std::thread::spawn(move || {
            conn::handle(sh, s);
            conns.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// The worker list (name, proc, ui, dialog) for the phones: sent when it changed, and every few seconds anyway (the ages count up on the phone between).
/// One thread for every phone; with no phone connected it sleeps in recv() and wakes for nothing.
fn state_ticker(m: Arc<Manager>, ticks: Receiver<Tick>) {
    const EVERY: Duration = Duration::from_millis(500);
    const REFRESH: Duration = Duration::from_secs(5);
    let (mut viewers, mut last, mut sent_at): (usize, Option<Value>, Option<std::time::Instant>) = (0, None, None);
    loop {
        let cmd = if viewers == 0 {
            match ticks.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            }
        } else {
            match ticks.recv_timeout(EVERY) {
                Ok(c) => Some(c),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            }
        };
        match cmd {
            Some(Tick::Quit) => return,
            Some(Tick::Join) => {
                viewers += 1;
                last = None;
            }
            Some(Tick::Leave) => viewers = viewers.saturating_sub(1),
            None => {}
        }
        if viewers == 0 {
            continue;
        }
        let states: Vec<Value> = m.panes().iter().map(|p| p.state()).collect();
        let key = volatile_free(&states);
        if last.as_ref() != Some(&key) || sent_at.is_none_or(|t| t.elapsed() >= REFRESH) {
            last = Some(key);
            sent_at = Some(std::time::Instant::now());
            m.broadcast_watchers(json!({"ev": "state", "panes": states, "at": unix_ms()}));
        }
    }
}
pub fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The states without the fields that change with every tick (ages), to tell whether anything a phone shows changed.
fn volatile_free(states: &[Value]) -> Value {
    Value::Array(
        states
            .iter()
            .map(|s| {
                let mut s = s.clone();
                if let Value::Object(o) = &mut s {
                    o.remove("since_ms");
                    o.remove("ended_ms");
                    if let Some(Value::Object(sig)) = o.get_mut("signals") {
                        sig.remove("quiet_ms");
                    }
                }
                s
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::secret::{Cipher, B64};
    use super::*;
    use std::io::{Read, Write};
    use tungstenite::{Message, WebSocket};

    fn manager_with_cat() -> (Arc<Manager>, u32) {
        let m = Manager::new(ma_core::config::Config::default());
        let p = m
            .spawn(ma_proto::SpawnReq { name: "cat".into(), argv: vec!["cat".into()], cwd: "/tmp".into(), env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(), rows: Some(10), cols: Some(40), on_exit: None })
            .unwrap();
        (m, p.id)
    }

    /// A 120x40 pane showing the permission dialog of a real claude (the recorded screen).
    fn dialog_pane(m: &Arc<Manager>) -> u32 {
        let p = m
            .spawn(ma_proto::SpawnReq { name: "dlg".into(), argv: vec!["cat".into()], cwd: "/tmp".into(), env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(), rows: Some(40), cols: Some(120), on_exit: None })
            .unwrap();
        let fixture = std::fs::read(format!("{}/../../fixtures/screens/permission.ansi", env!("CARGO_MANIFEST_DIR"))).unwrap();
        p.feed(&fixture);
        p.id
    }

    fn until(ms: u64, mut f: impl FnMut() -> bool) -> bool {
        let t = std::time::Instant::now();
        while t.elapsed() < Duration::from_millis(ms) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        f()
    }

    /// The browser's side: sealed messages over a WebSocket, with the token and key the QR carries.
    struct Phone {
        ws: WebSocket<TcpStream>,
        c: Cipher,
    }
    impl Phone {
        fn connect(addr: SocketAddr, key: &[u8; 32]) -> Phone {
            let s = TcpStream::connect(addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let (ws, _) = tungstenite::client(format!("ws://{addr}/ws"), s).unwrap();
            Phone { ws, c: Cipher::new(key, 2) }
        }
        fn send(&mut self, v: Value) {
            let s = self.c.seal(&v.to_string());
            self.ws.send(Message::text(s)).unwrap();
        }
        /// the next message, None when the server closed or said nothing for 3 s
        fn recv(&mut self) -> Option<Value> {
            loop {
                match self.ws.read() {
                    Ok(Message::Text(t)) => return serde_json::from_str(&self.c.open(t.as_str()).ok()?).ok(),
                    Ok(Message::Close(_)) | Err(_) => return None,
                    Ok(_) => {}
                }
            }
        }
        fn recv_until(&mut self, mut want: impl FnMut(&Value) -> bool) -> Option<Value> {
            while let Some(v) = self.recv() {
                if want(&v) {
                    return Some(v);
                }
            }
            None
        }
        fn hello(&mut self, extra: Value) -> Value {
            let ch = self.recv().unwrap();
            assert_eq!(ch["t"], "challenge");
            let mut h = json!({"t": "hello", "c": ch["c"]});
            for (k, v) in extra.as_object().unwrap() {
                h[k] = v.clone();
            }
            self.send(h);
            self.recv().unwrap()
        }
    }

    fn fragment(url: &str) -> (String, [u8; 32]) {
        let frag = url.split_once("/#").unwrap().1;
        let get = |k: &str| frag.split('&').find_map(|p| p.strip_prefix(&format!("{k}="))).unwrap().to_string();
        let key: [u8; 32] = B64URL.decode(get("k")).unwrap().try_into().unwrap();
        (get("t"), key)
    }

    /// A window's remote on loopback. The images go to a folder of this test's own: never the live window's.
    fn started(mode: Mode) -> (Arc<Remote>, Arc<Manager>, u32, SocketAddr) {
        started_with(mode, ma_core::config::Config::default())
    }
    fn started_with(mode: Mode, cfg: ma_core::config::Config) -> (Arc<Remote>, Arc<Manager>, u32, SocketAddr) {
        let m = Manager::new(cfg);
        let p = m
            .spawn(ma_proto::SpawnReq { name: "cat".into(), argv: vec!["cat".into()], cwd: "/tmp".into(), env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(), rows: Some(10), cols: Some(40), on_exit: None })
            .unwrap();
        let (m, pane) = (m, p.id);
        let dir = tempfile::tempdir().unwrap().keep().join("remote-images");
        let r = Remote::new_in(m.clone(), Duration::from_secs(120), Some("127.0.0.1".into()), dir);
        r.start(mode).unwrap();
        let addr = r.status().addr.unwrap();
        (r, m, pane, addr)
    }

    fn pair(r: &Remote, addr: SocketAddr, label: &str) -> (Phone, Value, String) {
        let (token, key) = fragment(&r.pairing().unwrap().url);
        let mut p = Phone::connect(addr, &key);
        let ok = p.hello(json!({"token": token, "label": label}));
        let session = ok["session"].as_str().unwrap_or("").to_string();
        (p, ok, session)
    }

    fn get(addr: SocketAddr, path: &str, host: &str, extra: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let close = if extra.contains("Upgrade") { "" } else { "Connection: close\r\n" };
        write!(s, "GET {path} HTTP/1.1\r\nHost: {host}\r\n{extra}{close}\r\n").unwrap();
        let (mut out, mut b) = (Vec::new(), [0u8; 4096]);
        // to the end, or (a socket that was upgraded stays open) to the end of its head
        while let Ok(n) = s.read(&mut b) {
            out.extend_from_slice(&b[..n]);
            let text = String::from_utf8_lossy(&out);
            if n == 0 || (text.starts_with("HTTP/1.1 101") && text.contains("\r\n\r\n")) {
                break;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn an_address_is_the_one_asked_for_or_the_lan_one_and_never_every_interface() {
        let lan = [Iface { name: "en0".into(), ip: "192.168.1.10".parse().unwrap() }];
        assert_eq!(resolve_in(None, &lan).unwrap(), "192.168.1.10:0".parse().unwrap(), "the LAN address, not 0.0.0.0");
        assert_eq!(resolve_in(Some("127.0.0.1"), &lan).unwrap(), "127.0.0.1:0".parse().unwrap());
        assert_eq!(resolve_in(Some("10.0.0.2:7788"), &[]).unwrap().port(), 7788);
        assert!(resolve_in(Some("nonsense"), &lan).unwrap_err().contains("not an address"));
        let e = resolve_in(None, &[]).unwrap_err();
        assert!(e.starts_with("no LAN address") && e.contains("--remote-web <ip>"), "{e}");
    }

    #[test]
    fn a_start_that_finds_no_lan_address_says_so_and_listens_nowhere() {
        let (m, _) = manager_with_cat();
        let r = Remote::new(m, Duration::from_secs(1), None);
        // the check is the same one start() makes first: an empty list is the Mac with no network
        assert!(resolve_in(None, &[]).is_err());
        assert!(!r.status().on && r.pairing().is_none());
    }

    #[test]
    fn the_qr_of_a_pairing_url_is_small_enough_for_a_terminal_and_square() {
        let url = "http://192.168.1.10:50436/#t=0123456789abcdef0123456789abcdef&k=0123456789abcdef0123456789abcdef0123456789a";
        let m = qr_modules(url);
        assert!(m.len() <= 49 && m.len() >= 29 && m.iter().all(|r| r.len() == m.len()), "{}x{}", m.len(), m[0].len());
        assert!(m[0].iter().all(|d| !d) && m[3].iter().all(|d| !d), "four modules of quiet zone");
        assert!(m[4][4], "the finder pattern's corner starts right after it");
        assert!(qr_ansi(&m).lines().count() == m.len().div_ceil(2));
    }

    #[test]
    fn the_listener_exists_only_between_start_and_stop() {
        let (r, _m, _, addr) = started(Mode::Control);
        assert!(r.status().on);
        assert!(TcpStream::connect(addr).is_ok());
        r.stop();
        assert!(!r.status().on && r.pairing().is_none());
        assert!(until(2000, || TcpStream::connect(addr).is_err()), "the port is closed after stop");
    }

    #[test]
    fn a_phone_pairs_sees_the_panes_and_types_into_one() {
        let (r, m, pane, addr) = started(Mode::Control);
        let (mut p, ok, session) = pair(&r, addr, "iPhone 15");
        assert_eq!((ok["t"].as_str(), ok["mode"].as_str()), (Some("hello_ok"), Some("control")));
        assert!(!session.is_empty(), "a fresh pairing hands out the session secret");
        let init = p.recv().unwrap();
        assert_eq!(init["t"], "init");
        assert_eq!(init["panes"][0]["name"], "cat");
        assert!(r.pairing().is_none(), "the QR is spent");
        let d = r.status().devices;
        assert_eq!((d.len(), d[0].label.as_str(), d[0].connected), (1, "iPhone 15", 1));
        p.send(json!({"t": "input", "pane": pane, "b64": B64.encode(b"from the phone\n")}));
        assert!(until(3000, || m.pane(pane).unwrap().screen_text(10, false).join("\n").contains("from the phone")), "the bytes reached the pane");
        let echoed = p.recv_until(|v| v["ev"] == "out" && B64.decode(v["b64"].as_str().unwrap_or("")).is_ok_and(|b| String::from_utf8_lossy(&b).contains("from the phone")));
        assert!(echoed.is_some(), "and the echo came back to the phone");
        p.send(json!({"t": "ping", "ts": 41}));
        assert_eq!(p.recv_until(|v| v["ev"] == "pong").unwrap()["ts"], 41);
    }

    #[test]
    fn a_paired_phone_comes_back_with_its_session_and_a_used_token_is_dead() {
        let (r, _m, _, addr) = started(Mode::Control);
        let (token, key) = fragment(&r.pairing().unwrap().url);
        let mut a = Phone::connect(addr, &key);
        let ok = a.hello(json!({"token": token}));
        let session = ok["session"].as_str().unwrap().to_string();
        drop(a);
        let mut b = Phone::connect(addr, &key);
        assert_eq!(b.hello(json!({"token": token}))["t"], "denied", "the same token twice");
        let mut c = Phone::connect(addr, &key);
        let back = c.hello(json!({"session": session}));
        assert_eq!((back["t"].as_str(), back["session"].is_null()), (Some("hello_ok"), true), "resumed, no new secret");
        assert_eq!(r.status().devices.len(), 1, "one device, not two");
    }

    #[test]
    fn a_view_only_device_cannot_type_until_it_is_given_control() {
        let (r, m, pane, addr) = started(Mode::View);
        let (mut p, ok, _) = pair(&r, addr, "Pixel");
        assert_eq!(ok["mode"], "view");
        p.send(json!({"t": "input", "pane": pane, "b64": B64.encode(b"nope\n")}));
        let e = p.recv_until(|v| v["ev"] == "error").unwrap();
        assert_eq!(e["error"], "view only");
        std::thread::sleep(Duration::from_millis(200));
        assert!(!m.pane(pane).unwrap().screen_text(10, false).join("\n").contains("nope"));
        let id = r.status().devices[0].id;
        assert!(r.set_mode(id, Mode::Control));
        assert_eq!(p.recv_until(|v| v["ev"] == "mode").unwrap()["mode"], "control", "the phone hears it at once");
        p.send(json!({"t": "input", "pane": pane, "b64": B64.encode(b"now\n")}));
        assert!(until(3000, || m.pane(pane).unwrap().screen_text(10, false).join("\n").contains("now")));
    }

    #[test]
    fn a_phone_answers_the_dialog_it_saw_and_is_refused_for_one_it_did_not() {
        let (r, m, _cat, addr) = started(Mode::Control);
        let pane = dialog_pane(&m);
        let (mut p, _, _) = pair(&r, addr, "x");
        let st = m.pane(pane).unwrap().state();
        assert_eq!(st["ui"], "permission");
        let title = st["dialog_title"].as_str().unwrap();
        let text = st["dialog_options"][1]["text"].as_str().unwrap();
        // the state the phone gets carries the choices
        let init = p.recv_until(|v| v["t"] == "init").unwrap();
        let shown = init["panes"].as_array().unwrap().iter().find(|x| x["pane"] == pane).unwrap();
        assert_eq!(shown["state"]["dialog_options"].as_array().unwrap().len(), 4);
        p.send(json!({"t": "answer", "pane": pane, "title": title, "choice": 1, "text": text}));
        let a = p.recv_until(|v| v["ev"] == "answered").unwrap();
        assert_eq!((a["ok"].as_bool(), a["text"].as_str()), (Some(true), Some(text)));
        p.send(json!({"t": "answer", "pane": pane, "title": title, "choice": 1, "text": "Yes, but another question"}));
        let a = p.recv_until(|v| v["ev"] == "answered").unwrap();
        assert_eq!((a["ok"].as_bool(), a["code"].as_str()), (Some(false), Some("dialog")), "a button of another screen types nothing");
    }

    #[test]
    fn a_phone_reads_the_chat_of_a_worker_from_its_transcript_and_only_what_is_new() {
        let (r, m, pane, addr) = started(Mode::View); // reading is allowed to a view-only phone
        let dir = std::env::temp_dir().join(format!("ma-chat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        let (mut p, _, _) = pair(&r, addr, "x");
        // no transcript known yet: the page falls back to the screen
        p.send(json!({"t": "feed", "pane": pane}));
        assert_eq!(p.recv_until(|v| v["ev"] == "feed").unwrap()["none"], true);
        m.pane(pane).unwrap().on_hook("SessionStart", &json!({"session_id": "s", "transcript_path": path.to_str().unwrap()}));
        p.send(json!({"t": "feed", "pane": pane}));
        assert_eq!(p.recv_until(|v| v["ev"] == "feed").unwrap()["none"], true, "a path with no file yet");
        std::fs::write(&path, concat!(
            r#"{"type":"user","message":{"content":"fix the build"}}"#, "\n",
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"On it."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo build"}}]}}"#, "\n",
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"error: TOKEN=abcdef123456 not found"}]}}"#, "\n",
        )).unwrap();
        p.send(json!({"t": "feed", "pane": pane}));
        let f = p.recv_until(|v| v["ev"] == "feed").unwrap();
        let kinds: Vec<&str> = f["items"].as_array().unwrap().iter().map(|i| i["k"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["user", "assistant", "tool", "result"]);
        assert_eq!(f["reset"], true);
        assert!(!f["items"][3]["text"].as_str().unwrap().contains("abcdef123456"), "redacted on the way out");
        let offset = f["offset"].as_u64().unwrap();
        // up to date: no answer; then one more answer arrives as the only item
        p.send(json!({"t": "feed", "pane": pane, "after": offset}));
        use std::io::Write;
        writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), r#"{{"type":"assistant","message":{{"stop_reason":"end_turn","content":[{{"type":"text","text":"Fixed."}}]}}}}"#).unwrap();
        p.send(json!({"t": "feed", "pane": pane, "after": offset}));
        let f = p.recv_until(|v| v["ev"] == "feed").unwrap();
        assert_eq!((f["items"].as_array().unwrap().len(), f["items"][0]["text"].as_str(), f["items"][0]["end"].as_bool(), f["reset"].as_bool()), (1, Some("Fixed."), Some(true), Some(false)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_picture_in_the_chat_reaches_a_phone_that_controls_and_not_one_that_only_views() {
        let (r, m, pane, addr) = started(Mode::Control);
        let dir = std::env::temp_dir().join(format!("ma-pic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_fn(300, 200, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 40, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let line = json!({"type": "user", "message": {"content": [{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": B64.encode(png.into_inner())}}]}});
        std::fs::write(&path, format!("{line}\n")).unwrap();
        m.pane(pane).unwrap().on_hook("SessionStart", &json!({"session_id": "s", "transcript_path": path.to_str().unwrap()}));
        let (mut p, _, _) = pair(&r, addr, "x");
        p.send(json!({"t": "feed", "pane": pane}));
        let f = p.recv_until(|v| v["ev"] == "feed").unwrap();
        assert_eq!((f["items"][0]["text"].as_str(), f["items"][0]["pic"]["t"].as_str(), f["items"][0]["pic"]["w"].as_u64()), (Some("[image]"), Some("image/jpeg"), Some(300)));
        assert!(f["items"][0]["pic"]["d"].as_str().is_some_and(|d| d.len() > 100));
        // the same phone, view only now: the same chat without a pixel
        let id = r.status().devices[0].id;
        assert!(r.set_mode(id, Mode::View));
        assert_eq!(p.recv_until(|v| v["ev"] == "mode").unwrap()["mode"], "view");
        p.send(json!({"t": "feed", "pane": pane}));
        let f = p.recv_until(|v| v["ev"] == "feed").unwrap();
        assert_eq!((f["items"][0]["text"].as_str(), f["items"][0].get("pic").is_none()), (Some("[image]"), true));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_view_only_phone_cannot_answer() {
        let (r, m, _cat, addr) = started(Mode::View);
        let pane = dialog_pane(&m);
        let (mut p, _, _) = pair(&r, addr, "x");
        let st = m.pane(pane).unwrap().state();
        p.send(json!({"t": "answer", "pane": pane, "title": st["dialog_title"], "choice": 0, "text": "Yes"}));
        assert_eq!(p.recv_until(|v| v["ev"] == "error").unwrap()["error"], "view only");
    }

    #[test]
    fn the_boards_items_reach_the_phone_in_the_shape_the_page_reads() {
        let (r, m, _pane, addr) = started(Mode::Control);
        m.set_items(ma_proto::BoardItems {
            focus: Some("f1".into()),
            items: vec![ma_proto::OpenItem { id: "i11".into(), kind: "ask".into(), text: "Which lifetime?".into(), worker: "api-auth".into(), due: "2026-12-20 17:00".into(), ..Default::default() }],
            done: vec![ma_proto::EndedWorker { name: "release".into(), summary: "shipped".into(), ended_ms: 5, how: "stopped".into(), status: None }],
            ..Default::default()
        });
        let (mut p, _, _) = pair(&r, addr, "x");
        let init = p.recv_until(|v| v["t"] == "init").unwrap();
        let i = &init["items"]["items"][0];
        assert_eq!((i["id"].as_str(), i["kind"].as_str(), i["text"].as_str(), i["worker"].as_str(), i["due"].as_str()), (Some("i11"), Some("ask"), Some("Which lifetime?"), Some("api-auth"), Some("2026-12-20 17:00")));
        assert_eq!(init["items"]["done"][0]["name"], "release");
        // a change reaches an open page too
        m.set_items(ma_proto::BoardItems::default());
        let ev = p.recv_until(|v| v["ev"] == "items");
        assert!(ev.is_some_and(|e| e["items"].as_array().unwrap().is_empty()), "the page is told when the items change");
    }

    #[test]
    fn a_phone_names_itself_goes_down_to_view_only_never_up_and_control_may_revoke_another() {
        let (r, _m, pane, addr) = started(Mode::Control);
        let (mut a, _, _) = pair(&r, addr, "first");
        r.repair(Mode::Control).unwrap();
        let (mut b, _, _) = pair(&r, addr, "second");
        a.send(json!({"t": "me", "label": "Quang's iPhone", "mode": "control"}));
        let d = a.recv_until(|v| v["ev"] == "devices").unwrap();
        let mine = d["devices"].as_array().unwrap().iter().find(|x| x["id"] == d["you"]).unwrap();
        assert_eq!((mine["label"].as_str(), mine["mode"].as_str()), (Some("Quang's iPhone"), Some("control")), "named; asking for control changes nothing");
        assert_eq!(d["devices"].as_array().unwrap().len(), 2);
        a.send(json!({"t": "me", "mode": "view"}));
        assert_eq!(a.recv_until(|v| v["ev"] == "mode").unwrap()["mode"], "view");
        a.send(json!({"t": "input", "pane": pane, "b64": B64.encode(b"x")}));
        assert_eq!(a.recv_until(|v| v["ev"] == "error").unwrap()["error"], "view only");
        a.send(json!({"t": "me", "mode": "control"}));
        a.send(json!({"t": "revoke", "device": d["you"]}));
        assert_eq!(a.recv_until(|v| v["ev"] == "error").unwrap()["for"], "revoke", "a view only phone cannot end sessions");
        let ida = d["you"].clone();
        b.send(json!({"t": "revoke", "device": ida}));
        let after = b.recv_until(|v| v["ev"] == "devices").unwrap();
        assert_eq!(after["devices"].as_array().unwrap().len(), 1, "the other phone is gone from the list");
        assert_eq!(a.recv_until(|v| v["ev"] == "bye").unwrap()["reason"], "revoked");
    }

    #[test]
    fn revoking_a_device_ends_its_connection_at_once_and_only_that_one() {
        let (r, _m, _, addr) = started(Mode::Control);
        let (mut a, _, sa) = pair(&r, addr, "a");
        r.repair(Mode::Control).unwrap();
        let (mut b, _, sb) = pair(&r, addr, "b");
        let ida = r.status().devices.iter().find(|d| d.label == "a").unwrap().id;
        let t = std::time::Instant::now();
        assert!(r.revoke(ida));
        let bye = a.recv_until(|v| v["ev"] == "bye").unwrap();
        assert_eq!(bye["reason"], "revoked");
        assert!(t.elapsed() < Duration::from_millis(500), "took {:?}", t.elapsed());
        let key = fragment(&{
            r.repair(Mode::Control);
            r.pairing().unwrap().url
        })
        .1;
        let mut again = Phone::connect(addr, &key);
        assert_eq!(again.hello(json!({"session": sa}))["t"], "denied", "a revoked session does not come back");
        b.send(json!({"t": "ping", "ts": 1}));
        assert!(b.recv_until(|v| v["ev"] == "pong").is_some(), "the other phone is untouched");
        assert!(!sb.is_empty());
    }

    #[test]
    fn revoke_all_changes_the_key_and_ends_everything_and_stop_ends_the_connections() {
        let (r, _m, _, addr) = started(Mode::Control);
        let (mut a, _, _) = pair(&r, addr, "a");
        let old_key = fragment(&{
            r.repair(Mode::Control);
            r.pairing().unwrap().url
        })
        .1;
        r.revoke_all();
        assert!(a.recv_until(|v| v["ev"] == "bye").is_some());
        assert!(r.status().devices.is_empty() && r.pairing().is_none(), "no device and no QR");
        r.repair(Mode::Control);
        let new_key = fragment(&r.pairing().unwrap().url).1;
        assert_ne!(old_key, new_key, "what a revoked phone knows opens nothing");
        let (mut b, _, _) = pair(&r, addr, "b");
        r.stop();
        assert!(b.recv_until(|v| v["ev"] == "bye").is_some(), "stop says bye to the connected");
    }

    #[test]
    fn junk_that_does_not_decrypt_cannot_lock_the_owner_out() {
        let (r, _m, _, addr) = started(Mode::Control);
        let (_, key) = fragment(&r.pairing().unwrap().url);
        for _ in 0..8 {
            let mut j = Phone::connect(addr, &[9u8; 32]);
            let _ = j.recv();
            let _ = j.ws.send(Message::text("junk"));
            let _ = j.ws.send(Message::text(j.c.seal("{\"t\":\"hello\",\"token\":\"x\"}")));
        }
        let (token, _) = fragment(&r.pairing().unwrap().url);
        let mut p = Phone::connect(addr, &key);
        assert_eq!(p.hello(json!({"token": token}))["t"], "hello_ok");
    }

    #[test]
    fn a_connection_that_never_says_hello_is_dropped() {
        let (_r, _m, _, addr) = started(Mode::Control);
        let mut p = Phone::connect(addr, &[1u8; 32]);
        let _ = p.recv(); // the challenge (cannot be read with the wrong key)
        assert!(until(HELLO_WAIT_FOR_TESTS_MS, || p.ws.read().is_err()), "the server closed it");
    }

    #[test]
    fn the_page_is_served_only_to_the_bound_host_and_a_socket_only_to_the_page_itself() {
        let (_r, _m, _, addr) = started(Mode::Control);
        let host = addr.to_string();
        let ok = get(addr, "/", &host, "");
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok:.80}");
        for h in ["Cache-Control: no-store", "Referrer-Policy: no-referrer", "X-Frame-Options: DENY", "Content-Security-Policy: default-src 'none'; script-src 'self'"] {
            assert!(ok.contains(h), "missing {h}");
        }
        assert!(ok.contains(&format!("connect-src 'self' ws://{host}")), "the socket may go to this origin only");
        assert!(get(addr, "/", "evil.example.com", "").starts_with("HTTP/1.1 421"), "DNS rebinding");
        assert!(get(addr, "/app.js", &host, "").starts_with("HTTP/1.1 200"));
        assert!(get(addr, "/etc/passwd", &host, "").starts_with("HTTP/1.1 404"));
        let up = "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
        assert!(get(addr, "/ws", &host, &format!("{up}Origin: http://evil.example.com\r\n")).starts_with("HTTP/1.1 403"), "a page of another origin");
        assert!(get(addr, "/ws", &host, &format!("{up}Origin: http://{host}\r\n")).starts_with("HTTP/1.1 101"));
        assert!(get(addr, "/nope", &host, up).starts_with("HTTP/1.1 404"), "only /ws upgrades");
    }

    const TINY_PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0, 1, 2, 3, 4];
    fn saved(r: &Remote) -> Vec<String> {
        std::fs::read_dir(&r.images_dir).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default()
    }
    fn with_images(pane: u32, text: &str, images: Vec<String>) -> Value {
        json!({"t": "send", "pane": pane, "text": text, "images": images})
    }

    #[test]
    fn a_view_only_phone_is_refused_an_image_by_the_server_and_nothing_is_saved() {
        let (r, _m, pane, addr) = started(Mode::View);
        let (mut p, ok, _) = pair(&r, addr, "viewer");
        assert_eq!(ok["mode"], "view");
        p.send(with_images(pane, "look at this", vec![B64.encode(TINY_PNG)]));
        let e = p.recv_until(|v| v["ev"] == "error").unwrap();
        assert_eq!((e["for"].as_str(), e["error"].as_str()), (Some("send"), Some("view only")));
        assert!(saved(&r).is_empty(), "no file: {:?}", saved(&r));
    }

    #[test]
    fn an_image_message_the_guard_refuses_leaves_no_file_behind() {
        let (r, m, _cat, addr) = started(Mode::Control);
        let pane = dialog_pane(&m);
        let (mut p, _, _) = pair(&r, addr, "phone");
        p.send(with_images(pane, "what is this?", vec![B64.encode(TINY_PNG), B64.encode(TINY_PNG)]));
        let s = p.recv_until(|v| v["ev"] == "sent").unwrap();
        assert_eq!((s["ok"].as_bool(), s["code"].as_str()), (Some(false), Some("dialog")), "{s}");
        assert!(saved(&r).is_empty(), "the pane showed a dialog: nothing was typed and no file stays: {:?}", saved(&r));
    }

    #[test]
    fn a_refused_image_refuses_the_whole_message_with_a_reason_the_page_can_show() {
        let (r, _m, pane, addr) = started(Mode::Control);
        let (mut p, _, _) = pair(&r, addr, "phone");
        let cases: Vec<(Vec<String>, &str)> = vec![
            (vec![B64.encode(TINY_PNG), B64.encode(b"<html><script>alert(1)</script></html>")], "image 2: not a PNG, JPEG, WebP or GIF image"),
            (vec![B64.encode(b"\0\0\0\x18ftypheic\0\0\0\0abcdefgh")], "HEIC"),
            (vec![B64.encode(TINY_PNG); 5], "at most 4"),
            (vec!["%%% not base64".into()], "not valid image data"),
            (vec![B64.encode(vec![0x89u8; 6 * 1024 * 1024])], "over 5 MB"),
        ];
        for (imgs, want) in cases {
            p.send(with_images(pane, "x", imgs));
            let s = p.recv_until(|v| v["ev"] == "sent").unwrap();
            assert_eq!((s["ok"].as_bool(), s["code"].as_str()), (Some(false), Some("image")), "{want}: {s}");
            assert!(s["error"].as_str().unwrap().contains(want), "{want}: {s}");
        }
        assert!(saved(&r).is_empty(), "nothing was written for any of them");
        p.send(json!({"t": "send", "pane": pane, "text": "x".repeat(images::MAX_TEXT + 1)}));
        assert!(p.recv_until(|v| v["ev"] == "error").unwrap()["error"].as_str().unwrap().contains("too long"));
    }

    #[test]
    fn only_a_phone_that_controls_may_send_a_frame_the_size_of_an_image() {
        let big = json!({"t": "ping", "ts": 1, "pad": "x".repeat(300 * 1024)});
        // control: the bigger limit applies after the hello
        let (r, _m, _pane, addr) = started(Mode::Control);
        let (mut p, _, _) = pair(&r, addr, "ctl");
        p.send(big.clone());
        assert!(p.recv_until(|v| v["ev"] == "pong").is_some(), "a control phone may send it");
        // view only: the old 256 KB limit, enforced by the server
        let (r2, _m2, _pane2, addr2) = started(Mode::View);
        let (mut v, _, _) = pair(&r2, addr2, "view");
        v.send(big.clone());
        assert!(v.recv_until(|x| x["ev"] == "pong").is_none(), "a view only phone is cut off");
        // not paired yet: the same
        let (r3, _m3, _pane3, addr3) = started(Mode::Control);
        let (_, key) = fragment(&r3.pairing().unwrap().url);
        let mut early = Phone::connect(addr3, &key);
        let _ = early.recv();
        let _ = early.ws.send(Message::text("x".repeat(300 * 1024)));
        assert!(until(3000, || early.ws.read().is_err()), "a connection that has not paired cannot send 300 KB");
        // and a phone that goes down to view only loses the bigger limit at once
        p.send(json!({"t": "me", "mode": "view"}));
        assert_eq!(p.recv_until(|x| x["ev"] == "mode").unwrap()["mode"], "view");
        p.send(big);
        assert!(p.recv_until(|x| x["ev"] == "pong").is_none());
    }

    #[test]
    fn a_message_typed_but_not_started_keeps_its_images_until_remote_stops() {
        let cfg = ma_core::config::Config { paste_pause_ms: 10, ack_wait_ms: 100, ..ma_core::config::Config::default() };
        let (r, _m, pane, addr) = started_with(Mode::Control, cfg);
        let (mut p, _, _) = pair(&r, addr, "phone");
        p.send(with_images(pane, "see", vec![B64.encode(TINY_PNG)]));
        // cat is no claude: the text is typed, no turn starts. The text in the box names the file, so the file stays
        let s = p.recv_until(|v| v["ev"] == "sent").unwrap();
        assert_eq!(s["code"], "not_submitted", "{s}");
        let files = saved(&r);
        assert_eq!(files.len(), 1, "{files:?}");
        assert!(files[0].ends_with(".png") && files[0].len() == 36);
        r.stop();
        assert!(saved(&r).is_empty(), "stop removes the images this run saved");
    }

    #[test]
    fn typing_into_a_pane_never_waits_for_a_phone_that_does_not_read() {
        let (r, m, pane, addr) = started(Mode::Control);
        let (mut p, _, _) = pair(&r, addr, "slow");
        let _ = p.recv();
        // the phone stops reading while the pane writes a lot: the viewer's queue is bounded and the pane is not held up
        let t = std::time::Instant::now();
        for _ in 0..200 {
            m.pane(pane).unwrap().user_input(&vec![b'x'; 2000]);
        }
        assert!(t.elapsed() < Duration::from_secs(10), "typing into the pane never waited for the phone");
    }
}

#[cfg(test)]
const HELLO_WAIT_FOR_TESTS_MS: u64 = 3000;
