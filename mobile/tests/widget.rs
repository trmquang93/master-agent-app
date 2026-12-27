//! The lock / unlock widget: what the app leaves for it, what it does by itself at a Mac, and that unlocking stays behind Face ID.
mod common;
use common::{start, App};
use ma_mobile::{widget, Net};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

/// The sample hub, whose stand-in screen is locked and opens for `demo`.
struct Hub {
    child: Child,
    url: String,
    home: std::path::PathBuf,
}

impl Hub {
    fn start(name: &str) -> Option<Hub> {
        let Ok(bin) = std::env::var("MA_HUB_BIN") else {
            eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
            return None;
        };
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let home = std::env::temp_dir().join(format!("ma-mobile-widgethub-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mut child = Command::new(std::fs::canonicalize(bin).unwrap())
            .args(["hub", "demo", "--listen", &format!("127.0.0.1:{port}")])
            .env_clear()
            .env("HOME", &home)
            .env("MASTER_AGENT_HUB_DIR", home.join("hub"))
            .env("MASTER_AGENT_NO_UPDATE", "1")
            .env("MASTER_AGENT_RELAY", "")
            .stdout(Stdio::piped())
            .spawn()
            .expect("cannot start the hub");
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let url = lines.map_while(Result::ok).find(|l| l.starts_with("masteragent://")).expect("no pairing URL");
        Some(Hub { child, url, home })
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg(self.child.id().to_string()).status();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn paired(name: &str, hub: &Hub) -> (App, String) {
    let mut app = start(name);
    app.cmd(&format!("plugin qr set {}", json!({ "text": hub.url })));
    app.tap("pair");
    app.until("paired and heard", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.locked));
    let id = app.rt.app.macs[0].saved.id.clone();
    (app, id)
}

fn toast(app: &App) -> String {
    app.rt.app.toast.as_ref().map(|t| t.0.clone()).unwrap_or_default()
}

/// The widget's "Unlock Mac": the system hands the app its link while it is behind, then brings it to the front.
fn tap_the_widget(app: &mut App, mac: &str) {
    app.cmd("plugin lifecycle Background {}");
    app.cmd(&format!("plugin lifecycle Url {}", json!({ "url": format!("masteragent://widget/unlock?mac={mac}") })));
    app.cmd("plugin lifecycle Foreground {}");
}

fn ask(entry: &(String, String), lock: bool) -> Value {
    serde_json::from_str(&widget::widget_ask(entry.0.clone(), entry.1.clone(), lock, 10_000)).unwrap()
}

#[test]
fn the_app_leaves_the_widget_who_is_paired_and_the_screen_but_no_key() {
    let Some(hub) = Hub::start("data") else { return };
    let (mut app, id) = paired("widget-data", &hub);
    let (entry, key) = app.rt.app.widget_entry(&id).expect("nothing for the widget");
    assert!(entry.contains(&id) && !entry.contains(&key), "{entry}");
    let kept: Vec<String> = app.rt.host_log().iter().filter(|e| e.ns == "secure" && e.name == "set").map(|e| e.json.to_string()).collect();
    for item in [widget::MACS.to_string(), widget::state_key(&id)] {
        assert!(kept.iter().any(|j| j.contains(&format!("\"{item}\"")) && j.contains("\"shared\":true")), "{item}: {kept:?}");
    }
    let told = app.cmd("plugin widget state");
    let drawn = app.rt.host_log().iter().filter(|e| e.ns == "widget").map(|e| e.json.to_string()).collect::<String>();
    assert!(drawn.contains("\"state\":\"locked\""), "{drawn} {told}");
}

#[test]
fn the_widgets_unlock_asks_face_id_and_only_then_sends_the_password() {
    let Some(hub) = Hub::start("unlock") else { return };
    let (mut app, id) = paired("widget-unlock", &hub);
    // cancelled at the prompt: the Mac stays locked
    app.cmd(&format!("plugin unlock set {}", json!({ "fail": "cancelled" })));
    tap_the_widget(&mut app, &id);
    app.until("the prompt came up", |a| a.rt.host_log().iter().any(|e| e.ns == "unlock"));
    app.settle();
    assert!(app.rt.app.macs[0].locked && !app.rt.app.macs[0].unlocking);
    // Face ID passed
    app.cmd(&format!("plugin unlock set {}", json!({ "type": "demo" })));
    tap_the_widget(&mut app, &id);
    app.until("unlocked", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && !m.locked && !m.unlocking) && toast(a) == "Mac unlocked.");
    // an old widget tapped on an unlocked Mac sends nothing
    tap_the_widget(&mut app, &id);
    app.until("told it is unlocked", |a| toast(a) == "Your Mac is already unlocked.");
}

#[test]
fn the_widget_locks_the_mac_by_itself_and_reads_its_screen() {
    let Some(hub) = Hub::start("lock") else { return };
    let (mut app, id) = paired("widget-lock", &hub);
    let entry = app.rt.app.widget_entry(&id).unwrap();
    assert_eq!(ask(&entry, false)["state"], "locked");
    app.cmd(&format!("plugin unlock set {}", json!({ "type": "demo" })));
    tap_the_widget(&mut app, &id);
    app.until("unlocked", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && !m.locked && !m.unlocking));
    assert_eq!(ask(&entry, false)["state"], "unlocked");
    let done = ask(&entry, true);
    assert_eq!((done["state"].as_str(), done["error"].as_str()), (Some("locked"), None), "{done}");
    assert_eq!(ask(&entry, false)["state"], "locked");
    app.until("the app hears of the lock", |a| a.rt.app.macs[0].locked);
}

#[test]
fn a_mac_that_is_off_or_a_key_it_does_not_know_is_not_claimed_to_be_anything() {
    let Some(hub) = Hub::start("gone") else { return };
    let (app, id) = paired("widget-gone", &hub);
    let entry = app.rt.app.widget_entry(&id).unwrap();
    let wrong = (entry.0.clone(), "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string());
    let refused = ask(&wrong, true);
    assert!(refused["state"] != "locked" && refused["state"] != "unlocked" && refused["error"].is_string(), "{refused}");
    drop(hub);
    let gone = ask(&entry, true);
    assert_eq!(gone["state"], "unreachable");
    assert_eq!(gone["error"], "Can't reach the Mac. Nothing was done.");
}
