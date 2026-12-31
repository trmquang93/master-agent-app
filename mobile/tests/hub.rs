//! The app against a real hub over a real socket: `master-agent hub demo`, with a HOME and folders of its own.
//!
//! `MA_HUB_BIN=../target/debug/master-agent cargo test --test hub`; without it the test says so and passes.
mod common;
use common::{start, App};
use ma_mobile::{Action, Key, Net, Screen};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

struct Hub {
    child: Child,
    url: String,
    home: std::path::PathBuf,
}

impl Hub {
    fn start(bin: &str) -> Hub {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let home = std::env::temp_dir().join(format!("ma-mobile-hubhome-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        // nothing of the person's: no HOME, socket or state of theirs can be reached from here
        let mut child = Command::new(bin)
            .args(["hub", "demo", "--listen", &format!("127.0.0.1:{port}")])
            .env_clear()
            .env("HOME", &home)
            .env("MASTER_AGENT_HUB_DIR", home.join("hub"))
            .env("MASTER_AGENT_NO_UPDATE", "1")
            // an address nothing listens on: enough for the welcome to name a relay, so that the app asks about notifications
            .env("MASTER_AGENT_RELAY", "http://127.0.0.1:9")
            .stdout(Stdio::piped())
            .spawn()
            .expect("cannot start the hub");
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let url = lines.map_while(Result::ok).find(|l| l.starts_with("masteragent://")).expect("no pairing URL");
        Hub { child, url, home }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        // SIGTERM, so that the demo removes its own folder
        let _ = Command::new("kill").arg(self.child.id().to_string()).status();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn key(app: &App, name: &str) -> Key {
    let mac = &app.rt.app.macs[0];
    let w = mac.saved.masters.iter().find(|w| w.id == "shop" || w.name == "shop-app").expect("shop-app");
    let p = w.panes.iter().find(|p| p.name == name).expect(name);
    Key::new(&mac.saved.id, &w.id, p.pane)
}

#[test]
fn pair_read_answer_and_send_over_a_real_hub() {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    let hub = Hub::start(&std::fs::canonicalize(bin).unwrap().display().to_string());
    let mut app = start("hub");
    app.rt.app.relay = Some("http://127.0.0.1:9".into());
    app.cmd(&format!("plugin qr set {}", serde_json::json!({"text": hub.url})));
    app.tap("pair");
    app.until("the Mac is paired and says its windows", |a| {
        a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.len() == 3)
    });
    assert!(matches!(app.rt.app.nav.top(), Screen::Paired(_)), "{}", app.see());
    assert_eq!(app.rt.app.macs[0].saved.name, "Demo Mac");
    assert!(app.rt.app.macs[0].can_control());
    // "Open" asks about notifications, once, when the Mac can send them
    app.tap(&format!("open-paired:{}", app.rt.app.macs[0].saved.id));
    assert!(matches!(app.rt.app.nav.top(), Screen::Consent), "{}", app.see());
    app.tap("consent:false");
    assert!(matches!(app.rt.app.nav.top(), Screen::Home), "{}", app.see());

    // the ring of the master on screen: its Mac's read of the account's limits
    let shop = key(&app, "publish-build");
    app.act(Action::OpenMaster(shop.mac.clone(), shop.master.clone()));
    app.until("the ring has the session's percent", |a| a.see().contains("Usage: 86% of the current session used"));
    app.tap(&format!("usage:{}/{}", shop.mac, shop.master));
    let seen = app.see();
    assert!(seen.contains("alex@example.com") && seen.contains("Weekly limits") && seen.contains("14% used"), "{seen}");
    app.tap("close");
    app.tap("back");

    // a question, answered: the worker goes on
    let publish = key(&app, "publish-build");
    app.chat(&publish);
    app.until("the chat loads", |a| a.rt.app.chats.get(&publish).is_some_and(|c| !c.items.is_empty()));
    assert!(app.ask_of(&publish).is_some());
    app.answer(&publish, 0);
    app.until("the question goes away", |a| a.ask_of(&publish).is_none());

    // one that changed under the finger: refused, said, and nothing sent
    let migrate = key(&app, "schema-migrate");
    app.chat(&migrate);
    let first = app.ask_of(&migrate).unwrap();
    app.answer(&migrate, 0);
    app.until("the refusal and the new question", |a| a.rt.app.chats.get(&migrate).is_some_and(|c| c.stale) && a.ask_of(&migrate).is_some_and(|id| id != first));
    app.answer(&migrate, 0);
    app.until("the new question is answered", |a| a.ask_of(&migrate).is_none());

    // a message and its reply
    let tests = key(&app, "checkout-tests");
    app.chat(&tests);
    app.until("the chat loads", |a| a.rt.app.chats.get(&tests).is_some_and(|c| !c.items.is_empty()));
    app.cmd(&format!("focus composer:{}/{}/{}", tests.mac, tests.master, tests.pane));
    app.cmd("type Chạy lại toàn bộ test");
    // with a picture from the picker, which goes along and leaves the composer
    app.tap("add");
    app.tap("photo");
    app.until("the picture is attached", |a| a.rt.app.photos.len() == 1);
    app.tap("send");
    // at once: gone from the box, and in the chat before the Mac has answered
    assert!(!app.rt.app.drafts.contains_key(&tests) && app.rt.app.photos.is_empty());
    assert!(app.see().contains("Chạy lại toàn bộ test"), "{}", app.see());
    app.until("the message is in the chat's transcript and no longer on its way", |a| {
        a.rt.app.outbox.is_empty() && a.rt.app.chats[&tests].items.iter().any(|e| e.k == "user" && e.text == "Chạy lại toàn bộ test")
    });

    // the commands come from the Mac
    app.tap("add");
    app.tap("commands");
    app.until("the command list", |a| a.see().contains("pick:0"));

    // the model pill: what the pane is on, the account's models, and another for this session
    app.act(Action::CloseSheet);
    app.rt.app.drafts.remove(&tests);
    let on = |a: &App, key: &Key| a.rt.app.pane(key).and_then(|(_, _, p)| p.model.clone()).map(|m| (m.name, m.effort.unwrap_or_default()));
    app.until("the pane says its model", |a| on(a, &tests).is_some());
    assert!(app.see().contains(&format!("models:{}/{}/{}", tests.mac, tests.master, tests.pane)), "{}", app.see());
    app.tap(&format!("models:{}/{}/{}", tests.mac, tests.master, tests.pane));
    app.until("the models of the account", |a| a.see().contains("use-model"));
    app.tap("model:0");
    app.tap("effort:max");
    app.tap("use-model");
    app.until("the Mac has changed it", |a| on(a, &tests) == Some(("Opus 5.6".into(), "max".into())) && a.rt.app.switching.is_none());

    // a new launch of the app reconnects with what it kept (the key stays in the Keychain's stand-in: the same run)
    app.act(Action::Retry(publish.mac.clone()));
    app.until("back online", |a| a.rt.app.macs[0].net == Net::Online);

    // the Mac goes away: what it last said stays on screen, and nothing can be sent
    app.act(Action::Back);
    let mac = publish.mac.clone();
    while app.rt.app.nav.can_pop() {
        app.act(Action::Back);
    }
    app.act(Action::OpenMaster(mac.clone(), publish.master.clone()));
    drop(hub);
    app.until("the Mac is said to be away", |a| a.see().contains("is not answering"));
    app.act(Action::Workers(mac, publish.master.clone()));
    app.until("the Workers list keeps what it last said", |a| a.see().contains("publish-build"));
    assert!(app.see().contains("Try now"), "{}", app.see());
}

/// Somebody else at one of the Mac's addresses: a WebSocket that answers every hello with an unsealed "denied".
fn rogue(at: &str) {
    let l = std::net::TcpListener::bind(at).unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let Ok(mut ws) = tungstenite::accept(s) else { continue };
            let _ = ws.send(tungstenite::Message::text(r#"{"t":"hub","proto":[1,1],"nonce":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="}"#));
            let _ = ws.read();
            let _ = ws.send(tungstenite::Message::text(r#"{"t":"denied","reason":"unpaired"}"#));
            let _ = ws.read();
        }
    });
}

fn hub_bin() -> Option<String> {
    let bin = std::env::var("MA_HUB_BIN").ok().map(|b| std::fs::canonicalize(b).unwrap().display().to_string());
    if bin.is_none() {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
    }
    bin
}

fn paired(name: &str, url: &str) -> App {
    let mut app = start(name);
    app.rt.app.relay = Some("http://127.0.0.1:9".into());
    app.cmd(&format!("plugin qr set {}", serde_json::json!({ "text": url })));
    app.tap("pair");
    app.until("paired", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.len() == 3));
    app
}

#[test]
fn a_stranger_at_the_address_does_not_cost_the_phone_its_key() {
    let Some(bin) = hub_bin() else { return };
    let mut hub = Hub::start(&bin);
    let port = hub.url.split("p=").nth(1).unwrap().split('&').next().unwrap().to_string();
    // the stranger holds the first address of the code: pairing goes on to the next
    rogue(&format!("[::1]:{port}"));
    let mut app = paired("rogue", &hub.url.replace("a=127.0.0.1", "a=::1,127.0.0.1"));
    let mac = app.rt.app.macs[0].saved.id.clone();
    // the Mac leaves; the stranger now answers where it was
    let _ = hub.child.kill();
    let _ = hub.child.wait();
    rogue(&format!("127.0.0.1:{port}"));
    app.until("the phone hears the refusal", |a| {
        a.act(Action::Retry(mac.clone()));
        a.rt.app.macs[0].refused || a.rt.app.macs[0].net == Net::Unpaired
    });
    assert_ne!(app.rt.app.macs[0].net, Net::Unpaired, "one unsealed line unpaired the phone");
    assert_eq!(app.rt.plugin::<rustcanvas_plugin_secure::Secure>().map(|s| rustcanvas::Plugin::state(s)["items"].clone()), Some(serde_json::json!(6)), "the device key, the index, the push keys and preferences, and what the widget reads");
}

#[test]
fn the_demo_never_touches_a_real_pairing() {
    use rustcanvas::Plugin;
    use rustcanvas_plugin_secure::Secure;
    let Some(bin) = hub_bin() else { return };
    let hub = Hub::start(&bin);
    let mut app = paired("demo-beside", &hub.url);
    app.tap(&format!("open-paired:{}", app.rt.app.macs[0].saved.id));
    app.tap("consent:false");
    let id = app.rt.app.macs[0].saved.id.clone();
    let keys = app.rt.app.push_keys();
    assert_eq!(keys.len(), 1);
    let kept = app.rt.plugin::<Secure>().unwrap().state();

    app.cmd("plugin qr set {\"text\":\"masteragent://demo\"}");
    app.tap("pair");
    assert!(app.rt.app.sample_on(), "{}", app.see());
    // what a reviewer can do in the demo: a switch, forgetting a demo Mac, answering
    app.act(Action::Toggle(ma_mobile::Switch::NotifyMaster));
    app.act(Action::Forget("sample-mini".into()));
    app.act(Action::Confirm);
    let publish = Key::new("sample-mbp", "shop", 2);
    app.chat(&publish);
    app.answer(&publish, 0);
    assert_eq!(app.rt.app.push_keys(), keys, "the demo changed what the phone keeps");
    assert_eq!(app.rt.plugin::<Secure>().unwrap().state(), kept);

    app.act(Action::LeaveSample);
    assert_eq!(app.rt.app.macs.len(), 1);
    assert_eq!(app.rt.app.macs[0].saved.id, id);
    app.until("the real Mac is back", |a| a.rt.app.macs[0].net == Net::Online);
}

#[test]
fn a_second_tap_sends_nothing_while_the_first_answer_is_on_its_way() {
    let Some(bin) = hub_bin() else { return };
    let hub = Hub::start(&bin);
    let mut app = paired("twice", &hub.url);
    app.tap(&format!("open-paired:{}", app.rt.app.macs[0].saved.id));
    app.tap("consent:false");
    let publish = key(&app, "publish-build");
    app.chat(&publish);
    let ask = app.ask_of(&publish).unwrap();
    // the Mac is slow: nothing answers until it goes on
    let stop = |sig: &str| assert!(Command::new("kill").args([sig, &hub.child.id().to_string()]).status().unwrap().success());
    stop("-STOP");
    app.answer(&publish, 0);
    let seen = app.see();
    stop("-CONT");
    assert!(!seen.contains(&format!("answer:0:{ask}")), "the buttons stay live: {seen}");
    app.until("the question goes away", |a| a.ask_of(&publish).is_none());
}

#[test]
fn a_new_install_drops_the_keys_an_older_one_left_in_the_keychain() {
    use rustcanvas::Plugin;
    use rustcanvas_plugin_secure::Secure;
    let Some(bin) = hub_bin() else { return };
    let hub = Hub::start(&bin);
    let mut old = paired("old-install", &hub.url);
    let keychain = std::mem::take(old.rt.plugin::<Secure>().unwrap());
    assert!(keychain.state()["items"].as_u64().unwrap() >= 1);
    // deleted and installed again: the app's files are gone, the Keychain is not
    let dir = std::env::temp_dir().join(format!("ma-mobile-test-new-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut rt = rustcanvas::Runtime::<ma_mobile::Phone>::new(dir.to_str().unwrap());
    *rt.plugin::<Secure>().unwrap() = keychain;
    let mut app = App { rt, dir };
    app.until("the old keys are gone", |a| a.rt.plugin::<Secure>().unwrap().state()["items"] == 0);
}

/// The rules the app last handed to the notification centre, as (Mac, what stays); None: nothing new since the last look.
fn tidied(app: &mut App) -> Option<Vec<(String, Vec<String>)>> {
    let out: serde_json::Value = serde_json::from_str(&app.cmd("plugin notes calls")).unwrap();
    let call = out.pointer("/calls").or_else(|| out.pointer("/result/calls"))?.as_array()?.last()?.clone();
    let text = |v: &serde_json::Value| v.as_str().unwrap().to_string();
    Some(call["rules"].as_array().unwrap().iter().map(|r| (text(&r["mac"]), r["keep"].as_array().unwrap().iter().map(text).collect())).collect())
}

/// A finished turn: its notification stays until that chat is read, and a tap on it opens the chat at the newest reply.
#[test]
fn a_finished_turn_stays_until_its_chat_is_read_and_its_notification_opens_at_the_end() {
    let Some(bin) = hub_bin() else { return };
    let hub = Hub::start(&bin);
    let mut app = paired("stopped", &hub.url);
    app.tap(&format!("open-paired:{}", app.rt.app.macs[0].saved.id));
    app.tap("consent:false");
    let mac = app.rt.app.macs[0].saved.id.clone();
    let master = Key::new(&mac, "levels", 1);
    let stop = |a: &App| a.rt.app.pane(&master).and_then(|(_, _, p)| p.stop.clone());

    // a chat long enough to scroll, left scrolled up
    app.rt.resize(393.0, 420.0, rustcanvas::Insets { top: 59.0, left: 0.0, bottom: 34.0, right: 0.0 });
    let list = format!("chat:{}/{}/{}", master.mac, master.master, master.pane);
    let at_end = |a: &mut App| {
        let max = a.rt.frame().scrolls.iter().find(|s| s.id == list).map_or(-1.0, |s| s.max_offset());
        (max, a.rt.scroll_offset(&list))
    };
    app.chat(&master);
    app.until("the chat loads", |a| a.rt.app.chats.get(&master).is_some_and(|c| !c.items.is_empty()));
    for n in 0..3 {
        app.cmd(&format!("focus composer:{}/{}/{}", master.mac, master.master, master.pane));
        app.cmd(&format!("type round {n}"));
        app.tap("send");
        app.until("sent", |a| a.rt.app.outbox.is_empty());
        app.until("the turn runs", |a| a.rt.app.pane(&master).is_some_and(|(_, _, p)| p.ui == "busy"));
        app.until("the turn ends", |a| a.rt.app.pane(&master).is_some_and(|(_, _, p)| p.ui == "idle"));
    }
    app.rt.scroll_to(&list, 0.0);
    app.settle();
    assert!(at_end(&mut app).0 > 0.0, "the chat scrolls: {:?}", at_end(&mut app));
    app.act(Action::Back);
    tidied(&mut app);

    app.until("the Mac says the turn is over", |a| stop(a).is_some());
    let kept = format!("{}:{}:{}", master.master, master.pane, stop(&app).unwrap());
    let keep = tidied(&mut app).expect("something new to keep").remove(0).1;
    assert!(keep.contains(&kept), "not read yet: {keep:?}");

    app.cmd(&format!("plugin push opened {}", serde_json::json!({"data": {"mac": mac, "master": "levels", "pane": 1}})));
    assert!(matches!(app.rt.app.nav.top(), Screen::Chat(k) if *k == master), "{}", app.see());
    let (max, offset) = at_end(&mut app);
    assert!(max > 0.0 && (max - offset).abs() < 1.0, "at the newest: {offset} of {max}");
    let keep = tidied(&mut app).expect("the chat is being read").remove(0).1;
    assert!(!keep.contains(&kept), "read: {keep:?}");
}

#[test]
fn notifications_that_are_over_or_being_read_are_removed() {
    let Some(bin) = hub_bin() else { return };
    let hub = Hub::start(&bin);
    let mut app = paired("tidy", &hub.url);
    app.tap(&format!("open-paired:{}", app.rt.app.macs[0].saved.id));
    app.tap("consent:false");
    let publish = key(&app, "publish-build");
    let mac = publish.mac.clone();
    let named = |k: &Key, ask: &str| format!("{}:{}:{ask}", k.master, k.pane);
    let ask = app.ask_of(&publish).unwrap();

    app.cmd("plugin lifecycle Background");
    tidied(&mut app);
    app.cmd("plugin lifecycle Foreground");
    let mut last = None;
    app.until("the app opened: what waits stays", |a| {
        last = tidied(a).or(last.take());
        last.as_ref().is_some_and(|r| r.len() == 1 && r[0].1.contains(&named(&publish, &ask)))
    });
    let waiting = last.unwrap()[0].1.len();

    // being read: its notification goes, the others stay
    app.chat(&publish);
    let keep = tidied(&mut app).expect("the pane was opened").remove(0).1;
    assert!(!keep.contains(&named(&publish, &ask)) && keep.len() == waiting - 1, "{keep:?}");

    // answered: it does not come back when the pane is left
    app.until("the chat loads", |a| a.rt.app.chats.get(&publish).is_some_and(|c| !c.items.is_empty()));
    app.answer(&publish, 0);
    app.until("the question goes away", |a| a.ask_of(&publish).is_none());
    app.act(Action::Back);
    let keep = tidied(&mut app).map(|mut r| r.remove(0).1);
    assert!(keep.as_ref().is_none_or(|k| !k.iter().any(|k| k.ends_with(&ask))), "{keep:?}");

    // unpaired: everything that Mac announced goes
    app.act(Action::Forget(mac.clone()));
    app.act(Action::Confirm);
    assert_eq!(tidied(&mut app), Some(vec![(mac, vec![])]));
}
