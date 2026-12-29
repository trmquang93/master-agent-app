//! The sample data: every feature works with no Mac, and the rules of answering hold.
mod common;
use common::{start, start_sized, App};
use ma_mobile::{Action, Fail, Key, Screen, Tab};

fn sample(name: &str) -> App {
    let mut app = start(name);
    app.tap("sample");
    app
}

fn shop(pane: u64) -> Key {
    Key::new("sample-mbp", "shop", pane)
}

#[test]
fn an_answer_after_face_id_is_sent() {
    let mut app = sample("answer");
    app.chat(&shop(2));
    assert!(app.ask_of(&shop(2)).is_some());
    app.answer(&shop(2), 0);
    assert_eq!(app.ask_of(&shop(2)), None, "{}", app.see());
}

#[test]
fn without_face_id_nothing_is_read_answered_or_sent() {
    let mut app = sample("face");
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.chat(&shop(2));
    let seen = app.see();
    assert!(seen.contains("unlock:") && !seen.contains("answer:") && !seen.contains("\"send\"") && !seen.contains("firebase deploy"), "{seen}");
    // a tap drawn earlier, or made up, changes nothing either
    let ask = app.ask_of(&shop(2)).unwrap();
    app.act(Action::Answer(0, ask.clone()));
    app.act(Action::Key("Esc".into(), Some(ask)));
    assert!(app.ask_of(&shop(2)).is_some(), "an answer went out without Face ID");
    app.rt.app.drafts.insert(shop(2), "hello".into());
    app.act(Action::Send);
    assert_eq!(app.rt.app.drafts.get(&shop(2)).map(String::as_str), Some("hello"), "a message went out without Face ID");

    app.cmd("plugin biometric set {}");
    app.tap("unlock:sample-mbp/shop/2");
    app.answer(&shop(2), 0);
    assert_eq!(app.ask_of(&shop(2)), None, "{}", app.see());
}

#[test]
fn an_open_session_asks_once() {
    let mut app = sample("once");
    app.chat(&shop(2));
    // opened: answering takes no second check
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.answer(&shop(2), 0);
    assert_eq!(app.ask_of(&shop(2)), None, "{}", app.see());
}

#[test]
fn a_session_left_and_opened_again_asks_only_after_the_time() {
    let mut app = sample("left");
    app.act(Action::OpenMaster("sample-mbp".into(), "shop".into()));
    app.chat(&shop(2));
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.act(Action::Back);
    assert!(!app.see().contains("unlock:"), "the master was open all along: {}", app.see());
    app.chat(&shop(2));
    assert!(!app.see().contains("unlock:"), "no second check within the time: {}", app.see());
    app.act(Action::Back);
    app.wait(301);
    app.chat(&shop(2));
    assert!(app.see().contains("unlock:"), "{}", app.see());
}

#[test]
fn coming_back_from_the_background_after_the_time_asks_again() {
    let mut app = sample("background");
    app.chat(&shop(2));
    // the prompt itself makes the app inactive and active again: that is no return from the background
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.cmd("plugin lifecycle Foreground");
    assert!(!app.see().contains("unlock:"), "{}", app.see());
    app.cmd("plugin lifecycle Background");
    app.wait(301);
    app.cmd("plugin lifecycle Foreground");
    assert!(app.see().contains("unlock:") && !app.see().contains("answer:"), "{}", app.see());
}

#[test]
fn the_check_at_the_return_covers_the_sessions_opened_next() {
    // a paired Mac is what makes the return ask; the demo's stand-in is enough for it
    let mut app = sample("tap");
    app.cmd("plugin lifecycle Background");
    app.wait(301);
    app.cmd("plugin lifecycle Foreground");
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.chat(&shop(2));
    assert!(!app.see().contains("unlock:"), "{}", app.see());
    app.chat(&shop(4));
    assert!(!app.see().contains("unlock:"), "{}", app.see());
}

#[test]
fn stop_is_there_while_the_agent_works_and_interrupts_it_once() {
    let mut app = sample("stop");
    app.chat(&shop(4));
    let seen = app.see();
    assert!(seen.contains("stop:sample-mbp/shop/4") && !seen.contains("\"Tab\"") && !seen.contains("key:"), "{seen}");
    app.tap("stop:sample-mbp/shop/4");
    assert!(app.rt.app.pane(&shop(4)).is_some_and(|(_, _, p)| !p.busy()), "{}", app.see());
    assert!(!app.see().contains("stop:"), "nothing to stop when idle: {}", app.see());
}

#[test]
fn stop_never_reaches_a_waiting_question() {
    let mut app = sample("stop-ask");
    app.chat(&shop(2));
    let ask = app.ask_of(&shop(2));
    assert!(!app.see().contains("stop:"), "{}", app.see());
    // a tap drawn before the question came up
    app.act(Action::Stop(shop(2)));
    assert_eq!(app.ask_of(&shop(2)), ask);
}

#[test]
fn a_table_has_cells_and_swipes_sideways_on_its_own() {
    let mut app = sample("table");
    app.chat(&shop(1));
    let seen = app.see();
    assert!(seen.contains("\"label\":\"Worker\"") && seen.contains("rounding") && !seen.contains("---") && !seen.contains('|'), "{seen}");
    let area = |app: &mut App, prefix: &str| -> (f32, f32, f32, f32) {
        let d: serde_json::Value = serde_json::from_str(&app.see()).unwrap();
        let s = d["nodes"].as_array().expect("nodes").iter().find(|s| s["id"].as_str().is_some_and(|i| i.starts_with(prefix))).unwrap_or_else(|| panic!("no {prefix}: {d}")).clone();
        let n = |k: &str| s[k].as_f64().unwrap_or(0.0) as f32;
        let r = &s["rect"];
        (n("offset"), n("max_offset"), r[0].as_f64().unwrap() as f32 + 150.0, r[1].as_f64().unwrap() as f32 + 60.0)
    };
    let (_, max, x, y) = area(&mut app, "table:");
    assert!(max > 0.0, "the sample table is wider than a phone");
    let chat = area(&mut app, "chat:").0;
    app.cmd(&format!("drag {x} {y} {} {y}", x - 120.0));
    assert!(area(&mut app, "table:").0 > 0.0, "{}", app.see());
    assert_eq!(area(&mut app, "chat:").0, chat);
}

#[test]
fn open_items_are_counted_by_the_kinds_items_json_holds() {
    let mut app = sample("items");
    let file: serde_json::Value = serde_json::from_str(include_str!("fixtures/items.json")).unwrap();
    for master in app.rt.app.macs.iter_mut().flat_map(|m| &mut m.saved.masters) {
        master.items.clear();
    }
    app.rt.app.macs[0].saved.masters[0].items = serde_json::from_value(file["items"].clone()).unwrap();
    app.act(Action::Tab(Tab::Items));
    let seen = app.see();
    for row in ["payment pull request", "Android release", "yearly plan", "old screenshots", "about the listing"] {
        assert!(seen.contains(row), "{row}: {seen}");
    }
    let drawn: Vec<String> = app.rt.frame().cmds.into_iter().filter_map(|c| match c {
        rustcanvas::DrawCmd::Text { text, .. } => Some(text),
        _ => None,
    }).collect();
    for (heading, n) in [("ASKS YOU", "1"), ("WAITING", "3"), ("LATER", "1")] {
        let at = drawn.iter().position(|t| t == heading).unwrap_or_else(|| panic!("no {heading}: {drawn:?}"));
        assert_eq!(drawn[at + 1], n, "{heading}: {drawn:?}");
    }
}

#[test]
fn an_open_item_is_read_whole_and_asked_about_without_sending() {
    let mut app = sample("item");
    app.act(Action::Tab(Tab::Items));
    app.tap("item:sample-mbp/shop/i1");
    let seen = app.see();
    assert!(seen.contains("translated.") && seen.contains("Send to master") && seen.contains("Asks you"), "{seen}");
    app.tap("ask-master:sample-mbp/shop/i1");
    let seen = app.see();
    assert!(!seen.contains("unlock:") && seen.contains("\"focused\":true"), "{seen}");
    assert_eq!(app.rt.app.drafts.get(&shop(1)).map(String::as_str), Some("i1 "));
    app.cmd("type what is the cost?");
    assert_eq!(app.rt.app.drafts.get(&shop(1)).map(String::as_str), Some("i1 what is the cost?"), "nothing is sent, the cursor is after the id");

    // the draft stays; asking again adds nothing, another item adds its id
    app.act(Action::Back);
    app.tap("ask-master:sample-mbp/shop/i1");
    app.act(Action::Back);
    app.act(Action::Back);
    app.tap("item:sample-mbp/shop/i2");
    app.tap("ask-master:sample-mbp/shop/i2");
    assert_eq!(app.rt.app.drafts.get(&shop(1)).map(String::as_str), Some("i1 what is the cost? i2 "));
}

#[test]
fn send_to_master_still_takes_face_id() {
    let mut app = sample("item-face");
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.act(Action::Tab(Tab::Items));
    app.tap("item:sample-mbp/shop/i1");
    app.tap("ask-master:sample-mbp/shop/i1");
    let seen = app.see();
    assert!(seen.contains("unlock:") && !seen.contains("\"focused\":true") && !seen.contains("\"send\""), "{seen}");
}

#[test]
fn a_swipe_on_the_slash_list_never_moves_the_chat() {
    let mut app = sample("slash-scroll");
    app.chat(&shop(4));
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type /");
    let area = |app: &mut App, prefix: &str| -> (f32, f32, f32) {
        let d: serde_json::Value = serde_json::from_str(&app.see()).unwrap();
        let s = d["nodes"].as_array().unwrap().iter().find(|s| s["id"].as_str().is_some_and(|i| i.starts_with(prefix))).unwrap_or_else(|| panic!("no {prefix}: {d}")).clone();
        let r = &s["rect"];
        (s["offset"].as_f64().unwrap_or(0.0) as f32, r[1].as_f64().unwrap() as f32, r[3].as_f64().unwrap() as f32)
    };
    let (_, top, h) = area(&mut app, "slash");
    let chat = area(&mut app, "chat:").0;
    let (low, high) = (top + h - 20.0, top + 20.0);
    // at the list's top end, then through it, then at its bottom end
    app.cmd(&format!("drag 150 {high} 150 {low}"));
    assert_eq!(area(&mut app, "chat:").0, chat);
    app.cmd(&format!("drag 150 {low} 150 {high}"));
    assert!(area(&mut app, "slash").0 > 0.0, "the list scrolls");
    for _ in 0..6 {
        app.cmd(&format!("drag 150 {low} 150 {high}"));
    }
    assert_eq!(area(&mut app, "chat:").0, chat);
}

#[test]
fn a_link_of_an_answer_is_its_label_and_opens_the_picture() {
    let mut app = sample("linked");
    app.chat(&Key::new("sample-mini", "api", 1));
    let seen = app.see();
    assert!(seen.contains("checkout-preview.png") && seen.contains("notes.md") && !seen.contains("](") && !seen.contains("qa/notes.md"), "{seen}");
    assert!(seen.contains("Open the picture") && !seen.contains("link:qa/notes.md"), "what the phone cannot open is only its label: {seen}");
    app.tap("link:qa/checkout-preview.png");
    assert!(app.rt.app.viewer.is_some(), "{}", app.see());
    app.tap("close-pic");
    assert!(app.rt.app.viewer.is_none());
}

#[test]
fn a_picture_shows_in_the_chat_and_opens_full_screen() {
    let mut app = sample("picture");
    app.chat(&shop(2));
    let name = app.rt.app.pictures.iter().find(|(_, s)| s.0 == 780).map(|(n, _)| n.clone()).expect("the sample's picture");
    let seen = app.see();
    assert!(seen.contains("Open the picture") && !seen.contains("[image]"), "{seen}");
    app.act(Action::ViewPic(name.clone()));
    let seen = app.see();
    assert!(seen.contains("close-pic") && !seen.contains("answer:") && !seen.contains("\"send\""), "nothing under it is touched: {seen}");
    let zoom = |app: &App| app.rt.app.viewer.as_ref().map(|v| v.zoom);
    app.cmd("tap 100 400");
    assert_eq!(zoom(&app), Some(2.5));
    app.cmd("drag 300 400 100 400");
    assert!(app.rt.app.viewer.as_ref().is_some_and(|v| v.pan.0 < 0.0), "a drag looks around: {:?}", app.rt.app.viewer);
    app.cmd("tap 100 400");
    assert_eq!(zoom(&app), Some(1.0));
    app.cmd("pinch 196 420 2");
    assert!(zoom(&app).is_some_and(|z| z > 1.5), "{:?}", app.rt.app.viewer);
    app.tap("close-pic");
    assert!(app.rt.app.viewer.is_none() && app.see().contains("answer:"), "{}", app.see());

    // it does not stay up over a locked app
    app.act(Action::ViewPic(name));
    app.cmd("plugin lifecycle Background");
    assert!(app.rt.app.viewer.is_none());
}

#[test]
fn a_photo_sent_from_the_phone_shows_and_a_missing_one_says_so() {
    let mut app = sample("sent-photo");
    app.chat(&shop(3));
    app.answer(&shop(3), 1);
    app.chat(&shop(6));
    let before = app.rt.app.pictures.len();
    app.tap("add");
    app.tap("photo");
    app.tap("send");
    app.until("the photo is in the chat", |a| a.rt.app.pictures.len() == before + 1 && a.rt.app.pictures.values().any(|s| *s == (8, 6)));
    assert!(app.see().contains("Open the picture"), "{}", app.see());

    // a view-only phone, or one over the limit of a feed, gets the words only
    let chat = app.rt.app.chats.get_mut(&shop(6)).unwrap();
    for e in &mut chat.items {
        e.pic = serde_json::Value::Null;
    }
    app.cmd("plugin lifecycle Foreground");
    let seen = app.see();
    assert!(seen.contains("Picture not sent to this phone") && !seen.contains("Open the picture"), "{seen}");
    assert!(!app.rt.app.pictures.values().any(|s| *s == (8, 6)), "and the canvas lets the picture go");
}

#[test]
fn return_makes_a_new_line() {
    let mut app = sample("newline");
    app.chat(&shop(4));
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type one");
    app.cmd("key Enter");
    app.cmd("type two");
    assert_eq!(app.rt.app.drafts.get(&shop(4)).map(String::as_str), Some("one\ntwo"));
}

#[test]
fn a_slash_opens_the_list_over_the_box_and_letters_filter_it() {
    let mut app = sample("slash");
    app.chat(&shop(4));
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type /");
    let seen = app.see();
    assert!(seen.contains("pick:") && seen.contains("/compact") && seen.contains("/clear"), "{seen}");
    app.cmd("type rvw");
    let seen = app.see();
    assert!(seen.contains("/review") && seen.contains("/security-review") && !seen.contains("/clear"), "{seen}");
    // a space after the command closes it
    app.rt.app.drafts.insert(shop(4), "/re".into());
    app.cmd("type  now");
    assert!(app.rt.app.slash.is_none() && !app.see().contains("pick:"), "{}", app.see());
}

#[test]
fn deleting_the_slash_closes_the_list() {
    let mut app = sample("slash-delete");
    app.chat(&shop(4));
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type /");
    assert!(app.rt.app.slash.is_some());
    app.cmd("key Backspace");
    assert!(app.rt.app.slash.is_none(), "{:?}", app.rt.app.drafts.get(&shop(4)));
}

#[test]
fn the_slash_key_keeps_what_was_typed_for_after_the_command() {
    let mut app = sample("slash-held");
    app.chat(&shop(4));
    app.rt.app.drafts.insert(shop(4), "the tax step".into());
    app.tap("add");
    app.tap("commands");
    assert_eq!(app.rt.app.drafts.get(&shop(4)).map(String::as_str), Some("/"));
    let all = app.rt.app.slash.as_ref().unwrap();
    let n = all.all.iter().position(|c| c.name == "/review").unwrap();
    app.act(Action::Pick(n));
    assert_eq!(app.rt.app.drafts.get(&shop(4)).map(String::as_str), Some("/review the tax step"));
    assert!(app.rt.app.slash.is_none());
}

#[test]
fn a_question_that_changed_is_refused_and_said() {
    let mut app = sample("changed");
    app.chat(&shop(3));
    let first = app.ask_of(&shop(3)).unwrap();
    app.answer(&shop(3), 0);
    let second = app.ask_of(&shop(3)).expect("the new question stays open");
    assert_ne!(first, second);
    assert!(app.see().contains("The question changed"), "{}", app.see());
    app.answer(&shop(3), 0);
    assert_eq!(app.ask_of(&shop(3)), None);
    assert!(!app.rt.app.chats[&shop(3)].stale, "the warning stays after the new question was answered");
}

#[test]
fn a_message_is_typed_sent_and_answered() {
    let mut app = sample("send");
    app.chat(&shop(4));
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type Chạy lại test nhé");
    assert_eq!(app.rt.app.drafts.get(&shop(4)).map(String::as_str), Some("Chạy lại test nhé"));
    app.tap("send");
    assert!(!app.rt.app.drafts.contains_key(&shop(4)), "the draft stays until the Mac took it");
    assert!(app.see().contains("Chạy lại test nhé"));
}

#[test]
fn a_long_press_on_what_is_shown_selects_it_and_presses_nothing() {
    use rustcanvas::Phase;
    let mut app = sample("select-text");
    app.rt.set_native_text(true);
    app.act(Action::OpenMaster("sample-mbp".into(), "shop".into()));
    app.rt.scene();
    // a worker's card: a tap opens it, a long press selects its words
    let nodes = app.rt.frame().nodes;
    let card = nodes.iter().find(|n| n.label.as_deref().is_some_and(|l| l.starts_with("publish-build needs you"))).expect("the card").rect;
    let (x, y) = (card.x + card.w / 2.0, card.y + card.h / 2.0);
    let now = app.rt.clock.now() + 10_000;
    app.rt.clock.set(now);
    app.rt.scene();
    app.rt.pointer(Phase::Down, x, y);
    app.rt.clock.set(now + 600);
    app.rt.scene();
    app.rt.pointer(Phase::Up, x, y);
    app.rt.scene();
    let text = app.rt.native_text().expect("its text is handed to the text view");
    let said: String = text.runs.iter().map(|r| format!("{}{}", r.join, r.text)).collect();
    assert!(said.contains("publish-build") && said.contains("Deploy the web build to hosting"), "{said}");
    assert!(app.see().contains("publish-build needs you"), "the card was opened");
}

#[test]
fn the_message_box_is_a_platform_text_view() {
    let mut app = sample("native-composer");
    app.rt.set_native_fields(true);
    app.chat(&shop(4));
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type Chạy lại test");
    let field = |app: &mut App| {
        app.rt.scene();
        app.rt.native_fields().first().cloned()
    };
    let f = field(&mut app).expect("the composer");
    assert_eq!(f.text, "Chạy lại test");
    assert!(f.multiline && f.interactive);
    // the whole box is the field's, so a long press or a cursor drag beside the line is too
    assert!(f.rect.h >= 50.0 && f.rect.h == 2.0 * f.pad_y + f.line_h, "{f:?}");
    // suggestions and autocorrect, but nothing that rewrites a flag such as --force
    assert!(f.traits.autocorrect && !f.traits.smart_punctuation);
    // a command name is taken as typed; its arguments are prose again
    app.rt.app.drafts.insert(shop(4), "/comp".into());
    assert_eq!(field(&mut app).unwrap().traits, rustcanvas::InputTraits::PLAIN);
    app.rt.app.drafts.insert(shop(4), "/compact keep the plan".into());
    assert!(field(&mut app).unwrap().traits.autocorrect);
    // a line break makes one more line, not two
    app.rt.app.drafts.insert(shop(4), "one\n".into());
    let f = field(&mut app).unwrap();
    assert_eq!(f.rect.h, 2.0 * f.line_h + 29.0);
    // under a sheet the canvas draws it, so no view floats above the sheet
    app.tap("add");
    assert_eq!(field(&mut app), None);
}

#[test]
fn slash_commands_fill_the_composer() {
    let mut app = sample("commands");
    app.chat(&shop(4));
    app.tap("add");
    app.tap("commands");
    app.tap("pick:0");
    assert!(app.rt.app.drafts.get(&shop(4)).is_some_and(|d| d.starts_with('/')), "{:?}", app.rt.app.drafts.get(&shop(4)));
}

#[test]
fn a_view_only_mac_offers_no_answer_and_no_composer() {
    let mut app = sample("view");
    app.act(Action::OpenChat(Key::new("sample-studio", "infra", 1)));
    let seen = app.see();
    assert!(!seen.contains("answer:") && !seen.contains("\"send\""), "{seen}");
}

#[test]
fn every_pane_and_tab_draws_on_a_phone_and_a_tablet() {
    for (name, w, h) in [("phone", 393.0, 852.0), ("tablet", 1180.0, 820.0), ("small", 375.0, 667.0)] {
        let mut app = start_sized(&format!("draw-{name}"), w, h);
        app.tap("sample");
        let panes: Vec<Key> = app.rt.app.macs.iter().flat_map(|m| m.saved.masters.iter().flat_map(move |x| x.panes.iter().map(move |p| Key::new(&m.saved.id, &x.id, p.pane)))).collect();
        assert!(panes.len() > 10);
        for key in &panes {
            app.act(Action::OpenMaster(key.mac.clone(), key.master.clone()));
            app.chat(key);
            app.act(Action::Back);
            app.act(Action::Back);
        }
        for tab in [Tab::Items, Tab::Settings, Tab::Masters] {
            app.act(Action::Tab(tab));
        }
        app.act(Action::LeaveSample);
        assert!(app.rt.app.macs.is_empty());
        assert!(app.see().contains("Set up your Mac first"), "{}", app.see());
    }
}

#[test]
fn the_demo_code_opens_the_demo_on_a_new_install() {
    let mut app = start("demoqr");
    app.cmd("plugin qr set {\"text\":\"masteragent://demo\"}");
    app.tap("pair");
    assert!(app.rt.app.sample_on(), "{}", app.see());
    assert!(app.see().contains("Demo"), "{}", app.see());
    assert!(app.rt.app.push_keys().is_empty());
    app.act(Action::LeaveSample);
    assert!(app.rt.app.macs.is_empty(), "{}", app.see());
}

#[test]
fn only_the_exact_demo_code_opens_the_demo() {
    let mut app = start("nearly");
    app.cmd("plugin qr set {\"text\":\"masteragent://demo/other\"}");
    app.tap("pair");
    let seen = app.see();
    assert!(!app.rt.app.sample_on(), "{seen}");
    assert_eq!(app.rt.app.nav.top(), &Screen::PairFail(Fail::NotOurs), "{seen}");
}

#[test]
fn a_code_from_somewhere_else_pairs_nothing() {
    let mut app = start("foreign");
    app.cmd("plugin qr set {\"text\":\"https://example.com/\"}");
    app.tap("pair");
    let seen = app.see();
    assert_eq!(app.rt.app.nav.top(), &Screen::PairFail(Fail::NotOurs), "{seen}");
    assert!(app.rt.app.macs.is_empty());
}

#[test]
fn a_long_command_is_shown_whole_in_the_question() {
    let mut app = sample("whole");
    app.chat(&shop(2));
    let seen = app.see();
    // the command wraps onto a second line: its last words are on screen
    for word in ["npm", "firebase", "deploy", "--only", "hosting"] {
        assert!(seen.contains(word), "{word} is missing: {seen}");
    }
}

/// In a git worktree claude asks about the repository: the card's header must not say "folder" over that.
#[test]
fn the_trust_card_is_headed_with_what_claude_asks_about() {
    for (title, head) in [("Trust this repository?", "Trust this repository?"), ("Trust this folder?", "Trust this folder?"), ("Do you trust the files in this folder?", "Trust this folder?")] {
        let mut app = sample("trust-head");
        for p in app.rt.app.macs.iter_mut().flat_map(|m| &mut m.saved.masters).flat_map(|m| &mut m.panes) {
            if let Some(ask) = &mut p.ask {
                (ask.kind, ask.title, ask.body) = ("trust".into(), title.into(), vec![title.into(), "/work/shop-app".into()]);
            }
        }
        app.chat(&shop(2));
        let texts: Vec<String> = app.rt.frame().cmds.into_iter().filter_map(|c| match c {
            rustcanvas::DrawCmd::Text { text, .. } => Some(text),
            _ => None,
        }).collect();
        assert!(texts.iter().any(|t| t == head), "{title}: no header {head:?}: {texts:?}");
        let other = if head.contains("folder") { "Trust this repository?" } else { "Trust this folder?" };
        assert!(!texts.iter().any(|t| t == other), "{title}: {texts:?}");
    }
}

/// A trust dialog's choices have no numbers: the hub says `"n": null`, and that must not drop the whole window.
#[test]
fn the_trust_card_with_unnumbered_choices_keeps_its_window() {
    let window = serde_json::json!({"id": "shop", "panes": [{"pane": 4, "ask": {"id": "a", "kind": "trust", "title": "Trust this repository?", "body": [],
        "options": [{"n": null, "text": "No, exit", "cursor": true}, {"n": null, "text": "Yes, I trust this repository", "cursor": false}]}}]});
    let master: ma_mobile::model::Master = serde_json::from_value(window).expect("the window is dropped");
    assert_eq!(master.panes[0].ask.as_ref().unwrap().options.len(), 2);
}

#[test]
fn a_mac_too_old_asks_for_an_update_and_takes_no_answer() {
    let mut app = sample("old");
    app.rt.app.macs[0].upgrade = Some("mac".into());
    app.act(Action::OpenMaster("sample-mbp".into(), "shop".into()));
    assert!(matches!(app.rt.app.nav.top(), Screen::Update(_)), "{}", app.see());
    assert!(!app.rt.app.macs[0].can_control());
}

#[test]
fn a_picture_sent_alone_is_not_an_empty_bubble() {
    let mut app = sample("picture");
    app.chat(&shop(4));
    app.tap("add");
    app.tap("photo");
    assert_eq!(app.rt.app.photos.len(), 1);
    app.tap("send");
    app.until("the message is in the chat", |a| a.rt.app.chats[&shop(4)].items.iter().any(|e| e.k == "user" && e.text == "1 photo"));
}

#[test]
fn a_tap_answers_the_question_its_card_showed_never_a_newer_one() {
    let mut app = sample("drawn");
    app.chat(&shop(3));
    let first = app.ask_of(&shop(3)).unwrap();
    app.answer(&shop(3), 0);
    let second = app.ask_of(&shop(3)).expect("the new question stays open");
    // a tap that was drawn with the first question arrives when the second one stands there
    app.act(Action::Answer(0, first));
    assert_eq!(app.ask_of(&shop(3)), Some(second), "{}", app.see());
}

/// What the chat of shop(4) shows: two commands around one edit of `lines` lines, then a few words.
fn edit_chat(app: &mut App, lines: u64) {
    let tool = |o: u64, id: &str, name: &str, cat: &str, target: &str| serde_json::json!({"k": "tool", "o": o, "i": 0, "id": id, "name": name, "cat": cat, "target": target, "input": target});
    let result = |o: u64, id: &str| serde_json::json!({"k": "result", "o": o, "i": 0, "id": id, "text": "ok"});
    let mut edit = tool(3, "e", "Edit", "edit", "cart.rs");
    edit["diff"] = serde_json::json!({"path": "src/cart.rs", "add": lines, "del": 0, "rows": (1..=lines).map(|n| serde_json::json!(["+", n, format!("line {n};")])).collect::<Vec<_>>()});
    let said: Vec<String> = (1..=40).map(|n| format!("After {n}.")).collect();
    let items = [serde_json::json!({"k": "user", "o": 0, "i": 0, "text": "Fix it"}), tool(1, "a", "Bash", "run", "cargo build"), result(2, "a"), edit, result(4, "e"), tool(5, "b", "Bash", "run", "cargo test"), result(6, "b"), serde_json::json!({"k": "assistant", "o": 7, "i": 0, "text": said.join("\n\n")})];
    app.chat(&shop(4));
    app.rt.app.chats.get_mut(&shop(4)).expect("the chat").items = items.into_iter().map(|v| serde_json::from_value(v).unwrap()).collect();
    app.settle();
}

/// The texts of the screen with their top edges.
fn texts(app: &mut App) -> Vec<(String, f32)> {
    app.rt.frame().cmds.into_iter().filter_map(|c| match c {
        // code is marked for the host's monospace font
        rustcanvas::DrawCmd::Text { text, y, .. } => Some((text.trim_start_matches('\u{fdd0}').to_string(), y)),
        _ => None,
    }).collect()
}

fn top_of(app: &mut App, what: &str) -> Vec<f32> {
    texts(app).into_iter().filter(|t| t.0 == what).map(|t| t.1).collect()
}

const GROUP: &str = "Ran 2 commands";
const CHAT: &str = "chat:sample-mbp/shop/4";

#[test]
fn an_edit_is_folded_in_with_the_other_calls_until_it_is_opened() {
    let mut app = sample("fold-edit");
    edit_chat(&mut app, 30);
    app.cmd(&format!("scroll {CHAT} top"));
    let shown = texts(&mut app);
    // one row for the three calls, with what the edit added and removed, and none of its lines
    assert_eq!(top_of(&mut app, GROUP).len(), 1, "{shown:?}");
    assert!(shown.iter().any(|t| t.0 == "+30") && shown.iter().any(|t| t.0 == "and edited cart.rs"), "{shown:?}");
    assert!(!shown.iter().any(|t| t.0.starts_with("line ") || t.0 == "src/cart.rs"), "{shown:?}");
    app.tap("expand:1-0");
    let shown = texts(&mut app);
    // opened, the change is whole: no second tap for the rest of its lines
    assert!(shown.iter().any(|t| t.0 == "src/cart.rs") && shown.iter().any(|t| t.0 == "line 30;"), "{shown:?}");
    assert!(!app.see().contains("Show all"));
}

#[test]
fn an_open_group_pins_its_title_and_closes_from_there() {
    let mut app = sample("pin");
    edit_chat(&mut app, 100);
    app.cmd(&format!("scroll {CHAT} top"));
    let closed = top_of(&mut app, GROUP)[0];
    app.tap("expand:1-0");
    assert_eq!(top_of(&mut app, GROUP), [closed], "opening does not move the row");
    let edge = app.rt.frame().scrolls.iter().find(|s| s.id == CHAT).unwrap().rect.y;
    // deep in the change, its title is still at the top edge
    app.cmd(&format!("scroll {CHAT} by 900"));
    let at = top_of(&mut app, GROUP);
    assert!(at.len() == 2 && at[1] > edge && at[1] < edge + 20.0, "the title is pinned under {edge}: {at:?}");
    // a tap there closes the group, and its row is where the title was
    app.cmd(&format!("tap {} {}", 100.0, at[1] + 6.0));
    assert!(app.rt.app.expanded.is_empty());
    let row = top_of(&mut app, GROUP);
    assert!(row.len() == 1 && row[0] > edge && row[0] < edge + 30.0, "{row:?} under {edge}");
    assert!(top_of(&mut app, "line 40;").is_empty());
}

#[test]
fn the_end_of_an_open_group_pushes_its_title_out() {
    let mut app = sample("push-off");
    edit_chat(&mut app, 100);
    app.cmd(&format!("scroll {CHAT} top"));
    app.tap("expand:1-0");
    let area = app.rt.frame().scrolls.iter().find(|s| s.id == CHAT).unwrap().rect;
    // the group ends 20 points under the edge: half of the title has left
    // its last row is the command under the change, 44 points over its end
    let last = top_of(&mut app, "cargo test")[0];
    app.cmd(&format!("scroll {CHAT} by {}", last + 44.0 - area.y - 20.0));
    let at = top_of(&mut app, GROUP);
    assert!(at.last().unwrap() < &area.y, "{at:?} {}", area.y);
}

#[test]
fn opening_the_last_group_does_not_run_to_its_end() {
    let mut app = sample("open-at-end");
    edit_chat(&mut app, 100);
    // nothing after the group: the list rests at its end
    app.rt.app.chats.get_mut(&shop(4)).unwrap().items.pop();
    app.settle();
    app.cmd(&format!("scroll {CHAT} bottom"));
    let closed = top_of(&mut app, GROUP)[0];
    app.tap("expand:1-0");
    let open = top_of(&mut app, GROUP)[0];
    assert!((open - closed).abs() < 3.0, "the row was at {closed}, now at {open}");
}
