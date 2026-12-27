//! The account switch from the phone, over a real hub and daemon with the fake claude of the Mac's tests: the saved commands and who
//! each is signed in to, a switch with a worker mid-turn (asked first), and the Mac's resume question answered in the chat.
//!
//! `MA_HUB_BIN=../target/debug/master-agent cargo test --test accounts`; without it each test says so and passes.
mod common;
use common::mac::Mac;
use common::{start, App};
use ma_mobile::{Key, Net, Sheet};
use serde_json::{json, Value};

struct World {
    mac: Mac,
    bin: String,
    app: App,
    /// the master's pane
    key: Key,
}

impl World {
    fn ctl(&self, req: Value) -> Value {
        self.mac.ctl(&self.bin, req)
    }

    fn tool(&self, name: &str, args: Value) {
        let r = self.ctl(json!({"op": "tool", "name": name, "args": args}));
        assert_ne!(r["is_error"], true, "{name}: {r}");
    }

    fn type_into_master(&self, text: &str) {
        use base64::Engine as _;
        for bytes in [text, "\r"] {
            let r = self.ctl(json!({"op": "input", "pane": 1, "data": base64::engine::general_purpose::STANDARD.encode(bytes)}));
            assert_eq!(r["ok"], true, "{r}");
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }

    fn name(&self) -> String {
        self.app.rt.app.pane(&self.key).and_then(|(_, m, _)| m.account.as_ref()).map(|a| a.name.clone()).unwrap_or_default()
    }

    fn open(&mut self) {
        self.app.tap(&format!("accounts:{}/{}/{}", self.key.mac, self.key.master, self.key.pane));
        self.app.until("who each command is signed in to", |a| matches!(&a.rt.app.sheet, Some(Sheet::Account(s)) if s.list.is_some()));
    }

    /// The pid of every claude started so far with its arguments, one line each.
    fn starts(&self) -> String {
        std::fs::read_to_string(self.mac.dir.join("argv.log")).unwrap_or_default()
    }
}

/// `claude-a` started from the home screen with a turn done, the workers of `work` (name, seconds a turn takes), and a paired phone on
/// the master's screen.
fn world(name: &str, mode: &str, work: &[(&str, u64)]) -> Option<World> {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return None;
    };
    let bin = std::fs::canonicalize(bin).unwrap().display().to_string();
    let mac = Mac::home(name, &bin, work);
    let mut w = World { mac, bin, app: start(name), key: Key::new("", "", 0) };
    let screen = |w: &World| w.ctl(json!({"op": "state", "pane": 1}));
    wait("the home screen", || screen(&w)["title"].as_str().is_some_and(|t| t.contains("home")));
    w.type_into_master("");
    wait("claude", || screen(&w)["session_id"].as_str().is_some_and(|s| !s.is_empty()) && screen(&w)["ui"] == "idle");
    w.tool("master_start", json!({"title": "account test"}));
    for (n, seconds) in work {
        let cwd = w.mac.dir.join(n);
        std::fs::create_dir_all(&cwd).unwrap();
        w.tool("worker_start", json!({"name": n, "cwd": cwd, "brief": format!("hello {n}")}));
        if *seconds > 5 {
            continue;
        }
        std::thread::sleep(std::time::Duration::from_secs(*seconds + 1));
    }
    wait("the master idle", || screen(&w)["ui"] == "idle");
    w.type_into_master("hello master");
    std::thread::sleep(std::time::Duration::from_millis(1500));

    let url = w.mac.admin(json!({"t": "admin", "cmd": "pair", "mode": mode})).expect("no hub")["pairing"]["url"].as_str().expect("no code").to_string();
    w.app.cmd(&format!("plugin qr set {}", json!({"text": url})));
    w.app.tap("pair");
    w.app.until("paired", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.iter().any(|w| !w.panes.is_empty())));
    let mac = w.app.rt.app.macs[0].saved.id.clone();
    w.app.tap(&format!("open-paired:{mac}"));
    if w.app.see().contains("consent:false") {
        w.app.tap("consent:false");
    }
    let master = w.app.rt.app.macs[0].saved.masters[0].clone();
    w.key = Key::new(&mac, &master.id, master.master_pane);
    w.app.act(ma_mobile::Action::OpenMaster(mac, master.id));
    Some(w)
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t = std::time::Instant::now();
    while !f() {
        assert!(t.elapsed() < std::time::Duration::from_secs(30), "timed out waiting for {what}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Pass: the sheet lists the commands with masked addresses; with a worker mid-turn nothing changes until the user says what to do; the
/// Mac's question shows in the master's chat, and its yes resumes the conversations on the other account.
#[test]
fn a_phone_lists_the_accounts_switches_and_answers_the_resume_question() {
    let Some(mut w) = world("accounts", "control", &[("ana", 1), ("cy", 300)]) else { return };
    w.app.until("the pill says the command", |a| a.see().contains("Account: claude-a"));
    w.open();
    let seen = w.app.see();
    assert!(seen.contains("claude-b · max, b•••@example.com") && !seen.contains("ann@") && !seen.contains("bob@"), "{seen}");
    // in use and not signed in cannot be picked
    assert!(seen.contains("account:1") && !seen.contains("account:0") && !seen.contains("account:2"), "{seen}");
    let starts = w.starts().lines().count();
    // the only one to go to is picked already
    w.app.tap("switch-account:");
    w.app.until("the working worker is named", |a| matches!(&a.rt.app.sheet, Some(Sheet::Account(s)) if s.busy == ["cy"]));
    assert_eq!(w.starts().lines().count(), starts, "nothing changed yet");

    w.app.tap("switch-account:cut");
    let key = w.key.clone();
    w.app.until("the question is in the master's chat", |a| a.rt.app.open_chat() == Some(&key) && a.rt.app.pane(&key).and_then(|(_, _, p)| p.ask.as_ref()).is_some_and(|q| q.title == "Resume on another account?"));
    let ask = w.app.rt.app.pane(&key).unwrap().2.ask.clone().unwrap();
    let body = ask.body.join("\n");
    assert!(ask.blind.is_empty() && body.contains("claude-b (b•••@example.com)") && body.contains("master ") && body.contains("cy "), "{ask:?}");
    assert_eq!(ask.options.iter().map(|o| o.text.as_str()).collect::<Vec<_>>(), ["Yes, resume them all", "No, start fresh from reference files"]);
    w.app.answer(&key, 0);
    w.app.until("the question is over", |a| a.ask_of(&key).is_none());
    wait("the master and cy are forked", || w.starts().lines().filter(|l| l.contains("--fork-session")).count() == 2);
    w.app.until("the pill says the new command", |a| a.rt.app.pane(&key).and_then(|(_, m, _)| m.account.as_ref()).is_some_and(|a| a.name == "claude-b"));
    assert!(std::fs::read_dir(w.mac.dir.join("acct-b/projects")).is_ok(), "the sessions were copied");
}

/// Pass: "wait" switches nothing while the worker's turn runs and can be given up; then it switches by itself at the first idle moment.
#[test]
fn a_phone_can_wait_for_the_working_panes_and_give_the_wait_up() {
    let Some(mut w) = world("accwait", "control", &[("cy", 12)]) else { return };
    w.app.until("the pill says the command", |a| a.see().contains("Account: claude-a"));
    let waiting = |a: &App, key: &Key| a.rt.app.pane(key).and_then(|(_, m, _)| m.account.as_ref()).and_then(|a| a.waiting.clone());
    let key = w.key.clone();
    let starts = w.starts().lines().count();
    w.open();
    w.app.tap("switch-account:");
    w.app.until("busy", |a| matches!(&a.rt.app.sheet, Some(Sheet::Account(s)) if !s.busy.is_empty()));
    w.app.tap("switch-account:wait");
    w.app.until("the wait is said", |a| waiting(a, &key).as_deref() == Some("claude-b") && a.see().contains("cancel-switch"));
    w.app.tap("cancel-switch");
    w.app.until("given up", |a| waiting(a, &key).is_none());
    std::thread::sleep(std::time::Duration::from_secs(13));
    assert_eq!((w.starts().lines().count(), w.name().as_str()), (starts, "claude-a"), "a given-up wait switches nothing");

    w.tool("worker_send", json!({"name": "cy", "text": "again"}));
    w.app.until("cy works again", |a| a.rt.app.pane(&key).is_some_and(|(_, m, _)| m.workers().any(|p| p.busy())));
    w.open();
    w.app.tap("switch-account:");
    w.app.until("busy", |a| matches!(&a.rt.app.sheet, Some(Sheet::Account(s)) if !s.busy.is_empty()));
    w.app.tap("switch-account:wait");
    w.app.until("waiting", |a| waiting(a, &key).is_some());
    assert_eq!(w.starts().lines().count(), starts, "not while cy works");
    // cy's turn ends: the switch goes through by itself and the Mac asks about the conversations; no starts them fresh
    w.app.until("the Mac asks, and the waiting sheet is gone", |a| a.ask_of(&key).is_some() && a.rt.app.sheet.is_none());
    w.app.chat(&key);
    w.app.answer(&key, 1);
    w.app.until("on the new command", |a| waiting(a, &key).is_none() && a.rt.app.pane(&key).and_then(|(_, m, _)| m.account.as_ref()).is_some_and(|a| a.name == "claude-b"));
    wait("the master opens again", || w.starts().lines().count() > starts);
    assert!(!w.starts().contains("--fork-session") && !w.starts().contains("--resume"), "no resumes nothing: {}", w.starts());
}

/// Pass: a phone that may only view is offered no switch.
#[test]
fn a_view_only_phone_has_no_account_button() {
    let Some(mut w) = world("accview", "view", &[]) else { return };
    w.app.until("the master's screen", |a| a.rt.app.pane(&w_key(a)).is_some());
    std::thread::sleep(std::time::Duration::from_secs(1));
    w.app.settle();
    let seen = w.app.see();
    assert!(!seen.contains("accounts:") && !seen.contains("Account:"), "{seen}");
    w.app.act(ma_mobile::Action::Accounts(w.key.clone()));
    assert!(w.app.rt.app.sheet.is_none());
}

fn w_key(a: &App) -> Key {
    let mac = &a.rt.app.macs[0];
    let m = &mac.saved.masters[0];
    Key::new(&mac.saved.id, &m.id, m.master_pane)
}
