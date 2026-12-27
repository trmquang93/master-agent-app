//! Pictures in the chat of a worker. A transcript holds an image as base64 inside a block (a screenshot a tool returned, a file claude read, a picture a person
//! sent) or only as a path in a result's text. The phone cannot read the Mac's files and the page's CSP loads nothing but its own files and `data:`, so the Mac
//! makes the picture: it checks the bytes, decodes, shrinks to at most `SIDE` px on the long side, and encodes a small JPEG (the EXIF of the source is gone, an
//! animation is its first frame), which goes to the phone inside the sealed feed. Redaction reads text, not pixels: a picture can show what the text never
//! held, so only a phone that may control gets one; a view-only phone gets the note "[image]".
//!
//! No picture is left out. A feed carries the newest ones themselves (`FEED_BYTES`); each older one is only its size and its `id` (a hash of the source), and
//! the phone asks for it when it comes into view. That request names a record and an id, never a file: the source is found in the transcript again, by the same
//! rules (`feed::picture`).
use super::files;
use super::images::{self, Kind};
use super::secret::B64;
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Cursor, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// The long side of a picture sent to the phone.
pub const SIDE: u32 = 1024;
/// One picture after encoding (the JPEG, not its base64).
pub const ITEM_BYTES: usize = 150_000;
/// The pictures one feed answer carries itself, as base64: the newest ones win, older ones are asked for one by one.
pub const FEED_BYTES: usize = 640_000;
/// A source bigger than this is not decoded (a screenshot is well under it).
pub const SOURCE_BYTES: usize = 8 * 1024 * 1024;
/// More pixels than this are refused before any pixel is decoded (a small file can claim a huge picture).
pub const SOURCE_PIXELS: u64 = 40_000_000;
/// A file an answer names is looked at full screen (a mockup sheet), so it is kept sharper than a tool's screenshot. The page takes less than 400 000 of base64.
pub const LINKED_SIDE: u32 = 1600;
pub const LINKED_BYTES: usize = 280_000;
/// The picture the phone shows full screen, asked for by itself: the source's own pixels, up to these.
pub const FULL_SIDE: u32 = 8192;
pub const FULL_PIXELS: u64 = 16_000_000;
/// ... and at most this many bytes encoded: the sealed reply (base64 twice) has to fit the relay's 2 MiB message.
pub const FULL_BYTES: usize = 1_000_000;
const IMAGE_EXT: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

#[derive(Clone)]
pub struct Pic {
    pub t: &'static str,
    pub w: u32,
    pub h: u32,
    pub d: String,
}
impl Pic {
    fn value(&self) -> Value {
        json!({"t": self.t, "w": self.w, "h": self.h, "d": self.d})
    }
}

/// The JPEG of a source: None for anything that is not a PNG, JPEG, WebP or GIF by its own first bytes, a truncated or corrupt one, one too big or too wide, and one
/// that does not fit `ITEM_BYTES` even smaller.
#[cfg(test)]
pub fn shrink(bytes: &[u8]) -> Option<Pic> {
    shrink_to(bytes, SIDE, ITEM_BYTES)
}

/// The size a source says it has, from its header: None for what is not one of the four kinds, or too big to be decoded.
fn dims(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() > SOURCE_BYTES || !matches!(images::sniff(bytes), Ok(Kind::Png | Kind::Jpeg | Kind::Gif | Kind::Webp)) {
        return None;
    }
    let (w, h) = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    (w > 0 && h > 0 && u64::from(w) * u64::from(h) <= SOURCE_PIXELS).then_some((w, h))
}

/// The pixels of a source, a see-through part laid on white.
fn pixels(bytes: &[u8]) -> Option<image::DynamicImage> {
    dims(bytes)?;
    let mut rd = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 << 20);
    rd.limits(limits);
    let img = rd.decode().ok()?;
    let rgba = img.to_rgba8();
    let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = u32::from(p[3]);
        let on = |c: u8| ((u32::from(c) * a + 255 * (255 - a)) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([on(p[0]), on(p[1]), on(p[2])]));
    }
    Some(image::DynamicImage::ImageRgb8(rgb))
}

/// The next size down when a picture does not fit its bytes; None: too small to be worth it.
fn smaller(img: &image::DynamicImage) -> Option<image::DynamicImage> {
    let (w, h) = ((img.width() * 3 / 4).max(1), (img.height() * 3 / 4).max(1));
    (w.max(h) >= 64).then(|| img.resize_exact(w, h, image::imageops::FilterType::Triangle))
}

fn jpeg(img: &image::DynamicImage, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)).ok()?;
    Some(out)
}

fn shrink_to(bytes: &[u8], side: u32, most: usize) -> Option<Pic> {
    let mut cur = pixels(bytes)?;
    if cur.width().max(cur.height()) > side {
        cur = cur.resize(side, side, image::imageops::FilterType::Triangle);
    }
    for _ in 0..4 {
        for q in [80u8, 65, 50, 38] {
            let out = jpeg(&cur, q)?;
            if out.len() <= most {
                return Some(Pic { t: "image/jpeg", w: cur.width(), h: cur.height(), d: B64.encode(&out) });
            }
        }
        cur = smaller(&cur)?;
    }
    None
}

/// The picture for the full screen: lossless when that fits `most` (text on a screenshot stays as it was), else a JPEG of high quality at the
/// same size, and only then fewer pixels.
fn full_to(bytes: &[u8], most: usize) -> Option<Pic> {
    let mut cur = pixels(bytes)?;
    let (w, h) = (u64::from(cur.width()), u64::from(cur.height()));
    let cut = (f64::from(FULL_SIDE) / w.max(h) as f64).min((FULL_PIXELS as f64 / (w * h) as f64).sqrt());
    if cut < 1.0 {
        cur = cur.resize_exact(((w as f64 * cut) as u32).max(1), ((h as f64 * cut) as u32).max(1), image::imageops::FilterType::Lanczos3);
    }
    loop {
        let done = |t, out: Vec<u8>| Some(Pic { t, w: cur.width(), h: cur.height(), d: B64.encode(&out) });
        let mut png = Vec::new();
        // not the crate's default (its fastest, twice the bytes on text): these bytes cross the relay
        cur.write_with_encoder(image::codecs::png::PngEncoder::new_with_quality(&mut png, image::codecs::png::CompressionType::Default, image::codecs::png::FilterType::Adaptive)).ok()?;
        if png.len() <= most {
            return done("image/png", png);
        }
        for q in [92u8, 85, 75] {
            let out = jpeg(&cur, q)?;
            if out.len() <= most {
                return done("image/jpeg", out);
            }
        }
        cur = smaller(&cur)?;
    }
}

/// One run of a decode cache: the same screenshot is asked for again each time a phone opens the chat.
static CACHE: Mutex<Vec<(u64, Option<Pic>)>> = Mutex::new(Vec::new());
const CACHE_SLOTS: usize = 24;

fn cached(key: u64, make: impl FnOnce() -> Option<Pic>) -> Option<Pic> {
    if let Some((_, p)) = CACHE.lock().unwrap().iter().find(|(k, _)| *k == key) {
        return p.clone();
    }
    let p = make();
    let mut c = CACHE.lock().unwrap();
    if c.len() >= CACHE_SLOTS {
        c.remove(0);
    }
    c.push((key, p.clone()));
    p
}

fn key_of(parts: &[&[u8]]) -> u64 {
    let mut h = DefaultHasher::new();
    for p in parts {
        p.hash(&mut h);
    }
    h.finish()
}

/// A picture that may be shown: the bytes of a whole header of one of the four kinds, and how sharp it goes out.
struct Source {
    bytes: Vec<u8>,
    w: u32,
    h: u32,
    side: u32,
    most: usize,
}
impl Source {
    fn new(bytes: Vec<u8>, side: u32, most: usize) -> Option<Source> {
        let (w, h) = dims(&bytes)?;
        Some(Source { bytes, w, h, side, most })
    }
    /// The same bytes are the same picture, wherever they were found.
    fn id(&self) -> String {
        format!("{:016x}", key_of(&[&self.bytes]))
    }
    fn shrink(&self) -> Option<Pic> {
        cached(key_of(&[&self.side.to_le_bytes(), &self.bytes]), || shrink_to(&self.bytes, self.side, self.most))
    }
    /// Not cached: large, and asked for once by a phone that then keeps it.
    fn full(&self) -> Option<Pic> {
        full_to(&self.bytes, FULL_BYTES)
    }
    /// The picture left for later: the size it will have, and nothing of its pixels.
    fn later(&self) -> Value {
        let long = self.w.max(self.h);
        let cut = |n: u32| if long > self.side { (u64::from(n) * u64::from(self.side) / u64::from(long)).max(1) as u32 } else { n };
        json!({"t": "image/jpeg", "w": cut(self.w), "h": cut(self.h)})
    }
}

/// What an image block of a record says it is: base64 data and a media type of the four kinds.
fn from_block(b: &Value) -> Option<Source> {
    let s = &b["source"];
    let (mt, data) = (s["media_type"].as_str()?, s["data"].as_str()?);
    if s["type"] != "base64" || !["image/png", "image/jpeg", "image/gif", "image/webp"].contains(&mt) || data.len() / 4 * 3 > SOURCE_BYTES + 3 {
        return None;
    }
    Source::new(B64.decode(data).ok()?, SIDE, ITEM_BYTES)
}

/// A file a result's text names, if the rule lets it be read: an absolute path with no `..`, none of whose parts is a link (what the file system says the path is must be
/// the path as written), an image by name, inside the home folder; inside the worker's own folder anywhere, elsewhere in home only when no part starts with a dot and it
/// is not under Library. A regular file of at most `SOURCE_BYTES`, opened without following a link.
fn from_path(path: &str, home: &Path, cwd: Option<&Path>) -> Option<Source> {
    let p = Path::new(path);
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    if !p.is_absolute() || !IMAGE_EXT.contains(&ext.as_str()) || p.components().any(|c| !matches!(c, Component::RootDir | Component::Normal(_))) {
        return None;
    }
    let real = std::fs::canonicalize(p).ok()?;
    if real != p || !real.starts_with(home) {
        return None;
    }
    let own = cwd.and_then(|c| std::fs::canonicalize(c).ok()).is_some_and(|c| c.starts_with(home) && c != home && real.starts_with(&c));
    if !own {
        let rel = real.strip_prefix(home).ok()?;
        if rel.components().any(|c| c.as_os_str().to_str().is_none_or(|s| s.starts_with('.'))) || rel.components().next().is_some_and(|c| c.as_os_str() == "Library") {
            return None;
        }
    }
    Source::new(read_file(&real)?, SIDE, ITEM_BYTES)
}

/// The bytes of a regular file of at most `SOURCE_BYTES`, never through a link.
fn read_file(real: &Path) -> Option<Vec<u8>> {
    let md = std::fs::symlink_metadata(real).ok()?;
    if !md.is_file() || md.len() > SOURCE_BYTES as u64 {
        return None;
    }
    let mut f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(real).ok()?;
    let mut bytes = Vec::with_capacity(md.len() as usize);
    f.by_ref().take(SOURCE_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn image_name(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| IMAGE_EXT.contains(&e.to_ascii_lowercase().as_str()))
}

/// A link target as a file name: `%20` and its like are bytes.
fn unescape(s: &str) -> Option<String> {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok().filter(|s| !s.contains('\0'))
}

/// The files an answer names that `wanted` takes (by the path and whether it is a markdown link), as (what is written, the path it means): the targets of markdown links and images, a code span that is one path, and a bare word with a slash.
pub(super) fn linked_in(text: &str, wanted: &dyn Fn(&str, bool) -> bool) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = vec![];
    let add = |found: &mut Vec<(String, String)>, written: &str, path: Option<String>, link: bool| {
        let Some(path) = path else { return };
        let path = match path.strip_prefix("file://") {
            Some(p) => p.to_string(),
            None if path.contains("://") => return,
            None => path,
        };
        if written.len() < 1024 && wanted(&path, link) && !found.iter().any(|(w, _)| w == written) {
            found.push((written.to_string(), path));
        }
    };
    // markdown first: what is inside a target is not read again as words of its own
    let mut rest = String::new();
    let mut s = text;
    while let Some(at) = s.find("](") {
        let (before, after) = (&s[..at], &s[at + 2..]);
        rest.push_str(before);
        rest.push(' ');
        let mut depth = 0;
        let end = after.char_indices().find(|&(_, c)| match c {
            '\n' => true,
            '(' => {
                depth += 1;
                false
            }
            ')' if depth == 0 => true,
            ')' => {
                depth -= 1;
                false
            }
            _ => false,
        });
        let Some((end, ')')) = end else {
            s = after;
            continue;
        };
        let target = after[..end].trim();
        let target = match target.strip_prefix('<').and_then(|t| t.split_once('>')) {
            Some((t, _)) => t,
            // a title after the address: (path "title")
            None => target.split_once(" \"").map_or(target, |(t, _)| t).trim(),
        };
        add(&mut found, target, unescape(target), true);
        s = &after[end + 1..];
    }
    rest.push_str(s);
    let mut words = String::new();
    for (n, part) in rest.split('`').enumerate() {
        if n % 2 == 1 && !part.contains('\n') {
            add(&mut found, part, Some(part.trim().to_string()), false);
            words.push(' ');
        } else {
            words.push_str(part);
            words.push(' ');
        }
    }
    for w in words.split(|c: char| c.is_whitespace() || "\"'()[]<>,;*|".contains(c)) {
        let w = w.trim_end_matches(['.', ':']);
        if w.contains('/') {
            add(&mut found, w, Some(w.to_string()), false);
        }
    }
    found
}

/// A file an answer names, if the rule lets it be read. An answer of claude is what the person is reading, so the file may lie anywhere (a worktree, another disk),
/// but: what the file system says it is (links followed) must be an image by name and by its bytes; a relative path stays inside the worker's folder; in the home
/// folder nothing under Library, a dot folder or a photo library, unless it is inside the worker's own folder.
fn from_link(path: &str, home: &Path, cwd: Option<&Path>) -> Option<Source> {
    Source::new(read_file(&allowed(path, home, cwd, &image_name)?)?, LINKED_SIDE, LINKED_BYTES)
}

/// The file an answer names by `path`, when the rule above lets it be read and `name_ok` takes both its name and that of what it really is.
pub(super) fn allowed(path: &str, home: &Path, cwd: Option<&Path>, name_ok: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let p = match path.strip_prefix("~/") {
        Some(r) => home.join(r),
        None => PathBuf::from(path),
    };
    let cwd = cwd.and_then(|c| std::fs::canonicalize(c).ok()).filter(|c| c.components().count() > 1);
    let real = if p.is_absolute() {
        std::fs::canonicalize(&p).ok()?
    } else {
        let cwd = cwd.as_deref()?;
        std::fs::canonicalize(cwd.join(&p)).ok().filter(|r| r.starts_with(cwd))?
    };
    if !name_ok(&p) || !name_ok(&real) {
        return None;
    }
    let own = cwd.as_deref().is_some_and(|c| c != home && !home.starts_with(c) && real.starts_with(c));
    if let Some(rel) = real.strip_prefix(home).ok().filter(|_| !own) {
        let mut parts = rel.components().map(|c| c.as_os_str().to_str());
        if parts.clone().next().is_none_or(|first| first.is_none_or(|f| f == "Library" || f.starts_with('.'))) || parts.any(|c| c.is_none_or(|c| c.ends_with(".photoslibrary"))) {
            return None;
        }
    }
    Some(real)
}

/// The paths a text names: whole words that start with a slash and end in an image extension (a path with a space in it is not read).
fn paths_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for w in text.split(|c: char| c.is_whitespace() || "\"'`()[]<>,;".contains(c)) {
        let w = w.trim_end_matches(['.', ':']);
        if w.starts_with('/') && w.len() < 1024 && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

/// The pictures of one answer: those a phone with control may see, and what is left of the budget for the ones carried in it.
pub struct Pics {
    home: PathBuf,
    left: usize,
    /// only the picture of this id is made (the answer to one request); without it, all are listed
    want: Option<String>,
    /// that one picture with the source's own pixels, for the full screen
    full: bool,
}

impl Pics {
    /// The home folder is the user's, resolved once; with none (or "/") no file is ever read.
    pub fn new() -> Pics {
        let home = std::env::var_os("HOME").and_then(|h| std::fs::canonicalize(h).ok()).filter(|h| h.components().count() > 1).unwrap_or_default();
        Pics { home, left: FEED_BYTES, want: None, full: false }
    }

    /// For the one picture `id`.
    pub fn only(id: &str) -> Pics {
        Pics { want: Some(id.to_string()), ..Pics::new() }
    }

    pub(super) fn home(&self) -> &Path {
        &self.home
    }

    pub fn full(self, full: bool) -> Pics {
        Pics { full, ..self }
    }

    #[cfg(test)]
    pub fn with(home: &Path, left: usize) -> Pics {
        Pics { home: std::fs::canonicalize(home).unwrap(), left, want: None, full: false }
    }

    /// Adds the source's picture to `out`, once: itself while the budget lasts, else its size. Each has its `id`.
    fn take(&mut self, s: Source, out: &mut Vec<Value>) {
        let id = s.id();
        if self.want.as_ref().is_some_and(|w| *w != id) {
            return;
        }
        // the same picture again is not carried twice
        let mut v = if out.iter().any(|v| v["id"] == id.as_str()) || (self.want.is_none() && self.left == 0) {
            s.later()
        } else {
            let Some(p) = (if self.full && self.want.is_some() { s.full() } else { s.shrink() }) else { return };
            if self.want.is_none() && p.d.len() > self.left {
                // the older ones are not made at all
                self.left = 0;
                s.later()
            } else {
                self.left = self.left.saturating_sub(p.d.len());
                p.value()
            }
        };
        v["id"] = id.into();
        out.push(v);
    }

    /// The picture of an image block of a message.
    pub fn block(&mut self, b: &Value) -> Option<Value> {
        let mut out = vec![];
        if let Some(s) = from_block(b) {
            self.take(s, &mut out);
        }
        out.pop()
    }

    /// The pictures of the files an answer of claude names, each with `p`: the path as the answer writes it.
    pub fn of_answer(&mut self, text: &str, cwd: Option<&str>) -> Vec<Value> {
        let mut out = vec![];
        if self.home.as_os_str().is_empty() {
            return out;
        }
        // every name is listed, also a second one of the same file: each link of the answer opens its picture
        for (written, path) in linked_in(text, &|p, _| image_name(Path::new(p))) {
            let had = out.len();
            if let Some(s) = from_link(&path, &self.home, cwd.map(Path::new)) {
                self.take(s, &mut out);
            }
            if out.len() > had {
                out[had]["p"] = written.into();
            }
        }
        out
    }

    /// The pictures of a tool result: its image blocks, then the files its text names.
    pub fn of_result(&mut self, content: &Value, text: &str, cwd: Option<&str>) -> Vec<Value> {
        let mut out = vec![];
        for b in content.as_array().into_iter().flatten().filter(|b| b["type"] == "image") {
            if let Some(s) = from_block(b) {
                self.take(s, &mut out);
            }
        }
        if !self.home.as_os_str().is_empty() {
            for path in paths_in(text) {
                if let Some(s) = from_path(&path, &self.home, cwd.map(Path::new)) {
                    self.take(s, &mut out);
                }
            }
        }
        // a file the result names and also carries as a block is one picture
        let mut seen = std::collections::HashSet::new();
        out.retain(|v| seen.insert(v["id"].to_string()));
        out
    }
}

/// `show_picture` (master and workers): the link lines claude is to put in its reply. A reply that links an image file is what already makes
/// the phone show it (`of_answer`) and the terminal make the name clickable, so no image byte goes through the model. A file the phone would
/// not show is refused here, with the reason.
pub struct ShowPicture(pub std::sync::Arc<ma_core::Manager>);

impl ma_proto::tool::ToolLayer for ShowPicture {
    fn call(&self, ctx: &ma_proto::tool::CallCtx, _: &str, args: &Value) -> ma_proto::tool::ToolOut {
        let cwd = self.0.pane(ctx.pane).ok().map(|p| p.launch().0);
        let home = Pics::new().home;
        show(args, &home, cwd.as_deref())
    }
}

fn show(args: &Value, home: &Path, cwd: Option<&Path>) -> ma_proto::tool::ToolOut {
    use ma_proto::tool::ToolOut;
    let paths: Vec<&str> = args["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if paths.is_empty() {
        return ToolOut::err("ERROR\tpaths: at least one file".to_string());
    }
    let (mut lines, mut refused) = (vec![], vec![]);
    for path in paths {
        match showable(path, home, cwd) {
            Some(real) => {
                let name = real.file_name().map_or_else(String::new, |n| n.to_string_lossy().replace(['[', ']', '\n'], "_"));
                lines.push(format!("- [{name}]({})", file_url(&real)));
            }
            None => refused.push(format!(
                "ERROR\t{path}: not shown. It must be an image (png, jpg, gif, webp) of at most 8 MB, or a video, audio, PDF, zip, office or text file of at most 100 MB, and not a dot file, nor under ~/Library or a dot folder of home (unless inside your own folder): copy it elsewhere, e.g. /tmp."
            )),
        }
    }
    if lines.is_empty() {
        return ToolOut::err(refused.join("\n"));
    }
    let caption = args["caption"].as_str().unwrap_or("").replace('\n', " ");
    let mut out = vec!["NOT SHOWN YET: put the lines below into your reply, unchanged.".to_string(), String::new()];
    if !caption.trim().is_empty() {
        out.extend([caption.trim().to_string(), String::new()]);
    }
    out.extend(lines);
    out.extend(refused);
    ToolOut::ok(out.join("\n"))
}

/// The file `path` names, when the phone would show it: the rule of a file an answer links.
fn showable(path: &str, home: &Path, cwd: Option<&Path>) -> Option<PathBuf> {
    if home.as_os_str().is_empty() || !(path.starts_with('/') || path.starts_with("~/")) {
        return None;
    }
    if from_link(path, home, cwd).is_none() {
        let ok = |p: &Path| p.to_str().is_some_and(|s| files::kind_of(s).is_some());
        let real = allowed(path, home, cwd, &ok)?;
        return std::fs::metadata(&real).is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() <= files::MAX_FILE).then_some(real);
    }
    std::fs::canonicalize(path.strip_prefix("~/").map_or_else(|| PathBuf::from(path), |r| home.join(r))).ok()
}

/// A `file:` URL with every byte markdown or a terminal could misread written as %XX.
fn file_url(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut url = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/._-~".contains(&b) {
            url.push(char::from(b));
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

impl Default for Pics {
    fn default() -> Pics {
        Pics::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn images_in(text: &str) -> Vec<(String, String)> {
        linked_in(text, &|p, _| image_name(Path::new(p)))
    }

    #[test]
    fn show_picture_returns_links_the_phone_turns_into_pictures_and_refuses_what_it_would_not_show() {
        let d = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(d.path()).unwrap();
        std::fs::create_dir_all(home.join(".secret")).unwrap();
        let (good, hidden, text) = (home.join("my shot (1).png"), home.join(".secret/a.png"), home.join("notes.png"));
        std::fs::write(&good, png(40, 20)).unwrap();
        std::fs::write(&hidden, png(40, 20)).unwrap();
        std::fs::write(&text, "not a picture").unwrap();
        let call = |paths: &[&Path]| show(&json!({"paths": paths, "caption": "the new screen"}), &home, None);

        let out = call(&[&good, &hidden, &text]);
        assert!(!out.is_error);
        assert!(out.text.contains("the new screen"));
        assert_eq!(out.text.matches("](file://").count(), 1, "{}", out.text);
        assert_eq!(out.text.matches("ERROR").count(), 2, "{}", out.text);
        // what claude copies into its reply is what the phone reads pictures from
        let link = out.text.lines().find(|l| l.starts_with("- [")).unwrap();
        let shown = Pics::with(&home, FEED_BYTES).of_answer(link, None);
        assert_eq!((shown.len(), shown[0]["w"].as_u64()), (1, Some(40)), "{link}");

        assert!(call(&[&hidden]).is_error);
        assert!(show(&json!({"paths": []}), &home, None).is_error);
        assert!(show(&json!({"paths": ["my shot (1).png"]}), &home, Some(&home)).is_error, "relative");
    }

    /// A picture of the size, with detail so it does not compress to nothing.
    fn raster(w: u32, h: u32) -> image::RgbaImage {
        image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 7 % 256) as u8, (y * 3 % 256) as u8, ((x ^ y) % 256) as u8, 255]))
    }
    fn encode(img: &image::RgbaImage, f: image::ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        match f {
            image::ImageFormat::Jpeg => image::DynamicImage::ImageRgba8(img.clone()).to_rgb8().write_to(&mut out, f).unwrap(),
            _ => img.write_to(&mut out, f).unwrap(),
        }
        out.into_inner()
    }
    fn png(w: u32, h: u32) -> Vec<u8> {
        encode(&raster(w, h), image::ImageFormat::Png)
    }
    fn decoded(p: &Pic) -> image::DynamicImage {
        let b = B64.decode(&p.d).unwrap();
        assert_eq!(&b[..3], [0xff, 0xd8, 0xff], "a JPEG");
        image::load_from_memory(&b).unwrap()
    }
    fn crc32(b: &[u8]) -> u32 {
        let mut c = !0u32;
        for &x in b {
            c ^= u32::from(x);
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn block(mt: &str, data: &[u8]) -> Value {
        json!({"type": "image", "source": {"type": "base64", "media_type": mt, "data": B64.encode(data)}})
    }

    #[test]
    fn a_picture_is_shrunk_to_a_small_jpeg_of_any_of_the_three_kinds_we_can_make() {
        let big = shrink(&png(2400, 1200)).unwrap();
        assert_eq!((big.w, big.h), (SIDE, 512));
        assert_eq!(decoded(&big).width(), SIDE);
        assert!(big.d.len() / 4 * 3 <= ITEM_BYTES);
        let tall = shrink(&png(300, 3000)).unwrap();
        assert_eq!(tall.h, SIDE, "the long side is the one that is cut");
        let small = shrink(&png(120, 60)).unwrap();
        assert_eq!((small.w, small.h), (120, 60), "a small picture is not made bigger");
        assert!(shrink(&encode(&raster(1500, 900), image::ImageFormat::Jpeg)).is_some());
        assert!(shrink(&encode(&raster(200, 100), image::ImageFormat::Gif)).is_some());
        // see-through parts are laid on white
        let mut clear = image::RgbaImage::new(8, 8);
        clear.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        let p = shrink(&encode(&clear, image::ImageFormat::Png)).unwrap();
        assert!(decoded(&p).to_rgb8().get_pixel(4, 4)[0] > 240);
    }

    #[test]
    fn what_is_not_a_whole_picture_of_the_four_kinds_is_refused() {
        let whole = png(400, 300);
        assert!(shrink(&whole[..whole.len() / 2]).is_none(), "truncated");
        assert!(shrink(&whole[..40]).is_none(), "only a header");
        let mut noise = vec![7u8; 4000];
        noise[..4].copy_from_slice(b"\x89PNG");
        assert!(shrink(&noise).is_none(), "the first bytes are not enough");
        assert!(shrink(b"<svg xmlns='http://www.w3.org/2000/svg'><script>1</script></svg>").is_none(), "svg");
        assert!(shrink(b"plain text").is_none() && shrink(b"").is_none());
        let mut huge = vec![0u8; SOURCE_BYTES + 1];
        huge[..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        assert!(shrink(&huge).is_none(), "a source over the size is not decoded");
        // a small file that claims 30000 x 30000 px: refused from its header, before a pixel is made
        let mut bomb = png(4, 4);
        bomb[16..20].copy_from_slice(&30_000u32.to_be_bytes());
        bomb[20..24].copy_from_slice(&30_000u32.to_be_bytes());
        let crc = crc32(&bomb[12..29]);
        bomb[29..33].copy_from_slice(&crc.to_be_bytes());
        assert!(bomb.len() < 200 && shrink(&bomb).is_none());
    }

    #[test]
    fn a_block_needs_base64_data_and_one_of_four_media_types() {
        let ok = png(64, 64);
        assert!(from_block(&block("image/png", &ok)).is_some());
        assert!(from_block(&block("image/svg+xml", &ok)).is_none(), "svg is refused by its type");
        assert!(from_block(&block("text/html", &ok)).is_none());
        assert!(from_block(&json!({"type": "image", "source": {"type": "url", "url": "https://example.test/a.png"}})).is_none());
        assert!(from_block(&block("image/png", b"not an image")).is_none(), "wrong magic under a png type");
        assert!(from_block(&json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "!!!not base64!!!"}})).is_none());
        let huge = json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "A".repeat(SOURCE_BYTES * 2)}});
        assert!(from_block(&huge).is_none());
    }

    fn home() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let h = std::fs::canonicalize(t.path()).unwrap().join("home");
        std::fs::create_dir_all(&h).unwrap();
        (t, h)
    }

    #[test]
    fn a_path_in_a_result_is_read_only_inside_home_and_never_through_a_link() {
        let (t, h) = home();
        let (shots, work, hidden, lib) = (h.join("Desktop"), h.join("proj/.local/qa"), h.join(".ssh"), h.join("Library/Caches"));
        for d in [&shots, &work, &hidden, &lib] {
            std::fs::create_dir_all(d).unwrap();
        }
        let outside = t.path().join("outside.png");
        for f in [shots.join("a.png"), work.join("b.png"), hidden.join("c.png"), lib.join("d.png"), outside.clone()] {
            std::fs::write(f, png(50, 50)).unwrap();
        }
        let get = |p: &Path, cwd: Option<&Path>| from_path(p.to_str().unwrap(), &h, cwd);
        assert!(get(&shots.join("a.png"), None).is_some(), "a screenshot folder in home");
        assert!(get(&work.join("b.png"), None).is_none(), "a dot folder in home is not a screenshot folder");
        assert!(get(&work.join("b.png"), Some(&h.join("proj"))).is_some(), "but the worker's own folder is, dots and all");
        assert!(get(&hidden.join("c.png"), None).is_none() && get(&hidden.join("c.png"), Some(&h)).is_none(), "a folder of secrets; home itself is no cwd");
        assert!(get(&lib.join("d.png"), None).is_none(), "Library");
        assert!(get(&outside, None).is_none() && get(&outside, Some(t.path())).is_none(), "outside home, even as the worker's folder");
        assert!(get(Path::new("/etc/hosts.png"), None).is_none() && get(Path::new("/nonexistent/x.png"), None).is_none());
        assert!(from_path("relative/a.png", &h, None).is_none());
        assert!(from_path(&format!("{}/../outside.png", shots.display()), &h, None).is_none(), "no ..");
        // links: the file, a folder on the way, and a link to the outside
        symlink(shots.join("a.png"), shots.join("link.png")).unwrap();
        symlink(&shots, h.join("Pictures")).unwrap();
        symlink(&outside, shots.join("out.png")).unwrap();
        assert!(get(&shots.join("link.png"), None).is_none(), "a link to a file");
        assert!(get(&h.join("Pictures/a.png"), None).is_none(), "a link in a folder on the way");
        assert!(get(&shots.join("out.png"), None).is_none(), "a link to the outside");
        // a name is not enough: the bytes must be a picture, and a folder or a big file is not one
        std::fs::write(shots.join("fake.png"), b"just text").unwrap();
        std::fs::create_dir(shots.join("dir.png")).unwrap();
        assert!(get(&shots.join("fake.png"), None).is_none() && get(&shots.join("dir.png"), None).is_none());
        std::fs::write(shots.join("note.txt"), png(10, 10)).unwrap();
        assert!(get(&shots.join("note.txt"), None).is_none(), "not an image extension");
    }

    #[test]
    fn an_answer_names_files_by_link_code_span_or_bare_path() {
        let text = "xem [mockup-sheet.png](/v/a b/mockup-sheet.png) va ![x](<rel/c d.png> \"t\"), [y](/p/e%20f.jpg), `out/g h.png`, /q/i.webp. [web](https://x.test/j.png) http://x.test/k.png [doc](/a/n.md) m.png [u](file:///z/l.gif)";
        let got: Vec<String> = images_in(text).into_iter().map(|(_, p)| p).collect();
        assert_eq!(got, ["/v/a b/mockup-sheet.png", "rel/c d.png", "/p/e f.jpg", "/z/l.gif", "out/g h.png", "/q/i.webp"]);
        assert_eq!(images_in("[a](/x%20y.png)")[0].0, "/x%20y.png", "what the phone matches is what is written");
        assert!(images_in("```\nls\n/r/s.png\n```").iter().any(|(_, p)| p == "/r/s.png"), "a path in a code block");
    }

    #[test]
    fn a_linked_file_is_read_from_anywhere_but_the_private_places_and_only_if_it_is_a_picture() {
        let (t, h) = home();
        let root = std::fs::canonicalize(t.path()).unwrap();
        // another disk, a worktree under a dot folder: the real case
        let (outside, work) = (root.join("disk/.claude/worktrees/x/qa"), root.join("disk/manager"));
        for d in [&outside, &work, &h.join("Desktop"), &h.join(".ssh"), &h.join("Library/Messages"), &h.join("Pictures/A.photoslibrary"), &h.join("proj/.local")] {
            std::fs::create_dir_all(d).unwrap();
        }
        for f in [outside.join("sheet.png"), work.join("in.png"), h.join("Desktop/a.png"), h.join(".ssh/b.png"), h.join("Library/Messages/c.png"), h.join("Pictures/A.photoslibrary/d.png"), h.join("proj/.local/e.png"), h.join("top.png")] {
            std::fs::write(f, png(50, 50)).unwrap();
        }
        let get = |p: &Path, cwd: Option<&Path>| from_link(p.to_str().unwrap(), &h, cwd);
        assert!(get(&outside.join("sheet.png"), Some(&work)).is_some(), "outside home and outside the folder");
        assert!(get(&h.join("Desktop/a.png"), None).is_some() && get(&h.join("top.png"), None).is_some());
        assert!(from_link("~/Desktop/a.png", &h, None).is_some());
        // private places of the home folder
        for f in [".ssh/b.png", "Library/Messages/c.png", "Pictures/A.photoslibrary/d.png"] {
            assert!(get(&h.join(f), None).is_none() && get(&h.join(f), Some(&h)).is_none(), "{f}: home itself is no folder of the worker's");
        }
        assert!(get(&h.join(".ssh/b.png"), Some(Path::new("/"))).is_none(), "nor is /");
        assert!(get(&h.join("proj/.local/e.png"), Some(&h.join("proj"))).is_some(), "the worker's own folder, dots and all");
        // relative: inside the worker's folder, never out of it
        assert!(from_link("in.png", &h, Some(&work)).is_some() && from_link("./in.png", &h, Some(&work)).is_some());
        assert!(from_link("in.png", &h, None).is_none(), "no folder, no relative path");
        assert!(from_link("../.claude/worktrees/x/qa/sheet.png", &h, Some(&work)).is_none(), "a way out");
        symlink(&outside, work.join("way")).unwrap();
        assert!(from_link("way/sheet.png", &h, Some(&work)).is_none(), "a way out through a link");
        // a link is followed, and the rule is that of where it leads
        symlink(h.join(".ssh/b.png"), outside.join("sly.png")).unwrap();
        symlink(h.join("Desktop/a.png"), outside.join("ok.png")).unwrap();
        std::fs::write(h.join("Desktop/key"), png(10, 10)).unwrap();
        symlink(h.join("Desktop/key"), outside.join("key.png")).unwrap();
        assert!(get(&outside.join("sly.png"), None).is_none(), "into a private place");
        assert!(get(&outside.join("ok.png"), None).is_some());
        assert!(get(&outside.join("key.png"), None).is_none(), "what it leads to is no image by name");
        // real pictures only
        std::fs::write(outside.join("fake.png"), b"-----BEGIN PRIVATE KEY-----").unwrap();
        std::fs::write(outside.join("note.txt"), png(10, 10)).unwrap();
        std::fs::create_dir(outside.join("dir.png")).unwrap();
        let mut big = png(10, 10);
        big.resize(SOURCE_BYTES + 1, 0);
        std::fs::write(outside.join("big.png"), big).unwrap();
        for f in ["fake.png", "note.txt", "dir.png", "big.png", "none.png"] {
            assert!(get(&outside.join(f), None).is_none(), "{f}");
        }
        std::fs::write(outside.join("wide.png"), png(3200, 1000)).unwrap();
        assert_eq!(get(&outside.join("wide.png"), None).and_then(|s| s.shrink()).map(|p| p.w), Some(LINKED_SIDE), "cut to size");
    }

    /// The pictures of the list that the feed carries itself.
    fn carried(list: &[Value]) -> usize {
        list.iter().filter(|v| v["d"].is_string()).count()
    }

    #[test]
    fn an_answer_lists_every_file_it_names_once_and_carries_them_within_the_budget() {
        let (_t, h) = home();
        std::fs::create_dir_all(h.join("Desktop")).unwrap();
        let d = h.join("Desktop").display().to_string();
        let mut text = String::new();
        for n in 0..12 {
            std::fs::write(h.join(format!("Desktop/{n}.png")), png(80 + n, 80)).unwrap();
            text += &format!("[{n}]({d}/{n}.png) ");
        }
        // the same picture under another name: its link is listed, its bytes are not sent twice
        std::fs::write(h.join("Desktop/again.png"), png(80, 80)).unwrap();
        text += &format!("[again]({d}/again.png)");
        let got = Pics::with(&h, FEED_BYTES).of_answer(&text, None);
        assert_eq!((got.len(), carried(&got)), (13, 12), "no cap on the number, and no picture sent twice");
        assert_eq!((got[0]["p"].as_str(), got[12]["id"] == got[0]["id"]), (Some(format!("{d}/0.png").as_str()), true));
        // with no budget left every picture is still listed, by its size and id alone
        let later = Pics::with(&h, 10).of_answer(&text, None);
        assert_eq!((later.len(), carried(&later)), (13, 0));
        assert!(later.iter().zip(&got).all(|(a, b)| a["id"] == b["id"] && a["w"] == b["w"] && a["h"] == b["h"] && a["p"] == b["p"]), "{later:?}");
        // and one of them is made when its id is asked for
        let one = Pics { want: Some(later[11]["id"].as_str().unwrap().into()), ..Pics::with(&h, FEED_BYTES) }.of_answer(&text, None);
        assert_eq!((one.len(), one[0]["d"] == got[11]["d"], one[0]["p"] == got[11]["p"]), (1, true, true));
    }

    /// Small text: one-pixel strokes on white, in lines.
    fn text_png(w: u32, h: u32) -> Vec<u8> {
        let mut x = 0x2545_f491u32;
        let img = image::RgbImage::from_fn(w, h, |_, y| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            image::Rgb([if y % 20 < 12 && x & 1 == 0 { 0 } else { 255 }; 3])
        });
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn the_full_screen_gets_every_pixel_of_a_text_screenshot_and_the_reply_fits_the_relay() {
        let shot = text_png(1206, 2622);
        let block = block("image/png", &shot);
        let light = Pics::new().block(&block).unwrap();
        assert!(light["w"].as_u64().unwrap() <= u64::from(SIDE / 2), "the chat stays light: {}", light["w"]);
        let id = light["id"].as_str().unwrap();
        let full = Pics::only(id).full(true).block(&block).unwrap();
        assert_eq!((full["t"].as_str(), full["w"].as_u64(), full["h"].as_u64(), full["id"].as_str()), (Some("image/png"), Some(1206), Some(2622), Some(id)));
        let got = image::load_from_memory(&B64.decode(full["d"].as_str().unwrap()).unwrap()).unwrap().to_rgb8();
        assert!(got == image::load_from_memory(&shot).unwrap().to_rgb8(), "not the pixels of the file");
        assert!(full["d"].as_str().unwrap().len() * 4 / 3 + 1024 < 2 << 20, "too big for the relay");
        // an older phone says nothing about it and gets what it got before
        assert_eq!(Pics::only(id).block(&block).unwrap(), light);
    }

    #[test]
    fn a_full_picture_that_does_not_fit_is_a_jpeg_and_only_then_smaller() {
        let noise = text_png(2000, 2000);
        let jpeg = full_to(&noise, 1_500_000).unwrap();
        assert_eq!((jpeg.t, jpeg.w, jpeg.h), ("image/png", 2000, 2000));
        let tight = full_to(&noise, 100_000).unwrap();
        assert!(tight.d.len() <= 100_000 * 4 / 3 + 4 && tight.w < 2000);
        let tall = full_to(&text_png(100, 9000), FULL_BYTES).unwrap();
        assert_eq!(tall.h, FULL_SIDE);
    }

    #[test]
    fn a_result_lists_its_blocks_and_every_file_it_names_and_the_budget_is_kept() {
        let (_t, h) = home();
        std::fs::create_dir_all(h.join("Desktop")).unwrap();
        let mut text = String::from("saved");
        for n in 0..10 {
            std::fs::write(h.join(format!("Desktop/{n}.png")), png(80 + n, 80)).unwrap();
            text += &format!(" {}/{n}.png,", h.join("Desktop").display());
        }
        let blocks = json!([block("image/png", &png(60, 60)), block("image/png", &png(61, 61)), block("image/png", &png(62, 62))]);
        let got = Pics::with(&h, FEED_BYTES).of_result(&blocks, &text, None);
        assert_eq!((got.len(), carried(&got)), (13, 13));
        // a file that is also the result's block is one picture
        std::fs::write(h.join("Desktop/shot.png"), png(60, 60)).unwrap();
        let said = format!("saved {}/shot.png", h.join("Desktop").display());
        assert_eq!(Pics::with(&h, FEED_BYTES).of_result(&blocks, &said, None).len(), 3);
        // what is left of the budget is what the next one gets; the rest wait to be asked for
        let one = shrink(&png(60, 60)).unwrap().d.len();
        let mut p = Pics::with(&h, one + one / 2);
        let got = p.of_result(&blocks, "", None);
        assert_eq!((got.len(), carried(&got)), (3, 1));
        assert_eq!((got[2]["w"].as_u64(), got[2]["h"].as_u64()), (Some(62), Some(62)), "its size is known before it is made");
        assert!(p.block(&block("image/png", &png(63, 63))).is_some_and(|v| v["d"].is_null() && v["id"].is_string()), "the budget is spent");
        // a picture too wide says the size it will have
        let wide = Pics::with(&h, 0).of_result(&json!([block("image/png", &png(3000, 1500))]), "", None);
        assert_eq!((wide[0]["w"].as_u64(), wide[0]["h"].as_u64()), (Some(u64::from(SIDE)), Some(512)));
        let many: String = (0..40).map(|n| format!("/x/{n}.png ")).collect();
        assert_eq!(paths_in(&format!("{many}a /x/y.png, (/z/w.jpg) 'rel/p.png' /q/r.txt")).len(), 43);
    }
}
