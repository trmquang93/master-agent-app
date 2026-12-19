//! Pane state from three signals: S1 claude hooks, S3 the screen (+ PTY activity). The S3 rules are a 1:1 port of
//! worker_tmux.py (busy_shown, prompt_shown, dialog_title, trust_options): the same fixtures must give the same answers.
//! Precedence: dialog (S3 only: no session exists yet) > busy > idle > starting.
use crate::screen::Screen;
use ma_proto::Ui;
use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Instant;

const PROMPT: char = '❯';
const BUSY_MARK: &str = "esc to interrupt";
const STATUS_LINES: usize = 6;
const LIVE_LINES: usize = 16;

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

const TRUST_OPTION: &str = r"(?:No, exit|Yes, I trust this folder)";

fn dialog_titles() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^(?:Quick safety check:\s*)?(?:Is this a project you created or one you trust|Do you trust the files|Trust this folder\?|WARNING: Claude Code running in Bypass Permissions mode|Bypass Permissions mode|Another Claude session sent a message)")
}
fn trust_titles() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^(?:Quick safety check:\s*)?(?:Is this a project you created or one you trust|Do you trust the files|Trust this folder\?)")
}
fn permission_titles() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^Do you want to\b")
}
fn cursor_option() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, &format!(r"(?i)^[❯>]\s*(?:\d+\.\s+\S|{})", TRUST_OPTION))
}
fn list_or_footer() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, &format!(r"(?i)^(?:(?:[❯>]\s*)?(?:\d+\.\s+.*|{})|(?:Enter|Esc|Press|Use|Tab|↑|↓).*)$", TRUST_OPTION))
}
fn no_exit_cursor() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^[❯>]\s*No, exit$")
}
/// "No, exit" / "Yes, I trust this folder", with the cursor in front of it or not (capture 1) and the option text (capture 2)
fn trust_option_line() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^([❯>]\s*)?(No, exit|Yes, I trust this folder)$")
}

fn strip_box(l: &str) -> &str {
    l.trim().trim_matches(|c| c == '│' || c == '|' || c == ' ').trim()
}

fn tail_of(rows: &[String], n: usize) -> Vec<&str> {
    let v: Vec<&str> = rows.iter().map(|s| s.as_str()).filter(|l| !l.trim().is_empty()).collect();
    v[v.len().saturating_sub(n)..].to_vec()
}

fn live_lines(rows: &[String]) -> Vec<&str> {
    tail_of(rows, LIVE_LINES).into_iter().map(strip_box).collect()
}

/// The folder-trust question's two options, "No, exit" then "Yes, I trust this folder", with the cursor on either one (it starts on
/// "No, exit" and Down/Up moves it; claude 2.1.353 no longer prints the "Quick safety check" question the old rule also looked for),
/// and nothing but a list or a footer below them (a transcript that quotes the options has the input box below).
pub fn trust_options(rows: &[String]) -> bool {
    let tail = live_lines(rows);
    for i in 0..tail.len().saturating_sub(1) {
        let (Some(no), Some(yes)) = (trust_option_line().captures(tail[i]), trust_option_line().captures(tail[i + 1])) else { continue };
        let (no_cursor, yes_cursor) = (no.get(1).is_some(), yes.get(1).is_some());
        if no[2].eq_ignore_ascii_case("No, exit") && yes[2].to_lowercase().starts_with("yes") && (no_cursor != yes_cursor) {
            return tail[i + 2..].iter().all(|l| list_or_footer().is_match(l));
        }
    }
    false
}

pub fn prompt_shown(rows: &[String]) -> bool {
    tail_of(rows, STATUS_LINES).iter().any(|l| l.contains(PROMPT) && !no_exit_cursor().is_match(strip_box(l)))
        && !trust_options(rows)
}

/// The title line of a dialog that is on screen, else "".
pub fn dialog_title(rows: &[String]) -> String {
    let tail = live_lines(rows);
    for (i, line) in tail.iter().enumerate() {
        if !dialog_titles().is_match(line) {
            continue;
        }
        let rest = &tail[i + 1..];
        if let Some(c) = rest.iter().position(|l| cursor_option().is_match(l)) {
            if rest[c + 1..].iter().all(|l| l.is_empty() || list_or_footer().is_match(l)) {
                return line.to_string();
            }
        }
    }
    String::new()
}

/// A tool-permission question ("Do you want to proceed?" + numbered options): its title line, else "".
pub fn permission_title(rows: &[String]) -> String {
    let tail = live_lines(rows);
    for (i, line) in tail.iter().enumerate() {
        if !permission_titles().is_match(line) {
            continue;
        }
        let rest = &tail[i + 1..];
        if let Some(c) = rest.iter().position(|l| cursor_option().is_match(l)) {
            if rest[c + 1..].iter().all(|l| l.is_empty() || list_or_footer().is_match(l)) {
                return line.to_string();
            }
        }
    }
    String::new()
}

/// One choice of a dialog: `n` is its number when the dialog numbers them, `cursor` whether the highlight is on it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogOption {
    pub n: Option<u32>,
    pub text: String,
    pub cursor: bool,
}

fn numbered_option() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^([❯>]\s*)?(\d+)\.\s+(\S.*)$")
}

/// The choices of the dialog on screen, in order, for the phone's buttons: the numbered list of a permission question or of a dialog that numbers
/// its choices, or the two unnumbered trust choices. A long choice that wraps onto indented lines is one choice. Empty (never a guess) when the
/// screen is not one of those, the list is not 1..n, or the highlight is not on exactly one choice: the page then offers plain keys.
pub fn dialog_options(rows: &[String], ui: Ui) -> Vec<DialogOption> {
    let raw = tail_of(rows, LIVE_LINES);
    let lines: Vec<(&str, usize)> = raw
        .iter()
        .map(|l| {
            let inner = l.trim_start_matches(|c| c == '│' || c == '|');
            (strip_box(l), inner.len() - inner.trim_start().len())
        })
        .collect();
    let title = match ui {
        Ui::Permission => permission_titles(),
        Ui::Trust => trust_titles(),
        Ui::Dialog | Ui::Held => dialog_titles(),
        Ui::Starting | Ui::Idle | Ui::Busy => return vec![],
    };
    // the options come after the title; a trust dialog without its title line is found by its options alone
    let start = lines.iter().position(|(l, _)| title.is_match(l)).map(|i| i + 1).or_else(|| (ui == Ui::Trust).then(|| lines.iter().position(|(l, _)| trust_option_line().is_match(l))).flatten());
    let Some(start) = start else { return vec![] };
    let mut out: Vec<DialogOption> = vec![];
    for (l, indent) in &lines[start..] {
        if let Some(c) = numbered_option().captures(l) {
            out.push(DialogOption { n: c[2].parse().ok(), text: c[3].trim().to_string(), cursor: c.get(1).is_some() });
        } else if let Some(c) = trust_option_line().captures(l) {
            out.push(DialogOption { n: None, text: c[2].to_string(), cursor: c.get(1).is_some() });
        } else if !out.is_empty() {
            if list_or_footer().is_match(l) || *indent < 3 {
                break; // the footer ("enter to confirm · esc to cancel"), or something that is not part of the list
            }
            let last = out.last_mut().unwrap();
            last.text.push(' ');
            last.text.push_str(l);
        }
    }
    let numbered = out.iter().all(|o| o.n.is_some());
    let in_order = out.iter().enumerate().all(|(i, o)| !numbered || o.n == Some(i as u32 + 1));
    if out.len() < 2 || out.iter().filter(|o| o.cursor).count() != 1 || !in_order || out.iter().any(|o| o.n.is_some() != numbered) {
        return vec![];
    }
    out
}

pub fn permission_shown(rows: &[String]) -> bool {
    !permission_title(rows).is_empty()
}

/// The question line of what the pane waits for, by its `ui`: the dialog title (trust, dialog, held) or the permission
/// question; "" when the pane waits for nothing, or the title line is not on screen (a trust dialog is also recognised
/// by its options alone).
pub fn attention_title(rows: &[String], ui: Ui) -> String {
    match ui {
        Ui::Trust | Ui::Dialog | Ui::Held => dialog_title(rows),
        Ui::Permission => permission_title(rows),
        Ui::Starting | Ui::Idle | Ui::Busy => String::new(),
    }
}

pub fn busy_shown(rows: &[String]) -> bool {
    tail_of(rows, STATUS_LINES).iter().any(|l| {
        let l = strip_box(l);
        match l.chars().next() {
            Some(c) => (c as u32 > 127 || c == '*') && l.to_lowercase().contains(BUSY_MARK),
            None => false,
        }
    })
}

/// Which dialog (if any) is on screen.
pub fn dialog_kind(rows: &[String]) -> Option<Ui> {
    if trust_options(rows) {
        return Some(Ui::Trust);
    }
    let t = dialog_title(rows);
    if !t.is_empty() {
        return Some(if trust_titles().is_match(&t) {
            Ui::Trust
        } else if t.to_lowercase().starts_with("another claude session") {
            Ui::Held
        } else {
            Ui::Dialog
        });
    }
    permission_shown(rows).then_some(Ui::Permission)
}

/// A typed, unsent draft in the input box: text after the prompt marker (or on its continuation lines) that is not
/// the dim placeholder. P0: the empty box shows a dim "Try ..." placeholder with the cursor at column 2.
pub fn draft_shown(s: &dyn Screen) -> bool {
    let rows = s.rows();
    let (nrows, ncols) = s.size();
    let from = rows.len().saturating_sub(14);
    // the input box has a rule right above it: a "❯ message" in the history or a "❯ 1. Yes" option has none
    let Some(prompt_row) = (from.max(1)..rows.len()).rev().find(|&r| {
        rows[r].trim_start().starts_with(PROMPT) && rows[r - 1].trim_start().starts_with('─')
    }) else {
        return false;
    };
    for r in prompt_row..rows.len().min(nrows as usize) {
        if r > prompt_row && matches!(rows[r].trim_start().chars().next(), Some('─') | Some('╌') | None) {
            break;
        }
        let mut seen_marker = r > prompt_row;
        for c in 0..ncols {
            let Some(cell) = s.cell(r as u16, c) else { break };
            let t = cell.text.as_str();
            if t.is_empty() || t.chars().all(|ch| ch.is_whitespace()) {
                continue;
            }
            if !seen_marker {
                seen_marker = t == "❯";
                continue;
            }
            if !cell.dim {
                return true;
            }
        }
    }
    false
}

/// S1: what claude's hooks said.
#[derive(Default, Clone, Debug)]
pub struct S1 {
    pub busy: bool,
    pub submits: u64,
    pub stops: u64,
    pub session_id: Option<String>,
    pub transcript: Option<String>,
    pub attention: Option<String>,
    pub ended: bool,
    pub last: Option<(String, Instant)>,
}

impl S1 {
    pub fn on_hook(&mut self, event: &str, payload: &Value) {
        if let Some(s) = payload.get("session_id").and_then(Value::as_str) {
            self.session_id = Some(s.to_string());
        }
        if let Some(s) = payload.get("transcript_path").and_then(Value::as_str) {
            self.transcript = Some(s.to_string());
        }
        match event {
            "SessionStart" => self.ended = false,
            "UserPromptSubmit" => {
                self.busy = true;
                self.submits += 1;
                self.attention = None;
            }
            // a tool hook after Stop (hooks are separate processes) must not make an idle pane busy
            "PreToolUse" | "PostToolUse" => {
                if self.busy {
                    self.attention = None;
                }
            }
            "Notification" => self.attention = Some(payload.get("message").and_then(Value::as_str).unwrap_or("").to_string()),
            "Stop" => {
                self.busy = false;
                self.stops += 1;
                self.attention = None;
            }
            "SessionEnd" => {
                self.ended = true;
                self.busy = false;
            }
            _ => {}
        }
        self.last = Some((event.to_string(), Instant::now()));
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub quiet_idle_ms: u64,
    pub busy_send_ms: u64,
    /// S1 says busy but the screen shows the idle prompt: healed after this much PTY silence (Esc sends no Stop: P0)
    pub heal_screen_ms: u64,
    /// S1 says busy, prompt shown, whatever else: healed after this much silence
    pub heal_any_ms: u64,
}

impl Default for Timing {
    fn default() -> Self {
        Timing { quiet_idle_ms: 300, busy_send_ms: 2000, heal_screen_ms: 2000, heal_any_ms: 20_000 }
    }
}

pub struct Inputs<'a> {
    pub rows: &'a [String],
    pub s1: &'a S1,
    pub quiet_ms: u64,
    pub since_send_ms: Option<u64>,
    /// a typed, unsent draft is in the input box (it proves the box exists even when the prompt row has scrolled out of the tail)
    pub draft: bool,
}

/// Result of the detector plus the raw signals (for the state op and tests).
#[derive(Debug, Clone)]
pub struct Verdict {
    pub ui: Ui,
    pub s3_busy: bool,
    pub prompt: bool,
    pub healed: bool,
}

pub fn ui(i: &Inputs, t: &Timing) -> Verdict {
    if let Some(d) = dialog_kind(i.rows) {
        return Verdict { ui: d, s3_busy: false, prompt: false, healed: false };
    }
    let prompt = prompt_shown(i.rows) || i.draft;
    let s3 = busy_shown(i.rows);
    let recent = i.since_send_ms.map_or(false, |m| m < t.busy_send_ms);
    let mut healed = false;
    let s1 = i.s1.busy && {
        let heal = prompt && ((!s3 && i.quiet_ms >= t.heal_screen_ms) || i.quiet_ms >= t.heal_any_ms);
        healed = heal;
        !heal
    };
    let busy = s3 || recent || s1;
    let idle_known = i.s1.stops > 0 && !i.s1.busy;
    let ui = if busy {
        Ui::Busy
    } else if prompt && (i.quiet_ms >= t.quiet_idle_ms || idle_known) {
        Ui::Idle
    } else {
        Ui::Starting
    };
    Verdict { ui, s3_busy: s3, prompt, healed }
}
