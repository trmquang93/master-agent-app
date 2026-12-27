//! Codex's screen. The fixtures (fixtures/codex) are its own output, captured from 0.179.0.
use crate::{CellAt, DialogOption, Screens, Ui};
use regex::Regex;
use std::sync::OnceLock;

const PROMPT: char = '›';
/// The marker of shell mode (`!`): whatever is typed there runs as a command, so that box is never free for a message.
const SHELL: char = '!';

pub struct Codex;

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

fn option_line() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^\s*(›\s*)?(\d+)\.\s+(\S.*)$")
}

fn permission_title() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^\s*(Would you like to .*\?|Allow .*\?)\s*$")
}

/// The line that says a turn runs: "• Working (5s • esc to interrupt)", also while MCP servers start.
fn working_line() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^\s*[•◦] .*\(\d+[smh].*esc to interrupt\)")
}

/// The lines codex puts where it leaves part of a question out.
fn cut_mark() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\[… \d+ lines?\]|⌃a view all|\+ Show details|^\s*[↑↓] \d+ more")
}

/// The first row of the input box: the marker right under a rule. A message in the history and a choice of a dialog have none.
fn box_row(rows: &[String]) -> Option<usize> {
    let end = rows.iter().rposition(|r| !r.trim().is_empty()).map_or(0, |i| i + 1);
    let marked = |r: usize| r > 0 && rows[r - 1].starts_with('─') && (rows[r].starts_with(PROMPT) || shell_line(&rows[r]));
    (end.saturating_sub(30).max(1)..end).rev().find(|&r| marked(r)).or_else(|| {
        // a draft taller than that: the box is between the last two rules
        let mut rules = (0..end).rev().filter(|&r| rows[r].starts_with('─'));
        let (_, top) = (rules.next()?, rules.next()?);
        marked(top + 1).then_some(top + 1)
    })
}

fn shell_line(row: &str) -> bool {
    row.strip_prefix(SHELL).is_some_and(|t| t.chars().next().is_none_or(char::is_whitespace))
}

/// The rows of the input box: from the marker to the rule under it. A blank line of a draft does not end it; only where no rule
/// follows does the first blank line.
pub fn composer(rows: &[String]) -> Option<std::ops::Range<usize>> {
    let from = box_row(rows)?;
    let below = |f: fn(&str) -> bool| (from + 1..rows.len()).find(|&r| f(&rows[r]));
    let end = below(|r| r.starts_with('─')).or_else(|| below(|r| r.trim().is_empty()));
    Some(from..end.unwrap_or(rows.len()))
}

fn last_line(rows: &[String]) -> &str {
    rows.iter().rev().map(|r| r.trim()).find(|r| !r.is_empty()).unwrap_or("")
}

/// The footer of a question that takes the input box's place.
enum Footer {
    Confirm,
    Question,
    /// a menu the user opened (`/permissions`, `/model`): it takes the keys
    Menu,
}

fn footer(rows: &[String]) -> Option<Footer> {
    let l = last_line(rows).to_lowercase();
    if l.contains("enter to submit answer") || l.contains("enter to submit all") {
        Some(Footer::Question)
    } else if l.contains("enter to confirm") || l.starts_with("enter confirm") {
        Some(Footer::Confirm)
    } else if l.starts_with("enter select") {
        Some(Footer::Menu)
    } else {
        None
    }
}

/// Codex draws its input box before it has read its settings, and puts the folder question over it a moment later. Until it has, the
/// footer under the box is this one line, with no model in it: nothing may be typed yet.
fn loading(rows: &[String], at: usize) -> bool {
    let after = rows[at..].iter().skip_while(|r| !r.starts_with('─')).skip(1);
    after.map(|r| r.trim()).filter(|r| !r.is_empty()).eq(["? for shortcuts"])
}

/// The folder question and the hooks review are drawn above an input box that does not take anything yet.
fn overlay(rows: &[String]) -> Option<(Ui, usize)> {
    let has = |from: usize, f: &dyn Fn(&str) -> bool| rows[from..].iter().any(|r| f(r.trim()));
    let title = rows.iter().rposition(|r| r.trim().starts_with("Trust this folder?"));
    if let Some(at) = title {
        if has(at, &|l| l == "› 1. Trust and continue" || l == "› 2. Back to Agent Command Center") && has(at, &|l| l.starts_with("enter continue")) {
            return Some((Ui::Trust, at));
        }
    }
    let at = rows.iter().rposition(|r| r.trim() == "Hooks need review")?;
    (has(at, &|l| l.starts_with('›') && l.contains(". ")) && has(at, &|l| l.starts_with("enter confirm"))).then_some((Ui::Dialog, at))
}

/// Where the choices of the question on screen start, and the title above them.
fn question(rows: &[String]) -> Option<(usize, usize)> {
    let cursor = rows.iter().rposition(|r| option_line().captures(r).is_some_and(|c| c.get(1).is_some()))?;
    // back to the first choice: numbered lines and their indented continuations
    let mut first = cursor;
    let mut at = cursor;
    while at > 0 {
        at -= 1;
        let l = &rows[at];
        if option_line().is_match(l) {
            first = at;
        } else if !l.starts_with("    ") || l.trim().is_empty() {
            break;
        }
    }
    let mut title = rows[..first].iter().rposition(|r| permission_title().is_match(r)).or_else(|| rows[..first].iter().rposition(|r| r.trim_end().ends_with('?')));
    if matches!(footer(rows), Some(Footer::Menu)) {
        title = rows[..first].iter().rposition(|r| !r.trim().is_empty());
    }
    let title = title?;
    Some((title, first))
}

fn choices(rows: &[String], from: usize) -> Vec<DialogOption> {
    let mut out: Vec<DialogOption> = vec![];
    for l in &rows[from..] {
        if let Some(c) = option_line().captures(l) {
            out.push(DialogOption { n: c[2].parse().ok(), text: c[3].trim().to_string(), cursor: c.get(1).is_some() });
        } else if !out.is_empty() {
            if !l.starts_with("    ") || l.trim().is_empty() {
                break;
            }
            let last = out.last_mut().unwrap();
            last.text.push(' ');
            last.text.push_str(l.trim());
        }
    }
    let in_order = out.iter().enumerate().all(|(i, o)| o.n == Some(i as u32 + 1));
    if out.len() < 2 || !in_order || out.iter().filter(|o| o.cursor).count() != 1 {
        return vec![];
    }
    out
}

impl Screens for Codex {
    fn dialog_kind(&self, rows: &[String]) -> Option<Ui> {
        if let Some((ui, _)) = overlay(rows) {
            return Some(ui);
        }
        if box_row(rows).is_some() {
            return None;
        }
        match footer(rows)? {
            Footer::Question | Footer::Menu => Some(Ui::Dialog),
            Footer::Confirm => Some(if rows.iter().any(|r| permission_title().is_match(r)) { Ui::Permission } else { Ui::Dialog }),
        }
    }

    fn title(&self, rows: &[String], ui: Ui) -> String {
        if matches!(ui, Ui::Starting | Ui::Idle | Ui::Busy) {
            return String::new();
        }
        if let Some((_, at)) = overlay(rows) {
            return rows[at].trim().to_string();
        }
        question(rows).map_or_else(String::new, |(t, _)| rows[t].trim().to_string())
    }

    fn options(&self, rows: &[String], ui: Ui) -> Vec<DialogOption> {
        if matches!(ui, Ui::Starting | Ui::Idle | Ui::Busy) {
            return vec![];
        }
        if let Some((_, at)) = overlay(rows) {
            return choices(rows, at);
        }
        question(rows).map_or_else(Vec::new, |(_, first)| choices(rows, first))
    }

    fn body(&self, rows: &[String], ui: Ui) -> (Vec<String>, bool) {
        if let Some((_, at)) = overlay(rows) {
            let lines: Vec<String> = rows[at + 1..].iter().take_while(|r| !option_line().is_match(r)).map(|r| r.trim_end().to_string()).collect();
            return (trimmed(lines), ui == Ui::Trust);
        }
        let Some((title, first)) = question(rows) else {
            return (rows.iter().map(|r| r.trim_end().to_string()).collect(), false);
        };
        let lines: Vec<String> = rows[title + 1..first].iter().map(|r| r.trim_end().to_string()).collect();
        // a choice that quotes a long command wraps over the lines that mark would be on: only what is above the choices counts
        let cut = rows[title.saturating_sub(3)..first].iter().any(|r| cut_mark().is_match(r));
        (trimmed(lines), !cut && !self.options(rows, ui).is_empty())
    }

    fn input_box(&self, rows: &[String]) -> bool {
        box_row(rows).is_some_and(|at| !loading(rows, at)) && overlay(rows).is_none()
    }

    fn box_text(&self, rows: &[String]) -> String {
        let Some(at) = composer(rows) else { return String::new() };
        let lines = rows[at].iter().enumerate();
        lines.map(|(i, r)| if i == 0 { r.trim_start_matches(PROMPT) } else { r.as_str() }).collect::<Vec<_>>().join("\n")
    }

    fn draft(&self, rows: &[String], cell: &CellAt) -> bool {
        let Some(at) = box_row(rows) else { return false };
        if shell_line(&rows[at]) {
            return true;
        }
        for r in composer(rows).into_iter().flatten() {
            // the marker is the first cell of the first row
            let mut col = if r == at { 1 } else { 0 };
            while let Some((t, dim)) = cell(r, col) {
                if !t.trim().is_empty() && !dim {
                    return true;
                }
                col += 1;
            }
        }
        false
    }

    fn busy(&self, rows: &[String]) -> bool {
        let end = box_row(rows).unwrap_or(rows.len());
        rows[end.saturating_sub(12)..end].iter().any(|r| working_line().is_match(r))
    }
}

fn trimmed(mut lines: Vec<String>) -> Vec<String> {
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines
}
