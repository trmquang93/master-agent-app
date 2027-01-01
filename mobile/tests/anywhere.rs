//! Remote access: the app against a real hub and the real relay code on 127.0.0.1 (relay/test/local.mjs, which needs `node`). The relay asks
//! for a pass and takes any transaction: the App Store's part is played by `plugin remote state`.
//!
//! `MA_HUB_BIN=../target/debug/master-agent cargo test --test anywhere`; without it each test says so and passes.
mod common;
use base64::Engine as _;
use common::mac::Mac;
use common::{start, App};
use ma_mobile::{Fail, Net, Screen};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

struct Relay {
    child: Child,
    tap: std::path::PathBuf,
    /// closing it ends the relay
    _stdin: ChildStdin,
    url: String,
}

impl Relay {
    /// `tap`: where it writes down everything it is given or passes on.
    fn start(tap: &std::path::Path) -> Relay {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../relay/test/local.mjs");
        let mut child = Command::new("node").arg(script).env("MA_REQUIRE_PASS", "1").env("MA_FAKE_PASS", "1").env("MA_RELAY_TAP", tap).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("cannot start node");
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let port = lines.next().unwrap().unwrap();
        std::thread::spawn(move || lines.for_each(drop));
        let stdin = child.stdin.take().unwrap();
        Relay { child, tap: tap.to_path_buf(), _stdin: stdin, url: format!("http://127.0.0.1:{port}") }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.tap);
    }
}

/// An address the app was not built with: it keeps what it is sent and answers as a relay that wants a pass.
struct Sink {
    url: String,
    got: Arc<Mutex<Vec<String>>>,
}

impl Sink {
    fn start() -> Sink {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let got: Arc<Mutex<Vec<String>>> = Arc::default();
        let kept = got.clone();
        std::thread::spawn(move || {
            for mut c in listener.incoming().flatten() {
                let kept = kept.clone();
                std::thread::spawn(move || {
                    let mut from = BufReader::new(c.try_clone().unwrap());
                    let (mut head, mut line, mut length) = (String::new(), String::new(), 0);
                    while from.read_line(&mut line).is_ok_and(|n| n > 2) {
                        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            length = n.trim().parse().unwrap_or(0);
                        }
                        head += &line;
                        line.clear();
                    }
                    let mut body = vec![0; length];
                    let _ = from.read_exact(&mut body);
                    kept.lock().unwrap().push(head + &String::from_utf8_lossy(&body));
                    let _ = c.write_all(b"HTTP/1.1 402 Payment Required\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                });
            }
        });
        Sink { url, got }
    }

    /// What the phone sent: the hub dials its own side of a room, which ends in `/mac`.
    fn from_the_phone(&self) -> Vec<String> {
        self.got.lock().unwrap().iter().filter(|r| !r.lines().next().unwrap_or("").contains("/mac")).cloned().collect()
    }
}

struct Hub {
    child: Child,
    url: String,
    home: std::path::PathBuf,
}

impl Hub {
    fn start(bin: &str, relay: &str, name: &str) -> Hub {
        let home = std::env::temp_dir().join(format!("ma-mobile-anywhere-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mut child = Command::new(bin)
            .args(["hub", "demo", "--listen", "127.0.0.1:0"])
            .env_clear()
            .env("HOME", &home)
            .env("MASTER_AGENT_HUB_DIR", home.join("hub"))
            .env("MASTER_AGENT_NO_UPDATE", "1")
            .env("MASTER_AGENT_RELAY", relay)
            .stdout(Stdio::piped())
            .spawn()
            .expect("cannot start the hub");
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let url = lines.map_while(Result::ok).find(|l| l.starts_with("masteragent://")).expect("no pairing URL");
        assert!(url.contains("&r=") && url.contains("&m="), "the code offers no relay: {url}");
        Hub { child, url, home }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg(self.child.id().to_string()).status();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// A relay, a hub that uses it, and the app; `None` without a hub to run.
fn world(name: &str) -> Option<(Relay, Hub, App)> {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return None;
    };
    let tap = std::env::temp_dir().join(format!("ma-mobile-anywhere-{name}-{}.tap", std::process::id()));
    let _ = std::fs::remove_file(&tap);
    let relay = Relay::start(&tap);
    let hub = Hub::start(&std::fs::canonicalize(bin).unwrap().display().to_string(), &relay.url, name);
    let mut app = start(name);
    app.rt.app.relay = Some(relay.url.clone());
    Some((relay, hub, app))
}

fn scan(app: &mut App, url: &str) {
    app.cmd(&format!("plugin qr set {}", serde_json::json!({ "text": url })));
    app.tap("pair");
}

/// What the App Store answers: a subscription whose period ends `ends_in` seconds from now.
fn subscribed(app: &mut App, ends_in: i64) {
    let until = ma_mobile::now_ms() as i64 + ends_in * 1000;
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("{{\"expiresDate\":{until}}}"));
    app.cmd(&format!("plugin remote state {}", serde_json::json!({ "price": "$0.99", "trial": false, "active": true, "until": until, "renews": true, "jws": format!("e30.{payload}.sig") })));
}

fn online(app: &App, via: &str) -> bool {
    app.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.via.as_deref() == Some(via) && m.saved.masters.len() == 3)
}

/// Leaves the screens a new pairing shows.
fn home(app: &mut App) {
    let mac = app.rt.app.macs[0].saved.id.clone();
    app.tap(&format!("open-paired:{mac}"));
    if matches!(app.rt.app.nav.top(), Screen::Consent) {
        app.tap("consent:false");
    }
}

#[test]
fn away_from_the_mac_pairing_is_free_and_the_subscription_opens_the_way() {
    let Some((_relay, hub, mut app)) = world("away") else { return };
    app.rt.app.relay_only = true;
    scan(&mut app, &hub.url);
    app.until("paired through the relay, then asked for a pass", |a| a.rt.app.macs.first().is_some_and(|m| m.pass_needed));
    home(&mut app);
    let seen = app.see();
    assert!(seen.contains("away from its Wi-Fi") && seen.contains("Get remote access"), "{seen}");
    assert_eq!(app.rt.app.macs[0].via, None);

    // the sheet says both plans with the price of each period, the trial, how to stop and the two documents
    app.cmd("plugin remote calls");
    app.tap("subscribe");
    app.cmd(&format!("plugin remote state {}", serde_json::json!({ "price": "$0.99", "yearly": "$9.99", "trial": true })));
    let sheet = app.see();
    for words in ["Try 7 days free", "Monthly", "Yearly", "$0.99 /month", "$9.99 /year", "Renews every month", "Restore purchases", "Terms of Use", "Privacy Policy"] {
        assert!(sheet.contains(words), "{words} is not on the sheet: {sheet}");
    }
    // the yearly plan is chosen: the same free week, its own renewal terms are said, and the buy names it
    app.tap("plan:yearly");
    let yearly = app.see();
    assert!(yearly.contains("7 days free, then $9.99 a year.") && yearly.contains("Renews every year") && yearly.contains("Try 7 days free") && yearly.contains("time in the App Store."), "{yearly}");
    app.tap("buy");
    app.tap("restore");
    let calls = app.cmd("plugin remote calls");
    assert!(calls.contains("\"buy:yearly\"") && calls.contains("\"restore\""), "{calls}");
    // and back to monthly: its trial terms, and a plain buy
    app.tap("plan:monthly");
    let monthly = app.see();
    assert!(monthly.contains("7 days free, then $0.99 a month.") && monthly.contains("Renews every month") && monthly.contains("Try 7 days free"), "{monthly}");
    app.tap("buy");
    let calls = app.cmd("plugin remote calls");
    assert!(calls.contains("\"buy\"") && !calls.contains("\"buy:yearly\""), "{calls}");

    // a period that is over opens nothing: the offer stays
    app.cmd("plugin remote calls");
    subscribed(&mut app, -60);
    // on the relay's "no" the app asks the store again
    app.until("the relay has said no", |a| a.cmd("plugin remote calls").contains("\"status\""));
    assert!(app.rt.app.macs[0].pass_needed && app.rt.app.macs[0].net != Net::Online);

    subscribed(&mut app, 3600);
    app.until("online through the relay", |a| online(a, "relay"));
    assert!(app.rt.app.sheet.is_none() && !app.rt.app.macs[0].pass_needed);
    app.until("the way and the time are said", |a| a.see().contains("Internet · "));
    app.tap("tab:settings");
    let seen = app.see();
    assert!(seen.contains("Control · Internet") && seen.contains("Manage subscription"), "{seen}");
}

#[test]
fn on_the_macs_network_the_relay_is_left_alone_and_it_takes_over_when_no_address_answers() {
    let Some((_relay, hub, mut app)) = world("near") else { return };
    scan(&mut app, &hub.url);
    app.until("paired on the network", |a| online(a, "wifi"));
    assert!(app.rt.app.macs[0].saved.remote.is_some() && !app.rt.app.macs[0].saved.outdated);
    home(&mut app);
    app.until("the way is said", |a| a.see().contains("Wi-Fi · "));
    subscribed(&mut app, 3600);
    // a second is what the addresses get before the relay is tried
    for _ in 0..50 {
        app.settle();
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    assert!(online(&app, "wifi"));

    // the address is gone (another network): the relay, with a pass
    let real = app.rt.app.macs[0].saved.addrs.clone();
    app.rt.app.macs[0].saved.addrs = vec!["127.0.0.1:1".into()];
    app.cmd("plugin lifecycle Background {}");
    app.cmd("plugin lifecycle Foreground {}");
    app.until("online through the relay", |a| online(a, "relay"));

    // back home: the phone notices the change of network and moves to the address
    assert!(!real.is_empty() && app.rt.app.macs[0].saved.addrs.iter().any(|a| real.contains(a)), "the welcome named the Mac's address");
    app.cmd("plugin remote path {}");
    app.until("back on the network", |a| online(a, "wifi"));
}

/// A hub with a window behind it that uses `relay`, its pairing code and the port it listens on.
fn mac_with(name: &str, relay: &str) -> Option<(Mac, String, String, String)> {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return None;
    };
    let bin = std::fs::canonicalize(bin).unwrap().display().to_string();
    let mac = Mac::start(name, &bin, Some(relay), &[]);
    let t = std::time::Instant::now();
    while mac.admin(json!({"t": "admin", "cmd": "status"})).is_none_or(|s| s["masters"] != 1) {
        assert!(t.elapsed().as_secs() < 30, "the hub never saw the daemon");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let code = mac.admin(json!({"t": "admin", "cmd": "pair", "mode": "control"})).unwrap()["pairing"]["url"].as_str().unwrap().to_string();
    let port = code.split("&p=").nth(1).and_then(|p| p.split('&').next()).unwrap().to_string();
    Some((mac, bin, code, port))
}

/// What the Mac says its one paired phone needs: the relay the app was not built for.
fn relay_needed(mac: &Mac) -> Value {
    mac.admin(json!({"t": "admin", "cmd": "status"})).unwrap()["devices"][0]["relay_needed"].clone()
}

fn on_wifi(a: &mut App) -> bool {
    a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.via.as_deref() == Some("wifi"))
}

/// Away from the Mac, long enough that a relay would have been tried (the addresses get a second first).
fn walk_away(app: &mut App) {
    app.rt.app.macs[0].saved.addrs = vec!["127.0.0.1:1".into()];
    app.cmd("plugin lifecycle Background {}");
    app.cmd("plugin lifecycle Foreground {}");
    for _ in 0..100 {
        app.settle();
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
}

const CANNOT: &str = "This app can't use this Mac's relay.";

#[test]
fn a_mac_that_moves_to_another_relay_gets_nothing_from_the_phone_there() {
    let tap = std::env::temp_dir().join(format!("ma-mobile-anywhere-moved-{}.tap", std::process::id()));
    let _ = std::fs::remove_file(&tap);
    let relay = Relay::start(&tap);
    let Some((mut mac, bin, code, port)) = mac_with("moved", &relay.url) else { return };
    let mut app = start("moved");
    app.rt.app.relay = Some(relay.url.clone());
    subscribed(&mut app, 3600);
    scan(&mut app, &code);
    app.until("paired on the network", on_wifi);
    home(&mut app);
    assert_eq!(relay_needed(&mac), Value::Null);
    assert!(!app.see().contains(CANNOT));

    // `relay.url` is changed and the hub starts again
    let other = Sink::start();
    mac.restart_hub(&bin, &format!("127.0.0.1:{port}"), &other.url, || app.until("the old hub is gone", |a| a.rt.app.macs[0].net != Net::Online));
    app.until("the Mac is back", on_wifi);
    let seen = app.see();
    assert!(seen.contains(CANNOT) && !seen.contains(&other.url), "{seen}");
    assert_eq!(relay_needed(&mac), Value::from(other.url.clone()), "the Mac knows what to tell");
    walk_away(&mut app);
    assert_eq!(other.from_the_phone(), Vec::<String>::new(), "sent to a relay the app was not built with");

    // an app built with that relay uses it, with no new code
    app.rt.app.relay = Some(other.url.clone());
    app.cmd("plugin lifecycle Background {}");
    app.cmd("plugin lifecycle Foreground {}");
    app.until("the other relay is dialled", |_| !other.from_the_phone().is_empty());
}

#[test]
fn a_code_that_names_another_relay_pairs_on_the_network_alone() {
    let other = Sink::start();
    let Some((mac, _, code, _)) = mac_with("code", &other.url) else { return };
    assert!(code.contains("&r="), "{code}");
    let mut app = start("code");
    app.rt.app.relay = Some("https://built.example".into());
    scan(&mut app, &code);
    app.until("paired on the network", on_wifi);
    home(&mut app);
    assert!(app.see().contains(CANNOT), "{}", app.see());
    assert_eq!(relay_needed(&mac), Value::from(other.url.clone()));
    walk_away(&mut app);
    assert_eq!(other.from_the_phone(), Vec::<String>::new());
}

/// Android: the relay is shown the Google Play purchase token and plan, not an App Store transaction.
#[test]
fn the_google_play_purchase_token_is_what_the_relay_is_shown() {
    let sink = Sink::start();
    let Some((_mac, _, code, _)) = mac_with("android-pass", &sink.url) else { return };
    let mut app = start("android-pass");
    app.rt.app.android = true;
    app.rt.app.relay = Some(sink.url.clone());
    let until = ma_mobile::now_ms() + 3600_000;
    app.cmd(&format!("plugin remote state {}", json!({ "price": "$0.99", "yearly": "$9.99", "active": true, "until": until, "renews": true, "plan": "yearly", "token": "play-token-123", "product": "remote.yearly" })));
    scan(&mut app, &code);
    app.until("paired on the network", on_wifi);
    home(&mut app);
    walk_away(&mut app);
    app.until("the relay was shown the token", |_| sink.from_the_phone().iter().any(|r| r.starts_with("POST /v1/pass")));
    let sent = sink.from_the_phone();
    let pass = sent.iter().find(|r| r.starts_with("POST /v1/pass")).expect("a pass request");
    // the sink keeps the head and body together, the last CRLF ending the last header
    let body = pass.split("\r\n").last().expect("a body");
    let v: Value = serde_json::from_str(body).expect("JSON");
    assert_eq!(v, json!({ "token": "play-token-123", "product": "remote.yearly" }), "{body}");
    assert!(!pass.contains("jws"), "no App Store transaction from the Android app: {pass}");
    assert!(app.rt.app.macs[0].pass_needed, "the relay said no: the offer stands");
}

#[test]
fn an_app_built_with_no_relay_uses_none_and_says_so() {
    let other = Sink::start();
    let Some((mac, _, code, _)) = mac_with("none", &other.url) else { return };
    // away from the Mac, pairing has only the relay: nothing is dialled, and the screen says why
    let mut away = start("none-away");
    away.rt.app.relay = None;
    let elsewhere = code.replace(&format!("&a={}", code.split("&a=").nth(1).and_then(|a| a.split('&').next()).unwrap()), "&a=127.0.0.2");
    scan(&mut away, &elsewhere);
    away.until("refused for the relay", |a| matches!(a.rt.app.nav.top(), Screen::PairFail(Fail::OtherRelay)));

    let mut app = start("none");
    app.rt.app.relay = None;
    scan(&mut app, &code);
    app.until("paired on the network", on_wifi);
    home(&mut app);
    app.tap("tab:settings");
    let seen = app.see();
    assert!(seen.contains("This build has no relay") && !seen.contains("Get remote access"), "{seen}");
    assert_eq!(relay_needed(&mac), Value::from(other.url.clone()));
    walk_away(&mut app);
    assert_eq!(other.from_the_phone(), Vec::<String>::new());
}

/// The widget asks the Mac by itself, from what an earlier version of the app may have stored.
#[test]
fn the_widget_dials_no_relay_it_was_not_built_with() {
    let other = Sink::start();
    let entry = json!({"id": "m", "name": "Mac", "device": "d", "addrs": ["127.0.0.1:1"], "remote": {"url": other.url, "room": "a".repeat(22)}, "pass": "p"});
    ma_mobile::widget::widget_ask(entry.to_string(), base64::engine::general_purpose::STANDARD.encode([1u8; 32]), true, 4000);
    assert_eq!(other.from_the_phone(), Vec::<String>::new());
}

/// Away from the Mac the app offers to unlock it, and does; the relay sees neither the password nor the request.
#[test]
fn away_from_the_mac_the_app_unlocks_it_and_the_relay_sees_only_ciphertext() {
    let Some((relay, hub, mut app)) = world("unlock") else { return };
    app.rt.app.relay_only = true;
    subscribed(&mut app, 3600);
    scan(&mut app, &hub.url);
    app.until("online through the relay", |a| online(a, "relay"));
    home(&mut app);
    let id = app.rt.app.macs[0].saved.id.clone();
    app.until("the button, over the relay", |a| a.rt.app.macs[0].locked && a.see().contains("Unlock Mac"));
    // the demo's screen opens for this and nothing else
    app.cmd(&format!("plugin unlock set {}", serde_json::json!({ "type": "demo" })));
    app.tap(&format!("unlock-mac:{id}"));
    app.until("unlocked", |a| !a.rt.app.macs[0].locked && !a.rt.app.macs[0].unlocking);
    assert_eq!(app.rt.app.macs[0].via.as_deref(), Some("relay"));
    assert_eq!(app.rt.app.toast.as_ref().map(|t| t.0.as_str()), Some("Mac unlocked."));

    let seen = std::fs::read_to_string(&relay.tap).unwrap();
    assert!(seen.contains(r#"\"t\":\"auth\""#), "the tap sees the wire: {seen}");
    for plain in ["password", r#"unlock\""#, r#"\"demo\""#, "locked"] {
        assert!(!seen.contains(plain), "the relay saw {plain:?}: {seen}");
    }
    for line in seen.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        if let Some(bytes) = v["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()) {
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains("\"op\"") && !text.contains("demo"), "a message that is not sealed: {line}");
        }
    }
}

/// The sheet with nothing bought, and the settings when the yearly plan is the one running.
#[test]
fn both_plans_are_offered_and_the_yearly_one_is_shown_when_it_runs() {
    let mut app = start("yearly-sheet");
    app.rt.app.relay = Some("https://relay.example".into());
    app.cmd("do tab:settings");
    app.tap("subscribe");
    app.cmd(&format!("plugin remote state {}", serde_json::json!({ "price": "$0.99", "yearly": "$9.99", "trial": false })));
    let sheet = app.see();
    for words in ["Monthly", "Yearly", "$0.99 /month", "$9.99 /year", "Renews every month at $0.99", "time in the App Store.", "Subscribe", "Terms of Use", "Privacy Policy"] {
        assert!(sheet.contains(words), "{words} is not on the sheet: {sheet}");
    }
    // the yearly plan without a free week: its own terms and a plain Subscribe
    app.tap("plan:yearly");
    let plain = app.see();
    assert!(plain.contains("Renews every year at $9.99") && plain.contains("Subscribe") && !plain.contains("7 days free") && !plain.contains("Try 7 days free"), "{plain}");
    // the store has not answered yet: both plans still stand, with an ellipsis for the prices
    app.tap("close");
    app.tap("subscribe");
    app.cmd("plugin remote state {}");
    let loading = app.see();
    assert!(loading.contains("Monthly") && loading.contains("Yearly") && loading.contains("… /month") && loading.contains("… /year"), "{loading}");

    // a yearly subscription that runs: settings name its period and its price
    let until = ma_mobile::now_ms() + 30 * 24 * 3600 * 1000;
    app.cmd(&format!("plugin remote state {}", serde_json::json!({ "price": "$0.99", "yearly": "$9.99", "plan": "yearly", "active": true, "until": until, "renews": true, "jws": "a.b.c" })));
    app.settle();
    let seen = app.see();
    assert!(seen.contains("Subscribed") && seen.contains("$9.99 a year") && seen.contains("Manage subscription"), "{seen}");
}

/// A narrow phone (360 points) and a long local price: the period is the point of the card and is never cut.
#[test]
fn a_long_price_keeps_its_period_on_a_narrow_phone() {
    let mut app = common::start_sized("narrow-sheet", 360.0, 780.0);
    app.rt.app.relay = Some("https://relay.example".into());
    app.cmd("do tab:settings");
    app.tap("subscribe");
    for (price, yearly) in [("5,09 PLN", "51,99 PLN"), ("Rp 15.900,00", "Rp 159.000,00")] {
        app.cmd(&format!("plugin remote state {}", serde_json::json!({ "price": price, "yearly": yearly, "trial": true })));
        let sheet = app.see();
        for words in [format!("{price} /month"), format!("{yearly} /year")] {
            assert!(sheet.contains(&words), "{words} is cut on the sheet: {sheet}");
        }
    }
}
