//! The new navigation: a master's card opens its chat; the Workers strip under the header opens the Workers screen;
//! a worker's chat is one Back below it. On a tablet the Workers are the right-hand sidebar beside the chat.
mod common;
use common::{start, start_sized, App};
use ma_mobile::model::{Ask, Opt};
use ma_mobile::{Action, Key, Net, Screen, Tab};
use rustcanvas::DrawCmd;
use serde_json::Value;

fn shop(pane: u64) -> Key {
    Key::new("sample-mbp", "shop", pane)
}

fn sample(name: &str) -> App {
    let mut app = start(name);
    app.tap("sample");
    app
}

fn sample_at(name: &str, w: f32, h: f32) -> App {
    let mut app = start_sized(name, w, h);
    app.tap("sample");
    app
}

fn texts(app: &mut App) -> Vec<(String, f32, f32)> {
    app.rt.frame().cmds.into_iter().filter_map(|c| match c {
        DrawCmd::Text { text, x, y, .. } => Some((text, x, y)),
        _ => None,
    }).collect()
}

fn has(app: &mut App, part: &str) -> bool {
    texts(app).iter().any(|t| t.0.contains(part))
}

fn drawn(app: &mut App) -> String {
    texts(app).into_iter().map(|t| t.0).collect::<Vec<_>>().join(" ")
}

fn state(app: &mut App) -> Value {
    serde_json::from_str(&app.see()).unwrap()
}

fn hits(app: &mut App, id: &str) -> Vec<[f32; 4]> {
    let v = state(app);
    v["actions"].as_array().cloned().unwrap_or_default().iter()
        .filter(|a| a["id"].as_str().is_some_and(|i| if id.ends_with(':') { i.starts_with(id) } else { i == id }))
        .filter_map(|a| a["rect"].as_array().map(|r| std::array::from_fn(|i| r[i].as_f64().unwrap_or(0.0) as f32)))
        .collect()
}

fn mainly_hit(app: &mut App, id: &str) -> [f32; 4] {
    *hits(app, id).first().unwrap_or_else(|| panic!("no hit {id}: {}", app.see()))
}

fn field(app: &mut App) -> Option<[f32; 4]> {
    let v = state(app);
    v["fields"].as_array()?.iter().find(|f| f["id"].as_str().is_some_and(|i| i.starts_with("composer:")))
        .map(|f| std::array::from_fn(|i| f["rect"][i].as_f64().unwrap_or(0.0) as f32))
}

/// The fill colour of the box behind an action's rect.
fn fill_of(app: &mut App, id: &str) -> u32 {
    let [x, y, w, h] = mainly_hit(app, id);
    app.rt.frame().cmds.into_iter().filter_map(|c| match c {
        DrawCmd::RoundRect { x: fx, y: fy, w: fw, h: fh, color, .. } if (fx - x - 1.0).abs() < 0.5 && (fy - y - 1.0).abs() < 0.5 && (fw - w + 2.0).abs() < 0.5 && (fh - h + 2.0).abs() < 0.5 => Some(color),
        _ => None,
    }).last().expect("the box has a fill")
}

fn master_ask() -> Ask {
    Ask {
        id: "sample-master-merge".into(),
        kind: "dialog".into(),
        title: "Merge PR #218 now or wait for QA?".into(),
        body: vec!["The master asks".into(), "PR #218 passed review. QA is running, about 20 minutes left.".into()],
        options: vec![
            Opt { n: Some(1), text: "Merge now".into(), cursor: true },
            Opt { n: Some(2), text: "Wait for QA".into(), cursor: false },
        ],
        ..Ask::default()
    }
}

#[test]
fn a_master_card_opens_its_chat_and_back_walks_the_stack_one_step() {
    let mut app = sample("nav-stack");
    app.tap("master:sample-mbp/shop");
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(shop(1)), "the master's card opens its chat");
    assert_eq!(app.rt.app.nav.depth(), 2);
    // the master's own header, not "Master / Live · app · Mac"
    let seen = drawn(&mut app);
    for part in ["shop-app", "MacBook Pro", "~/Projects/shop-app", "2 workers need you", "Edit db/migrations/0042_orders.sql?"] {
        assert!(seen.contains(part), "no {part:?}: {seen}");
    }
    assert!(has(&mut app, "Live"), "{seen}");
    assert!(matched_hit(&mut app, "usage:sample-mbp/shop"), "{seen}");
    // no Workers screen yet, and the transcript's composer is the master's
    assert!(!drawn(&mut app).contains("NEEDS YOU"));
    assert!(field(&mut app).is_some());

    // the strip opens the Workers screen
    app.tap("workers:sample-mbp/shop");
    assert_eq!(app.rt.app.nav.top(), &Screen::Master("sample-mbp".into(), "shop".into()));
    assert_eq!(app.rt.app.nav.depth(), 3);
    assert!(drawn(&mut app).contains("NEEDS YOU") && drawn(&mut app).contains("WORKING") && drawn(&mut app).contains("DONE"), "{}", drawn(&mut app));
    // the Workers screen has no message box
    assert_eq!(field(&mut app), None);
    assert!(!drawn(&mut app).contains("Message the master"), "{}", drawn(&mut app));
    assert!(!has(&mut app, "Message the master"), "{}", drawn(&mut app));

    // a worker card opens its chat on top
    app.tap("chat:sample-mbp/shop/4");
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(shop(4)));
    assert_eq!(app.rt.app.nav.depth(), 4);
    assert!(drawn(&mut app).contains("checkout-tests") && field(&mut app).is_some(), "{}", drawn(&mut app));

    // Back one screen at a time: worker chat -> Workers -> master chat -> Home
    app.tap("back");
    assert_eq!(app.rt.app.nav.top(), &Screen::Master("sample-mbp".into(), "shop".into()));
    app.tap("back");
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(shop(1)));
    app.tap("back");
    assert_eq!(app.rt.app.nav.top(), &Screen::Home);
    assert_eq!(app.rt.app.nav.depth(), 1);
}

fn matched_hit(app: &mut App, id: &str) -> bool {
    !hits(app, id).is_empty()
}

#[test]
fn a_worker_question_on_home_opens_that_worker_and_back_returns_home() {
    let mut app = sample("home-worker");
    app.tap("chat:sample-mbp/shop/3");
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(shop(3)), "straight to the worker, not through the master's chat");
    assert_eq!(app.rt.app.nav.depth(), 2);
    assert!(drawn(&mut app).contains("schema-migrate"), "{}", drawn(&mut app));
    app.tap("back");
    assert_eq!(app.rt.app.nav.top(), &Screen::Home);
}

#[test]
fn the_strip_has_four_states_and_never_scrolls_away() {
    // needs you: tinted like a Needs you card, the longest waiting worker's question
    let mut app = sample("strip-needs");
    app.tap("master:sample-mbp/shop");
    let needs = fill_of(&mut app, "workers:sample-mbp/shop");
    let strip = mainly_hit(&mut app, "workers:sample-mbp/shop");
    assert!(strip[1] > 59.0 + 53.0 && strip[1] + strip[3] < 220.0, "pinned under the header: {strip:?}");
    for part in ["2 workers need you", "Edit db/migrations/0042_orders.sql?", "6m"] {
        assert!(has(&mut app, part), "no {part:?}: {:?}", texts(&mut app));
    }
    // a long transcript scrolls under it; the strip stays where it is
    let chat = app.rt.app.chats.get_mut(&shop(1)).unwrap();
    for n in 0..20 {
        chat.items.push(serde_json::from_value(serde_json::json!({"k": "assistant", "o": 9000 + n, "text": format!("Long answer {n}: {}", "words ".repeat(30))})).unwrap());
    }
    app.settle();
    app.cmd("scroll chat:sample-mbp/shop/1 0");
    app.settle();
    assert_eq!(mainly_hit(&mut app, "workers:sample-mbp/shop"), strip, "the strip is pinned, not scrolled");

    // normal: the Workers tile with the workers' chips, on the plain surface
    let mut app = sample("strip-normal");
    app.tap("master:sample-mbp/docs");
    assert!(has(&mut app, "Workers") && has(&mut app, "3 working"), "{:?}", texts(&mut app));
    assert!(!has(&mut app, "need you"), "{:?}", texts(&mut app));
    let normal = fill_of(&mut app, "workers:sample-mbp/docs");
    assert_ne!(normal, needs, "needs-you is tinted, normal is not");

    // offline: still tappable, the plain surface, the last known line, and the banner moves to the top of the transcript
    let mut app = sample("strip-offline");
    app.tap("master:sample-mbp/shop");
    let needs = fill_of(&mut app, "workers:sample-mbp/shop");
    app.rt.app.macs[0].net = Net::Offline;
    app.settle();
    let offline = fill_of(&mut app, "workers:sample-mbp/shop");
    assert_ne!(offline, needs, "offline is not tinted");
    let seen = drawn(&mut app);
    assert!(seen.contains("Last known:") && !seen.contains("workers need you"), "{seen}");
    assert!(seen.contains("MacBook Pro is not answering") && seen.contains("Try now"), "{seen}");
    assert!(seen.contains("Sending is off until the Mac is back"), "{seen}");
    assert!(seen.contains("Offline"), "{seen}");
    // the banner is under the strip, not over it
    let y = |app: &mut App, part: &str| texts(app).into_iter().find(|t| t.0.contains(part)).map(|t| t.2).unwrap();
    assert!(y(&mut app, "MacBook Pro is not answering") > strip[1] + strip[3], "banner under strip");
    app.tap("workers:sample-mbp/shop");
    assert_eq!(app.rt.app.nav.top(), &Screen::Master("sample-mbp".into(), "shop".into()));

    // no workers at all: "No workers yet", and it still opens Workers (for Done)
    let mut app = sample("strip-empty");
    let m = app.rt.app.macs[0].saved.masters.iter_mut().find(|m| m.id == "shop").unwrap();
    m.panes.retain(|p| p.pane == m.master_pane);
    m.done.clear();
    app.settle();
    app.tap("master:sample-mbp/shop");
    assert!(has(&mut app, "No workers yet"), "{:?}", texts(&mut app));
    let empty = fill_of(&mut app, "workers:sample-mbp/shop");
    assert_eq!(empty, normal, "empty is the plain surface");
    app.tap("workers:sample-mbp/shop");
    assert!(drawn(&mut app).contains("No workers yet. Ask the master to start one."), "{}", drawn(&mut app));
}

#[test]
fn a_waiter_next_to_the_master_does_not_stack_a_second_master_chat() {
    let mut app = sample("nav-next");
    // the master and one worker both wait
    app.rt.app.macs[0].saved.masters[0].panes[0].ask = Some(master_ask());
    app.rt.app.macs[0].saved.masters[0].panes[0].ui = "dialog".into();
    app.settle();
    app.tap("master:sample-mbp/shop");
    // the master asks: its card replaces the composer, the strip stays above it
    let seen = drawn(&mut app);
    assert!(seen.contains("Merge PR #218 now or wait for QA?") && seen.contains("2 workers need you"), "{seen}");
    assert_eq!(field(&mut app), None);
    assert!(has(&mut app, "answer:") || has(&mut app, "Merge now"), "{seen}");
    // the master and publish-build wait longest: the worker's card has a Next to the master's
    app.tap("workers:sample-mbp/shop");
    app.tap("chat:sample-mbp/shop/2");
    assert_eq!(app.rt.app.nav.depth(), 4);
    // what "Next" does: the master's chat is already under the worker's, so it goes back to it instead of pushing a copy
    app.chat(&shop(1));
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(shop(1)));
    assert_eq!(app.rt.app.nav.stack().iter().filter(|s| **s == Screen::Chat(shop(1))).count(), 1, "{:?}", app.rt.app.nav.stack());
    assert_eq!(app.rt.app.nav.depth(), 2, "{:?}", app.rt.app.nav.stack());
    // Back from there is Home
    app.tap("back");
    assert_eq!(app.rt.app.nav.top(), &Screen::Home);
}

#[test]
fn a_chat_opened_over_the_masters_chat_replaces_it_and_back_is_home() {
    let mut app = sample("nav-replace");
    app.tap("master:sample-mbp/shop");
    assert_eq!(app.rt.app.nav.depth(), 2);
    // a notification or a banner for a worker while the master's chat is open
    app.chat(&shop(4));
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(shop(4)));
    assert_eq!(app.rt.app.nav.depth(), 2, "{:?}", app.rt.app.nav.stack());
    app.tap("back");
    assert_eq!(app.rt.app.nav.top(), &Screen::Home);
}

#[test]
fn read_only_opens_the_masters_chat() {
    let mut app = sample("nav-readonly");
    app.rt.app.macs[0].upgrade = Some("mac".into());
    app.act(Action::OpenMaster("sample-mbp".into(), "shop".into()));
    assert!(matches!(app.rt.app.nav.top(), Screen::Update(_)), "{}", app.see());
    app.tap("read-only:sample-mbp");
    let seen = app.see();
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(shop(1)), "read-only opens the master's chat: {seen}");
    // the upgrade notice is at the top of its body
    assert!(drawn(&mut app).contains("is too old: you can read, not answer."), "{}", drawn(&mut app));
}

#[test]
fn a_master_that_ended_or_is_gone_says_so() {
    let mut app = sample("nav-ended");
    app.rt.app.macs[0].saved.masters[0].panes[0].proc = "dead".into();
    app.settle();
    app.tap("master:sample-mbp/shop");
    let seen = drawn(&mut app);
    assert!(seen.contains("Ended") && seen.contains("This pane has ended"), "{seen}");
    // the workers are still there to open
    assert!(!hits(&mut app, "workers:sample-mbp/shop").is_empty(), "{}", app.see());

    let mut app = sample("nav-gone");
    app.tap("master:sample-mbp/shop");
    app.rt.app.macs[0].saved.masters.retain(|m| m.id != "shop");
    app.settle();
    let seen = drawn(&mut app);
    assert!(seen.contains("Gone") && seen.contains("This pane is closed"), "{seen}");
    assert!(hits(&mut app, "workers:sample-mbp/shop").is_empty(), "no strip without the master: {}", app.see());
}

#[test]
fn ipad_three_columns_are_masters_chat_and_workers_on_the_right() {
    let mut app = sample_at("pad-masters", 1180.0, 820.0);
    app.tap("master:sample-mbp/shop");
    // the Workers button is in the chat header, left of the workers sidebar; the × is on the sidebar itself
    let workers = hits(&mut app, "workers:sample-mbp/shop");
    let button = *workers.iter().find(|r| r[0] < 1180.0 - 320.0).expect("the Workers button in the chat header");
    assert!(button[0] > 300.0, "the Workers button is in the chat column: {button:?}");
    assert!(workers.iter().any(|r| r[0] > 1180.0 - 320.0), "the × on the workers sidebar: {workers:?}");
    let f = field(&mut app).expect("a message box");
    assert!(f[0] + f[2] < 1180.0 - 320.0, "the chat column is left of the workers sidebar: {f:?}");
    assert!(!hits(&mut app, "master:").iter().any(|r| r[0] >= 300.0), "the masters stay in the left sidebar: {}", app.see());
    // the workers sidebar lists the window's workers
    let names: Vec<(String, f32)> = texts(&mut app).into_iter().filter(|t| ["publish-build", "checkout-tests", "price-api"].contains(&t.0.as_str())).map(|t| (t.0, t.1)).collect();
    assert!(names.iter().any(|(n, x)| n == "checkout-tests" && *x > 1180.0 - 320.0), "workers sidebar on the right: {names:?}");
    // the master's chat header shows the master, Mac and folder, with no strip (the sidebar is right there)
    let seen = drawn(&mut app);
    assert!(seen.contains("shop-app") && seen.contains("~/Projects/shop-app") && !seen.contains("workers need you"), "{seen}");
    // tapping another master in the sidebar shows its chat; the master's header has no strip
    app.tap("master:sample-mbp/docs");
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(Key::new("sample-mbp", "docs", 1)));
    assert!(app.rt.app.nav.stack().iter().all(|s| !matches!(s, Screen::Master(..))), "no Master screen in the stack: {:?}", app.rt.app.nav.stack());
    let seen = drawn(&mut app);
    assert!(seen.contains("docs-site") && seen.contains("~/Projects") && !seen.contains("workers need you"), "{seen}");
    assert!(texts(&mut app).iter().any(|t| t.0 == "api-pages" && t.1 > 1180.0 - 320.0), "the workers column follows the chat's window");
    // the Workers button puts the sidebar away; the chat takes the room
    let before = field(&mut app).expect("a message box");
    let now = hits(&mut app, "workers:sample-mbp/docs");
    let button = *now.iter().find(|r| r[0] < 1180.0 - 320.0).expect("the Workers button in the chat header");
    app.cmd(&format!("tap {} {}", button[0] + 10.0, button[1] + 10.0));
    app.settle();
    assert!(!app.rt.app.workers_open);
    assert!(!texts(&mut app).iter().any(|t| t.0 == "api-pages" && t.1 > 1180.0 - 320.0), "workers sidebar hidden");
    let after = field(&mut app).expect("a message box");
    assert!(after[2] > before[2] || after[0] < before[0], "the chat widened: {before:?} -> {after:?}");
    // and back
    app.tap("workers:sample-mbp/docs");
    assert!(app.rt.app.workers_open);
}

#[test]
fn ipad_tapping_the_master_card_loads_its_chat_and_brings_it_back_from_a_worker() {
    let mut app = sample_at("pad-master-tap", 1180.0, 820.0);
    app.tap("master:sample-mbp/shop");
    app.until("the master's chat loads", |a| drawn(a).contains("Where does each worker stand?"));
    assert!(field(&mut app).is_some(), "the master's message box is there");
    // a worker card opens the worker beside the list
    app.tap("chat:sample-mbp/shop/4");
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(shop(4)));
    // tapping the master card again brings the master's chat back, with its transcript
    app.tap("master:sample-mbp/shop");
    let seen = app.see();
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(shop(1)), "{seen}");
    assert!(drawn(&mut app).contains("Where does each worker stand?"), "{}", drawn(&mut app));
    assert!(field(&mut app).is_some());
}

#[test]
fn ipad_the_workers_button_turns_orange_when_its_sidebar_is_closed_and_a_worker_waits() {
    let mut app = sample_at("pad-hot", 1180.0, 820.0);
    app.tap("master:sample-mbp/shop");
    let open = fill_of(&mut app, "workers:sample-mbp/shop");
    assert!(app.see().contains("Workers, 2 need you"), "badge: {}", app.see());
    app.tap("workers:sample-mbp/shop");
    assert!(!app.rt.app.workers_open);
    let closed_hot = fill_of(&mut app, "workers:sample-mbp/shop");
    assert_ne!(closed_hot, open, "closed with workers waiting: tinted");
    // no worker waits: closing it keeps it plain
    for p in &mut app.rt.app.macs[0].saved.masters[0].panes {
        p.ask = None;
    }
    app.settle();
    app.tap("workers:sample-mbp/shop");
    app.tap("workers:sample-mbp/shop");
    let closed_quiet = fill_of(&mut app, "workers:sample-mbp/shop");
    assert_ne!(closed_quiet, closed_hot, "no one waiting: not tinted");
    app.tap("workers:sample-mbp/shop");
    assert_eq!(fill_of(&mut app, "workers:sample-mbp/shop"), open, "open: plain");
}

#[test]
fn ipad_two_columns_keep_the_master_list_in_the_sidebar_overlay() {
    let mut app = sample_at("pad-two", 900.0, 800.0);
    assert!(hits(&mut app, "master:").is_empty(), "the masters start hidden");
    assert!(!hits(&mut app, "sidebar").is_empty(), "the sidebar button is on the chat header");
    // the chat is left of the workers sidebar (locked until opened)
    assert!(hits(&mut app, "unlock:").iter().all(|r| r[0] < 900.0 - 320.0), "{}", app.see());
    // the sidebar button opens the masters over the columns
    app.tap("sidebar");
    assert!(hits(&mut app, "master:").iter().all(|r| r[0] + r[2] <= 320.0), "{}", app.see());
    app.tap("master:sample-mbp/docs");
    assert!(hits(&mut app, "master:").is_empty(), "picking one puts the overlay away");
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(Key::new("sample-mbp", "docs", 1)));
    let f = field(&mut app).expect("a message box");
    assert!(f[0] + f[2] < 900.0 - 320.0, "chat left, workers right: {f:?}");
    // the Workers button closes the sidebar and the chat takes the width
    app.tap("workers:sample-mbp/docs");
    let wide = field(&mut app).expect("a message box");
    assert!(wide[0] + wide[2] > 900.0 - 320.0, "chat full width: {wide:?}");
    assert!(texts(&mut app).iter().all(|t| t.0 != "api-pages"), "workers sidebar hidden");
    // a worker card in the sidebar opens its chat beside it
    app.tap("workers:sample-mbp/docs");
    app.tap("chat:sample-mbp/docs/2");
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(Key::new("sample-mbp", "docs", 2)));
    assert!(drawn(&mut app).contains("api-pages"), "{}", drawn(&mut app));
    // the × on the Workers column closes the sidebar too
    let all = hits(&mut app, "workers:sample-mbp/docs");
    let close = *all.iter().max_by(|a, b| a[0].total_cmp(&b[0])).expect("the × on the right");
    app.cmd(&format!("tap {} {}", close[0] + close[2] / 2.0, close[1] + close[3] / 2.0));
    app.settle();
    assert!(!app.rt.app.workers_open, "the × on the Workers column closes it");
}

#[test]
fn a_worker_card_in_the_tablet_workers_sidebar_opens_its_chat_beside_it() {
    let mut app = sample_at("pad-worker", 1180.0, 820.0);
    app.tap("master:sample-mbp/shop");
    app.tap("chat:sample-mbp/shop/4");
    assert_eq!(app.rt.app.nav.top(), &Screen::Chat(shop(4)));
    let seen = drawn(&mut app);
    assert!(seen.contains("checkout-tests") && seen.contains("Working · shop-app · MacBook Pro"), "{seen}");
    // the Workers sidebar stays beside it
    assert!(texts(&mut app).iter().any(|t| t.0 == "price-api" && t.1 > 1180.0 - 320.0), "{}", seen);
}

#[test]
fn the_workers_screen_header_and_done_match_the_design() {
    let mut app = sample("workers-head");
    app.tap("master:sample-mbp/shop");
    app.tap("workers:sample-mbp/shop");
    let seen = drawn(&mut app);
    for part in ["Workers", "shop-app · MacBook Pro", "Live", "DONE", "icon-export"] {
        assert!(seen.contains(part), "no {part:?}: {seen}");
    }
    // the Done worker opens over Workers; Back returns to Workers
    app.tap("done:sample-mbp/shop/icon-export");
    assert_eq!(app.rt.app.nav.top(), &Screen::Done("sample-mbp".into(), "shop".into(), "icon-export".into()));
    app.tap("back");
    assert_eq!(app.rt.app.nav.top(), &Screen::Master("sample-mbp".into(), "shop".into()));
}

#[test]
fn the_workers_tab_keeps_its_columns_on_a_tablet() {
    // Open items and Settings stay lists with what was picked beside them
    for (name, w) in [("pad-items", 1180.0), ("pad-two-items", 900.0)] {
        let mut app = sample_at(name, w, 820.0);
        app.act(Action::Tab(Tab::Items));
        assert!(!hits(&mut app, "item:sample-mbp/shop/i1").is_empty(), "{}", app.see());
        app.act(Action::Tab(Tab::Masters));
        assert!(field(&mut app).is_some() || !hits(&mut app, "unlock:").is_empty(), "Masters comes back as chat + workers: {}", app.see());
        let workers = texts(&mut app).into_iter().filter(|t| t.0 == "Workers").count();
        assert!(workers >= 1, "the Workers column is back: {:?}", texts(&mut app));
    }
}
