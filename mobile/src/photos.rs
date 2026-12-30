//! `photos`: the system's pickers and viewer, for what is sent with a message and what a message names. The app's own plugin: Swift half in
//! ios/App/PhotosPlugin.swift, Kotlin half in PhotosPlugin.kt.
use crate::files::Attached;
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Plugin, PluginCall, PluginEvent};
use serde_json::{json, Value};
use std::any::Any;

pub const NS: &str = "photos";

/// Picks up to `max` pictures, and videos too when the Mac takes files. Pictures arrive as one `picked` event, each a JPEG in base64; videos
/// as a `files` event.
pub fn pick(cx: &mut Cx, max: usize, videos: bool) {
    cx.plugin(NS).call("pick", json!({ "max": max, "videos": videos }));
}

/// Saves a picture (a JPEG or PNG in base64) to the phone's photo library. The answer is `saved`, `save_denied` when the person did not
/// allow it, or `save_failed` with what went wrong.
pub fn save(cx: &mut Cx, d: &str) {
    cx.plugin(NS).call("save", json!({ "d": d }));
}

/// The system's file picker: a `files` event with a copy of each file in the app's own folder.
pub fn pick_files(cx: &mut Cx, max: usize) {
    cx.plugin(NS).call("files", json!({ "max": max }));
}

/// The phone's viewer on a file of the app's own folder: a video and sound play, the rest is shown, and each can be shared from there.
pub fn open(cx: &mut Cx, path: &str, name: &str, kind: &str) {
    cx.plugin(NS).call("open", json!({ "path": path, "name": name, "kind": kind }));
}

pub enum Event {
    Images(Vec<String>),
    /// and the names of those that could not be read
    Files(Vec<Attached>, Vec<String>),
    /// the viewer could not show it
    Failed(String),
    /// the picture is in the photo library
    Saved,
    /// the person did not allow adding pictures to it
    SaveDenied,
    /// it could not be saved, and why (nothing when the phone did not say)
    SaveFailed(String),
}

pub fn parse(ev: &PluginEvent) -> Option<Event> {
    if ev.ns != NS {
        return None;
    }
    let v = ev.value();
    let strings = |v: &Value| v.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect::<Vec<_>>();
    match ev.name.as_str() {
        "picked" => Some(Event::Images(strings(&v["images"]))),
        "files" => {
            let files = v["files"].as_array().into_iter().flatten().filter_map(|f| Some(Attached { path: f["path"].as_str()?.into(), name: f["name"].as_str()?.into(), size: f["size"].as_u64()?, ..Attached::default() })).collect();
            Some(Event::Files(files, strings(&v["failed"])))
        }
        "failed" => Some(Event::Failed(v["error"].as_str().unwrap_or("That file could not be opened.").into())),
        "saved" => Some(Event::Saved),
        "save_denied" => Some(Event::SaveDenied),
        "save_failed" => Some(Event::SaveFailed(v["error"].as_str().unwrap_or("").into())),
        _ => None,
    }
}

/// The size of the file the headless picker returns: three pieces.
pub const FAKE_FILE: usize = 600 * 1024;

/// Headless, the picker returns one tiny picture, the file picker one video of made-up bytes, and the viewer notes what it was shown.
#[derive(Default)]
pub struct Photos {
    pub opened: Vec<String>,
    /// the pictures `save` was given, in base64
    pub saved: Vec<String>,
}

impl Plugin for Photos {
    fn ns(&self) -> &'static str {
        NS
    }
    fn fake(&mut self, call: &PluginCall, fx: &mut Fake) {
        match call.op.as_str() {
            "pick" => fx.emit("picked", json!({ "images": ["/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDABALDA4MChAODQ4SERATGCgaGBYWGDEjJR0oOjM9PDkzODdASFxOQERXRTc4UG1RV19iZ2hnPk1xeXBkeFxlZ2P/2wBDARESEhgVGC8aGi9jQjhCY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2P/wAARCAAGAAgDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDNooopHmn/2Q=="] })),
            "files" => {
                static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                let dir = std::env::temp_dir().join(format!("ma-fake-pick-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
                let path = dir.join("clip.mp4");
                let bytes: Vec<u8> = (0..FAKE_FILE).map(|i| (i % 251) as u8).collect();
                if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, bytes)).is_ok() {
                    fx.emit("files", json!({ "files": [{ "path": path, "name": "clip.mp4", "size": FAKE_FILE }] }));
                }
            }
            "open" => self.opened.push(call.value()["path"].as_str().unwrap_or("").to_string()),
            "save" => self.saved.push(call.value()["d"].as_str().unwrap_or("").to_string()),
            _ => {}
        }
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
