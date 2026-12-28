//! The full screen goes through the pictures of one turn: a swipe or a thumbnail moves between them, zoom keeps the drag to itself.
mod common;
use base64::Engine as _;
use common::{start, App};
use ma_mobile::model::Entry;
use ma_mobile::{Action, Key};
use serde_json::{json, Value};

fn shop() -> Key {
    Key::new("sample-mbp", "shop", 2)
}

/// A picture of its own width, by which the tests tell them apart, under id `p{n}`.
fn pic(n: u32) -> Value {
    let (w, h) = (40 + n, 80);
    let mut png = Vec::new();
    let mut enc = png::Encoder::new(&mut png, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&vec![n as u8; (w * h * 3) as usize]).unwrap();
    json!({"d": base64::engine::general_purpose::STANDARD.encode(png), "id": format!("p{n}"), "w": w, "h": h})
}

/// A chat of these entries in place of the sample's, each a record of its own.
fn chat(name: &str, entries: Vec<Value>) -> App {
    let mut app = start(name);
    app.tap("sample");
    app.chat(&shop());
    let items = entries.into_iter().enumerate().map(|(o, mut e)| {
        e["o"] = (o as u64 + 1).into();
        serde_json::from_value::<Entry>(e).unwrap()
    });
    app.rt.app.chats.get_mut(&shop()).unwrap().items = items.collect();
    app.act(Action::Noop);
    app
}

/// Two pictures the person sent; a turn with three a tool saw and two the answer shows; a turn with one.
fn turns(name: &str) -> App {
    chat(
        name,
        vec![
            json!({"k": "user", "text": "Shoot the pages"}),
            json!({"k": "note", "text": "[image]", "pic": pic(1)}),
            json!({"k": "note", "text": "[image]", "pic": pic(2)}),
            json!({"k": "tool", "id": "t", "name": "screenshot"}),
            json!({"k": "result", "id": "t", "pics": [pic(3), pic(4), pic(5)]}),
            json!({"k": "assistant", "text": "Here they are.", "pics": [pic(6), pic(7)]}),
            json!({"k": "user", "text": "One more"}),
            json!({"k": "assistant", "text": "Done.", "pics": [pic(8)]}),
        ],
    )
}

/// Which picture is on the full screen, by its number.
fn shown(app: &App) -> u32 {
    app.rt.app.viewer.as_ref().expect("a picture full screen").of[1..].parse().unwrap()
}

fn open(app: &mut App, n: u32) {
    let name = app.rt.app.pictures.iter().find(|(_, s)| s.0 == 40 + n).map(|(name, _)| name.clone()).expect("the picture");
    app.act(Action::ViewPic(name));
}

fn thumbs(app: &mut App) -> Vec<(usize, f64)> {
    let a: Value = serde_json::from_str(&app.cmd("a11y")).unwrap();
    let nodes = a["nodes"].as_array().unwrap().iter();
    let of = |n: &Value| n["label"].as_str()?.strip_prefix("Picture ")?.split(' ').next()?.parse().ok();
    nodes.filter_map(|n| Some((of(n)?, n["rect"][0].as_f64()? + n["rect"][2].as_f64()? / 2.0))).collect()
}

/// How many the strip says the set has; 0: there is no strip.
fn count(app: &mut App) -> usize {
    let a: Value = serde_json::from_str(&app.cmd("a11y")).unwrap();
    let mut labels = a["nodes"].as_array().unwrap().iter().filter_map(|n| n["label"].as_str());
    labels.find_map(|l| l.strip_prefix("Picture ")?.split(" of ").nth(1)?.parse().ok()).unwrap_or(0)
}

fn swipe_on(app: &mut App) {
    app.cmd("drag 320 370 60 370");
}

fn swipe_back(app: &mut App) {
    app.cmd("drag 60 370 320 370");
}

#[test]
fn a_swipe_goes_through_the_pictures_of_the_turn_and_stops_at_its_ends() {
    let mut app = turns("gallery-swipe");
    open(&mut app, 3);
    assert_eq!(count(&mut app), 5, "the turn's five, not the person's two nor the next turn's: {}", app.see());
    swipe_back(&mut app);
    assert_eq!(shown(&app), 3, "nothing before the first");
    for n in 4..=7 {
        swipe_on(&mut app);
        assert_eq!(shown(&app), n);
    }
    swipe_on(&mut app);
    assert_eq!(shown(&app), 7, "nothing after the last");
    swipe_back(&mut app);
    assert_eq!(shown(&app), 6);
    assert!(app.rt.app.viewed().is_some_and(|name| app.rt.app.pictures[&name].0 == 46), "what is drawn is what is shown");
}

#[test]
fn the_persons_own_pictures_are_a_set_of_their_own_and_one_alone_has_no_strip() {
    let mut app = turns("gallery-own");
    open(&mut app, 2);
    assert_eq!(count(&mut app), 2);
    swipe_on(&mut app);
    assert_eq!(shown(&app), 2);
    app.act(Action::ClosePic);

    open(&mut app, 8);
    assert_eq!(count(&mut app), 0, "{}", app.see());
    swipe_on(&mut app);
    swipe_back(&mut app);
    assert_eq!(shown(&app), 8);
}

#[test]
fn zoomed_a_drag_looks_around_and_fitted_again_it_swipes() {
    let mut app = turns("gallery-zoom");
    open(&mut app, 4);
    app.cmd("tap 196 370");
    swipe_on(&mut app);
    let v = app.rt.app.viewer.clone().unwrap();
    assert_eq!((shown(&app), v.zoom), (4, 2.5));
    assert!(v.pan.0 < 0.0 && v.swipe == 0.0, "{v:?}");
    // a thumbnail still jumps, and the next picture starts fitted
    app.tap("pic:3");
    let v = app.rt.app.viewer.clone().unwrap();
    assert_eq!((shown(&app), v.zoom, v.pan), (6, 1.0, (0.0, 0.0)));
    app.cmd("pinch 196 370 2");
    assert!(app.rt.app.viewer.as_ref().is_some_and(|v| v.zoom > 1.5), "{:?}", app.rt.app.viewer);
    assert_eq!(shown(&app), 6, "a pinch turns no page");
    app.cmd("tap 196 370");
    swipe_on(&mut app);
    assert_eq!(shown(&app), 7);
}

#[test]
fn the_strip_keeps_the_picture_shown_in_its_middle() {
    let pics: Vec<Value> = (1..=20).map(pic).collect();
    let mut app = chat("gallery-strip", vec![json!({"k": "user", "text": "Go"}), json!({"k": "assistant", "text": "Twenty.", "pics": pics})]);
    open(&mut app, 12);
    let middle = |app: &mut App| thumbs(app).into_iter().find(|(_, x)| (x - 196.5).abs() < 2.0).map(|t| t.0);
    assert_eq!(middle(&mut app), Some(12), "{:?}", thumbs(&mut app));
    swipe_on(&mut app);
    assert_eq!(middle(&mut app), Some(13));
    app.tap("pic:9");
    assert_eq!((shown(&app), middle(&mut app)), (10, Some(10)));
    // scrolled by hand it stays, until the picture changes
    app.cmd("scroll gallery top");
    assert_eq!((middle(&mut app), shown(&app)), (Some(1), 10));
    swipe_on(&mut app);
    assert_eq!(middle(&mut app), Some(11));
}

#[test]
fn a_swipe_from_the_edge_closes_the_picture_and_leaves_the_chat() {
    let mut app = turns("gallery-edge");
    open(&mut app, 4);
    app.cmd("drag 5 370 330 370");
    assert!(app.rt.app.viewer.is_none());
    let seen = app.see();
    assert_eq!(app.rt.app.open_chat(), Some(&shop()), "{seen}");
}
