//! The rules against Codex 0.179.0's own screens (fixtures/codex).
use ma_agent::codex::Codex;
use ma_agent::{Screens, Ui};

fn screen(name: &str) -> Vec<String> {
    let path = format!("{}/../../fixtures/codex/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap().lines().map(String::from).collect()
}

/// (dialog, input box, busy)
fn read(name: &str) -> (Option<Ui>, bool, bool) {
    let rows = screen(name);
    (Codex.dialog_kind(&rows), Codex.input_box(&rows), Codex.busy(&rows))
}

#[test]
fn what_each_screen_is() {
    for name in ["idle", "draft", "draft_multi", "interrupted"] {
        assert_eq!(read(name), (None, true, false), "{name}");
    }
    assert_eq!(read("busy"), (None, true, true));
    // the box drawn before the settings are read takes nothing: the folder question comes over it
    assert_eq!(read("splash"), (None, false, false));
    // the model and permission menus take the input box's place: they wait on keys, not on text
    assert_eq!(read("menu"), (Some(Ui::Dialog), false, false));
    assert_eq!(Codex.title(&screen("menu"), Ui::Dialog), "Update Model Permissions");
    assert_eq!(Codex.options(&screen("menu"), Ui::Dialog).len(), 4);
    for name in ["bash_long", "bash_small", "patch"] {
        assert_eq!((read(name).0, read(name).1), (Some(Ui::Permission), false), "{name}");
    }
    assert_eq!(read("question").0, Some(Ui::Dialog));
    assert_eq!((read("trust").0, read("trust").1), (Some(Ui::Trust), false));
    assert_eq!(read("hooks_review").0, Some(Ui::Dialog));
}

#[test]
fn a_dialog_quoted_in_the_history_asks_nothing() {
    let mut rows = screen("bash_long");
    rows.extend(["─".repeat(100), "› Ask Codex to do anything".to_string(), "─".repeat(100)]);
    assert_eq!(Codex.dialog_kind(&rows), None);
}

#[test]
fn the_choices_and_what_is_asked() {
    let rows = screen("bash_long");
    assert_eq!(Codex.title(&rows, Ui::Permission), "Would you like to run the following command?");
    let options = Codex.options(&rows, Ui::Permission);
    assert_eq!(options.iter().map(|o| (o.n, o.cursor)).collect::<Vec<_>>(), [(Some(1), true), (Some(2), false), (Some(3), false)], "{options:?}");
    assert!(options[1].text.ends_with("echo LAST` (p)"), "{:?}", options[1]);
    let (body, whole) = Codex.body(&rows, Ui::Permission);
    assert!(whole && body.iter().any(|l| l.contains("$ printf")) && body.last().unwrap().contains("echo LAST"), "{body:#?}");

    let rows = screen("question");
    assert_eq!(Codex.title(&rows, Ui::Dialog), "Which color do you want?");
    assert_eq!(Codex.options(&rows, Ui::Dialog).len(), 3);

    assert_eq!(Codex.options(&screen("trust"), Ui::Trust).len(), 2);
}

/// What Codex folds away or does not draw cannot be approved from somewhere else.
#[test]
fn a_question_that_is_not_all_there_is_not_whole() {
    for name in ["bash_small", "patch"] {
        assert!(!Codex.body(&screen(name), Ui::Permission).1, "{name}");
    }
}

#[test]
fn a_draft_is_text_that_is_not_the_dim_placeholder() {
    let draft = |name: &str, dim: bool| {
        let rows = screen(name);
        Codex.draft(&rows, &|r, c| rows[r].chars().nth(c).map(|ch| (ch.to_string(), dim)))
    };
    assert!(draft("draft", false));
    assert!(!draft("idle", true), "the placeholder is dim");
    assert_eq!(Codex.box_text(&screen("draft_multi")).trim(), "half typed message\n  second line of the draft");
}

/// A message sent to a box that only looks empty would be typed after the text in it and submitted with it.
#[test]
fn a_draft_that_starts_with_blank_lines_or_is_a_shell_line_or_is_very_tall_is_a_draft() {
    let rule = "─".repeat(40);
    let boxed = |inside: &[String]| {
        let mut rows: Vec<String> = vec!["  history".into(), rule.clone()];
        rows.extend_from_slice(inside);
        rows.extend([rule.clone(), "  model · ~/w".to_string()]);
        let draft = Codex.draft(&rows, &|r, c| rows[r].chars().nth(c).map(|ch| (ch.to_string(), false)));
        (Codex.input_box(&rows), draft)
    };
    assert_eq!(boxed(&["› ".into(), "".into(), "  after two blank lines".into()]), (true, true));
    assert_eq!(boxed(&["! echo half".into()]), (true, true), "a message typed there would run as a command");
    assert_eq!(boxed(&["!".into()]), (true, true), "empty shell mode too");
    let tall: Vec<String> = std::iter::once("› one".to_string()).chain((0..60).map(|i| format!("  line {i}"))).collect();
    assert_eq!(boxed(&tall), (true, true));
}
