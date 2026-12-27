//! The hub's side of remote access (docs/hub/protocol.md, "Remote access"): one control socket to the relay that says who may come in,
//! and a data socket for each phone the relay announces, both dialled out over TLS. Nothing listens. What a data socket carries is what a
//! phone on the LAN would send: [Socket] hands its messages to the same session.
use super::wire;
use base64::Engine as _;
use crossbeam_channel::{unbounded, Receiver, Sender};
use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tungstenite::client::IntoClientRequest as _;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

const CONNECT_WAIT: Duration = Duration::from_secs(10);
/// A protocol ping this often keeps the path through routers open and finds a dead one; the relay's runtime answers without waking the room.
const PING: Duration = Duration::from_secs(30);
const DEAD: Duration = Duration::from_secs(70);
/// The longest one wait lasts, so that a Mac that slept is noticed soon after it wakes.
const LOOK: Duration = Duration::from_secs(2);
/// The clock moved this much further than the wait: the Mac slept, and what was connected is gone.
const SLEPT: Duration = Duration::from_secs(20);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// Messages of one data socket in any second: the relay cuts a socket that sends more than 50 (relay/src/room.js), and a reply in parts
/// on a fast line is many at once.
const PER_SECOND: usize = 40;
/// Bytes a slow phone may fall behind before its connection is dropped.
const BACKLOG: usize = 32 * 1024 * 1024;
/// Data sockets at once: the relay lets 8 phones into a room, and some may be on their way out.
const MAX_DATA: usize = 16;

/// Who may come in: the hashes of the tokens (wire::token_hash).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Want {
    pub allow: Vec<String>,
    pub pair: Option<String>,
}

/// What the panel says of the relay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    Connecting,
    Connected,
    Unreachable,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Off => "off",
            State::Connecting => "connecting",
            State::Connected => "connected",
            State::Unreachable => "unreachable",
        }
    }
}

/// The relay's address, taken apart: `https://host[:port][/prefix]`, or a relay on this Mac over plain HTTP (push::safe).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Base {
    tls: bool,
    host: String,
    port: u16,
    authority: String,
    prefix: String,
}

fn base(url: &str) -> Option<Base> {
    let (tls, rest) = match url.strip_prefix("https://") {
        Some(rest) => (true, rest),
        None => (false, url.strip_prefix("http://")?),
    };
    let (authority, prefix) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.contains(']') => (h, p.parse().ok()?),
        _ => (authority, if tls { 443 } else { 80 }),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (!host.is_empty()).then(|| Base { tls, host: host.into(), port, authority: authority.into(), prefix: prefix.trim_end_matches('/').into() })
}

/// The Mac as the relay knows it.
#[derive(Clone)]
pub struct Identity {
    key: SigningKey,
    pub room: String,
}

impl Identity {
    pub fn new(seed: &[u8; 32]) -> Identity {
        let key = SigningKey::from_bytes(seed);
        let room = wire::room_id(key.verifying_key().as_bytes());
        Identity { key, room }
    }

    /// The headers that prove this Mac owns the room, for one request now.
    fn headers(&self, path: &str, unix_s: u64) -> [(&'static str, String); 3] {
        let signature = self.key.sign(wire::signed_text(&self.room, path, unix_s).as_bytes());
        [("x-ma-key", wire::B64URL.encode(self.key.verifying_key().as_bytes())), ("x-ma-time", unix_s.to_string()), ("x-ma-sig", wire::B64URL.encode(signature.to_bytes()))]
    }
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => &s.sock,
        }
    }
    fn wants_write(&self) -> bool {
        matches!(self, Stream::Tls(s) if s.conn.wants_write())
    }
}

impl Read for Stream {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(b),
            Stream::Tls(s) => s.read(b),
        }
    }
}
impl Write for Stream {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(b),
            Stream::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

/// The system's own trust, as curl and a browser use it.
fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    static CONFIG: std::sync::OnceLock<Result<Arc<rustls::ClientConfig>, String>> = std::sync::OnceLock::new();
    CONFIG
        .get_or_init(|| {
            // ring: no C toolchain to build. Its lack of post-quantum exchange costs little here: what travels inside is sealed end to end.
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let builder = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().map_err(|e| e.to_string())?;
            Ok(Arc::new(builder.with_platform_verifier().map_err(|e| e.to_string())?.with_no_client_auth()))
        })
        .clone()
}

/// Dial `path` of the relay as a WebSocket. Blocking, with a time limit; the socket comes back non-blocking.
fn dial(base: &Base, identity: &Identity, path: &str) -> Result<WebSocket<Stream>, String> {
    let addrs = (base.host.as_str(), base.port).to_socket_addrs().map_err(|e| e.to_string())?;
    let mut last = "no address".to_string();
    let mut tcp = None;
    for a in addrs {
        match TcpStream::connect_timeout(&a, CONNECT_WAIT) {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(e) => last = e.to_string(),
        }
    }
    let tcp = tcp.ok_or(last)?;
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(CONNECT_WAIT));
    let _ = tcp.set_write_timeout(Some(CONNECT_WAIT));
    let stream = if base.tls {
        let name = rustls::pki_types::ServerName::try_from(base.host.clone()).map_err(|e| e.to_string())?;
        let conn = rustls::ClientConnection::new(tls_config()?, name).map_err(|e| e.to_string())?;
        Stream::Tls(Box::new(rustls::StreamOwned::new(conn, tcp)))
    } else {
        Stream::Plain(tcp)
    };
    let full = format!("{}{path}", base.prefix);
    let mut request = format!("{}://{}{full}", if base.tls { "wss" } else { "ws" }, base.authority).into_client_request().map_err(|e| e.to_string())?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // signed as the relay sees it: path and query
    for (name, value) in identity.headers(&full, now) {
        request.headers_mut().insert(name, value.parse().map_err(|_| "a header")?);
    }
    let config = WebSocketConfig::default().max_message_size(Some(crate::remote::MAX_FRAME)).max_frame_size(Some(crate::remote::MAX_FRAME));
    let (ws, _) = tungstenite::client::client_with_config(request, stream, Some(config)).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r)) => format!("the relay answered {}", r.status()),
        e => e.to_string(),
    })?;
    ws.get_ref().tcp().set_nonblocking(true).map_err(|e| e.to_string())?;
    Ok(ws)
}

/// Wait until the socket has something (or room for what waits to go), somebody calls, or `timeout`.
fn wait(tcp: &TcpStream, writing: bool, wake: &UnixStream, timeout: Duration) {
    let events = libc::POLLIN | if writing { libc::POLLOUT } else { 0 };
    let mut fds = [libc::pollfd { fd: tcp.as_raw_fd(), events, revents: 0 }, libc::pollfd { fd: wake.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
    unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout.as_millis() as i32) };
    if fds[1].revents != 0 {
        let mut drain = [0u8; 64];
        let mut wake = wake;
        while matches!(wake.read(&mut drain), Ok(n) if n > 0) {}
    }
}

fn would_block(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(e) if e.kind() == std::io::ErrorKind::WouldBlock)
}

/// Rings the thread that waits on a socket.
#[derive(Clone)]
struct Bell(Arc<UnixStream>);
impl Bell {
    fn new() -> std::io::Result<(Bell, UnixStream)> {
        let (ring, heard) = UnixStream::pair()?;
        ring.set_nonblocking(true)?;
        heard.set_nonblocking(true)?;
        Ok((Bell(Arc::new(ring)), heard))
    }
    fn ring(&self) {
        let _ = (&*self.0).write(&[1]);
    }
}

enum Say {
    Text(String),
    Close,
}

/// The messages of a socket and the sending of them, run on a thread of their own until it ends.
fn pump(mut ws: WebSocket<Stream>, heard: UnixStream, out: Receiver<Say>, backlog: Arc<AtomicUsize>, mut on: impl FnMut(Option<String>) -> bool) {
    let mut writing = false;
    let mut closing: Option<Instant> = None;
    let (mut pinged, mut last_in) = (Instant::now(), Instant::now());
    let mut at = SystemTime::now();
    // when the messages of the last second left
    let mut left: VecDeque<Instant> = VecDeque::new();
    loop {
        // something waits for its turn: until the oldest of the last second is a second old
        let next = left.front().filter(|_| left.len() >= PER_SECOND && !out.is_empty());
        wait(ws.get_ref().tcp(), writing, &heard, next.map_or(LOOK, |t| Duration::from_secs(1).saturating_sub(t.elapsed()) + Duration::from_millis(1)));
        let slept = at.elapsed().is_ok_and(|e| e > LOOK + SLEPT);
        at = SystemTime::now();
        if slept || last_in.elapsed() > DEAD {
            break;
        }
        let mut broken = false;
        while left.front().is_some_and(|t| t.elapsed() >= Duration::from_secs(1)) {
            left.pop_front();
        }
        while left.len() < PER_SECOND {
            let Ok(say) = out.try_recv() else { break };
            let sent = match say {
                Say::Text(t) => {
                    left.push_back(Instant::now());
                    backlog.fetch_sub(t.len(), Ordering::SeqCst);
                    ws.write(Message::text(t))
                }
                Say::Close => {
                    closing.get_or_insert_with(Instant::now);
                    ws.close(None)
                }
            };
            broken |= sent.is_err_and(|e| !would_block(&e));
        }
        if pinged.elapsed() >= PING {
            pinged = Instant::now();
            broken |= ws.write(Message::Ping(Default::default())).is_err_and(|e| !would_block(&e));
        }
        writing = match ws.flush() {
            Ok(()) => ws.get_ref().wants_write(),
            Err(e) if would_block(&e) => true,
            Err(_) => break,
        };
        // what was asked to go before the close is out
        if closing.is_some_and(|t| !writing || t.elapsed() > Duration::from_secs(2)) || broken {
            break;
        }
        loop {
            match ws.read() {
                Ok(Message::Text(t)) => {
                    last_in = Instant::now();
                    if !on(Some(t.as_str().to_string())) {
                        closing.get_or_insert_with(Instant::now);
                    }
                }
                Ok(Message::Close(_)) => broken = true,
                Ok(_) => last_in = Instant::now(),
                Err(e) if would_block(&e) => break,
                Err(_) => broken = true,
            }
            if broken {
                break;
            }
        }
        if broken {
            break;
        }
    }
    let _ = ws.get_ref().tcp().shutdown(Shutdown::Both);
    on(None);
}

/// A data socket as a session holds it.
pub struct Socket {
    out: Sender<Say>,
    bell: Bell,
    backlog: Arc<AtomicUsize>,
}

impl Socket {
    /// false: the phone is too far behind, or gone.
    pub fn send(&self, text: String) -> bool {
        if self.backlog.fetch_add(text.len(), Ordering::SeqCst) + text.len() > BACKLOG {
            return false;
        }
        let ok = self.out.send(Say::Text(text)).is_ok();
        self.bell.ring();
        ok
    }
    pub fn close(&self) {
        let _ = self.out.send(Say::Close);
        self.bell.ring();
    }
}

/// What a data socket's session is given: the socket, what arrives on it, and a handle that cuts it.
pub struct Data {
    pub socket: Socket,
    pub incoming: Receiver<Vec<u8>>,
    pub kill: TcpStream,
}

fn data(base: &Base, identity: &Identity, n: u64) -> Result<Data, String> {
    let ws = dial(base, identity, &format!("/v1/r/{}/mac?c={n}", identity.room))?;
    let kill = ws.get_ref().tcp().try_clone().map_err(|e| e.to_string())?;
    let (bell, heard) = Bell::new().map_err(|e| e.to_string())?;
    let (out, said) = unbounded();
    let (tx, incoming) = unbounded();
    let backlog = Arc::new(AtomicUsize::new(0));
    let queued = backlog.clone();
    std::thread::spawn(move || pump(ws, heard, said, queued, move |m| m.is_some_and(|m| tx.send(m.into_bytes()).is_ok())));
    Ok(Data { socket: Socket { out, bell, backlog }, incoming, kill })
}

struct Shared {
    /// None: no need of the relay now
    want: Option<Want>,
    state: State,
    quit: bool,
}

/// The control socket's keeper.
pub struct Remote {
    pub url: String,
    pub room: String,
    shared: Arc<Mutex<Shared>>,
    bell: Bell,
}

impl Remote {
    /// `serve` runs a session on a data socket until it ends. None: `url` is no relay address.
    pub fn start(url: &str, identity: Identity, serve: impl Fn(Data) + Send + Sync + 'static) -> Option<Remote> {
        let base = base(url)?;
        let (bell, heard) = Bell::new().ok()?;
        let shared = Arc::new(Mutex::new(Shared { want: None, state: State::Off, quit: false }));
        let room = identity.room.clone();
        let (state, serve) = (shared.clone(), Arc::new(serve));
        std::thread::spawn(move || keep(base, identity, state, heard, serve));
        Some(Remote { url: url.to_string(), room, shared, bell })
    }

    pub fn want(&self, want: Option<Want>) {
        let mut s = self.shared.lock().unwrap();
        if s.want != want {
            s.want = want;
            self.bell.ring();
        }
    }

    pub fn state(&self) -> State {
        self.shared.lock().unwrap().state
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.shared.lock().unwrap().quit = true;
        self.bell.ring();
    }
}

fn told(want: &Want) -> String {
    json!({"allow": want.allow, "pair": want.pair}).to_string()
}

/// Sleep until the next try: sooner when what is wanted changes from nothing, or the Mac woke.
fn pause(heard: &UnixStream, shared: &Mutex<Shared>, how_long: Duration) {
    let t = Instant::now();
    let at = SystemTime::now();
    let had = shared.lock().unwrap().want.is_some();
    while t.elapsed() < how_long {
        let s = shared.lock().unwrap();
        if s.quit || s.want.is_some() != had {
            return;
        }
        drop(s);
        let mut fd = [libc::pollfd { fd: heard.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        unsafe { libc::poll(fd.as_mut_ptr(), 1, how_long.saturating_sub(t.elapsed()).min(LOOK).as_millis() as i32) };
        let mut drain = [0u8; 64];
        let mut bell = heard;
        while matches!(bell.read(&mut drain), Ok(n) if n > 0) {}
        if at.elapsed().is_ok_and(|e| e > t.elapsed() + SLEPT) {
            return;
        }
    }
}

fn keep(base: Base, identity: Identity, shared: Arc<Mutex<Shared>>, heard: UnixStream, serve: Arc<dyn Fn(Data) + Send + Sync>) {
    let running = Arc::new(AtomicUsize::new(0));
    let mut retry = Duration::from_secs(1);
    let mut said = String::new();
    loop {
        let want = {
            let mut s = shared.lock().unwrap();
            if s.quit {
                return;
            }
            if s.want.is_none() {
                s.state = State::Off;
            }
            s.want.clone()
        };
        let Some(want) = want else {
            retry = Duration::from_secs(1);
            pause(&heard, &shared, Duration::from_secs(3600));
            continue;
        };
        {
            let mut s = shared.lock().unwrap();
            if s.state != State::Unreachable {
                s.state = State::Connecting;
            }
        }
        match dial(&base, &identity, &format!("/v1/r/{}/mac", identity.room)) {
            Ok(ws) => {
                let since = Instant::now();
                shared.lock().unwrap().state = State::Connected;
                said.clear();
                control(ws, &base, &identity, &shared, &heard, want, &running, &serve);
                if since.elapsed() > RETRY_MAX {
                    retry = Duration::from_secs(1);
                }
            }
            Err(e) => {
                if e != said {
                    eprintln!("hub: the relay cannot be reached: {e}");
                    said = e;
                }
            }
        }
        if shared.lock().unwrap().want.is_none() {
            continue;
        }
        shared.lock().unwrap().state = State::Unreachable;
        // jitter: many Macs do not come back in step after the relay was down
        let jitter = Duration::from_millis(u64::from(u16::from_be_bytes(wire::random::<2>())) % (retry.as_millis() as u64 / 4 + 1));
        pause(&heard, &shared, retry + jitter);
        retry = (retry * 2).min(RETRY_MAX);
    }
}

/// One control connection, until it breaks, nothing is wanted, or the Mac slept.
#[allow(clippy::too_many_arguments)]
fn control(mut ws: WebSocket<Stream>, base: &Base, identity: &Identity, shared: &Mutex<Shared>, heard: &UnixStream, mut want: Want,
           running: &Arc<AtomicUsize>, serve: &Arc<dyn Fn(Data) + Send + Sync>) {
    if ws.write(Message::text(told(&want))).is_err() {
        return;
    }
    let mut writing = true;
    let (mut pinged, mut last_in) = (Instant::now(), Instant::now());
    let mut at = SystemTime::now();
    loop {
        if writing {
            writing = match ws.flush() {
                Ok(()) => ws.get_ref().wants_write(),
                Err(e) if would_block(&e) => true,
                Err(_) => return,
            };
        }
        loop {
            match ws.read() {
                Ok(Message::Text(t)) => {
                    last_in = Instant::now();
                    let open = serde_json::from_str::<Value>(&t).ok().and_then(|v| v["open"].as_u64());
                    if let Some(n) = open {
                        if running.fetch_add(1, Ordering::SeqCst) >= MAX_DATA {
                            running.fetch_sub(1, Ordering::SeqCst);
                            continue;
                        }
                        let (base, identity, running, serve) = (base.clone(), identity.clone(), running.clone(), serve.clone());
                        std::thread::spawn(move || {
                            match data(&base, &identity, n) {
                                Ok(d) => serve(d),
                                Err(e) => eprintln!("hub: a phone at the relay cannot be answered: {e}"),
                            }
                            running.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                }
                Ok(Message::Close(_)) => return,
                // a ping's answer is queued by the library
                Ok(_) => {
                    last_in = Instant::now();
                    writing = true;
                }
                Err(e) if would_block(&e) => break,
                Err(_) => return,
            }
        }
        wait(ws.get_ref().tcp(), writing, heard, LOOK);
        if at.elapsed().is_ok_and(|e| e > LOOK + SLEPT) || last_in.elapsed() > DEAD {
            return;
        }
        at = SystemTime::now();
        let now = {
            let s = shared.lock().unwrap();
            if s.quit {
                None
            } else {
                s.want.clone()
            }
        };
        let Some(now) = now else {
            let _ = ws.close(None);
            let _ = ws.flush();
            return;
        };
        if now != want {
            want = now;
            if ws.write(Message::text(told(&want))).is_err() {
                return;
            }
            writing = true;
        }
        if pinged.elapsed() >= PING {
            pinged = Instant::now();
            if ws.write(Message::Ping(Default::default())).is_err() {
                return;
            }
            writing = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relay_address_is_taken_apart() {
        let b = |u| base(u).map(|b| (b.tls, b.host, b.port, b.prefix));
        assert_eq!(b("https://relay.example"), Some((true, "relay.example".into(), 443, "".into())));
        assert_eq!(b("https://relay.example:8443/r/"), Some((true, "relay.example".into(), 8443, "/r".into())));
        assert_eq!(b("http://127.0.0.1:8787"), Some((false, "127.0.0.1".into(), 8787, "".into())));
        assert_eq!(b("https://[::1]:9"), Some((true, "::1".into(), 9, "".into())));
        for no in ["relay.example", "https://", "https://x:port", "file:///etc"] {
            assert_eq!(b(no), None, "{no}");
        }
    }

    #[test]
    fn the_system_trust_loads() {
        assert!(tls_config().is_ok());
    }
}
