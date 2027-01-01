//! Product analytics: only coarse events leave the phone, never chat, prompts, code, paths, project/worker/host names or
//! an advertising id. The last test pairs with a real hub (`MA_HUB_BIN=../target/debug/master-agent`); without it it says so.
mod common;
use common::{start, App};
use ma_mobile::analytics::Analytics;
use ma_mobile::model::Master;
use ma_mobile::{Action, Key, Mac, Net, Tab};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

fn events(app: &mut App) -> Vec<Value> {
    app.rt.plugin::<Analytics>().unwrap().calls().to_vec()
}

/// Every event is one of the fixed names and every parameter value is one of the fixed coarse words.
fn assert_coarse(app: &mut App) -> Vec<Value> {
    let all = events(app);
    for e in &all {
        let name = e["name"].as_str().unwrap_or_else(|| panic!("no event name: {e}"));
        let params = e["params"].as_object().unwrap_or_else(|| panic!("no params object: {e}"));
        let rule: Option<(&str, &[&str])> = match name {
            "app_open" | "paywall_view" | "paywall_start" => None,
            "pairing_done" => Some(("mode", &["control", "view"])),
            "screen_view" => Some(("screen", &["home", "items", "settings", "workers", "chat", "item", "done", "mac", "pairing", "paired", "pair_fail", "consent", "update"])),
            "feature_used" => Some(("feature", &["dictation", "unlock_mac", "model_picker", "account_switch", "usage", "attach", "photo", "file", "stop_turn", "open_link", "send_message", "answer_question", "notifications", "review_store", "diagnostics"])),
            "paywall_result" => Some(("result", &["purchased", "restored", "redeemed", "pending", "cancelled", "failed"])),
            other => panic!("event outside the coarse list: {other} ({e})"),
        };
        match rule {
            None => assert!(params.is_empty(), "{name} takes no parameters: {e}"),
            Some((key, words)) => {
                assert_eq!(params.len(), 1, "{name} takes only {key}: {e}");
                let v = params.get(key).and_then(Value::as_str).unwrap_or_else(|| panic!("{name}: {e}"));
                assert!(words.contains(&v), "{name} has a word outside the list: {v} ({e})");
            }
        }
    }
    all
}

fn names(app: &mut App) -> Vec<String> {
    events(app).iter().map(|e| e["name"].as_str().unwrap().to_string()).collect()
}

fn results(app: &mut App) -> Vec<String> {
    events(app)
        .into_iter()
        .filter(|e| e["name"] == "paywall_result")
        .map(|e| e["params"]["result"].as_str().unwrap().to_string())
        .collect()
}

fn feature_words(app: &mut App) -> Vec<String> {
    events(app)
        .into_iter()
        .filter(|e| e["name"] == "feature_used")
        .map(|e| e["params"]["feature"].as_str().unwrap().to_string())
        .collect()
}

fn subscribed(app: &mut App, jws: &str) {
    let state = json!({ "price": "$0.99", "trial": false, "active": true, "until": 0, "renews": true, "jws": jws });
    app.cmd(&format!("plugin remote state {state}"));
}

#[test]
fn a_launch_and_each_screen_are_logged_once_with_coarse_names() {
    let mut app = start("analytics-screens");
    let all = assert_coarse(&mut app);
    assert_eq!(names(&mut app), ["app_open", "screen_view"], "{all:?}");
    assert_eq!(all[0]["params"], json!({}));
    assert_eq!(all[1]["params"], json!({ "screen": "home" }));

    app.act(Action::Tab(Tab::Settings));
    app.act(Action::Tab(Tab::Settings));
    app.act(Action::Tab(Tab::Items));
    app.act(Action::Tab(Tab::Masters));
    let screens: Vec<String> = assert_coarse(&mut app)
        .into_iter()
        .filter(|e| e["name"] == "screen_view")
        .map(|e| e["params"]["screen"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(screens, ["home", "settings", "items", "home"]);
    assert_eq!(names(&mut app).iter().filter(|n| *n == "app_open").count(), 1);
}

#[test]
fn the_demo_logs_no_screen_and_no_feature() {
    let mut app = start("analytics-demo");
    let before = events(&mut app).len();
    app.act(Action::Sample);
    let key = Key::new("sample-mbp", "shop", 2);
    app.chat(&key);
    app.act(Action::Attach);
    app.act(Action::Rate);
    assert_eq!(events(&mut app).len(), before, "{:?}", events(&mut app));
    app.act(Action::LeaveSample);
    assert_eq!(events(&mut app).len(), before);
    assert_coarse(&mut app);
}

#[test]
fn feature_use_is_logged_by_name_only() {
    let mut app = start("analytics-features");
    app.act(Action::Tab(Tab::Settings));
    app.act(Action::Rate);
    app.act(Action::Diagnostics);
    app.act(Action::Attach);
    assert_eq!(feature_words(&mut app), ["review_store", "diagnostics", "attach"]);
    assert_coarse(&mut app);
}

#[test]
fn the_paywall_reports_view_start_and_each_result() {
    // bought
    let mut app = start("analytics-buy");
    app.rt.app.relay = Some("https://relay.example".into());
    app.act(Action::Subscribe);
    app.act(Action::Buy);
    assert_eq!(names(&mut app).iter().rev().take(2).cloned().collect::<Vec<_>>(), ["paywall_start", "paywall_view"]);
    subscribed(&mut app, "a.b.c");
    assert_eq!(results(&mut app), ["purchased"]);
    assert_coarse(&mut app);

    // failed: the store's words are shown, never logged
    let mut app = start("analytics-fail");
    app.rt.app.relay = Some("https://relay.example".into());
    app.act(Action::Subscribe);
    app.act(Action::Buy);
    app.cmd(&format!("plugin remote failed {}", json!({ "why": "The purchase did not go through. SECRET-ERROR-TEXT" })));
    assert_eq!(results(&mut app), ["failed"]);
    let all = assert_coarse(&mut app);
    assert!(!serde_json::to_string(&all).unwrap().contains("SECRET-ERROR-TEXT"), "{all:?}");

    // pending: the toast after the outcome is not a second result
    let mut app = start("analytics-pending");
    app.rt.app.relay = Some("https://relay.example".into());
    app.act(Action::Subscribe);
    app.act(Action::Buy);
    app.cmd(&format!("plugin remote outcome {}", json!({ "result": "pending" })));
    app.cmd(&format!("plugin remote failed {}", json!({ "why": "Waiting for approval." })));
    assert_eq!(results(&mut app), ["pending"]);
    assert_coarse(&mut app);

    // cancelled: a restore sheet dismissed is cancelled, not failed
    let mut app = start("analytics-cancel");
    app.rt.app.relay = Some("https://relay.example".into());
    app.act(Action::Restore);
    app.cmd(&format!("plugin remote outcome {}", json!({ "result": "cancelled" })));
    assert_eq!(results(&mut app), ["cancelled"]);
    assert_coarse(&mut app);

    // restored and redeemed
    let mut app = start("analytics-restore");
    app.rt.app.relay = Some("https://relay.example".into());
    app.act(Action::Restore);
    subscribed(&mut app, "r.1.1");
    assert_eq!(results(&mut app), ["restored"]);
    let mut app = start("analytics-redeem");
    app.rt.app.relay = Some("https://relay.example".into());
    app.act(Action::Redeem);
    subscribed(&mut app, "c.2.2");
    assert_eq!(results(&mut app), ["redeemed"]);
    assert_coarse(&mut app);
}

#[test]
fn a_subscription_found_at_launch_is_not_a_paywall_result() {
    let mut app = start("analytics-found");
    subscribed(&mut app, "a.b.c");
    assert!(results(&mut app).is_empty(), "{:?}", events(&mut app));
    assert_eq!(names(&mut app), ["app_open", "screen_view"]);
    assert_coarse(&mut app);
}

#[test]
fn no_mac_worker_path_or_prompt_reaches_an_event() {
    let mut app = start("analytics-private");
    app.rt.app.settings.face_id = false;
    let worker: Master = serde_json::from_value(json!({
        "id": "master-secret-7a1",
        "name": "worker-secret-7a1",
        "panes": [{ "pane": 1, "name": "pane-secret-7a1", "model": { "id": "model-secret-7a1", "name": "model-secret-7a1" } }]
    }))
    .unwrap();
    let mut mac = Mac::default();
    mac.saved.id = "mac-secret-9f2".into();
    mac.saved.name = "host-secret-9f2".into();
    mac.saved.device = "device-secret-9f2".into();
    mac.saved.mode = "control".into();
    mac.saved.addrs = vec!["10.9.8.7:1234".into()];
    mac.saved.masters = vec![worker];
    mac.net = Net::Offline;
    app.rt.app.macs = vec![mac];
    let key = Key::new("mac-secret-9f2", "master-secret-7a1", 1);
    app.rt.app.drafts.insert(key.clone(), "prompt-secret-5b8 /Users/me/project-secret-3c0".into());
    app.act(Action::OpenChat(key.clone()));
    app.act(Action::Send);
    app.act(Action::Tab(Tab::Settings));
    app.act(Action::Diagnostics);
    let all = assert_coarse(&mut app);
    let text = serde_json::to_string(&all).unwrap();
    for secret in ["mac-secret-9f2", "host-secret-9f2", "device-secret-9f2", "worker-secret-7a1", "master-secret-7a1", "pane-secret-7a1", "model-secret-7a1", "prompt-secret-5b8", "project-secret-3c0", "path-secret-3c0", "10.9.8.7"] {
        assert!(!text.contains(secret), "{secret} leaked into analytics: {text}");
    }
    // and the message really was sent through the app's own path
    assert!(feature_words(&mut app).contains(&"send_message".to_string()), "{text}");
    assert!(all.iter().any(|e| e["name"] == "screen_view" && e["params"]["screen"] == "chat"), "{text}");
}

struct Hub(Child, std::path::PathBuf);

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg(self.0.id().to_string()).status();
        let _ = self.0.wait();
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

#[test]
fn pairing_reports_its_mode_without_the_macs_name() {
    let Ok(bin) = std::env::var("MA_HUB_BIN").map(|b| std::fs::canonicalize(b).unwrap().display().to_string()) else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    let home = std::env::temp_dir().join(format!("ma-mobile-analytics-hub-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let mut child = Command::new(&bin)
        .args(["hub", "demo", "--listen", "127.0.0.1:0"])
        .env_clear()
        .env("HOME", &home)
        .env("MASTER_AGENT_HUB_DIR", home.join("hub"))
        .env("MASTER_AGENT_NO_UPDATE", "1")
        .stdout(Stdio::piped())
        .spawn()
        .expect("cannot start the hub");
    let url = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok).find(|l| l.starts_with("masteragent://")).expect("no pairing URL");
    let mut hub = Hub(child, home);
    let mut app = start("analytics-pair");
    app.rt.app.relay = Some("http://127.0.0.1:9".into());
    app.cmd(&format!("plugin qr set {}", json!({ "text": url })));
    app.tap("pair");
    app.until("paired", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.len() == 3));
    let all = assert_coarse(&mut app);
    let done: Vec<&Value> = all.iter().filter(|e| e["name"] == "pairing_done").collect();
    assert_eq!(done.len(), 1, "{all:?}");
    let mode = done[0]["params"]["mode"].as_str().unwrap();
    assert!(mode == "control" || mode == "view", "{mode}");
    let mac = &app.rt.app.macs[0];
    let text = serde_json::to_string(&all).unwrap();
    for secret in [mac.saved.id.as_str(), mac.saved.name.as_str(), mac.saved.addrs[0].as_str()].into_iter().chain(mac.saved.masters.iter().flat_map(|w| [w.id.as_str(), w.name.as_str()])) {
        assert!(!text.contains(secret), "{secret} leaked into analytics: {text}");
    }
    let _ = hub.0.kill();
}
