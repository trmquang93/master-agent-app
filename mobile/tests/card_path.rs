//! The card of a master says which folder it works in.
mod common;
use common::{start_sized, App};
use rustcanvas::text::measure;
use rustcanvas::DrawCmd;

/// What is drawn in the folder line's size: (text, room).
fn folders(app: &mut App) -> Vec<(String, f32)> {
    app.rt.frame().cmds.into_iter().filter_map(|c| match c {
        DrawCmd::Text { text, w, size, .. } if size == 12.5 => Some((text, w)),
        _ => None,
    }).collect()
}

/// The demo with its first master in `path`.
fn at(app: &mut App, path: &str) -> Vec<(String, f32)> {
    app.rt.app.macs[0].saved.masters[0].path = path.into();
    app.settle();
    folders(app)
}

#[test]
fn a_master_card_shows_its_folder_and_keeps_the_last_one_when_cut() {
    for (name, w, h) in [("path-phone", 393.0, 852.0), ("path-tablet", 1180.0, 820.0)] {
        let mut app = start_sized(name, w, h);
        app.tap("sample");

        let seen = folders(&mut app);
        assert!(seen.iter().any(|(t, _)| t == "~/Projects/shop-app"), "{name}: {seen:?}");
        let (long, room) = seen.iter().find(|(t, _)| t.ends_with("/docs-site")).expect("the long folder");
        assert!(long.starts_with("…/") && measure(long, 12.5, false) <= *room, "{name}: {long} in {room}");

        let seen = at(&mut app, "/Users/someone/work/api");
        assert!(seen.iter().any(|(t, _)| t == "~/work/api"), "{name}: {seen:?}");

        let last = "a-single-folder-name-that-is-far-wider-than-any-card-could-ever-hold-on-its-own-end";
        let seen = at(&mut app, &format!("/srv/{last}"));
        let (cut, room) = seen.iter().find(|(t, _)| t.ends_with("own-end")).expect("the end of the last folder");
        assert!(cut.starts_with('…') && measure(cut, 12.5, false) <= *room, "{name}: {cut} in {room}");
    }
}

#[test]
fn a_hub_that_says_no_folder_leaves_the_card_as_it_was() {
    let mut app = start_sized("path-none", 393.0, 852.0);
    app.tap("sample");
    let before = folders(&mut app).len();
    let seen = at(&mut app, "");
    assert_eq!(seen.len(), before - 1, "{seen:?}");
    assert!(seen.iter().all(|(t, _)| !t.is_empty()), "{seen:?}");
    assert!(app.see().contains("shop-app on MacBook Pro"), "{}", app.see());
}

#[test]
fn a_masters_own_header_shows_its_home_as_a_tilde() {
    for (name, w, h) in [("path-head-phone", 393.0, 852.0), ("path-head-tablet", 1180.0, 820.0)] {
        let mut app = start_sized(name, w, h);
        app.tap("sample");
        at(&mut app, "/Users/someone/work/api");
        app.tap("master:sample-mbp/shop");
        let texts: Vec<String> = app.rt.frame().cmds.into_iter().filter_map(|c| match c { DrawCmd::Text { text, .. } => Some(text), _ => None }).collect();
        assert!(texts.iter().any(|t| t == "MacBook Pro · ~/work/api"), "{name}: {texts:?}");
        assert!(!texts.iter().any(|t| t.contains("/Users/")), "{name}: {texts:?}");
    }
}
