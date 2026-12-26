//! The Open items tab: a switcher of masters, sections by kind, one line an item.
mod common;
use common::{start_sized, App};
use ma_mobile::{Action, Phone, Tab};
use rustcanvas::{DrawCmd, Insets, Runtime};
use serde_json::{json, Value};

const SIZES: [(&str, f32, f32); 3] = [("phone", 393.0, 852.0), ("small", 375.0, 667.0), ("tablet", 1180.0, 820.0)];

fn item(id: &str, kind: &str, text: &str, since: &str, due: &str) -> Value {
    json!({"id": id, "kind": kind, "text": text, "since": since, "due": due})
}

fn master(id: &str, name: &str, path: &str, items: Vec<Value>) -> Value {
    json!({"id": id, "name": name, "path": path, "items": items})
}

fn two() -> Vec<Value> {
    vec![
        master("w1", "atlas-ios-board", "/Users/dev/Projects/atlas-ios-board", vec![
            item("i1", "wait", "[a1b2 i1] Waits since long ago\nsecond line of it", "2020-01-01T10:00:00", ""),
            item("i2", "wait", "[a1b2 i2] Overdue thing", "2020-01-02T10:00:00", "2020-02-03"),
            item("i3", "ask", "[a1b2 i3] Which yearly price?", "2020-01-03T10:00:00", ""),
        ]),
        master("w2", "side-gadgets", "/Users/dev/Projects/side-gadgets", vec![item("i4", "later", "Lock screen widget", "2020-01-04T10:00:00", ""), item("i5", "wait", "Domain renewal", "2020-01-05T10:00:00", "")]),
    ]
}

/// The app as it starts with these masters kept from the last launch.
fn launch(app: &mut App, w: f32, h: f32) {
    app.rt = Runtime::<Phone>::new(app.dir.to_str().unwrap());
    app.rt.resize(w, h, Insets { top: 59.0, left: 0.0, bottom: 34.0, right: 0.0 });
    app.settle();
    app.act(Action::Tab(Tab::Items));
}

fn keep(app: &App, masters: Vec<Value>) {
    let file = app.dir.join("state.json");
    let mut state: Value = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| json!({}));
    state["macs"] = json!([{"id": "mac", "name": "Mac mini", "masters": masters}]);
    std::fs::write(file, state.to_string()).unwrap();
}

fn with(name: &str, w: f32, h: f32, masters: Vec<Value>) -> App {
    let mut app = start_sized(name, w, h);
    keep(&app, masters);
    launch(&mut app, w, h);
    app
}

/// The list column of a tablet of this width, between the masters and the item.
const LIST: (f32, f32) = (301.0, 621.0);

/// The texts of the Open items column (the middle one of a tablet): words, left, top, width.
fn texts(app: &mut App) -> Vec<(String, f32, f32, f32)> {
    let frame = app.rt.frame();
    // beside the column of a tablet are the masters and the item
    let tablet = frame.cmds.iter().any(|c| matches!(c, DrawCmd::Text { text, x, .. } if *x > LIST.1 && (text == "Send to master" || text == "Nothing open here.")));
    let mut v: Vec<_> = frame.cmds.into_iter().filter_map(|c| match c {
        DrawCmd::Text { text, x, y, w, .. } if !tablet || (LIST.0..LIST.1).contains(&x) => Some((text, x, y, w)),
        _ => None,
    }).collect();
    v.sort_by(|a, b| a.2.total_cmp(&b.2));
    v
}

fn words(app: &mut App) -> Vec<String> {
    texts(app).into_iter().map(|t| t.0).collect()
}

fn has(app: &mut App, s: &str) -> bool {
    words(app).iter().any(|t| t == s)
}

#[test]
fn a_row_is_one_line_without_its_tag_and_the_item_keeps_everything() {
    for (name, w, h) in SIZES {
        let mut app = with(&format!("row-{name}"), w, h, two());
        assert!(has(&mut app, "Waits since long ago"), "{name}: {:?}", words(&mut app));
        assert!(!words(&mut app).iter().any(|t| t.contains("a1b2") || t.contains("second line")), "{name}: {:?}", words(&mut app));
        app.tap("item:mac/w1/i1");
        let all: String = app.rt.frame().cmds.into_iter().filter_map(|c| match c {
            DrawCmd::Text { text, .. } => Some(text + " "),
            _ => None,
        }).collect();
        assert!(all.contains("[a1b2 i1]") && all.contains("second line of it"), "{name}: {all}");
    }
}

#[test]
fn sections_go_ask_wait_later_and_what_is_due_is_first() {
    for (name, w, h) in SIZES {
        let mut app = with(&format!("sections-{name}"), w, h, two());
        let order = ["ASKS YOU", "Which yearly price?", "WAITING", "Overdue thing", "Domain renewal", "Waits since long ago", "LATER", "Lock screen widget"];
        let drawn = words(&mut app);
        let at: Vec<usize> = order.iter().map(|s| drawn.iter().position(|t| t == s).unwrap_or_else(|| panic!("{name}: no {s}: {drawn:?}"))).collect();
        assert!(at.is_sorted(), "{name}: {at:?} {drawn:?}");
        assert!(drawn.iter().any(|t| t == "02-03"), "{name}: the date of the overdue one: {drawn:?}");
        // a master with nothing that asks or is parked has neither heading
        app.tap("items-of:mac/w2");
        let drawn = words(&mut app);
        assert!(drawn.iter().any(|t| t == "WAITING") && drawn.iter().any(|t| t == "LATER") && !drawn.iter().any(|t| t == "ASKS YOU"), "{name}: {drawn:?}");
    }
}

#[test]
fn the_switcher_shows_one_master_and_all_says_whose_each_row_is() {
    for (name, w, h) in SIZES {
        let mut app = with(&format!("switch-{name}"), w, h, two());
        for s in ["5 across 2 masters", "All 5", "atlas-ios-board 3", "side-gadgets 2", "atlas-ios-board", "side-gadgets"] {
            assert!(has(&mut app, s), "{name}: no {s}: {:?}", words(&mut app));
        }
        app.tap("items-of:mac/w2");
        assert!(has(&mut app, "2 in side-gadgets · Mac mini") && has(&mut app, "Domain renewal"), "{name}: {:?}", words(&mut app));
        assert!(!has(&mut app, "Overdue thing") && !has(&mut app, "side-gadgets"), "{name}: {:?}", words(&mut app));
        app.tap("items-of:all");
        assert!(has(&mut app, "Overdue thing") && has(&mut app, "5 across 2 masters"), "{name}: {:?}", words(&mut app));
    }
}

#[test]
fn the_picked_master_is_kept_across_launches() {
    let (w, h) = (393.0, 852.0);
    let mut app = with("kept", w, h, two());
    app.tap("items-of:mac/w2");
    launch(&mut app, w, h);
    assert!(has(&mut app, "2 in side-gadgets · Mac mini"), "{:?}", words(&mut app));

    // its window was restarted: a new id, the same folder
    let mut again = two();
    again[1]["id"] = "w9".into();
    keep(&app, again);
    launch(&mut app, w, h);
    assert!(has(&mut app, "2 in side-gadgets · Mac mini"), "{:?}", words(&mut app));

    // gone: all of them
    let mut without = two();
    without[1] = master("w3", "other", "/Users/dev/other", vec![item("i9", "wait", "Another thing", "", "")]);
    keep(&app, without);
    launch(&mut app, w, h);
    assert!(has(&mut app, "4 across 2 masters"), "{:?}", words(&mut app));
}

#[test]
fn the_demo_does_not_change_what_is_kept() {
    let (w, h) = (393.0, 852.0);
    let mut app = with("demo-pick", w, h, two());
    app.tap("items-of:mac/w2");
    app.act(Action::Sample);
    app.act(Action::Tab(Tab::Items));
    app.tap("items-of:sample-mbp/docs");
    app.act(Action::LeaveSample);
    launch(&mut app, w, h);
    assert!(has(&mut app, "2 in side-gadgets · Mac mini"), "{:?}", words(&mut app));
}

#[test]
fn one_master_has_no_switcher_and_none_says_so() {
    for (name, w, h) in SIZES {
        let mut one = two();
        one.truncate(1);
        let mut app = with(&format!("one-{name}"), w, h, one);
        assert!(has(&mut app, "3 across 1 master") && !app.see().contains("items-of:"), "{name}: {}", app.see());
        assert!(!has(&mut app, "atlas-ios-board"), "{name}: a label nobody needs: {:?}", words(&mut app));
        let mut app = with(&format!("none-{name}"), w, h, vec![master("w1", "a", "/a", vec![])]);
        assert!(has(&mut app, "Nothing open here.") && has(&mut app, "0 across 0 masters"), "{name}: {:?}", words(&mut app));
    }
}

fn five() -> Vec<Value> {
    let row = |n: u32| vec![item(&format!("i{n}"), "wait", &format!("Thing {n} {}", "ui_restart_from_the_home_screen_still_resumes_".repeat(3)), "2020-01-01", "")];
    vec![
        master("a", "atlas-ios-board", "/Users/dev/Projects/atlas-ios-board", row(1)),
        master("b", "shop-app", "/Users/dev/Projects/shop-app", row(2)),
        master("c", "shop-app", "/Users/dev/work/client/shop-app", row(3)),
        master("d", "side-gadgets", "/Users/dev/Projects/side-gadgets", row(4)),
        master("e", "game-levels", "/Users/dev/Projects/game-levels", row(5)),
    ]
}

#[test]
fn namesakes_are_told_apart_by_folder() {
    for (name, w, h) in SIZES {
        let mut app = with(&format!("names-{name}"), w, h, five());
        for s in ["5 masters", "shop-app · ~/Projects", "shop-app · ~/work/client", "~/Projects/shop-app"] {
            assert!(has(&mut app, s), "{name}: no {s}: {:?}", words(&mut app));
        }
        app.act(Action::ItemsOf(Some(("mac".into(), "c".into()))));
        assert!(has(&mut app, "1 in shop-app · ~/work/client/shop-app"), "{name}: {:?}", words(&mut app));
    }
}

#[test]
fn a_long_word_stays_inside_its_row() {
    for (name, w, h) in SIZES {
        let mut app = with(&format!("long-{name}"), w, h, five());
        let column = if w >= 900.0 { LIST.1 } else { w };
        let rows: Vec<_> = texts(&mut app).into_iter().filter(|t| t.0.starts_with("Thing ")).collect();
        assert_eq!(rows.len(), 5, "{name}: {rows:?}");
        for (text, x, _, tw) in rows {
            assert!(text.ends_with('…') && x + tw <= column - 16.0 - 13.0, "{name}: {x}+{tw} {text}");
        }
    }
}

#[test]
fn many_masters_scroll_sideways_and_the_kept_one_comes_into_sight() {
    let strip = |app: &mut App| {
        let f = app.rt.frame();
        let s = f.scrolls.iter().find(|s| s.id == "items-masters").expect("no switcher").clone();
        (s.offset, s.max_offset())
    };
    for (name, w, h) in SIZES {
        let mut app = with(&format!("strip-{name}"), w, h, five());
        let (at, max) = strip(&mut app);
        assert!(at == 0.0 && max > 0.0, "{name}: {at} of {max}");
        app.act(Action::ItemsOf(Some(("mac".into(), "e".into()))));
        launch(&mut app, w, h);
        let chip = texts(&mut app).into_iter().find(|t| t.0 == "game-levels 1").expect("no chip");
        let (left, column) = if w >= 900.0 { LIST } else { (0.0, w) };
        assert!(strip(&mut app).0 > 0.0 && chip.1 >= left && chip.1 + chip.3 <= column, "{name}: {chip:?}");
        // leaving the tab and coming back does not move it again
        let was = strip(&mut app).0;
        app.act(Action::Tab(Tab::Masters));
        app.act(Action::Tab(Tab::Items));
        assert_eq!(strip(&mut app).0, was, "{name}");
    }
}
