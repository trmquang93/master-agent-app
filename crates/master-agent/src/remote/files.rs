//! Files other than pictures, both ways: a video, sound, a PDF, text or code, an archive.
//!
//! **From a phone** a file is too big for one message (the relay takes 16 MiB, and a phone gives up a link it has heard nothing on for 40 s),
//! so it arrives in pieces (`upload`), each at the offset it says, into the private folder the attached images live in, under a random name
//! that keeps the file's own name and extension. `send` then names the finished uploads, and the pane gets their paths.
//!
//! **To a phone** an answer's links are listed with the answer (name, size, kind), and the phone asks for the bytes in pieces (`file`). As
//! with pictures the request names a record of the transcript and an id, never a path: the file is found in the transcript again, by the
//! same rules. Only a phone that may control is told of files. Text is redacted like the chat it comes from.
use super::images::{ours_name, Store, KEEP};
use super::pics;
use super::secret::{hex, random, B64};
use base64::Engine as _;
use ma_master::worker_redact::redact;
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The biggest file either way, on the Mac's network.
pub const MAX_FILE: u64 = 100 << 20;
/// ... and through the relay (Remote Access): each byte crosses it as 1.8, and a room has 2 GiB a day.
pub const RELAY_MAX_FILE: u64 = 50 << 20;
/// Files on one message.
pub const MAX_FILES: usize = 4;
/// The bytes of one reply to `file`: sealed, well under the relay's 2 MiB.
pub const CHUNK: usize = 256 << 10;
/// The most one `upload` carries.
const MAX_PIECE: usize = 1 << 20;
/// A text file is read whole to be redacted, so only a small one is shown.
pub const TEXT_MAX: u64 = 2 << 20;
/// What the upload folder may hold.
const FOLDER_MAX: u64 = 2 << 30;
/// Files listed under one answer.
const MAX_LISTED: usize = 8;
/// The folder of what phones sent, under the window's socket folder.
pub const FOLDER: &str = "remote-images";

/// A refused request: its code and the words the phone shows.
pub type Refused = (&'static str, String);

fn refused<T>(code: &'static str, why: impl Into<String>) -> Result<T, Refused> {
    Err((code, why.into()))
}

fn too_big(size: u64, relayed: bool) -> Result<(), Refused> {
    if size > MAX_FILE {
        return refused("too_big", format!("The file is over {} MB.", MAX_FILE >> 20));
    }
    if relayed && size > RELAY_MAX_FILE {
        return refused("too_big", format!("Over {} MB through Remote Access: use the same Wi-Fi as the Mac.", RELAY_MAX_FILE >> 20));
    }
    Ok(())
}

// ---- from a phone ------------------------------------------------------------------------------------------------------------------

pub struct Upload {
    path: PathBuf,
    size: u64,
    have: u64,
}

/// The name a phone gave, made safe to type into a pane and to save: no folder, no space, no leading dot, at most 60 characters with the
/// extension kept.
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let clean = clean.trim_start_matches('.');
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.chars().count() <= 10 => (s, format!(".{e}")),
        _ => (clean, String::new()),
    };
    let stem: String = stem.chars().take(60 - ext.chars().count()).collect();
    // a file system counts bytes, not characters
    let mut stem = stem;
    while stem.len() + ext.len() > 180 {
        stem.pop();
    }
    if stem.is_empty() {
        format!("file{ext}")
    } else {
        format!("{stem}{ext}")
    }
}

impl Store {
    fn held(&self) -> u64 {
        let Ok(rd) = std::fs::read_dir(self.folder()) else { return 0 };
        rd.flatten().filter(|e| e.file_name().to_str().is_some_and(ours_name)).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
    }

    /// One piece of a file: (the upload's id, how much of the file is here). A piece that is not the next one writes nothing: the answer
    /// says where to go on from.
    pub fn upload(&self, req: &Value, relayed: bool) -> Result<(String, u64), Refused> {
        let (Some(size), Some(at), Some(d)) = (req["size"].as_u64(), req["at"].as_u64(), req["d"].as_str()) else { return refused("bad_request", "not a piece of a file") };
        if size == 0 {
            return refused("file", "The file is empty.");
        }
        too_big(size, relayed)?;
        if d.len() / 4 * 3 > MAX_PIECE + 3 {
            return refused("bad_request", "a piece that big is not taken");
        }
        let Ok(bytes) = B64.decode(d) else { return refused("bad_request", "not a piece of a file") };
        let failed = |e: std::io::Error| ("file", format!("The Mac could not save the file: {e}"));
        let mut uploads = self.uploads.lock().unwrap();
        let id = match req["upload"].as_str() {
            Some(id) => id.to_string(),
            None => {
                let _ = self.sweep(KEEP);
                uploads.retain(|_, u| u.path.exists());
                if self.held() + size > FOLDER_MAX {
                    return refused("file", "The Mac holds too many files from phones. Try again tomorrow.");
                }
                self.prepare().map_err(failed)?;
                // (16 digits and a dot: a longer or unbroken run of them is what redaction takes out of claude's words, link and all)
                let id = hex(&random(8));
                let path = self.folder().join(format!("{id}.{}", safe_name(req["name"].as_str().unwrap_or(""))));
                std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&path).map_err(failed)?;
                self.made(&path);
                uploads.insert(id.clone(), Upload { path, size, have: 0 });
                id
            }
        };
        let Some(u) = uploads.get_mut(&id).filter(|u| u.size == size && u.path.is_file()) else { return refused("no_upload", "The Mac no longer has that file: sending it again.") };
        if at == u.have {
            if at + bytes.len() as u64 > size {
                return refused("bad_request", "more than the file's size");
            }
            let f = std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NOFOLLOW).open(&u.path).map_err(failed)?;
            f.write_all_at(&bytes, at).map_err(failed)?;
            u.have += bytes.len() as u64;
        }
        Ok((id, u.have))
    }

    /// The path of a finished upload.
    pub fn uploaded(&self, id: &str) -> Option<PathBuf> {
        self.uploads.lock().unwrap().get(id).filter(|u| u.have == u.size && u.path.is_file()).map(|u| u.path.clone())
    }
}

/// A path a phone's file was saved under.
fn is_upload(p: &Path) -> bool {
    p.parent().and_then(Path::file_name).is_some_and(|d| d == FOLDER) && upload_name(p).is_some()
}

/// The file's own name, out of the one it was saved under.
fn upload_name(p: &Path) -> Option<&str> {
    let n = p.file_name()?.to_str()?;
    (n.len() > 17 && ours_name(n) && n.as_bytes()[16] == b'.').then(|| &n[17..])
}

// ---- to a phone --------------------------------------------------------------------------------------------------------------------

/// What a file is by its name: None for what is not sent (a picture goes its own way, see pics.rs; a dot file is somebody's settings).
pub fn kind_of(path: &str) -> Option<&'static str> {
    let p = Path::new(path);
    if p.file_name()?.to_str()?.starts_with('.') {
        return None;
    }
    Some(match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp4" | "mov" | "m4v" | "webm" => "video",
        "mp3" | "m4a" | "wav" | "aac" | "ogg" | "flac" | "caf" => "audio",
        "pdf" => "pdf",
        "zip" | "tar" | "gz" | "tgz" => "zip",
        "txt" | "md" | "markdown" | "json" | "jsonl" | "csv" | "tsv" | "log" | "yaml" | "yml" | "toml" | "xml" | "html" | "css" | "js" | "ts" | "tsx" | "jsx" | "py" | "rs" | "go" | "swift" | "kt" | "java" | "c" | "h" | "cpp" | "hpp" | "m" | "sh" | "zsh" | "rb" | "php" | "sql" | "diff" | "patch" | "ini" | "cfg" | "conf" | "gradle" | "svg" => "text",
        "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" => "doc",
        _ => return None,
    })
}

/// Kinds of data and settings, where a password or a key is usually kept.
const DATA_EXT: [&str; 12] = ["json", "jsonl", "yaml", "yml", "toml", "ini", "cfg", "conf", "csv", "tsv", "xml", "txt"];
/// A folder whose files stay on the Mac, wherever it lies.
const SECRET_DIRS: [&str; 12] = [".ssh", ".aws", ".gnupg", ".kube", ".docker", ".azure", ".git", ".appstoreconnect", "gcloud", "private_keys", "secrets", ".secrets"];

/// Keys, credentials, .env and the like: by folder and by name (the bytes are not read).
fn secret(p: &Path) -> bool {
    if p.parent().is_some_and(|d| d.components().any(|c| c.as_os_str().to_str().is_some_and(|c| SECRET_DIRS.contains(&c.to_ascii_lowercase().as_str())))) {
        return true;
    }
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
    const WORDS: [&str; 10] = ["secret", "secrets", "credential", "credentials", "password", "passwords", "passwd", "token", "tokens", "adminsdk"];
    let joined = stem.replace(['-', '_', '.'], "");
    name.starts_with(".env")
        || stem.starts_with("id_rsa")
        || stem.starts_with("id_ed25519")
        || ["env", "pem", "key", "p8", "p12", "pfx", "keystore", "jks", "mobileprovision", "kdbx"].contains(&ext)
        || (DATA_EXT.contains(&ext) && (stem.split(['-', '_', '.', ' ']).any(|w| WORDS.contains(&w)) || ["serviceaccount", "privatekey", "apikey"].iter().any(|w| joined.contains(w)) || name == "auth.json" || name == "settings.local.json"))
        // a document only by its whole name: "password-reset.md" is a plan, "passwords.md" is not
        || (["md", "markdown", "doc", "docx", "xls", "xlsx", ""].contains(&ext) && WORDS.contains(&stem))
}

/// A file a phone may be given: of a kind it takes, and not one that holds keys.
pub fn sendable(p: &Path) -> bool {
    p.to_str().is_some_and(|s| kind_of(s).is_some()) && !secret(p)
}

/// The path a written name means: no line number after it (`src/lib.rs:12`, `a.md#L3`).
fn without_line(s: &str) -> &str {
    let mut s = s.split_once("#L").map_or(s, |(p, _)| p);
    while let Some((p, _)) = s.rsplit_once(':').filter(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit() || b == b'-')) {
        s = p;
    }
    s
}

/// Does `text` hold `written` as a whole name, not as a part of a longer one?
pub fn mentions(text: &str, written: &str) -> bool {
    let edge = |c: char| c.is_whitespace() || "\"'`()<>[]{},;*|".contains(c);
    !written.is_empty()
        && written.len() < 1024
        && text.match_indices(written).any(|(at, _)| {
            let after = text[at + written.len()..].trim_start_matches(['.', ':']);
            text[..at].chars().next_back().is_none_or(edge) && after.chars().next().is_none_or(edge)
        })
}

/// The file a tapped path means, when a message names it and the phone was given no card for it. A relative one is looked for in each folder of
/// `cwds` in turn (where the message was written, then where the session started), and must stay inside it; what may be read is
/// `pics::allowed` and `sendable`. Each no says which it is.
pub fn at_path(written: &str, home: &Path, cwds: &[Option<&Path>]) -> Result<Found, Refused> {
    let no = |why: &str| -> Result<Found, Refused> { refused("file", why.to_string()) };
    let kept = || no("The Mac does not send that file: keys, passwords, settings and files outside what a session may show stay on it.");
    if home.as_os_str().is_empty() {
        return kept();
    }
    let raw = without_line(written.trim());
    let raw = raw.strip_prefix("file://").unwrap_or(raw);
    // a link's target writes a space as %20; a name may also hold a % of its own
    for path in [Some(raw.to_string()), pics::unescape(raw)].into_iter().flatten() {
        for cwd in cwds {
            let p = match path.strip_prefix("~/") {
                Some(r) => home.join(r),
                None if Path::new(&path).is_absolute() => PathBuf::from(&path),
                None => match cwd {
                    Some(c) => c.join(&path),
                    None => continue,
                },
            };
            let Ok(md) = std::fs::metadata(&p) else { continue };
            if md.is_dir() {
                return no("That is a folder, not a file.");
            }
            let Some(real) = pics::allowed(&path, home, *cwd, &sendable) else {
                return match kind_of(&path) {
                    None if !secret(&p) => no("The phone cannot get that kind of file."),
                    _ => kept(),
                };
            };
            let own = is_upload(&real);
            return match Found::new(real, written.to_string(), own) {
                Some(f) => Ok(f),
                None => no("That file is empty, or over 100 MB."),
            };
        }
    }
    no("That file is not on the Mac: nothing by that name in the session's folder.")
}

/// One file a message names.
pub struct Found {
    pub path: PathBuf,
    pub kind: &'static str,
    /// sent by a phone: what the person had, not redacted
    pub own: bool,
    pub id: String,
    pub name: String,
    pub size: u64,
    /// as the message writes it
    pub written: String,
}

impl Found {
    fn new(path: PathBuf, written: String, own: bool) -> Option<Found> {
        let md = std::fs::symlink_metadata(&path).ok()?;
        if !md.is_file() || md.len() == 0 || md.len() > MAX_FILE {
            return None;
        }
        let name = if own { upload_name(&path)?.to_string() } else { path.file_name()?.to_string_lossy().into_owned() };
        let kind = kind_of(&name)?;
        let mut h = DefaultHasher::new();
        (&path, md.len(), md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos())).hash(&mut h);
        Some(Found { id: format!("{:016x}", h.finish()), size: md.len(), path, kind, own, name, written })
    }

    pub fn value(&self) -> Value {
        json!({"id": self.id, "n": self.name, "size": self.size, "k": self.kind, "p": self.written})
    }
}

/// The files the person's own message names: what a phone uploaded, one path a line.
pub fn sent(text: &str) -> Vec<Found> {
    let mut out: Vec<Found> = vec![];
    for line in text.lines() {
        let p = PathBuf::from(line.trim().replace("\\ ", " "));
        if out.len() < MAX_LISTED && p.is_absolute() && is_upload(&p) {
            out.extend(std::fs::canonicalize(&p).ok().filter(|r| is_upload(r)).and_then(|r| Found::new(r, line.trim().to_string(), true)));
        }
    }
    out
}

/// The files an answer of claude names, by the rule of a picture's link (pics.rs). Text and code only from a markdown link: an answer about
/// code names files all the time.
pub fn named(text: &str, home: &Path, cwd: Option<&str>) -> Vec<Found> {
    let mut out: Vec<Found> = vec![];
    if home.as_os_str().is_empty() {
        return out;
    }
    let wanted = |path: &str, link: bool| kind_of(path).is_some_and(|k| link || k != "text");
    for (written, path) in pics::linked_in(text, &wanted) {
        if out.len() == MAX_LISTED {
            break;
        }
        if let Some(f) = pics::allowed(&path, home, cwd.map(Path::new), &sendable).and_then(|r| {
            let own = is_upload(&r);
            Found::new(r, written, own)
        }) {
            out.push(f);
        }
    }
    out
}

/// The piece of a file from `at`, and the size of the whole as this phone gets it.
pub fn piece(f: &Found, at: u64, relayed: bool) -> Result<(Vec<u8>, u64), Refused> {
    let gone = |_| ("file", "That file is not there any more.".to_string());
    let mut file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&f.path).map_err(gone)?;
    if f.kind == "text" && !f.own {
        if f.size > TEXT_MAX {
            return refused("too_big", format!("Over {} MB of text: open it on the Mac.", TEXT_MAX >> 20));
        }
        let mut all = vec![];
        (&mut file).take(TEXT_MAX + 1).read_to_end(&mut all).map_err(gone)?;
        let clean = redact(&String::from_utf8_lossy(&all)).into_bytes();
        let from = (at as usize).min(clean.len());
        return Ok((clean[from..clean.len().min(from + CHUNK)].to_vec(), clean.len() as u64));
    }
    too_big(f.size, relayed)?;
    file.seek(SeekFrom::Start(at.min(f.size))).map_err(gone)?;
    let mut bytes = Vec::with_capacity(CHUNK);
    file.take(CHUNK as u64).read_to_end(&mut bytes).map_err(gone)?;
    Ok((bytes, f.size))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let t = tempfile::tempdir().unwrap();
        let s = Store::new(t.path().join(FOLDER));
        (t, s)
    }

    fn req(upload: Option<&str>, size: u64, at: u64, bytes: &[u8]) -> Value {
        json!({"upload": upload, "name": "My clip (1).MP4", "size": size, "at": at, "d": B64.encode(bytes)})
    }

    #[test]
    fn a_file_arrives_in_pieces_at_the_offsets_they_say() {
        let (_t, s) = store();
        let (id, have) = s.upload(&req(None, 10, 0, b"01234"), false).unwrap();
        assert_eq!(have, 5);
        assert!(s.uploaded(&id).is_none(), "not whole yet");
        // the same piece again (the answer was lost) and one from further on write nothing and say where to go on
        assert_eq!(s.upload(&req(Some(&id), 10, 0, b"xxxxx"), false).unwrap().1, 5);
        assert_eq!(s.upload(&req(Some(&id), 10, 8, b"89"), false).unwrap().1, 5);
        assert_eq!(s.upload(&req(Some(&id), 10, 5, b"567890"), false).unwrap_err().0, "bad_request", "past its size");
        assert_eq!(s.upload(&req(Some(&id), 10, 5, b"56789"), false).unwrap().1, 10);
        let path = s.uploaded(&id).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"0123456789");
        assert_eq!(upload_name(&path), Some("My_clip__1_.MP4"));
        assert!(is_upload(&path));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(s.sweep(std::time::Duration::ZERO), 1, "swept like an image");
        assert_eq!(s.upload(&req(Some(&id), 10, 10, b""), false).unwrap_err().0, "no_upload");
    }

    #[test]
    fn a_file_over_the_limit_is_refused_before_a_byte_is_kept_and_the_relay_takes_less() {
        let (_t, s) = store();
        let e = s.upload(&req(None, MAX_FILE + 1, 0, b"a"), false).unwrap_err();
        assert_eq!((e.0, e.1.contains("over 100 MB")), ("too_big", true), "{e:?}");
        let e = s.upload(&req(None, RELAY_MAX_FILE + 1, 0, b"a"), true).unwrap_err();
        assert_eq!((e.0, e.1.contains("same Wi-Fi")), ("too_big", true), "{e:?}");
        assert!(s.upload(&req(None, RELAY_MAX_FILE + 1, 0, b"a"), false).is_ok(), "on the Mac's network it goes");
        assert_eq!(s.upload(&req(None, 0, 0, b""), false).unwrap_err().0, "file");
    }

    #[test]
    fn a_name_cannot_leave_the_folder_or_break_the_line_it_is_typed_in() {
        assert_eq!(safe_name("../../.zshrc"), "zshrc");
        assert_eq!(safe_name("a b\n$(rm).pdf"), "a_b___rm_.pdf");
        assert_eq!(safe_name("báo cáo.pdf"), "báo_cáo.pdf");
        assert_eq!(safe_name(""), "file");
        assert_eq!(safe_name(&format!("{}.mov", "x".repeat(300))).chars().count(), 60);
        assert!(safe_name(&"đ".repeat(300)).len() <= 180);
    }

    #[test]
    fn what_an_answer_names_is_listed_and_read_by_the_rules_of_a_link() {
        let t = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(t.path()).unwrap();
        for (name, bytes) in [("demo.mp4", "video"), ("notes.txt", "token=ghp_0123456789abcdefghijklmnopqrstuvwxyz\nplain"), ("code.rs", "fn a() {}"), (".env", "A=1"), ("key.pem", "x"), (".ssh/a.mp4", "x")] {
            let p = home.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        let h = home.display();
        let text = format!("see [clip]({h}/demo.mp4), [notes]({h}/notes.txt), `{h}/code.rs`, [env]({h}/.env), [k]({h}/key.pem), [s]({h}/.ssh/a.mp4)");
        let found = named(&text, &home, None);
        assert_eq!(found.iter().map(|f| (f.name.as_str(), f.kind)).collect::<Vec<_>>(), [("demo.mp4", "video"), ("notes.txt", "text")]);
        assert_eq!(found[0].value()["size"], 5);
        let (bytes, size) = piece(&found[0], 2, false).unwrap();
        assert_eq!((bytes.as_slice(), size), (&b"deo"[..], 5));
        let (bytes, size) = piece(&found[1], 0, false).unwrap();
        let said = String::from_utf8(bytes).unwrap();
        assert!(!said.contains("ghp_0123") && said.contains("plain") && size == said.len() as u64, "{said}");
    }

    #[test]
    fn a_tapped_path_is_found_in_the_session_s_folder_and_keys_stay_on_the_mac() {
        use std::os::unix::fs::symlink;
        let t = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(t.path()).unwrap();
        let (home, work) = (root.join("home"), root.join("home/work"));
        for (name, bytes) in [
            ("work/.local/reports/plan-2026-12-30.md", "# Plan"), ("work/src/lib.rs", "fn a() {}"), ("work/src/secret.rs", "fn b() {}"), ("work/my notes.md", "n"),
            ("work/.env", "A=1"), ("work/prod.env", "A=1"), ("work/id_rsa", "k"), ("work/key.pem", "k"), ("work/config/credentials.json", "{}"), ("work/api-token.yml", "a: 1"),
            ("work/secrets/notes.md", "n"), ("work/passwords.md", "n"), ("work/password-reset.md", "plan"), ("work/a.bin", "b"), (".ssh/notes.md", "n"), (".claude/x.json", "{}"), ("docs/out.md", "o"),
        ] {
            let p = home.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        symlink(home.join(".ssh/notes.md"), work.join("innocent.md")).unwrap();
        symlink(work.join("config/credentials.json"), work.join("plain.json")).unwrap();
        symlink(home.join("docs/out.md"), work.join("outside.md")).unwrap();
        let sub = work.join("src");
        let ask = |written: &str, cwd: &Path| at_path(written, &home, &[Some(cwd), Some(&work)]).map(|f| (f.name, f.kind)).map_err(|e| e.1);

        // relative to the session's folder, dot folders inside it too; where the message was written first, then where the session started
        assert_eq!(ask(".local/reports/plan-2026-12-30.md", &work).unwrap(), ("plan-2026-12-30.md".to_string(), "text"));
        assert_eq!(ask(".local/reports/plan-2026-12-30.md", &sub).unwrap().0, "plan-2026-12-30.md");
        assert_eq!(ask("src/lib.rs:12:3", &work).unwrap().0, "lib.rs");
        assert_eq!(ask("lib.rs#L4", &sub).unwrap().0, "lib.rs");
        assert_eq!(ask("src/secret.rs", &work).unwrap().0, "secret.rs", "source code is code");
        assert_eq!(ask("my%20notes.md", &work).unwrap().0, "my notes.md");
        assert_eq!(ask("password-reset.md", &work).unwrap().0, "password-reset.md", "a plan about passwords");
        // an absolute one, and ~/ : a folder of home that is not hidden
        assert_eq!(ask(&work.join("src/lib.rs").display().to_string(), &work).unwrap().0, "lib.rs");
        assert_eq!(ask("~/docs/out.md", &work).unwrap().0, "out.md");

        let missing = ask("no/such.md", &work).unwrap_err();
        assert!(missing.contains("not on the Mac"), "{missing}");
        assert!(ask("src", &work).unwrap_err().contains("folder"));
        assert!(ask("a.bin", &work).unwrap_err().contains("kind of file"));
        let absolute = home.join(".claude/x.json").display().to_string();
        for kept in [
            ".env", "prod.env", "id_rsa", "key.pem", "config/credentials.json", "api-token.yml", "secrets/notes.md", "passwords.md",
            // out of the folder, by ".." or by a link, and a link to a secret under an innocent name
            "../docs/out.md", "outside.md", "innocent.md", "plain.json", "~/.ssh/notes.md", &absolute,
        ] {
            let said = ask(kept, &work).expect_err(kept);
            assert!(said.contains("does not send that file"), "{kept}: {said}");
        }
        assert!(at_path("src/lib.rs", Path::new(""), &[Some(&work)]).is_err(), "no home: nothing is read");
    }

    #[test]
    fn a_path_must_be_named_whole_by_the_message() {
        let text = "Chi tiết: `.local/reports/a-2026.md`. See [n](docs/n.md), /tmp/x/y.txt: and `src/lib.rs:3`\n```\necho `date\n```\nthen `README.md`";
        for named in [".local/reports/a-2026.md", "docs/n.md", "/tmp/x/y.txt", "src/lib.rs:3", "README.md"] {
            assert!(mentions(text, named), "{named}");
        }
        for not in ["reports/a-2026.md", "a-2026.md", "/tmp/x", "lib.rs:3", ".local/reports/a-2026", "/etc/passwd", ""] {
            assert!(!mentions(text, not), "{not}");
        }
    }

    #[test]
    fn the_persons_own_message_lists_what_the_phone_uploaded_and_nothing_else() {
        let (t, s) = store();
        let (id, _) = s.upload(&req(None, 2, 0, b"ok"), false).unwrap();
        let path = std::fs::canonicalize(s.uploaded(&id).unwrap()).unwrap();
        let other = t.path().join("other.mp4");
        std::fs::write(&other, "x").unwrap();
        let text = format!("watch this\n\n{}\n{}", path.display(), other.display());
        let found = sent(&text);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].name.as_str(), found[0].kind, found[0].own, found[0].written.as_str()), ("My_clip__1_.MP4", "video", true, path.to_str().unwrap()));
    }
}
