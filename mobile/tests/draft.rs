//! The phone sends while the Mac's input box holds a half-typed line and claude is working: a real hub and daemon with the fake claude,
//! on an iPhone and on an Android phone. `MA_HUB_BIN=../target/debug/master-agent cargo test --test draft`; without it the test passes and
//! says so. `MA_SHOTS=<dir>` keeps a picture of each screen.
mod common;
use base64::Engine as _;
use common::{mac::Mac, start, App};
use ma_mobile::{Key, Net, Sheet};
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

    // one the draft cannot be kept around: the person has a prompt stashed already. The app warns; Cancel changes nothing
    typed(&mac, &bin, key.pane, "\x13");
    typed(&mac, &bin, key.pane, "a newer line");
    app.until("a stash and a line", |_| draft(&mac, &bin, key.pane));
    send(&mut app, &key, "one more thing");
    let warned = |a: &mut App, why: &str| {
        let words_back = a.rt.app.drafts.get(&key).is_some_and(|d| d == "one more thing");
        words_back && matches!(&a.rt.app.sheet, Some(Sheet::Confirm { body, .. }) if body.contains(why) && body.contains("deletes what is typed there"))
    };
    app.until("the warning, with why", |a| warned(a, "another text is already stashed there"));
    shot(&mut app, &format!("{name}-2-warning"));
    app.tap("close");
    assert!(app.rt.app.sheet.is_none());
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("one more thing"), "the words stay in the app");
    assert_eq!(said(&mac).len(), 3, "nothing more reached claude");
    assert!(draft(&mac, &bin, key.pane), "the Mac's line is where it was");

    // warned again, and the Mac's box changes before the yes: nothing is deleted, the sender is asked anew
    app.tap("send");
    app.until("the warning again", |a| warned(a, "another text is already stashed there"));
    typed(&mac, &bin, key.pane, " and more");
    std::thread::sleep(std::time::Duration::from_millis(400));
    app.tap("confirm");
    app.until("a stale yes is refused", |a| warned(a, "changed since you were warned"));
    shot(&mut app, &format!("{name}-3-changed-since"));
    assert_eq!(said(&mac).len(), 3, "nothing more reached claude");
    assert!(draft(&mac, &bin, key.pane));

    // yes: the message goes alone, the line is gone, the stash of before comes back
    app.tap("confirm");
    app.until("the message is in claude", |_| said(&mac).len() == 4);
    assert_eq!(said(&mac)[3], "one more thing", "alone: nothing of the Mac's line in it");
    app.until("the Mac has answered", |a| a.rt.app.outbox.iter().all(|o| format!("{:?}", o.state) != "Sending"));
    assert!(!app.rt.app.drafts.contains_key(&key));
    shot(&mut app, &format!("{name}-4-sent"));

    // a message with a file meets the same warning after its upload; the yes goes with the message, not with the pieces
    // (the stash of before is back in the box: put away once more, with a newer line over it)
    typed(&mac, &bin, key.pane, "\x13");
    typed(&mac, &bin, key.pane, "a third line");
    app.until("a line again", |_| draft(&mac, &bin, key.pane));
    app.tap("add");
    app.tap("add-file");
    app.until("the file is attached", |a| a.rt.app.attached.len() == 1);
    send(&mut app, &key, "one more thing");
    app.until("the warning for the file", |a| warned(a, "another text is already stashed there"));
    assert_eq!(app.rt.app.attached.len(), 1, "the file is back with the words");
    app.tap("confirm");
    app.until("the file's message is in claude", |_| said(&mac).len() == 5);
    let last = said(&mac).remove(4);
    assert!(last.starts_with("one more thing") && last.contains("clip.mp4"), "{last}");
}

#[test]
fn an_iphone_goes_on_sending_around_the_macs_draft() {
    run("ios-draft", false);
}

#[test]
fn an_android_phone_goes_on_sending_around_the_macs_draft() {
    run("android-draft", true);
}
