//! The Android build of the screens: the phone's own things are called by their Android names, remote access is sold through
//! Google Play, and nothing names Apple's store or its devices.
mod common;
use common::{start, App};
use ma_mobile::{Action, Fail, Key, Mac, Screen, Tab};
use serde_json::json;

/// Words that name Apple's things; none of them may be on an Android screen.
const APPLE: [&str; 6] = ["iPhone", "iPad", "Face ID", "App Store", "Apple", "Keychain"];

fn android(name: &str) -> App {
    let mut app = start(name);
    app.rt.app.android = true;
    app.rt.app.relay = Some("https://relay.example".into());
    app.settle();
    app
}

fn clean(app: &mut App, what: &str) {
    let seen = app.see();
    for word in APPLE {
        assert!(!seen.contains(word), "{what} names {word}: {seen}");
    }
}

/// A paired Mac that is out of reach, whose relay asks for the subscription.
fn out_of_reach(app: &mut App) {
    let mut mac = Mac::default();
    mac.saved.id = "m1".into();
    mac.saved.name = "Studio".into();
    mac.pass_needed = true;
    app.rt.app.macs.push(mac);
    app.settle();
}

#[test]
fn settings_name_the_phone_the_android_way_and_sell_remote_access() {
    let mut app = android("android-settings");
    out_of_reach(&mut app);
    app.act(Action::Tab(Tab::Settings));
    let seen = app.see();
    assert!(seen.contains("Screen lock to open a session"), "{seen}");
    assert!(seen.contains("Get remote access") && seen.contains("Restore purchases"), "{seen}");
    assert!(!seen.contains("Redeem code"), "Google Play has no in-app redeem sheet: {seen}");
    clean(&mut app, "settings");
}

#[test]
fn a_mac_out_of_reach_offers_remote_access_and_the_sheet_speaks_of_google_play() {
    let mut app = android("android-home");
    out_of_reach(&mut app);
    let seen = app.see();
    assert!(seen.contains("away from its Wi-Fi") && seen.contains("Get remote access"), "{seen}");
    clean(&mut app, "home");

    app.cmd("plugin remote calls");
    app.tap("subscribe");
    app.cmd(&format!("plugin remote state {}", json!({ "price": "$0.99", "yearly": "$9.99", "trial": true })));
    let sheet = app.see();
    for words in [
        "Monthly", "Yearly", "$0.99 /month", "$9.99 /year", "All your Macs · 7 days free", "7 days free, then $0.99 a month.",
        "Cancel any time in Google Play.", "Try 7 days free", "Restore purchases", "Terms of Use", "Privacy Policy",
    ] {
        assert!(sheet.contains(words), "{words} is not on the sheet: {sheet}");
    }
    clean(&mut app, "sheet");

    // the yearly plan has its own free week and names Google Play as the store
    app.tap("plan:yearly");
    let yearly = app.see();
    for words in ["Renews every year", "7 days free, then $9.99 a year.", "Cancel any time in Google Play.", "Try 7 days free", "All your Macs · 7 days free"] {
        assert!(yearly.contains(words), "{words} is not on the yearly sheet: {yearly}");
    }
    assert!(yearly.contains("All your Macs · 7 days free") && !yearly.contains("iPhone"), "{yearly}");
    app.tap("buy");
    app.tap("restore");
    let calls = app.cmd("plugin remote calls");
    assert!(calls.contains("\"buy:yearly\"") && calls.contains("\"restore\""), "{calls}");
    clean(&mut app, "yearly sheet");

    // no free week from Play: both plans read plain, with Subscribe
    app.cmd(&format!("plugin remote state {}", json!({ "price": "$0.99", "yearly": "$9.99", "trial": false })));
    let plain = app.see();
    assert!(plain.contains("Renews every year at $9.99") && plain.contains("Subscribe") && !plain.contains("7 days free") && !plain.contains("Try 7 days free") && plain.contains("All your Macs · Android phone"), "{plain}");
}

#[test]
fn an_android_subscription_running_shows_its_plan_and_how_to_manage_it() {
    let mut app = android("android-subscribed");
    app.act(Action::Tab(Tab::Settings));
    let until = ma_mobile::now_ms() + 30 * 24 * 3600 * 1000;
    app.cmd(&format!("plugin remote state {}", json!({ "price": "$0.99", "yearly": "$9.99", "plan": "yearly", "active": true, "until": until, "renews": true, "token": "play-token", "product": "remote.yearly" })));
    let seen = app.see();
    for words in ["Subscribed", "$9.99 a year", "Manage subscription", "Restore purchases"] {
        assert!(seen.contains(words), "{words} is not in the settings: {seen}");
    }
    assert!(!seen.contains("Redeem code"), "{seen}");
    clean(&mut app, "subscribed");
}

#[test]
fn a_locked_chat_and_a_refused_camera_name_android_things() {
    let mut app = android("android-texts");
    app.act(Action::Sample);
    // Face ID's stand-in refuses: the session stays locked and says what opens it
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.chat(&Key::new("sample-mbp", "shop", 2));
    clean(&mut app, "chat");
    let mut app = android("android-camera");
    app.cmd("plugin qr set {\"fail\":\"denied\"}");
    app.tap("pair");
    let seen = app.see();
    assert_eq!(app.rt.app.nav.top(), &Screen::PairFail(Fail::Camera), "{seen}");
    assert!(seen.contains("camera"), "{seen}");
    clean(&mut app, "camera refused");
}
