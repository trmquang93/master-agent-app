//! Sending while the agent works: the message is in the chat at once, nothing typed is lost, nothing goes twice.
mod common;
use common::{start, App};
use ma_mobile::outbox::{Outgoing, Sent};
use ma_mobile::{Action, Key};

fn shop(name: &str, pane: u64) -> (App, Key) {
    let mut app = start(name);
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", pane);
    app.chat(&key);
    (app, key)
}

fn said(app: &App, key: &Key, text: &str) -> usize {
    app.rt.app.chats[key].items.iter().filter(|e| e.k == "user" && e.text == text).count()
}

#[test]
fn a_message_to_a_working_agent_goes_at_once_and_shows_once() {
    let (mut app, key) = shop("steer-busy", 4);
    assert!(app.rt.app.pane(&key).unwrap().2.busy());
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type also run the e2e tests");
    let seen = app.see();
    assert!(seen.contains("stop:") && seen.contains("\"send\""), "Stop stays beside Send: {seen}");
    app.tap("send");
    app.act(Action::Send);
    assert!(!app.rt.app.drafts.contains_key(&key));
    assert!(app.rt.app.outbox.is_empty(), "the transcript shows it: {:?}", app.rt.app.outbox);
    assert_eq!(said(&app, &key, "also run the e2e tests"), 1);
}

#[test]
fn what_the_mac_did_not_take_goes_back_to_the_box() {
    // a question is up there: refused
    let (mut app, key) = shop("steer-refused", 2);
    app.rt.app.drafts.insert(key.clone(), "go on".into());
    app.act(Action::Send);
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("go on"));
    assert!(app.rt.app.outbox.is_empty() && said(&app, &key, "go on") == 0, "{:?}", app.rt.app.outbox);

    // no connection to carry it
    let (mut app, key) = shop("steer-offline", 4);
    app.rt.app.macs.iter_mut().for_each(|m| m.sample = false);
    app.rt.app.drafts.insert(key.clone(), "go on".into());
    app.act(Action::Send);
    let seen = app.see();
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("go on"), "{seen}");
    assert!(app.rt.app.outbox.is_empty());
}

#[test]
fn a_message_on_its_way_stays_in_the_chat_and_an_unsure_one_can_be_taken_back() {
    let (mut app, key) = shop("steer-unsure", 4);
    let after = app.rt.app.chats[&key].items.last().map(|e| (e.o, e.i));
    let out = |rid, state, text: &str| Outgoing { key: key.clone(), text: text.into(), images: vec![], files: vec![], uploading: None, again: 0, discard: None, rid, after, state, settled: false };
    app.rt.app.outbox = vec![out(7, Sent::Delivered, "take the second option"), out(8, Sent::Unsure, "and write it down")];
    app.settle();
    let seen = app.see();
    assert!(seen.contains("recall:8") && !seen.contains("recall:7"), "{seen}");
    app.tap("recall:8");
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("and write it down"));
    assert_eq!(app.rt.app.outbox.len(), 1);
}
