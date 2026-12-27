//! Each master of the list is a card with its question, its latest answer and its workers.
mod common;
use common::{start_sized, App};
use ma_mobile::model::Pane;
use ma_mobile::{Key, Net, Screen};
use rustcanvas::{DrawCmd, Phase};

const PHONE: (f32, f32) = (393.0, 852.0);
/// Above the tabs of an iPhone 15.
const PHONE_FOLD: f32 = 852.0 - 34.0 - 56.0;

fn texts(app: &mut App) -> Vec<(String, f32, f32)> {
    app.rt.frame().cmds.into_iter().filter_map(|c| match c { DrawCmd::Text { text, x, y, .. } => Some((text, x, y)), _ => None }).collect()
}

fn at(app: &mut App, part: &str) -> (f32, f32) {
    let t = texts(app);
    t.iter().find(|x| x.0.contains(part)).map(|x| (x.1, x.2)).unwrap_or_else(|| panic!("no {part}: {t:?}"))
}

fn has(app: &mut App, part: &str) -> bool {
    texts(app).iter().any(|x| x.0.contains(part))
}

/// The demo cut down to one Mac with two masters of five and seven workers, as on the person's Mac, all working.
fn two_busy(name: &str, w: f32, h: f32) -> App {
    let mut app = start_sized(name, w, h);
    app.tap("sample");
    let macs = &mut app.rt.app.macs;
    macs.truncate(1);
    let masters = &mut macs[0].saved.masters;
    masters.truncate(2);
    for (i, (m, n)) in masters.iter_mut().zip([5u64, 7]).enumerate() {
        let worker = |k: u64| Pane { pane: k + 2, name: format!("job-{i}-{k}"), proc: "alive".into(), ui: "busy".into(), line: format!("Step {i}.{k} running"), since_ms: Some(k * 60_000), ..Pane::default() };
        m.panes.retain(|p| p.pane == 1);
        m.panes.extend((0..n).map(worker));
    }
    app.settle();
    app
}

#[test]
fn two_masters_show_every_worker_without_opening_one() {
    let mut app = two_busy("cards-two", PHONE.0, PHONE.1);
    for (i, n) in [(0, 5), (1, 7)] {
        for k in 0..n {
            for part in [format!("job-{i}-{k}"), format!("Step {i}.{k} running")] {
                let y = at(&mut app, &part).1;
                assert!(y < PHONE_FOLD, "{part} at {y}");
            }
        }
    }
    // the masters' own: state, answer, open items
    for part in ["Working", "Two wait for you", "Three workers are on the docs", "3 open items", "1 open item"] {
        assert!(at(&mut app, part).1 < PHONE_FOLD, "{part}");
    }
}

#[test]
fn a_card_says_how_much_of_the_session_is_used_or_that_it_is_not_known() {
    let mut app = start_sized("cards-usage", PHONE.0, PHONE.1);
    app.tap("sample");
    // shop and docs have numbers; levels' account has none to give
    app.until("the numbers", |a| has(a, "86% used") && has(a, "23% used"));
    assert!(has(&mut app, "usage –"), "{:?}", texts(&mut app));
}

#[test]
fn past_seven_workers_the_rest_are_counted() {
    let mut app = two_busy("cards-more", PHONE.0, PHONE.1);
    let panes = &mut app.rt.app.macs[0].saved.masters[0].panes;
    let last = panes.last().unwrap().clone();
    panes.extend((1..=5).map(|k| Pane { pane: last.pane + k, name: format!("extra-{k}"), ..last.clone() }));
    app.settle();
    assert!(has(&mut app, "+4 more · 4 working"), "{:?}", texts(&mut app));
    assert!(has(&mut app, "extra-1") && !has(&mut app, "extra-2"), "{:?}", texts(&mut app));
}

#[test]
fn a_card_spells_out_what_it_waits_for_and_opens_it() {
    for (name, w, h) in [("phone", PHONE.0, PHONE.1), ("tablet", 1180.0, 820.0)] {
        let mut app = start_sized(&format!("cards-asks-{name}"), w, h);
        app.tap("sample");
        // the card's question, above the list that gathers them all
        let question = at(&mut app, "Edit db/migrations").1;
        assert!(question < at(&mut app, "docs-site").1, "{name}: not on shop's card");
        assert!(has(&mut app, "Needs you"), "{name}");
        assert!(app.see().contains("Answer schema-migrate: Edit"), "{name}: {}", app.see());
        app.tap("chat:sample-mbp/shop/3");
        assert_eq!(app.rt.app.open_chat(), Some(&Key::new("sample-mbp", "shop", 3)), "{name}");
    }
}

#[test]
fn a_worker_row_opens_the_worker_and_the_card_opens_the_master() {
    let mut app = two_busy("cards-taps", PHONE.0, PHONE.1);
    app.tap("chat:sample-mbp/shop/4");
    assert_eq!(app.rt.app.open_chat(), Some(&Key::new("sample-mbp", "shop", 4)));
    let mut app = two_busy("cards-taps-master", PHONE.0, PHONE.1);
    app.tap("master:sample-mbp/shop");
    assert_eq!(app.rt.app.nav.top(), &Screen::Master("sample-mbp".into(), "shop".into()));
}

#[test]
fn a_card_makes_up_no_answer() {
    let mut app = two_busy("cards-unsaid", PHONE.0, PHONE.1);
    let m = &mut app.rt.app.macs[0].saved.masters;
    // an older Mac: between turns the line is the answer, in a turn it is only what is being done
    m[0].panes[0].said = None;
    m[1].panes[0].said = None;
    m[1].panes[0].ui = "idle".into();
    m[1].panes[0].line = String::new();
    app.settle();
    assert!(has(&mut app, "Waiting for 2 workers before merging"), "{:?}", texts(&mut app));
    assert!(!has(&mut app, "Two wait for you"));
    assert!(has(&mut app, "No answer to show yet"), "{:?}", texts(&mut app));
    app.rt.app.macs[0].net = Net::Offline;
    app.settle();
    assert!(has(&mut app, "Offline, last known"), "{:?}", texts(&mut app));
}

#[test]
fn a_redraw_of_the_list_under_a_finger_lays_no_text_out_again() {
    let mut app = two_busy("cards-scroll", PHONE.0, PHONE.1);
    let (shaped, cut) = (ma_mobile::texts_laid(), ma_mobile::lines_cut());
    assert!(shaped > 0 && cut > 50, "the cards were laid out: {shaped} {cut}");
    let mut y = 500.0;
    app.rt.touch(1, Phase::Down, 200.0, y);
    for _ in 0..30 {
        y -= 8.0;
        app.rt.touch(1, Phase::Move, 200.0, y);
        app.rt.scene();
    }
    app.rt.touch(1, Phase::Up, 200.0, y);
    assert_eq!((ma_mobile::texts_laid() - shaped, ma_mobile::lines_cut() - cut), (0, 0));
}

#[test]
fn a_narrow_sidebar_gives_a_worker_two_lines() {
    let mut app = two_busy("cards-side", 1180.0, 820.0);
    for master in ["shop-app", "docs-site"] {
        assert!(texts(&mut app).iter().any(|t| t.0 == master && t.1 < 300.0), "{master} is cut: {:?}", texts(&mut app));
    }
    let (name, doing) = (at(&mut app, "job-0-0"), at(&mut app, "Step 0.0 running"));
    assert!(name.0 < 300.0 && (doing.0 - name.0).abs() < 1.0 && doing.1 > name.1, "{name:?} {doing:?}");
    let mut app = two_busy("cards-phone-row", PHONE.0, PHONE.1);
    let (name, doing) = (at(&mut app, "job-0-0"), at(&mut app, "Step 0.0 running"));
    assert!(doing.0 > name.0 && (doing.1 - name.1).abs() < 2.0, "{name:?} {doing:?}");
}
