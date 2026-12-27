//! A picture pasted into the message box: the host hands it over as the picker does (the `picked` event of `photos`).
mod common;
use base64::Engine as _;
use common::{start, App};
use ma_mobile::Key;
use rustcanvas::PluginEvent;

fn chat(name: &str) -> (App, Key) {
    let mut app = start(name);
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", 4);
    app.chat(&key);
    (app, key)
}

fn paste(app: &mut App, pictures: usize) {
    let d = base64::engine::general_purpose::STANDARD.encode(include_bytes!("../src/sample-shot.jpg"));
    app.rt.deliver(vec![PluginEvent::new("photos", "picked", &serde_json::json!({ "images": vec![d; pictures] }))]);
    app.settle();
}

fn previews(app: &App) -> Vec<(u32, u32)> {
    app.rt.app.pictures.iter().filter(|(name, _)| name.starts_with("att:")).map(|(_, size)| *size).collect()
}

#[test]
fn a_pasted_picture_is_previewed_can_be_removed_and_goes_without_words() {
    let (mut app, key) = chat("paste");
    paste(&mut app, 1);
    assert_eq!(previews(&app), [(168, 168)], "a small square of the picture, not a name for it");
    assert!(app.see().contains("Remove Photo 1"), "{}", app.see());
    app.tap("drop-photo:0");
    assert!(app.rt.app.photos.is_empty() && previews(&app).is_empty(), "removed, and the canvas lets it go");

    paste(&mut app, 1);
    app.tap("send");
    assert!(app.rt.app.photos.is_empty() && previews(&app).is_empty());
    app.until("the message is in the chat", |a| a.rt.app.chats[&key].items.iter().any(|e| e.k == "user" && e.text == "1 photo"));
}

#[test]
fn pasting_past_four_pictures_says_so() {
    let (mut app, _) = chat("paste-many");
    paste(&mut app, 3);
    assert!(app.rt.app.toast.is_none());
    paste(&mut app, 2);
    assert_eq!(app.rt.app.photos.len(), 4);
    assert!(app.see().contains("Up to 4 photos"), "{}", app.see());
}
