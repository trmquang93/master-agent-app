//! One connection to one Mac's hub, on a thread of its own. It tries the Mac's addresses and, a moment later, the relay: the first one
//! whose hello ends in a sealed welcome is the connection. Then it passes the hub's messages to the app (through the mailbox) and the app's
//! requests to the hub. While on the relay it keeps trying the addresses and moves to one that answers. A paired link retries for ever; a
//! pairing link tries once.
use crate::native::{native, WsRead};
use crate::store::RemoteAt;
use crate::wire::{self, Channel, B64};
use base64::Engine as _;
use rustcanvas::{Mailbox, PluginEvent};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

/// Namespace of the events a link posts.
pub const NS: &str = "hub";
/// Seconds between two attempts.
pub const RETRY_S: u64 = 8;
const DIAL: Duration = Duration::from_secs(4);
/// The relay answers once the Mac has dialled in for this phone.
const RELAY_HELLO: Duration = Duration::from_secs(10);
/// The address that answered last is tried alone this long, then the others.
const OTHERS_AFTER: Duration = Duration::from_millis(250);
/// The relay is tried this long after the addresses, so that the own network wins when it is there.
const RELAY_AFTER: Duration = Duration::from_secs(1);
/// While on the relay, how often the addresses are tried again.
const PROBE: Duration = Duration::from_secs(60);
/// After a change of network a connection that says nothing for this long is gone.
const STILL_THERE: Duration = Duration::from_secs(5);
const PING: Duration = Duration::from_secs(15);
const SILENCE: Duration = Duration::from_secs(40);
/// One wait for a message in the talk.
const TICK: Duration = Duration::from_millis(50);
/// The least time between two pieces of files on the relay.
const PIECE_GAP: Duration = Duration::from_millis(25);

/// How the link proves itself.
#[derive(Clone)]
pub enum Start {
    Paired { device: String, key: Vec<u8> },
    Pair { secret: Vec<u8> },
}

#[derive(Clone)]
pub struct Spec {
    /// Events carry it, so that those of a link the app dropped are ignored.
    pub conn: u64,
    /// `host:port`, the last one that answered first.
    pub addrs: Vec<String>,
    /// The Mac's room at a relay.
    pub remote: Option<RemoteAt>,
    /// The relay this app was built with: a room at any other address is never dialled. Said to the hub, which warns at the Mac when it
    /// uses another.
    pub relay: Option<String>,
    /// What the relay asks of a paired phone, when the app has one.
    pub pass: Option<String>,
    /// Debug aid: leave the addresses alone.
    pub relay_only: bool,
    pub start: Start,
    /// The phone's name, as the Mac lists it.
    pub name: String,
    /// the widget looking by itself: the Mac does not count it as the person using the phone
    pub probe: bool,
}

pub enum Cmd {
    Send(Value),
    /// Try again now.
    Retry,
    /// While a chat or a screen is open, a `beat` comes every 2 seconds instead of every 30.
    Watch(bool),
    Addrs(Vec<String>),
    Remote(Option<RemoteAt>),
    Pass(String),
    /// The phone changed networks.
    Probe,
}

/// Dropping it ends the connection.
pub struct Link {
    tx: Sender<Cmd>,
    pub conn: u64,
}

impl Link {
    pub fn open(spec: Spec, mailbox: Mailbox) -> Link {
        let (tx, rx) = channel();
        let conn = spec.conn;
        std::thread::spawn(move || run(spec, rx, mailbox));
        Link { tx, conn }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

/// Why a connection ended.
enum End {
    /// The app dropped the link.
    Closed,
    /// Refused, in words that are not sealed: whoever answers at an address can say them. A pairing gives up; a paired link keeps its key and
    /// tries again.
    Refused(String),
    /// The hub itself (sealed) says this phone is revoked.
    Revoked,
    Lost,
}

/// Why one way in did not work.
enum Miss {
    Refused(String),
    /// the relay's answer to the upgrade
    Relay(u16),
    Lost,
}

struct Out {
    conn: u64,
    mailbox: Mailbox,
}

impl Out {
    fn post(&self, name: &str, mut value: Value) {
        value["conn"] = self.conn.into();
        self.mailbox.post(PluginEvent::new(NS, name, &value));
    }
}

fn run(mut spec: Spec, rx: Receiver<Cmd>, mailbox: Mailbox) {
    let out = Out { conn: spec.conn, mailbox };
    let pairing = matches!(spec.start, Start::Pair { .. });
    let mut watch = false;
    loop {
        out.post("connecting", json!({}));
        let was_pairing = matches!(spec.start, Start::Pair { .. });
        let mut now = false;
        match session(&mut spec, &rx, &out, &mut watch, &mut now) {
            End::Closed => return,
            End::Revoked => return out.post("denied", json!({"reason": "revoked"})),
            End::Refused(reason) if matches!(spec.start, Start::Pair { .. }) => return out.post("denied", json!({"reason": reason})),
            End::Refused(reason) => out.post("refused", json!({"reason": reason})),
            End::Lost if pairing && matches!(spec.start, Start::Pair { .. }) => return out.post("unreachable", json!({})),
            End::Lost => {}
        }
        // a phone that has just paired through the relay is closed by the Mac at once and comes back as a paired one
        let wait = match (was_pairing, now) {
            (_, true) => 0,
            (true, _) => 1,
            _ => RETRY_S,
        };
        // wait before the next attempt, saying how long
        let until = Instant::now() + Duration::from_secs(wait);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            out.post("down", json!({"in": left.as_secs_f32().ceil() as u64}));
            match rx.recv_timeout(left.min(Duration::from_secs(1))) {
                Ok(Cmd::Retry | Cmd::Probe) => break,
                Ok(cmd) => keep(&mut spec, &out, &mut watch, cmd),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// What a command changes while there is no connection to send on.
fn keep(spec: &mut Spec, out: &Out, watch: &mut bool, cmd: Cmd) {
    match cmd {
        Cmd::Watch(w) => *watch = w,
        Cmd::Addrs(a) => spec.addrs = a,
        Cmd::Remote(r) => spec.remote = r,
        Cmd::Pass(p) => spec.pass = Some(p),
        Cmd::Send(v) => out.post("unsent", json!({"rid": v["rid"]})),
        Cmd::Retry | Cmd::Probe => {}
    }
}

// ---- the two kinds of socket --------------------------------------------------------------------------------------------------------

/// The platform's socket through the relay.
struct Relayed(u64);

impl Drop for Relayed {
    fn drop(&mut self) {
        native().ws_close(self.0);
    }
}

enum Pipe {
    Direct(Box<WebSocket<TcpStream>>),
    Relayed(Relayed),
}

enum Read {
    Text(String),
    /// a ping of the protocol below: the other side is there
    Alive,
    Idle,
    Closed,
}

impl Pipe {
    fn send(&mut self, text: String) -> bool {
        match self {
            Pipe::Direct(ws) => ws.send(Message::text(text)).is_ok(),
            Pipe::Relayed(r) => native().ws_send(r.0, text),
        }
    }

    fn read(&mut self, wait: Duration) -> Read {
        match self {
            Pipe::Direct(ws) => {
                let _ = ws.get_mut().set_read_timeout(Some(wait));
                match ws.read() {
                    Ok(Message::Text(t)) => Read::Text(t.to_string()),
                    Ok(Message::Close(_)) => Read::Closed,
                    Ok(_) => Read::Alive,
                    Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Read::Idle,
                    Err(_) => Read::Closed,
                }
            }
            Pipe::Relayed(r) => match native().ws_read(r.0, wait.as_millis() as u32) {
                WsRead::Text { text } => Read::Text(text),
                WsRead::Idle => Read::Idle,
                WsRead::Closed => Read::Closed,
            },
        }
    }

    /// The next message of the handshake.
    fn text(&mut self, wait: Duration) -> Option<String> {
        let until = Instant::now() + wait;
        while Instant::now() < until {
            match self.read(until.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))) {
                Read::Text(t) => return Some(t),
                Read::Closed => return None,
                Read::Alive | Read::Idle => {}
            }
        }
        None
    }
}

/// Which way a connection goes, as the screens say it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Wifi,
    Vpn,
    Relay,
}

/// A connection whose welcome is read.
struct Open {
    pipe: Pipe,
    ch: Channel,
    welcome: Value,
    /// the new key of a pairing
    key: Option<Vec<u8>>,
    start: Start,
    way: Way,
    addr: String,
}

fn direct(addr: &str, start: &Start, about: &About) -> Result<Open, Miss> {
    let ws = addr.to_socket_addrs().map_err(|_| Miss::Lost)?.find_map(|a| {
        let stream = TcpStream::connect_timeout(&a, DIAL).ok()?;
        let _ = stream.set_read_timeout(Some(DIAL));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
        let _ = stream.set_nodelay(true);
        tungstenite::client(format!("ws://{addr}/hub"), stream).ok().map(|(ws, _)| ws)
    });
    let mut pipe = Pipe::Direct(Box::new(ws.ok_or(Miss::Lost)?));
    let (ch, welcome, key, start) = shake(&mut pipe, start, about, DIAL, false)?;
    let way = if wire::is_local(addr) { Way::Wifi } else { Way::Vpn };
    Ok(Open { pipe, ch, welcome, key, start, way, addr: addr.to_string() })
}

fn through_relay(at: &RemoteAt, pass: Option<&str>, start: &Start, about: &About) -> Result<Open, Miss> {
    let (token, query) = match start {
        Start::Paired { key, .. } => (wire::relay_token(key), ""),
        Start::Pair { secret } => (wire::pair_token(secret), "?pair=1"),
    };
    let mut headers = HashMap::from([("authorization".to_string(), format!("Bearer {token}"))]);
    if let Some(p) = pass {
        headers.insert("x-ma-pass".to_string(), p.to_string());
    }
    let url = format!("{}/v1/r/{}{query}", at.url.replacen("http", "ws", 1), at.room);
    let opened = native().ws_open(url, headers);
    if opened.id == 0 {
        return Err(if opened.status == 0 { Miss::Lost } else { Miss::Relay(opened.status) });
    }
    let mut pipe = Pipe::Relayed(Relayed(opened.id));
    let (ch, welcome, key, start) = shake(&mut pipe, start, about, RELAY_HELLO, true)?;
    Ok(Open { pipe, ch, welcome, key, start, way: Way::Relay, addr: String::new() })
}

/// What the phone says of itself in its hello.
#[derive(Clone)]
struct About {
    name: String,
    probe: bool,
    /// the relay the app was built with, empty when none
    relay: String,
}

/// What a handshake leaves: the sealed channel, the welcome, the new key of a pairing and how to prove this phone from now on.
type Shaken = (Channel, Value, Option<Vec<u8>>, Start);

/// The handshake.
fn shake(pipe: &mut Pipe, start: &Start, about: &About, wait: Duration, relayed: bool) -> Result<Shaken, Miss> {
    let native = native();
    let hello: Value = pipe.text(wait).and_then(|t| serde_json::from_str(&t).ok()).ok_or(Miss::Lost)?;
    let hub_nonce = hello["nonce"].as_str().and_then(|n| B64.decode(n).ok()).ok_or(Miss::Lost)?;
    let nonce = native.random(32);
    let salt = [hub_nonce, nonce.clone()].concat();
    let mine = native.random(32);
    let mut auth = json!({"t": "auth", "nonce": B64.encode(&nonce), "epk": B64.encode(native.x25519_public(mine.clone()))});
    let said = json!({"proto": [wire::PROTO, wire::PROTO], "name": about.name, "platform": "ios", "parts": true, "probe": about.probe, "relay": about.relay}).to_string();
    let psk = match start {
        Start::Paired { device, key } => {
            auth["device"] = device.clone().into();
            key
        }
        Start::Pair { secret } => {
            auth["pair"] = true.into();
            secret
        }
    };
    let mut ch = Channel::device(psk, &salt);
    auth["box"] = ch.seal(&said).into();
    if !pipe.send(auth.to_string()) {
        return Err(Miss::Lost);
    }
    let answer = pipe.text(wait).ok_or(Miss::Lost)?;
    if answer.starts_with('{') {
        let v: Value = serde_json::from_str(&answer).map_err(|_| Miss::Lost)?;
        return Err(match v["reason"].as_str() {
            Some(r) if v["t"] == "denied" => Miss::Refused(r.to_string()),
            _ => Miss::Lost,
        });
    }
    let welcome: Value = ch.open(&answer).and_then(|t| serde_json::from_str(&t).ok()).ok_or(Miss::Lost)?;
    let shared = welcome["epk"].as_str().and_then(|k| B64.decode(k).ok()).and_then(|theirs| native.x25519(mine, theirs));
    // after `welcome` both sides speak with another key, counters back to 0
    match start {
        Start::Pair { secret } => {
            let device_key = wire::device_key(&shared.ok_or(Miss::Lost)?, secret, &salt);
            let ch = Channel::device(&device_key, &salt);
            let device = welcome["device"].as_str().ok_or(Miss::Lost)?.to_string();
            let start = Start::Paired { device, key: device_key.clone() };
            Ok((ch, welcome, Some(device_key), start))
        }
        Start::Paired { key, .. } => match shared {
            Some(s) => Ok((Channel::device(&wire::session_key(&s, key, &salt), &salt), welcome, None, start.clone())),
            // a master-agent from before the key per connection: only ever on its own network
            None if !relayed => Ok((ch, welcome, None, start.clone())),
            None => Err(Miss::Lost),
        },
    }
}

// ---- the race -----------------------------------------------------------------------------------------------------------------------

struct Race {
    won: Receiver<Result<Open, Miss>>,
    left: usize,
    /// set once one is in: an attempt that has not started yet does not
    done: Arc<AtomicBool>,
}

impl Drop for Race {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
    }
}

fn race(spec: &Spec, relay: bool) -> Race {
    let (tx, won) = channel();
    let done = Arc::new(AtomicBool::new(false));
    let mut left = 0;
    let mut enter = |after: Duration, attempt: Box<dyn FnOnce() -> Result<Open, Miss> + Send>| {
        let (tx, done) = (tx.clone(), done.clone());
        left += 1;
        std::thread::spawn(move || {
            std::thread::sleep(after);
            if !done.load(Ordering::Relaxed) {
                // nobody listens once another has won: the socket is dropped with the answer
                let _ = tx.send(attempt());
            }
        });
    };
    let addrs: &[String] = if spec.relay_only { &[] } else { &spec.addrs };
    let about = About { name: spec.name.clone(), probe: spec.probe, relay: spec.relay.clone().unwrap_or_default() };
    for (i, addr) in addrs.iter().enumerate() {
        let (addr, start, about) = (addr.clone(), spec.start.clone(), about.clone());
        enter(if i == 0 { Duration::ZERO } else { OTHERS_AFTER }, Box::new(move || direct(&addr, &start, &about)));
    }
    if let Some(at) = spec.remote.clone().filter(|at| relay && spec.relay.as_ref() == Some(&at.url)) {
        let (pass, start) = (spec.pass.clone(), spec.start.clone());
        let after = if addrs.is_empty() { Duration::ZERO } else { RELAY_AFTER };
        enter(after, Box::new(move || through_relay(&at, pass.as_deref(), &start, &about)));
    }
    Race { won, left, done }
}

/// The first way in that works. `now`: something came that is worth trying again at once.
fn first(spec: &mut Spec, rx: &Receiver<Cmd>, out: &Out, watch: &mut bool, now: &mut bool) -> Result<Open, End> {
    let mut race = race(spec, true);
    let (mut refused, mut relay) = (None, None);
    while race.left > 0 {
        match race.won.recv_timeout(Duration::from_millis(100)) {
            Ok(Ok(open)) => return Ok(open),
            Ok(Err(miss)) => {
                race.left -= 1;
                match miss {
                    Miss::Refused(r) => refused = Some(r),
                    Miss::Relay(status) => relay = Some(status),
                    Miss::Lost => {}
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        loop {
            match rx.try_recv() {
                Ok(cmd) => {
                    *now |= matches!(cmd, Cmd::Pass(_) | Cmd::Probe);
                    keep(spec, out, watch, cmd);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Err(End::Closed),
            }
        }
    }
    if let Some(status) = relay {
        out.post("relay", json!({"status": status}));
    }
    Err(refused.map_or(End::Lost, End::Refused))
}

/// What one short visit found.
pub enum Visit {
    Unreachable,
    /// an address said no, in words that are not sealed
    Refused(String),
    /// `screen`: what was said of it before `ready`. `reply`: the answer to the lock, when one was asked for and came.
    Heard { welcome: Value, screen: Option<String>, reply: Option<Value> },
}

/// One connection for a widget, then gone: what the hub says up to `ready` and, with `lock`, one request to lock. It takes `wait` at most.
pub fn visit(spec: &Spec, lock: bool, wait: Duration) -> Visit {
    let until = Instant::now() + wait;
    let mut race = race(spec, true);
    let mut refused = None;
    let open = loop {
        if race.left == 0 {
            return refused.map_or(Visit::Unreachable, Visit::Refused);
        }
        match race.won.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Ok(open)) => break open,
            Ok(Err(miss)) => {
                race.left -= 1;
                if let Miss::Refused(r) = miss {
                    refused = Some(r);
                }
            }
            Err(_) => return refused.map_or(Visit::Unreachable, Visit::Refused),
        }
    };
    let Open { mut pipe, mut ch, welcome, .. } = open;
    let (mut screen, mut reply, mut ready, mut parts) = (None, None, false, String::new());
    while Instant::now() < until {
        let text = match pipe.read(until.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))) {
            Read::Text(t) => t,
            Read::Alive | Read::Idle => continue,
            Read::Closed => break,
        };
        let Some(plain) = ch.open(&text) else { break };
        let Some(plain) = whole(&mut parts, plain) else { continue };
        let Ok(msg) = serde_json::from_str::<Value>(&plain) else { continue };
        match msg["ev"].as_str().unwrap_or("") {
            // the first word only: a later one is a change, after `ready`
            "screen" if !ready => screen = msg["state"].as_str().map(String::from),
            "ready" => {
                ready = true;
                if !lock || !pipe.send(ch.seal(&json!({"op": "lock", "rid": "lock"}).to_string())) {
                    break;
                }
            }
            "reply" if msg["rid"] == "lock" => {
                reply = Some(msg);
                break;
            }
            _ => {}
        }
    }
    // without `ready` nothing was heard that can be trusted to be whole
    if !ready {
        return Visit::Unreachable;
    }
    Visit::Heard { welcome, screen, reply }
}

fn session(spec: &mut Spec, rx: &Receiver<Cmd>, out: &Out, watch: &mut bool, now: &mut bool) -> End {
    let mut open = match first(spec, rx, out, watch, now) {
        Ok(o) => o,
        Err(end) => return end,
    };
    loop {
        spec.start = open.start.clone();
        match talk(open, spec, rx, out, watch) {
            // an address of the Mac answers again: what was on its way through the relay is lost with it
            Ok(better) => {
                out.post("switch", json!({}));
                open = better;
            }
            Err(end) => return end,
        }
    }
}

/// A big message comes from the Mac in parts, so that a slow link is heard from while it arrives: "+" and a piece, the last one "=" and
/// the rest. Anything else (JSON) is a whole message, as a Mac from before the parts sends them all. None: more is to come.
fn whole(parts: &mut String, plain: String) -> Option<String> {
    match plain.as_bytes().first() {
        Some(b'+') => {
            parts.push_str(&plain[1..]);
            None
        }
        Some(b'=') => {
            parts.push_str(&plain[1..]);
            Some(std::mem::take(parts))
        }
        _ => Some(plain),
    }
}

/// Passes messages until the connection ends; `Ok`: a better connection to move to.
fn talk(open: Open, spec: &mut Spec, rx: &Receiver<Cmd>, out: &Out, watch: &mut bool) -> Result<Open, End> {
    let Open { mut pipe, mut ch, welcome, key, way, addr, .. } = open;
    let via = match way {
        Way::Wifi => "wifi",
        Way::Vpn => "vpn",
        Way::Relay => "relay",
    };
    out.post("welcome", json!({"msg": welcome, "addr": addr, "via": via, "key": key.map(|k| B64.encode(k))}));
    let start = Instant::now();
    let (mut heard, mut pinged, mut beat) = (Instant::now(), Instant::now() - PING, Instant::now());
    let (mut probe, mut probed): (Option<Race>, Instant) = (None, Instant::now());
    let (mut look, mut doubted): (bool, Option<Instant>) = (false, None);
    // the parts of a big message, until its last one is here
    let mut parts = String::new();
    // when the last piece of a file went out
    let mut pieced = Instant::now() - PIECE_GAP;
    loop {
        match pipe.read(TICK) {
            Read::Text(t) => {
                heard = Instant::now();
                doubted = None;
                let Some(plain) = ch.open(&t) else { return Err(End::Lost) };
                if let Some(plain) = whole(&mut parts, plain) {
                    if let Ok(msg) = serde_json::from_str::<Value>(&plain) {
                        if msg["ev"] == "reply" && msg["rid"] == "ping" {
                            let ms = (start.elapsed().as_millis() as u64).saturating_sub(msg["ts"].as_u64().unwrap_or(0));
                            out.post("rtt", json!({"ms": ms}));
                            continue;
                        }
                        let bye = (msg["ev"] == "bye").then(|| msg["reason"] == "revoked");
                        out.post("msg", json!({"msg": msg}));
                        if let Some(revoked) = bye {
                            return Err(if revoked { End::Revoked } else { End::Lost });
                        }
                    }
                }
            }
            Read::Alive => heard = Instant::now(),
            Read::Idle => {}
            Read::Closed => return Err(End::Lost),
        }
        let mut send = |pipe: &mut Pipe, v: &Value| pipe.send(ch.seal(&v.to_string()));
        loop {
            match rx.try_recv() {
                Ok(Cmd::Send(v)) => {
                    // the relay takes 50 messages a second from a socket: the pieces of a file stay under it
                    if way == Way::Relay && matches!(v["op"].as_str(), Some("upload" | "file")) {
                        std::thread::sleep(PIECE_GAP.saturating_sub(pieced.elapsed()));
                        pieced = Instant::now();
                    }
                    if !send(&mut pipe, &v) {
                        out.post("unsent", json!({"rid": v["rid"]}));
                        return Err(End::Lost);
                    }
                }
                Ok(Cmd::Probe) => {
                    look = true;
                    doubted.get_or_insert(Instant::now());
                    pinged = Instant::now() - PING;
                }
                Ok(cmd) => keep(spec, out, watch, cmd),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Err(End::Closed),
            }
        }
        if way == Way::Relay && !spec.relay_only {
            if probe.is_none() && (look || probed.elapsed() >= PROBE) {
                (probe, probed, look) = (Some(race(spec, false)), Instant::now(), false);
            }
            if let Some(r) = &mut probe {
                match r.won.try_recv() {
                    Ok(Ok(better)) => return Ok(better),
                    Ok(Err(_)) => r.left -= 1,
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => r.left = 0,
                }
                if r.left == 0 {
                    probe = None;
                }
            }
        }
        if pinged.elapsed() >= PING {
            pinged = Instant::now();
            if !send(&mut pipe, &json!({"op": "ping", "rid": "ping", "ts": start.elapsed().as_millis() as u64})) {
                return Err(End::Lost);
            }
        }
        if beat.elapsed() >= Duration::from_secs(if *watch { 2 } else { 30 }) {
            beat = Instant::now();
            out.post("beat", json!({}));
        }
        if heard.elapsed() > SILENCE || doubted.is_some_and(|d| d.elapsed() > STILL_THERE) {
            return Err(End::Lost);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::whole;

    #[test]
    fn parts_are_put_together_and_a_whole_message_of_an_older_mac_is_taken_as_it_is() {
        let mut parts = String::new();
        assert_eq!(whole(&mut parts, "{\"ev\":\"ready\"}".into()).as_deref(), Some("{\"ev\":\"ready\"}"));
        assert_eq!(whole(&mut parts, "+{\"ev\":".into()), None);
        assert_eq!(whole(&mut parts, "+\"rea".into()), None);
        assert_eq!(whole(&mut parts, "=dy\"}".into()).as_deref(), Some("{\"ev\":\"ready\"}"));
        assert!(parts.is_empty(), "the next message starts clean");
    }
}
