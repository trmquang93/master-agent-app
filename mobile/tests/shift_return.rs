//! Shift+Return on a hardware keyboard sends as Send does, and only where Send can be tapped. Plain Return stays a new line.
mod common;
use common::{start, start_sized, App};
use ma_mobile::{set_shift_held, Action, Key};
use rustcanvas::Key::Enter;

fn shop(mut app: App, pane: u64) -> (App, Key) {
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", pane);
    app.chat(&key);
    (app, key)
}

fn typed(app: &mut App, key: &Key, text: &str) {
    app.cmd(&format!("focus composer:{}/{}/{}", key.mac, key.master, key.pane));
    app.cmd(&format!("type {text}"));
}

/// As the iPhone's host forwards it (ios/App/ContentView.swift). False: no box had the keyboard.
fn press(app: &mut App) -> bool {
    set_shift_held(true);
    let did = app.rt.key(Enter);
    set_shift_held(false);
    app.settle();
    did
}

fn said(app: &App, key: &Key, text: &str) -> usize {
    app.rt.app.chats[key].items.iter().filter(|e| e.k == "user" && e.text == text).count()
}

#[test]
fn shift_return_sends_the_box_once_and_keeps_the_keyboard() {
    let (mut app, key) = shop(start("shift-send"), 4);
    typed(&mut app, &key, "also run the e2e tests");
    assert!(press(&mut app));
    assert!(!app.rt.app.drafts.contains_key(&key));
    assert_eq!(said(&app, &key, "also run the e2e tests"), 1);
    assert_eq!(app.rt.focus(), Some("composer:sample-mbp/shop/4"));
    // the box is empty: a second press finds nothing, as a second tap does
    press(&mut app);
    assert_eq!(said(&app, &key, "also run the e2e tests"), 1);
}

#[test]
fn it_sends_in_columns_too() {
    let (mut app, key) = shop(start_sized("shift-wide", 1194.0, 834.0), 4);
    typed(&mut app, &key, "go on");
    assert!(press(&mut app));
    assert_eq!(said(&app, &key, "go on"), 1);
}

#[test]
fn plain_return_makes_a_new_line() {
    let (mut app, key) = shop(start("shift-plain"), 4);
    typed(&mut app, &key, "one");
    app.cmd("key return");
    app.cmd("type two");
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("one\ntwo"));
    assert!(app.rt.app.outbox.is_empty() && said(&app, &key, "one") == 0);
}

#[test]
fn nothing_goes_where_send_cannot_be_tapped() {
    // nothing typed, or only blanks
    let (mut app, key) = shop(start("shift-empty"), 4);
    app.cmd("focus composer:sample-mbp/shop/4");
    let items = app.rt.app.chats[&key].items.len();
    press(&mut app);
    app.cmd("type    ");
    press(&mut app);
    assert_eq!(app.rt.app.chats[&key].items.len(), items);

    // the box is not the one being typed in
    let (mut app, key) = shop(start("shift-unfocused"), 4);
    app.rt.app.drafts.insert(key.clone(), "go on".into());
    app.settle();
    assert!(!press(&mut app));
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("go on"));

    // under a sheet, though the field still has the focus
    let (mut app, key) = shop(start("shift-sheet"), 4);
    typed(&mut app, &key, "go on");
    app.act(Action::Models(key.clone()));
    assert!(!press(&mut app));
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("go on"));

    // the connection is gone: no Send
    let (mut app, key) = shop(start("shift-offline"), 4);
    typed(&mut app, &key, "go on");
    app.rt.app.macs.iter_mut().for_each(|m| m.sample = false);
    app.settle();
    press(&mut app);
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("go on"));
    assert!(app.rt.app.outbox.is_empty());
}
