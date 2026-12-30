//! Videos and files: attached, carried up piece by piece before the message that names them, listed under it, fetched and opened.
//! Headless against the sample data; the same against a real hub is in `files_hub.rs`.
mod common;
use common::{start, App};
use ma_mobile::files::{self, Attached};
use ma_mobile::model::{Entry, FileLimits};
use ma_mobile::photos::{Photos, FAKE_FILE};
use ma_mobile::{Key, OLD_MAC};
use rustcanvas::PluginEvent;
use serde_json::json;

fn shop(pane: u64) -> Key {
    Key::new("sample-mbp", "shop", pane)
}

/// The sample data, on a pane that takes a message at once.
fn chat(name: &str) -> App {
    let mut app = start(name);
    app.tap("sample");
    app.chat(&shop(3));
    app.answer(&shop(3), 1);
    app.chat(&shop(6));
    app
}

fn attach(app: &mut App) {
    app.tap("add");
    app.tap("add-file");
    app.until("the file is attached", |a| a.rt.app.attached.len() == 1);
}

fn limits(app: &mut App, set: Option<FileLimits>) {
    for m in &mut app.rt.app.macs {
        for w in &mut m.saved.masters {
            w.files = set.clone();
        }
    }
}

/// The last message of the person that lists files.
fn listed(app: &App, key: &Key) -> Option<(u64, u64, String)> {
    let e = app.rt.app.chats.get(key)?.items.iter().rev().find(|e| e.k == "user" && !e.files.is_null())?;
    let id = files::listed(e).first()?.id.to_string();
    Some((e.o, e.i, id))
}

#[test]
fn a_video_is_attached_sent_in_pieces_listed_and_opened() {
    let mut app = chat("file-video");
    attach(&mut app);
    let copy = app.rt.app.attached[0].path.clone();
    assert_eq!(app.rt.app.attached[0].size, FAKE_FILE as u64);
    assert!(app.see().contains("drop-file:0"), "{}", app.see());

    // files alone are a message
    app.tap("send");
    app.until("the message with the video is in the chat", |a| a.rt.app.outbox.is_empty() && listed(a, &shop(6)).is_some());
    assert!(app.rt.app.attached.is_empty());
    assert!(!std::path::Path::new(&copy).exists(), "the copy the picker made goes once the Mac has the file");
    let (o, i, id) = listed(&app, &shop(6)).unwrap();
    let seen = app.see();
    assert!(seen.contains("clip.mp4") && seen.contains("Video · 615 KB · tap to play"), "{seen}");
    assert!(!seen.contains("/demo/clip.mp4"), "the path under the message is the card's, not words: {seen}");

    // a tap fetches it and hands it to the viewer; the next one opens what is already here
    app.tap(&format!("open-file:{o}:{i}:{id}"));
    app.until("the viewer has it", |a| a.rt.plugin::<Photos>().unwrap().opened.len() == 1);
    let path = app.rt.plugin::<Photos>().unwrap().opened[0].clone();
    assert!(path.ends_with("clip.mp4") && std::fs::read(&path).unwrap().starts_with(b"Demo file"), "{path}");
    app.tap(&format!("open-file:{o}:{i}:{id}"));
    assert_eq!(app.rt.plugin::<Photos>().unwrap().opened, [path.clone(), path]);
    assert!(app.rt.app.download.is_none());
}

#[test]
fn a_tapped_path_is_asked_of_the_mac_by_the_answer_that_names_it() {
    let mut app = chat("file-path");
    let path = ".local/reports/games-analytics-plan-2026-12-30.md";
    let key = shop(6);
    let e = Entry { k: "assistant".into(), text: format!("Chi tiết: `{path}`."), o: 1 << 40, ..Entry::default() };
    app.rt.app.chats.get_mut(&key).expect("a chat").items.push(e);
    app.settle();
    assert!(app.see().contains(&format!("link:{path}")), "{}", app.see());
    app.tap(&format!("link:{path}"));
    // markdown is drawn by the app, not handed to the phone's viewer
    app.until("the file is on the screen", |a| a.rt.app.reader.is_some());
    let doc = app.rt.app.reader.as_ref().unwrap();
    assert!(doc.name == "games-analytics-plan-2026-12-30.md" && doc.text.starts_with("Demo file"), "{} {}", doc.name, doc.text);
    assert!(app.rt.plugin::<Photos>().unwrap().opened.is_empty());

    // from there the phone's viewer shares it, and it closes back onto the chat
    let file = app.rt.app.reader.as_ref().unwrap().path.clone();
    app.tap("share-doc");
    assert_eq!(app.rt.plugin::<Photos>().unwrap().opened, [file]);
    app.tap("close-doc");
    assert!(app.rt.app.reader.is_none() && app.see().contains(&format!("link:{path}")), "{}", app.see());
}

#[test]
fn an_opened_file_is_put_away_when_the_idle_time_runs_out() {
    let mut app = chat("file-idle");
    app.wait(0);
    let path = ".local/reports/plan.md";
    let e = Entry { k: "assistant".into(), text: format!("Details: `{path}`."), o: 1 << 40, ..Entry::default() };
    app.rt.app.chats.get_mut(&shop(6)).expect("a chat").items.push(e);
    app.settle();
    app.tap(&format!("link:{path}"));
    app.until("the file is on the screen", |a| a.rt.app.reader.is_some());

    app.wait(301);
    assert!(app.rt.app.locked() && app.rt.app.reader.is_none(), "{}", app.see());
}

#[test]
fn a_file_can_be_taken_off_the_message() {
    let mut app = chat("file-dropped");
    attach(&mut app);
    let copy = app.rt.app.attached[0].path.clone();
    app.tap("drop-file:0");
    assert!(app.rt.app.attached.is_empty() && !std::path::Path::new(&copy).exists());
}

#[test]
fn a_mac_without_files_says_so_and_still_takes_a_photo() {
    let mut app = chat("file-old-mac");
    limits(&mut app, None);
    app.tap("add");
    let seen = app.see();
    assert!(seen.contains("Needs a newer Master Agent on your Mac") && seen.contains("Attach photos"), "{seen}");
    app.tap("add-file");
    assert!(app.see().contains(OLD_MAC), "{}", app.see());
    app.tap("add");
    app.tap("photo");
    app.until("the photo is attached", |a| a.rt.app.photos.len() == 1);
    assert!(app.rt.app.attached.is_empty());
}

#[test]
fn a_file_over_the_mac_s_limit_is_not_attached() {
    let mut app = chat("file-too-big");
    limits(&mut app, Some(FileLimits { max: 1024, relay_max: 512 }));
    app.tap("add");
    app.tap("add-file");
    app.until("it is refused", |a| a.see().contains("clip.mp4 is over 0 MB."));
    assert!(app.rt.app.attached.is_empty());
}

/// Android's file picker counts as leaving the app: the refusal comes while the app is behind its lock, however long that takes.
#[test]
fn what_is_said_behind_the_lock_waits_to_be_read() {
    let mut app = chat("file-said-locked");
    limits(&mut app, Some(FileLimits { max: 1024, relay_max: 512 }));
    app.tap("add");
    app.cmd("plugin lifecycle Background");
    app.rt.run_command("do add-file");
    for _ in 0..5 {
        app.settle(); // each one moves the clock on, well past the word's own time
    }
    // one frame after the return, not a settle: the word's time starts again there
    app.rt.run_command("plugin lifecycle Foreground");
    app.rt.frame();
    assert!(app.rt.app.toast.as_ref().is_some_and(|(t, _)| t == "clip.mp4 is over 0 MB."), "{:?}", app.rt.app.toast);
}

#[test]
fn over_the_relay_limit_a_file_waits_for_wifi() {
    let mut app = chat("file-relay");
    limits(&mut app, Some(FileLimits { max: 100 << 20, relay_max: 300 << 10 }));
    for m in &mut app.rt.app.macs {
        m.via = Some("relay".into());
    }
    attach(&mut app);
    app.tap("send");
    let seen = app.see();
    assert!(seen.contains("Over 0 MB: use your Mac's Wi-Fi, not Remote Access."), "{seen}");
    assert_eq!(app.rt.app.attached.len(), 1, "kept, to be sent from the Mac's network");
    assert!(app.rt.app.outbox.is_empty());
}

#[test]
fn a_picker_that_could_not_read_a_file_names_it() {
    let mut app = chat("file-unreadable");
    app.rt.deliver(vec![PluginEvent::new("photos", "files", &json!({"files": [], "failed": ["huge.mov"]}))]);
    app.settle();
    assert!(app.see().contains("huge.mov could not be read."), "{}", app.see());
    // no more than four attachments in one message
    let four: Vec<_> = (0..5).map(|n| json!({"path": format!("/nowhere/{n}/a.zip"), "name": "a.zip", "size": 10})).collect();
    app.rt.deliver(vec![PluginEvent::new("photos", "files", &json!({"files": four, "failed": []}))]);
    app.settle();
    assert_eq!(app.rt.app.attached.len(), 4);
    assert_eq!(app.rt.app.attached[0], Attached { path: "/nowhere/0/a.zip".into(), name: "a.zip".into(), size: 10, id: None, have: 0 });
}
