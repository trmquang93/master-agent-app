//! "Unlock Mac": offered only for a locked screen, Face ID every time, one password a tap, and the password shown nowhere.
mod common;
use common::{start, App};
use ma_mobile::{Action, Net};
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
        let home = std::env::temp_dir().join(format!("ma-mobile-unlockhub-{name}-{}", std::process::id()));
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

fn locked_mac(name: &str, hub: &Hub) -> (App, String) {
    let mut app = start(name);
    app.cmd(&format!("plugin qr set {}", json!({ "text": hub.url })));
    app.tap("pair");
    app.until("paired", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.len() == 3));
    let id = app.rt.app.macs[0].saved.id.clone();
    app.tap(&format!("open-paired:{id}"));
    app.until("the Mac says it is locked", |a| a.rt.app.macs[0].locked);
    (app, id)
}

fn toast(app: &App) -> String {
    app.rt.app.toast.as_ref().map(|t| t.0.clone()).unwrap_or_default()
}

fn type_in_prompt(app: &mut App, script: Value) {
    app.cmd(&format!("plugin unlock set {script}"));
}

#[test]
fn nothing_offers_to_unlock_until_a_mac_says_its_screen_is_locked() {
    let mut app = start("unlock-none");
    app.tap("sample");
    assert!(!app.see().contains("unlock-mac:"), "{}", app.see());
    app.act(Action::UnlockMac("sample-mbp".into()));
    assert!(!app.see().contains("Unlocking"), "{}", app.see());
}

#[test]
fn a_tap_and_face_id_unlock_the_mac() {
    let Some(hub) = Hub::start("tap") else { return };
    let (mut app, id) = locked_mac("unlock-tap", &hub);
    assert!(app.see().contains("Unlock Mac"), "{}", app.see());
    type_in_prompt(&mut app, json!({ "type": "demo" }));
    app.tap(&format!("unlock-mac:{id}"));
    app.until("unlocked", |a| !a.rt.app.macs[0].locked && !a.rt.app.macs[0].unlocking);
    assert_eq!(toast(&app), "Mac unlocked.");
    assert!(!app.see().contains("unlock-mac:"), "{}", app.see());
    assert!(app.rt.app.macs[0].saved.password, "kept for next time");
    // nothing the app writes or shows an agent holds the password
    let state = std::fs::read_to_string(app.dir.join("state.json")).unwrap();
    assert!(!state.contains("\"demo\""), "{state}");
    let log: Vec<String> = app.rt.host_log().iter().filter(|e| e.ns == "unlock").map(|e| e.json.to_string()).collect();
    let shown = app.cmd("host");
    for text in [log.concat(), shown] {
        assert!(text.contains("<hidden>") && !text.contains("\"demo\""), "{text}");
    }
}

#[test]
fn without_face_id_no_password_leaves_the_phone() {
    let Some(hub) = Hub::start("face") else { return };
    let (mut app, id) = locked_mac("unlock-face", &hub);
    type_in_prompt(&mut app, json!({ "fail": "cancelled" }));
    app.tap(&format!("unlock-mac:{id}"));
    assert!(!app.rt.app.macs[0].unlocking && app.rt.app.macs[0].locked);
    assert_eq!(toast(&app), "", "a prompt that was cancelled says nothing");
    assert!(app.see().contains("unlock-mac:"), "the button stays: {}", app.see());
}

#[test]
fn the_time_without_a_check_does_not_cover_the_mac_s_password() {
    let Some(hub) = Hub::start("window") else { return };
    let (mut app, id) = locked_mac("unlock-window", &hub);
    // a check just passed opens the sessions for the minutes chosen
    let w = app.rt.app.macs[0].saved.masters[0].clone();
    app.act(Action::OpenChat(ma_mobile::Key::new(&id, &w.id, w.master_pane)));
    assert!(!app.rt.app.locked());
    app.act(Action::Tab(ma_mobile::Tab::Masters));
    type_in_prompt(&mut app, json!({ "fail": "cancelled" }));
    app.tap(&format!("unlock-mac:{id}"));
    assert!(!app.rt.app.macs[0].unlocking && app.rt.app.macs[0].locked, "the password left without Face ID");
}

#[test]
fn a_new_pairing_asks_again() {
    let Some(hub) = Hub::start("repair") else { return };
    let (mut app, id) = locked_mac("unlock-repair", &hub);
    let w = app.rt.app.macs[0].saved.masters[0].clone();
    app.act(Action::OpenChat(ma_mobile::Key::new(&id, &w.id, w.master_pane)));
    assert!(!app.rt.app.locked());
    app.act(Action::Tab(ma_mobile::Tab::Settings));
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.cmd(&format!("plugin qr set {}", json!({ "text": hub.url })));
    app.tap("pair");
    app.until("paired again", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online) && a.see().contains("open-paired:"));
    assert!(app.rt.app.locked());
}

#[test]
fn a_wrong_password_is_told_and_can_be_forgotten() {
    let Some(hub) = Hub::start("wrong") else { return };
    let (mut app, id) = locked_mac("unlock-wrong", &hub);
    type_in_prompt(&mut app, json!({ "type": "not-it" }));
    app.tap(&format!("unlock-mac:{id}"));
    app.until("the Mac refuses", |a| toast(a).contains("did not accept"));
    assert!(app.rt.app.macs[0].locked && !app.rt.app.macs[0].unlocking);
    app.act(Action::OpenMac(id.clone()));
    app.tap(&format!("forget-password:{id}"));
    assert!(!app.rt.app.macs[0].saved.password);
    assert!(!app.see().contains("forget-password:"), "{}", app.see());
}

#[test]
fn a_second_tap_and_a_tap_before_leaving_send_nothing() {
    let Some(hub) = Hub::start("twice") else { return };
    let (mut app, id) = locked_mac("unlock-twice", &hub);
    type_in_prompt(&mut app, json!({ "type": "demo" }));
    let stop = |sig: &str| assert!(Command::new("kill").args([sig, &hub.child.id().to_string()]).status().unwrap().success());
    // the Mac is slow: the password is on its way and the button is off
    stop("-STOP");
    app.tap(&format!("unlock-mac:{id}"));
    app.until("on its way", |a| a.rt.app.macs[0].unlocking);
    let seen = app.see();
    app.act(Action::UnlockMac(id.clone()));
    stop("-CONT");
    assert!(seen.contains("Unlocking") && !seen.contains("unlock-mac:"), "{seen}");
    app.until("unlocked", |a| !a.rt.app.macs[0].locked);
    assert_eq!(toast(&app), "Mac unlocked.", "a second password would have been refused as busy or limited");
}
