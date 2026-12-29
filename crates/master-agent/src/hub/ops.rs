//! What a window does for a device: the reads and writes of the panes it owns. The hub has already checked who asks and what it may do
//! (server.rs); here each write goes through the same guards as everywhere else (a dialog, a busy pane, typed text on the Mac).
use super::link;
use crate::hub::models;
use crate::remote::{self, conn::BLIND, conn::CANCEL};
use base64::Engine as _;
use ma_core::Manager;
use ma_master::account_resume::masked;
use ma_master::worker_redact::redact;
use serde_json::{json, Value};
use std::path::PathBuf;

/// The keys a device may press. Words are typed by `send`, which knows what is on the screen.
pub const KEYS: [&str; 10] = ["Up", "Down", "Left", "Right", "Enter", "Esc", "Tab", "Space", "Backspace", "C-c"];
const SCREEN_LINES: usize = 200;

fn no(code: &str, error: impl Into<String>) -> Value {
    json!({"ok": false, "code": code, "error": error.into()})
}

pub fn handle(m: &Manager, images: &remote::images::Store, req: &Value) -> Value {
    let op = req["op"].as_str().unwrap_or("");
    let Some(pane) = req["pane"].as_u64().and_then(|p| m.pane(p as u32).ok()) else { return no("no_pane", "no such pane") };
    let transcript = || pane.state()["transcript"].as_str().filter(|p| !p.is_empty()).map(PathBuf::from);
    match op {
        // the chat: the end of the transcript, what was added after `after`, or the page before `before`
        "feed" => {
            let path = transcript();
            let pics = (req["pics"] == true).then(remote::pics::Pics::new);
            let older = req["before"].as_u64();
            let after = req["after"].as_u64();
            let feed = path.as_deref().and_then(|p| match older {
                Some(before) => remote::feed::read_older(p, before, pics),
                None => remote::feed::read_with(p, after, pics),
            });
            match feed {
                Some(f) => json!({"ok": true, "items": f.items, "offset": f.offset, "reset": f.reset || (after.is_none() && older.is_none()), "older": older.is_some() && !f.reset, "more": f.more, "start": f.start}),
                None => json!({"ok": true, "none": true}),
            }
        }
        // one picture a feed left for later: found in the transcript again, never by a name the phone gives
        "pic" => {
            if req["pics"] != true {
                return no("view_only", "this device may only view");
            }
            let (Some(o), Some(i), Some(id)) = (req["o"].as_u64(), req["i"].as_u64(), req["pic"].as_str()) else { return no("bad_request", "which picture?") };
            match transcript().and_then(|p| remote::feed::picture(&p, o, i, id, remote::pics::Pics::only(id).full(req["full"] == true))) {
                Some(p) => json!({"ok": true, "pic": p}),
                None => no("image", "that picture is not there any more"),
            }
        }
        // for a pane without a transcript, or a question whose choices cannot be read
        "screen" => {
            let lines = req["lines"].as_u64().map_or(60, |n| n as usize).clamp(1, SCREEN_LINES);
            let rows: Vec<String> = redact(&pane.screen_text(lines, false).join("\n")).lines().map(String::from).collect();
            json!({"ok": true, "rows": rows})
        }
        // (the list is Claude Code's: a Codex pane has none to offer)
        "commands" if !pane.agent().is_claude() => json!({"ok": true, "items": []}),
        "commands" => {
            let (cwd, config) = pane.launch();
            let at = remote::catalog::Places::of(transcript().as_deref(), cwd, config);
            json!({"ok": true, "items": remote::catalog::catalog(&at)})
        }
        "models" => match models::list(&pane) {
            Ok(models) => json!({"ok": true, "models": models}),
            Err(e) => no("unavailable", e),
        },
        "usage" if !pane.agent().is_claude() => no("unavailable", "the plan limits shown here are Claude's: this is a Codex pane"),
        // the plan limits of the account this window runs under: the same for every pane of it
        "usage" => super::usage::read(m, &pane, req["refresh"] == true),
        // the account box, for a device: the master's pane names the window
        "accounts" => match m.account_action(&json!({"action": "list"})) {
            // neither the command lines (they may hold anything) nor whole addresses leave the Mac
            Ok(v) => {
                let rows: Vec<Value> = v["rows"].as_array().into_iter().flatten().map(|r| json!({"name": r["name"], "plan": r["plan"], "state": r["state"], "email": masked(r["email"].as_str().unwrap_or(""))})).collect();
                json!({"ok": true, "rows": rows})
            }
            Err(e) => no("unavailable", e),
        },
        "switch" => {
            let args = match req["cancel"] == true {
                true => json!({"action": "cancel"}),
                false => json!({"action": "ask", "name": req["name"], "running": req["running"]}),
            };
            match m.account_action(&args) {
                Ok(mut v) => {
                    v["ok"] = true.into();
                    v
                }
                Err(e) => no("refused", e),
            }
        }
        // the model and effort of this session only, through claude's own menu
        "model" => {
            let list = match models::list(&pane) {
                Ok(l) => l,
                Err(e) => return no("unavailable", e),
            };
            let Some(want) = list.iter().find(|m| m["value"] == req["value"]) else { return no("bad_request", "this account does not offer that model") };
            let effort = req["effort"].as_str();
            if effort.is_some_and(|e| !want["efforts"].as_array().is_some_and(|l| l.iter().any(|x| x == e))) {
                return no("bad_request", "that model does not offer that effort");
            }
            if pane.model().is_none() {
                return no("unavailable", "this session does not say which model it is on: change it on the Mac");
            }
            match m.set_model(pane.id, want["name"].as_str().unwrap_or(""), want["id"].as_str().unwrap_or(""), effort) {
                Ok(model) => json!({"ok": true, "model": model}),
                Err(e) => no(e.code, e.msg),
            }
        }
        // one piece of a file a phone sends; `send` names it when it is whole
        "upload" => match images.upload(req, req["relayed"] == true) {
            Ok((id, have)) => json!({"ok": true, "upload": id, "have": have}),
            Err((code, why)) => no(code, why),
        },
        // one piece of a file a message names: found in the transcript again, like a picture
        "file" => {
            if req["pics"] != true {
                return no("view_only", "this device may only view");
            }
            let (Some(o), Some(i), Some(at)) = (req["o"].as_u64(), req["i"].as_u64(), req["at"].as_u64()) else { return no("bad_request", "which file?") };
            // a file the feed listed by its id, or a path the answer names
            let pics = remote::pics::Pics::new();
            let found = match (req["file"].as_str(), req["path"].as_str()) {
                (Some(id), _) => transcript().and_then(|p| remote::feed::file(&p, o, i, id, &pics)).ok_or(("file", "That file is not there any more.".to_string())),
                (None, Some(written)) => match transcript() {
                    Some(p) => remote::feed::file_at(&p, o, i, written, pics.home(), Some(pane.launch().0.as_path())),
                    None => Err(("file", "That file is not there any more.".to_string())),
                },
                (None, None) => return no("bad_request", "which file?"),
            };
            let found = match found {
                Ok(f) => f,
                Err((code, why)) => return no(code, why),
            };
            match remote::files::piece(&found, at, req["relayed"] == true) {
                Ok((bytes, size)) => json!({"ok": true, "at": at, "size": size, "d": remote::secret::B64.encode(bytes), "id": found.id, "n": found.name, "k": found.kind}),
                Err((code, why)) => no(code, why),
            }
        }
        "send" => {
            let text = req["text"].as_str().unwrap_or("").to_string();
            if text.len() > remote::images::MAX_TEXT {
                return no("bad_request", "the message is too long");
            }
            let pictures = req["images"].as_array().cloned().unwrap_or_default();
            // a send ends in Enter: never into a screen with no input box, where Enter would confirm something the device was not shown
            if pane.state()["proc"] == "alive" && !pane.input_box() && !pane.is_switching() {
                return no("dialog", "the pane shows no input box: look at it on the Mac");
            }
            let wanted = req["files"].as_array().cloned().unwrap_or_default();
            if wanted.len() > remote::files::MAX_FILES {
                return no("bad_request", format!("at most {} files in one message", remote::files::MAX_FILES));
            }
            let Some(files) = wanted.iter().map(|id| id.as_str().and_then(|id| images.uploaded(id))).collect::<Option<Vec<_>>>() else {
                return no("no_upload", "The Mac no longer has that file: send it again.");
            };
            let mut r = remote::conn::send_with_images(m, images, pane.id, text, &pictures, &files, req["discard"].as_str());
            if let Value::Object(o) = &mut r {
                o.remove("ev");
                o.remove("pane");
            }
            r
        }
        "answer" => {
            let choice = req["choice"].as_u64().unwrap_or(u64::MAX) as usize;
            let id = req["ask"].as_str().unwrap_or("");
            // the id names all of the question's content: the one judged here is the one answered
            match pane.ask() {
                Some(a) if a.id == id && link::blind(&a).is_none() => {}
                Some(a) if a.id == id => return no("blind", BLIND),
                _ => return no("dialog", "the question changed: nothing was typed"),
            }
            match pane.answer_ask_with(id, choice, req["text"].as_str()) {
                Ok(_) => json!({"ok": true}),
                Err(e) => no(e.code, e.msg),
            }
        }
        "keys" => {
            let keys: Vec<String> = req["keys"].as_array().into_iter().flatten().filter_map(|k| k.as_str().map(String::from)).collect();
            if keys.len() > 8 || keys.iter().any(|k| !KEYS.contains(&k.as_str())) {
                return no("bad_request", format!("keys are {}", KEYS.join(" ")));
            }
            // with a question on screen a key can answer it: the device must have seen this very question, all of it
            let cancels = keys.iter().all(|k| CANCEL.contains(&k.as_str()));
            match pane.ask() {
                Some(a) if !cancels && link::blind(&a).is_some() => return no("blind", BLIND),
                // the question the device names must be the one judged here: a frame half drawn now can be whole by the time of the typing
                a if !cancels && req["ask"].as_str().is_some_and(|id| a.as_ref().is_none_or(|a| a.id != id)) => return no("dialog", "the question changed: nothing was typed"),
                // a screen that is neither the input box nor a question that can be read: Enter or Space may approve something unseen
                None if keys.iter().any(|k| k == "Enter" || k == "Space") && !pane.input_box() => return no("blind", BLIND),
                _ => {}
            }
            match pane.send_keys_seen(req["ask"].as_str(), &keys) {
                Ok(_) => json!({"ok": true}),
                Err(e) => no(e.code, e.msg),
            }
        }
        _ => no("unknown_op", "this window does not know this request: restart it to use the new version"),
    }
}
