//! Worker cards: what the second row of a card says. A card has no live pane, so its last line of output is read from
//! the pane's screen and claude's own chrome (input box, footer hints, spinner line) is skipped.

const HINTS: [&str; 7] = ["esc to interrupt", "? for shortcuts", "shift+tab", "bypass permissions", "accept edits", "plan mode", "ctrl+c to"];

fn is_rule(l: &str) -> bool {
    let n = l.chars().count();
    n >= 3 && l.chars().filter(|c| matches!(c, '─' | '━' | '═' | '-' | '╌' | '┄')).count() * 10 >= n * 8
}

/// claude's tips, and its spinner line ("✶ Cerebrating… (12s · ↓ 1.2k tokens)", "· Thinking…").
fn is_noise(t: &str) -> bool {
    let bare = t.trim_start_matches(['│', '┃', '⎿', '└', ' ']);
    if bare.starts_with("Tip:") {
        return true;
    }
    // claude's banner: its logo is block art with the version, the model and the folder beside it
    if bare.starts_with(|c: char| ('\u{2580}'..='\u{259f}').contains(&c) && c != '▎') {
        return true;
    }
    let mut c = t.chars();
    let spinner = c.next().is_some_and(|c| "·✢✣✤✥✦✧✱✲✳✴✵✶✷✸✹✺✻✼✽∗*".contains(c)) && c.next() == Some(' ');
    spinner && t.split_whitespace().nth(1).is_some_and(|w| w.ends_with('…') || w.ends_with("..."))
}

fn is_chrome(l: &str) -> bool {
    let t = l.trim();
    t.is_empty() || is_rule(t) || is_noise(t) || HINTS.iter().any(|h| t.contains(h)) || t.chars().all(|c| "│┃║╭╮╰╯┌┐└┘ ".contains(c))
}

/// The last meaningful output line of a pane screen (`rows`, top to bottom; scanned upward from the input box, so a
/// screen with blank rows between the output and the box still gives its output), or `title` when there is none.
pub fn last_line(rows: &[String], title: &str) -> String {
    // claude's input box sits between two rules: everything from its top rule down is chrome
    let mut end = rows.len();
    let boxed = rows.iter().rposition(|l| is_rule(l.trim()));
    if let Some(bottom) = boxed {
        end = rows[..bottom].iter().rposition(|l| is_rule(l.trim())).unwrap_or(bottom);
    }
    let line = rows[..end].iter().rev().map(|l| l.trim()).find(|l| !is_chrome(l) && !l.starts_with('➜') && (boxed.is_some() || !l.starts_with('❯')));
    line.map(|l| l.trim_start_matches(['│', '┃', ' ']).trim_end_matches(['│', '┃', ' ']).to_string())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| topic(title))
}

/// The terminal title claude gives its session, without the state mark it puts in front ("✳ Fix the parser" -> "Fix the
/// parser"). "" for a title that says nothing about the work (its own name, the home screen, a shell's `user@host:path`).
pub fn topic(title: &str) -> String {
    let t: String = title.chars().filter(|c| !c.is_control()).collect();
    let t = t.trim_start_matches(|c: char| !c.is_alphanumeric() && !"\"'([{/#`.".contains(c)).trim();
    let generic = ["claude", "claude code"].contains(&t.to_lowercase().as_str()) || t.starts_with("master-agent") || (t.contains('@') && t.contains(':'));
    if generic { String::new() } else { t.to_string() }
}

/// The same of Codex's title: "⠇ Fix the parser | proj" while it works, "[ . ] Action Required | Fix the parser | proj" at a dialog,
/// only the folder before the session has a name.
pub fn codex_topic(title: &str) -> String {
    let t: String = title.chars().filter(|c| !c.is_control()).collect();
    let t = t.split_once("Action Required | ").map_or(t.as_str(), |(_, rest)| rest);
    let t = t.trim_start_matches(|c: char| ('\u{2800}'..='\u{28ff}').contains(&c) || c == ' ');
    t.rsplit_once(" | ").map_or(String::new(), |(thread, _)| thread.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_codex_title_names_the_work_without_its_marks_and_folder() {
        assert_eq!(codex_topic("⠇ Fix the parser | proj"), "Fix the parser");
        assert_eq!(codex_topic("[ . ] Action Required | Fix the parser | proj"), "Fix the parser");
        assert_eq!(codex_topic("[ ! ] Action Required | a | b | proj"), "a | b");
        assert_eq!(codex_topic("Fix the parser | proj"), "Fix the parser");
        assert_eq!(codex_topic("proj"), "");
    }

    fn rows(s: &[&str]) -> Vec<String> {
        s.iter().map(|l| l.to_string()).collect()
    }

    #[test]
    fn last_line_skips_chrome() {
        let screen = rows(&[
            "⏺ Edited src/main.rs",
            "  ⎿  2 lines changed",
            "",
            "✶ Working… (3s · esc to interrupt)",
            "────────────────────────────────",
            "❯ half typed draft",
            "────────────────────────────────",
            "  ➜  proj  ⎇ main",
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · esc to interrupt",
            "",
        ]);
        assert_eq!(last_line(&screen, "title"), "⎿  2 lines changed");
        // box borders around the box content, a footer hint, nothing else: the title
        let empty = rows(&["╭────────╮", "│ ❯      │", "╰────────╯", "  ? for shortcuts"]);
        assert_eq!(last_line(&empty, "refactor the parser"), "refactor the parser");
        // no input box on screen: the prompt line is chrome too
        let plain = rows(&["building...", "done: 3 files", "❯ ", ""]);
        assert_eq!(last_line(&plain, ""), "done: 3 files");
        assert_eq!(last_line(&[], "t\u{7}itle"), "title");
    }

    #[test]
    fn tips_and_the_spinner_line_are_never_the_current_action() {
        let screen = rows(&["⏺ Edit(src/cut.rs)", "✶ Cerebrating… (12s · ↓ 1.2k tokens)", "  ⎿  Tip: Use /btw to ask a quick side question", "", "· Thinking…", "────────", "❯ ", "────────"]);
        assert_eq!(last_line(&screen, ""), "⏺ Edit(src/cut.rs)");
        assert_eq!(last_line(&rows(&["Tip: Use /memory", "* a bullet of the answer"]), ""), "* a bullet of the answer");
        // claude's banner (its logo, with the version, model and folder beside it) is not something it is doing
        assert_eq!(last_line(&rows(&["▐▛███▜▌   Claude Code v2.1", "▝▜█████▛▘  Opus", "  ▘▘ ▝▝    /tmp/p"]), "Fix the parser"), "Fix the parser");
    }

    #[test]
    fn a_title_is_a_task_only_when_it_names_the_work() {
        assert_eq!(topic("✳ Fix the parser"), "Fix the parser");
        assert_eq!(topic("⠐ Measure frame rate"), "Measure frame rate");
        for none in ["✳ Claude Code", "claude", "", "me@host:~/x"] {
            assert_eq!(topic(none), "", "{none:?}");
        }
    }
}
