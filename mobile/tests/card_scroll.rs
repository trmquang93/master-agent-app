//! A command longer than the box on the permission card scrolls to its end and stays there, also while claude counts down inside the dialog.
mod common;
use common::{start, App};
use ma_mobile::model::Master;
use ma_mobile::Key;

fn say(app: &mut App, said: &Master) {
    app.rt.app.macs.iter_mut().find(|m| m.saved.id == "sample-mbp").unwrap().take(said.clone());
    app.settle();
}

/// The offset of the command box, and how far it can go.
fn scroll(app: &mut App) -> (f64, f64) {
    let d: serde_json::Value = serde_json::from_str(&app.see()).unwrap();
    let area = d["nodes"].as_array().unwrap().iter().find(|s| s["id"].as_str().is_some_and(|i| i.starts_with("ask:"))).unwrap_or_else(|| panic!("no question: {d}"));
    (area["offset"].as_f64().unwrap(), area["max_offset"].as_f64().unwrap())
}

/// `warning` is what stands under the command at a given moment.
fn keeps_its_end(name: &str, warning: impl Fn(&str) -> Vec<String>) {
    let mut app = start(name);
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", 3);
    app.chat(&key);
    let mut said = app.rt.app.pane(&key).unwrap().1.clone();
    let body = |time: &str| std::iter::once("Bash command".to_string()).chain((1..60).map(|n| format!("line {n}"))).chain(warning(time)).collect::<Vec<_>>();
    let mut at = |app: &mut App, time: &str| {
        said.panes.iter_mut().find(|p| p.pane == 3).unwrap().ask.as_mut().unwrap().body = body(time);
        say(app, &said);
    };
    at(&mut app, "1:45");
    for _ in 0..8 {
        app.cmd("drag 180 500 180 200");
    }
    app.wait(1);
    let (end, max) = scroll(&mut app);
    assert!(max > 0.0 && end == max, "the command scrolls to its end: {end} of {max}");
    for time in ["1:44", "1:00", "0:09"] {
        app.wait(1);
        at(&mut app, time);
        assert_eq!(scroll(&mut app).0, end, "the card jumped at {time}");
    }
}

#[test]
fn a_countdown_under_the_command_does_not_move_it() {
    keeps_its_end("card-countdown", |t| vec![format!("⚠ Claude Code will automatically block this request in {t}, to avoid holding up an unattended session")]);
}

/// A narrow pane on the Mac wraps the sentence.
#[test]
fn a_wrapped_countdown_does_not_move_it() {
    keeps_its_end("card-countdown-wrapped", |t| vec!["⚠ Claude Code will automatically block this".into(), format!("request in {t}, to avoid holding up an unattended"), "session".into()]);
}

#[test]
fn the_question_tools_countdown_does_not_move_it() {
    keeps_its_end("card-auto-continue", |t| vec![format!("auto-continue in {}s · any key to stay", t.replace(':', ""))]);
}
