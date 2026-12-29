//! The ghost text of claude's input box, on screens recorded from the real Claude Code 2.1.358 (fixtures/suggestion: the whole byte
//! stream of a PTY against a mock API) and on drawn ones.
use ma_core::detect;
use ma_core::screen::{Screen, Vt100Screen};
use std::path::PathBuf;

fn recorded(name: &str) -> Vt100Screen {
    // (cut: recorded in a terminal 40 columns wide)
    let mut s = Vt100Screen::new(30, if name == "cut" { 40 } else { 90 }, 0);
    s.process(&std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../fixtures/suggestion/{name}.raw"))).unwrap());
    s
}

fn drawn(inside: &str) -> Vt100Screen {
    let mut s = Vt100Screen::new(20, 60, 0);
    let rule = "─".repeat(60);
    s.process(format!("\x1b[2J\x1b[H⏺ done\r\n{rule}\r\n❯\u{a0}{inside}\r\n{rule}\r\n  ⏵⏵ auto mode on").as_bytes());
    s
}

#[test]
fn the_suggestion_of_a_real_claude_is_read_with_the_cursor_on_it_or_not() {
    for name in ["suggestion", "unfocused"] {
        let s = recorded(name);
        assert_eq!(detect::suggestion_shown(&s).as_deref(), Some("run the tests"), "{name}: {:?}", s.rows());
        assert!(!detect::draft_shown(&s), "{name}: nobody typed it");
    }
}

#[test]
fn an_accepted_suggestion_is_the_persons_draft() {
    for name in ["accepted", "accepted_home"] {
        let s = recorded(name);
        assert_eq!(detect::suggestion_shown(&s), None, "{name}: {:?}", s.rows());
        assert!(detect::draft_shown(&s), "{name}: {:?}", s.rows());
    }
}

#[test]
fn a_placeholder_hint_is_neither_a_suggestion_nor_a_draft() {
    let s = recorded("placeholder");
    assert!(s.rows().iter().any(|r| r.contains("Try \"")), "{:?}", s.rows());
    assert_eq!(detect::suggestion_shown(&s), None);
    assert!(!detect::draft_shown(&s));
    for hint in ["Press up to edit queued messages", "Message @reviewer…", "Type /ship to have Claude push your change, review it and watch it", "Type /steward to have Claude watch your pull request"] {
        assert_eq!(detect::suggestion_shown(&drawn(&format!("\x1b[7m{}\x1b[27m\x1b[2m{}", &hint[..1], &hint[1..]))), None, "{hint}");
    }
}

/// What a tap would send has to be all of it: claude cuts a suggestion that does not fit its row, and says the rest nowhere.
#[test]
fn a_suggestion_cut_short_is_not_offered() {
    let s = recorded("cut");
    assert!(s.rows().iter().any(|r| r.ends_with('…')), "{:?}", s.rows());
    assert_eq!(detect::suggestion_shown(&s), None);
    assert!(!detect::draft_shown(&s));
}

#[test]
fn typed_text_is_never_a_suggestion() {
    for (what, inside) in [
        ("typed", "half a thought"),
        ("the cursor at its start", "\x1b[7mh\x1b[27malf a thought"),
        ("one character under the cursor", "\x1b[7my\x1b[27m"),
        ("typed, then ghost", "run\x1b[2m the tests"),
        ("typed under the cursor, typed after, then ghost", "\x1b[7mr\x1b[27mun\x1b[2m the tests"),
    ] {
        assert_eq!(detect::suggestion_shown(&drawn(inside)), None, "{what}");
        assert!(detect::draft_shown(&drawn(inside)), "{what}");
    }
    assert_eq!(detect::suggestion_shown(&drawn("")), None, "an empty box");
    assert_eq!(detect::suggestion_shown(&drawn("\x1b[2msửa 漢字 rồi chạy lại")).as_deref(), Some("sửa 漢字 rồi chạy lại"));
}
