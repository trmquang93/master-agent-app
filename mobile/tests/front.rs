//! What is on screen, as the app tells its Swift half: a notification about it shows no banner while the app is open
//! (ios/Shared/NoteRules.swift decides, tests/notes/main.swift).
mod common;
use common::{start, start_sized, App};
use ma_mobile::{Action, Key, Switch};
use serde_json::{json, Value};

/// The last thing said: (the pane whose question is read, the chat read); nulls before the app said anything.
fn front(app: &mut App) -> (Value, Value) {
    let out: Value = serde_json::from_str(&app.cmd("plugin notes front")).unwrap();
    let said = out.pointer("/front").or_else(|| out.pointer("/result/front")).cloned().unwrap_or_default();
    (said["question"].clone(), said["chat"].clone())
}

fn sample(mut app: App) -> App {
    app.tap("sample");
    app
}

fn shop(pane: u64) -> Key {
    Key::new("sample-mbp", "shop", pane)
}

fn id(k: &Key) -> Value {
    json!(format!("{}:{}:{}", k.mac, k.master, k.pane))
}

#[test]
fn an_open_chat_is_said_to_be_read_until_it_is_left() {
    let mut app = sample(start("front-chat"));
    assert_eq!(front(&mut app), (Value::Null, Value::Null), "the list of masters reads nothing");
    app.chat(&shop(2));
    assert_eq!(front(&mut app), (id(&shop(2)), id(&shop(2))));
    app.act(Action::Back);
    assert_eq!(front(&mut app), (Value::Null, Value::Null));
}

#[test]
fn a_masters_chat_reads_both_and_the_workers_screen_only_its_question() {
    let mut app = sample(start("front-master"));
    app.act(Action::OpenMaster("sample-mbp".into(), "shop".into()));
    let master = app.rt.app.composer_key().expect("the master's pane");
    assert_eq!(front(&mut app), (id(&master), id(&master)), "the master's chat is read, both as a question and a chat");
    app.act(Action::Workers("sample-mbp".into(), "shop".into()));
    assert_eq!(front(&mut app), (id(&master), Value::Null), "the Workers screen reads only which pane asks");
}

#[test]
fn a_session_face_id_has_not_opened_reads_nothing() {
    let mut app = start("front-locked");
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.tap("sample");
    app.chat(&shop(2));
    assert!(app.rt.app.locked());
    assert_eq!(front(&mut app), (Value::Null, Value::Null));
}

#[test]
fn a_wide_screen_reads_the_pane_shown_beside_the_list() {
    let mut app = sample(start_sized("front-wide", 1180.0, 820.0));
    // nothing was tapped: the column shows the Face ID lock, so nothing is read yet
    assert_eq!(front(&mut app), (Value::Null, Value::Null));
    // with the check off, the question that waits longest is on screen without a tap
    app.act(Action::Toggle(Switch::FaceId));
    let (question, chat) = front(&mut app);
    assert!(question.as_str().is_some_and(|q| q.starts_with("sample-")), "{question}");
    // the column beside the list is that pane's chat
    assert_eq!(chat, question);
    app.chat(&shop(2));
    assert_eq!(front(&mut app), (id(&shop(2)), id(&shop(2))));
}
