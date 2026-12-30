//! The files of a chat that are not pictures: a video, sound, a PDF, text or code, an archive.
//!
//! One attached to a message goes to the Mac in pieces before the message itself (`upload`), one at a time: each answer says how much the Mac
//! has, so a dropped connection goes on where it was. One a message names is listed with it (name, size, kind) and fetched the same way
//! (`file`) when it is tapped, into the app's own folder, then handed to the phone's viewer.
use crate::model::Entry;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// One piece, either way (the Mac's `remote::files::CHUNK`).
pub const PIECE: usize = 256 * 1024;
/// Photos and files on one message.
pub const MAX_ATTACHED: usize = 4;
/// What a Mac that says it takes files may be sent, when it names no limit.
pub const MAX_FILE: u64 = 100 << 20;

/// A file on the message being written, or on its way: a copy in the app's own folder.
/// A markdown file on the full screen, drawn as the chat draws an answer (ui/reader.rs).
pub struct Reader {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub text: String,
}

/// The largest markdown the app draws itself: a longer one goes to the phone's viewer.
const DRAWN: u64 = 200_000;

/// The text of a file the app draws itself. None: the phone's viewer shows it.
pub fn markdown_text(name: &str, path: &Path) -> Option<String> {
    let md = name.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"));
    (md && std::fs::metadata(path).is_ok_and(|m| m.len() <= DRAWN)).then(|| std::fs::read_to_string(path).ok()).flatten()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attached {
    pub path: String,
    pub name: String,
    pub size: u64,
    /// the Mac's name for it, once it has a piece
    pub id: Option<String>,
    /// how much of it the Mac has
    pub have: u64,
}

impl Attached {
    pub fn whole(&self) -> bool {
        self.id.is_some() && self.have >= self.size
    }

    /// The next piece to send.
    pub fn piece(&self) -> std::io::Result<Vec<u8>> {
        let mut f = std::fs::File::open(&self.path)?;
        f.seek(SeekFrom::Start(self.have))?;
        let mut out = Vec::with_capacity(PIECE);
        f.take(PIECE as u64).read_to_end(&mut out)?;
        Ok(out)
    }

    /// The copy is no longer needed.
    pub fn discard(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// How much of the files of one message the Mac has, in percent.
pub fn percent(files: &[Attached]) -> u64 {
    let (have, size) = files.iter().fold((0, 0), |(h, s), f| (h + f.have.min(f.size), s + f.size));
    if size == 0 {
        0
    } else {
        have * 100 / size
    }
}

/// One file a message names, as the Mac listed it.
#[derive(Clone, Copy, Debug)]
pub struct Listed<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub size: u64,
    /// `video`, `audio`, `pdf`, `zip`, `text` or `doc`
    pub kind: &'a str,
    /// as the message writes it
    pub written: &'a str,
}

pub fn listed(e: &Entry) -> Vec<Listed<'_>> {
    e.files
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            Some(Listed { id: f["id"].as_str().filter(|i| !i.is_empty() && i.len() <= 64 && i.bytes().all(|b| b.is_ascii_hexdigit()))?, name: f["n"].as_str()?, size: f["size"].as_u64().unwrap_or(0), kind: f["k"].as_str().unwrap_or(""), written: f["p"].as_str().unwrap_or("") })
        })
        .collect()
}

/// The person's words without the lines that are only the paths of the files under them.
pub fn words(e: &Entry) -> String {
    let paths: Vec<&str> = listed(e).iter().map(|f| f.written).collect();
    if paths.is_empty() {
        return e.text.clone();
    }
    e.text.lines().filter(|l| !paths.contains(&l.trim())).collect::<Vec<_>>().join("\n").trim_end().to_string()
}

pub fn kind_word(kind: &str) -> &'static str {
    match kind {
        "video" => "Video",
        "audio" => "Audio",
        "pdf" => "PDF",
        "zip" => "Archive",
        "text" => "Text",
        _ => "File",
    }
}

pub fn size_words(n: u64) -> String {
    match n {
        0..=999 => format!("{n} B"),
        1000..=999_999 => format!("{} KB", n.div_ceil(1000)),
        _ if n < 10 << 20 => format!("{:.1} MB", n as f64 / (1 << 20) as f64),
        _ => format!("{} MB", n >> 20),
    }
}

/// A name from the Mac as a file name here: no folder in it.
pub fn local_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("").trim_start_matches('.');
    let clean: String = base.chars().filter(|c| !c.is_control()).collect();
    let skip = clean.chars().count().saturating_sub(60);
    let clean: String = clean.chars().skip(skip).collect();
    if clean.is_empty() {
        "file".into()
    } else {
        clean
    }
}

/// A file being fetched.
#[derive(Debug)]
pub struct Download {
    pub key: crate::Key,
    /// the entry that lists it
    pub at: (u64, u64),
    pub id: String,
    pub name: String,
    pub kind: String,
    pub got: u64,
    /// 0 until the first piece says
    pub size: u64,
    /// a request of an earlier tap is not this download
    pub gen: u64,
    /// a path of an answer that was tapped, not a listed file: the Mac says its id, name and kind with the first piece
    pub path: Option<String>,
}

/// Where a fetched file is kept: a folder per file, so that it keeps its own name.
pub fn place(dir: &Path, id: &str, name: &str) -> PathBuf {
    dir.join(id).join(local_name(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_name_from_the_mac_stays_in_its_folder() {
        assert_eq!(local_name("../../etc/passwd"), "passwd");
        assert_eq!(local_name(".."), "file");
        assert_eq!(local_name("báo cáo.pdf"), "báo cáo.pdf");
        assert_eq!(local_name(&format!("{}.mp4", "a".repeat(100))).chars().count(), 60);
    }

    #[test]
    fn the_paths_of_the_files_are_not_part_of_the_words() {
        let e = Entry { k: "user".into(), text: "watch this\n\n/tmp/m/remote-images/0a-clip.mp4".into(), files: json!([{"id": "ab12", "n": "clip.mp4", "size": 3, "k": "video", "p": "/tmp/m/remote-images/0a-clip.mp4"}]), ..Entry::default() };
        assert_eq!(words(&e), "watch this");
        assert_eq!(listed(&e)[0].name, "clip.mp4");
        assert!(listed(&Entry { files: json!([{"id": "../x", "n": "a"}]), ..Entry::default() }).is_empty(), "an id is a folder name here");
    }

    #[test]
    fn sizes_read_like_a_person_writes_them() {
        assert_eq!([size_words(12), size_words(34_000), size_words(3 << 20), size_words(78 << 20)], ["12 B", "34 KB", "3.0 MB", "78 MB"]);
    }
}
