//! The question card holds still while the pane is stopped on it. A Mac up to 0.12.0 does this to a permission question it does not recognise (a
//! choice that wraps onto a second line): claude's dot blinks, so the question has a new id each time and is withheld while it is new.
mod common;
use common::{start, App};
use ma_mobile::model::Master;
use ma_mobile::Key;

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
