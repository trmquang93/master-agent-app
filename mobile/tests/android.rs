//! The Android build of the screens: the phone's own things are called by their Android names, and nothing offers a purchase
//! the app cannot make (remote access is sold through the App Store only).
mod common;
use common::{start, App};
use ma_mobile::{Action, Fail, Key, Mac, Screen, Tab};

/// Words that name Apple's things; none of them may be on an Android screen.
const APPLE: [&str; 6] = ["iPhone", "iPad", "Face ID", "App Store", "Apple", "Keychain"];

fn android(name: &str) -> App {
    let mut app = start(name);
    app.rt.app.android = true;
    app.settle();
    app
}

fn clean(app: &mut App, what: &str) {
    let seen = app.see();
    for word in APPLE {
        assert!(!seen.contains(word), "{what} names {word}: {seen}");
    }
}

/// A paired Mac that is out of reach, whose relay asks for the App Store's subscription.
fn out_of_reach(app: &mut App) {
    let mut mac = Mac::default();
    mac.saved.id = "m1".into();
    mac.saved.name = "Studio".into();
    mac.pass_needed = true;
    app.rt.app.macs.push(mac);
    app.settle();
}

#[test]
fn settings_name_the_phone_the_android_way_and_sell_nothing() {
    let mut app = android("android-settings");
    out_of_reach(&mut app);
    app.act(Action::Tab(Tab::Settings));
    let seen = app.see();
    assert!(seen.contains("Screen lock to open a session"), "{seen}");
    assert!(!seen.contains("Get remote access") && !seen.contains("Restore purchases"), "{seen}");
    clean(&mut app, "settings");
}

#[test]
fn a_mac_out_of_reach_is_not_offered_a_subscription() {
    let mut app = android("android-home");
    out_of_reach(&mut app);
    let seen = app.see();
    assert!(seen.contains("away from its Wi-Fi"), "{seen}");
    assert!(!seen.contains("Get remote access"), "{seen}");
    clean(&mut app, "home");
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
