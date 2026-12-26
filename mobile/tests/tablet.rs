//! A wide screen: the chat beside a waiting question is shown without being picked, so it loads and follows what is said as a picked one
//! does.
//!
//! The second test runs a real hub and daemon: `MA_HUB_BIN=../target/debug/master-agent cargo test --test tablet`; without it it says so
//! and passes.
mod common;
use common::mac::Mac;
use common::{start_sized, App};
use ma_mobile::{Action, Key, Net, Screen};
use serde_json::json;
use std::io::Write;

/// An iPad on its side.
fn tablet(name: &str) -> App {
    start_sized(name, 1180.0, 820.0)
}

#[test]
fn the_chat_beside_a_waiting_question_loads_without_a_tap() {
    let mut app = tablet("tablet-sample");
    app.tap("sample");
    assert!(!matches!(app.rt.app.nav.top(), Screen::Chat(_)), "no chat was picked");
    let key = app.rt.app.asks().first().expect("the sample asks").0.clone();
    assert!(app.rt.app.chats.get(&key).is_some_and(|c| !c.items.is_empty()), "nothing of {key:?} was loaded:\n{}", app.see());
}

#[test]
fn the_chat_beside_a_waiting_question_follows_what_is_said() {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    let mac = Mac::start("tablet", &std::fs::canonicalize(bin).unwrap().display().to_string(), None, &[("FAKE_MODE", "permission"), ("FAKE_LOG", "said.jsonl")]);
    let mut app = tablet("tablet-hub");
    // a locked session is opened by a tap on Unlock, which also picks it
    app.rt.app.settings.face_id = false;
    app.until("the hub sees the daemon", |_| mac.admin(json!({"t": "admin", "cmd": "status"})).is_some_and(|s| s["masters"] == 1));
    let pairing = mac.admin(json!({"t": "admin", "cmd": "pair", "mode": "control"})).unwrap()["pairing"]["url"].as_str().unwrap().to_string();
    app.cmd(&format!("plugin qr set {}", json!({ "text": pairing })));
    app.tap("pair");
    app.until("paired, with the daemon's master", |a| {
        a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.first().is_some_and(|w| w.panes.iter().any(|p| p.chat)))
    });
    app.tap(&format!("open-paired:{}", app.rt.app.macs[0].saved.id));
    let m = &app.rt.app.macs[0];
    let key = Key::new(&m.saved.id, &m.saved.masters[0].id, m.saved.masters[0].master_pane);

    // a message makes the fake claude ask; then back to where no chat is picked
    app.chat(&key);
    app.until("the chat loads", |a| a.rt.app.chats.get(&key).is_some_and(|c| c.items.iter().any(|e| e.text == "Hello")));
    app.cmd(&format!("focus composer:{}/{}/{}", key.mac, key.master, key.pane));
    app.cmd("type run it");
    app.tap("send");
    app.until("the question", |a| a.ask_of(&key).is_some());
    app.act(Action::Back);
    assert!(!matches!(app.rt.app.nav.top(), Screen::Chat(_)));

    let said = json!({"type": "assistant", "cwd": mac.dir.join("work"), "message": {"content": [{"type": "text", "text": "Said while it waits"}]}});
    writeln!(std::fs::OpenOptions::new().append(true).open(mac.dir.join("t.jsonl")).unwrap(), "{said}").unwrap();
    let shown = |a: &App| a.rt.app.chats.get(&key).is_some_and(|c| c.items.iter().any(|e| e.text == "Said while it waits"));
    app.until("what was said, beside the question", |a| shown(a));
    let drawn: Vec<String> = app.rt.frame().cmds.iter().filter_map(|c| match c {
        rustcanvas::DrawCmd::Text { text, .. } => Some(text.clone()),
        _ => None,
    }).collect();
    assert!(drawn.join(" ").contains("Said while it waits"), "{drawn:?}");
    // and its answers are taken from there
    app.answer(&key, 1);
    app.until("the question is answered", |a| a.ask_of(&key).is_none());
}
