//! What one connection of the hub is built from: a WebSocket over bytes another thread read, and the send of a message with images.
use super::images;
use ma_core::Manager;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;

/// What somebody away from the screen may still press on a question they cannot be shown whole: these cancel it.
pub const CANCEL: [&str; 2] = ["Esc", "C-c"];
pub const BLIND: &str = "this phone cannot show all that would be approved: answer it on the Mac";

/// A stream whose reads come from what the reader thread has handed over (WouldBlock when there is none) and whose writes go straight to the socket.
pub struct Pipe {
    inbuf: VecDeque<u8>,
    out: TcpStream,
}
impl Pipe {
    /// `head`: the bytes already read past the request head.
    pub fn new(head: Vec<u8>, out: TcpStream) -> Pipe {
        Pipe { inbuf: head.into(), out }
    }
    pub fn feed(&mut self, chunk: Vec<u8>) {
        self.inbuf.extend(chunk);
    }
}
impl Read for Pipe {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        if self.inbuf.is_empty() {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        let n = b.len().min(self.inbuf.len());
        for (i, x) in self.inbuf.drain(..n).enumerate() {
            b[i] = x;
        }
        Ok(n)
    }
}
impl Write for Pipe {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.out.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// One message of a device: its words and its images (checked, saved, named by path), through the guarded send. The reply is its "sent" event.
/// `files`: uploads that are whole (files.rs). They stay on a refusal, so that sending again does not carry them again.
/// Never forced: a message typed past a dialog ends in an Enter that answers it. `discard`: the token of a refusal over text typed on the
/// Mac that could not be kept, sent back by a sender who was warned and chose to delete that text.
pub fn send_with_images(m: &Manager, store: &images::Store, id: u32, text: String, images: &[Value], files: &[PathBuf], discard: Option<&str>) -> Value {
    let refused = |code: &str, error: String| json!({"ev": "sent", "pane": id, "ok": false, "code": code, "error": error});
    if images.is_empty() && files.is_empty() && text.trim().is_empty() {
        return refused("empty", "nothing to send".into());
    }
    let saved = if images.is_empty() {
        vec![]
    } else {
        match images::accept(images).and_then(|ok| store.save_all(&ok)) {
            Ok(paths) => paths,
            Err(e) => return refused("image", e),
        }
    };
    let message = images::message(&text, &[&saved[..], files].concat());
    let sent = match discard {
        Some(token) => m.send_discarding(id, &message, true, token),
        None => m.send_around_draft(id, &message),
    };
    match sent {
        Ok(v) => json!({"ev": "sent", "pane": id, "ok": true, "result": v, "images": saved.len(), "files": files.len()}),
        Err(e) => {
            // refused before anything was typed (a dialog, a restarting window, a draft, a dead pane): the files have no message to belong to. Only "typed, but the turn did
            // not start" keeps them: the text is in the pane's box and names them.
            if e.code != ma_proto::code::NOT_SUBMITTED {
                store.forget(&saved);
            }
            let mut r = json!({"ev": "sent", "pane": id, "ok": false, "code": e.code, "error": e.msg});
            if let Some(token) = e.discard {
                r["discard"] = token.into();
            }
            r
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    #[test]
    fn an_image_message_the_guard_refuses_leaves_no_file_behind() {
        let m = Manager::new(ma_core::config::Config::default());
        let env = [("PATH".to_string(), "/usr/bin:/bin".to_string())].into();
        // the size the dialog was captured at, or it does not read as one
        let p = m.spawn(ma_proto::SpawnReq { name: "dlg".into(), argv: vec!["cat".into()], cwd: "/tmp".into(), env, rows: Some(40), cols: Some(120), on_exit: None, ..Default::default() }).unwrap();
        p.feed(&std::fs::read(format!("{}/../../fixtures/screens/permission.ansi", env!("CARGO_MANIFEST_DIR"))).unwrap());
        let t = tempfile::tempdir().unwrap();
        let store = images::Store::new(t.path().join("images"));
        // the smallest thing that sniffs as a PNG (images.rs judges the bytes)
        let png = json!(super::super::secret::B64.encode([&b"\x89PNG\r\n\x1a\n"[..], &[0u8; 24]].concat()));
        let r = send_with_images(&m, &store, p.id, "what is this?".into(), &[png.clone(), png], &[], None);
        assert_eq!((r["ok"].as_bool(), r["code"].as_str()), (Some(false), Some("dialog")), "{r}");
        let left = std::fs::read_dir(t.path().join("images")).map(|d| d.count()).unwrap_or(0);
        assert_eq!(left, 0, "the pane showed a dialog: nothing was typed and no file stays");
        p.kill(true);
    }
}
