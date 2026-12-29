//! The prompt claude suggests: a bubble that a double tap sends, once, and that a single tap leaves alone.
mod common;
use common::{start, App};
use ma_mobile::model::{Master, Suggestion};
use ma_mobile::{Action, Key};
use std::time::Duration;

const TEXT: &str = "run the tests";

fn pane_mut<'a>(app: &'a mut App, key: &Key) -> &'a mut ma_mobile::model::Pane {
    let mac = app.rt.app.macs.iter_mut().find(|m| m.saved.id == key.mac).unwrap();
    let master = mac.saved.masters.iter_mut().find(|m| m.id == key.master).unwrap();
    master.panes.iter_mut().find(|p| p.pane == key.pane).unwrap()
}

fn suggest(app: &mut App, key: &Key, text: &str, turn: u64) {
    pane_mut(app, key).suggestion = Some(Suggestion { text: text.into(), turn });
    app.settle();
}

/// An idle worker's chat, with claude's suggestion in it.
fn shop(name: &str) -> (App, Key) {
    let mut app = start(name);
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", 6);
    app.chat(&key);
    assert!(!app.rt.app.pane(&key).unwrap().2.busy());
    suggest(&mut app, &key, TEXT, 1);
    (app, key)
}

fn said(app: &App, key: &Key, text: &str) -> usize {
    app.rt.app.chats[key].items.iter().filter(|e| e.k == "user" && e.text == text).count() + app.rt.app.outbox.iter().filter(|o| o.text == text).count()
}

fn tap_id(key: &Key, turn: u64) -> String {
    format!("suggest:{turn}@{}/{}/{}", key.mac, key.master, key.pane)
}

fn shown(app: &mut App) -> bool {
    app.see().contains("suggest:")
}

#[test]
fn a_double_tap_sends_the_suggestion_once() {
    let (mut app, key) = shop("suggest-double");
    let seen = app.see();
    assert!(seen.contains("Suggestion: run the tests. Double click to send"), "{seen}");
    app.tap(&tap_id(&key, 1));
    assert_eq!(said(&app, &key, TEXT), 0, "one tap sends nothing");
    assert!(shown(&mut app));
    app.tap(&tap_id(&key, 1));
    assert_eq!(said(&app, &key, TEXT), 1);
    assert!(!shown(&mut app), "it is said now");
    // a Mac that still tells of it for a moment, and taps that were on their way
    suggest(&mut app, &key, TEXT, 1);
    for _ in 0..2 {
        app.act(Action::Suggestion(key.clone(), 1));
    }
    assert_eq!(said(&app, &key, TEXT), 1);
    assert!(!shown(&mut app));
}

#[test]
fn two_slow_taps_send_nothing() {
    let (mut app, key) = shop("suggest-slow");
    app.tap(&tap_id(&key, 1));
    std::thread::sleep(Duration::from_millis(700));
    app.tap(&tap_id(&key, 1));
    assert_eq!(said(&app, &key, TEXT), 0);
    assert!(shown(&mut app));
}

#[test]
fn a_suggestion_that_was_replaced_is_not_sent_by_the_tap_that_began_on_it() {
    let (mut app, key) = shop("suggest-replaced");
    app.tap(&tap_id(&key, 1));
    suggest(&mut app, &key, "commit it", 1);
    app.tap(&tap_id(&key, 1));
    assert_eq!(said(&app, &key, TEXT) + said(&app, &key, "commit it"), 0);
    app.tap(&tap_id(&key, 1));
    assert_eq!(said(&app, &key, "commit it"), 1, "exactly the one shown");
}

#[test]
fn it_goes_away_while_something_else_is_being_said_or_done() {
    let (mut app, key) = shop("suggest-away");
    app.cmd("focus composer:sample-mbp/shop/6");
    app.cmd("type no,");
    assert!(!shown(&mut app), "typing");
    app.rt.app.drafts.clear();
    app.settle();
    assert!(shown(&mut app), "the box is empty again");

    pane_mut(&mut app, &key).ui = "busy".into();
    app.settle();
    assert!(!shown(&mut app), "claude is working");
    pane_mut(&mut app, &key).ui = "idle".into();
    pane_mut(&mut app, &key).suggestion = None;
    app.settle();
    assert!(!shown(&mut app), "the Mac tells of none");

    // the same words after a later turn
    suggest(&mut app, &key, TEXT, 2);
    assert!(shown(&mut app));
    app.rt.app.drafts.insert(key.clone(), "something else".into());
    app.act(Action::Send);
    assert_eq!(said(&app, &key, "something else"), 1);
    pane_mut(&mut app, &key).ui = "idle".into();
    suggest(&mut app, &key, TEXT, 2);
    assert!(!shown(&mut app), "something else was sent over it");
}

#[test]
fn a_phone_that_may_only_view_is_offered_nothing() {
    let (mut app, _) = shop("suggest-view");
    app.rt.app.macs.iter_mut().for_each(|m| m.saved.mode = "view".into());
    app.settle();
    assert!(!shown(&mut app));
}

/// An older Mac says nothing of a suggestion; the text of a newer one's is chat text, which the phone does not store.
#[test]
fn an_older_mac_has_none_and_none_is_stored() {
    let window = |extra: &str| -> Master { serde_json::from_str(&format!(r#"{{"id":"w","panes":[{{"pane":1,"ui":"idle"{extra}}}]}}"#)).unwrap() };
    assert_eq!(window("").panes[0].suggestion, None);
    let told = window(r#","suggestion":{"text":"run the tests","turn":3},"unheard_of":true"#);
    assert_eq!(told.panes[0].suggestion, Some(Suggestion { text: TEXT.into(), turn: 3 }));
    assert!(!serde_json::to_string(&told).unwrap().contains(TEXT));
}
