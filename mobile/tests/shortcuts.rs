//! A hardware keyboard: which keys are there, and what they do. The one that matters: Return never approves by itself.
mod common;
use common::{start, start_sized, App};
use ma_mobile::{Action, Key, Tab};
use rustcanvas::PluginEvent;
use serde_json::json;

const WIDE: (f32, f32) = (1194.0, 834.0);

fn shop(pane: u64) -> Key {
    Key::new("sample-mbp", "shop", pane)
}

fn demo(mut app: App, pane: u64) -> (App, Key) {
    app.tap("sample");
    let key = shop(pane);
    app.chat(&key);
    (app, key)
}

fn wide(name: &str, pane: u64) -> (App, Key) {
    demo(start_sized(name, WIDE.0, WIDE.1), pane)
}

fn has(app: &App, chord: &str, typing: bool) -> bool {
    app.rt.app.shortcuts(typing).iter().any(|s| s.chord == chord)
}

/// As the host forwards a key (ios/App/ContentView.swift).
fn send(app: &mut App, chord: &str) {
    app.rt.deliver(vec![PluginEvent::new(ma_mobile::shortcuts::NS, "press", &json!({ "chord": chord }))]);
    app.settle();
}

fn press(app: &mut App, chord: &str) {
    assert!(has(app, chord, false), "{chord} is not there: {:?}", app.rt.app.shortcuts(false));
    send(app, chord);
}

/// A pane of the demo that asks something.
fn asking(name: &str) -> (App, Key) {
    let (mut app, _) = wide(name, 1);
    let key = app.rt.app.asks()[0].0.clone();
    app.chat(&key);
    (app, key)
}

fn open_pane(app: &App) -> Key {
    app.rt.app.open_chat().cloned().expect("no chat")
}

#[test]
fn return_does_nothing_until_a_choice_is_made_with_a_number_or_an_arrow() {
    let (mut app, key) = asking("keys-return");
    let ask = app.ask_of(&key).unwrap();
    // the card highlights a choice by itself: one key must not take it
    assert!(!has(&app, "return", false));
    send(&mut app, "return");
    assert_eq!(app.ask_of(&key).as_deref(), Some(ask.as_str()));
    assert!(!app.rt.app.answering(&key, &ask));

    press(&mut app, "1");
    assert_eq!(app.ask_of(&key).as_deref(), Some(ask.as_str()), "a number only chooses");
    press(&mut app, "return");
    assert!(app.rt.app.answering(&key, &ask) || app.ask_of(&key).as_deref() != Some(ask.as_str()));
}

#[test]
fn an_arrow_chooses_too_and_leaving_the_card_keeps_nothing_armed_elsewhere() {
    let (mut app, key) = asking("keys-arrow");
    press(&mut app, "down");
    assert!(has(&app, "return", false));
    // another pane: Return there has nothing to confirm
    app.chat(&shop(1));
    assert!(!has(&app, "return", false));
    let _ = key;
}

#[test]
fn while_a_field_is_typed_in_plain_keys_are_the_fields() {
    let (mut app, _) = asking("keys-typing");
    press(&mut app, "2");
    for chord in ["1", "2", "up", "down", "return"] {
        assert!(has(&app, chord, false), "{chord}");
        assert!(!has(&app, chord, true), "{chord} while typing");
    }
    assert!(has(&app, "esc", true) && has(&app, "cmd+j", true) && has(&app, "cmd+1", true));
}

#[test]
fn escape_goes_back_and_never_answers() {
    let (mut app, key) = asking("keys-esc");
    let ask = app.ask_of(&key).unwrap();
    for _ in 0..4 {
        if has(&app, "esc", false) {
            press(&mut app, "esc");
        }
    }
    assert_eq!(app.ask_of(&key).as_deref(), Some(ask.as_str()));
    assert!(!app.rt.app.answering(&key, &ask));
}

#[test]
fn a_sheet_over_the_card_takes_the_keys_and_escape_closes_it() {
    let (mut app, key) = asking("keys-sheet");
    app.act(Action::Usage(key.mac.clone(), key.master.clone()));
    assert!(!has(&app, "1", false) && !has(&app, "cmd+return", false));
    press(&mut app, "esc");
    assert!(app.rt.app.sheet.is_none() && has(&app, "1", false));
}

#[test]
fn command_return_sends_and_command_period_stops() {
    let (mut app, key) = wide("keys-send", 4);
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type also run the e2e tests");
    press(&mut app, "cmd+return");
    assert!(!app.rt.app.drafts.contains_key(&key));

    let busy = app.rt.app.macs[0].master("shop").unwrap().panes.iter().find(|p| p.busy()).unwrap().pane;
    app.chat(&shop(busy));
    press(&mut app, "cmd+.");
    assert!(app.rt.app.stopping(&shop(busy)));
    assert!(!has(&app, "cmd+.", false), "one stop a turn");
}

#[test]
fn numbers_pick_masters_and_workers_in_the_order_they_are_listed() {
    let (mut app, _) = wide("keys-pick", 1);
    let titles: Vec<String> = app.rt.app.shortcuts(false).into_iter().filter(|s| s.chord.starts_with("cmd+") && s.title.starts_with("Master ")).map(|s| s.title).collect();
    let listed: Vec<String> = app.rt.app.macs.iter().flat_map(|m| &m.saved.masters).take(9).map(|w| format!("Master {}", w.name)).collect();
    assert_eq!(titles, listed);

    let second = app.rt.app.macs[0].saved.masters[1].id.clone();
    press(&mut app, "cmd+2");
    assert_eq!(open_pane(&app).master, second);
    press(&mut app, "alt+cmd+up");
    assert_eq!(open_pane(&app).master, "shop");
    assert!(!has(&app, "alt+cmd+up", false), "the first master has none before it");

    // the first worker listed is one that waits
    press(&mut app, "ctrl+1");
    let key = open_pane(&app);
    assert!(app.ask_of(&key).is_some() && key.master == "shop");
    // and Escape returns to its master
    press(&mut app, "esc");
    let master = app.rt.app.macs[0].master("shop").unwrap().master_pane;
    assert_eq!(open_pane(&app).pane, master);
}

#[test]
fn next_settings_and_the_columns() {
    let (mut app, _) = wide("keys-columns", 1);
    press(&mut app, "cmd+j");
    let first = open_pane(&app);
    assert_eq!(first, app.rt.app.asks()[0].0);
    press(&mut app, "cmd+j");
    assert_eq!(open_pane(&app), app.rt.app.asks()[1].0);

    let workers = app.rt.app.workers_open;
    press(&mut app, "cmd+\\");
    assert_ne!(app.rt.app.workers_open, workers);
    press(&mut app, "shift+cmd+\\");
    assert!(app.rt.app.masters_hidden && app.see().contains("Masters"));
    press(&mut app, "shift+cmd+\\");
    assert!(!app.rt.app.masters_hidden);

    press(&mut app, "cmd+,");
    assert_eq!(app.rt.app.tab, Tab::Settings);
    press(&mut app, "esc");
    assert_eq!(app.rt.app.tab, Tab::Masters);
}

#[test]
fn on_a_phone_escape_is_back() {
    let (mut app, _) = demo(start("keys-phone"), 4);
    press(&mut app, "cmd+[");
    assert!(app.rt.app.open_chat().is_none());
    assert!(!has(&app, "shift+cmd+\\", false));
}

#[test]
fn command_slash_opens_the_commands_and_escape_closes_the_list() {
    let (mut app, _) = wide("keys-slash", 4);
    press(&mut app, "cmd+/");
    assert!(app.rt.app.slash.is_some());
    press(&mut app, "esc");
    assert!(app.rt.app.slash.is_none() && !app.rt.app.drafts.contains_key(&shop(4)));

    // a name typed so far stays, without the list
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type /comp");
    press(&mut app, "esc");
    assert!(app.rt.app.slash.as_ref().is_some_and(|s| s.dismissed));
    assert_eq!(app.rt.app.drafts.get(&shop(4)).map(String::as_str), Some("/comp"));
}
