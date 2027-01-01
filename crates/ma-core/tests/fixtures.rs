//! The detector on the real claude 2.1.348 screens captured in P0 (fixtures/screens): the S3 helpers must agree with
//! the heuristics that produced fixtures/screens/expected.json.
use ma_core::detect::{self, Inputs, Timing, S1};
use ma_core::screen::{Screen, Vt100Screen};
use ma_proto::Ui;
use serde_json::Value;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/screens")
}

fn size_of(name: &str) -> (u16, u16) {
    match name {
        "w80" => (24, 80),
        "w40" => (20, 40),
        "w200" => (50, 200),
        _ => (40, 120),
    }
}

fn names() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir()).unwrap().filter_map(|e| {
        let n = e.unwrap().file_name().into_string().unwrap();
        n.strip_suffix(".ansi").map(|s| s.to_string())
    }).collect();
    v.sort();
    v
}

fn load(name: &str) -> Vt100Screen {
    let (r, c) = size_of(name);
    let mut s = Vt100Screen::new(r, c, 100);
    s.process(&std::fs::read(dir().join(format!("{name}.ansi"))).unwrap());
    s
}

#[test]
fn fixtures_replay_to_the_recorded_text() {
    for n in names() {
        let s = load(&n);
        let text = std::fs::read_to_string(dir().join(format!("{n}.txt"))).unwrap();
        let want: Vec<String> = text.lines().map(|l| l.trim_end().to_string()).collect();
        let got = s.rows();
        let strip = |v: &[String]| -> String { v.join("").chars().filter(|c| !c.is_whitespace()).collect() };
        assert_eq!(strip(&got), strip(&want), "fixture {n}");
    }
}

#[test]
fn fixtures_match_tmux_heuristics() {
    let exp: Value = serde_json::from_str(&std::fs::read_to_string(dir().join("expected.json")).unwrap()).unwrap();
    assert!(names().len() >= 10);
    for n in names() {
        let rows = load(&n).rows();
        let e = &exp[&n];
        let title = detect::dialog_title(&rows);
        let dialog = !title.is_empty() || detect::trust_options(&rows);
        assert_eq!(dialog, e["dialog_shown"], "{n} dialog_shown");
        assert_eq!(detect::busy_shown(&rows), e["busy_shown"], "{n} busy_shown");
        assert_eq!(title, e["dialog_title"].as_str().unwrap(), "{n} dialog_title");
        // the python prompt_shown has no permission/draft notion: compare it as is
        assert_eq!(detect::prompt_shown(&rows), e["prompt_shown"], "{n} prompt_shown");
        assert_eq!(matches!(detect::dialog_kind(&rows), Some(Ui::Trust)), e["trust_shown"], "{n} trust_shown");
    }
}

fn options_of(name: &str) -> Vec<(Option<u32>, String, bool)> {
    let rows = load(name).rows();
    let kind = detect::dialog_kind(&rows).expect("a dialog");
    detect::dialog_options(&rows, kind).into_iter().map(|o| (o.n, o.text, o.cursor)).collect()
}

#[test]
fn the_permission_fixture_gives_four_numbered_choices_with_the_cursor_on_the_first() {
    let o = options_of("permission");
    assert_eq!(o.len(), 4);
    assert_eq!(o[0], (Some(1), "Yes".to_string(), true));
    assert_eq!(o[1], (Some(2), "Yes, and always allow access to /private/tmp/ma-p0/proj-F2 from this project".to_string(), false));
    assert_eq!(o[2].1, "Yes, and switch to auto mode · auto mode handles these prompts for you");
    assert_eq!(o[3], (Some(4), "No".to_string(), false));
}

#[test]
fn the_trust_fixtures_give_the_two_unnumbered_choices_wherever_the_cursor_is() {
    // (fixture, which choice the cursor is on): the order is always "No, exit" then "Yes, I trust this folder"
    for (name, at) in [("trust", 0), ("trust_2_1_352_no", 0), ("trust_2_1_352_yes", 1), ("trust_2_1_353_no", 0), ("trust_2_1_353_yes", 1)] {
        let o = options_of(name);
        assert_eq!(o.len(), 2, "{name}");
        assert_eq!((o[0].0, o[0].1.as_str()), (None, "No, exit"), "{name}");
        assert_eq!((o[1].0, o[1].1.as_str()), (None, "Yes, I trust this folder"), "{name}");
        assert_eq!(o.iter().position(|x| x.2), Some(at), "{name}: cursor");
    }
}

#[test]
fn a_choice_that_wraps_in_a_narrow_pane_is_still_one_choice() {
    // the permission fixture with its second choice cut over two lines, as a narrow pane shows it
    let rows: Vec<String> = load("permission").rows().into_iter().flat_map(|l| {
        if l.contains("2. Yes, and always allow") {
            let (a, b) = l.split_at(l.find(" from this project").unwrap());
            vec![a.to_string(), format!("      {}", b.trim())]
        } else {
            vec![l]
        }
    }).collect();
    let o = detect::dialog_options(&rows, Ui::Permission);
    assert_eq!(o.len(), 4);
    assert_eq!(o[1].text, "Yes, and always allow access to /private/tmp/ma-p0/proj-F2 from this project");
    assert_eq!(o[3].text, "No");
}

#[test]
fn a_list_that_is_not_one_to_n_or_has_no_single_cursor_is_not_guessed() {
    let mut rows = load("permission").rows();
    // two cursors
    let two: Vec<String> = rows.iter().map(|l| l.replacen("   2. Yes, and always", " ❯ 2. Yes, and always", 1)).collect();
    assert!(detect::dialog_options(&two, Ui::Permission).is_empty());
    // a gap in the numbers
    rows = rows.iter().map(|l| l.replacen("3. Yes, and switch", "7. Yes, and switch", 1)).collect();
    assert!(detect::dialog_options(&rows, Ui::Permission).is_empty());
}

/// claude 2.1.358 asking before it goes on with a session another account started (captured, the email replaced). Read as idle it would be
/// typed into, and Enter on the highlighted choice ends claude.
#[test]
fn the_other_account_question_is_a_dialog_with_its_three_choices() {
    let rows = load("owner_dialog").rows();
    assert!(!detect::prompt_shown(&rows) && !detect::input_box_shown(&rows), "no input box to type into");
    assert_eq!(detect::dialog_kind(&rows), Some(Ui::Dialog));
    let o = options_of("owner_dialog");
    assert_eq!(o.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), ["Exit Claude Code", "Change login", "Copy to user@example.com and continue"]);
    assert_eq!(o.iter().map(|x| x.2).collect::<Vec<_>>(), [true, false, false]);
    let ask = detect::ask(&rows, &S1::default()).expect("a question");
    assert!(ask.whole, "a device can be shown all of it: {ask:?}");
    // the notices of the same words, with the input box under them, are no dialog
    for notice in ["This session belongs to another account. Send a message to see your options.", "This session belongs to another account, so nothing was sent. Send a message to choose which account to use."] {
        let mut rows = vec![format!("  {notice}")];
        rows.extend(load("idle").rows());
        assert_eq!(detect::dialog_kind(&rows), None, "{notice}");
        assert!(detect::prompt_shown(&rows), "{notice}");
    }
}

#[test]
fn a_screen_with_no_dialog_has_no_choices() {
    for n in names() {
        let rows = load(&n).rows();
        if detect::dialog_kind(&rows).is_none() {
            for ui in [Ui::Trust, Ui::Dialog, Ui::Held, Ui::Permission, Ui::Idle, Ui::Busy] {
                assert!(detect::dialog_options(&rows, ui).is_empty(), "{n} as {ui:?}");
            }
        }
    }
}

fn verdict(name: &str, s1: &S1, quiet_ms: u64) -> (Ui, bool, bool) {
    let s = load(name);
    let rows = s.rows();
    let draft = detect::draft_shown(&s);
    let v = detect::ui(&Inputs { rows: &rows, s1, quiet_ms, since_send_ms: None, draft }, &Timing::default());
    (v.ui, draft, v.healed)
}

#[test]
fn fixtures_ui_state_and_draft() {
    let none = S1::default();
    let table: [(&str, Ui, bool); 20] = [
        ("owner_dialog", Ui::Dialog, false),
        ("trust", Ui::Trust, false),
        ("trust_2_1_352_no", Ui::Trust, false),
        ("trust_2_1_352_yes", Ui::Trust, false),
        ("trust_2_1_353_no", Ui::Trust, false),
        ("trust_2_1_353_yes", Ui::Trust, false),
        ("permission", Ui::Permission, false),
        ("idle", Ui::Idle, false),
        ("done", Ui::Idle, false),
        ("interrupted", Ui::Idle, false),
        ("cancelled", Ui::Idle, false),
        ("busy", Ui::Busy, false),
        ("busy_tool", Ui::Busy, false),
        ("draft", Ui::Idle, true),
        ("multiline_draft", Ui::Idle, true),
        ("vn_draft", Ui::Idle, true),
        ("slash_menu", Ui::Idle, true),
        // the resize recordings were taken with a "/" still typed in the box
        ("w80", Ui::Idle, true),
        ("w40", Ui::Idle, true),
        ("w200", Ui::Idle, true),
    ];
    for (n, ui, draft) in table {
        let (got_ui, got_draft, _) = verdict(n, &none, 1000);
        assert_eq!((got_ui, got_draft), (ui, draft), "fixture {n}");
    }
}

/// The folder-trust dialog is a dialog whichever of its two options the cursor is on: claude 2.1.353 titles it "Trust this folder?",
/// 2.1.352 and before "Quick safety check: ...", and the cursor starts on "No, exit" and moves with Down/Up. A master that pressed Down
/// must not read the worker as idle while the dialog is still there (real_claude_trust_dialog_of_a_worker_is_answered_through_worker_keys).
#[test]
fn trust_dialog_is_recognised_with_the_cursor_on_either_option() {
    for (n, on) in [
        ("trust", "No, exit"),
        ("trust_2_1_352_no", "No, exit"),
        ("trust_2_1_352_yes", "Yes, I trust this folder"),
        ("trust_2_1_353_no", "No, exit"),
        ("trust_2_1_353_yes", "Yes, I trust this folder"),
    ] {
        let s = load(n);
        let rows = s.rows();
        assert!(rows.iter().any(|r| r.trim() == format!("❯ {on}")), "{n}: the fixture has its cursor on {on}");
        assert_eq!(detect::dialog_kind(&rows), Some(Ui::Trust), "{n} (cursor on {on}) dialog_kind");
        assert!(!detect::prompt_shown(&rows), "{n} (cursor on {on}): a dialog is not the input box");
        assert!(!detect::dialog_title(&rows).is_empty() || detect::trust_options(&rows), "{n} (cursor on {on}) dialog seen");
        let (ui, draft, _) = verdict(n, &S1::default(), 5000);
        assert_eq!((ui, draft), (Ui::Trust, false), "{n} (cursor on {on}) ui after a long quiet");
    }
}

/// The 2.1.353 title is what names the dialog: its options alone (no question above them on screen) also say it.
#[test]
fn trust_options_alone_are_a_trust_dialog_on_either_cursor_position() {
    for rows in [
        [" ❯ No, exit", "   Yes, I trust this folder", "", " enter to confirm · esc to cancel"],
        ["   No, exit", " ❯ Yes, I trust this folder", "", " enter to confirm · esc to cancel"],
    ] {
        let rows: Vec<String> = rows.iter().map(|s| s.to_string()).collect();
        assert!(detect::trust_options(&rows), "{rows:?}");
        assert_eq!(detect::dialog_kind(&rows), Some(Ui::Trust), "{rows:?}");
        assert!(!detect::prompt_shown(&rows), "{rows:?}");
    }
}

/// No false positive: an idle input box is not a dialog, also when the conversation above it quotes the trust options (cursor on either).
#[test]
fn idle_screens_are_not_a_trust_dialog() {
    for n in ["idle", "done", "draft", "busy", "permission"] {
        assert_ne!(detect::dialog_kind(&load(n).rows()), Some(Ui::Trust), "{n}");
        assert!(!detect::trust_options(&load(n).rows()), "{n}");
    }
    for quoted in [[" ❯ No, exit", "   Yes, I trust this folder"], ["   No, exit", " ❯ Yes, I trust this folder"]] {
        let mut rows: Vec<String> = quoted.iter().map(|s| s.to_string()).collect();
        rows.extend(load("idle").rows());
        assert_eq!(detect::dialog_kind(&rows), None, "{quoted:?} quoted above the input box");
        assert!(detect::prompt_shown(&rows), "{quoted:?}: the input box is still the prompt");
    }
}

#[test]
fn empty_box_placeholder_is_not_a_draft() {
    // P0: the placeholder after the prompt is dim and the text changes per launch
    assert!(!detect::draft_shown(&load("idle")));
    assert!(!detect::draft_shown(&load("done")));
    assert!(detect::draft_shown(&load("draft")));
}

/// Claude Code 2.1.354's input box as captured: an optional note above its rule, then the box with `inside` after the marker.
fn input_box(note: &str, inside: &str) -> Vt100Screen {
    let mut s = Vt100Screen::new(20, 100, 0);
    let rule = "─".repeat(100);
    s.process(format!("\x1b[2J\x1b[H⏺ done\r\n{note:>98}\r\n{rule}\r\n❯ {inside}\r\n{rule}\r\n  ⏵⏵ bypass permissions on").as_bytes());
    s
}

#[test]
fn a_suggestion_is_not_a_draft_until_it_is_accepted() {
    assert!(!detect::draft_shown(&input_box("", "\x1b[2mcreate those 3 files\x1b[0m")), "dim ghost text");
    assert!(detect::draft_shown(&input_box("", "create those 3 files")), "accepted with Right: the person's text");
}

#[test]
fn a_stash_is_seen_by_its_note_above_the_box() {
    for note in ["draft stashed", "ctrl+g to edit in VS Code · draft stashed", "draft restored · draft stashed"] {
        assert!(detect::stash_shown(&input_box(note, "typed")), "{note}");
    }
    assert!(!detect::stash_shown(&input_box("ctrl+g to edit in VS Code", "typed")));
    assert!(!detect::stash_shown(&input_box("", "typed")));
}

/// A message sent to a box that only looks empty would be typed after the text in it and submitted with it.
#[test]
fn a_draft_that_starts_with_blank_lines_is_a_draft() {
    let mut s = Vt100Screen::new(20, 100, 0);
    let rule = "─".repeat(100);
    s.process(format!("\x1b[2J\x1b[H⏺ done\r\n{rule}\r\n❯ \r\n\r\n  after two blank lines\r\n{rule}\r\n  ⏵⏵ bypass").as_bytes());
    assert!(detect::draft_shown(&s));
}

/// The layouts of 2.1.358: a menu ends right above the box's rule, a note is set against the right edge there.
#[test]
fn a_menu_that_hides_the_note_of_a_stash_is_told_from_a_note() {
    let shown = |above: &str, inside: &str| {
        let mut s = Vt100Screen::new(20, 90, 0);
        let rule = "─".repeat(90);
        s.process(format!("\x1b[2J\x1b[H⏺ done\r\n{above}\r\n{rule}\r\n❯ {inside}\r\n{rule}\r\n  ⏵⏵ auto mode on").as_bytes());
        detect::menu_over_note(&s)
    };
    assert!(shown("    sonnet   Sonnet 5.6 · Most efficient for simpler tasks", "/model son"));
    assert!(shown("                                variables", "/mod"), "a wrapped description");
    assert!(shown("    * Plan (agent)                Software architect agent for designing implementation…", "look at @"));
    assert!(!shown(&format!("{:>88}", "◐ medium · /effort"), "/model son"), "a note");
    assert!(!shown("", "look at @x"));
    assert!(!shown("✻ Cooking…", "half a thought"), "nothing typed opens a menu");
}

#[test]
fn a_box_in_shell_mode_is_never_free_for_a_message() {
    let shell = |inside: &str, note: &str| {
        let mut s = Vt100Screen::new(20, 100, 0);
        let rule = "─".repeat(100);
        s.process(format!("\x1b[2J\x1b[H⏺ done\r\n{note:>98}\r\n{rule}\r\n!{inside}\r\n{rule}\r\n  ! for shell mode").as_bytes());
        s
    };
    assert!(detect::draft_shown(&shell(" echo half", "")), "a message typed there would run as a command");
    assert!(detect::draft_shown(&shell("", "")), "empty too");
    assert!(detect::rules(ma_proto::AgentKind::Claude).input_box(&shell(" echo half", "").rows()), "it is a box, not a dialog");
    assert!(detect::stash_shown(&shell(" echo half", "draft stashed")));
    // a shell line in the history, above a free box
    let mut s = input_box("", "");
    s.process("\x1b[2J\x1b[H────\r\n! ls\r\n  ⎿  a\r\n\r\n────\r\n❯ \r\n────".as_bytes());
    assert!(!detect::draft_shown(&s));
}

#[test]
fn interrupt_without_stop_hook_heals_busy() {
    // P0: Esc mid-turn sends UserPromptSubmit but no Stop: S1 stays busy, the idle screen must win after the silence
    let mut s1 = S1::default();
    s1.on_hook("UserPromptSubmit", &Value::Null);
    assert!(s1.busy);
    assert_eq!(verdict("interrupted", &s1, 500).0, Ui::Busy, "quiet too short: still busy");
    let (ui, _, healed) = verdict("interrupted", &s1, 2500);
    assert_eq!((ui, healed), (Ui::Idle, true));
    // a real busy screen is not healed by silence alone
    assert_eq!(verdict("busy_tool", &s1, 5000).0, Ui::Busy);
}

#[test]
fn hooks_drive_s1() {
    let mut s1 = S1::default();
    let payload = serde_json::json!({"session_id": "abc", "transcript_path": "/tmp/x.jsonl"});
    s1.on_hook("SessionStart", &payload);
    assert_eq!(s1.session_id.as_deref(), Some("abc"));
    s1.on_hook("PostToolUse", &Value::Null);
    assert!(!s1.busy, "a late tool hook must not make an idle pane busy");
    s1.on_hook("UserPromptSubmit", &Value::Null);
    s1.on_hook("Notification", &serde_json::json!({"message": "Claude needs your permission"}));
    assert!(s1.busy && s1.attention.is_some());
    s1.on_hook("Stop", &Value::Null);
    assert!(!s1.busy && s1.stops == 1 && s1.attention.is_none());
}

#[test]
fn attention_title_is_the_question_a_pane_waits_on() {
    let perm = load("permission").rows();
    assert_eq!(detect::permission_title(&perm), "Do you want to proceed?");
    assert_eq!(detect::attention_title(&perm, Ui::Permission), "Do you want to proceed?");
    assert!(detect::permission_shown(&perm));
    let trust = load("trust").rows();
    assert!(detect::attention_title(&trust, Ui::Trust).starts_with("Quick safety check: Is this a project you created or one you trust?"));
    // a pane that waits for nothing has no question, whatever is on its screen
    assert_eq!(detect::attention_title(&perm, Ui::Idle), "");
    assert_eq!(detect::attention_title(&trust, Ui::Busy), "");
    assert_eq!(detect::attention_title(&load("idle").rows(), Ui::Permission), "");
    assert!(!detect::permission_shown(&load("idle").rows()));
}

/// Claude 2.1.355's question before a first session in bypass mode (a worker's default) has unnumbered options, like the trust question.
#[test]
fn the_bypass_permissions_warning_is_a_dialog_with_the_cursor_on_either_option() {
    let title = "WARNING: Claude Code running in Bypass Permissions mode";
    for (no, yes) in [("❯ ", "  "), ("  ", "❯ ")] {
        let rows: Vec<String> = ["────", title, "", "By proceeding, you accept all responsibility.", "", &format!("  {no}No, exit"), &format!("  {yes}Yes, I accept"), "", "  enter to confirm · esc to cancel"].map(String::from).into();
        assert_eq!((detect::dialog_title(&rows).as_str(), detect::dialog_kind(&rows)), (title, Some(Ui::Dialog)));
    }
}

/// Claude 2.1.355's AskUserQuestion as captured: no known title, no input box, and "❯ 1." in the last lines, which reads as a prompt.
fn question() -> Vec<String> {
    let rule = "─".repeat(120);
    ["❯ Call the AskUserQuestion tool now", "", rule.as_str(), "  Ask · Database", "", "  Which database?", "", "  ❯ 1. Postgres", "       Client/server relational database", "    2. SQLite", "    3. Type something else", "", "  ↑/↓ to navigate · enter to select · esc to cancel"]
        .map(String::from)
        .into()
}

#[test]
fn a_question_of_a_running_turn_is_a_dialog_by_its_list_or_by_the_hook_until_the_input_box_is_back() {
    let ui = |rows: &[String], s1: &S1| detect::ui(&Inputs { rows, s1, quiet_ms: 60_000, since_send_ms: None, draft: false }, &Timing::default()).ui;
    let mut s1 = S1::default();
    // a menu somebody opened (/model: "enter to save") is not a question
    let menu: Vec<String> = ["────", "  Model", "  ❯ 1. Opus", "    2. Sonnet", "  enter to save · esc to cancel"].map(String::from).into();
    assert_ne!(ui(&menu, &s1), Ui::Dialog, "no turn runs: a menu somebody opened");
    // a dialog of numbered choices is read off the screen even without a turn: claude's plugin recommendation opens after the turn stopped
    assert_eq!(ui(&question(), &s1), Ui::Dialog);
    s1.on_hook("UserPromptSubmit", &Value::Null);
    assert_eq!(ui(&question(), &s1), Ui::Dialog, "by the list, however long it stands (it used to heal to idle)");
    // a question that shows no such list: only the hook knows
    let other: Vec<String> = ["Your words:", "", "  › type here"].map(String::from).into();
    assert_ne!(ui(&other, &s1), Ui::Dialog);
    s1.on_hook("PermissionRequest", &serde_json::json!({"tool_name": "AskUserQuestion"}));
    assert_eq!(ui(&other, &s1), Ui::Dialog);
    // another tool of the turn, or a subagent's, answers nothing
    s1.on_hook("PreToolUse", &serde_json::json!({"tool_name": "Read"}));
    s1.on_hook("PostToolUse", &serde_json::json!({"tool_name": "Read"}));
    s1.on_hook("PostToolBatch", &serde_json::json!({"agent_id": "a1"}));
    assert_eq!(ui(&other, &s1), Ui::Dialog);
    // answered or refused with Esc (which has no hook): the input box is back
    assert_eq!(ui(&load("busy_tool").rows(), &s1), Ui::Busy);
    s1.on_hook("PostToolBatch", &Value::Null);
    assert_ne!(ui(&other, &s1), Ui::Dialog);
}
