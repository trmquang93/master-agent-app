//! The check is asked only after the person has done nothing for longer than the minutes chosen.
mod common;
use common::{start, App};
use ma_mobile::{Action, Key, Switch, Tab};
use rustcanvas::PluginEvent;

fn shop(pane: u64) -> Key {
    Key::new("sample-mbp", "shop", pane)
}

/// The demo with one session opened by a passed check; from here on a prompt, if one comes, is refused.
fn opened(name: &str) -> App {
    let mut app = start(name);
    // the clocks stand still: only `wait` moves them
    app.wait(0);
    app.tap("sample");
    app.chat(&shop(2));
    assert!(!app.rt.app.locked());
    refuse(&mut app);
    app
}

fn refuse(app: &mut App) {
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
}

fn accept(app: &mut App) {
    app.cmd("plugin biometric set {}");
}

/// Opens another session and says whether it was shown without a passed check.
fn opens_unasked(app: &mut App) -> bool {
    app.chat(&shop(4));
    !app.see().contains("unlock:")
}

#[test]
fn five_minutes_by_default_then_it_asks() {
    let mut app = opened("idle-default");
    app.wait(299);
    assert!(opens_unasked(&mut app), "{}", app.see());

    let mut app = opened("idle-default-over");
    app.wait(301);
    // the screen left open locks by itself, with no tap
    assert!(app.see().contains("unlock:") && !app.see().contains("answer:"), "{}", app.see());
    assert!(!opens_unasked(&mut app), "{}", app.see());
    let ask = app.ask_of(&shop(2)).unwrap();
    app.act(Action::Answer(0, ask));
    assert!(app.ask_of(&shop(2)).is_some(), "an answer went out after the time ran out");
}

#[test]
fn a_tap_typing_and_a_scroll_each_start_the_time_again() {
    let mut app = opened("idle-tap");
    app.wait(240);
    app.act(Action::Back);
    app.wait(240);
    assert!(opens_unasked(&mut app), "a tap: {}", app.see());

    app.wait(240);
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type hi");
    app.wait(240);
    assert!(opens_unasked(&mut app), "typing: {}", app.see());

    // a scroll runs no action: the host says it
    app.wait(240);
    ma_mobile::user_active();
    app.settle();
    app.wait(240);
    assert!(opens_unasked(&mut app), "a scroll: {}", app.see());
}

#[test]
fn what_comes_after_the_time_ran_out_renews_nothing() {
    let mut app = opened("idle-late");
    app.wait(301);
    app.act(Action::Tab(Tab::Settings));
    ma_mobile::user_active();
    app.settle();
    app.act(Action::Tab(Tab::Masters));
    assert!(!opens_unasked(&mut app), "{}", app.see());
    // and a passed check does
    accept(&mut app);
    app.tap("unlock:sample-mbp/shop/4");
    refuse(&mut app);
    app.wait(299);
    assert!(opens_unasked(&mut app), "{}", app.see());
}

#[test]
fn time_in_the_background_is_time_of_doing_nothing() {
    let mut app = opened("idle-back");
    app.cmd("plugin lifecycle Background");
    assert!(app.rt.app.locked(), "nothing to read in the app switcher");
    app.wait(299);
    app.cmd("plugin lifecycle Foreground");
    assert!(!app.rt.app.locked() && !app.see().contains("unlock:"), "{}", app.see());

    app.cmd("plugin lifecycle Background");
    app.wait(2);
    app.cmd("plugin lifecycle Foreground");
    assert!(app.see().contains("unlock:") && !app.see().contains("answer:"), "{}", app.see());
}

#[test]
fn a_killed_app_asks_only_after_the_time() {
    for (wait, unasked) in [(240, true), (301, false)] {
        let mut app = opened(&format!("idle-killed-{wait}"));
        app.restart();
        app.wait(wait);
        refuse(&mut app);
        app.tap("sample");
        assert_eq!(opens_unasked(&mut app), unasked, "after {wait} s: {}", app.see());
    }
}

#[test]
fn a_clock_that_changed_or_a_phone_that_started_again_asks() {
    for (name, wall, boot) in [("back", -3600, 60), ("forward", 3600, 60), ("restart", 60, -100_000_000)] {
        let mut app = opened(&format!("idle-clock-{name}"));
        app.clocks(wall, boot);
        assert!(app.rt.app.locked(), "{name}");
        // setting the clock back again brings nothing back
        app.clocks(-wall, -boot);
        assert!(app.rt.app.locked(), "{name}, undone");
    }
}

#[test]
fn a_waiting_thread_locks_a_screen_left_alone() {
    let mut app = opened("idle-wake");
    let now = ma_mobile::idle::now();
    app.rt.app.clock = Some(ma_mobile::idle::At { wall: now.wall + 301_000, boot: now.boot + 301_000 });
    app.rt.deliver(vec![PluginEvent::new("idle", "due", &serde_json::json!({}))]);
    app.settle();
    assert!(app.see().contains("unlock:"), "{}", app.see());
}

#[test]
fn waiting_longer_takes_face_id_and_shorter_does_not() {
    let mut app = start("idle-choice");
    app.tap("sample");
    app.act(Action::Tab(Tab::Settings));
    assert_eq!(app.rt.app.settings.idle_minutes, 5);
    refuse(&mut app);
    for longer in [10, 15] {
        app.act(Action::IdleMinutes(longer));
        assert_eq!(app.rt.app.settings.idle_minutes, 5, "{longer} without Face ID");
    }
    accept(&mut app);
    app.cmd("do idle:15");
    assert_eq!(app.rt.app.settings.idle_minutes, 15);
    refuse(&mut app);
    app.act(Action::IdleMinutes(10));
    assert_eq!(app.rt.app.settings.idle_minutes, 10, "shorter asks nothing");
    app.act(Action::IdleMinutes(600));
    assert_eq!(app.rt.app.settings.idle_minutes, 10, "only 5, 10 and 15");
    app.restart();
    assert_eq!(app.rt.app.settings.idle_minutes, 10, "kept");
}

#[test]
fn the_chosen_minutes_are_the_ones_counted() {
    for minutes in [10, 15] {
        let mut app = start(&format!("idle-{minutes}"));
        app.wait(0);
        app.tap("sample");
        app.act(Action::IdleMinutes(minutes));
        app.chat(&shop(2));
        refuse(&mut app);
        app.wait(i64::from(minutes) * 60 - 1);
        assert!(opens_unasked(&mut app), "{minutes}: {}", app.see());
        app.wait(i64::from(minutes) * 60 + 1);
        assert!(app.see().contains("unlock:"), "{minutes}: {}", app.see());
    }
}

#[test]
fn the_check_switched_on_again_asks() {
    let mut app = start("idle-toggle");
    app.tap("sample");
    app.act(Action::Toggle(Switch::FaceId));
    app.act(Action::Tab(Tab::Settings));
    assert!(!app.see().contains("idle:"), "no minutes to choose with the check off: {}", app.see());
    app.act(Action::Toggle(Switch::FaceId));
    assert!(app.see().contains("idle:5") && app.see().contains("idle:15"), "{}", app.see());
    refuse(&mut app);
    app.act(Action::Tab(Tab::Masters));
    assert!(!opens_unasked(&mut app), "{}", app.see());
}
