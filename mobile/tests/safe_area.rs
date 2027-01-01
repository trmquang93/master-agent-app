//! What covers the whole screen stays out from under the notch, the Dynamic Island, a cutout and the home indicator.
mod common;
use base64::Engine as _;
use common::{start_sized, App};
use ma_mobile::model::Entry;
use ma_mobile::files::Reader;
use ma_mobile::{Action, Key};
use rustcanvas::{DrawCmd, Insets};
use serde_json::{json, Value};

/// Width, height, insets (top, left, bottom, right).
const SCREENS: [(&str, f32, f32, [f32; 4]); 4] = [
    ("island", 393.0, 852.0, [59.0, 0.0, 34.0, 0.0]),
    ("island-landscape", 852.0, 393.0, [0.0, 59.0, 21.0, 59.0]),
    ("notch-landscape", 844.0, 390.0, [0.0, 47.0, 21.0, 47.0]),
    ("ipad", 1180.0, 820.0, [24.0, 0.0, 20.0, 0.0]),
];

fn pic(n: u32, w: u32, h: u32) -> Value {
    let mut png = Vec::new();
    let mut enc = png::Encoder::new(&mut png, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&vec![n as u8; (w * h * 3) as usize]).unwrap();
    json!({"d": base64::engine::general_purpose::STANDARD.encode(png), "id": format!("p{n}"), "w": w, "h": h})
}

fn screen(name: &str, w: f32, h: f32, [top, left, bottom, right]: [f32; 4]) -> App {
    let mut app = start_sized(name, w, h);
    app.rt.resize(w, h, Insets { top, left, bottom, right });
    app.settle();
    app
}

/// The full screen on the first of these pictures, which the answer shows.
fn open(app: &mut App, pics: Vec<Value>) {
    let key = Key::new("sample-mbp", "shop", 2);
    app.tap("sample");
    app.chat(&key);
    let first = (pics[0]["w"].as_u64().unwrap() as u32, pics[0]["h"].as_u64().unwrap() as u32);
    let e = serde_json::from_value::<Entry>(json!({"o": 1, "k": "assistant", "text": "Here.", "pics": pics})).unwrap();
    app.rt.app.chats.get_mut(&key).unwrap().items = vec![e];
    app.act(Action::Noop);
    let name = app.rt.app.pictures.iter().find(|(_, s)| **s == first).map(|(n, _)| n.clone()).expect("the picture");
    app.act(Action::ViewPic(name));
}

/// Where the picture on the full screen is drawn: the last one drawn over the whole of the black.
fn drawn(app: &mut App) -> [f32; 4] {
    let name = app.rt.app.viewed().expect("a picture full screen");
    let cmds = app.rt.frame().cmds;
    let black = cmds.iter().rposition(|c| matches!(c, DrawCmd::RoundRect { x, y, color: 0xFF000000, .. } if *x == 0.0 && *y == 0.0)).expect("the black");
    let found = cmds[black..].iter().find_map(|c| match c {
        DrawCmd::Sprite { name: n, x, y, w, h, .. } if *n == name => Some([*x, *y, *w, *h]),
        _ => None,
    });
    found.expect("the picture is drawn")
}

/// The rectangle of what is tapped by this name.
fn node(app: &mut App, label: &str) -> [f32; 4] {
    let a: Value = serde_json::from_str(&app.cmd("a11y")).unwrap();
    let n = a["nodes"].as_array().unwrap().iter().find(|n| n["label"] == label).unwrap_or_else(|| panic!("no {label}: {a}"));
    std::array::from_fn(|i| n["rect"][i].as_f64().unwrap() as f32)
}

#[track_caller]
fn inside([x, y, w, h]: [f32; 4], (sw, sh): (f32, f32), [top, left, bottom, right]: [f32; 4], what: &str) {
    let e = 0.01;
    assert!(x >= left - e && y >= top - e && x + w <= sw - right + e && y + h <= sh - bottom + e, "{what}: {:?} on {sw}x{sh} with insets {:?}", [x, y, w, h], [top, left, bottom, right]);
}

#[test]
fn a_fitted_picture_and_its_buttons_stay_inside_the_safe_area() {
    for (name, w, h, safe) in SCREENS {
        // one much taller and one much wider than any screen: each touches two edges of the room it has
        for (shape, pw, ph) in [("tall", 100, 400), ("wide", 400, 40)] {
            let mut app = screen(&format!("safe-{name}-{shape}"), w, h, safe);
            open(&mut app, vec![pic(1, pw, ph)]);
            inside(drawn(&mut app), (w, h), safe, &format!("{name} {shape}"));
            for label in ["Close the picture", "Save the picture"] {
                inside(node(&mut app, label), (w, h), safe, &format!("{name} {label}"));
            }
        }
    }
}

#[test]
fn with_a_strip_the_picture_and_the_thumbnails_stay_inside_too() {
    for (name, w, h, safe) in SCREENS {
        let mut app = screen(&format!("safe-strip-{name}"), w, h, safe);
        open(&mut app, (1..=30).map(|n| pic(n, 100, 400 + n)).collect());
        inside(drawn(&mut app), (w, h), safe, name);
        inside(node(&mut app, "Picture 1 of 30"), (w, h), safe, name);
    }
}

#[test]
fn zoomed_the_picture_uses_the_whole_screen_and_every_edge_can_be_brought_out_of_the_cutout() {
    let (name, w, h, safe) = SCREENS[0];
    let mut app = screen(&format!("safe-zoom-{name}"), w, h, safe);
    open(&mut app, vec![pic(1, 100, 400)]);
    app.cmd("tap 196 400");
    let [_, y, _, ph] = drawn(&mut app);
    assert!(y < 0.0 && y + ph > h, "past the screen on both ends: {y} {ph}");
    app.cmd("drag 196 200 196 800");
    assert!((drawn(&mut app)[1] - safe[0]).abs() < 0.01, "its top comes to just under the island: {:?}", drawn(&mut app));
    app.cmd("drag 196 800 196 0");
    app.cmd("drag 196 800 196 0");
    let [_, y, _, ph] = drawn(&mut app);
    assert!((y + ph - (h - safe[2])).abs() < 0.01, "its bottom comes to just over the home indicator: {}", y + ph);
}

#[test]
fn a_file_on_the_full_screen_keeps_its_buttons_and_words_inside() {
    for (name, w, h, safe) in SCREENS {
        let mut app = screen(&format!("safe-doc-{name}"), w, h, safe);
        app.tap("sample");
        app.rt.app.reader = Some(Reader { path: "a.md".into(), name: "a.md".into(), kind: "text".into(), text: "word ".repeat(200) });
        app.act(Action::Noop);
        for label in ["Close the file", "Share the file"] {
            inside(node(&mut app, label), (w, h), safe, &format!("{name} {label}"));
        }
        let words: Vec<[f32; 2]> = app.rt.frame().cmds.into_iter().filter_map(|c| match c {
            DrawCmd::Text { text, x, w, .. } if text.contains("word") => Some([x, w]),
            _ => None,
        }).collect();
        assert!(!words.is_empty());
        for [x, ww] in words {
            assert!(x >= safe[1] && x + ww <= w - safe[3] + 0.01, "{name}: words at {x}..{}", x + ww);
        }
    }
}
