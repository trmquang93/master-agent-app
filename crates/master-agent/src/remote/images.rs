//! Images a phone attaches to a message. The page sends the bytes inside the sealed channel (nothing else carries them); here each one is judged by its own
//! first bytes (never by the file name or the content type the phone claims), saved on this Mac in a private folder under a name of our own, and the message
//! that reaches the pane names the saved paths, the way claude reads an image from a prompt (an absolute path in the text).
use super::secret::{hex, random, B64};
use base64::Engine as _;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Images on one message.
pub const MAX_IMAGES: usize = 4;
/// One image, after the phone's own downscale (the page sends a photo at most 2048 px on its long side, usually well under 2 MB).
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// All the images of one message together.
pub const MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;
/// The text of a message (the typed words; the paths are added here).
pub const MAX_TEXT: usize = 128 * 1024;
/// A frame of a phone that may control: 8 MB of images are base64 in the message and base64 again in the sealed frame (16/9), plus the text. Every other
/// connection (not paired yet, view only) keeps the 256 KB limit.
pub const MAX_FRAME: usize = 20 * 1024 * 1024;
pub const SMALL_FRAME: usize = 256 * 1024;
/// A saved image is removed after this long (claude has read it into the conversation long before), and every one goes when remote stops.
pub const KEEP: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Png,
    Jpeg,
    Gif,
    Webp,
}
impl Kind {
    pub fn ext(self) -> &'static str {
        match self {
            Kind::Png => "png",
            Kind::Jpeg => "jpg",
            Kind::Gif => "gif",
            Kind::Webp => "webp",
        }
    }
}

/// What the bytes are. The refusal is what the page shows the user.
pub fn sniff(b: &[u8]) -> Result<Kind, String> {
    if b.is_empty() {
        return Err("the file is empty".into());
    }
    if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Ok(Kind::Png);
    }
    if b.starts_with(&[0xff, 0xd8, 0xff]) {
        return Ok(Kind::Jpeg);
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return Ok(Kind::Gif);
    }
    if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return Ok(Kind::Webp);
    }
    // an ISO media file: "ftyp" and a brand; heic / heif is what an iPhone photo is when nothing converted it
    if b.len() >= 12 && &b[4..8] == b"ftyp" && [b"heic".as_slice(), b"heix", b"hevc", b"hevx", b"heim", b"heis", b"mif1", b"msf1"].contains(&&b[8..12]) {
        return Err("HEIC photos cannot be read here: send it as JPEG (in Photos: Share, Options, Most Compatible) or use the page's own picker".into());
    }
    Err("not a PNG, JPEG, WebP or GIF image".into())
}

/// The images of a message as the page sent them (base64 strings; any other field of an entry is never read) checked against the limits, then by their bytes.
/// All or nothing: one refused image refuses the message, and nothing has been written yet.
pub fn accept(images: &[Value]) -> Result<Vec<(Kind, Vec<u8>)>, String> {
    if images.len() > MAX_IMAGES {
        return Err(format!("at most {MAX_IMAGES} images in one message"));
    }
    let mut out = Vec::with_capacity(images.len());
    let mut total = 0usize;
    for (n, v) in images.iter().enumerate() {
        let who = format!("image {}", n + 1);
        let Some(s) = v.as_str() else { return Err(format!("{who} is not an image")) };
        // the size first, from the text's length: nothing big is decoded
        if s.len() / 4 * 3 > MAX_IMAGE_BYTES + 3 {
            return Err(format!("{who} is over {} MB", MAX_IMAGE_BYTES >> 20));
        }
        let b = B64.decode(s).map_err(|_| format!("{who} is not valid image data"))?;
        if b.len() > MAX_IMAGE_BYTES {
            return Err(format!("{who} is over {} MB", MAX_IMAGE_BYTES >> 20));
        }
        total += b.len();
        if total > MAX_TOTAL_BYTES {
            return Err(format!("the images are over {} MB together", MAX_TOTAL_BYTES >> 20));
        }
        out.push((sniff(&b).map_err(|e| format!("{who}: {e}"))?, b));
    }
    Ok(out)
}

/// The private folder the images live in.
pub struct Store {
    dir: PathBuf,
    /// what this run saved and not yet removed: a window that stops removes these, never another window's files in the same folder
    made: Mutex<Vec<PathBuf>>,
    /// files arriving in pieces, by their id (files.rs)
    pub(super) uploads: Mutex<HashMap<String, super::files::Upload>>,
}

/// A name this folder's files have: 32 hex digits and an image's extension, or 16, a dot and the name of a file a phone sent (files.rs).
pub(super) fn ours_name(name: &str) -> bool {
    let hex = |s: &[u8]| s.iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c));
    let b = name.as_bytes();
    let image = b.len() > 33 && hex(&b[..32]) && b[32] == b'.' && ["png", "jpg", "gif", "webp"].contains(&&name[33..]);
    image || (b.len() > 17 && hex(&b[..16]) && b[16] == b'.')
}

impl Store {
    pub fn new(dir: PathBuf) -> Store {
        Store { dir, made: Mutex::new(vec![]), uploads: Mutex::new(HashMap::new()) }
    }

    pub(super) fn folder(&self) -> &std::path::Path {
        &self.dir
    }

    /// A file this store made.
    pub(super) fn made(&self, path: &std::path::Path) {
        self.made.lock().unwrap().push(path.to_path_buf());
    }

    #[cfg(test)]
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    /// The folder exists, is ours (a real folder, not a link someone put there) and only we can enter it.
    pub(super) fn prepare(&self) -> std::io::Result<()> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir)?;
        let md = std::fs::symlink_metadata(&self.dir)?;
        if !md.is_dir() || md.uid() != unsafe { libc::geteuid() } {
            return Err(std::io::Error::other("the image folder is not a folder of this user"));
        }
        if md.mode() & 0o077 != 0 {
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    /// Write one image under a name of our own (32 random hex digits and the extension of what the bytes are). Mode 0600 from the first byte; never overwrites,
    /// never follows a link.
    pub fn save(&self, kind: Kind, bytes: &[u8]) -> std::io::Result<PathBuf> {
        self.prepare()?;
        let path = self.dir.join(format!("{}.{}", hex(&random(16)), kind.ext()));
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&path)?;
        if let Err(e) = f.write_all(bytes).and_then(|_| f.flush()) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        self.made.lock().unwrap().push(path.clone());
        Ok(path)
    }

    /// Save every image of a message, or none of them.
    pub fn save_all(&self, images: &[(Kind, Vec<u8>)]) -> Result<Vec<PathBuf>, String> {
        let _ = self.sweep(KEEP);
        let mut paths: Vec<PathBuf> = vec![];
        for (k, b) in images {
            match self.save(*k, b) {
                Ok(p) => paths.push(p),
                Err(e) => {
                    self.forget(&paths);
                    return Err(format!("the Mac could not save the image: {e}"));
                }
            }
        }
        Ok(paths)
    }

    /// Remove files this store saved (a message that was refused after its images were written). Only a path it made is ever removed.
    pub fn forget(&self, paths: &[PathBuf]) {
        let mut made = self.made.lock().unwrap();
        for p in paths {
            if made.contains(p) {
                let _ = std::fs::remove_file(p);
                made.retain(|q| q != p);
            }
        }
    }

    /// Remove our files older than `ttl` (nothing else in the folder is touched); how many went.
    pub fn sweep(&self, ttl: Duration) -> usize {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return 0 };
        let now = SystemTime::now();
        rd.flatten()
            .filter(|e| e.file_name().to_str().is_some_and(ours_name) && e.file_type().is_ok_and(|t| t.is_file()))
            .filter(|e| e.metadata().and_then(|m| m.modified()).is_ok_and(|t| now.duration_since(t).unwrap_or_default() >= ttl))
            .filter(|e| std::fs::remove_file(e.path()).is_ok())
            .count()
    }
}


/// The message as the pane gets it: the words, then one saved path per line. A path is typed as claude's own drag and drop types it (a space escaped).
pub fn message(text: &str, paths: &[PathBuf]) -> String {
    let mut m = text.trim_end().to_string();
    for (i, p) in paths.iter().enumerate() {
        if !m.is_empty() {
            m.push_str(if i == 0 { "\n\n" } else { "\n" });
        }
        m.push_str(&p.display().to_string().replace(' ', "\\ "));
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
    fn b64(b: &[u8]) -> Value {
        Value::String(B64.encode(b))
    }
    fn with_head(head: &[u8], n: usize) -> Vec<u8> {
        let mut v = head.to_vec();
        v.resize(n, 7);
        v
    }

    #[test]
    fn the_type_comes_from_the_bytes_never_from_a_name() {
        assert_eq!(sniff(PNG), Ok(Kind::Png));
        assert_eq!(sniff(&[0xff, 0xd8, 0xff, 0xe0, 0, 0x10]), Ok(Kind::Jpeg));
        assert_eq!(sniff(b"GIF89a\x01\x00"), Ok(Kind::Gif));
        assert_eq!(sniff(b"GIF87a\x01\x00"), Ok(Kind::Gif));
        assert_eq!(sniff(b"RIFF\x24\x00\x00\x00WEBPVP8 "), Ok(Kind::Webp));
        for (what, bytes) in [("html", b"<html><script>alert(1)</script>".as_slice()), ("svg", b"<svg xmlns='http://www.w3.org/2000/svg'/>"), ("a script", b"#!/bin/sh\nrm -rf /"), ("zip", b"PK\x03\x04abcdefgh"), ("pdf", b"%PDF-1.7 abc"), ("RIFF wave", b"RIFF\x24\x00\x00\x00WAVEfmt ")] {
            assert!(sniff(bytes).is_err(), "{what} is not an image the Mac takes");
        }
        assert!(sniff(b"").unwrap_err().contains("empty"));
    }

    #[test]
    fn a_heic_photo_is_refused_with_a_message_that_says_what_to_do() {
        let heic = with_head(b"\0\0\0\x18ftypheic\0\0\0\0", 64);
        let e = sniff(&heic).unwrap_err();
        assert!(e.contains("HEIC") && e.contains("JPEG"), "{e}");
        assert!(sniff(&with_head(b"\0\0\0\x1cftypmif1\0\0\0\0", 64)).unwrap_err().contains("HEIC"), "mif1 is a heif");
        assert!(sniff(&with_head(b"\0\0\0\x18ftypmp42\0\0\0\0", 64)).unwrap_err().contains("not a PNG"), "a video is no image");
    }

    #[test]
    fn the_limits_hold_and_a_refusal_names_the_image() {
        assert_eq!(accept(&[b64(PNG), b64(PNG)]).unwrap().len(), 2);
        assert!(accept(&[]).unwrap().is_empty());
        let five: Vec<Value> = (0..5).map(|_| b64(PNG)).collect();
        assert!(accept(&five).unwrap_err().contains("at most 4"));
        let big = with_head(PNG, MAX_IMAGE_BYTES + 1);
        assert!(accept(&[b64(PNG), b64(&big)]).unwrap_err().starts_with("image 2 is over 5 MB"));
        let edge = with_head(PNG, MAX_IMAGE_BYTES);
        assert!(accept(&[b64(&edge)]).is_ok(), "exactly the cap is fine");
        let together: Vec<Value> = (0..3).map(|_| b64(&edge)).collect();
        assert!(accept(&together).unwrap_err().contains("8 MB together"), "3 x 5 MB is over the message cap");
        assert!(accept(&[Value::String("not base64!!".into())]).unwrap_err().contains("not valid image data"));
        assert!(accept(&[Value::from(3)]).unwrap_err().contains("not an image"));
        assert!(accept(&[b64(PNG), b64(b"<html>")]).unwrap_err().starts_with("image 2: not a PNG"), "one bad image refuses the message");
        // an entry is a string: a field a client adds (a file name, a content type) is not even looked at
        assert!(accept(&[serde_json::json!({"name": "../../etc/passwd", "type": "image/png", "b64": B64.encode(PNG)})]).is_err());
    }

    #[test]
    fn a_saved_image_is_private_named_by_us_and_exactly_what_was_sent() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::new(t.path().join("remote-images"));
        let p = s.save(Kind::Png, PNG).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), PNG);
        let name = p.file_name().unwrap().to_str().unwrap();
        assert!(ours_name(name) && name.ends_with(".png") && name.len() == 36, "{name}");
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o600, "files are 0600");
        assert_eq!(std::fs::metadata(s.dir()).unwrap().mode() & 0o777, 0o700, "the folder is 0700");
        let q = s.save(Kind::Png, PNG).unwrap();
        assert_ne!(p, q, "a new name every time");
        assert!(p.starts_with(s.dir()) && p.is_absolute());
    }

    #[test]
    fn a_folder_that_is_too_open_or_is_a_link_is_not_used() {
        let t = tempfile::tempdir().unwrap();
        let open = t.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        Store::new(open.clone()).save(Kind::Gif, b"GIF89a").unwrap();
        assert_eq!(std::fs::metadata(&open).unwrap().mode() & 0o777, 0o700, "tightened before use");
        let target = t.path().join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(Store::new(link).save(Kind::Png, PNG).is_err(), "a link in place of the folder is refused");
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0, "and nothing was written through it");
    }

    #[test]
    fn the_sweep_removes_only_our_old_files() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::new(t.path().join("i"));
        let a = s.save(Kind::Png, PNG).unwrap();
        let b = s.save(Kind::Jpeg, &[0xff, 0xd8, 0xff]).unwrap();
        std::fs::write(s.dir().join("notes.txt"), "mine").unwrap();
        std::fs::write(s.dir().join("0123456789abcdef0123456789abcdef.exe"), "x").unwrap();
        assert_eq!(s.sweep(Duration::from_secs(3600)), 0, "young files stay");
        assert!(a.exists() && b.exists());
        assert_eq!(s.sweep(Duration::ZERO), 2, "a ttl of nothing takes both");
        assert!(!a.exists() && !b.exists());
        assert!(s.dir().join("notes.txt").exists() && s.dir().join("0123456789abcdef0123456789abcdef.exe").exists(), "a file that is not ours is never touched");
    }

    #[test]
    fn save_all_leaves_nothing_when_one_cannot_be_written_and_forget_removes_what_it_made() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::new(t.path().join("i"));
        let paths = s.save_all(&[(Kind::Png, PNG.to_vec()), (Kind::Gif, b"GIF89a".to_vec())]).unwrap();
        assert_eq!(paths.len(), 2);
        s.forget(&paths);
        assert_eq!(std::fs::read_dir(s.dir()).unwrap().count(), 0);
        let other = t.path().join("not-ours.txt");
        std::fs::write(&other, "x").unwrap();
        s.forget(std::slice::from_ref(&other));
        assert!(other.exists(), "never removes a file it did not make");
    }

    #[test]
    fn the_message_has_the_words_then_one_path_per_line() {
        let a = PathBuf::from("/tmp/x/0123456789abcdef0123456789abcdef.png");
        let b = PathBuf::from("/tmp/x/fedcba9876543210fedcba9876543210.jpg");
        assert_eq!(message("what is wrong here?", std::slice::from_ref(&a)), "what is wrong here?\n\n/tmp/x/0123456789abcdef0123456789abcdef.png");
        assert_eq!(message("compare", &[a.clone(), b.clone()]), "compare\n\n/tmp/x/0123456789abcdef0123456789abcdef.png\n/tmp/x/fedcba9876543210fedcba9876543210.jpg");
        assert_eq!(message("", std::slice::from_ref(&a)), "/tmp/x/0123456789abcdef0123456789abcdef.png", "an image alone");
        assert_eq!(message("hi\n\n", &[]), "hi");
        assert_eq!(message("x", &[PathBuf::from("/tmp/with space/a.png")]), "x\n\n/tmp/with\\ space/a.png", "a space is escaped like a dropped file");
    }
}
