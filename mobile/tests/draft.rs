//! The phone sends while the Mac's input box holds a half-typed line and claude is working: a real hub and daemon with the fake claude,
//! on an iPhone and on an Android phone. `MA_HUB_BIN=../target/debug/master-agent cargo test --test draft`; without it the test passes and
//! says so. `MA_SHOTS=<dir>` keeps a picture of each screen.
mod common;
use base64::Engine as _;
use common::{mac::Mac, start, App};
use ma_mobile::{Key, Net};
use serde_json::{json, Value};

fn typed(mac: &Mac, bin: &str, pane: u64, keys: &str) {
    let data = base64::engine::general_purpose::STANDARD.encode(keys);
    mac.ctl(bin, json!({"op": "input", "pane": pane, "data": data}));
}

fn draft(mac: &Mac, bin: &str, pane: u64) -> bool {
    mac.ctl(bin, json!({"op": "state", "pane": pane}))["draft"] == true
}

/// What the fake claude was given, each submit one entry.
fn said(mac: &Mac) -> Vec<String> {
    let log = std::fs::read_to_string(mac.dir.join("work/said.jsonl")).unwrap_or_default();
    log.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter_map(|v| v["text"].as_str().map(String::from)).collect()
}

fn send(app: &mut App, key: &Key, text: &str) {
    app.cmd(&format!("focus composer:{}/{}/{}", key.mac, key.master, key.pane));
    app.cmd(&format!("type {text}"));
    app.tap("send");
}

fn shot(app: &mut App, name: &str) {
    if let Ok(dir) = std::env::var("MA_SHOTS") {
        let out = app.cmd(&format!("screenshot {dir}/{name}.png 2"));
        assert!(!out.contains("\"ok\":false"), "{out}");
    }
}

fn run(name: &str, android: bool) {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    let bin = std::fs::canonicalize(bin).unwrap().display().to_string();
    let mac = Mac::start(name, &bin, None, &[("FAKE_WORK_S", "60"), ("FAKE_LOG", "said.jsonl")]);
    let mut app = start(name);
    app.rt.app.android = android;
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
    app.chat(&key);
    app.until("the chat loads", |a| a.rt.app.chats.get(&key).is_some_and(|c| c.items.iter().any(|e| e.text == "Hello")));

    // half a line typed at the Mac, then the phone sends, and goes on sending while claude works on it
    typed(&mac, &bin, key.pane, "half a thought");
    app.until("the Mac's box holds it", |_| draft(&mac, &bin, key.pane));
    for (n, text) in ["start the tests", "also check the cart", "and tell me the result"].into_iter().enumerate() {
        send(&mut app, &key, text);
        app.until("the message is in claude", |_| said(&mac).len() == n + 1);
        app.until("the draft is back", |_| draft(&mac, &bin, key.pane));
    }
    assert_eq!(said(&mac), ["start the tests", "also check the cart", "and tell me the result"], "in order, whole, without the draft");
    app.until("the Mac has answered each", |a| a.rt.app.outbox.iter().all(|o| format!("{:?}", o.state) != "Sending"));
    assert!(!app.rt.app.drafts.contains_key(&key), "no message is held back in the app");
    shot(&mut app, &format!("{name}-1-sent-while-working"));

    // one that cannot go: the person has a prompt stashed already. The app says why and keeps the words
    typed(&mac, &bin, key.pane, "\x13");
    typed(&mac, &bin, key.pane, "a newer line");
    app.until("a stash and a line", |_| draft(&mac, &bin, key.pane));
    send(&mut app, &key, "one more thing");
    app.until("the words are back in the app's box, and why is on screen", |a| {
        let back = a.rt.app.drafts.get(&key).is_some_and(|d| d == "one more thing");
        let why = a.rt.app.toast.as_ref().is_some_and(|(t, _)| t == "Text is typed on the Mac: nothing was sent. Send or clear it there.");
        if back && why {
            // the toast goes in a few seconds of the app's clock, which a screenshot moves on: held for the picture
            if let Some(t) = &mut a.rt.app.toast {
                t.1 = u64::MAX;
            }
            shot(a, &format!("{name}-2-cannot-send"));
        }
        back && why
    });
    assert_eq!(said(&mac).len(), 3, "nothing more reached claude");
}

#[test]
fn an_iphone_goes_on_sending_around_the_macs_draft() {
    run("ios-draft", false);
}

#[test]
fn an_android_phone_goes_on_sending_around_the_macs_draft() {
    run("android-draft", true);
}
