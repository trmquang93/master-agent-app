//! A video from the phone to claude, and claude's files to the phone, over a real hub and daemon with the fake claude of the Mac's tests,
//! on the Mac's network and through the relay, in folders of the test.
//!
//! `MA_HUB_BIN=../target/debug/master-agent cargo test --test files_hub`; without it each test says so and passes.
mod common;
use common::mac::Mac;
use common::{start, App};
use ma_mobile::photos::{Photos, FAKE_FILE};
use ma_mobile::{files, Key, Net};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};

/// relay/test/local.mjs on 127.0.0.1; it ends when its stdin closes.
struct Relay {
    child: Child,
    _stdin: ChildStdin,
    url: String,
    tap: std::path::PathBuf,
}

impl Relay {
    fn start() -> Relay {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../relay/test/local.mjs");
        let tap = std::env::temp_dir().join(format!("ma-files-{}.tap", std::process::id()));
        let _ = std::fs::remove_file(&tap);
        let mut child = Command::new("node").arg(script).env("MA_RELAY_TAP", &tap).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("cannot start node");
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let port: u16 = lines.next().unwrap().unwrap().parse().unwrap();
        std::thread::spawn(move || lines.for_each(drop));
        let _stdin = child.stdin.take().unwrap();
        Relay { child, _stdin, url: format!("http://127.0.0.1:{port}"), tap }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.tap);
    }
}

/// The message claude was given, once it has one.
fn typed(log: &str) -> Option<String> {
    let log = std::fs::read_to_string(log).ok()?;
    log.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find_map(|v| v["text"].as_str().map(String::from))
}

/// The files a message of `k` lists, in the open chat.
fn cards(app: &App, key: &Key, k: &str) -> Vec<(u64, u64, String, String, String)> {
    let items = app.rt.app.chats.get(key).map(|c| c.items.as_slice()).unwrap_or_default();
    items.iter().filter(|e| e.k == k).flat_map(|e| files::listed(e).into_iter().map(|f| (e.o, e.i, f.id.to_string(), f.name.to_string(), f.kind.to_string()))).collect()
}

/// Taps what opens a file and gives the copy that was shown: the app's own screen for markdown (closed again), else the phone's viewer.
/// Whichever it is, markdown is only ever on the app's own screen.
fn fetch(app: &mut App, tap: &str) -> String {
    let opened = |a: &mut App| a.rt.plugin::<Photos>().unwrap().opened.clone();
    let before = opened(app).len();
    app.tap(tap);
    app.until("the file is shown", |a| a.rt.app.reader.is_some() || opened(a).len() > before);
    match app.rt.app.reader.as_ref().map(|d| d.path.clone()) {
        Some(path) => {
            app.tap("close-doc");
            path
        }
        None => {
            let path = opened(app).pop().expect("the viewer has it");
            assert!(!path.ends_with(".md"), "markdown went to the phone's viewer: {path}");
            path
        }
    }
}

fn run(name: &str, over_relay: bool) {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    let bin = std::fs::canonicalize(bin).unwrap().display().to_string();
    let relay = over_relay.then(Relay::start);
    let log = format!("/tmp/ma-files-{}-{name}.log", std::process::id());
    let _ = std::fs::remove_file(&log);
    let mac = Mac::start(name, &bin, relay.as_ref().map(|r| r.url.as_str()), &[("FAKE_LOG", &log)]);
    let mut app = start(name);
    app.rt.app.relay_only = over_relay;
    app.rt.app.relay = relay.as_ref().map(|r| r.url.clone());
    app.until("the hub sees the daemon", |_| mac.admin(json!({"t": "admin", "cmd": "status"})).is_some_and(|s| s["masters"] == 1));
    let pairing = mac.admin(json!({"t": "admin", "cmd": "pair", "mode": "control"})).unwrap()["pairing"]["url"].as_str().unwrap().to_string();
    if let Some(r) = &relay {
        app.until("the relay has the code's key", |_| std::fs::read_to_string(&r.tap).is_ok_and(|t| t.contains(r#"\"pair\":\""#)));
    }
    app.cmd(&format!("plugin qr set {}", json!({ "text": pairing })));
    app.tap("pair");
    app.until("paired, with the daemon's master", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.first().is_some_and(|w| w.panes.iter().any(|p| p.chat))));
    assert_eq!(app.rt.app.macs[0].via.as_deref() == Some("relay"), over_relay, "{:?}", app.rt.app.macs[0].via);
    let m = &app.rt.app.macs[0];
    let limits = m.saved.masters[0].files.clone().expect("this Mac takes files");
    assert_eq!((limits.max, limits.relay_max), (100 << 20, 50 << 20));
    let key = Key::new(&m.saved.id, &m.saved.masters[0].id, m.saved.masters[0].master_pane);
    app.chat(&key);
    app.until("the chat loads", |a| a.rt.app.chats.get(&key).is_some_and(|c| c.items.iter().any(|e| e.text == "Hello")));

    // ---- the phone sends a video -------------------------------------------------------------------------------------------------
    app.cmd(&format!("focus composer:{}/{}/{}", key.mac, key.master, key.pane));
    app.cmd("type Watch this recording");
    app.tap("add");
    app.tap("add-file");
    app.until("the file is attached", |a| a.rt.app.attached.len() == 1);
    app.tap("send");
    let mut said = None;
    app.until("claude has the message", |_| {
        said = typed(&log);
        said.is_some()
    });
    let said = said.unwrap();
    let path = said.lines().find(|l| l.ends_with(".clip.mp4")).unwrap_or_else(|| panic!("no path in {said:?}")).trim().to_string();
    assert!(said.starts_with("Watch this recording"), "{said:?}");
    let want: Vec<u8> = (0..FAKE_FILE).map(|i| (i % 251) as u8).collect();
    assert_eq!(std::fs::read(&path).expect("claude can read the file"), want, "every piece, in order: {path}");
    app.until("the chat lists the video under the message", |a| a.rt.app.outbox.is_empty() && !cards(a, &key, "user").is_empty());
    assert_eq!((cards(&app, &key, "user")[0].3.as_str(), cards(&app, &key, "user")[0].4.as_str()), ("clip.mp4", "video"));
    assert!(app.see().contains("Watch this recording") && !app.see().contains(&path), "{}", app.see());

    // ---- claude shows files back ---------------------------------------------------------------------------------------------------
    let cwd = mac.dir.join("work");
    std::fs::write(cwd.join("demo.mp4"), &want).unwrap();
    std::fs::write(cwd.join("report.pdf"), b"%PDF-1.4 made up").unwrap();
    std::fs::write(cwd.join("notes.md"), "# Notes\nLine two\n").unwrap();
    std::fs::write(cwd.join("logs.zip"), b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0").unwrap();
    let mut t = std::fs::OpenOptions::new().append(true).open(mac.dir.join("t.jsonl")).unwrap();
    let answer = "Here they are: [the demo](demo.mp4), [report](report.pdf), [notes](notes.md) and [logs](logs.zip).";
    writeln!(t, "{}", json!({"type": "assistant", "cwd": cwd, "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": answer}]}})).unwrap();
    app.until("four cards under the answer", |a| cards(a, &key, "assistant").len() == 4);
    let shown = cards(&app, &key, "assistant");
    assert_eq!(shown.iter().map(|c| c.4.as_str()).collect::<Vec<_>>(), ["video", "pdf", "text", "zip"]);
    for (o, i, id, name, _) in &shown {
        let got = fetch(&mut app, &format!("open-file:{o}:{i}:{id}"));
        assert!(got.ends_with(name.as_str()), "{got}");
        assert_eq!(std::fs::read(&got).unwrap(), std::fs::read(cwd.join(name)).unwrap(), "{name}");
    }

    // the link line show_picture gives back: the same file, drawn the same way
    let linked = format!("file://{}", cwd.join("notes.md").display());
    let answer = format!("Shown: [the notes again]({linked})");
    writeln!(t, "{}", json!({"type": "assistant", "cwd": cwd, "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": answer}]}})).unwrap();
    app.until("the link is in the chat", |a| a.see().contains(&format!("link:{linked}")));
    assert!(fetch(&mut app, &format!("link:{linked}")).ends_with("notes.md"));

    // ---- paths the answer only writes: no card, a tap asks the Mac for the file -----------------------------------------------------
    let report = ".local/reports/games-analytics-plan-2026-12-30.md";
    std::fs::create_dir_all(cwd.join(".local/reports")).unwrap();
    std::fs::write(cwd.join(report), "# Plan\n").unwrap();
    std::fs::write(cwd.join(".env"), "A=1\n").unwrap();
    std::fs::write(cwd.join("credentials.json"), "{}").unwrap();
    let absolute = cwd.join("notes.md").display().to_string();
    let answer = format!("Chi tiết: `{report}`. Also {absolute} and `config/.env`, `credentials.json`, `gone.md`.");
    writeln!(t, "{}", json!({"type": "assistant", "cwd": cwd, "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": answer}]}})).unwrap();
    app.until("the answer is in the chat", |a| a.rt.app.chats.get(&key).is_some_and(|c| c.items.iter().any(|e| e.text.starts_with("Chi tiết"))));
    assert!(app.see().contains(&format!("link:{report}")), "{}", app.see());
    let got = fetch(&mut app, &format!("link:{report}"));
    assert_eq!(std::fs::read_to_string(&got).unwrap(), "# Plan\n");
    assert!(fetch(&mut app, &format!("link:{absolute}")).ends_with("notes.md"));
    let before = app.rt.plugin::<Photos>().unwrap().opened.len();
    // refused, and not there: each says so, nothing is opened
    std::fs::create_dir_all(cwd.join("config")).unwrap();
    std::fs::write(cwd.join("config/.env"), "A=1\n").unwrap();
    for (path, why) in [("config/.env", "does not send that file"), ("credentials.json", "does not send that file"), ("gone.md", "not on the Mac")] {
        app.tap(&format!("link:{path}"));
        app.until(why, |a| a.rt.app.download.is_none() && a.see().contains(why));
    }
    assert!(app.rt.app.reader.is_none() && app.rt.plugin::<Photos>().unwrap().opened.len() == before);
    let _ = std::fs::remove_file(&log);
}

#[test]
fn a_video_reaches_claude_and_its_files_open_on_the_mac_s_network() {
    run("files-lan", false);
}

#[test]
fn a_video_reaches_claude_and_its_files_open_through_the_relay() {
    run("files-relay", true);
}
