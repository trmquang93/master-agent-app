//! A big answer on a slow link: it comes once, on the connection that asked for it, and a link that says nothing is still dropped. A real
//! hub and daemon with the fake claude of the Mac's tests, in folders of the test, and between them and the phone a socket that lets only so
//! much through a second (or nothing more).
//!
//! `MA_HUB_BIN=../target/debug/master-agent cargo test --test slow_link`; without it each test says so and passes. They take over a minute.
mod common;
use common::mac::Mac;
use common::{start, App};
use ma_mobile::{Key, Net};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Bytes a second towards the phone: the answer below then takes well over the 40 s of silence after which a link is given up.
const SLOW: u64 = 11_000;

/// Forwards to `to`; what comes back from there (towards the phone) is slowed, or stopped altogether.
struct Line {
    port: u16,
    /// 0: not slowed
    rate: Arc<AtomicU64>,
    dead: Arc<AtomicBool>,
    /// bytes that went towards the phone
    down: Arc<AtomicU64>,
}

impl Line {
    fn to(to: String) -> Line {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let line = Line { port: listener.local_addr().unwrap().port(), rate: Default::default(), dead: Default::default(), down: Default::default() };
        let (rate, dead, down) = (line.rate.clone(), line.dead.clone(), line.down.clone());
        std::thread::spawn(move || {
            for near in listener.incoming().map_while(Result::ok) {
                let Ok(far) = TcpStream::connect(&to) else { continue };
                let (mut up_in, mut up_out) = (near.try_clone().unwrap(), far.try_clone().unwrap());
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut up_in, &mut up_out);
                    let _ = up_out.shutdown(Shutdown::Both);
                });
                let (rate, dead, down, mut from, mut into) = (rate.clone(), dead.clone(), down.clone(), far, near);
                // a connection that was open when the line died stays silent; a new one gets through
                let born_dead = dead.load(Ordering::SeqCst);
                std::thread::spawn(move || {
                    let mut b = [0u8; 1024];
                    // when the last piece was due: kept by the clock, so that late wake-ups of a busy machine do not slow it further
                    let mut due = Instant::now();
                    while let Ok(n) = from.read(&mut b) {
                        while !born_dead && dead.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        if n == 0 || into.write_all(&b[..n]).is_err() {
                            break;
                        }
                        down.fetch_add(n as u64, Ordering::SeqCst);
                        if let Some(us) = (n as u64 * 1_000_000).checked_div(rate.load(Ordering::SeqCst)) {
                            due = due.max(Instant::now() - Duration::from_millis(500)) + Duration::from_micros(us);
                            std::thread::sleep(due.saturating_duration_since(Instant::now()));
                        }
                    }
                    let _ = into.shutdown(Shutdown::Both);
                });
            }
        });
        line
    }
}

/// Claude answers with a photo and five more, about 600 KB of them for the phone.
fn answer_with_photos(mac: &Mac) {
    let cwd = mac.dir.join("work");
    let photo = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(noise(1, 900, 700))
    };
    let links: Vec<String> = (0..5)
        .map(|k| {
            std::fs::write(cwd.join(format!("live{k}.png")), noise(70 + k, 900, 700)).unwrap();
            format!("[live{k}](live{k}.png)")
        })
        .collect();
    let mut f = std::fs::OpenOptions::new().append(true).open(mac.dir.join("t.jsonl")).unwrap();
    writeln!(f, "{}", json!({"type": "user", "cwd": cwd, "message": {"content": [{"type": "text", "text": "Show me the photo"}, {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": photo}}]}})).unwrap();
    writeln!(f, "{}", json!({"type": "assistant", "cwd": cwd, "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": format!("LIVE answer {}", links.join(" "))}]}})).unwrap();
}

/// Noise does not compress: the pictures stay large as JPEGs.
fn noise(seed: u32, w: u32, h: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    let pixels: Vec<u8> = (0..w * h * 3)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect();
    let mut out = Vec::new();
    let mut png = png::Encoder::new(&mut out, w, h);
    png.set_color(png::ColorType::Rgb);
    png.set_depth(png::BitDepth::Eight);
    png.write_header().unwrap().write_image_data(&pixels).unwrap();
    out
}

/// relay/test/local.mjs on 127.0.0.1; it ends when its stdin closes.
struct Relay {
    child: Child,
    _stdin: ChildStdin,
    port: u16,
    tap: PathBuf,
}

impl Relay {
    fn start() -> Relay {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../relay/test/local.mjs");
        let tap = std::env::temp_dir().join(format!("ma-slow-{}.tap", std::process::id()));
        let _ = std::fs::remove_file(&tap);
        let mut child = Command::new("node").arg(script).env("MA_RELAY_TAP", &tap).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("cannot start node");
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let port = lines.next().unwrap().unwrap().parse().unwrap();
        std::thread::spawn(move || lines.for_each(drop));
        let _stdin = child.stdin.take().unwrap();
        Relay { child, _stdin, port, tap }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.tap);
    }
}

struct World {
    app: App,
    key: Key,
    mac: Mac,
    line: Arc<Line>,
    _relay: Option<Relay>,
}

/// A paired phone with the master's chat open, the line between it and the Mac still fast.
fn world(name: &str, bin: &str, over_relay: bool) -> World {
    let relay = over_relay.then(Relay::start);
    // the line stands before the relay (both sides dial it; only what comes down is slowed) or before the hub
    let line = relay.as_ref().map(|r| Arc::new(Line::to(format!("127.0.0.1:{}", r.port))));
    let url = line.as_ref().map(|l| format!("http://127.0.0.1:{}", l.port));
    let mac = Mac::start(name, bin, url.as_deref(), &[]);
    let mut app = start(name);
    app.rt.app.relay_only = over_relay;
    // over the relay the app dials the line that stands before it
    app.rt.app.relay = url.clone();
    app.until("the hub sees the daemon", |_| mac.admin(json!({"t": "admin", "cmd": "status"})).is_some_and(|s| s["masters"] == 1));
    let mut pairing = mac.admin(json!({"t": "admin", "cmd": "pair", "mode": "control"})).unwrap()["pairing"]["url"].as_str().unwrap().to_string();
    let line = line.unwrap_or_else(|| {
        let port = pairing.split("&p=").nth(1).unwrap().split('&').next().unwrap().to_string();
        let line = Arc::new(Line::to(format!("127.0.0.1:{port}")));
        pairing = pairing.replace(&format!("&p={port}&"), &format!("&p={}&", line.port));
        line
    });
    if let Some(r) = &relay {
        // the hub tells the relay the code's key in its own time; a phone there before it is turned away
        app.until("the relay has the code's key", |_| std::fs::read_to_string(&r.tap).is_ok_and(|t| t.contains(r#"\"pair\":\""#)));
    }
    app.cmd(&format!("plugin qr set {}", json!({ "text": pairing })));
    app.tap("pair");
    app.until("paired, with the daemon's master", |a| {
        a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.first().is_some_and(|w| w.panes.iter().any(|p| p.chat)))
    });
    assert_eq!(app.rt.app.macs[0].via.as_deref() == Some("relay"), over_relay, "{:?}", app.rt.app.macs[0].via);
    let m = &app.rt.app.macs[0];
    let key = Key::new(&m.saved.id, &m.saved.masters[0].id, m.saved.masters[0].master_pane);
    app.chat(&key);
    app.until("the chat loads", |a| a.rt.app.chats.get(&key).is_some_and(|c| c.items.iter().any(|e| e.text == "Hello")));
    World { app, key, mac, line, _relay: relay }
}

/// Runs the app until `done` or the time is up.
fn within(app: &mut App, secs: u64, mut done: impl FnMut(&mut App) -> bool) -> Option<Duration> {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        app.settle();
        if done(app) {
            return Some(t.elapsed());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    None
}

fn answered(app: &App, key: &Key) -> usize {
    app.rt.app.chats.get(key).map_or(0, |c| c.items.iter().filter(|e| e.text.starts_with("LIVE answer")).count())
}

fn slow_answer(name: &str, over_relay: bool) {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    let mut w = world(name, &std::fs::canonicalize(bin).unwrap().display().to_string(), over_relay);
    w.line.rate.store(SLOW, Ordering::SeqCst);
    let before = w.line.down.load(Ordering::SeqCst);
    answer_with_photos(&w.mac);
    let mut lost = None;
    let key = w.key.clone();
    let t = Instant::now();
    let got = within(&mut w.app, 150, |a| {
        if a.rt.app.macs[0].net != Net::Online {
            lost = Some(t.elapsed());
        }
        lost.is_some() || answered(a, &key) > 0
    });
    let down = w.line.down.load(Ordering::SeqCst) - before;
    assert_eq!(lost, None, "{name}: the link was dropped while the answer was on its way ({down} bytes down)");
    let got = got.unwrap_or_else(|| panic!("{name}: no answer ({down} bytes down)"));
    eprintln!("CASE {name}: answer after {got:?}, {down} bytes down");
    assert!(got > Duration::from_secs(45), "{name}: not slow enough to mean anything: {got:?}, {down} bytes");
    assert_eq!(answered(&w.app, &w.key), 1);
    // the same connection goes on: a little later nothing was asked for again and nothing was lost
    assert_eq!(within(&mut w.app, 5, |a| a.rt.app.macs[0].net != Net::Online), None, "{name}");
}

#[test]
fn a_big_answer_on_a_slow_wifi_arrives_once_without_a_reconnect() {
    slow_answer("lan", false);
}

#[test]
fn a_big_answer_on_a_slow_link_through_the_relay_arrives_once_without_a_reconnect() {
    slow_answer("relay", true);
}

#[test]
fn a_line_that_dies_in_the_middle_of_an_answer_is_still_dropped() {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    let mut w = world("dead", &std::fs::canonicalize(bin).unwrap().display().to_string(), false);
    w.line.rate.store(SLOW, Ordering::SeqCst);
    let before = w.line.down.load(Ordering::SeqCst);
    answer_with_photos(&w.mac);
    let down = w.line.down.clone();
    within(&mut w.app, 60, |_| down.load(Ordering::SeqCst) - before > 100_000).expect("the answer never started");
    w.line.dead.store(true, Ordering::SeqCst);
    let gone = within(&mut w.app, 70, |a| a.rt.app.macs[0].net != Net::Online).expect("a dead line was never noticed");
    eprintln!("CASE dead: noticed after {gone:?}");
    assert!(gone > Duration::from_secs(25) && gone < Duration::from_secs(50), "{gone:?}");
}
