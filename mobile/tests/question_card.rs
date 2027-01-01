//! The question card holds still while the pane is stopped on it. A Mac up to 0.12.0 does this to a permission question it does not recognise (a
//! choice that wraps onto a second line): claude's dot blinks, so the question has a new id each time and is withheld while it is new.
mod common;
use common::{start, App};
use ma_mobile::model::Master;
use ma_mobile::Key;
use serde_json::json;

fn waiting(name: &str) -> (App, Key, Master) {
    let mut app = start(name);
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", 3);
    app.chat(&key);
    let (_, m, _) = app.rt.app.pane(&key).unwrap();
    let mut said = m.clone();
    let p = said.panes.iter_mut().find(|p| p.pane == 3).unwrap();
    p.ui = "dialog".into();
    let ask = p.ask.as_mut().expect("the sample pane asks");
    (ask.id, ask.kind, ask.title, ask.options) = ("first".into(), "dialog".into(), String::new(), vec![]);
    ask.body = std::iter::once("⏺ Deleting the build folder".to_string()).chain((1..60).map(|n| format!("  line {n}"))).collect();
    say(&mut app, said.clone());
    (app, key, said)
}

fn say(app: &mut App, said: Master) {
    app.rt.app.macs.iter_mut().find(|m| m.saved.id == "sample-mbp").unwrap().take(said);
    app.settle();
}

/// How far the question's text is scrolled.
fn offset(app: &mut App) -> f64 {
    let d: serde_json::Value = serde_json::from_str(&app.see()).unwrap();
    let area = d["nodes"].as_array().unwrap().iter().find(|s| s["id"].as_str().is_some_and(|i| i.starts_with("ask:"))).unwrap_or_else(|| panic!("no question: {d}"));
    area["offset"].as_f64().unwrap_or(0.0)
}

#[test]
fn a_question_the_mac_withholds_for_a_moment_stays_on_the_card() {
    let (mut app, key, said) = waiting("card-withheld");
    let mut blink = said.clone();
    blink.panes.iter_mut().find(|p| p.pane == 3).unwrap().ask = None;
    say(&mut app, blink);
    assert_eq!(app.ask_of(&key).as_deref(), Some("first"), "the card left while the pane still waits");
    assert!(app.see().contains("\"Esc\""), "{}", app.see());

    // answered: the pane goes on, and the card goes with it
    let mut answered = said;
    let p = answered.panes.iter_mut().find(|p| p.pane == 3).unwrap();
    (p.ui, p.ask) = ("busy".into(), None);
    say(&mut app, answered);
    assert_eq!(app.ask_of(&key), None);
}

/// A dialog no hook names (claude's plugin recommendation): the Mac reads its numbered choices off the screen, and the phone draws them
/// as buttons; a tap answers with the choice it names, and the card goes when the Mac says the dialog is gone.
/// The sample's api master on its dialog (id `sample-merge`, which the demo answers), stopped on what `edit` puts there.
fn asking(name: &str, edit: impl FnOnce(&mut ma_mobile::model::Ask)) -> (App, Key) {
    let mut app = start(name);
    app.tap("sample");
    let key = Key::new("sample-mini", "api", 1);
    app.chat(&key);
    let mac = app.rt.app.macs.iter_mut().find(|m| m.saved.id == key.mac).unwrap();
    let p = mac.saved.masters.iter_mut().find(|m| m.id == key.master).unwrap().panes.iter_mut().find(|p| p.pane == 1).unwrap();
    p.ui = "dialog".into();
    edit(p.ask.as_mut().unwrap());
    app.settle();
    (app, key)
}

#[test]
fn a_dialog_read_off_the_screen_has_buttons_and_a_tap_answers_it() {
    let (mut app, key) = asking("plugin-card", |ask| {
        (ask.id, ask.kind, ask.title) = ("sample-merge".into(), "dialog".into(), "Would you like to install it?".into());
        ask.body = vec!["Plugin recommendation".into(), "Plugin: Unity".into()];
        ask.options = serde_json::from_value(json!([
            {"n": 1, "text": "No", "cursor": true},
            {"n": 2, "text": "Yes, install", "cursor": false},
            {"n": 3, "text": "No, and don't show plugin installation hints again", "cursor": false},
        ])).unwrap();
    });
    let seen = app.see();
    for want in ["Would you like to install it?", "Plugin: Unity", "Plugin recommendation", "answer:1:sample-merge", "answer:2:sample-merge"] {
        assert!(seen.contains(want), "{want}: {seen}");
    }
    app.answer(&key, 1);
    app.until("the dialog is answered", |a| a.ask_of(&key).is_none());
    assert!(!app.see().contains("Would you like to install it?"), "the card went with the dialog");
}

/// The fallback, for a dialog whose choices cannot be read out: plain keys, and the screen's own highlight line is drawn (so a key moved
/// by the phone shows on the card).
#[test]
fn a_dialog_without_choices_shows_the_highlight_and_takes_keys() {
    let (mut app, key) = asking("fallback-card", |ask| {
        (ask.id, ask.kind, ask.title) = ("sample-merge".into(), "dialog".into(), "Pick a database".into());
        ask.body = vec![
            "Pick a database".into(),
            "  ❯ 1. staging".into(),
            "    2. production".into(),
            "  enter to select · esc to cancel".into(),
        ];
        ask.options = vec![];
    });
    let seen = app.see();
    for want in ["Pick a database", "❯ 1. staging", "key:Down:sample-merge", "key:Enter:sample-merge", "key:Esc:sample-merge"] {
        assert!(seen.contains(want), "{want}: {seen}");
    }
    // a key is sent for the question on screen; the Mac moves the highlight, and the card says so
    app.tap("key:Down:sample-merge");
    {
        let mac = app.rt.app.macs.iter_mut().find(|m| m.saved.id == key.mac).unwrap();
        let p = mac.saved.masters.iter_mut().find(|m| m.id == key.master).unwrap().panes.iter_mut().find(|p| p.pane == 1).unwrap();
        p.ask.as_mut().unwrap().body = vec![
            "Pick a database".into(),
            "    1. staging".into(),
            "  ❯ 2. production".into(),
            "  enter to select · esc to cancel".into(),
        ];
    }
    app.settle();
    let seen = app.see();
    assert!(seen.contains("❯ 2. production") && !seen.contains("❯ 1. staging"), "the card shows where the highlight went: {seen}");
    // answered on the Mac: the card goes
    {
        let mac = app.rt.app.macs.iter_mut().find(|m| m.saved.id == key.mac).unwrap();
        let p = mac.saved.masters.iter_mut().find(|m| m.id == key.master).unwrap().panes.iter_mut().find(|p| p.pane == 1).unwrap();
        (p.ui, p.ask) = ("busy".into(), None);
    }
    app.settle();
    assert_eq!(app.ask_of(&key), None);
}

#[test]
fn the_same_question_under_a_new_id_keeps_its_place() {
    let (mut app, key, mut said) = waiting("card-blink");
    app.cmd("drag 180 560 180 420");
    let at = offset(&mut app);
    assert!(at > 0.0, "the question scrolls");
    let ask = said.panes.iter_mut().find(|p| p.pane == 3).unwrap().ask.as_mut().unwrap();
    (ask.id, ask.body[0]) = ("second".into(), "  Deleting the build folder".into());
    say(&mut app, said.clone());
    assert_eq!(app.ask_of(&key).as_deref(), Some("second"), "an answer names what the Mac asks now");
    assert_eq!(offset(&mut app), at, "the card jumped back to its top");

    // another question starts at its own top
    let ask = said.panes.iter_mut().find(|p| p.pane == 3).unwrap().ask.as_mut().unwrap();
    (ask.id, ask.body[1]) = ("third".into(), "  rm -rf dist".into());
    say(&mut app, said);
    assert_eq!(offset(&mut app), 0.0);
}
