//! Code, diagrams, tool output, diffs, plans and the pane's screen: nothing past the right edge is lost, to the eyes or to a copy.
mod common;
use common::{start, App};
use ma_mobile::model::Entry;
use ma_mobile::Key;
use rustcanvas::DrawCmd;
use serde_json::{json, Value};

const DIAGRAM: &[&str] = &[
    "Get my report → Đang viết report (quá 30 giây thì báo đang chậm) END1",
    "    │",
    "    ├─ Buổi thử → Mini Report → Save my report → Đăng ký tài khoản END2",
    "    │",
    "    └─ Buổi thật → Full Report ─┬→ Chạm một câu để nghe lại END3",
    "                                ├→ Practice Again cho câu yếu END4",
    "                                └→ Lưu trong History 30 ngày END5",
];

fn key() -> Key {
    Key::new("sample-mbp", "shop", 1)
}

/// The sample's chat of one pane holding only `items`.
fn chat(name: &str, items: Vec<Value>) -> App {
    let mut app = start(name);
    app.tap("sample");
    app.chat(&key());
    let chat = app.rt.app.chats.get_mut(&key()).expect("the sample chat");
    chat.more = false;
    chat.items = items.into_iter().enumerate().map(|(n, v)| Entry { o: n as u64 + 1, ..serde_json::from_value(v).unwrap() }).collect();
    app.settle();
    app
}

fn said(text: &str) -> App {
    chat("wide-said", vec![json!({"k": "assistant", "text": text, "end": true})])
}

fn diagram() -> App {
    said(&format!("Luồng:\n\n```\n{}\n```\n\nXong.", DIAGRAM.join("\n")))
}

/// The text painted where it can be seen (not the see-through copy a selection takes).
fn painted(app: &mut App) -> Vec<String> {
    app.rt.frame().cmds.into_iter().filter_map(|c| match c {
        DrawCmd::Text { text, color, .. } if color >> 24 > 0 => Some(text.trim_start_matches('\u{FDD0}').to_string()),
        _ => None,
    }).collect()
}

/// (offset, max_offset, rect) of the first scroll area whose id starts so.
fn area(app: &mut App, prefix: &str) -> (f32, f32, [f32; 4]) {
    let d: Value = serde_json::from_str(&app.see()).unwrap();
    let s = d["nodes"].as_array().expect("nodes").iter().find(|s| s["id"].as_str().is_some_and(|i| i.starts_with(prefix))).unwrap_or_else(|| panic!("no {prefix}: {d}")).clone();
    let r: [f32; 4] = serde_json::from_value(s["rect"].clone()).unwrap();
    (s["offset"].as_f64().unwrap_or(0.0) as f32, s["max_offset"].as_f64().unwrap_or(0.0) as f32, r)
}

fn swipe(app: &mut App, r: [f32; 4], dx: f32) {
    let (x, y) = (r[0] + r[2] * 0.7, r[1] + r[3] / 2.0);
    app.cmd(&format!("drag {x} {y} {} {y}", x - dx));
}

/// What "Select All, Copy" gives after a long press at (x, y).
fn copied(app: &mut App, x: f32, y: f32) -> String {
    app.rt.set_native_text(true);
    app.cmd(&format!("longpress {x} {y}"));
    app.rt.scene();
    let t = app.rt.native_text().unwrap_or_else(|| panic!("nothing to select at {x} {y}"));
    let mut out = String::new();
    for r in &t.runs {
        out += &r.join;
        out += &r.text;
    }
    out
}

#[test]
fn a_diagram_wider_than_the_phone_is_whole_and_swipes_sideways() {
    let mut app = diagram();
    let seen = painted(&mut app);
    for line in DIAGRAM {
        assert!(seen.iter().any(|t| t == line), "cut or re-wrapped: {line:?} in {seen:?}");
    }
    let (off, max, r) = area(&mut app, "code:");
    assert!(off == 0.0 && max > 0.0, "the box scrolls to the rest: {off} {max}");
    let still = area(&mut app, "chat:").0;
    swipe(&mut app, r, 2000.0);
    let (off, max, _) = area(&mut app, "code:");
    assert!((off - max).abs() < 1.0, "the far end can be reached: {off} of {max}");
    assert_eq!(area(&mut app, "chat:").0, still);
}

#[test]
fn a_copy_of_a_message_holds_every_character_of_its_diagram_swiped_or_not() {
    for swiped in [0.0, 120.0] {
        let mut app = diagram();
        let (_, _, r) = area(&mut app, "code:");
        if swiped > 0.0 {
            swipe(&mut app, r, swiped);
        }
        let text = copied(&mut app, r[0] + 40.0, r[1] + 16.0);
        for line in DIAGRAM {
            assert!(text.contains(line), "swiped {swiped}: {line:?} is not in {text:?}");
        }
        assert_eq!(text.matches("END1").count(), 1, "painted twice, copied once: {text:?}");
        assert!(text.starts_with("Luồng:") && text.ends_with("Xong."), "{text:?}");
    }
}

#[test]
fn a_long_block_shows_every_line() {
    let lines: Vec<String> = (1..=90).map(|n| format!("row {n}")).collect();
    let mut app = said(&format!("```\n{}\n```", lines.join("\n")));
    let seen = painted(&mut app);
    // the chat is at its end: the last line is there, and no "more lines" in its place
    assert!(seen.iter().any(|t| t == "row 90") && !seen.iter().any(|t| t.contains("more lines")), "{seen:?}");
}

const LONG: &str = "error[E0502]: cannot borrow `totals` as mutable because it is also borrowed as immutable END";

#[test]
fn tool_output_and_every_line_of_its_command_are_reached() {
    let command = "cargo test \\\n  --package price -- --nocapture --test-threads=1 the_whole_name_of_one_long_test END\necho done";
    let mut app = chat("wide-tool", vec![
        json!({"k": "tool", "id": "t1", "name": "Bash", "cat": "run", "target": "cargo test", "input": command}),
        json!({"k": "result", "id": "t1", "text": format!("running 48 tests\n{LONG}")}),
    ]);
    let id = app.see().split('"').find(|s| s.starts_with("expand:")).expect("the run opens").to_string();
    app.tap(&id);
    let seen = painted(&mut app);
    for line in command.lines().chain([LONG]) {
        assert!(seen.iter().any(|t| t == line), "{line:?} in {seen:?}");
    }
    let (_, max, r) = area(&mut app, "code:");
    assert!(max > 0.0);
    let text = copied(&mut app, r[0] + 40.0, r[1] + 12.0);
    assert!(text.contains(LONG) && text.contains("the_whole_name_of_one_long_test END"), "{text:?}");
}

#[test]
fn a_long_diff_row_is_reached_beside_numbers_that_stay() {
    let row = "    let total = basket.items.iter().map(|item| item.price * item.count).sum::<Money>(); // END";
    let mut app = chat("wide-diff", vec![json!({"k": "tool", "id": "t1", "name": "Edit", "cat": "edit", "target": "price.rs",
        "diff": {"path": "src/price.rs", "add": 1, "del": 0, "rows": [["+", 12, row]]}})]);
    app.tap("expand:1-0");
    assert!(painted(&mut app).iter().any(|t| t == row));
    let (_, max, r) = area(&mut app, "code:");
    assert!(max > 0.0);
    let number = |app: &mut App| app.rt.frame().cmds.into_iter().find_map(|c| match c {
        DrawCmd::Text { text, x, .. } if text.ends_with("12") && text.chars().count() <= 3 => Some(x),
        _ => None,
    });
    let at = number(&mut app);
    swipe(&mut app, r, 2000.0);
    assert!(area(&mut app, "code:").0 > 0.0);
    assert_eq!(number(&mut app), at, "the line number stays put");
    let text = copied(&mut app, r[0] + 40.0, r[1] + 10.0);
    assert!(text.contains(row.trim()), "{text:?}");
}

#[test]
fn a_step_of_the_plan_is_wrapped_not_cut() {
    let step = "Move the discount before the rounding and check the totals of every saved basket again END";
    let mut app = chat("wide-plan", vec![json!({"k": "tool", "id": "t1", "name": "TodoWrite", "cat": "todo", "todos": [{"text": step, "status": "pending"}]})]);
    let seen = painted(&mut app).join(" ");
    assert!(seen.contains("END") && !seen.contains('…'), "{seen}");
}

#[test]
fn a_wide_row_of_the_screen_is_reached() {
    let mut app = start("wide-screen");
    app.tap("sample");
    // a pane with no transcript shows its screen
    app.chat(&key());
    let pane = app.rt.app.macs.iter_mut().flat_map(|m| &mut m.saved.masters).flat_map(|w| &mut w.panes).find(|p| p.pane == 1).expect("pane 1");
    pane.chat = false;
    app.rt.app.chats.entry(key()).or_default().rows = vec![LONG.to_string()];
    app.settle();
    assert!(painted(&mut app).iter().any(|t| t == LONG), "{:?}", painted(&mut app));
    assert!(area(&mut app, "code:").1 > 0.0);
}
