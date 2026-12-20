//! Pictures in the chat of a worker. A transcript holds an image as base64 inside a block (a screenshot a tool returned, a file claude read, a picture a person
//! sent) or only as a path in a result's text. The phone cannot read the Mac's files and the page's CSP loads nothing but its own files and `data:`, so the Mac
//! makes the picture: it checks the bytes, decodes, shrinks to at most `SIDE` px on the long side, and encodes a small JPEG (the EXIF of the source is gone, an
//! animation is its first frame), which goes to the phone inside the sealed feed. Redaction reads text, not pixels: a picture can show what the text never
//! held, so only a phone that may control gets one; a view-only phone gets the note "[image]".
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
/// All the pictures of one feed answer, as base64: the newest ones win, older ones stay "[image]".
pub const FEED_BYTES: usize = 640_000;
/// A source bigger than this is not decoded (a screenshot is well under it).
pub const SOURCE_BYTES: usize = 8 * 1024 * 1024;
/// More pixels than this are refused before any pixel is decoded (a small file can claim a huge picture).
pub const SOURCE_PIXELS: u64 = 40_000_000;
/// Pictures taken from one tool result.
pub const PER_RESULT: usize = 2;

#[derive(Clone)]
pub struct Pic {
    pub w: u32,
    pub h: u32,
    pub d: String,
}
impl Pic {
    fn value(&self) -> Value {
        json!({"t": "image/jpeg", "w": self.w, "h": self.h, "d": self.d})
    }
}

/// The JPEG of a source: None for anything that is not a PNG, JPEG, WebP or GIF by its own first bytes, a truncated or corrupt one, one too big or too wide, and one
/// that does not fit `ITEM_BYTES` even smaller.
pub fn shrink(bytes: &[u8]) -> Option<Pic> {
    if bytes.len() > SOURCE_BYTES || !matches!(images::sniff(bytes), Ok(Kind::Png | Kind::Jpeg | Kind::Gif | Kind::Webp)) {
        return None;
    }
    let reader = |b: &[u8]| image::ImageReader::new(Cursor::new(b.to_vec())).with_guessed_format().ok();
    let (w, h) = reader(bytes)?.into_dimensions().ok()?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > SOURCE_PIXELS {
        return None;
    }
    let mut rd = reader(bytes)?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 << 20);
    rd.limits(limits);
    let mut img = rd.decode().ok()?;
    if img.width().max(img.height()) > SIDE {
        img = img.resize(SIDE, SIDE, image::imageops::FilterType::Triangle);
    }
    // a picture with a see-through part is laid on white
    let rgba = img.to_rgba8();
    let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = u32::from(p[3]);
        let on = |c: u8| ((u32::from(c) * a + 255 * (255 - a)) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([on(p[0]), on(p[1]), on(p[2])]));
    }
    let mut cur = image::DynamicImage::ImageRgb8(rgb);
    for _ in 0..4 {
        for q in [80u8, 65, 50, 38] {
            let mut out = Vec::new();
            if cur.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q)).is_err() {
                return None;
            }
            if out.len() <= ITEM_BYTES {
                return Some(Pic { w: cur.width(), h: cur.height(), d: B64.encode(&out) });
            }
        }
        let (nw, nh) = ((cur.width() * 3 / 4).max(1), (cur.height() * 3 / 4).max(1));
        if nw.max(nh) < 64 {
            return None;
        }
        cur = cur.resize_exact(nw, nh, image::imageops::FilterType::Triangle);
    }
    None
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

/// What an image block of a record says it is: base64 data and a media type of the four kinds.
fn from_block(b: &Value) -> Option<Pic> {
    let s = &b["source"];
    let (mt, data) = (s["media_type"].as_str()?, s["data"].as_str()?);
    if s["type"] != "base64" || !["image/png", "image/jpeg", "image/gif", "image/webp"].contains(&mt) || data.len() / 4 * 3 > SOURCE_BYTES + 3 {
        return None;
    }
    cached(key_of(&[mt.as_bytes(), data.as_bytes()]), || shrink(&B64.decode(data).ok()?))
}

/// A file a result's text names, if the rule lets it be read: an absolute path with no `..`, none of whose parts is a link (what the file system says the path is must be
/// the path as written), an image by name, inside the home folder; inside the worker's own folder anywhere, elsewhere in home only when no part starts with a dot and it
/// is not under Library. A regular file of at most `SOURCE_BYTES`, opened without following a link.
fn from_path(path: &str, home: &Path, cwd: Option<&Path>) -> Option<Pic> {
    let p = Path::new(path);
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    if !p.is_absolute() || !["png", "jpg", "jpeg", "gif", "webp"].contains(&ext.as_str()) || p.components().any(|c| !matches!(c, Component::RootDir | Component::Normal(_))) {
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
    let md = std::fs::symlink_metadata(&real).ok()?;
    if !md.is_file() || md.len() > SOURCE_BYTES as u64 {
        return None;
    }
    let mut f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(&real).ok()?;
    let mut bytes = Vec::with_capacity(md.len() as usize);
    f.by_ref().take(SOURCE_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    cached(key_of(&[path.as_bytes(), &bytes]), || shrink(&bytes))
}

/// The paths a text names: whole words that start with a slash and end in an image extension (a path with a space in it is not read).
fn paths_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for w in text.split(|c: char| c.is_whitespace() || "\"'`()[]<>,;".contains(c)) {
        let w = w.trim_end_matches(['.', ':']);
        if w.starts_with('/') && w.len() < 1024 && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
        if out.len() >= 8 {
            break;
        }
    }
    out
}

/// What one answer may carry: the pictures a phone with control may see, and what is left of their budget.
pub struct Pics {
    home: PathBuf,
    left: usize,
}

impl Pics {
    /// The home folder is the user's, resolved once; with none (or "/") no file is ever read.
    pub fn new() -> Pics {
        let home = std::env::var_os("HOME").and_then(|h| std::fs::canonicalize(h).ok()).filter(|h| h.components().count() > 1).unwrap_or_default();
        Pics { home, left: FEED_BYTES }
    }

    #[cfg(test)]
    pub fn with(home: &Path, left: usize) -> Pics {
        Pics { home: std::fs::canonicalize(home).unwrap(), left }
    }

    fn take(&mut self, p: Pic) -> Option<Value> {
        if p.d.len() > self.left {
            return None;
        }
        self.left -= p.d.len();
        Some(p.value())
    }

    /// The picture of an image block of a message.
    pub fn block(&mut self, b: &Value) -> Option<Value> {
        let p = from_block(b)?;
        self.take(p)
    }

    /// The pictures of a tool result: its image blocks, then the files its text names.
    pub fn of_result(&mut self, content: &Value, text: &str, cwd: Option<&str>) -> Vec<Value> {
        let mut out = vec![];
        for b in content.as_array().into_iter().flatten().filter(|b| b["type"] == "image") {
            if out.len() < PER_RESULT {
                out.extend(self.block(b));
            }
        }
        if !self.home.as_os_str().is_empty() {
            for path in paths_in(text) {
                if out.len() >= PER_RESULT {
                    break;
                }
                if let Some(p) = from_path(&path, &self.home, cwd.map(Path::new)) {
                    out.extend(self.take(p));
                }
            }
        }
        out
    }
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
    fn a_result_gives_its_blocks_and_the_files_it_names_up_to_two_and_the_budget_is_kept() {
        let (_t, h) = home();
        std::fs::create_dir_all(h.join("Desktop")).unwrap();
        for n in ["a", "b", "c"] {
            std::fs::write(h.join(format!("Desktop/{n}.png")), png(80, 80)).unwrap();
        }
        let text = format!("saved {d}/a.png and \"{d}/b.png\", then {d}/c.png.", d = h.join("Desktop").display());
        let mut p = Pics::with(&h, FEED_BYTES);
        assert_eq!(p.of_result(&json!([{"type": "text", "text": text}]), &text, None).len(), PER_RESULT);
        let mut p = Pics::with(&h, FEED_BYTES);
        let blocks = json!([block("image/png", &png(60, 60)), block("image/png", &png(61, 61)), block("image/png", &png(62, 62))]);
        assert_eq!(p.of_result(&blocks, "", None).len(), PER_RESULT);
        // what is left of the budget is what the next one gets
        let one = shrink(&png(60, 60)).unwrap().d.len();
        let mut p = Pics::with(&h, one + one / 2);
        assert!(p.block(&block("image/png", &png(60, 60))).is_some());
        assert!(p.block(&block("image/png", &png(60, 60))).is_none(), "the budget is spent");
        assert_eq!(paths_in("a /x/y.png, (/z/w.jpg) 'rel/p.png' /q/r.txt").len(), 3);
    }
}
