//! Dictation in the message box: the microphone starts and stops the platform half, the answer lands in the box
//! it started in, stays editable, goes out with Send; every refusal says why. The model packs are not bundled: the
//! download they need is offered on the first microphone tap and managed in Settings from the same state.
//! The model itself is the `stt_engine` test (it needs the downloaded weights).
mod common;
use common::{start, started, App};
use ma_mobile::stt::{self, Models, Phase, Stt};
use ma_mobile::{Action, Key, Tab};
use rustcanvas::PluginEvent;
use serde_json::json;

/// Only the words on the screen, not the plugin call log that `see()` also carries.
fn shown(app: &mut App) -> String {
    let v: serde_json::Value = serde_json::from_str(&app.see()).unwrap();
    v["texts"].to_string()
}

/// The app as if the packs had been downloaded and checked already (files of the pinned sizes; nothing reads them here).
fn with_models(dir: &std::path::Path) {
    let models = dir.join("stt");
    std::fs::create_dir_all(&models).unwrap();
    for m in stt::MODELS {
        std::fs::File::create(models.join(m.gz)).unwrap().set_len(m.bytes).unwrap();
    }
}

fn shop(name: &str) -> (App, Key) {
    let mut app = started(name, with_models);
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", 4);
    app.chat(&key);
    (app, key)
}

/// A clean install: no model packs on disk yet.
fn fresh(name: &str) -> (App, Key) {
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

fn progress(gen: u64, file: &str, done: u64) -> PluginEvent {
    PluginEvent::new("stt", "download", &json!({ "gen": gen, "file": file, "done": done }))
}

fn downloaded(gen: u64, file: &str) -> PluginEvent {
    PluginEvent::new("stt", "download-done", &json!({ "gen": gen, "file": file }))
}

fn download_failed(gen: u64, file: &str, error: &str) -> PluginEvent {
    PluginEvent::new("stt", "download-failed", &json!({ "gen": gen, "file": file, "error": error }))
}

fn toast(app: &App) -> String {
    app.rt.app.toast.as_ref().map(|(t, _)| t.clone()).unwrap_or_default()
}

/// Tests that need the dictation base URL built into the app (`MA_STT_BASE` at compile time): skipped in a build
/// made without it.
fn needs_base() -> bool {
    if !stt::available() {
        eprintln!("skipped: this build has no dictation base URL (MA_STT_BASE)");
        return false;
    }
    true
}

// ---- the microphone -------------------------------------------------------------------------------------

#[test]
fn the_microphone_listens_stops_and_puts_what_was_said_in_the_message_box() {
    if !needs_base() {
        return;
    }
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
    if !needs_base() {
        return;
    }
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
    if !needs_base() {
        return;
    }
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
    if !needs_base() {
        return;
    }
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
    if !needs_base() {
        return;
    }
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
    if !needs_base() {
        return;
    }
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

    // the model could not load even though the files look installed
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
fn dictation_without_the_models_on_disk_offers_the_download_again() {
    if !needs_base() {
        return;
    }
    let (mut app, _key) = shop("dict-gone-models");
    app.tap("dictate");
    app.tap("dictate");
    // the packs were removed under it
    std::fs::remove_dir_all(app.dir.join("stt")).unwrap();
    app.rt.deliver(vec![PluginEvent::new("stt", "result", &json!({ "ok": false, "why": "models", "error": "the dictation models are not downloaded" }))]);
    app.settle();
    assert_eq!(app.rt.app.stt.phase, Phase::Idle);
    assert_eq!(app.rt.app.stt.models, Models::Missing);
    assert_eq!(toast(&app), "Tap the microphone to download the dictation models.");
    app.tap("dictate");
    assert!(app.see().contains("Download dictation"), "the download is offered again: {}", app.see());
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

// ---- downloading the model packs ------------------------------------------------------------------------

#[test]
fn the_first_microphone_tap_offers_the_download_with_its_real_size() {
    if !needs_base() {
        return;
    }
    let (mut app, key) = fresh("dl-offer");
    app.tap("dictate");
    let seen = app.see();
    assert!(seen.contains("Download dictation"), "the sheet offers the download: {seen}");
    assert!(seen.contains("Download 75 MB"), "with the real size of the packs: {seen}");
    assert_eq!(app.rt.plugin::<Stt>().unwrap().downloads.len(), 0, "nothing is fetched before it is accepted");
    assert_eq!(app.rt.plugin::<Stt>().unwrap().starts, 0, "the microphone did not start");
    assert_eq!(app.rt.app.stt.models, Models::Missing);
    assert_eq!(app.rt.app.stt.queued, Some(key), "the dictation waits for the download");
}

#[test]
fn download_shows_progress_and_cancel_keeps_the_part_for_a_resume() {
    if !needs_base() {
        return;
    }
    let (mut app, _key) = fresh("dl-progress");
    app.tap("dictate");
    app.tap("dictation-download");
    let dl = app.rt.plugin::<Stt>().unwrap().downloads.clone();
    assert_eq!(dl.len(), 1);
    let (dir, name, url, gen) = dl[0].clone();
    assert_eq!(name, stt::MODELS[0].gz, "the smallest pack first");
    let base = stt::base().expect("the build has a base URL");
    assert_eq!(url, format!("{base}/{}", stt::MODELS[0].gz));
    assert!(dir.ends_with("/stt"), "into the app's models folder: {dir}");
    assert_eq!(app.rt.app.stt.models, Models::Downloading { file: 0, got: 0 });
    assert!(app.see().contains("Downloading dictation"), "{}", app.see());

    app.rt.deliver(vec![progress(gen, &name, 1_000_000)]);
    app.settle();
    assert_eq!(app.rt.app.stt.models, Models::Downloading { file: 0, got: 1_000_000 });
    let seen = app.see();
    assert!(seen.contains("1% · 1.0 MB of 75 MB"), "progress is shown: {seen}");
    let words = shown(&mut app);
    assert!(!words.contains(&name) && !words.contains(".gz"), "the pack's file name is not shown: {words}");

    // cancel: the native half is told, the part stays, the sheet closes
    let part = app.dir.join("stt").join(format!("{name}.part"));
    std::fs::write(&part, vec![0u8; 500_000]).unwrap();
    app.rt.dispatch(Action::DictationCancel);
    assert_eq!(toast(&app), "Download cancelled.");
    app.settle();
    assert_eq!(app.rt.plugin::<Stt>().unwrap().download_cancels, 1);
    assert_eq!(app.rt.app.stt.models, Models::Missing);
    assert!(!app.see().contains("Downloading dictation"), "the sheet closed");
    // late events of the cancelled download are ignored
    app.rt.deliver(vec![progress(gen, &name, 2_000_000), download_failed(gen, &name, "offline"), downloaded(gen, &name)]);
    app.settle();
    assert_eq!(app.rt.app.stt.models, Models::Missing);

    // tapping the microphone again offers it, and accepting resumes from the part that is there
    app.tap("dictate");
    assert!(app.see().contains("Download dictation"));
    app.tap("dictation-download");
    let dl2 = app.rt.plugin::<Stt>().unwrap().downloads.clone();
    assert_eq!(dl2.len(), 2);
    assert_eq!(dl2[1].1, name, "the same pack is asked for again (the native half resumes it)");
    assert!(dl2[1].3 > gen, "a new download generation");
    assert_eq!(app.rt.app.stt.models, Models::Downloading { file: 0, got: 500_000 }, "the part on disk is counted");
    let seen = app.see();
    assert!(seen.contains("0.5 MB of 75 MB"), "the resumed progress is shown: {seen}");
    let words = shown(&mut app);
    assert!(!words.contains(&name) && !words.contains(".gz"), "the pack's file name is not shown: {words}");
}

#[test]
fn a_failed_download_says_so_and_try_again_resumes_the_same_pack() {
    if !needs_base() {
        return;
    }
    let (mut app, _key) = fresh("dl-fail");
    app.tap("dictate");
    app.tap("dictation-download");
    let (_, name, _, gen) = app.rt.plugin::<Stt>().unwrap().downloads[0].clone();
    app.rt.deliver(vec![progress(gen, &name, 400_000)]);
    app.rt.deliver(vec![download_failed(gen, &name, "offline")]);
    app.settle();
    assert_eq!(app.rt.app.stt.models, Models::Failed { error: "Check your connection and try again.".into() });
    let seen = app.see();
    assert!(seen.contains("Download failed") && seen.contains("Check your connection and try again.") && seen.contains("Try again"), "{seen}");

    app.tap("dictation-download");
    let dl = app.rt.plugin::<Stt>().unwrap().downloads.clone();
    assert_eq!(dl.len(), 2);
    assert_eq!(dl[1].1, name, "the same pack resumes");
    assert!(matches!(app.rt.app.stt.models, Models::Downloading { file: 0, .. }));

    // an HTTP refusal names the status
    let gen2 = dl[1].3;
    app.rt.deliver(vec![download_failed(gen2, &name, "HTTP 503")]);
    app.settle();
    assert_eq!(app.rt.app.stt.models, Models::Failed { error: "The model server answered 503. Try again later.".into() });
}

#[test]
fn a_finished_pack_that_fails_its_size_or_sha256_check_is_dropped() {
    if !needs_base() {
        return;
    }
    let (mut app, _key) = fresh("dl-bad");
    app.tap("dictate");
    app.tap("dictation-download");
    let (_, name, _, gen) = app.rt.plugin::<Stt>().unwrap().downloads[0].clone();
    let part = app.dir.join("stt").join(format!("{name}.part"));

    // the wrong size
    std::fs::write(&part, b"short").unwrap();
    app.rt.deliver(vec![downloaded(gen, &name)]);
    app.until("the bad pack is refused", |app| matches!(app.rt.app.stt.models, Models::Failed { .. }));
    assert!(!part.exists(), "a bad part is removed so a retry starts it over");

    // the right size, the wrong sha256 (zeros where the lid model belongs)
    app.tap("dictation-download");
    let dl = app.rt.plugin::<Stt>().unwrap().downloads.clone();
    let gen2 = dl[1].3;
    std::fs::File::create(&part).unwrap().set_len(stt::MODELS[0].bytes).unwrap();
    app.rt.deliver(vec![downloaded(gen2, &name)]);
    app.until("the wrong hash is refused", |app| app.rt.app.stt.models == Models::Failed { error: "The downloaded file didn't match. Tap Try again.".into() });
    assert!(!part.exists());
    assert!(!app.dir.join("stt").join(&name).exists(), "never moved into place");
}

// ---- the same state in Settings ---------------------------------------------------------------------------

#[test]
fn settings_and_the_microphone_share_the_download_state() {
    if !needs_base() {
        return;
    }
    let (mut app, key) = fresh("dl-settings");
    app.act(Action::Tab(Tab::Settings));
    let seen = app.see();
    assert!(seen.contains("Dictation models") && seen.contains("75 MB") && seen.contains("Download"), "Settings offers the download: {seen}");

    app.tap("dictation-download");
    let (_, name, _, gen) = app.rt.plugin::<Stt>().unwrap().downloads[0].clone();
    assert!(matches!(app.rt.app.stt.models, Models::Downloading { file: 0, got: 0 }));
    let seen = app.see();
    assert!(seen.contains("Downloading dictation") && seen.contains("Cancel"), "Settings shows the download: {seen}");

    app.rt.deliver(vec![progress(gen, &name, 2_000_000)]);
    app.settle();
    let seen = app.see();
    assert!(seen.contains("2%") && seen.contains("2.0 MB of 75 MB"), "Settings shows the progress: {seen}");
    let words = shown(&mut app);
    assert!(!words.contains(&name) && !words.contains(".gz"), "Settings does not show the file name: {words}");

    // the composer's microphone shows the same state instead of starting a dictation
    app.chat(&key);
    app.tap("dictate");
    let seen = app.see();
    assert!(seen.contains("Downloading dictation") && seen.contains("2% · 2.0 MB of 75 MB"), "the sheet shows the same progress: {seen}");
    let words = shown(&mut app);
    assert!(!words.contains(&name) && !words.contains(".gz"), "the sheet does not show the file name: {words}");
    assert_eq!(app.rt.plugin::<Stt>().unwrap().starts, 0, "the microphone waits for the models");

    // cancelling in the sheet reads back in Settings
    app.tap("dictation-cancel");
    assert_eq!(app.rt.app.stt.models, Models::Missing);
    app.act(Action::Tab(Tab::Settings));
    let seen = app.see();
    assert!(seen.contains("Dictation models") && seen.contains("Download") && !seen.contains("Downloading dictation"), "Settings is back to the offer: {seen}");

    // a failure, its retry and cancelling, all from Settings
    app.tap("dictation-download");
    let (_, name2, _, gen2) = app.rt.plugin::<Stt>().unwrap().downloads.last().unwrap().clone();
    app.rt.deliver(vec![download_failed(gen2, &name2, "HTTP 503")]);
    app.settle();
    let seen = app.see();
    assert!(seen.contains("Download failed") && seen.contains("The model server answered 503. Try again later.") && seen.contains("Try again"), "{seen}");
    app.tap("dictation-download");
    assert!(matches!(app.rt.app.stt.models, Models::Downloading { .. }));
    assert_eq!(app.rt.plugin::<Stt>().unwrap().downloads.len(), 3);
    app.tap("dictation-cancel");
    assert_eq!(app.rt.app.stt.models, Models::Missing);
    assert_eq!(app.rt.plugin::<Stt>().unwrap().download_cancels, 2);
}

#[test]
fn settings_shows_the_downloaded_models_and_can_delete_them() {
    if !needs_base() {
        return;
    }
    let (mut app, key) = shop("dl-ready");
    assert_eq!(app.rt.app.stt.models, Models::Ready);
    app.act(Action::Tab(Tab::Settings));
    let seen = app.see();
    assert!(seen.contains("Dictation models") && seen.contains("On this iPhone · 75 MB") && seen.contains("Ready · works offline") && seen.contains("Delete"), "{seen}");

    app.tap("dictation-delete");
    assert!(app.see().contains("Delete the dictation models?"), "asks before deleting: {}", app.see());
    app.rt.dispatch(Action::Confirm);
    assert_eq!(toast(&app), "Dictation models deleted.");
    app.settle();
    assert_eq!(app.rt.app.stt.models, Models::Missing);
    assert!(!app.dir.join("stt").exists(), "the packs and what was unpacked from them are gone");
    let seen = app.see();
    assert!(seen.contains("Dictation models") && seen.contains("Download") && !seen.contains("Ready · works offline"), "{seen}");

    // the microphone offers the download again instead of recording
    app.chat(&key);
    app.tap("dictate");
    assert!(app.see().contains("Download dictation"), "{}", app.see());
    assert_eq!(app.rt.plugin::<Stt>().unwrap().starts, 0);
}

#[test]
fn the_demo_offers_and_manages_the_download_like_a_paired_app() {
    if !needs_base() {
        return;
    }
    let mut app = start("dl-demo");
    app.tap("sample");
    app.act(Action::Tab(Tab::Settings));
    assert!(app.see().contains("Dictation models") && app.see().contains("Download"), "{}", app.see());
    app.tap("dictation-download");
    assert!(matches!(app.rt.app.stt.models, Models::Downloading { .. }));
}

#[test]
fn without_a_base_url_dictation_is_hidden_or_says_it_is_not_available() {
    let (mut app, key) = fresh("dl-nobase");
    let seen = app.see();
    if stt::available() {
        assert!(seen.contains("\"dictate\""), "the microphone is on the message box: {seen}");
        app.act(Action::Tab(Tab::Settings));
        assert!(app.see().contains("Dictation models"), "Settings has the Dictation section: {}", app.see());
    } else {
        assert!(!seen.contains("\"dictate\"") && !seen.contains("Dictate"), "no microphone without a base URL: {seen}");
        app.cmd(&format!("focus composer:{}/{}/{}", key.mac, key.master, key.pane));
        let out = app.cmd("type hello");
        assert!(out.contains("\"ok\":true"), "the message box still works: {out}\n{}", app.see());
        app.act(Action::Tab(Tab::Settings));
        let seen = app.see();
        assert!(!seen.contains("Dictation") && !seen.contains("dictation"), "no Dictation section without a base URL: {seen}");
        // anything that still asks for dictation says so instead of fetching or recording
        app.chat(&key);
        app.rt.dispatch(Action::Mic);
        assert_eq!(toast(&app), "Dictation isn't available in this build.");
        app.settle();
        assert_eq!(app.rt.plugin::<Stt>().unwrap().starts, 0, "the microphone never started");
        app.rt.dispatch(Action::DictationDownload);
        app.settle();
        assert_eq!(app.rt.plugin::<Stt>().unwrap().downloads.len(), 0, "nothing is fetched");
        assert_eq!(app.rt.app.stt.models, Models::Missing);
    }
}
