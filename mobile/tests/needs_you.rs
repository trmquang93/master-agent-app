//! The home screen lists who waits on the person, under the masters.
mod common;
use common::{start_sized, App};
use ma_mobile::Key;
use rustcanvas::DrawCmd;

const SIZES: [(&str, f32, f32); 2] = [("phone", 393.0, 852.0), ("tablet", 1180.0, 820.0)];

/// The texts of the list of masters (the left column of a tablet), top to bottom.
fn texts(app: &mut App) -> Vec<(String, f32)> {
    let mut v: Vec<(String, f32)> = app.rt.frame().cmds.into_iter().filter_map(|c| match c {
        DrawCmd::Text { text, x, y, .. } if x < 330.0 => Some((text, y)),
        _ => None,
    }).collect();
    v.sort_by(|a, b| a.1.total_cmp(&b.1));
    v
}

fn y_of(t: &[(String, f32)], part: &str) -> f32 {
    t.iter().find(|x| x.0.contains(part)).unwrap_or_else(|| panic!("no {part}: {t:?}")).1
}

fn demo(name: &str, w: f32, h: f32) -> App {
    let mut app = start_sized(name, w, h);
    app.tap("sample");
    app
}

#[test]
fn who_waits_is_listed_under_the_masters_the_longest_first() {
    for (name, w, h) in SIZES {
        let mut app = demo(&format!("needs-{name}"), w, h);
        // beside the columns the masters are lower: the pinned row brings the card into view
        if name == "tablet" {
            app.tap("needs");
        }
        let t = texts(&mut app);
        let head = y_of(&t, "NEEDS YOU");
        assert!(head > y_of(&t, "Mac Studio") && head > y_of(&t, "infra"), "{name}: not under the masters: {t:?}");
        // api's master 11 minutes, schema-migrate 6, publish-build 2
        // the masters' cards say their questions too: these are the list's own
        let under: Vec<(String, f32)> = t.iter().filter(|x| x.1 > head).cloned().collect();
        let rows: Vec<f32> = ["Merge PR #218", "Edit db/migrations", "Deploy the web build"].iter().map(|q| y_of(&under, q)).collect();
        assert!(head < rows[0] && rows.is_sorted(), "{name}: {rows:?} {t:?}");
        for waited in ["11m", "6m", "2m"] {
            assert!(t.iter().any(|x| x.0 == waited && x.1 > head), "{name}: no {waited}: {t:?}");
        }
        // names are their own: no folders in the rows
        assert!(!t.iter().any(|x| x.1 > head && x.0.contains("~/")), "{name}: {t:?}");
        assert!(app.see().contains("\"Answer "), "{name}: {}", app.see());
        app.tap("chat:sample-mbp/shop/3");
        assert_eq!(app.rt.app.open_chat(), Some(&Key::new("sample-mbp", "shop", 3)));
    }
}

#[test]
fn two_masters_of_one_name_are_told_apart_by_folder() {
    for (name, w, h) in SIZES {
        let mut app = demo(&format!("twins-{name}"), w, h);
        for mac in &mut app.rt.app.macs {
            for m in &mut mac.saved.masters {
                if m.id == "api" {
                    m.name = "shop-app".into();
                    m.path = "~/work/other/shop-app".into();
                }
            }
        }
        app.settle();
        let t = texts(&mut app);
        let head = y_of(&t, "NEEDS YOU");
        for folder in ["~/work/other/shop-app", "~/Projects/shop-app"] {
            assert!(t.iter().any(|x| x.0 == folder && x.1 > head), "{name}: no {folder}: {t:?}");
        }
    }
}

#[test]
fn nothing_waiting_leaves_no_section() {
    for (name, w, h) in SIZES {
        let mut app = demo(&format!("quiet-{name}"), w, h);
        for mac in &mut app.rt.app.macs {
            for p in mac.saved.masters.iter_mut().flat_map(|m| &mut m.panes) {
                p.ask = None;
            }
        }
        app.settle();
        let t = texts(&mut app);
        assert!(!t.iter().any(|x| x.0 == "NEEDS YOU"), "{name}: {t:?}");
        // the workers beside the list on a tablet have chats of their own: only the rows that answer are gone
        assert!(!app.see().contains("\"Answer "), "{name}: {}", app.see());
    }
}
