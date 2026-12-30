//! What the app does with files (`files.rs`): attaching them, carrying them to the Mac piece by piece before the message that names them,
//! and fetching one a message names to show it.
use crate::files::{self, Attached, Download, MAX_ATTACHED};
use crate::model::FileLimits;
use crate::{outbox, photos, refusal, Key, Net, Pending, Phone};
use base64::Engine as _;
use rustcanvas::Cx;
use serde_json::{json, Value};
use std::io::{Seek, SeekFrom, Write};

/// Said of a Mac that cannot take or give files.
pub const OLD_MAC: &str = "Files need a newer Master Agent on your Mac. Update it there, then open the window again.";
/// A message whose files the Mac lost is sent over at most this often.
const AGAIN: u8 = 2;

fn over(name: &str, max: u64) -> String {
    format!("{name} is over {} MB.", max >> 20)
}

fn over_relay(max: u64) -> String {
    format!("Over {} MB: use your Mac's Wi-Fi, not Remote Access.", max >> 20)
}

impl Phone {
    /// What the window of `key` takes of files; None: it is too old for them.
    pub fn file_limits(&self, key: &Key) -> Option<FileLimits> {
        self.pane(key).and_then(|(_, m, _)| m.files.clone())
    }

    fn relayed(&self, mac: &str) -> bool {
        self.mac(mac).is_some_and(|m| m.via.as_deref() == Some("relay"))
    }

    fn full(&self) -> &'static str {
        if self.attached.is_empty() {
            "Up to 4 photos in a message."
        } else {
            "Up to 4 attachments in a message."
        }
    }

    /// How many more photos and files the message being written takes; 0 is said.
    fn room(&mut self, cx: &mut Cx) -> usize {
        let room = MAX_ATTACHED.saturating_sub(self.photos.len() + self.attached.len());
        if room == 0 {
            self.say(self.full(), cx);
        }
        room
    }

    pub(crate) fn pick_photos(&mut self, cx: &mut Cx) {
        let videos = self.composer_key().is_some_and(|k| self.file_limits(&k).is_some());
        let room = self.room(cx);
        if room > 0 {
            photos::pick(cx, room, videos);
        }
    }

    pub(crate) fn pick_files(&mut self, cx: &mut Cx) {
        if self.composer_key().and_then(|k| self.file_limits(&k)).is_none() {
            return self.say(OLD_MAC, cx);
        }
        let room = self.room(cx);
        if room > 0 {
            photos::pick_files(cx, room);
        }
    }

    /// The pickers and the viewer answered.
    pub(crate) fn picked(&mut self, what: photos::Event, cx: &mut Cx) {
        match what {
            photos::Event::Images(images) => {
                let room = MAX_ATTACHED.saturating_sub(self.attached.len() + self.photos.len());
                if images.len() > room {
                    self.say(self.full(), cx);
                }
                self.photos.extend(images.into_iter().take(room));
            }
            photos::Event::Files(new, failed) => {
                let max = self.composer_key().and_then(|k| self.file_limits(&k)).map(|l| if l.max > 0 { l.max } else { files::MAX_FILE });
                let mut why = failed.first().map(|n| format!("{n} could not be read."));
                for f in new {
                    let refused = match max {
                        None => Some(OLD_MAC.to_string()),
                        Some(max) if f.size > max => Some(over(&f.name, max)),
                        Some(_) if f.size == 0 => Some(format!("{} is empty.", f.name)),
                        Some(_) if self.photos.len() + self.attached.len() >= MAX_ATTACHED => Some("Up to 4 attachments in a message.".into()),
                        Some(_) => None,
                    };
                    match refused {
                        Some(r) => {
                            f.discard();
                            why = Some(r);
                        }
                        None => self.attached.push(f),
                    }
                }
                if let Some(why) = why {
                    self.say(&why, cx);
                }
            }
            photos::Event::Failed(why) => self.say(&why, cx),
            photos::Event::Saved => self.say(if self.android { "Saved to Gallery." } else { "Saved to Photos." }, cx),
            photos::Event::SaveDenied => {
                let text = if self.android { "Allow storage access in Settings to save pictures." } else { "Allow adding photos in Settings to save pictures." };
                self.say(text, cx);
            }
            photos::Event::SaveFailed(why) => {
                let text = if why.is_empty() { "The picture could not be saved.".to_string() } else { format!("The picture could not be saved: {why}") };
                self.say(&text, cx);
            }
        }
    }

    pub(crate) fn drop_attached(&mut self) {
        for f in self.attached.drain(..) {
            f.discard();
        }
    }

    /// Why the attached files cannot go to `key` now, if they cannot.
    pub(crate) fn files_refused(&self, key: &Key, files: &[Attached]) -> Option<String> {
        if files.is_empty() {
            return None;
        }
        let Some(limits) = self.file_limits(key) else { return Some(OLD_MAC.into()) };
        (self.relayed(&key.mac) && limits.relay_max > 0 && files.iter().any(|f| f.size > limits.relay_max)).then(|| over_relay(limits.relay_max))
    }

    // ---- to the Mac ----------------------------------------------------------------------------------------------------------------

    /// The next step of the message `rid`: a piece of its first file that is not whole, else the message itself. One request at a time.
    pub(crate) fn pump_upload(&mut self, rid: u64, cx: &mut Cx) {
        let Some(n) = self.outbox.iter().position(|o| o.rid == rid) else { return };
        let o = &self.outbox[n];
        let Some(up) = o.uploading else { return };
        let key = o.key.clone();
        if up.piece.is_some() || !self.mac(&key.mac).is_some_and(|m| m.net == Net::Online) {
            return;
        }
        let request = self.next_rid;
        match o.files.iter().position(|f| !f.whole()) {
            Some(file) => {
                let f = &o.files[file];
                if self.relayed(&key.mac) && self.file_limits(&key).is_some_and(|l| l.relay_max > 0 && f.size > l.relay_max) {
                    let why = over_relay(self.file_limits(&key).map_or(0, |l| l.relay_max));
                    return self.fail_upload(rid, &why, cx);
                }
                let Ok(bytes) = f.piece() else { return self.fail_upload(rid, "That file can no longer be read on this phone.", cx) };
                let req = json!({"op": "upload", "master": key.master, "pane": key.pane, "upload": f.id, "name": f.name, "size": f.size, "at": f.have, "d": crate::wire::B64.encode(bytes)});
                self.outbox[n].uploading = Some(outbox::Upload { piece: Some(request), ..up });
                self.request(&key.mac, req, Pending::Upload { rid, file }, cx);
            }
            None => {
                let ids: Vec<&str> = o.files.iter().filter_map(|f| f.id.as_deref()).collect();
                let mut req = json!({"op": "send", "master": key.master, "pane": key.pane, "text": o.text, "images": o.images, "files": ids, "queue": up.queue});
                if let Some(token) = &o.discard {
                    req["discard"] = token.clone().into();
                }
                let after = self.chats.get(&key).and_then(|c| c.items.last()).map(|e| (e.o, e.i));
                let o = &mut self.outbox[n];
                (o.rid, o.uploading, o.after) = (request, None, after);
                self.request(&key.mac.clone(), req, Pending::Send(key), cx);
            }
        }
    }

    /// The Mac answered a piece.
    pub(crate) fn uploaded(&mut self, rid: u64, file: usize, msg: &Value, cx: &mut Cx) {
        let Some(o) = self.outbox.iter_mut().find(|o| o.rid == rid) else { return };
        let Some(up) = o.uploading.filter(|u| u.piece == msg["rid"].as_u64()) else { return };
        o.uploading = Some(outbox::Upload { piece: None, ..up });
        let code = msg["code"].as_str().unwrap_or("");
        if msg["ok"] == true {
            let (Some(f), Some(id), Some(have)) = (o.files.get_mut(file), msg["upload"].as_str(), msg["have"].as_u64()) else { return };
            (f.id, f.have) = (Some(id.into()), have);
            self.pump_upload(rid, cx);
            cx.animate(50.0);
        } else if code == "no_upload" && o.again < AGAIN {
            o.again += 1;
            if let Some(f) = o.files.get_mut(file) {
                (f.id, f.have) = (None, 0);
            }
            self.pump_upload(rid, cx);
        } else {
            let why = if code == "unknown_op" { OLD_MAC.to_string() } else { refusal(code, msg) };
            self.fail_upload(rid, &why, cx);
        }
    }

    /// The message goes back to the message box with its files.
    fn fail_upload(&mut self, rid: u64, why: &str, cx: &mut Cx) {
        if self.unsend(rid) {
            self.say(why, cx);
        }
    }

    /// The Mac says it no longer has a file of a message just sent: all of them go again.
    pub(crate) fn send_again(&mut self, rid: u64, cx: &mut Cx) -> bool {
        let Some(o) = self.outbox.iter_mut().find(|o| o.rid == rid && !o.files.is_empty() && o.again < AGAIN) else { return false };
        o.again += 1;
        for f in &mut o.files {
            (f.id, f.have) = (None, 0);
        }
        let key = o.key.clone();
        let queue = self.pane(&key).is_some_and(|(_, _, p)| p.busy());
        if let Some(o) = self.outbox.iter_mut().find(|o| o.rid == rid) {
            o.uploading = Some(outbox::Upload { piece: None, queue });
        }
        self.pump_upload(rid, cx);
        true
    }

    /// The Mac is back: what was on its way to it goes on from where it was.
    pub(crate) fn resume_uploads(&mut self, mac: &str, cx: &mut Cx) {
        let waiting: Vec<u64> = self.outbox.iter().filter(|o| o.key.mac == mac && o.uploading.is_some_and(|u| u.piece.is_none())).map(|o| o.rid).collect();
        for rid in waiting {
            self.pump_upload(rid, cx);
        }
    }

    /// The connection to `mac` went: what was asked of it is not answered any more.
    pub(crate) fn files_lost(&mut self, mac: &str) {
        for o in self.outbox.iter_mut().filter(|o| o.key.mac == mac) {
            if let Some(u) = &mut o.uploading {
                u.piece = None;
            }
        }
        if self.download.as_ref().is_some_and(|d| d.key.mac == mac) {
            self.download = None;
        }
    }

    // ---- from the Mac --------------------------------------------------------------------------------------------------------------

    /// A tap on a file of the open chat: shown if it is here, else fetched; a tap while it is being fetched gives that up.
    pub(crate) fn open_file(&mut self, at: (u64, u64), id: &str, cx: &mut Cx) {
        let Some(key) = self.open_chat().cloned() else { return };
        let listed = self.chats.get(&key).and_then(|c| c.items.iter().find(|e| (e.o, e.i) == at)).and_then(|e| files::listed(e).into_iter().find(|f| f.id == id).map(|f| (f.name.to_string(), f.kind.to_string(), f.size)));
        let Some((name, kind, size)) = listed else { return };
        let path = files::place(&self.files_dir, id, &name);
        if path.is_file() {
            return self.present(&path, &name, &kind, cx);
        }
        if self.download.take().is_some_and(|d| d.id == id && d.key == key) {
            return;
        }
        if !self.mac(&key.mac).is_some_and(|m| m.net == Net::Online) {
            return self.say("Your Mac is not answering.", cx);
        }
        if let Some(l) = self.file_limits(&key).filter(|l| kind != "text" && l.relay_max > 0 && size > l.relay_max && self.relayed(&key.mac)) {
            return self.say(&over_relay(l.relay_max), cx);
        }
        self.download_gen += 1;
        self.download = Some(Download { key, at, id: id.into(), name, kind, got: 0, size: 0, gen: self.download_gen, path: None });
        self.pump_download(cx);
    }

    fn pump_download(&mut self, cx: &mut Cx) {
        let Some(d) = &self.download else { return };
        let mut req = json!({"op": "file", "master": d.key.master, "pane": d.key.pane, "o": d.at.0, "i": d.at.1, "at": d.got});
        match &d.path {
            Some(path) => req["path"] = path.as_str().into(),
            None => req["file"] = d.id.as_str().into(),
        }
        let (mac, gen) = (d.key.mac.clone(), d.gen);
        self.request(&mac, req, Pending::File { gen }, cx);
    }

    /// A piece of the file being fetched arrived.
    pub(crate) fn fetched(&mut self, gen: u64, msg: &Value, cx: &mut Cx) {
        let Some(d) = self.download.as_mut().filter(|d| d.gen == gen) else { return };
        let code = msg["code"].as_str().unwrap_or("");
        if msg["ok"] != true {
            // (a Mac before tapped paths drops `path` and asks which file)
            let why = if code == "unknown_op" || (code == "bad_request" && d.path.is_some()) { OLD_MAC.to_string() } else { refusal(code, msg) };
            self.download = None;
            return self.say(&why, cx);
        }
        if d.path.is_some() {
            let id = msg["id"].as_str().filter(|i| !i.is_empty() && i.len() <= 64 && i.bytes().all(|b| b.is_ascii_hexdigit())).unwrap_or("");
            if d.got == 0 {
                d.id = id.into();
                d.name = msg["n"].as_str().unwrap_or(&d.name).to_string();
                d.kind = msg["k"].as_str().unwrap_or("").to_string();
            }
            if id.is_empty() || id != d.id {
                self.download = None;
                return self.say("That file changed while it was read. Tap it again.", cx);
            }
        }
        let bytes = msg["d"].as_str().and_then(|s| crate::wire::B64.decode(s).ok()).unwrap_or_default();
        let size = msg["size"].as_u64().unwrap_or(0);
        let path = files::place(&self.files_dir, &d.id, &d.name);
        // a tapped path that was fetched before: the same file is here already
        if d.path.is_some() && d.got == 0 && path.is_file() {
            let d = self.download.take().expect("just read");
            return self.show_fetched(d, &path, cx);
        }
        let part = path.with_extension("part-of-a-file");
        let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| {
            let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(d.got == 0).open(&part)?;
            f.seek(SeekFrom::Start(d.got))?;
            f.write_all(&bytes)
        });
        (d.got, d.size) = (d.got + bytes.len() as u64, size);
        if written.is_err() || (bytes.is_empty() && d.got < size) {
            self.download = None;
            return self.say(if written.is_err() { "No room on this phone for that file." } else { "That file is not there any more." }, cx);
        }
        if d.got < size {
            cx.animate(50.0);
            return self.pump_download(cx);
        }
        let Some(d) = self.download.take() else { return };
        if std::fs::rename(&part, &path).is_err() {
            return self.say("No room on this phone for that file.", cx);
        }
        self.show_fetched(d, &path, cx);
    }

    /// A file that is on the phone: markdown is drawn here, the rest is the phone's viewer's.
    fn present(&mut self, path: &std::path::Path, name: &str, kind: &str, cx: &mut Cx) {
        let at = path.to_string_lossy().into_owned();
        match files::markdown_text(name, path) {
            Some(text) => {
                cx.dismiss_keyboard();
                self.reader = Some(files::Reader { name: name.into(), path: at, kind: kind.into(), text });
            }
            None => photos::open(cx, &at, name, kind),
        }
    }

    fn show_fetched(&mut self, d: Download, path: &std::path::Path, cx: &mut Cx) {
        // over whatever the person went on to, a viewer must not appear
        if self.open_chat() == Some(&d.key) && !self.away && !self.locked() {
            self.toast = None;
            self.present(path, &d.name, &d.kind, cx);
        } else {
            self.say(&format!("{} is here: tap it to open.", d.name), cx);
        }
        cx.animate(50.0);
    }

    /// A tap on a file path of an answer that no card stands for: the Mac is asked for it by the answer that names it.
    pub(crate) fn open_path(&mut self, to: &str, cx: &mut Cx) {
        if !crate::paths::is_file(to) {
            return;
        }
        let Some(key) = self.open_chat().cloned() else { return };
        let named = self.chats.get(&key).and_then(|c| c.items.iter().rev().find(|e| e.k == "assistant" && e.from.is_null() && e.text.contains(to)));
        let Some(at) = named.map(|e| (e.o, e.i)) else { return };
        if self.download.as_ref().is_some_and(|d| d.key == key && d.path.as_deref() == Some(to)) {
            return;
        }
        if !self.mac(&key.mac).is_some_and(|m| m.net == Net::Online) {
            return self.say("Your Mac is not answering.", cx);
        }
        let name = files::local_name(to);
        self.say(&format!("Opening {name}…"), cx);
        self.download_gen += 1;
        self.download = Some(Download { key, at, id: String::new(), name, kind: String::new(), got: 0, size: 0, gen: self.download_gen, path: Some(to.into()) });
        self.pump_download(cx);
    }

    /// A link of an answer that names a listed file.
    pub(crate) fn open_file_link(&mut self, to: &str, cx: &mut Cx) -> bool {
        let Some(key) = self.open_chat().cloned() else { return false };
        let found = self.chats.get(&key).and_then(|c| c.items.iter().rev().find_map(|e| files::listed(e).into_iter().find(|f| f.written == to).map(|f| ((e.o, e.i), f.id.to_string()))));
        let Some((at, id)) = found else { return false };
        self.open_file(at, &id, cx);
        true
    }

    /// The fetch of this file, while it runs.
    pub fn downloading(&self, key: &Key, id: &str) -> Option<&Download> {
        self.download.as_ref().filter(|d| d.id == id && &d.key == key)
    }
}
