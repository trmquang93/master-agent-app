//! The pictures of a turn: one row that swipes sideways, none left out, over the LAN and over the relay. A real hub and daemon with the
//! fake claude of the Mac's tests, in folders of the test, and a transcript written by hand.
//!
//! `MA_HUB_BIN=../target/debug/master-agent cargo test --test pictures`; without it each test says so and passes.
mod common;
use common::{start_sized, App};
use ma_mobile::{pictures, Action, Key, Net};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};

/// Noise does not compress: each picture is large as a JPEG too, so ten do not fit one feed, and a record holds more than a page once read.
fn noise(seed: u32) -> Vec<u8> {
    noise_of(seed, 400, 300)
}

fn noise_of(seed: u32, w: u32, h: u32) -> Vec<u8> {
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

/// A screenshot full of small text: lines of one-pixel strokes on white, which any resize or lossy step smears.
fn text_of(w: u32, h: u32) -> Vec<u8> {
    let mut x = 0x2545_f491u32;
    let pixels: Vec<u8> = (0..w * h)
        .flat_map(|n| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            [if (n / w) % 20 < 12 && x & 1 == 0 { 0 } else { 255 }; 3]
        })
        .collect();
    let mut out = Vec::new();
    let mut png = png::Encoder::new(&mut out, w, h);
    png.set_color(png::ColorType::Rgb);
    png.set_depth(png::BitDepth::Eight);
    png.write_header().unwrap().write_image_data(&pixels).unwrap();
    out
}

fn image_block(bytes: &[u8]) -> Value {
    use base64::Engine as _;
    json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(bytes)}})
}

/// Two turns: two photos the person sent, then six screenshots and four files the answer names (one of them twice, under another name), then one more file.
fn transcript(cwd: &Path) -> String {
    let mut out = vec![json!({"type": "user", "cwd": cwd, "message": {"content": [{"type": "text", "text": "Shoot the pages"}, image_block(&noise_of(20, 150, 300)), image_block(&noise_of(21, 150, 300))]}})];
    for n in 0..6 {
        let id = format!("t{n}");
        out.push(json!({"type": "assistant", "cwd": cwd, "message": {"content": [{"type": "tool_use", "id": id, "name": "mcp__browser__screenshot", "input": {}}]}}));
        out.push(json!({"type": "user", "cwd": cwd, "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": [{"type": "text", "text": "Screenshot taken"}, image_block(&noise(n))]}]}}));
    }
    for (name, seed) in [("a", 10), ("b", 11), ("c", 12), ("d", 13), ("a-again", 10)] {
        std::fs::write(cwd.join(format!("{name}.png")), noise(seed)).unwrap();
    }
    std::fs::write(cwd.join("e.png"), text_of(1600, 3000)).unwrap();
    let say = |text: &str| json!({"type": "assistant", "cwd": cwd, "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}});
    out.push(say("Here: [a](a.png), [b](b.png), [c](c.png), [d](d.png), [again](a-again.png)."));
    out.push(json!({"type": "user", "cwd": cwd, "message": {"content": "One more"}}));
    out.push(say("Done: [e](e.png)."));
    out.iter().map(|r| format!("{r}\n")).collect()
}

/// A hub and a daemon whose claude has that transcript, everything in a short folder of /tmp (a unix socket's path is short).
struct Mac {
    dir: PathBuf,
    procs: Vec<Child>,
}

impl Mac {
    fn start(name: &str, bin: &str, relay: Option<&str>) -> Mac {
        let dir = PathBuf::from(format!("/tmp/ma-pics-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["home", "s", "hub", "work"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let dir = std::fs::canonicalize(dir).unwrap();
        let fake = std::fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fake_claude.py")).unwrap();
        let claude = dir.join("claude");
        std::fs::write(&claude, format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake.display())).unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        if let Some(url) = relay {
            std::fs::write(dir.join("hub/relay.url"), url).unwrap();
        }
        std::fs::write(dir.join("t.jsonl"), transcript(&dir.join("work"))).unwrap();
        let mut mac = Mac { dir: dir.clone(), procs: Vec::new() };
        // nothing of the person's: no HOME, socket or state of theirs can be reached from here
        let run = |args: &[&str], log: &str| {
            let at = |p: &str| dir.join(p).display().to_string();
            let out = std::fs::File::create(dir.join(log)).unwrap();
            Command::new(bin)
                .args(args)
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap())
                .env("HOME", at("home"))
                .env("TERM", "xterm-256color")
                .env("LANG", "en_US.UTF-8")
                .env("MASTER_AGENT_DIR", at("s"))
                .env("MASTER_AGENT_HUB_DIR", at("hub"))
                .env("MASTER_AGENT_HUB_LISTEN", "127.0.0.1:0")
                // `hub run` of a test stays for its first code, with no device paired yet
                .env("MASTER_AGENT_HUB_WAIT", "600")
                .env("MASTER_AGENT_CONFIG", at("commands.toml"))
                .env("MASTER_AGENT_NO_NOTIFY", "1")
                .env("MASTER_AGENT_NO_UPDATE", "1")
                .env("FAKE_HOOKS", "1")
                .env("FAKE_SOURCE", "resume")
                .env("FAKE_TRANSCRIPT", at("t.jsonl"))
                .current_dir(dir.join("work"))
                .stdin(Stdio::null())
                .stdout(out.try_clone().unwrap())
                .stderr(out)
                .spawn()
                .expect("cannot start master-agent")
        };
        mac.procs.push(run(&["hub", "run"], "hub.out"));
        let state = dir.join("work/state.json").display().to_string();
        mac.procs.push(run(&["serve", "--state-file", &state, "--", &claude.display().to_string()], "daemon.out"));
        mac
    }

    fn admin(&self, msg: Value) -> Option<Value> {
        let s = UnixStream::connect(self.dir.join("s/hub.sock")).ok()?;
        s.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        let mut w = s.try_clone().unwrap();
        writeln!(w, "{msg}").unwrap();
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        serde_json::from_str(&line).ok()
    }
}

impl Drop for Mac {
    fn drop(&mut self) {
        let _ = self.admin(json!({"t": "admin", "cmd": "quit"}));
        for p in self.procs.iter_mut().rev() {
            let _ = p.kill();
            let _ = p.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// relay/test/local.mjs on 127.0.0.1; it ends when its stdin closes.
struct Relay {
    child: Child,
    _stdin: ChildStdin,
    url: String,
    /// every message the relay carried
    tap: PathBuf,
}

impl Relay {
    fn start() -> Relay {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../relay/test/local.mjs");
        let tap = std::env::temp_dir().join(format!("ma-pics-{}.tap", std::process::id()));
        let _ = std::fs::remove_file(&tap);
        let mut child = Command::new("node").arg(script).env("MA_RELAY_TAP", &tap).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("cannot start node");
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let url = format!("http://127.0.0.1:{}", lines.next().unwrap().unwrap());
        std::thread::spawn(move || lines.for_each(drop));
        let _stdin = child.stdin.take().unwrap();
        Relay { child, _stdin, url, tap }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.tap);
    }
}

/// The distinct pictures claude's work shows in the first turn: (all the Mac listed, those the phone has the bytes of).
fn first_turn(app: &App, key: &Key) -> (usize, usize) {
    let items = &app.rt.app.chats[key].items;
    let second = items.iter().position(|e| e.k == "user" && e.text == "One more").expect("the second prompt");
    let all: Vec<_> = items[..second].iter().filter(|e| e.k != "note").flat_map(pictures::listed).collect();
    let ids = |here: bool| all.iter().filter(|p| !here || p.d.is_some()).map(|p| p.id).collect::<std::collections::HashSet<_>>().len();
    (ids(false), ids(true))
}

/// The boxes of the pictures on screen: [x, y, w, h].
fn on_screen(app: &mut App) -> Vec<[f64; 4]> {
    let a: Value = serde_json::from_str(&app.cmd("a11y")).unwrap();
    let nodes = a["nodes"].as_array().unwrap();
    nodes.iter().filter(|n| n["label"] == "Open the picture").map(|n| std::array::from_fn(|i| n["rect"][i].as_f64().unwrap())).collect()
}

fn run(name: &str, over_relay: bool) {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    let relay = over_relay.then(Relay::start);
    let mac = Mac::start(name, &std::fs::canonicalize(bin).unwrap().display().to_string(), relay.as_ref().map(|r| r.url.as_str()));
    // tall, so that the whole of both turns is on screen
    let mut app = start_sized(name, 393.0, 1400.0);
    app.rt.app.relay_only = over_relay;
    app.rt.app.relay = relay.as_ref().map(|r| r.url.clone());
    app.until("the hub sees the daemon", |_| mac.admin(json!({"t": "admin", "cmd": "status"})).is_some_and(|s| s["masters"] == 1));
    let url = mac.admin(json!({"t": "admin", "cmd": "pair", "mode": "control"})).unwrap()["pairing"]["url"].as_str().unwrap().to_string();
    if let Some(r) = &relay {
        // the hub tells the relay the code's key in its own time; a phone there before it is turned away
        app.until("the relay has the code's key", |_| std::fs::read_to_string(&r.tap).is_ok_and(|t| t.contains(r#"\"pair\":\""#)));
    }
    app.cmd(&format!("plugin qr set {}", json!({ "text": url })));
    app.tap("pair");
    app.until("paired, with the daemon's master", |a| {
        a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.first().is_some_and(|w| w.panes.iter().any(|p| p.chat)))
    });
    assert_eq!(app.rt.app.macs[0].via.as_deref() == Some("relay"), over_relay, "{:?}", app.rt.app.macs[0].via);
    let m = &app.rt.app.macs[0];
    let key = Key::new(&m.saved.id, &m.saved.masters[0].id, m.saved.masters[0].master_pane);
    app.chat(&key);
    app.until("the chat loads", |a| a.rt.app.chats.get(&key).is_some_and(|c| c.items.iter().any(|e| e.text == "One more")));

    // what is in view comes; what is off to the side is not asked for
    app.until("the pictures in view", |a| on_screen(a).len() >= 2 && a.rt.app.pictures.len() >= 3);
    for _ in 0..20 {
        app.settle();
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let (all, here) = first_turn(&app, &key);
    assert_eq!(all, 10, "six screenshots and four files, the copy of one counted once");
    assert!(here < all, "every picture was fetched at once: {here} of {all}");

    // the person's photos in a row on their side, then one row for the turn and one for the next
    app.until("the person's photos", |a| on_screen(a).len() >= 2 && !a.see().contains("Loading…"));
    let boxes = on_screen(&mut app);
    let mut rows: Vec<i64> = boxes.iter().map(|b| b[1] as i64).collect();
    rows.sort();
    rows.dedup();
    assert_eq!(rows.len(), 3, "{boxes:?}");
    let own: Vec<_> = boxes.iter().filter(|b| b[1] as i64 == rows[0]).collect();
    assert_eq!(own.len(), 2, "{boxes:?}");
    assert!(own.iter().any(|b| b[0] + b[2] > 370.0) && own.iter().all(|b| b[0] > 30.0), "on the right: {own:?}");
    let y = boxes.iter().map(|b| b[1]).find(|b| *b as i64 == rows[1]).unwrap();
    let in_row = |app: &mut App| on_screen(app).into_iter().filter(|b| b[1] == y).collect::<Vec<_>>();
    assert!((1..10).contains(&in_row(&mut app).len()), "{boxes:?}");

    // a link of the answer whose picture is still on the Mac: asked for, then shown full screen
    app.act(Action::OpenLink("d.png".into()));
    app.until("the linked picture full screen", |a| a.rt.app.viewer.is_some());
    app.act(Action::ClosePic);

    // the row swipes sideways
    let line = y + 60.0;
    let before = in_row(&mut app);
    app.cmd(&format!("drag 340 {line} 40 {line}"));
    assert_ne!(in_row(&mut app), before, "the row did not move");
    // and walking along it brings the rest, a few at a time (by steps: how far a swipe flings depends on its speed)
    let areas: Value = serde_json::from_str(&app.cmd("scroll ?")).unwrap();
    let row = areas["areas"].as_array().unwrap().iter().filter_map(Value::as_str).find(|a| a.starts_with("pics")).expect("the row scrolls").to_string();
    app.cmd(&format!("scroll {row} top"));
    for _ in 0..20 {
        app.until("what came into view", |a| !a.see().contains("Loading…"));
        app.cmd(&format!("scroll {row} by 200"));
    }
    app.until("all ten are here", |a| first_turn(a, &key) == (10, 10));
    assert_eq!(app.rt.app.pictures.len(), app.rt.app.pictures.values().filter(|s| s.0 > 0).count(), "all of them can be drawn");
    // and a tap on one opens it full screen
    let last = *in_row(&mut app).last().expect("still the same row, scrolled");
    app.cmd(&format!("tap {} {}", last[0] + last[2] / 2.0, last[1] + last[3] / 2.0));
    assert!(app.rt.app.viewer.is_some(), "{}", app.see());
    app.act(Action::ClosePic);

    // full screen, a swipe goes on through the turn: each picture is fetched when it is reached, the source's pixels too
    app.act(Action::OpenLink("d.png".into()));
    app.act(Action::GoPic(0));
    for n in 0..10 {
        app.until(&format!("picture {n} of the turn"), |a| a.rt.app.viewed().is_some_and(|name| name.starts_with("full:")));
        let was = app.rt.app.viewer.as_ref().unwrap().of.clone();
        app.cmd("drag 340 600 40 600");
        assert_eq!(app.rt.app.viewer.as_ref().unwrap().of != was, n < 9, "after picture {n}");
    }
    app.act(Action::ClosePic);

    // a screenshot with small text: the chat has a light copy of it, full screen gets every pixel of the file
    let shown = |a: &App| a.rt.app.viewed().and_then(|name| a.rt.app.pictures.get(&name).copied());
    app.act(Action::OpenLink("e.png".into()));
    app.until("the screenshot full screen", |a| a.rt.app.viewer.is_some());
    app.until("as sharp as the file", |a| shown(a) == Some((1600, 3000)));
    // the chat keeps its light copy, and the full one is not asked for again
    assert!(app.rt.app.pictures.values().any(|s| *s == (639, 1200)), "{:?}", app.rt.app.pictures.values().collect::<Vec<_>>());
    app.act(Action::ClosePic);
    app.act(Action::OpenLink("e.png".into()));
    assert_eq!(shown(&app), Some((1600, 3000)), "kept from the last look");
}

#[test]
fn a_turns_pictures_are_one_sideways_row_over_the_lan() {
    run("lan", false);
}

#[test]
fn a_turns_pictures_are_one_sideways_row_over_the_relay() {
    run("relay", true);
}
