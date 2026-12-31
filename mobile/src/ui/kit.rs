//! Drawing helpers on top of `rustcanvas::Ui`, the ones of the app's mockups. Colours are those of the phone page
//! (crates/master-agent/web/app.css), with translucent lines already blended on their surface.
use crate::Action;
use rustcanvas::text::{measure, measure_code, wrap};
use rustcanvas::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;

pub const L: TextAlign = TextAlign::Left;
pub const C: TextAlign = TextAlign::Center;
pub const R: TextAlign = TextAlign::Right;

#[derive(Clone, Copy)]
pub struct Pal {
    pub bg: u32, pub surface: u32, pub raised: u32, pub line: u32, pub line2: u32,
    pub fg: u32, pub dim: u32, pub faint: u32,
    pub primary: u32, pub on_primary: u32, pub accent: u32, pub cyan: u32,
    pub busy: u32, pub idle: u32, pub alert: u32, pub bad: u32, pub idle_t: u32, pub alert_t: u32, pub busy_t: u32, pub bad_t: u32,
    pub chat: u32, pub bubble: u32, pub composer: u32, pub answer: u32, pub answer_line: u32, pub inset: u32, pub row: u32,
    pub badge: u32, pub add: u32, pub del: u32,
}
pub const DARK: Pal = Pal {
    bg: 0xFF0A0A0A, surface: 0xFF171717, raised: 0xFF262626, line: 0xFF2B2B2B, line2: 0xFF3D3D3D,
    fg: 0xFFFAFAFA, dim: 0xFFACACAC, faint: 0xFF8F8F8F,
    primary: 0xFFE5E5E5, on_primary: 0xFF0A0A0A, accent: 0xFF3276F2, cyan: 0xFF8AB4F8,
    busy: 0xFFEAB308, idle: 0xFF10B981, alert: 0xFFF97316, bad: 0xFFFF6568, idle_t: 0xFF86EFAC, alert_t: 0xFFFF801F, busy_t: 0xFFEAB308, bad_t: 0xFFFF6568,
    chat: 0xFF151515, bubble: 0xFF262626, composer: 0xFF1F1F1F, answer: 0xFF2E2E2E, answer_line: 0xFF4D4D4D, inset: 0xFF1F1F1F, row: 0xFF3C3C3C,
    badge: 0xFFE12D33, add: 0xFF3FB950, del: 0xFFF85149,
};
pub const LIGHT: Pal = Pal {
    bg: 0xFFFFFFFF, surface: 0xFFFAFAFA, raised: 0xFFF0F0F0, line: 0xFFE5E5E5, line2: 0xFFD4D4D4,
    fg: 0xFF0A0A0A, dim: 0xFF525252, faint: 0xFF696969,
    primary: 0xFF171717, on_primary: 0xFFFFFFFF, accent: 0xFF225BE3, cyan: 0xFF1D4ED8,
    busy: 0xFFA16207, idle: 0xFF147638, alert: 0xFFEA580C, bad: 0xFFE40014, idle_t: 0xFF147638, alert_t: 0xFFC2410C, busy_t: 0xFFA16207, bad_t: 0xFFE40014,
    chat: 0xFFFFFFFF, bubble: 0xFFF2F2F2, composer: 0xFFFFFFFF, answer: 0xFFFFFFFF, answer_line: 0xFFC4C4C4, inset: 0xFFF5F5F5, row: 0xFFECECEC,
    badge: 0xFFE12D33, add: 0xFF147638, del: 0xFFE40014,
};

/// t of a over b
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| (((a >> s) & 255) as f32 * t + ((b >> s) & 255) as f32 * (1.0 - t)).round() as u32;
    0xFF000000 | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// `s` cut with "…" to fit `w`, once for each text and width.
pub fn fit(s: &str, w: f32, size: f32, bold: bool) -> String {
    let s = s.split('\n').next().unwrap_or("");
    FITTED.with(|m| m.get(laid(s, w, size, bold), || cut(s, w, size, bold))).to_string()
}

/// `rustcanvas::text::measure`, once for each text and size.
pub fn measured(s: &str, size: f32, bold: bool) -> f32 {
    *MEASURED.with(|m| m.get(laid(s, 0.0, size, bold), || measure(s, size, bold)))
}

fn cut(s: &str, w: f32, size: f32, bold: bool) -> String {
    if measure(s, size, bold) <= w {
        return s.to_string();
    }
    let v: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0, v.len().min(400));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let c: String = v[..mid].iter().collect();
        if measure(&format!("{}…", c.trim_end()), size, bold) <= w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let c: String = v[..lo].iter().collect();
    format!("{}…", c.trim_end())
}

/// A folder of the Mac as a card shows it: the home as `~`, and when it is wider than `w`, cut at the start so the last folder stays.
pub fn fit_path(path: &str, w: f32, size: f32) -> String {
    PATHS.with(|m| m.get(laid(path, w, size, false), || cut_path(path, w, size))).to_string()
}

fn cut_path(path: &str, w: f32, size: f32) -> String {
    let home = path.strip_prefix("/Users/").or_else(|| path.strip_prefix("/home/"));
    let path = match home {
        Some(rest) => rest.find('/').map_or_else(|| "~".to_string(), |i| format!("~{}", &rest[i..])),
        None => path.to_string(),
    };
    if measure(&path, size, false) <= w {
        return path;
    }
    let fits = |s: &str| measure(s, size, false) <= w;
    // whole folders off the front first, then letters of the last one
    let folders = path.match_indices('/').map(|(i, _)| format!("…{}", &path[i..]));
    let letters = path.char_indices().skip(1).map(|(i, _)| format!("…{}", &path[i..]));
    folders.chain(letters).find(|s| fits(s)).unwrap_or_else(|| "…".into())
}

pub struct P<'a> {
    pub ui: &'a mut Ui<Action>,
    pub c: Pal,
    /// off: only sizes are wanted, nothing is drawn
    pub draw: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Sty {
    N,
    B,
    Code,
}

/// A word of a wrapped line: where it starts from the left, and how wide it is.
pub struct Run {
    pub x: f32,
    pub w: f32,
    text: String,
    sty: Sty,
    /// after a space inside one code span: its background runs through
    glue: bool,
    /// the word of a link: where it leads
    link: Option<std::rc::Rc<str>>,
}

/// A word of rich text: its letters, style, the space before it, whether that space is inside a code span, and where its link leads.
type Word = (String, Sty, bool, bool, Option<std::rc::Rc<str>>);

/// What was laid out for the last frame and this one. A chat is laid out whole on every frame, and a finger on it asks
/// for one per touch sample: shaping a long history again each time held the main thread until iOS killed the app.
pub struct Memo<K, V> {
    now: RefCell<HashMap<K, Rc<V>>>,
    before: RefCell<HashMap<K, Rc<V>>>,
    /// counts what had to be made
    made: &'static std::thread::LocalKey<Cell<u64>>,
}

impl<K: Hash + Eq + Clone, V> Memo<K, V> {
    fn new(made: &'static std::thread::LocalKey<Cell<u64>>) -> Self {
        Memo { now: Default::default(), before: Default::default(), made }
    }

    pub fn get(&self, key: K, make: impl FnOnce() -> V) -> Rc<V> {
        if let Some(v) = self.now.borrow().get(&key) {
            return v.clone();
        }
        let kept = self.before.borrow_mut().remove(&key);
        let v = kept.unwrap_or_else(|| {
            self.made.with(|n| n.set(n.get() + 1));
            Rc::new(make())
        });
        self.now.borrow_mut().insert(key, v.clone());
        v
    }

    fn turn(&self) {
        *self.before.borrow_mut() = std::mem::take(&mut *self.now.borrow_mut());
    }
}

/// A text, the width it is laid out in, its size and whether it is bold.
type Laid = (String, u32, u32, bool);

fn laid(s: &str, w: f32, size: f32, bold: bool) -> Laid {
    (s.to_string(), w.to_bits(), size.to_bits(), bold)
}

thread_local! {
    static SHAPED: Cell<u64> = const { Cell::new(0) };
    static LINKED: Memo<String, String> = Memo::new(&SHAPED_PATHS);
    static SHAPED_PATHS: Cell<u64> = const { Cell::new(0) };
    static RICH: Memo<Laid, Vec<Vec<Run>>> = Memo::new(&SHAPED);
    static WRAPPED: Memo<Laid, Vec<String>> = Memo::new(&SHAPED);
    static CARD: Memo<Laid, Vec<String>> = Memo::new(&SHAPED);
    static BUBBLE: Memo<Laid, (Vec<String>, f32)> = Memo::new(&SHAPED);
    // single lines, counted apart
    static CUT: Cell<u64> = const { Cell::new(0) };
    static FITTED: Memo<Laid, String> = Memo::new(&CUT);
    static PATHS: Memo<Laid, String> = Memo::new(&CUT);
    static MEASURED: Memo<Laid, f32> = Memo::new(&CUT);
}

/// A new frame: what neither of the last two asked for is let go.
pub fn next_frame() {
    RICH.with(Memo::turn);
    WRAPPED.with(Memo::turn);
    FITTED.with(Memo::turn);
    PATHS.with(Memo::turn);
    MEASURED.with(Memo::turn);
    CARD.with(Memo::turn);
    BUBBLE.with(Memo::turn);
    LINKED.with(Memo::turn);
}

/// An answer with its file paths made links (paths.rs), once for each text.
pub fn linked(s: &str) -> Rc<String> {
    LINKED.with(|m| m.get(s.to_string(), || crate::paths::linkify(s)))
}

/// How many texts this thread has laid out from scratch.
pub fn shaped() -> u64 {
    SHAPED.with(Cell::get)
}

/// How many single lines this thread has measured or cut from scratch.
pub fn cut_lines() -> u64 {
    CUT.with(Cell::get)
}

/// `rustcanvas::text::wrap`, once for each text and width.
pub fn wrapped(s: &str, w: f32, size: f32, bold: bool) -> Rc<Vec<String>> {
    WRAPPED.with(|m| m.get(laid(s, w, size, bold), || wrap(s, w, size, bold)))
}

/// The lines a closed card shows of its text.
pub fn card_lines(s: &str, w: f32, make: impl FnOnce() -> Vec<String>) -> Rc<Vec<String>> {
    CARD.with(|m| m.get(laid(s, w, 0.0, false), make))
}

/// The lines of what somebody said (at most 40, at 16 pt) and the width of the widest.
pub fn bubble_lines(s: &str, w: f32) -> Rc<(Vec<String>, f32)> {
    BUBBLE.with(|m| {
        m.get(laid(s, w, 0.0, false), || {
            // a tab is measured narrower than it is drawn
            let lines: Vec<String> = wrap(&s.replace('\t', "    "), w, 16.0, false).into_iter().take(40).collect();
            let widest = lines.iter().map(|l| measure(l, 16.0, false)).fold(0.0, f32::max);
            (lines, widest)
        })
    })
}

/// The words of `s`, with **bold** and `code` runs, wrapped into lines no wider than `w`.
pub fn rich_lines(s: &str, w: f32, size: f32, bold: bool) -> Rc<Vec<Vec<Run>>> {
    RICH.with(|m| m.get(laid(s, w, size, bold), || lay_rich(s, w, size, bold)))
}

fn lay_rich(s: &str, w: f32, size: f32, bold: bool) -> Vec<Vec<Run>> {
    let base = if bold { Sty::B } else { Sty::N };
    let (mut words, mut sty, mut cur, mut sp) = (Vec::new(), base, String::new(), false);
    let ch: Vec<char> = s.chars().collect();
    let mut i = 0;
    // where the words of the open code span begin
    let mut open = 0;
    let mut glue = false;
    let flush = |words: &mut Vec<Word>, cur: &mut String, sp: &mut bool, glue: &mut bool, sty: Sty| {
        if !cur.is_empty() {
            words.push((std::mem::take(cur), sty, *sp, std::mem::take(glue), None));
            *sp = false;
        }
    };
    while i < ch.len() {
        if let Some((label, target, end)) = (sty != Sty::Code && (ch[i] == '[' || ch[i] == '!')).then(|| crate::links::at(&ch, i)).flatten() {
            flush(&mut words, &mut cur, &mut sp, &mut glue, sty);
            let target: std::rc::Rc<str> = target.into();
            // a label that is code stays code (a tapped path, paths.rs)
            let code = ch.get(i + 1) == Some(&'`');
            for (n, word) in label.split(' ').enumerate() {
                sp |= n > 0;
                if !word.is_empty() {
                    words.push((word.to_string(), if code { Sty::Code } else { sty }, sp, code && n > 0, Some(target.clone())));
                    sp = false;
                }
            }
            i = end;
            continue;
        }
        if sty != Sty::Code && ch[i] == '*' && ch.get(i + 1) == Some(&'*') {
            flush(&mut words, &mut cur, &mut sp, &mut glue, sty);
            sty = if sty == Sty::B { Sty::N } else { Sty::B };
            i += 2;
            continue;
        }
        if ch[i] == '`' {
            flush(&mut words, &mut cur, &mut sp, &mut glue, sty);
            sty = if sty == Sty::Code { base } else { Sty::Code };
            (open, glue) = (words.len(), false);
            i += 1;
            continue;
        }
        if ch[i] == ' ' || ch[i] == '\n' {
            flush(&mut words, &mut cur, &mut sp, &mut glue, sty);
            sp = true;
            glue = sty == Sty::Code && words.len() > open;
            i += 1;
            continue;
        }
        cur.push(ch[i]);
        i += 1;
    }
    flush(&mut words, &mut cur, &mut sp, &mut glue, sty);
    let cs = size * 0.86;
    let space = (measure("a a", size, false) - 2.0 * measure("a", size, false)).max(size * 0.22);
    let width = |t: &str, st: Sty| if st == Sty::Code { measure_code(t, cs, false) + 6.0 } else { measure(t, size, st == Sty::B) };
    let mut lines: Vec<Vec<Run>> = vec![Vec::new()];
    let mut px = 0.0;
    for (t, st, sp, glue, link) in words {
        // a word wider than the line is cut into pieces that fit
        let mut parts = vec![String::new()];
        if width(&t, st) <= w {
            parts[0] = t;
        } else {
            for ch in t.chars() {
                let last = parts.last_mut().expect("one part");
                last.push(ch);
                if width(last, st) > w && last.chars().count() > 1 {
                    last.pop();
                    parts.push(ch.to_string());
                }
            }
        }
        for (n, text) in parts.into_iter().enumerate() {
            let ww = width(&text, st);
            if sp && n == 0 && px > 0.0 {
                px += space;
            }
            if px + ww > w + 0.5 && px > 0.0 {
                px = 0.0;
                lines.push(Vec::new());
            }
            lines.last_mut().expect("one line").push(Run { x: px, w: ww, text, sty: st, glue: glue && n == 0, link: link.clone() });
            px += ww;
        }
    }
    lines
}

impl P<'_> {
    pub fn fill(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32) {
        if self.draw {
            self.ui.fill(Rect::new(x, y, w, h), r, c);
        }
    }
    pub fn boxed(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, fill: u32, line: u32) {
        self.fill(x, y, w, h, r, line);
        self.fill(x + 1.0, y + 1.0, w - 2.0, h - 2.0, r - 1.0, fill);
    }
    /// A tap target.
    pub fn hit(&mut self, x: f32, y: f32, w: f32, h: f32, label: &str, a: Action) {
        if self.draw {
            self.ui.hit_labeled(Rect::new(x, y, w, h), label, a);
        }
    }
    pub fn text_raw(&mut self, s: impl Into<String>, r: Rect, size: f32, bold: bool, c: u32, al: TextAlign) {
        if self.draw {
            self.ui.text(s.into(), r, size, bold, c, al);
        }
    }
    pub fn t(&mut self, s: &str, x: f32, y: f32, w: f32, size: f32, bold: bool, c: u32, al: TextAlign) {
        if self.draw {
            let s = fit(s, w, size, bold);
            self.ui.text(s, Rect::new(x, y, w, size * 1.35), size, bold, c, al);
        }
    }
    /// At most `max` wrapped lines. Returns the height.
    pub fn para(&mut self, s: &str, x: f32, y: f32, w: f32, size: f32, bold: bool, c: u32, max: usize, al: TextAlign) -> f32 {
        let lines = wrapped(s, w, size, bold);
        let lh = size * 1.4;
        let n = lines.len().min(max);
        for (i, l) in lines.iter().take(n).enumerate() {
            let l = if i + 1 == n && lines.len() > n { fit(&format!("{l} {}", lines[n]), w, size, bold) } else { l.clone() };
            self.text_raw(l, Rect::new(x, y + i as f32 * lh, w, lh), size, bold, c, al);
        }
        n as f32 * lh
    }
    pub fn mono(&mut self, s: &str, x: f32, y: f32, size: f32, bold: bool, c: u32) -> f32 {
        let w = measure_code(s, size, bold);
        if self.draw {
            self.ui.code(s, Rect::new(x, y, w + 2.0, size * 1.32), size, bold, c);
        }
        w
    }
    /// One code line cut at the right edge.
    pub fn mono_line(&mut self, s: &str, x: f32, y: f32, w: f32, size: f32, c: u32) {
        if !self.draw {
            return;
        }
        let cols = (w / measure_code("m", size, false).max(1.0)).floor() as usize;
        let s: String = s.chars().take(cols).map(|c| if c == '\t' { ' ' } else { c }).collect();
        self.mono(&s, x, y, size, false, c);
    }
    /// A paragraph with **bold** and `code` runs. Returns the height.
    pub fn rich(&mut self, s: &str, x: f32, y: f32, w: f32, size: f32, c: u32, bold: bool) -> f32 {
        let lines = rich_lines(s, w, size, bold);
        let lh = size * 1.45;
        for (n, line) in lines.iter().enumerate() {
            self.runs(line, x, y + n as f32 * lh, lh, size, c);
        }
        lines.len() as f32 * lh
    }

    /// One wrapped line of `rich_lines`, `lh` tall.
    pub fn runs(&mut self, line: &[Run], x: f32, y: f32, lh: f32, size: f32, c: u32) {
        let cs = size * 0.86;
        let mut end = 0.0;
        for r in line {
            if r.sty == Sty::Code {
                let ink = if r.link.is_some() { self.c.cyan } else { c };
                let bg = self.c.raised;
                if r.glue && r.x > 0.0 {
                    self.fill(x + end - 3.0, y + 2.0, r.x - end + 6.0, lh - 4.0, 0.0, bg);
                }
                end = r.x + r.w;
                self.fill(x + r.x, y + 2.0, r.w, lh - 4.0, 4.0, bg);
                self.mono(&r.text, x + r.x + 3.0, y + (lh - 1.32 * cs) / 2.0, cs, false, ink);
                if let Some(to) = &r.link {
                    self.fill(x + r.x + 3.0, y + lh - 4.0, r.w - 6.0, 1.0, 0.0, ink);
                    self.hit(x + r.x - 2.0, y - 4.0, r.w + 4.0, lh + 8.0, "Open the link", Action::OpenLink(to.to_string()));
                }
            } else if let Some(to) = &r.link {
                let ink = self.c.cyan;
                self.text_raw(r.text.clone(), Rect::new(x + r.x, y, r.w + 4.0, lh), size, r.sty == Sty::B, ink, L);
                self.fill(x + r.x, y + lh - 3.0, r.w, 1.0, 0.0, ink);
                self.hit(x + r.x - 2.0, y - 4.0, r.w + 4.0, lh + 8.0, "Open the link", Action::OpenLink(to.to_string()));
            } else {
                self.text_raw(r.text.clone(), Rect::new(x + r.x, y, r.w + 4.0, lh), size, r.sty == Sty::B, c, L);
            }
        }
    }

    // ---- icons: strokes on a 24 x 24 grid ----
    pub fn ic(&mut self, name: &str, x: f32, y: f32, s: f32, c: u32) {
        if !self.draw {
            return;
        }
        let k = s / 24.0;
        let sw = 1.8 * k;
        let ring = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| -> Vec<(f32, f32)> {
            (0..=28).map(|i| { let a = (a0 + (a1 - a0) * i as f32 / 28.0).to_radians(); (cx + r * a.cos(), cy + r * a.sin()) }).collect()
        };
        let rr = |x: f32, y: f32, w: f32, h: f32, r: f32| -> Vec<(f32, f32)> {
            let mut v = vec![];
            for (cx, cy, a) in [(x + w - r, y + r, 270.0), (x + w - r, y + h - r, 0.0), (x + r, y + h - r, 90.0), (x + r, y + r, 180.0)] {
                for i in 0..=6 { let t = (a + 15.0 * i as f32).to_radians(); v.push((cx + r * t.cos(), cy + r * t.sin())); }
            }
            v
        };
        let mut open: Vec<Vec<(f32, f32)>> = vec![];
        let mut closed: Vec<Vec<(f32, f32)>> = vec![];
        let mut solid: Vec<Vec<(f32, f32)>> = vec![];
        match name {
            "right" => open.push(vec![(9.0, 5.0), (16.0, 12.0), (9.0, 19.0)]),
            "left" => open.push(vec![(15.0, 4.0), (7.0, 12.0), (15.0, 20.0)]),
            "down" => open.push(vec![(5.0, 9.0), (12.0, 16.0), (19.0, 9.0)]),
            "plus" => { open.push(vec![(12.0, 5.0), (12.0, 19.0)]); open.push(vec![(5.0, 12.0), (19.0, 12.0)]) }
            "x" => { open.push(vec![(6.0, 6.0), (18.0, 18.0)]); open.push(vec![(18.0, 6.0), (6.0, 18.0)]) }
            "check" => open.push(vec![(5.0, 12.5), (10.0, 17.5), (19.0, 7.0)]),
            "up" => { open.push(vec![(12.0, 20.0), (12.0, 4.5)]); open.push(vec![(5.5, 11.0), (12.0, 4.5), (18.5, 11.0)]) }
            "slash" => open.push(vec![(15.0, 4.0), (9.0, 20.0)]),
            "layers" => { closed.push(vec![(12.0, 3.5), (21.0, 8.5), (12.0, 13.5), (3.0, 8.5)]); open.push(vec![(3.0, 12.5), (12.0, 17.5), (21.0, 12.5)]); open.push(vec![(3.0, 16.5), (12.0, 21.5), (21.0, 16.5)]) }
            "items" => for r in 0..3 { let y = 6.0 + 6.0 * r as f32; open.push(vec![(3.5, y), (5.0, y + 1.5), (7.5, y - 1.5)]); open.push(vec![(11.0, y), (20.5, y)]) },
            "sidebar" => { closed.push(vec![(3.5, 5.0), (20.5, 5.0), (20.5, 19.0), (3.5, 19.0)]); open.push(vec![(9.5, 5.0), (9.5, 19.0)]) }
            "gear" => for (r, kx) in [(0, 15.0), (1, 8.0), (2, 16.0)] { let y = 6.0 + 6.0 * r as f32; open.push(vec![(3.5, y), (kx - 2.4, y)]); open.push(vec![(kx + 2.4, y), (20.5, y)]); closed.push(ring(kx, y, 2.4, 0.0, 360.0)) },
            "term" => { open.push(vec![(5.0, 8.0), (9.0, 12.0), (5.0, 16.0)]); open.push(vec![(12.0, 17.0), (19.0, 17.0)]) }
            "mac" => { closed.push(rr(5.0, 5.0, 14.0, 10.0, 1.8)); open.push(vec![(2.5, 18.5), (21.5, 18.5)]) }
            "lock" => { closed.push(rr(5.0, 11.0, 14.0, 9.5, 2.0)); let mut v = vec![(8.0, 11.0)]; v.extend(ring(12.0, 7.8, 4.0, 180.0, 360.0)); v.push((16.0, 11.0)); open.push(v) }
            "qr" => { for (x, y) in [(4.0, 4.0), (14.0, 4.0), (4.0, 14.0)] { closed.push(rr(x, y, 6.0, 6.0, 1.2)) } for (x, y) in [(14.5, 14.5), (19.5, 14.5), (17.0, 17.0), (14.5, 19.5), (19.5, 19.5)] { open.push(vec![(x, y), (x + 0.1, y)]) } }
            "bell" => { let mut v = vec![(5.0, 17.0), (6.5, 14.5), (6.5, 10.0)]; v.extend(ring(12.0, 10.0, 5.5, 180.0, 360.0)); v.extend([(17.5, 14.5), (19.0, 17.0)]); closed.push(v); open.push(ring(12.0, 18.6, 2.2, 20.0, 160.0)) }
            "face" => { for (x, y, dx, dy) in [(4.0, 4.0, 1.0, 1.0), (20.0, 4.0, -1.0, 1.0), (4.0, 20.0, 1.0, -1.0), (20.0, 20.0, -1.0, -1.0)] { open.push(vec![(x, y + 4.0 * dy), (x, y), (x + 4.0 * dx, y)]) } open.push(vec![(9.0, 9.0), (9.0, 10.5)]); open.push(vec![(15.0, 9.0), (15.0, 10.5)]); open.push(ring(12.0, 13.0, 3.6, 30.0, 150.0)) }
            "wifi" => { for r in [4.0, 8.0, 12.0] { open.push(ring(12.0, 19.0, r, 225.0, 315.0)) } solid.push(ring(12.0, 18.6, 1.3, 0.0, 360.0)) }
            "nowifi" => { for r in [4.0, 8.0, 12.0] { open.push(ring(12.0, 19.0, r, 225.0, 315.0)) } solid.push(ring(12.0, 18.6, 1.3, 0.0, 360.0)); open.push(vec![(4.5, 3.5), (19.5, 20.5)]) }
            "shield" => { closed.push(vec![(12.0, 3.0), (19.5, 6.0), (19.0, 13.0), (16.5, 17.5), (12.0, 21.0), (7.5, 17.5), (5.0, 13.0), (4.5, 6.0)]); open.push(vec![(8.8, 12.0), (11.2, 14.4), (15.5, 9.6)]) }
            "clock" => { closed.push(ring(12.0, 12.0, 8.5, 0.0, 360.0)); open.push(vec![(12.0, 7.0), (12.0, 12.0), (15.5, 14.0)]) }
            "warn" => { closed.push(vec![(12.0, 4.0), (21.0, 19.5), (3.0, 19.5)]); open.push(vec![(12.0, 10.0), (12.0, 14.0)]); open.push(vec![(12.0, 16.8), (12.0, 16.9)]) }
            "torch" => { closed.push(vec![(8.0, 3.5), (16.0, 3.5), (16.0, 7.0), (14.0, 10.5), (14.0, 20.5), (10.0, 20.5), (10.0, 10.5), (8.0, 7.0)]); open.push(vec![(12.0, 12.5), (12.0, 14.5)]) }
            "edit" => { closed.push(vec![(4.5, 19.5), (5.5, 15.0), (15.5, 5.0), (19.0, 8.5), (9.0, 18.5)]); open.push(vec![(13.0, 7.5), (16.5, 11.0)]) }
            "globe" => { closed.push(ring(12.0, 12.0, 8.5, 0.0, 360.0)); open.push(vec![(3.5, 12.0), (20.5, 12.0)]); closed.push((0..=28).map(|i| { let a = (i as f32 / 28.0 * 360.0).to_radians(); (12.0 + 3.8 * a.cos(), 12.0 + 8.5 * a.sin()) }).collect()) }
            "image" => { closed.push(rr(4.0, 5.0, 16.0, 14.0, 2.5)); open.push(vec![(4.5, 17.0), (9.5, 11.5), (13.5, 15.5), (16.0, 13.0), (19.5, 16.5)]); solid.push(ring(15.5, 9.5, 1.5, 0.0, 360.0)) }
            "play" => solid.push(vec![(8.0, 5.0), (19.0, 12.0), (8.0, 19.0)]),
            "stop" => solid.push(rr(7.0, 7.0, 10.0, 10.0, 2.0)),
            "save" => { open.push(vec![(12.0, 4.0), (12.0, 15.0)]); open.push(vec![(7.5, 10.5), (12.0, 15.0), (16.5, 10.5)]); closed.push(vec![(5.0, 14.5), (5.0, 19.5), (19.0, 19.5), (19.0, 14.5)]) }
            "file" => { closed.push(vec![(6.0, 3.5), (14.0, 3.5), (18.5, 8.0), (18.5, 20.5), (6.0, 20.5)]); open.push(vec![(14.0, 3.5), (14.0, 8.0), (18.5, 8.0)]) }
            "mic" => { closed.push(rr(9.0, 3.5, 6.0, 11.0, 3.0)); open.push(ring(12.0, 11.5, 6.0, 0.0, 180.0)); open.push(vec![(12.0, 17.5), (12.0, 20.5)]) }
            "refresh" => { open.push(ring(12.0, 12.0, 8.0, 40.0, 340.0)); open.push(vec![(19.9, 4.6), (19.6, 9.3), (15.0, 9.0)]) }
            _ => debug_assert!(false, "no icon {name}"),
        }
        let tr = |v: Vec<(f32, f32)>| -> Vec<(f32, f32)> { v.into_iter().map(|(a, b)| (x + a * k, y + b * k)).collect() };
        for v in open { self.ui.path(&tr(v), PathOpts { closed: false, fill: 0, stroke: c, width: sw }); }
        for v in closed { self.ui.path(&tr(v), PathOpts { closed: true, fill: 0, stroke: c, width: sw }); }
        for v in solid { self.ui.path(&tr(v), PathOpts { closed: true, fill: c, stroke: 0, width: 0.0 }); }
    }

    // ---- shared parts ----
    /// A rounded progress track with its filled part; `t` in 0..=1.
    pub fn progress(&mut self, x: f32, y: f32, w: f32, h: f32, t: f32, track: u32, fill: u32) {
        self.fill(x, y, w, h, h / 2.0, track);
        let t = t.clamp(0.0, 1.0);
        if t > 0.0 {
            self.fill(x, y, (w * t).max(h), h, h / 2.0, fill);
        }
    }
    pub fn dot(&mut self, x: f32, y: f32, d: f32, c: u32) {
        self.fill(x, y, d, d, d / 2.0, c);
    }
    /// The colour of a pane's state: busy, idle, done, ask, dead, anything else.
    pub fn state_color(&self, s: &str) -> u32 {
        match s {
            "busy" => self.c.busy,
            "idle" | "done" => self.c.idle,
            "ask" => self.c.alert,
            "dead" => self.c.bad,
            _ => self.c.faint,
        }
    }
    /// A letter tile with the state in its corner.
    pub fn avatar(&mut self, name: &str, x: f32, y: f32, s: f32, tile: u32, under: u32, state: &str) {
        self.fill(x, y, s, s, s * 0.27, tile);
        let letter = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        let fg = self.c.fg;
        self.t(&letter, x, y + s / 2.0 - 0.4 * s * 0.675, s, 0.4 * s, true, fg, C);
        if !state.is_empty() {
            let c = self.state_color(state);
            self.dot(x + s - 12.0, y + s - 12.0, 15.0, under);
            self.dot(x + s - 10.0, y + s - 10.0, 11.0, c);
        }
    }
    /// A pill with text; returns its width. `x` is its right edge when `right`.
    pub fn pill(&mut self, s: &str, x: f32, y: f32, fill: u32, line: u32, c: u32, right: bool) -> f32 {
        let w = measure(s, 12.0, true) + 20.0;
        let x = if right { x - w } else { x };
        self.boxed(x, y, w, 24.0, 12.0, fill, line);
        self.t(s, x, y + 3.9, w, 12.0, true, c, C);
        w
    }
    /// The connection pill, right edge at `x`.
    pub fn conn(&mut self, s: &str, ms: &str, state: &str, x: f32, y: f32) -> f32 {
        let (a, b) = (measure(s, 12.0, true), if ms.is_empty() { 0.0 } else { measure(ms, 12.0, false) + 5.0 });
        let w = a + b + 34.0;
        let (c, d) = match state {
            "live" => (self.c.idle_t, self.c.idle),
            "warn" => (self.c.busy_t, self.c.busy),
            _ => (self.c.bad_t, self.c.bad),
        };
        let (surface, line, faint) = (self.c.surface, self.c.line, self.c.faint);
        self.boxed(x - w, y, w, 26.0, 13.0, surface, line);
        self.dot(x - w + 10.0, y + 9.0, 8.0, d);
        self.t(s, x - w + 23.0, y + 4.9, a + 2.0, 12.0, true, c, L);
        if !ms.is_empty() {
            self.t(ms, x - w + 28.0 + a, y + 4.9, b + 2.0, 12.0, false, faint, L);
        }
        w
    }
    /// A small upper-case heading of a list.
    pub fn lane(&mut self, s: &str, n: &str, x: f32, y: f32, w: f32, needs: bool) {
        let up = s.to_uppercase();
        let c = if needs { self.c.alert_t } else { self.c.faint };
        self.t(&up, x + 4.0, y, w, 12.0, true, c, L);
        let mw = measure(&up, 12.0, true);
        self.t(n, x + 11.0 + mw, y, w - mw - 11.0, 12.0, false, c, L);
    }
    pub fn button(&mut self, s: &str, x: f32, y: f32, w: f32, h: f32, primary: bool, a: Action) {
        let c = if primary {
            let fill = self.c.primary;
            self.fill(x, y, w, h, 12.0, fill);
            self.c.on_primary
        } else {
            let (raised, line) = (self.c.raised, self.c.line2);
            self.boxed(x, y, w, h, 12.0, raised, line);
            self.c.fg
        };
        self.t(s, x + 8.0, y + h / 2.0 - 10.8, w - 16.0, 16.0, true, c, C);
        self.hit(x, y, w, h, s, a);
    }
    pub fn switch(&mut self, x: f32, y: f32, on: bool) {
        let c = if on { self.c.idle } else { self.c.line2 };
        self.fill(x, y, 50.0, 30.0, 15.0, c);
        self.dot(if on { x + 22.0 } else { x + 2.0 }, y + 2.0, 26.0, 0xFFFFFFFF);
    }
}
