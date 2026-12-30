//! The card of claude's question tool: the question and every choice with what it means as buttons, the call's other questions, a typed
//! answer and cancel; none of the Mac's screen. An older Mac says nothing of a form and is drawn as before.
mod common;
use common::{start, App};
use ma_mobile::model::Form;
use ma_mobile::Key;
use serde_json::{json, Value};

// (short: a line that wraps is two texts on screen)
const QUESTION: &str = "When should the export start?";

fn form() -> Value {
    json!({"tabs": [{"h": "Start", "done": false}, {"h": "Formats", "done": true}], "at": 0, "question": QUESTION, "header": "Start", "multi": false, "review": false, "text": "", "answers": [], "rows": [
        {"kind": "choice", "label": "On click (Recommended)", "desc": "Only when someone clicks Export", "on": false},
        {"kind": "choice", "label": "After 1 minute", "desc": "Leaves time to change", "on": false},
        {"kind": "other", "label": "Type something", "desc": "", "on": false},
        {"kind": "cancel", "label": "Cancel", "desc": "", "on": false}]})
}

/// The sample's api master, stopped on `form`.
fn asked(name: &str, form: Value) -> (App, Key) {
    let mut app = start(name);
    app.tap("sample");
    let key = Key::new("sample-mini", "api", 1);
    app.chat(&key);
    let mac = app.rt.app.macs.iter_mut().find(|m| m.saved.id == key.mac).unwrap();
    let ask = mac.saved.masters.iter_mut().find(|m| m.id == key.master).unwrap().panes.iter_mut().find(|p| p.pane == 1).unwrap().ask.as_mut().unwrap();
    let rows = form["rows"].as_array().unwrap().len();
    ask.options = (0..rows).map(|i| serde_json::from_value(json!({"text": format!("row {i}"), "cursor": i == 0})).unwrap()).collect();
    (ask.title, ask.body) = (form["question"].as_str().unwrap().into(), vec!["a line of the Mac's screen".into()]);
    ask.form = Some(serde_json::from_value::<Form>(form).unwrap());
    app.settle();
    (app, key)
}

#[test]
fn every_choice_is_a_button_with_its_description_and_the_screen_is_not_shown() {
    let (mut app, key) = asked("form-card", form());
    let id = app.ask_of(&key).unwrap();
    let seen = app.see();
    for said in ["Question 1 of 2", QUESTION, "On click (Recommended)", "Only when someone clicks Export", "Leaves time to change", "Type something else", "✓ Formats", "Cancel the question"] {
        assert!(seen.contains(said), "{said}: {seen}");
    }
    for hit in [format!("answer:0:{id}"), format!("answer:1:{id}"), format!("other:{id}"), format!("answer:3:{id}"), format!("turn:1:{id}"), format!("turn:2:{id}")] {
        assert!(seen.contains(&hit), "{hit}: {seen}");
    }
    assert!(!seen.contains("a line of the Mac's screen") && !seen.contains("\"Enter\"") && !seen.contains("row 0"), "{seen}");
    app.answer(&key, 1);
    app.until("the answer goes", |a| a.ask_of(&key).is_none());
}

#[test]
fn a_typed_answer_is_sent_with_its_row() {
    // (the sample's question has two choices: the field's row is its second)
    let mut one = form();
    one["rows"].as_array_mut().unwrap().remove(1);
    let (mut app, key) = asked("form-typed", one);
    let id = app.ask_of(&key).unwrap();
    app.tap(&format!("other:{id}"));
    let seen = app.see();
    assert!(seen.contains("Back to the choices") && !seen.contains(&format!("answer:0:{id}")), "{seen}");
    assert!(!seen.contains(&format!("reply:1:{id}")), "nothing to send yet: {seen}");
    app.cmd("type When the export is ready");
    app.tap(&format!("reply:1:{id}"));
    app.until("the answer goes", |a| a.ask_of(&key).is_none());
    assert!(app.see().contains("When the export is ready"), "the demo says what was answered: {}", app.see());
}

#[test]
fn the_review_page_sends_or_cancels() {
    let review = json!({"tabs": [{"h": "Start", "done": true}], "at": 1, "question": "Submit your answers?", "review": true, "answers": [{"h": "Start", "a": "On click (Recommended)"}], "rows": [
        {"kind": "choice", "label": "Submit answers"}, {"kind": "choice", "label": "Cancel"}]});
    let (mut app, key) = asked("form-review", review);
    let id = app.ask_of(&key).unwrap();
    let seen = app.see();
    for said in ["Review your answers", "On click (Recommended)", "Submit answers", "Cancel the question", &format!("turn:-1:{id}")] {
        assert!(seen.contains(said), "{said}: {seen}");
    }
}

/// An older Mac: no form, the lines and the options as before.
#[test]
fn a_question_without_a_form_is_drawn_as_before() {
    let mut app = start("form-none");
    app.tap("sample");
    let key = Key::new("sample-mini", "api", 1);
    app.chat(&key);
    let id = app.ask_of(&key).unwrap();
    let seen = app.see();
    assert!(seen.contains("Merge now") && seen.contains(&format!("answer:1:{id}")) && !seen.contains("Cancel the question"), "{seen}");
}

/// A multiple choice whose text field is what `text` says, on a pane that takes `max` characters.
fn multi(text: &str, max: usize) -> Value {
    json!({"tabs": [], "at": null, "question": QUESTION, "header": "Start", "multi": true, "review": false, "text": text, "answers": [], "max": max, "rows": [
        {"kind": "choice", "label": "CSV", "desc": "For spreadsheets", "on": false},
        {"kind": "other", "label": "Type something", "desc": "", "on": !text.is_empty()},
        {"kind": "submit", "label": "Submit", "desc": "", "on": false},
        {"kind": "cancel", "label": "Cancel", "desc": "", "on": false}]})
}

/// Writing an answer is using the app: the Face ID lock must not cut in under the keyboard.
#[test]
fn typing_an_answer_starts_the_idle_time_again() {
    let (mut app, key) = asked("form-idle", form());
    app.wait(0);
    let id = app.ask_of(&key).unwrap();
    app.tap(&format!("other:{id}"));
    app.wait(240);
    app.cmd("type Still writing");
    app.wait(240);
    assert!(!app.see().contains("unlock:") && app.see().contains("Back to the choices"), "{}", app.see());
}

#[test]
fn an_added_answer_is_taken_out_by_emptying_its_box() {
    let (mut app, key) = asked("form-remove", multi("XML", 0));
    let id = app.ask_of(&key).unwrap();
    app.tap(&format!("other:{id}"));
    assert!(app.see().contains("Add this answer"), "{}", app.see());
    for _ in 0.."XML".len() {
        app.cmd("key Backspace");
    }
    let seen = app.see();
    assert!(seen.contains("Remove this answer") && seen.contains(&format!("reply:1:{id}")), "{seen}");
    app.tap(&format!("reply:1:{id}"));
    app.until("the empty answer goes", |a| a.ask_of(&key).is_none());
}

/// The Mac refuses a longer one with nothing typed: the person hears it before sending.
#[test]
fn an_answer_too_long_for_the_mac_is_told_and_not_sent() {
    for (max, longest) in [(10, 10), (0, 2000)] {
        let (mut app, key) = asked(&format!("form-long-{max}"), multi("", max));
        let id = app.ask_of(&key).unwrap();
        app.tap(&format!("other:{id}"));
        app.cmd(&format!("type {}", "a".repeat(longest)));
        assert!(app.see().contains(&format!("reply:1:{id}")), "{}", app.see());
        app.cmd("type b");
        let seen = app.see();
        assert!(seen.contains(&format!("Too long: {} of {longest} characters", longest + 1)) && !seen.contains(&format!("reply:1:{id}")), "{seen}");
        app.act(ma_mobile::Action::Reply(1, id.clone()));
        assert_eq!(app.ask_of(&key).as_deref(), Some(id.as_str()), "it went all the same");
    }
}
