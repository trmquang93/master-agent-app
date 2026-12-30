//! Saving the picture on the full screen: the phone's photo library gets its source's pixels, and a save, a refusal or a failure says so.
mod common;
use base64::Engine as _;
use common::{start, App};
use ma_mobile::model::Entry;
use ma_mobile::photos::Photos;
use ma_mobile::{pictures, Action, Key};
use rustcanvas::PluginEvent;
use serde_json::json;

fn shop() -> Key {
    Key::new("sample-mbp", "shop", 2)
}

/// A PNG of its own colour, in base64, under id `p1`.
fn png(rgb: u8) -> String {
    let (w, h) = (41u32, 80u32);
    let mut bytes = Vec::new();
    let mut enc = png::Encoder::new(&mut bytes, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&vec![rgb; (w * h * 3) as usize]).unwrap();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// A chat of one picture, opened full screen.
fn open(name: &str) -> (App, String) {
    let mut app = start(name);
    app.tap("sample");
    app.chat(&shop());
    let light = png(1);
    let e: Entry = serde_json::from_value(json!({"o": 1, "k": "assistant", "text": "Here.", "pics": [{"d": light, "id": "p1", "w": 41, "h": 80}]})).unwrap();
    app.rt.app.chats.get_mut(&shop()).unwrap().items = vec![e];
    app.act(Action::Noop);
    let pic = app.rt.app.pictures.iter().find(|(_, s)| s.0 == 41).map(|(name, _)| name.clone()).expect("the picture is drawn");
    app.act(Action::ViewPic(pic));
    (app, light)
}

fn toast(app: &App) -> String {
    app.rt.app.toast.as_ref().map(|(t, _)| t.clone()).unwrap_or_default()
}

#[test]
fn saving_a_picture_hands_its_source_to_the_photo_library_and_says_so() {
    let (mut app, light) = open("save-full");
    assert!(app.see().contains("save-pic"), "the save button is on the picture: {}", app.see());
    app.tap("save-pic");
    assert_eq!(app.rt.plugin::<Photos>().unwrap().saved, [light.clone()], "the picture shown is sent");
    app.rt.deliver(vec![PluginEvent::new("photos", "saved", &json!({}))]);
    app.settle();
    assert_eq!(toast(&app), "Saved to Photos.");
    assert!(app.see().contains("Saved to Photos."), "the toast is on the screen: {}", app.see());

    // the source's own pixels arrive: they are what is saved, not the chat's light copy
    let source = png(2);
    app.rt.app.full = Some(pictures::Full { key: shop(), id: "p1".into(), name: "full:p1".into(), d: source.clone() });
    app.settle();
    app.tap("save-pic");
    assert_eq!(app.rt.plugin::<Photos>().unwrap().saved, [light, source]);
}

#[test]
fn a_refused_or_failed_save_says_why() {
    let (mut app, _) = open("save-refused");
    app.tap("save-pic");
    app.rt.deliver(vec![PluginEvent::new("photos", "save_denied", &json!({}))]);
    app.settle();
    assert_eq!(toast(&app), "Allow adding photos in Settings to save pictures.");
    assert!(app.see().contains("Allow adding photos in Settings to save pictures."), "{}", app.see());

    app.rt.deliver(vec![PluginEvent::new("photos", "save_failed", &json!({"error": "Disk full"}))]);
    app.settle();
    assert_eq!(toast(&app), "The picture could not be saved: Disk full");

    app.rt.deliver(vec![PluginEvent::new("photos", "save_failed", &json!({}))]);
    app.settle();
    assert_eq!(toast(&app), "The picture could not be saved.");
}

#[test]
fn a_save_with_nothing_on_the_full_screen_is_not_sent() {
    let mut app = start("save-nothing");
    app.act(Action::SavePic);
    assert!(app.rt.plugin::<Photos>().unwrap().saved.is_empty());
}
