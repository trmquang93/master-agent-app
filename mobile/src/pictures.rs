//! The pictures of a chat. The Mac sends them as small JPEGs inside the feed (to a phone that may control; see
//! crates/master-agent/src/remote/pics.rs); the canvas draws PNGs, so each is converted once and kept while its chat is. A feed carries only the newest
//! ones: the others are a size and an id, asked for when they come into view.
use crate::model::Entry;
use base64::Engine as _;
use serde_json::Value;
use std::cell::Cell;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

/// More base64 than this is not one picture of the Mac's (it sends at most 150 kB of JPEG; a photo of the sample is smaller).
const MAX_BASE64: usize = 2_000_000;
const MAX_SIDE: usize = 4096;
/// The longest side of the full-screen picture the Mac sends.
const FULL_SIDE: usize = 8192;

/// One picture of an entry, as the Mac listed it.
pub struct Listed<'a> {
    /// the name it is drawn by, once its base64 is here
    pub name: Option<String>,
    pub d: Option<&'a str>,
    /// the same id is the same picture; "" from a Mac that says none
    pub id: &'a str,
    /// the path an answer writes for it
    pub path: Option<&'a str>,
    /// pixels, (0, 0) when not said
    pub size: (u32, u32),
    /// it was asked for and the Mac has it no longer
    pub gone: bool,
}

impl Listed<'_> {
    /// What tells it from the others of its set: its id, or its name from a Mac that says none.
    pub fn of(&self) -> &str {
        match &self.name {
            Some(name) if self.id.is_empty() => name,
            _ => self.id,
        }
    }
}

/// The pictures of one entry, in order: those here, and those still to be asked for.
pub fn listed(e: &Entry) -> Vec<Listed<'_>> {
    let one = std::iter::once(&e.pic).filter(|p| p.is_object());
    let many = e.pics.as_array().into_iter().flatten();
    one.chain(many)
        .enumerate()
        .filter_map(|(n, p): (usize, &Value)| {
            let d = p["d"].as_str().filter(|d| !d.is_empty() && d.len() <= MAX_BASE64 && d.is_ascii());
            let id = p["id"].as_str().unwrap_or("");
            (d.is_some() || !id.is_empty()).then(|| Listed {
                name: d.map(|d| format!("pic:{}.{}.{n}.{}.{}", e.o, e.i, d.len(), &d[d.len().saturating_sub(24)..])),
                d,
                id,
                path: p["p"].as_str(),
                size: (p["w"].as_u64().unwrap_or(0).min(MAX_SIDE as u64) as u32, p["h"].as_u64().unwrap_or(0).min(MAX_SIDE as u64) as u32),
                gone: p["gone"] == true,
            })
        })
        .collect()
}

/// The pictures of one entry that are here: the name each is drawn by, and its base64.
pub fn of(e: &Entry) -> Vec<(String, &str)> {
    listed(e).into_iter().filter_map(|p| Some((p.name?, p.d?))).collect()
}

/// The answer to a request: every entry that lists picture `id` without its bytes gets them, or (`None`) learns that they are gone.
pub fn fill(items: &mut [Entry], id: &str, got: Option<&Value>) {
    for e in items {
        for p in e.pics.as_array_mut().into_iter().flatten().chain(std::iter::once(&mut e.pic)) {
            if p["id"] == id && p["d"].is_null() {
                match got {
                    Some(g) => {
                        for k in ["d", "w", "h"] {
                            p[k] = g[k].clone();
                        }
                    }
                    None => p["gone"] = true.into(),
                }
            }
        }
    }
}

/// The picture last looked at full screen, with the source's own pixels: the chat holds only a light copy of each.
pub struct Full {
    pub key: crate::Key,
    pub id: String,
    /// the name it is drawn by
    pub name: String,
    /// the source's picture as the Mac sent it: a JPEG or PNG in base64
    pub d: String,
}

/// The entry stands for a picture: one the phone has, or one the Mac did not send.
pub fn stands_for_one(e: &Entry) -> bool {
    e.pic.is_object() || e.pics.as_array().is_some_and(|a| !a.is_empty()) || ((e.k == "note" || e.k == "result") && e.text == "[image]")
}

/// The PNG of a picture, from its base64: a JPEG (or already a PNG), nothing else.
pub fn png_of(d: &str) -> Option<Vec<u8>> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(d).ok()?;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(bytes);
    }
    let (pixels, w, h) = rgb_of(&bytes)?;
    png_rgb(&pixels, w, h)
}

/// The pixels of a JPEG, three bytes each, with its width and height.
fn rgb_of(jpeg: &[u8]) -> Option<(Vec<u8>, usize, usize)> {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB).set_max_width(FULL_SIDE).set_max_height(FULL_SIDE);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let pixels = decoder.decode().ok()?;
    let (w, h) = decoder.dimensions()?;
    (w > 0 && h > 0 && pixels.len() == w * h * 3).then_some((pixels, w, h))
}

fn png_rgb(pixels: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut png = png::Encoder::new(&mut out, w as u32, h as u32);
    png.set_color(png::ColorType::Rgb);
    png.set_depth(png::BitDepth::Eight);
    png.set_compression(png::Compression::Fast);
    let mut writer = png.write_header().ok()?;
    writer.write_image_data(pixels).ok()?;
    writer.finish().ok()?;
    Some(out)
}

/// The side of an attached picture's preview, in pixels (56 points on a 3x screen).
const THUMB: usize = 168;

/// The name the canvas draws the preview of attached picture `d` by.
pub fn thumb_name(d: &str) -> String {
    format!("att:{}.{}", d.len(), d.get(d.len().saturating_sub(24)..).unwrap_or(""))
}

/// The middle square of an attached JPEG, made small, as a PNG: what the preview draws.
pub fn thumb_of(d: &str) -> Option<Vec<u8>> {
    let (pixels, w, h) = rgb_of(&base64::engine::general_purpose::STANDARD.decode(d).ok()?)?;
    let side = w.min(h);
    let out = side.min(THUMB);
    let (left, top) = ((w - side) / 2, (h - side) / 2);
    // each pixel of the preview is the average of its block
    let span = |from: usize, i: usize| from + i * side / out..from + (i + 1) * side / out;
    let mut small = Vec::with_capacity(out * out * 3);
    for y in 0..out {
        for x in 0..out {
            let mut sum = [0usize; 3];
            let mut n = 0;
            for row in span(top, y) {
                for col in span(left, x) {
                    let at = (row * w + col) * 3;
                    for (s, v) in sum.iter_mut().zip(&pixels[at..at + 3]) {
                        *s += *v as usize;
                    }
                    n += 1;
                }
            }
            small.extend(sum.map(|s| (s / n) as u8));
        }
    }
    png_rgb(&small, out, out)
}

/// The picture shown full screen, one of the set of its turn (or of its message): which it is, how far it is zoomed and moved, where that
/// stood when the fingers went down, and how far a swipe has the pages pulled.
#[derive(Clone, Debug)]
pub struct Viewer {
    pub key: crate::Key,
    /// the entry that lists it, which names the set
    pub entry: (u64, u64),
    /// which of the set: see [`Listed::of`]
    pub of: String,
    pub zoom: f32,
    pub pan: (f32, f32),
    pub from: (f32, (f32, f32)),
    /// points the finger has pulled the pages sideways
    pub swipe: f32,
    /// the drag under way turns the page: it began on a fitted picture
    pub paging: bool,
    /// the pages on their way to rest: from how far, since when
    pub slide: Option<(f32, u64)>,
    /// the strip is to bring the picture to its middle
    pub follow: Cell<bool>,
    /// the size of the part of the screen the picture is fitted in: the safe area, less the strip
    pub area: Cell<(f32, f32)>,
}

pub const MAX_ZOOM: f32 = 5.0;
/// Between two pages of a swipe.
pub const PAGE_GAP: f32 = 16.0;
const SLIDE_MS: u64 = 220;
/// A flick this fast (points per ms) turns the page however short it was.
const FLICK: f32 = 0.4;

impl Viewer {
    pub fn new(key: crate::Key, entry: (u64, u64), of: String) -> Viewer {
        let (follow, area) = (Cell::new(true), Cell::new((0.0, 0.0)));
        Viewer { key, entry, of, zoom: 1.0, pan: (0.0, 0.0), from: (1.0, (0.0, 0.0)), swipe: 0.0, paging: false, slide: None, follow, area }
    }

    /// Another picture of the set, fitted.
    pub fn show(&mut self, entry: (u64, u64), of: String) {
        (self.entry, self.of, self.zoom, self.pan, self.swipe, self.paging) = (entry, of, 1.0, (0.0, 0.0), 0.0, false);
        self.follow.set(true);
    }

    /// The finger's travel as the pages follow it: held back where there is no page that way.
    pub fn pull(&mut self, dx: f32, at: usize, count: usize) {
        let past = (dx > 0.0 && at == 0) || (dx < 0.0 && at + 1 >= count);
        self.swipe = if past { dx * 0.3 } else { dx };
    }

    /// The finger lifted: which page to go to (-1, 0, 1), after a quarter of the screen or a flick.
    pub fn turn(&self, vx: f32, width: f32, at: usize, count: usize) -> isize {
        let far = self.swipe.abs() > width * 0.25;
        if self.swipe < 0.0 && at + 1 < count && (far || vx < -FLICK) {
            1
        } else if self.swipe > 0.0 && at > 0 && (far || vx > FLICK) {
            -1
        } else {
            0
        }
    }

    /// How far the pages are from rest at `now`.
    pub fn offset(&self, now: u64) -> f32 {
        let slid = self.slide.map_or(0.0, |(from, since)| {
            let left = 1.0 - (now.saturating_sub(since) as f32 / SLIDE_MS as f32).min(1.0);
            from * left * left
        });
        self.swipe + slid
    }

    /// When the pages stop moving.
    pub fn slides_until(&self) -> Option<u64> {
        self.slide.map(|(_, since)| since + SLIDE_MS)
    }

    /// Where a picture of `size` pixels sits in a room of `screen` points, from that room's corner.
    pub fn rect(&self, size: (u32, u32), screen: (f32, f32)) -> (f32, f32, f32, f32) {
        let fit = (screen.0 / size.0.max(1) as f32).min(screen.1 / size.1.max(1) as f32);
        let (w, h) = (size.0 as f32 * fit * self.zoom, size.1 as f32 * fit * self.zoom);
        ((screen.0 - w) / 2.0 + self.pan.0, (screen.1 - h) / 2.0 + self.pan.1, w, h)
    }

    /// No further than the edges of the zoomed picture.
    pub fn hold(&mut self, size: (u32, u32), screen: (f32, f32)) {
        self.zoom = self.zoom.clamp(1.0, MAX_ZOOM);
        let pan = self.pan;
        self.pan = (0.0, 0.0);
        let (_, _, w, h) = self.rect(size, screen);
        let room = (((w - screen.0) / 2.0).max(0.0), ((h - screen.1) / 2.0).max(0.0));
        self.pan = (pan.0.clamp(-room.0, room.0), pan.1.clamp(-room.1, room.1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINY: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDABALDA4MChAODQ4SERATGCgaGBYWGDEjJR0oOjM9PDkzODdASFxOQERXRTc4UG1RV19iZ2hnPk1xeXBkeFxlZ2P/2wBDARESEhgVGC8aGi9jQjhCY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2P/wAARCAAGAAgDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDNooopHmn/2Q==";

    #[test]
    fn a_jpeg_becomes_a_png_of_the_same_size_and_nothing_else_does() {
        let png = png_of(TINY).expect("a small JPEG");
        assert_eq!((&png[..4], &png[16..24]), (&b"\x89PNG"[..], &[0, 0, 0, 8, 0, 0, 0, 6][..]));
        assert!(png_of("/9j/4AAQSkZJRg==").is_none(), "cut off");
        assert!(png_of("aGVsbG8=").is_none() && png_of("not base64 !").is_none());
    }

    #[test]
    fn a_zoomed_picture_is_not_moved_past_its_edges() {
        let mut v = Viewer::new(crate::Key::new("m", "w", 1), (0, 0), "x".into());
        v.pan = (50.0, 50.0);
        v.hold((200, 100), (400.0, 800.0));
        assert_eq!(v.pan, (0.0, 0.0), "fitted, it stays put");
        (v.zoom, v.pan) = (3.0, (9000.0, 9000.0));
        v.hold((200, 100), (400.0, 800.0));
        assert_eq!(v.pan, (400.0, 0.0), "three screens wide, still shorter than the screen");
        assert_eq!(v.rect((200, 100), (400.0, 800.0)), (0.0, 100.0, 1200.0, 600.0));
    }

    #[test]
    fn a_page_turns_after_a_quarter_of_the_screen_or_a_flick_and_not_past_the_ends() {
        let mut v = Viewer::new(crate::Key::new("m", "w", 1), (0, 0), "x".into());
        let mut turn = |dx, vx, at| {
            v.pull(dx, at, 3);
            v.turn(vx, 400.0, at, 3)
        };
        assert_eq!((turn(-99.0, 0.0, 1), turn(-101.0, 0.0, 1), turn(101.0, 0.0, 1)), (0, 1, -1));
        assert_eq!((turn(-30.0, -1.0, 1), turn(30.0, 1.0, 1), turn(-30.0, 1.0, 1)), (1, -1, 0), "a flick, but not one back");
        assert_eq!((turn(300.0, 2.0, 0), turn(-300.0, -2.0, 2)), (0, 0));
        assert_eq!(v.swipe, -90.0, "past the end it gives only a little");
    }
}
