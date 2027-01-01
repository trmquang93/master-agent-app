//! Rating the app and redeeming a code: the rows in Settings, what the phone hears after a redemption, and when the store's rating
//! prompt is asked. Android sells remote access in Google Play and offers no redeem code row. The last test counts real answers against `master-agent hub demo` (`MA_HUB_BIN=../target/debug/master-agent`).
mod common;
use common::{start, App};
use ma_mobile::review::{AFTER_MS, ANSWERS};
use ma_mobile::{model::Master, Action, Key, Mac, Net, Screen, Tab};
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

fn settings(app: &mut App) -> String {
    app.act(Action::Tab(Tab::Settings));
    app.see()
}

/// Enough use, long enough ago.
fn due(app: &mut App) {
    app.rt.app.review.answered = ANSWERS;
    app.rt.app.review.since = ma_mobile::now_ms() - AFTER_MS;
}

fn asked(app: &mut App) -> bool {
    app.cmd("plugin review calls").contains("\"ask\"")
}

/// Away and home again.
fn come_home(app: &mut App) {
    app.act(Action::Tab(Tab::Settings));
    app.act(Action::Tab(Tab::Masters));
}

#[test]
fn settings_rates_in_the_store_of_this_phone() {
    for (android, url) in [(false, ma_mobile::APP_STORE_REVIEW_URL), (true, ma_mobile::PLAY_REVIEW_URL)] {
        let mut app = start(if android { "rate-android" } else { "rate-ios" });
        app.rt.app.android = android;
        let seen = settings(&mut app);
        assert!(seen.contains("Rate Master Agent"), "{seen}");
        app.tap("rate");
        let opened = app.cmd("plugin open_url state");
        assert!(opened.contains(url), "{opened}");
    }
}

#[test]
fn redeem_code_opens_the_app_stores_sheet_and_remote_access_comes_on_at_once() {
    let mut app = start("redeem");
    // the section is offered only in a build with a relay
    app.rt.app.relay = Some("https://relay.example".into());
    let seen = settings(&mut app);
    assert!(seen.contains("Redeem code"), "{seen}");
    app.cmd("plugin remote calls");
    app.tap("redeem");
    assert!(app.cmd("plugin remote calls").contains("\"redeem\""));

    let until = ma_mobile::now_ms() + 30 * 24 * 3600 * 1000;
    app.cmd(&format!("plugin remote state {}", json!({ "price": "$0.99", "active": true, "until": until, "renews": true, "jws": "a.b.c" })));
    let seen = app.see();
    assert!(app.rt.app.sub.active && seen.contains("Manage subscription"), "{seen}");
    // the toast is gone by now (the clock of a headless app runs fast): what was announced stays
    assert!(app.cmd("plugin a11y state").contains("Remote access is on."));
}

#[test]
fn a_subscription_the_app_finds_by_itself_is_not_announced() {
    let mut app = start("found");
    app.cmd(&format!("plugin remote state {}", json!({ "active": true, "jws": "a.b.c" })));
    assert!(app.rt.app.sub.active && !app.cmd("plugin a11y state").contains("Remote access is on."));
}

#[test]
fn a_redeem_code_is_not_offered_on_android() {
    let mut app = start("redeem-android");
    app.rt.app.relay = Some("https://relay.example".into());
    app.rt.app.android = true;
    let seen = settings(&mut app);
    assert!(!seen.contains("Redeem code"), "{seen}");
}

#[test]
fn the_rating_is_asked_once_on_coming_home() {
    let mut app = start("ask-once");
    come_home(&mut app);
    assert!(!asked(&mut app), "a new install");
    due(&mut app);
    app.act(Action::Tab(Tab::Settings));
    assert!(!asked(&mut app), "not on the way somewhere else");
    app.act(Action::Tab(Tab::Masters));
    assert!(asked(&mut app));
    come_home(&mut app);
    assert!(!asked(&mut app), "asked a moment ago");
}

/// A Mac with one worker, whose pane asks or not.
fn mac(asks: bool) -> Mac {
    let ask = asks.then(|| json!({"id": "q", "kind": "permission", "body": ["Bash command", "ls"]}));
    let w: Master = serde_json::from_value(json!({"id": "w", "name": "shop", "panes": [{"pane": 1, "name": "a", "ask": ask}]})).unwrap();
    let mut m = Mac::default();
    (m.saved.id, m.saved.masters, m.net) = ("m".into(), vec![w], Net::Offline);
    m
}

#[test]
fn never_during_a_question_an_unlock_or_the_demo() {
    let mut app = start("never");
    due(&mut app);

    app.rt.app.macs = vec![mac(true)];
    come_home(&mut app);
    assert!(!asked(&mut app), "a question waits");

    app.rt.app.macs = vec![mac(false)];
    app.rt.app.macs[0].unlocking = true;
    come_home(&mut app);
    assert!(!asked(&mut app), "a Mac is being unlocked");

    // the widget's "Unlock Mac" waits for its Mac
    app.rt.app.macs[0].unlocking = false;
    app.cmd(&format!("plugin lifecycle Url {}", json!({ "url": "masteragent://widget/unlock?mac=m" })));
    come_home(&mut app);
    assert!(!asked(&mut app), "the widget's unlock is pending");
    app.cmd("plugin lifecycle Background {}");
    app.cmd("plugin lifecycle Foreground {}");

    app.rt.app.macs.clear();
    app.act(Action::Sample);
    come_home(&mut app);
    assert!(!asked(&mut app), "the demo");
    app.act(Action::LeaveSample);

    come_home(&mut app);
    assert!(asked(&mut app), "and it was due all along");
}

#[test]
fn answers_in_the_demo_do_not_count() {
    let mut app = start("demo-answers");
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", 2);
    app.chat(&key);
    app.answer(&key, 0);
    assert_eq!(app.ask_of(&key), None);
    assert_eq!(app.rt.app.review.answered, 0);
}

#[test]
fn an_answer_the_mac_took_counts_and_is_kept() {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    // nothing of the person's: no HOME, socket or state of theirs can be reached from here
    let home = std::env::temp_dir().join(format!("ma-mobile-review-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let mut hub = Hub(
        Command::new(std::fs::canonicalize(bin).unwrap())
            .args(["hub", "demo", "--listen", "127.0.0.1:0"])
            .env_clear()
            .env("HOME", &home)
            .env("MASTER_AGENT_HUB_DIR", home.join("hub"))
            .env("MASTER_AGENT_NO_UPDATE", "1")
            .stdout(Stdio::piped())
            .spawn()
            .expect("cannot start the hub"),
        home.clone(),
    );
    let lines = BufReader::new(hub.0.stdout.take().unwrap()).lines();
    let url = lines.map_while(Result::ok).find(|l| l.starts_with("masteragent://")).expect("no pairing URL");

    let mut app = start("review-hub");
    app.cmd(&format!("plugin qr set {}", json!({ "text": url })));
    app.tap("pair");
    app.until("paired", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.len() == 3));
    let id = app.rt.app.macs[0].saved.id.clone();
    app.tap(&format!("open-paired:{id}"));
    if matches!(app.rt.app.nav.top(), Screen::Consent) {
        app.tap("consent:false");
    }
    let w = app.rt.app.macs[0].saved.masters.iter().find(|w| w.name == "shop-app").expect("shop-app");
    let key = Key::new(&id, &w.id, w.panes.iter().find(|p| p.name == "publish-build").expect("publish-build").pane);
    app.chat(&key);
    app.until("the chat loads", |a| a.rt.app.chats.get(&key).is_some_and(|c| !c.items.is_empty()));
    app.answer(&key, 0);
    app.until("the Mac took it", |a| a.rt.app.review.answered == 1);
    let kept = std::fs::read_to_string(app.dir.join("state.json")).unwrap();
    assert!(kept.contains(r#""review":{"answered":1"#), "{kept}");
}

/// Stopped however the test ends: a hub left running would hold the test's output open.
struct Hub(std::process::Child, std::path::PathBuf);

impl Drop for Hub {
    fn drop(&mut self) {
        // SIGTERM, so that the demo removes its own folder
        let _ = Command::new("kill").arg(self.0.id().to_string()).status();
        let _ = self.0.wait();
        let _ = std::fs::remove_dir_all(&self.1);
    }
}
