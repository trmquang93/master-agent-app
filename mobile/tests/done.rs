//! A worker in a master's Done section is opened by a tap: its whole summary and what else the Mac kept of it.
mod common;
use common::{start, start_sized, App};
use ma_mobile::Action;
use serde_json::{json, Value};

const SUMMARY: &str = "Exported 24 icons at three sizes.\nThe dark set is still missing its outline variants, so the release notes must not promise them yet.";

/// The demo with one record in shop-app's Done section, as a Mac says it.
fn with(name: &str, w: f32, h: f32, done: Value) -> App {
    let mut app = if w == 393.0 { start(name) } else { start_sized(name, w, h) };
    app.cmd("plugin biometric set {}");
    app.act(Action::Sample);
    let master = &mut app.rt.app.macs[0].saved.masters[0];
    master.done = serde_json::from_value(done).unwrap();
    app.settle();
    app
}

fn record(summary: &str) -> Value {
    json!([{"name": "icon-export", "summary": summary, "ended_ms": 1_000, "how": "stopped", "status": null}])
}

/// Every text drawn, in one line.
fn drawn(app: &mut App) -> String {
    app.rt.frame().cmds.into_iter().filter_map(|c| match c {
        rustcanvas::DrawCmd::Text { text, .. } => Some(text),
        _ => None,
    }).collect::<Vec<_>>().join(" ")
}

fn open(app: &mut App) {
    // at two columns the masters are in the sidebar
    if app.see().contains("\"sidebar\"") {
        app.tap("sidebar");
    }
    app.tap("master:sample-mbp/shop");
    // the demo asks Face ID for the master's chat on a phone; the check passes by itself
    app.settle();
    // on a phone the Done lane is on the Workers screen under the chat's Workers strip; a tablet keeps it beside the chat
    if !app.see().contains("done:sample-mbp/shop/icon-export") {
        app.tap("workers:sample-mbp/shop");
    }
    app.tap("done:sample-mbp/shop/icon-export");
}

#[test]
fn a_done_worker_shows_its_whole_summary_and_back_returns() {
    for (name, w, h) in [("done-phone", 393.0, 852.0), ("done-ipad", 1024.0, 1366.0), ("done-ipad-wide", 1180.0, 820.0)] {
        let mut app = with(name, w, h, record(SUMMARY));
        open(&mut app);
        let seen = drawn(&mut app);
        for part in ["Exported 24 icons at three sizes.", "promise them yet.", "Stopped by the master", "shop-app"] {
            assert!(seen.contains(part), "{name}: {part}: {seen}");
        }
        app.tap("back");
        assert!(!drawn(&mut app).contains("Stopped by the master"), "{name}");
        assert!(app.see().contains("done:sample-mbp/shop/icon-export"), "{name}: {}", app.see());
    }
}

/// A Mac that sends a record with nothing but the name: an older one, or a worker stopped with no words.
#[test]
fn a_record_with_nothing_else_says_so() {
    let mut app = with("done-bare", 393.0, 852.0, json!([{"name": "icon-export"}]));
    open(&mut app);
    let seen = drawn(&mut app);
    assert!(seen.contains("No summary was kept for this worker."), "{seen}");
}

#[test]
fn an_ended_by_itself_record_shows_its_exit_status() {
    let mut app = with("done-exit", 393.0, 852.0, json!([{"name": "icon-export", "summary": "crashed", "ended_ms": 1_000, "how": "ended", "status": 137}]));
    open(&mut app);
    let seen = drawn(&mut app);
    assert!(seen.contains("Ended by itself") && seen.contains("137"), "{seen}");
}

#[test]
fn a_record_the_mac_dropped_is_said_to_be_gone() {
    let mut app = with("done-gone", 393.0, 852.0, record(SUMMARY));
    open(&mut app);
    app.rt.app.macs[0].saved.masters[0].done.clear();
    app.settle();
    let seen = drawn(&mut app);
    assert!(seen.contains("no longer in the Done list"), "{seen}");
}

/// The master's screen is behind Face ID on a phone, so what it opens is too after the app was away.
#[test]
fn coming_back_hides_the_summary_until_face_id() {
    let mut app = with("done-face", 393.0, 852.0, record(SUMMARY));
    open(&mut app);
    assert!(drawn(&mut app).contains("Exported 24 icons"));
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.cmd("plugin lifecycle Background");
    app.wait(301);
    app.cmd("plugin lifecycle Foreground");
    let seen = drawn(&mut app);
    assert!(!seen.contains("Exported 24 icons") && seen.contains("Locked"), "{seen}");
}

#[test]
fn unlock_on_the_hidden_summary_shows_the_summary() {
    let mut app = with("done-unlock", 393.0, 852.0, record(SUMMARY));
    open(&mut app);
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.cmd("plugin lifecycle Background");
    app.wait(301);
    app.cmd("plugin lifecycle Foreground");
    app.cmd("plugin biometric set {}");
    app.tap("unlock:sample-mbp/shop/1");
    let seen = drawn(&mut app);
    assert!(seen.contains("Exported 24 icons"), "{seen}");
    app.tap("back");
    assert!(app.see().contains("done:sample-mbp/shop/icon-export"), "one Back returns to the workers: {}", app.see());
}
