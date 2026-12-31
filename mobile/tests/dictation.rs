//! Dictation in the message box: the microphone starts and stops the platform half, the answer lands in the box
//! it started in, stays editable, goes out with Send; every refusal says why. The model itself is the
//! `stt_engine` test (it needs the downloaded weights).
mod common;
use common::{start, App};
use ma_mobile::stt::{self, Phase, Stt};
use ma_mobile::Key;
use rustcanvas::PluginEvent;
use serde_json::json;

fn shop(name: &str) -> (App, Key) {
    let mut app = start(name);
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", 4);
    app.chat(&key);
    (app, key)
}

fn audio(seconds: f32) -> PluginEvent {
    let mut ev = PluginEvent::new("stt", "audio", &json!({ "seconds": seconds }));
    ev.bytes = vec![0u8; (16000.0 * 4.0 * seconds) as usize];
    ev
}

fn result(text: &str, lang: &str) -> PluginEvent {
    PluginEvent::new("stt", "result", &json!({ "ok": true, "text": text, "lang": lang }))
}

fn toast(app: &App) -> String {
    app.rt.app.toast.as_ref().map(|(t, _)| t.clone()).unwrap_or_default()
}

#[test]
fn the_microphone_listens_stops_and_puts_what_was_said_in_the_message_box() {
    let (mut app, key) = shop("dict-basic");
    let seen = app.see();
    assert!(seen.contains("\"dictate\""), "the microphone is on the message box: {seen}");
    app.tap("dictate");
    assert_eq!(app.rt.plugin::<Stt>().unwrap().starts, 1, "the platform half was asked to record");
    assert_eq!(app.rt.app.stt.phase, Phase::Listening);
    let seen = app.see();
    assert!(seen.contains("Stop Dictation"), "the microphone turned into Stop: {seen}");

    app.tap("dictate");
    assert_eq!(app.rt.plugin::<Stt>().unwrap().stops, 1, "the platform half was asked to stop");
    assert_eq!(app.rt.app.stt.phase, Phase::Transcribing);
    let seen = app.see();
    assert!(!seen.contains("\"dictate\"") && !seen.contains("Stop Dictation"), "no second press while it thinks: {seen}");

    app.rt.deliver(vec![result("Xin chào, hôm nay thế nào?", "vi")]);
    app.settle();
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("Xin chào, hôm nay thế nào?"));
    assert_eq!(app.rt.app.stt.last.clone(), Some(("Xin chào, hôm nay thế nào?".into(), "vi".into())));

    // the box has the keyboard and the caret: what is typed goes after the dictation
    let out = app.cmd("type  Bạn có nghe không?");
    assert!(out.contains("\"ok\":true"), "the message box took focus: {out}\n{}", app.see());
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("Xin chào, hôm nay thế nào? Bạn có nghe không?"));
}

#[test]
fn a_dictation_is_added_after_what_was_already_typed_and_can_be_sent() {
    let (mut app, key) = shop("dict-append");
    app.cmd(&format!("focus composer:{}/{}/{}", key.mac, key.master, key.pane));
    app.cmd("type Nhớ ");
    app.tap("dictate");
    app.tap("dictate");
    app.rt.deliver(vec![result("kiểm tra lại bản build nhé.", "vi")]);
    app.settle();
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("Nhớ kiểm tra lại bản build nhé."));
    app.tap("send");
    assert!(!app.rt.app.drafts.contains_key(&key), "sent, the box is empty");
    let said = app.rt.app.chats[&key].items.iter().any(|e| e.k == "user" && e.text == "Nhớ kiểm tra lại bản build nhé.");
    assert!(said, "the message is in the chat: {:?}", app.rt.app.chats[&key].items.iter().map(|e| &e.text).collect::<Vec<_>>());
}

#[test]
fn sending_cancels_a_dictation_still_listening() {
    let (mut app, key) = shop("dict-send");
    app.rt.app.drafts.insert(key.clone(), "gửi luôn".into());
    app.settle();
    app.tap("dictate");
    assert_eq!(app.rt.app.stt.phase, Phase::Listening);
    app.tap("send");
    assert_eq!(app.rt.plugin::<Stt>().unwrap().cancels, 1, "the recording was dropped");
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);
    // a late answer for the cancelled dictation changes nothing
    app.rt.deliver(vec![result("muộn", "vi")]);
    app.settle();
    assert!(!app.rt.app.drafts.get(&key).is_some_and(|d| d.contains("muộn")));
}

#[test]
fn leaving_the_chat_or_the_app_drops_the_dictation() {
    let (mut app, _) = shop("dict-gone");
    app.tap("dictate");
    app.rt.deliver(vec![PluginEvent::new("lifecycle", "Background", &json!({}))]);
    app.settle();
    assert_eq!(app.rt.plugin::<Stt>().unwrap().cancels, 1);
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);

    app.rt.deliver(vec![PluginEvent::new("lifecycle", "Foreground", &json!({}))]);
    app.settle();
    app.tap("dictate");
    assert_eq!(app.rt.app.stt.phase, Phase::Listening);
    // another session: the dictation belonged to the one before
    app.chat(&Key::new("sample-mbp", "shop", 2));
    assert_eq!(app.rt.plugin::<Stt>().unwrap().cancels, 2);
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);
}

#[test]
fn a_refused_microphone_says_why_and_leaves_the_box_alone() {
    let (mut app, key) = shop("dict-denied");
    app.rt.app.drafts.insert(key.clone(), "giữ nguyên".into());
    app.settle();
    app.tap("dictate");
    app.rt.deliver(vec![PluginEvent::new("stt", "denied", &json!({}))]);
    app.settle();
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);
    assert_eq!(toast(&app), "Allow the microphone in Settings to dictate.");
    assert_eq!(app.rt.app.drafts.get(&key).map(String::as_str), Some("giữ nguyên"));
    assert!(app.see().contains("\"dictate\""), "the microphone is ready again: {}", app.see());
}

#[test]
fn no_speech_or_no_microphone_says_so() {
    let (mut app, key) = shop("dict-nospeech");
    app.tap("dictate");
    app.tap("dictate");
    // too short to hold a word
    app.rt.deliver(vec![audio(0.05)]);
    app.settle();
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);
    assert_eq!(toast(&app), "Didn't catch any speech. Tap the mic and try again.");
    assert!(app.rt.app.drafts.get(&key).is_none_or(|d| d.is_empty()));

    // the model heard nothing
    app.tap("dictate");
    app.tap("dictate");
    app.rt.deliver(vec![PluginEvent::new("stt", "result", &json!({ "ok": false, "why": "nospeech", "error": "no speech found" }))]);
    app.settle();
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);
    assert_eq!(toast(&app), "Didn't catch any speech. Tap the mic and try again.");

    // a build without the models
    app.tap("dictate");
    app.tap("dictate");
    app.rt.deliver(vec![PluginEvent::new("stt", "result", &json!({ "ok": false, "why": "models", "error": "vi.tzf.gz is missing" }))]);
    app.settle();
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);
    assert_eq!(toast(&app), "Dictation isn't available. Try again.");

    // the microphone could not start at all
    app.tap("dictate");
    app.rt.deliver(vec![PluginEvent::new("stt", "failed", &json!({ "error": "no microphone input" }))]);
    app.settle();
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);
    assert_eq!(toast(&app), "The microphone could not be used. Try again.");
}

#[test]
fn an_audio_event_starts_the_model_once_the_models_folder_is_known() {
    let (mut app, _) = shop("dict-audio");
    app.tap("dictate");
    app.tap("dictate");
    // no `ready` yet: the bundled folder is unknown, so it says so instead of guessing a path
    app.rt.deliver(vec![audio(1.0)]);
    app.settle();
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);
    assert_eq!(toast(&app), "Dictation isn't available in this build.");
}

#[test]
fn the_samples_are_little_endian_floats_and_a_whole_recording_is_usable() {
    let mut ev = PluginEvent::new("stt", "audio", &json!({}));
    ev.bytes = [0.5f32, -0.25].iter().flat_map(|x| x.to_le_bytes()).collect();
    match stt::parse(&ev) {
        Some(stt::Event::Audio { pcm }) => assert_eq!(pcm, [0.5, -0.25]),
        _ => panic!("not audio"),
    }
    let one = vec![0.0f32; 16000];
    assert_eq!(stt::usable(&one), Ok(1.0));
    assert!(stt::usable(&one[..100]).is_err());
    let too_long = vec![0.0f32; 16000 * 130];
    assert!(stt::usable(&too_long).is_err());
}
