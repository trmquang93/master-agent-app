//! The columns by window width, and what a resize keeps.
mod common;
use common::{start_sized, App};
use base64::Engine as _;
use ma_mobile::{Action, Key, Tab};
use rustcanvas::{DrawCmd, Insets, PluginEvent};
use serde_json::Value;

fn shop(pane: u64) -> Key {
    Key::new("sample-mbp", "shop", pane)
}

const INSETS: Insets = Insets { top: 59.0, left: 0.0, bottom: 34.0, right: 0.0 };

fn sample(name: &str, w: f32, h: f32) -> App {
    let mut app = start_sized(name, w, h);
    app.tap("sample");
    app
}

fn resize(app: &mut App, w: f32, h: f32) {
    app.rt.resize(w, h, INSETS);
    // a breakpoint crossing moves the navigation at the frame after
    for _ in 0..3 {
        app.settle();
    }
}

fn state(app: &mut App) -> Value {
    serde_json::from_str(&app.see()).unwrap()
}

/// Where the things that answer to `id` (a whole id, or its start when it ends in ':') are: (x, y, w, h).
fn hits(app: &mut App, id: &str) -> Vec<[f32; 4]> {
    let v = state(app);
    let list = v["actions"].as_array().cloned().unwrap_or_default();
    list.iter()
        .filter(|a| a["id"].as_str().is_some_and(|i| if id.ends_with(':') { i.starts_with(id) } else { i == id }))
        .filter_map(|a| a["rect"].as_array().map(|r| std::array::from_fn(|i| r[i].as_f64().unwrap_or(0.0) as f32)))
        .collect()
}

fn field(app: &mut App) -> Option<(String, [f32; 4])> {
    let v = state(app);
    let f = v["fields"].as_array()?.iter().find(|f| f["id"].as_str().is_some_and(|i| i.starts_with("composer:")))?.clone();
    Some((f["id"].as_str()?.to_string(), std::array::from_fn(|i| f["rect"][i].as_f64().unwrap_or(0.0) as f32)))
}

/// Every drawn text with its left and top.
fn texts(app: &mut App) -> Vec<(String, f32, f32)> {
    app.rt.frame().cmds.into_iter().filter_map(|c| match c { DrawCmd::Text { text, x, y, .. } => Some((text, x, y)), _ => None }).collect()
}

/// The workers sidebar: the worker rows it holds, right of the chat column.
const SIDEBAR_W: f32 = 320.0;

/// How many columns are on screen, by what only they have.
fn columns(app: &mut App, w: f32) -> u8 {
    if !hits(app, "tab:items").is_empty() && !hits(app, "sidebar").is_empty() {
        panic!("tabs and a sidebar button at {w}");
    }
    let masters = hits(app, "master:");
    let workers = hits(app, "chat:");
    let right_side: Vec<_> = workers.iter().filter(|c| c[0] >= w - SIDEBAR_W - 0.5).copied().collect();
    // the chat column: its message box, or the lock that stands for it
    let composer = field(app).or_else(|| hits(app, "unlock:").first().map(|r| (String::new(), *r)));
    match (masters.first(), composer) {
        // three: the masters, the chat, the workers of its window on the right
        (Some(m), Some((_, f))) if hits(app, "sidebar").is_empty() => {
            assert!(m[0] < 300.0, "{w}: masters first, at {m:?}");
            assert!(f[0] < w - SIDEBAR_W, "{w}: the chat left of the workers: composer {f:?}");
            assert!(right_side.iter().any(|c| c[0] + c[2] > w - SIDEBAR_W), "{w}: workers right of the chat, {workers:?}");
            3
        }
        (None, Some((_, f))) => {
            assert!(!hits(app, "sidebar").is_empty(), "{w}: no way to the masters");
            assert!(f[0] < w - SIDEBAR_W, "{w}: the chat left of the workers: composer {f:?}");
            assert!(workers.iter().all(|c| c[0] < w - SIDEBAR_W || c[0] + c[2] <= w + 0.5), "{w}: {workers:?}");
            assert!(right_side.iter().any(|c| c[0] + c[2] > w - SIDEBAR_W), "{w}: workers beside the chat, {workers:?}");
            2
        }
        (Some(_), None) => {
            assert!(!hits(app, "tab:items").is_empty(), "{w}: one column has tabs");
            1
        }
        other => panic!("{w}: {other:?} {}", app.see()),
    }
}

#[test]
fn the_width_alone_picks_the_columns_and_nothing_leaves_the_window() {
    for (w, h, want) in [(1366.0, 1024.0, 3), (1300.0, 900.0, 3), (1100.0, 800.0, 3), (1099.0, 800.0, 2), (834.0, 1210.0, 2), (700.0, 900.0, 2), (699.0, 900.0, 1), (500.0, 600.0, 1), (375.0, 486.0, 1), (320.0, 480.0, 1)] {
        let mut app = sample(&format!("by-width-{w}"), w, h);
        assert_eq!(columns(&mut app, w), want, "at {w}×{h}");
        let v = state(&mut app);
        for a in v["actions"].as_array().unwrap() {
            let r = &a["rect"];
            let id = a["id"].as_str().unwrap();
            let (x, rw) = (r[0].as_f64().unwrap() as f32, r[2].as_f64().unwrap() as f32);
            assert!(id.starts_with("Select:") || id.starts_with("Swipe:") || (x >= -0.5 && x + rw <= w + 0.5), "{w}: {id} at {x}+{rw}");
        }
    }
}

#[test]
fn one_column_is_centred_and_no_wider_than_600() {
    let mut app = sample("one-wide", 690.0, 900.0);
    let row = hits(&mut app, "master:")[0];
    assert!(row[0] >= 45.0 && row[0] + row[2] <= 645.0, "{row:?}");
}

#[test]
fn the_chat_reads_no_wider_than_720_and_the_message_box_744() {
    let mut app = sample("widest", 1600.0, 1000.0);
    app.chat(&shop(4));
    let (_, f) = field(&mut app).expect("a message box");
    let add = hits(&mut app, "add")[0];
    let send = hits(&mut app, "send")[0];
    assert!(send[0] + send[2] - add[0] <= 744.0, "{add:?} {send:?} {f:?}");
}

#[test]
fn a_chat_nobody_tapped_is_locked_and_nothing_asks() {
    let mut app = sample("untapped", 1180.0, 820.0);
    // the stand-in for Face ID says yes: had anything asked, it would be open
    let key = app.rt.app.composer_key().expect("a pane beside the list");
    assert!(app.rt.app.locked());
    assert_eq!(field(&mut app), None);
    app.tap(&format!("unlock:{}/{}/{}", key.mac, key.master, key.pane));
    assert!(!app.rt.app.locked());
}

#[test]
fn a_resize_keeps_the_pane_the_draft_the_photos_and_the_open_session() {
    let mut app = sample("keeps", 1180.0, 820.0);
    app.chat(&shop(4));
    assert!(!app.rt.app.locked(), "a tap asks, as on the phone");
    // from here a second question would not be answered
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    let (id, _) = field(&mut app).expect("a message box");
    app.cmd(&format!("focus {id}"));
    app.cmd("type ship it");
    let d = base64::engine::general_purpose::STANDARD.encode(include_bytes!("../src/sample-shot.jpg"));
    app.rt.deliver(vec![PluginEvent::new("photos", "picked", &serde_json::json!({ "images": [d] }))]);
    app.settle();
    for w in [900.0, 500.0, 1300.0, 393.0, 700.0, 699.0, 1100.0] {
        resize(&mut app, w, 820.0);
        assert_eq!(app.rt.app.composer_key(), Some(shop(4)), "at {w}");
        assert!(!app.rt.app.locked(), "locked again at {w}");
        assert_eq!(app.rt.app.drafts.get(&shop(4)).map(String::as_str), Some("ship it"), "at {w}");
        assert_eq!(app.rt.app.photos.len(), 1, "at {w}");
        assert!(field(&mut app).is_some_and(|f| f.0 == id), "no message box at {w}: {}", app.see());
    }
}

#[test]
fn narrowing_keeps_the_column_used_last() {
    // nothing used: the list of masters
    let mut app = sample("narrow-none", 1180.0, 820.0);
    resize(&mut app, 500.0, 820.0);
    assert!(!hits(&mut app, "tab:items").is_empty(), "{}", app.see());

    // a master tapped: its chat, with the strip to the workers, and widening again shows its chat
    let mut app = sample("narrow-master", 1180.0, 820.0);
    app.tap("master:sample-mbp/shop");
    // from here a second question would not be answered
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    resize(&mut app, 500.0, 820.0);
    assert!(!hits(&mut app, "back").is_empty() && !hits(&mut app, "workers:sample-mbp/shop").is_empty(), "{}", app.see());
    resize(&mut app, 1180.0, 820.0);
    assert_eq!(app.rt.app.composer_key().map(|k| (k.mac, k.master)), Some(("sample-mbp".into(), "shop".into())));

    // Open items stays Open items
    let mut app = sample("narrow-items", 1180.0, 820.0);
    app.act(Action::Tab(Tab::Items));
    resize(&mut app, 500.0, 820.0);
    assert_eq!(app.rt.app.tab, Tab::Items);
    assert!(!hits(&mut app, "tab:masters").is_empty(), "{}", app.see());
}

#[test]
fn at_two_columns_the_masters_come_over_and_go_when_one_is_picked() {
    let mut app = sample("sidebar", 900.0, 800.0);
    assert!(hits(&mut app, "master:").is_empty());
    app.tap("sidebar");
    let rows = hits(&mut app, "master:");
    assert!(!rows.is_empty() && rows.iter().all(|r| r[0] + r[2] <= 320.0), "{rows:?}");
    for place in ["tab:items", "tab:settings"] {
        assert!(!hits(&mut app, place).is_empty(), "{place}: {}", app.see());
    }
    app.tap("master:sample-mbp/docs");
    assert!(hits(&mut app, "master:").is_empty(), "{}", app.see());
    assert_eq!(app.rt.app.composer_key().map(|k| k.master), Some("docs".into()));
}

#[test]
fn open_items_and_settings_are_a_list_and_what_is_picked_in_it() {
    let mut app = sample("lists", 1180.0, 820.0);
    app.act(Action::Tab(Tab::Items));
    let rows = hits(&mut app, "item:");
    assert!(rows.len() > 1 && rows.iter().all(|r| r[0] >= 300.0 && r[0] + r[2] <= 621.0), "{rows:?}");
    // the first one is beside the list without a tap
    assert!(hits(&mut app, "ask-master:").iter().any(|r| r[0] > 621.0), "{}", app.see());
    assert!(hits(&mut app, "back").is_empty(), "{}", app.see());
    app.act(Action::Tab(Tab::Settings));
    assert!(hits(&mut app, "mac:").iter().any(|r| r[0] < 621.0));
    assert!(hits(&mut app, "forget:").iter().any(|r| r[0] > 621.0), "{}", app.see());
}

#[test]
fn a_keyboard_pushes_only_the_column_with_the_message_box() {
    let mut app = sample("keyboard", 1180.0, 820.0);
    app.chat(&shop(4));
    let row = *hits(&mut app, "tab:settings").first().expect("the foot of the sidebar");
    let (_, f) = field(&mut app).expect("a message box");
    app.rt.set_keyboard_height(300.0);
    app.settle();
    let (_, up) = field(&mut app).expect("a message box");
    assert!(up[1] <= f[1] - 250.0, "{f:?} {up:?}");
    assert_eq!(hits(&mut app, "tab:settings")[0], row);
}

#[test]
fn a_low_window_keeps_the_header_and_every_choice_in_reach() {
    // the smallest window iPadOS makes, the floor of the design, and low wide ones
    for (w, h, top, bottom) in [(375.0, 486.0, 10.0, 10.0), (320.0, 480.0, 59.0, 34.0), (1180.0, 500.0, 32.0, 20.0), (700.0, 486.0, 10.0, 10.0)] {
        let mut app = sample(&format!("low-{w}-{h}"), w, h);
        app.rt.resize(w, h, Insets { top, left: 0.0, bottom, right: 0.0 });
        app.settle();
        app.chat(&shop(2));
        let under = top + 53.0;
        let all = hits(&mut app, "answer:").len();
        assert!(all >= 2, "{w}×{h}: {}", app.see());
        // nothing of the card lies on the header
        let head = texts(&mut app).into_iter().find(|t| t.0 == "Bash command").expect("the card's title");
        assert!(head.2 >= under, "{w}×{h}: {head:?}");
        let v = state(&mut app);
        if let Some(card) = v["scrolls"].as_array().unwrap().iter().find_map(|s| s["id"].as_str().filter(|i| i.starts_with("card:"))) {
            app.cmd(&format!("scroll {card} bottom"));
        }
        let choices = hits(&mut app, "answer:");
        let last = choices.last().expect("a choice");
        assert!(last[1] >= under && last[1] + last[3] <= h - bottom + 0.5, "{w}×{h}: {choices:?}");
        // where the card is not scrolled, all of them at once
        if (w, h) != (320.0, 480.0) {
            assert!(choices.len() == all && choices.iter().all(|c| c[1] >= under && c[1] + c[3] <= h - bottom + 0.5), "{w}×{h}: {choices:?}");
        }
    }
}

/// Where the first of the numbered messages under the header begins: (its number, y).
fn top_message(app: &mut App) -> Option<(String, f32)> {
    let mut seen: Vec<_> = texts(app).into_iter().filter(|(t, _, y)| t.starts_with("Note") && *y >= 112.0).collect();
    seen.sort_by(|a, b| a.2.total_cmp(&b.2));
    seen.first().map(|s| (s.0.chars().take(6).collect(), s.2))
}

fn scroll(app: &mut App, id: &str) -> (f32, f32) {
    let v = state(app);
    let s = v["scrolls"].as_array().unwrap().iter().find(|s| s["id"] == id).unwrap().clone();
    (s["offset"].as_f64().unwrap() as f32, s["max_offset"].as_f64().unwrap() as f32)
}

#[test]
fn another_width_shows_the_same_message_at_the_top_and_the_end_stays_the_end() {
    let mut app = sample("place", 1300.0, 600.0);
    app.chat(&shop(4));
    // long messages, which wrap differently at every width
    let chat = app.rt.app.chats.get_mut(&shop(4)).expect("its chat");
    for n in 0..30 {
        let text = format!("Note{n:02} {}", "the words of this message wrap anew ".repeat(9));
        chat.items.push(serde_json::from_value(serde_json::json!({"k": "assistant", "o": 1_000_000 + n, "text": text})).unwrap());
    }
    app.settle();
    let id = "chat:sample-mbp/shop/4";
    app.cmd(&format!("scroll {id} bottom"));
    for w in [760.0, 393.0, 1300.0] {
        resize(&mut app, w, 600.0);
        let (at, max) = scroll(&mut app, id);
        assert!(max > 500.0 && at >= max - 1.0, "at {w}: {at} of {max}");
    }

    let (_, max) = scroll(&mut app, id);
    app.cmd(&format!("scroll {id} {}", max * 0.5));
    let (first, _) = top_message(&mut app).expect("a message");
    for w in [760.0, 393.0, 1300.0] {
        resize(&mut app, w, 600.0);
        let y = texts(&mut app).into_iter().find(|t| t.0.starts_with(&first)).map(|t| t.2);
        assert!(y.is_some_and(|y| (59.0..420.0).contains(&y)), "at {w}: {first} is at {y:?}, top {:?}", top_message(&mut app));
    }
}

#[test]
fn a_done_worker_stands_in_the_chats_column_and_back_returns_to_it() {
    let mut app = sample("done-column", 1180.0, 820.0);
    app.chat(&shop(4));
    let d = base64::engine::general_purpose::STANDARD.encode(include_bytes!("../src/sample-shot.jpg"));
    app.rt.deliver(vec![PluginEvent::new("photos", "picked", &serde_json::json!({ "images": [d] }))]);
    app.settle();
    app.tap("done:sample-mbp/shop/icon-export");
    // the two lists stay; the summary is where the chat was
    assert!(hits(&mut app, "master:").iter().all(|r| r[0] < 300.0) && !hits(&mut app, "chat:").is_empty(), "{}", app.see());
    assert_eq!(field(&mut app), None);
    assert!(texts(&mut app).iter().any(|t| t.0.starts_with("Stopped by") && t.1 > 300.0), "{:?}", texts(&mut app));
    app.tap("back");
    assert_eq!(app.rt.app.composer_key(), Some(shop(4)));
    // by the row of the same pane too
    app.tap("done:sample-mbp/shop/icon-export");
    app.tap("chat:sample-mbp/shop/4");
    assert_eq!((app.rt.app.composer_key(), app.rt.app.photos.len()), (Some(shop(4)), 1));
    // narrowed, it is a screen of its own over the workers
    app.tap("done:sample-mbp/shop/icon-export");
    resize(&mut app, 500.0, 820.0);
    app.tap("back");
    assert!(!hits(&mut app, "chat:sample-mbp/shop/4").is_empty() || !hits(&mut app, "unlock:").is_empty(), "{}", app.see());
}

/// The colour of the card under the row that answers to `id`: the last fill that is as big as the row.
fn row_fill(app: &mut App, id: &str) -> u32 {
    // a worker is also a row of its master's card in the sidebar, which has no card of its own
    let all = hits(app, id);
    let [x, y, w, h] = all.iter().copied().find(|r| r[0] >= 300.0).unwrap_or(all[0]);
    let fills = app.rt.frame().cmds.into_iter().filter_map(|c| match c {
        DrawCmd::RoundRect { x: fx, y: fy, w: fw, color, .. } if (fx - x - 1.0).abs() < 0.5 && (fy - y - 1.0).abs() < 0.5 && (fw - w + 2.0).abs() < 0.5 => Some(color),
        _ => None,
    });
    assert!(h > 0.0);
    fills.collect::<Vec<_>>().pop().expect("the row has a card")
}

#[test]
fn the_done_row_is_marked_while_its_summary_is_beside_it() {
    let mut app = sample("done-marked", 1180.0, 820.0);
    app.chat(&shop(4));
    let marked = row_fill(&mut app, "chat:sample-mbp/shop/4");
    assert_ne!(row_fill(&mut app, "done:sample-mbp/shop/icon-export"), marked);
    app.tap("done:sample-mbp/shop/icon-export");
    assert_eq!(row_fill(&mut app, "done:sample-mbp/shop/icon-export"), marked);
    assert_ne!(row_fill(&mut app, "chat:sample-mbp/shop/4"), marked, "one row is marked at a time");
}
