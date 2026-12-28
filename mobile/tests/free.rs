//! Free without a subscription: on the Mac's own network (Wi-Fi, or Tailscale when this machine has an address there) everything works while
//! the relay the code offers asks for a pass, and nothing offers to sell anything. A gate on any way but the relay fails here.
//!
//! `MA_HUB_BIN=../target/debug/master-agent cargo test --test free` (needs `node`); without it the test says so and passes.
mod common;
use common::{start, App};
use ma_mobile::{Key, Net, Screen};
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg(self.0.id().to_string()).status();
        let _ = self.0.wait();
    }
}

/// This machine's Tailscale address (100.64.0.0/10), if it has one.
fn tailscale() -> Option<String> {
    let out = Command::new("/sbin/ifconfig").output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().strip_prefix("inet ")?.split(' ').next()).find(|ip| {
        let mut o = ip.split('.').filter_map(|n| n.parse::<u8>().ok());
        o.next() == Some(100) && o.next().is_some_and(|b| (64..128).contains(&b))
    }).map(String::from)
}

fn no_paywall(app: &mut App) {
    let seen = app.see();
    for words in ["Get remote access", "Try 7 days free", "Subscribe", "away from its Wi-Fi"] {
        assert!(!seen.contains(words), "{words}: {seen}");
    }
    assert!(app.rt.app.sheet.is_none() && app.rt.app.macs.iter().all(|m| !m.pass_needed), "{seen}");
}

fn everything_works(bin: &str, listen: &str, way: &str) {
    let dir = std::env::temp_dir().join(format!("ma-mobile-free-{way}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tap = dir.join("relay.tap");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../relay/test/local.mjs");
    let mut relay = Kill(Command::new("node").arg(script).env("MA_REQUIRE_PASS", "1").env("MA_RELAY_TAP", &tap).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("cannot start node"));
    let port = BufReader::new(relay.0.stdout.take().unwrap()).lines().next().unwrap().unwrap();
    let relay_url = format!("http://127.0.0.1:{port}");
    let mut hub = Kill(Command::new(bin)
        .args(["hub", "demo", "--listen", &format!("{listen}:0")])
        .env_clear()
        .env("HOME", &dir)
        .env("MASTER_AGENT_HUB_DIR", dir.join("hub"))
        .env("MASTER_AGENT_NO_UPDATE", "1")
        .env("MASTER_AGENT_RELAY", &relay_url)
        .stdout(Stdio::piped())
        .spawn()
        .expect("cannot start the hub"));
    let url = BufReader::new(hub.0.stdout.take().unwrap()).lines().map_while(Result::ok).find(|l| l.starts_with("masteragent://")).expect("no pairing URL");
    assert!(url.contains("&r=") && url.contains(listen), "the code offers the relay and {listen}: {url}");

    let mut app = start(&format!("free-{way}"));
    // built with the relay the Mac uses: nothing but the way in keeps the phone off it
    app.rt.app.relay = Some(relay_url.clone());
    let online = |a: &mut App| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.via.as_deref() == Some(way) && m.saved.masters.len() == 3);
    app.cmd(&format!("plugin qr set {}", json!({ "text": url })));
    app.tap("pair");
    app.until("paired", online);
    let id = app.rt.app.macs[0].saved.id.clone();
    app.tap(&format!("open-paired:{id}"));
    if matches!(app.rt.app.nav.top(), Screen::Consent) {
        app.tap("consent:false");
    }
    no_paywall(&mut app);

    // unlock
    app.until("the Mac says it is locked", |a| a.rt.app.macs[0].locked && a.see().contains("Unlock Mac"));
    app.cmd(&format!("plugin unlock set {}", json!({ "type": "demo" })));
    app.tap(&format!("unlock-mac:{id}"));
    app.until("unlocked", |a| !a.rt.app.macs[0].locked && !a.rt.app.macs[0].unlocking);
    no_paywall(&mut app);

    // open items
    app.tap("tab:items");
    app.until("the open items", |a| a.rt.app.macs[0].saved.masters.iter().any(|m| !m.items.is_empty()));
    no_paywall(&mut app);

    // chat: read it, and write a message that arrives
    let (master, pane) = app.rt.app.macs[0].saved.masters.iter().find_map(|m| m.panes.iter().find(|p| p.ask.is_none()).map(|p| (m.id.clone(), p.pane))).expect("a pane to write to");
    app.chat(&Key { mac: id.clone(), master: master.clone(), pane });
    app.cmd(&format!("focus composer:{id}/{master}/{pane}"));
    app.cmd("type free over the network");
    app.tap("send");
    app.until("the Mac's chat has the message", |a| a.rt.app.chats.values().any(|c| c.items.iter().any(|e| e.k == "user" && e.text.contains("free over the network"))));
    no_paywall(&mut app);
    assert!(online(&mut app));

    // the relay saw the Mac sign in and no phone at all
    let seen = std::fs::read_to_string(&tap).unwrap_or_default();
    assert!(seen.contains("x-ma-sig"), "the hub is at the relay: {seen}");
    assert!(!seen.contains("\"authorization\""), "the phone went to the relay: {seen}");
    drop((app, hub, relay));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_a_subscription_everything_works_over_wifi_and_tailscale() {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    let bin = std::fs::canonicalize(bin).unwrap().display().to_string();
    everything_works(&bin, "127.0.0.1", "wifi");
    match tailscale() {
        Some(ip) => everything_works(&bin, &ip, "vpn"),
        None => eprintln!("no Tailscale address here: only the Wi-Fi way was tried"),
    }
}
