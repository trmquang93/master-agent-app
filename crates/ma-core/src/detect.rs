//! Pane state from three signals: S1 claude hooks, S3 the screen (+ PTY activity). The S3 rules are a 1:1 port of
//! worker_tmux.py (busy_shown, prompt_shown, dialog_title, trust_options): the same fixtures must give the same answers.
//! Precedence: dialog (S3 only: no session exists yet) > busy > idle > starting.
use crate::question::{self, RowKind};
use crate::screen::Screen;
use ma_agent::codex::Codex;
pub use ma_agent::{DialogOption, Screens};
use ma_proto::{AgentKind, Ui};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use std::time::Instant;

const PROMPT: char = '❯';
const BUSY_MARK: &str = "esc to interrupt";
const STATUS_LINES: usize = 6;
const LIVE_LINES: usize = 16;

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

const TRUST_OPTION: &str = r"(?:No, exit|Yes, I trust this (?:folder|repository)|Yes, I accept)";

fn dialog_titles() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^(?:Quick safety check:\s*)?(?:Is this a project you created or one you trust|Do you trust the files|Trust this (?:folder|repository)\?|WARNING: Claude Code running in Bypass Permissions mode|Bypass Permissions mode|Another Claude session sent a message|Resume on another account\?$)")
}
fn trust_titles() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^(?:Quick safety check:\s*)?(?:Is this a project you created or one you trust|Do you trust the files|Trust this (?:folder|repository)\?)")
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
/// "No, exit" / "Yes, I trust this folder" (in a git worktree: "… this repository"), with the cursor in front of it or not (capture 1) and the option text (capture 2)
fn trust_option_line() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^([❯>]\s*)?(No, exit|Yes, I trust this (?:folder|repository))$")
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

/// `live_lines`, each with how far in its text starts.
fn live_indented(rows: &[String]) -> Vec<(&str, usize)> {
    let indent = |l: &str| {
        let inner = l.trim_start_matches(['│', '|']);
        inner.len() - inner.trim_start().len()
    };
    tail_of(rows, LIVE_LINES).into_iter().map(|l| (strip_box(l), indent(l))).collect()
}

/// A title line, then a list with the highlight on a choice, and under it only the rest of the list and its footer. A choice too long for the
/// pane goes on in a line set in past the numbers.
fn asks_under(rows: &[String], titles: &Regex) -> String {
    let tail = live_indented(rows);
    for (i, (line, _)) in tail.iter().enumerate() {
        if !titles.is_match(line) {
            continue;
        }
        let rest = &tail[i + 1..];
        if let Some(c) = rest.iter().position(|(l, _)| cursor_option().is_match(l)) {
            if rest[c + 1..].iter().all(|(l, indent)| l.is_empty() || *indent >= 5 || list_or_footer().is_match(l)) {
                return line.to_string();
            }
        }
    }
    String::new()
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
        && owner_options(rows).is_empty()
}

pub const OWNER_TITLE: &str = "This session belongs to another account";
/// What claude asks next, once "Copy to <email> and continue" is chosen (2.1.358): "Copy this session to <email>?", "Continue" / "Go Back".
pub const COPY_TITLE_START: &str = "Copy this session to ";
/// The window's own question before it resumes sessions on another account (master-agent's `ask-resume`).
pub const RESUME_TITLE: &str = "Resume on another account?";

fn copy_title(l: &str) -> bool {
    l.starts_with(COPY_TITLE_START) && l.ends_with('?')
}

/// claude's question before it goes on with a session another account started (2.1.358): the title, who is who, three unnumbered choices with
/// the highlight on "Exit Claude Code", a footer. It has a `▔` rule, not the input box's `─`, so nothing else tells it from an idle screen: a
/// "continue" typed into it would end claude.
fn owner_options(rows: &[String]) -> Vec<DialogOption> {
    let lines: Vec<&str> = rows.iter().map(|l| l.trim_end()).filter(|l| !l.is_empty()).collect();
    let Some(footer) = lines.last().filter(|l| strip_box(l).to_lowercase().starts_with("enter to confirm")).map(|_| lines.len() - 1) else { return vec![] };
    let Some(title) = lines[..footer].iter().rposition(|l| strip_box(l) == OWNER_TITLE || copy_title(strip_box(l))) else { return vec![] };
    // the first choice of each of the two questions
    let first = |l: &str| if copy_title(strip_box(lines[title])) { l == "Continue" } else { l.ends_with("Exit Claude Code") };
    let Some(at) = lines[title..footer].iter().position(|l| first(strip_box(l).trim_start_matches(['❯', '>', ' ']))).map(|i| i + title) else { return vec![] };
    lines[at..footer]
        .iter()
        .map(|l| {
            let l = strip_box(l);
            let cursor = l.starts_with(['❯', '>']);
            let text = l.trim_start_matches(['❯', '>', ' ']);
            match numbered_option().captures(text) {
                Some(c) => DialogOption { n: c[2].parse().ok(), text: c[3].to_string(), cursor },
                None => DialogOption { n: None, text: text.to_string(), cursor },
            }
        })
        .collect()
}

/// The title line of a dialog that is on screen, else "".
pub fn dialog_title(rows: &[String]) -> String {
    if !owner_options(rows).is_empty() {
        let title = rows.iter().rev().map(|l| strip_box(l)).find(|l| *l == OWNER_TITLE || copy_title(l));
        return title.unwrap_or(OWNER_TITLE).to_string();
    }
    asks_under(rows, dialog_titles())
}

/// A tool-permission question ("Do you want to proceed?" + numbered options): its title line, else "".
pub fn permission_title(rows: &[String]) -> String {
    asks_under(rows, permission_titles())
}

fn numbered_option() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^([❯>]\s*)?(\d+)\.\s+(\S.*)$")
}

/// The choices of the dialog on screen, in order, for the phone's buttons: the numbered list of a permission question or of a dialog that numbers
/// its choices, or the two unnumbered trust choices. A long choice that wraps onto indented lines is one choice. Empty (never a guess) when the
/// screen is not one of those, the list is not 1..n, or the highlight is not on exactly one choice: the page then offers plain keys.
pub fn dialog_options(rows: &[String], ui: Ui) -> Vec<DialogOption> {
    if ui == Ui::Dialog {
        let owner = owner_options(rows);
        if !owner.is_empty() {
            return owner;
        }
    }
    let lines = live_indented(rows);
    let title = match ui {
        Ui::Permission => permission_titles(),
        Ui::Trust => trust_titles(),
        Ui::Dialog | Ui::Held => dialog_titles(),
        Ui::Starting | Ui::Idle | Ui::Busy => return vec![],
    };
    // the options come after the title; a trust dialog without its title line is found by its options alone
    // the last title line: what a command shows above the real question can quote a question and choices of its own
    let start = lines.iter().rposition(|(l, _)| title.is_match(l)).map(|i| i + 1).or_else(|| (ui == Ui::Trust).then(|| lines.iter().position(|(l, _)| trust_option_line().is_match(l))).flatten());
    let Some(start) = start else { return plain_options(rows, ui) };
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
        return plain_options(rows, ui);
    }
    out
}

/// The choices of a dialog no title rule names (see [`plain_dialog`]), for a screen whose title no rule knows.
fn plain_options(rows: &[String], ui: Ui) -> Vec<DialogOption> {
    match ui {
        Ui::Dialog | Ui::Trust | Ui::Permission => plain_dialog(rows).map(|p| p.options).unwrap_or_default(),
        _ => vec![],
    }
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

/// Claude Code's side of [`Screens`]: the rules of this file.
pub struct Claude;

impl Screens for Claude {
    fn dialog_kind(&self, rows: &[String]) -> Option<Ui> {
        dialog_kind(rows)
    }
    fn title(&self, rows: &[String], ui: Ui) -> String {
        attention_title(rows, ui)
    }
    fn options(&self, rows: &[String], ui: Ui) -> Vec<DialogOption> {
        dialog_options(rows, ui)
    }
    fn body(&self, rows: &[String], ui: Ui) -> (Vec<String>, bool) {
        let a = ask_as(rows, ui);
        (a.body, a.whole)
    }
    fn input_box(&self, rows: &[String]) -> bool {
        box_rows(rows).is_some()
    }
    fn box_text(&self, rows: &[String]) -> String {
        box_text(rows)
    }
    fn draft(&self, rows: &[String], cell: &ma_agent::CellAt) -> bool {
        if shell_row(rows).is_some() {
            return true;
        }
        let Some(prompt_row) = prompt_row(rows) else { return false };
        for r in box_rows(rows).into_iter().flatten() {
            let mut seen_marker = r > prompt_row;
            let mut c = 0;
            while let Some((t, dim)) = cell(r, c) {
                c += 1;
                if t.is_empty() || t.chars().all(|ch| ch.is_whitespace()) {
                    continue;
                }
                if !seen_marker {
                    seen_marker = t == "❯";
                    continue;
                }
                if !dim {
                    return true;
                }
            }
        }
        false
    }
    fn busy(&self, rows: &[String]) -> bool {
        busy_shown(rows)
    }
}

/// The screen rules of the agent in a pane.
pub fn rules(agent: AgentKind) -> &'static dyn Screens {
    match agent {
        AgentKind::Claude => &Claude,
        AgentKind::Codex => &Codex,
    }
}

/// The question a pane waits on, as somebody away from the screen (a phone, the master) is shown it. `id` names all of its content, not the
/// highlight: two commands under the same "Do you want to proceed?" / "Yes" have two ids, and an answer is taken only for the id that was shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub id: String,
    pub kind: Ui,
    pub title: String,
    /// what it asks about: the dialog's lines above the question line (the tool, the command, its description)
    pub body: Vec<String>,
    /// empty when the choices cannot be read for certain: plain keys then
    pub options: Vec<DialogOption>,
    /// Everything that would be approved is in here: the dialog is on screen from its first line, claude says nothing is left out, and its
    /// choices could be read. false: somebody away from the screen cannot be shown the question, and must not approve it.
    pub whole: bool,
    /// `body` is not the screen's lines but the request the dialog asks about, told by its hook (see [`from_request`])
    pub exact: bool,
    /// claude's question tool: its questions and choices, for a device that can draw them. `options` are its rows, in the same order.
    pub form: Option<question::Form>,
}

/// A question of claude's question tool. `options` say each choice in full, for a device that knows nothing of forms, and end in a way
/// to cancel; the id is over what the form says and not over how it is drawn, so neither the highlight nor the pane's width changes it.
fn form_ask(read: question::Read) -> Ask {
    let question::Read { mut form, whole, .. } = read;
    if !form.review {
        form.rows.push(question::Row { kind: RowKind::Cancel, label: "Cancel".into(), ..Default::default() });
    }
    let mut h = Sha256::new();
    let mut part = |p: &str| {
        h.update((p.len() as u64).to_be_bytes());
        h.update(p.as_bytes());
    };
    // (how much can be typed is the pane's size, not the question)
    let max = std::mem::take(&mut form.max);
    part(&serde_json::to_string(&form).unwrap_or_default());
    form.max = max;
    let id = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    let options = form
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let mark = match (form.multi, r.on) {
                (true, true) => "[x] ",
                (true, false) => "[ ] ",
                (false, true) => "✔ ",
                (false, false) => "",
            };
            let text = match r.kind {
                RowKind::Choice if r.desc.is_empty() => format!("{mark}{}", r.label),
                RowKind::Choice => format!("{mark}{}: {}", r.label, r.desc.split_whitespace().collect::<Vec<_>>().join(" ")),
                RowKind::Other if form.text.is_empty() => "Type something (on the Mac, or update the app)".to_string(),
                RowKind::Other => format!("{mark}Typed: {}", form.text),
                RowKind::Next => "Next question".to_string(),
                RowKind::Submit => "Submit".to_string(),
                RowKind::Cancel => "Cancel the question".to_string(),
            };
            let n = matches!(r.kind, RowKind::Choice | RowKind::Other).then_some(i as u32 + 1);
            DialogOption { n, text, cursor: r.cursor }
        })
        .collect();
    let mut body = vec![];
    if !form.tabs.is_empty() {
        let tabs: Vec<String> = form.tabs.iter().enumerate().map(|(i, t)| {
            let name = if t.done { format!("{} ✔", t.h) } else { t.h.clone() };
            if form.at == Some(i) { format!("[{name}]") } else { name }
        }).collect();
        body.push(tabs.join(" · "));
    } else if !form.header.is_empty() {
        body.push(form.header.clone());
    }
    body.extend(form.answers.iter().map(|a| format!("{}: {}", a.h, a.a)));
    Ask { id, kind: Ui::Dialog, title: form.question.clone(), body, options, whole, exact: true, form: Some(form) }
}

// ---- a dialog no hook and no known title names ---------------------------------------------------------------------------------------

/// A boxed dialog on screen that neither a hook nor a known title names: a rule opens its box, what it says (a heading and a question),
/// a list of choices with one highlighted, and a footer that says how to answer. Claude Code's "Plugin recommendation" dialog is one:
/// a command it suggests a plugin for prints a hint and no hook says the dialog is up (2.1.358).
struct Plain {
    /// the question (the line ending in '?' just above the choices), else the heading
    title: String,
    /// the heading and what the dialog says before the question
    body: Vec<String>,
    options: Vec<DialogOption>,
    /// a mark in the box says part of it is left out
    cut: bool,
}

/// A numbered choice of a plain dialog: the highlight marker before its number, the number and the text. A line set in past the number
/// continues the choice above it.
fn plain_option(l: &str) -> Option<(bool, u32, String)> {
    static R: OnceLock<Regex> = OnceLock::new();
    let c = re(&R, r"^([❯>›]\s+)?(\d{1,2})\.\s+(\S.*)$").captures(l.trim_start())?;
    Some((c.get(1).is_some(), c[2].parse().ok()?, c[3].trim_end().to_string()))
}

fn cursor_marker(t: &str) -> bool {
    t.starts_with(['❯', '›']) || t.strip_prefix('>').is_some_and(|r| r.starts_with(' '))
}

fn box_border(t: &str) -> bool {
    t.chars().all(|c| matches!(c, '╌' | '─' | '╭' | '╮' | '╰' | '╯' | '▔'))
}

/// The footer that says how a dialog is answered ("enter to confirm · esc to cancel"), as its first row and its words, joined when a
/// narrow pane wraps it onto two lines.
fn plain_footer(rows: &[String]) -> Option<usize> {
    let end = rows.iter().rposition(|l| !l.trim().is_empty())?;
    let mut idx: Vec<usize> = vec![];
    let mut i = end as isize;
    while i >= 0 && idx.len() < 3 {
        if rows[i as usize].trim().is_empty() {
            if !idx.is_empty() {
                break;
            }
        } else {
            idx.push(i as usize);
        }
        i -= 1;
    }
    idx.reverse();
    let words = ["enter to confirm", "enter to select", "enter to submit", "enter to toggle", "enter to switch", "tab to amend", "space to select", "space to toggle"];
    (0..idx.len()).find_map(|from| {
        let said = idx[from..].iter().map(|&k| rows[k].trim()).collect::<Vec<_>>().join(" ").to_lowercase();
        (said.contains("esc to cancel") && words.iter().any(|w| said.contains(w))).then_some(idx[from])
    })
}

/// The dialog a screen shows whose title no rule names: its choices (numbered, or a list of short choices one of which has the
/// highlight) and the words above them. None unless a rule opens the box and a footer closes it, with one highlighted choice and at least two.
fn plain_dialog(rows: &[String]) -> Option<Plain> {
    // a dialog quoted in the transcript has the input box under it
    if input_box_shown(rows) {
        return None;
    }
    let footer = plain_footer(rows)?;
    let footer_end = rows.iter().rposition(|l| !l.trim().is_empty())?;
    let last = (0..footer).rev().find(|&i| {
        let t = rows[i].trim();
        !t.is_empty() && !is_rule(t) && !box_border(t)
    })?;
    // choices, walking up from the footer: numbered ones, an indented line under a choice belonging to it
    let mut found: Vec<(usize, DialogOption)> = vec![];
    let mut pending: Vec<String> = vec![];
    let mut digit_col = 0usize;
    let mut i = last as isize;
    let mut numbered = true;
    while i >= 0 {
        let raw = rows[i as usize].as_str();
        let t = raw.trim();
        if t.is_empty() || is_rule(t) || box_border(t) {
            break;
        }
        if let Some((cursor, n, text)) = plain_option(raw) {
            let full = if pending.is_empty() { text } else {
                let mut parts = vec![text];
                parts.extend(pending.iter().rev().cloned());
                parts.join(" ")
            };
            pending.clear();
            digit_col = raw.chars().take_while(|c| !c.is_ascii_digit()).count();
            found.push((i as usize, DialogOption { n: Some(n), text: full, cursor }));
            i -= 1;
            continue;
        }
        let indent = raw.chars().take_while(|c| *c == ' ').count();
        let cont = !cursor_marker(t) && pending.len() < 6 && if found.is_empty() { indent >= 3 } else { numbered && indent > digit_col };
        if cont {
            pending.push(t.to_string());
            i -= 1;
            continue;
        }
        break;
    }
    let mut options: Vec<DialogOption> = vec![];
    let mut first_row = 0usize;
    if numbered && pending.is_empty() && found.len() >= 2 {
        let ordered: Vec<(usize, DialogOption)> = found.iter().rev().cloned().collect();
        let in_order = ordered.iter().enumerate().all(|(k, (_, o))| o.n == Some(k as u32 + 1));
        if in_order && ordered.iter().filter(|(_, o)| o.cursor).count() == 1 {
            first_row = ordered[0].0;
            options = ordered.into_iter().map(|(_, o)| o).collect();
        }
    }
    if options.is_empty() {
        // unnumbered choices: a short block of lines just above the footer, the highlight on one of them
        let mut block: Vec<&str> = vec![];
        let mut j = last as isize;
        while j >= 0 {
            let raw = rows[j as usize].as_str();
            let t = raw.trim();
            if t.is_empty() || is_rule(t) || box_border(t) {
                break;
            }
            block.push(t);
            j -= 1;
        }
        block.reverse();
        let ok = (2..=8).contains(&block.len())
            && block.iter().all(|t| !t.contains("  ") && t.chars().count() <= 60 && !t.ends_with(['.', '!', ';']))
            && block.iter().all(|t| plain_option(t).is_none() && !cut_mark().is_match(t))
            && block.iter().filter(|t| cursor_marker(t)).count() == 1;
        if !ok {
            return None;
        }
        for (k, t) in block.iter().enumerate() {
            let cursor = cursor_marker(t);
            let text = t.trim_start_matches(['❯', '›', '>']).trim();
            options.push(DialogOption { n: None, text: text.to_string(), cursor });
            if k == 0 {
                first_row = last - (block.len() - 1);
            }
        }
    }
    let rule_at = rows[..first_row].iter().rposition(|l| is_rule(l.trim()))?;
    let cut = rows[rule_at..=footer_end].iter().any(|l| cut_mark().is_match(strip_box(l)));
    // what the box says, between the rule and the choices, without blank lines; the question is the last line ending in '?'
    let mut said: Vec<String> = vec![];
    for l in &rows[rule_at + 1..first_row] {
        let t = l.trim();
        let t = t.strip_prefix('│').unwrap_or(t);
        let t = t.trim_end().strip_suffix('│').unwrap_or(t).trim();
        if t.is_empty() || box_border(t) {
            continue;
        }
        said.push(t.to_string());
    }
    let (title, body) = match said.last().filter(|l| l.ends_with('?')) {
        Some(q) => (q.clone(), said[..said.len() - 1].to_vec()),
        None => (said.first()?.clone(), said[1..].to_vec()),
    };
    Some(Plain { title, body, options, cut })
}

/// [`plain_dialog`] as a question: the id is over what it says and not over the highlight, so moving the highlight is the same question.
fn plain_ask(rows: &[String], kind: Ui) -> Option<Ask> {
    let p = plain_dialog(rows)?;
    let mut h = Sha256::new();
    let mut part = |s: &str| {
        h.update((s.len() as u64).to_be_bytes());
        h.update(s.as_bytes());
    };
    part(&format!("{kind:?}"));
    part(&p.title);
    p.body.iter().for_each(|l| part(l));
    p.options.iter().for_each(|o| {
        part(&o.text);
        part(&o.n.map_or(String::new(), |n| n.to_string()));
    });
    let id = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    Some(Ask { id, kind, title: p.title, body: p.body, options: p.options, whole: !p.cut, exact: false, form: None })
}

/// MCP elicitation: the Elicitation hook says the server asks (its message and schema), the screen holds the fields (their values are
/// typed on the Mac) and the "Accept"/"Decline" choices. Every row the highlight can stand on is a choice the phone can pick; Enter
/// takes it, and Decline is the same as Esc.
fn elicitation_ask(rows: &[String], el: &Value) -> Option<Ask> {
    // the box starts below the rule above "MCP server … requests your input": the transcript above it holds lines of its own that read
    // like a field ("❯ Run the Bash tool to run exactly: …") and a highlight of their own
    let msg_at = rows.iter().position(|l| l.contains("requests your input"))?;
    let start = rows[..msg_at].iter().rposition(|l| is_rule(l.trim())).map_or(msg_at, |r| r + 1);
    let footer = rows.iter().rposition(|l| l.trim().to_lowercase().contains("esc to cancel"))?;
    let choices_at = rows[..footer].iter().rposition(|l| l.contains("Accept") && l.contains("Decline")).filter(|a| *a >= start)?;
    let line = rows[choices_at].trim();
    let marker = line.find(['❯', '›', '>']);
    let accept_at = line.find("Accept")?;
    let (accept_cursor, decline_cursor) = match marker {
        Some(p) if p < accept_at => (true, false),
        Some(p) if p > accept_at => (false, true),
        _ => (false, false),
    };
    static FIELD: OnceLock<Regex> = OnceLock::new();
    let field = re(&FIELD, r"^([❯>›]\s+)?([A-Za-z][\w .()/-]*\*?:)\s*(.*)$");
    let mut options: Vec<DialogOption> = vec![];
    let cut = rows[start..=footer].iter().any(|l| cut_mark().is_match(strip_box(l)));
    for l in &rows[start..choices_at] {
        let t = l.trim();
        if t.contains("://") || t.starts_with("http") {
            continue;
        }
        if let Some(c) = field.captures(t) {
            if c[2].len() <= 40 {
                let value = c[3].trim();
                let name = c[2].trim();
                let text = if value.is_empty() { name.to_string() } else { format!("{name} {value}") };
                options.push(DialogOption { n: None, text, cursor: c.get(1).is_some() });
            }
        }
    }
    options.push(DialogOption { n: None, text: "Accept".into(), cursor: accept_cursor });
    options.push(DialogOption { n: None, text: "Decline".into(), cursor: decline_cursor });
    if options.iter().filter(|o| o.cursor).count() != 1 {
        return None;
    }
    let server = el["mcp_server_name"].as_str().unwrap_or("");
    let title = el["message"].as_str().filter(|m| !m.is_empty()).unwrap_or("MCP server asks for input").to_string();
    let mut body = vec![format!("MCP server “{server}” requests your input")];
    if let Some(url) = el["url"].as_str().filter(|u| !u.is_empty()) {
        body.push(url.to_string());
    }
    // a field the hook names that the screen does not draw (its schema scrolled, or another dialog is up)
    let required: Vec<&str> = el["requested_schema"]["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if let Some(props) = el["requested_schema"]["properties"].as_object() {
        for (key, v) in props {
            let drawn = options.iter().any(|o| o.text.to_lowercase().starts_with(&key.to_lowercase()));
            if !drawn {
                let name = v["title"].as_str().unwrap_or(key);
                let star = if required.iter().any(|r| r == key) { "*" } else { "" };
                let kind = v["type"].as_str().unwrap_or("text");
                body.push(format!("{name}{star} ({kind})"));
            }
        }
    }
    let mut h = Sha256::new();
    let mut part = |s: &str| {
        h.update((s.len() as u64).to_be_bytes());
        h.update(s.as_bytes());
    };
    part("Dialog");
    part(&title);
    body.iter().for_each(|l| part(l));
    // an empty field's placeholder changes as the highlight comes and goes ("Type something…" focused, "not set" not): not its content
    let content = |t: &str| t.trim_end_matches(" Type something…").trim_end_matches(" not set").trim().to_string();
    options.iter().for_each(|o| part(&content(&o.text)));
    let id = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    Some(Ask { id, kind: Ui::Dialog, title, body, options, whole: !cut, exact: true, form: None })
}

/// Characters that are not seen, or that reorder what is: with one of them a screen need not say what the command does.
pub fn unseen(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

impl Ask {
    /// Why somebody who is not at this screen cannot be shown exactly what this question would approve, if they cannot: they may then
    /// only cancel it. None: it is all there.
    pub fn blind(&self) -> Option<&'static str> {
        if !self.whole {
            return Some("cut");
        }
        let mut shown = std::iter::once(&self.title).chain(&self.body).chain(self.options.iter().map(|o| &o.text));
        shown.any(|t| t.chars().any(unseen)).then_some("unseen")
    }
}

/// claude's own words for "there is more than you see": a scrolled dialog or list ("↑ 38 more lines", "↓ 2 more") and an edit too large to draw.
fn cut_mark() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^(?:[↑↓]\s*\d+ more\b|The diff (?:doesn't|may not) show all\b|One-time Yes only\b)|\bmore lines? of this prompt are (?:above|below)\b")
}
fn first_option() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^(?:[❯>]\s*)?(?:1\.\s|No, exit$|Yes, I trust this (?:folder|repository)$)")
}

/// A rule of the full line: it opens a dialog's box (what the box shows is indented, so a command cannot draw one).
fn is_rule(l: &str) -> bool {
    l.len() > 8 && l.trim_end().chars().all(|c| c == '─')
}

/// claude counts down inside a dialog of a session nobody sits at ("⚠ Claude Code will automatically block this request in 1:59, …",
/// wrapped on a narrow pane; the question tool's "auto-continue in 19s · any key to stay"). The seconds are not part of the question: hashed
/// as they run, they gave it a new id every second and no tap could name it. Only these sentences, whole and outside the box's border (what a
/// command quotes stands behind it), lose their numbers, and only for the id: a device is shown the time.
fn still(lines: &[String]) -> Vec<String> {
    static COUNTDOWN: OnceLock<Regex> = OnceLock::new();
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    let countdown = re(&COUNTDOWN, r"^(?:⚠ Claude Code will automatically block this request in \d+:\d\d, to avoid holding up an unattended session|auto-continue in \d+s · any key to stay)$");
    let number = re(&NUMBER, r"\d+");
    let mut out = lines.to_vec();
    for (i, line) in lines.iter().enumerate() {
        let start = line.trim_start();
        if !start.starts_with('⚠') && !start.starts_with("auto-continue") {
            continue;
        }
        let mut said = String::new();
        for (j, l) in lines.iter().enumerate().skip(i).take_while(|(_, l)| !l.trim().is_empty()) {
            if !said.is_empty() {
                said.push(' ');
            }
            said.push_str(l.trim());
            if countdown.is_match(&said) {
                for k in i..=j {
                    out[k] = number.replace_all(&lines[k], "0").into_owned();
                }
                break;
            }
        }
    }
    out
}

pub fn ask(rows: &[String], s1: &S1) -> Option<Ask> {
    if s1.agent == AgentKind::Codex {
        let kind = Codex.dialog_kind(rows)?;
        let mut ask = ask_for(s1.agent, rows, kind);
        codex_question(&mut ask, s1);
        codex_request(&mut ask, rows, s1);
        return Some(ask);
    }
    let kind = dialog_kind(rows).or_else(|| question_shown(rows, s1).then_some(Ui::Dialog))?;
    if kind == Ui::Dialog {
        if let Some(el) = s1.elicitation.as_ref() {
            if let Some(a) = elicitation_ask(rows, el) {
                return Some(a);
            }
        }
    }
    let mut ask = ask_as(rows, kind);
    // the call the hook told of, on screen: its own words. (A question that starts "Do you want to" reads like a permission one.)
    let asked = s1.question.as_ref().filter(|_| matches!(kind, Ui::Dialog | Ui::Permission));
    if let Some(form) = asked.and_then(|q| question::read(rows, Some(q))).filter(|r| r.told) {
        return Some(form_ask(form));
    }
    if !ask.whole {
        from_request(&mut ask, rows, s1);
    }
    Some(ask)
}

// ---- a Bash dialog that is taller than the pane ---------------------------------------------------------------------------------------

/// The longest command that is sent to somebody away from the screen to approve.
const MAX_COMMAND: usize = 32 * 1024;
/// Less of the command than this on screen (blanks not counted) does not say whose dialog it is.
const MIN_TAIL: usize = 20;
/// Requests kept at once. More than this and none is trusted until the turn's batch ends.
const MAX_REQUESTS: usize = 32;

/// A tool call nothing has settled yet: a Bash call its PreToolUse hook told of, or any call a PermissionRequest hook asked about.
#[derive(Clone, Debug)]
pub struct Request {
    tool: String,
    input: Value,
    /// a PermissionRequest hook asked about it: only such a one is ever shown as a question
    asked: bool,
    /// its dialog was on screen: once the screen shows something else, it is answered
    on_screen: bool,
}

/// What is left of a Bash permission dialog whose top has scrolled off the pane.
struct CutBash<'a> {
    /// the visible end of the command, without blanks: claude wraps and indents it as the pane is wide
    tail: String,
    /// the lines between the command and the question (claude's warnings): all on screen
    below: &'a [String],
}

fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The screen as the end of a Bash permission dialog: claude's own "↑ N more lines" under the choices, the command in its │ box, closed by a
/// dashed rule. None for anything else, or when claude leaves out something that is not above the pane's top edge.
fn cut_bash(rows: &[String]) -> Option<CutBash<'_>> {
    static ABOVE: OnceLock<Regex> = OnceLock::new();
    let above = re(&ABOVE, r"^↑\s*\d+ more lines?$");
    let title = permission_title(rows);
    if title != "Do you want to proceed?" || dialog_options(rows, Ui::Permission).is_empty() {
        return None;
    }
    let at = rows.iter().rposition(|l| strip_box(l) == title)?;
    let after = &rows[at + 1..];
    if !after.iter().any(|l| above.is_match(l.trim())) || after.iter().any(|l| l.trim_start().starts_with('↓')) {
        return None;
    }
    let body = &rows[..at];
    if body.iter().any(|l| is_rule(l) || (!l.trim_start().starts_with('│') && cut_mark().is_match(l.trim()))) {
        return None;
    }
    let dashed = |l: &String| !l.trim().is_empty() && l.trim().chars().all(|c| c == '╌');
    let mut start = 0;
    for (end, _) in body.iter().enumerate().filter(|(_, l)| dashed(l)) {
        let said: Vec<&str> = body[start..end].iter().map(|l| l.trim_start()).filter(|l| !l.is_empty()).collect();
        if !said.is_empty() && said.iter().all(|l| l.starts_with('│')) {
            let tail: String = said.iter().map(|l| squeeze(&l['│'.len_utf8()..])).collect();
            return (tail.chars().count() >= MIN_TAIL).then(|| CutBash { tail, below: &body[end + 1..] });
        }
        start = end + 1;
    }
    None
}

impl Request {
    fn drawn(&self, cut: &CutBash) -> bool {
        self.tool == "Bash" && self.input["command"].as_str().is_some_and(|c| squeeze(c).ends_with(&cut.tail))
    }
}

/// A cut Bash dialog becomes a whole question when the hook told exactly which command it asks about: every pending call that ends like the
/// screen is the same command (claude waits for PreToolUse before it asks, so the call of the dialog drawn is among them even while its
/// PermissionRequest is still on the way), one of them was asked about, and no other tool waits for a permission (its dialog could be the one drawn). The id then names the request too, so
/// an answer is taken only for the very text that was shown. Otherwise the question stays cut.
fn from_request(ask: &mut Ask, rows: &[String], s1: &S1) {
    let Some(cut) = cut_bash(rows) else { return };
    if s1.requests_lost || s1.requests.iter().any(|r| r.tool != "Bash") {
        return;
    }
    let fits: Vec<&Request> = s1.requests.iter().filter(|r| r.drawn(&cut)).collect();
    let Some(Request { input, .. }) = fits.iter().copied().find(|r| r.asked) else { return };
    if fits.iter().any(|r| r.input["command"] != input["command"] || (r.asked && r.input != *input)) {
        return;
    }
    let (Some(command), Some(fields)) = (input["command"].as_str(), input.as_object()) else { return };
    // a control character (a return, an escape) would be dropped or obeyed on the way to a device: it would not read what runs
    let hidden = |s: &str| s.chars().any(|c| c.is_control() && c != '\n' && c != '\t');
    let mut body = vec!["Bash command".to_string()];
    let mut add = |text: &str| body.extend(text.split('\n').map(|l| l.replace('\t', "    ")));
    for (key, value) in fields.iter().filter(|(k, _)| *k != "command") {
        let value = value.as_str().map_or_else(|| value.to_string(), String::from);
        if hidden(&value) {
            return;
        }
        add(&if key == "description" { value } else { format!("{key}: {value}") });
    }
    if command.len() > MAX_COMMAND || hidden(command) {
        return;
    }
    if fields.len() > 1 {
        add("");
    }
    add(command);
    let said: Vec<&str> = cut.below.iter().map(|l| l.trim()).map(|l| l.strip_prefix('│').map_or(l, str::trim_start)).filter(|l| !l.is_empty()).collect();
    if !said.is_empty() {
        add("");
        add(&said.join("\n"));
    }
    let mut h = Sha256::new();
    h.update(ask.id.as_bytes());
    h.update(input.to_string().as_bytes());
    ask.id = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    (ask.body, ask.whole, ask.exact) = (body, true, true);
}

/// [`ask_as`] by the rules of the pane's agent.
pub fn ask_for(agent: AgentKind, rows: &[String], kind: Ui) -> Ask {
    if agent == AgentKind::Claude {
        return ask_as(rows, kind);
    }
    let r = rules(agent);
    let (title, options, (body, whole)) = (r.title(rows, kind), r.options(rows, kind), r.body(rows, kind));
    let mut h = Sha256::new();
    for part in [format!("{kind:?}"), title.clone()].iter().chain(options.iter().map(|o| &o.text)).chain(&body) {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    let id = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    Ask { id, kind, title, body, options, whole, exact: false, form: None }
}

/// Codex's question (its request_user_input tool, Plan mode): the screen holds the dialog, the PreToolUse hook holds the question as it was
/// asked, wording and option descriptions whole (the screen cuts a long one at its column). It stands for the screen only when the screen
/// asks the same question.
fn codex_question(ask: &mut Ask, s1: &S1) {
    if ask.kind != Ui::Dialog {
        return;
    }
    let Some(q) = s1.question.as_ref().and_then(|v| v["questions"].as_array()).and_then(|a| a.first()) else { return };
    let title = q["question"].as_str().map(str::trim).unwrap_or("");
    if title.is_empty() || ask.title.trim() != title {
        return;
    }
    let opts = q["options"].as_array();
    let split = |t: &str| -> (String, String) {
        static GAP: OnceLock<Regex> = OnceLock::new();
        let gap = re(&GAP, r"\s{2,}");
        match gap.splitn(t, 2).collect::<Vec<_>>().as_slice() {
            [l, d] => (l.trim().to_string(), d.trim().to_string()),
            _ => (t.trim().to_string(), String::new()),
        }
    };
    let mut changed = false;
    for o in &mut ask.options {
        let (label, shown) = split(&o.text);
        let said = opts.and_then(|a| a.iter().find(|h| h["label"].as_str().is_some_and(|l| l.trim() == label)));
        let desc = said.and_then(|h| h["description"].as_str()).map(str::trim).filter(|d| !d.is_empty()).map(String::from).unwrap_or(shown);
        let text = if desc.is_empty() { label } else { format!("{label}: {desc}") };
        if text != o.text {
            o.text = text;
            changed = true;
        }
    }
    if ask.title != title {
        ask.title = title.to_string();
        changed = true;
    }
    if changed {
        let mut h = Sha256::new();
        for part in [format!("{:?}", ask.kind), ask.title.clone()].iter().chain(ask.options.iter().map(|o| &o.text)).chain(&ask.body) {
            h.update((part.len() as u64).to_be_bytes());
            h.update(part.as_bytes());
        }
        ask.id = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    }
}

/// Codex draws an edit without its content and folds a long command: the PermissionRequest hook told the whole of it. It stands for the
/// screen only when exactly one request is pending and everything the screen shows of it is in that request.
fn codex_request(ask: &mut Ask, rows: &[String], s1: &S1) {
    if ask.kind != Ui::Permission || s1.requests_lost || ask.options.is_empty() {
        return;
    }
    let mut asked = s1.requests.iter().filter(|r| r.asked);
    let (Some(Request { tool, input, .. }), None) = (asked.next(), asked.next()) else { return };
    let Some(command) = input["command"].as_str() else { return };
    let hidden = |s: &str| s.chars().any(|c| (c.is_control() && c != '\n' && c != '\t') || unseen(c));
    let fits = if ask.title.contains("run the following command") && tool == "Bash" {
        // the command as drawn: from "$ " to the choices, folded lines aside. It must be how the request's command begins.
        let Some(from) = ask.body.iter().position(|l| l.trim_start().starts_with("$ ")) else { return };
        let shown: String = ask.body[from..].iter().map(|l| l.trim()).take_while(|l| !l.starts_with("[…")).map(squeeze).collect();
        shown.strip_prefix('$').is_some_and(|s| !s.is_empty() && squeeze(command).starts_with(s))
    } else if ask.title.contains("make the following edits") && tool == "apply_patch" {
        let drawn = rows.iter().filter_map(|l| l.trim().strip_prefix("Destination:")).map(str::trim).collect::<Vec<_>>();
        !drawn.is_empty() && drawn.iter().all(|d| command.contains(d))
    } else {
        false
    };
    if !fits || command.len() > MAX_COMMAND || hidden(command) {
        return;
    }
    let mut body = vec![];
    if let Some(d) = input["description"].as_str() {
        if hidden(d) {
            return;
        }
        body.extend([d.to_string(), String::new()]);
    }
    body.extend(command.split('\n').map(|l| l.replace('\t', "    ")));
    let mut h = Sha256::new();
    h.update(ask.id.as_bytes());
    h.update(input.to_string().as_bytes());
    ask.id = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    (ask.body, ask.whole, ask.exact) = (body, true, true);
}

/// `ask` for a caller that already knows the pane waits, and how (a window's copy of a daemon's pane has no hooks to tell it).
pub fn ask_as(rows: &[String], kind: Ui) -> Ask {
    let title = attention_title(rows, kind);
    // (no permission dialog passes: its footer is not a question's)
    if (kind == Ui::Dialog && title.is_empty()) || kind == Ui::Permission {
        if let Some(form) = question::read(rows, None) {
            return form_ask(form);
        }
    }
    // a dialog no rule names: what it says is its own title and body, and its choices are the ones on screen
    if title.is_empty() {
        if let Some(a) = plain_ask(rows, kind) {
            return a;
        }
    }
    let options = dialog_options(rows, kind);
    // the highlight marker is blanked, so moving the highlight does not read as another question; so is claude's dot before the call that is
    // running, which blinks. Indentation is kept. What the phone is shown keeps the marker: a screen shown without its choices read out
    // still has to say which one the highlight is on, and a move of it reaches the phone as a change of the body.
    let norm = |l: &String, marker: bool| match l.trim_start_matches([' ', '│', '|']).starts_with(PROMPT) {
        true if marker => l.clone(),
        true => l.replacen(PROMPT, " ", 1),
        false => l.strip_prefix(['⏺', '●']).map_or_else(|| l.clone(), |rest| format!(" {rest}")),
    };
    let lines: Vec<String> = rows.iter().map(|l| norm(l, false).trim_end().to_string()).collect();
    let display: Vec<String> = rows.iter().map(|l| norm(l, true).trim_end().to_string()).collect();
    // The dialog starts below the rule that opens its box. A question with no title line may have rules of its own: then it is the whole screen.
    let at = (!title.is_empty()).then(|| rows.iter().rposition(|l| strip_box(l) == title)).flatten();
    // (the other-account question's box opens with a `▔` rule)
    let top = at.and_then(|at| rows[..at].iter().rposition(|l| is_rule(l) || ((title == OWNER_TITLE || copy_title(&title)) && l.starts_with("▔▔▔▔▔▔▔▔")))).map_or(0, |r| r + 1);
    // A question nothing names is the whole screen: a device is shown it from the rule that opens its box, not the chat above it.
    let shown = match title.is_empty() {
        true => lines.iter().rposition(|l| first_option().is_match(strip_box(l))).and_then(|i| lines[..i].iter().rposition(|l| is_rule(l))).map_or(top, |r| r + 1),
        false => top,
    };
    let cut = lines[top..].iter().any(|l| cut_mark().is_match(strip_box(l)));
    let opened = match title.is_empty() {
        false => top > 0 && !options.is_empty(),
        true => lines.iter().position(|l| first_option().is_match(strip_box(l))).is_some_and(|i| lines[..i].iter().any(|l| is_rule(l))),
    };
    let mut h = Sha256::new();
    for part in [format!("{kind:?}"), title.clone()].iter().chain(options.iter().map(|o| &o.text)).chain(&still(&lines[shown..])) {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    // 24 hex characters: a run of 32 or more reads as a secret, and the tool output that carries the id is redacted
    let id = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    // A permission question ends its dialog: what it asks about is above it. Every other dialog opens with its title: what it asks about
    // (the folder, the message) is between the title and the choices.
    // without choices read out, the screen from the rule down is what the phone gets (the highlight's line among it)
    let end = if options.is_empty() {
        lines.len()
    } else {
        match (at, kind) {
            (Some(at), Ui::Trust | Ui::Dialog | Ui::Held) => lines.iter().rposition(|l| first_option().is_match(strip_box(l))).filter(|i| *i > at).unwrap_or(lines.len()),
            _ => at.unwrap_or(lines.len()),
        }
    };
    let body = display[shown..end]
        .iter()
        .enumerate()
        .filter(|(i, l)| Some(shown + i) != at && !l.trim().chars().all(|c| matches!(c, '╌' | '─' | '╭' | '╮' | '╰' | '╯')))
        .map(|(_, l)| l.clone())
        .collect();
    Ask { id, kind, title, body, options, whole: opened && !cut, exact: false, form: None }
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
    if permission_shown(rows) {
        return Some(Ui::Permission);
    }
    // a dialog no hook and no title rule names: a rule opens its box, choices with one highlighted, a footer that answers it
    plain_dialog(rows).map(|_| Ui::Dialog)
}

/// The first row of the input box. The box has a rule right above it: a "❯ message" in the history or a "❯ 1. Yes" option has none.
/// Looked for well above the bottom: a draft of many lines pushes its first row up.
fn prompt_row(rows: &[String]) -> Option<usize> {
    // counted from the last line with anything on it: a new session draws at the top of a tall screen
    let end = rows.iter().rposition(|r| !r.trim().is_empty()).map_or(0, |i| i + 1);
    let from = end.saturating_sub(30);
    (from.max(1)..end).rev().find(|&r| rows[r].trim_start().starts_with(PROMPT) && rows[r - 1].trim_start().starts_with('─'))
}

/// The input box in shell mode: `!` stands where the marker was (2.1.358). Whatever is typed there runs as a command, so the box is
/// never free for a message, empty or not.
fn shell_row(rows: &[String]) -> Option<usize> {
    let r = (1..rows.len()).rev().find(|&r| rows[r].strip_prefix('!').is_some_and(|t| t.chars().next().is_none_or(char::is_whitespace)) && rows[r - 1].starts_with('─'))?;
    // (claude's own box, when it is up, is lower than anything the history shows)
    prompt_row(rows).is_none_or(|p| p < r).then_some(r)
}

/// The rows of the input box, shell mode included: from the marker to the rule under it. A blank line of a draft does not end it;
/// only where no rule follows (part of a screen) does the first blank line.
pub fn box_rows(rows: &[String]) -> Option<std::ops::Range<usize>> {
    let from = shell_row(rows).or_else(|| prompt_row(rows))?;
    let below = |f: fn(&str) -> bool| (from + 1..rows.len()).find(|&r| f(&rows[r]));
    let end = below(|r| r.starts_with(['─', '╌'])).or_else(|| below(|r| r.trim().is_empty()));
    Some(from..end.unwrap_or(rows.len()))
}

/// What the first line of the input box holds, without the marker.
pub fn box_line(rows: &[String]) -> Option<&str> {
    prompt_row(rows).and_then(|p| rows[p].trim_start().strip_prefix(PROMPT)).map(str::trim)
}

/// Everything in the input box, without its marker ("" with no box; claude's dim placeholder counts, see [`draft_shown`]).
pub fn box_text(rows: &[String]) -> String {
    let Some(at) = prompt_row(rows) else { return String::new() };
    let lines = rows[at..].iter().enumerate().take_while(|(i, r)| *i == 0 || !r.trim_start().starts_with('─'));
    lines.map(|(i, r)| if i == 0 { r.trim_start().trim_start_matches(PROMPT) } else { r.as_str() }).collect::<Vec<_>>().join("\n")
}

/// claude's input box is on screen. A dialog or a question (AskUserQuestion) takes its place.
pub fn input_box_shown(rows: &[String]) -> bool {
    prompt_row(rows).is_some()
}

/// Claude Code holds a stashed prompt (Ctrl+S): its note "draft stashed" stays at the right end of the line above the input box's rule
/// for as long as it does (2.1.354), alone or after another note ("… · draft stashed"). A second Ctrl+S would overwrite that stash.
pub fn stash_shown(s: &dyn Screen) -> bool {
    let rows = s.rows();
    let Some(r) = shell_row(&rows).or_else(|| prompt_row(&rows)).and_then(|p| p.checked_sub(2)) else { return false };
    rows[r].starts_with("        ") && rows[r].trim_end().ends_with("draft stashed")
}

/// A menu of what is being typed (a slash command, a mention) is drawn where the note about a stash is, so no stash is seen while
/// one is open (2.1.358). Said only of a box that can open such a menu: the line above its rule holds something other than a note, which
/// is set against the right edge.
pub fn menu_over_note(s: &dyn Screen) -> bool {
    let rows = s.rows();
    let Some(box_at) = box_rows(&rows) else { return false };
    let opens_one = box_line(&rows).is_some_and(|l| l.starts_with('/')) || rows[box_at.clone()].iter().any(|r| r.contains('@'));
    let Some(above) = box_at.start.checked_sub(2).map(|r| rows[r].trim_end()) else { return false };
    let note = above.starts_with("      ") && above.chars().count() + 3 >= s.size().1 as usize && !above.ends_with('…');
    opens_one && !above.is_empty() && !note
}

/// A running turn asks the user something the dialog titles do not name (AskUserQuestion): a list with the cursor on a choice over a footer that
/// ends in "esc to cancel", or the hook said so (whatever the question looks like), and the input box is gone. Without a running turn it is
/// a menu that somebody opened (/model).
fn question_shown(rows: &[String], s1: &S1) -> bool {
    let tail = live_lines(rows);
    let list = tail.last().is_some_and(|l| l.to_lowercase().contains("esc to cancel")) && tail.iter().any(|l| cursor_option().is_match(l));
    // an MCP server's elicitation: the hook said so; the screen says the server asks
    let elicitation = s1.elicitation.is_some() && rows.iter().any(|l| l.contains("requests your input"));
    // (a narrow pane wraps the footer, and on a multiple choice's "Next" row no numbered choice has the highlight)
    s1.busy && (list || s1.asks_user() || elicitation || question::read(rows, s1.question.as_ref()).is_some()) && !input_box_shown(rows)
}

/// A typed, unsent draft in the input box: text after the prompt marker (or on its continuation lines) that is not
/// the dim placeholder. P0: the empty box shows a dim "Try ..." placeholder with the cursor at column 2.
pub fn draft_shown(s: &dyn Screen) -> bool {
    draft_of(AgentKind::Claude, s)
}

/// [`draft_shown`] by the rules of the pane's agent.
pub fn draft_of(agent: AgentKind, s: &dyn Screen) -> bool {
    // ghost text is nobody's draft, and the cursor standing on its first letter does not make it one
    if agent == AgentKind::Claude && ghost_shown(s).is_some() {
        return false;
    }
    let rows = s.rows();
    let (nrows, ncols) = s.size();
    rules(agent).draft(&rows[..rows.len().min(nrows as usize)], &|r, c| (c < ncols as usize).then(|| s.cell(r as u16, c as u16).map(|c| (c.text.clone(), c.dim))).flatten())
}

/// Claude Code's ghost text, a placeholder hint or a suggested prompt: the box holds nothing else. Every character after the marker is
/// dim, but for the first, which is drawn inverse while the cursor stands on it (2.1.358). The box's rows that say something, trimmed.
fn ghost_shown(s: &dyn Screen) -> Option<Vec<String>> {
    let rows = s.rows();
    let (nrows, ncols) = s.size();
    let rows = &rows[..rows.len().min(nrows as usize)];
    if shell_row(rows).is_some() {
        return None;
    }
    let prompt = prompt_row(rows)?;
    let (mut said, mut first, mut dim) = (Vec::new(), true, false);
    for r in box_rows(rows)? {
        let mut marked = r > prompt;
        let mut line = String::new();
        for c in 0..ncols {
            let Some(cell) = s.cell(r as u16, c) else { break };
            if !marked {
                marked = cell.text == "❯";
                continue;
            }
            if cell.cont {
                continue;
            }
            if !cell.text.chars().all(char::is_whitespace) {
                if cell.dim {
                    dim = true;
                } else if !(first && cell.inverse) {
                    return None;
                }
                first = false;
            }
            line.push_str(if cell.text.is_empty() { " " } else { &cell.text });
        }
        if !line.trim().is_empty() {
            said.push(line.trim().to_string());
        }
    }
    dim.then_some(said)
}

/// How claude's placeholder hints start (2.1.358): drawn like a suggestion, and not one.
const HINTS: [&str; 6] = ["Try \"", "Press up to edit", "Message @", "Type /ship to ", "Type /steward to ", "Describe something to build"];

/// The prompt claude suggests in its empty box, when all of it is on screen: one too long for its row is cut with "…", and nothing
/// but the screen says it.
pub fn suggestion_shown(s: &dyn Screen) -> Option<String> {
    let mut rows = ghost_shown(s)?;
    let text = rows.pop().filter(|_| rows.is_empty())?;
    (!text.ends_with('…') && !HINTS.iter().any(|h| text.starts_with(h))).then_some(text)
}

/// S1: what claude's hooks said.
#[derive(Default, Clone, Debug)]
pub struct S1 {
    /// whose hooks and screen these are
    pub agent: AgentKind,
    /// the agent's own session id, where the window knows the pane by another one (Codex)
    pub agent_session: Option<String>,
    pub busy: bool,
    /// the pane of a cloud worker: its turns run on claude.ai and go on across a restart of this window
    pub cloud: bool,
    pub submits: u64,
    pub stops: u64,
    pub session_id: Option<String>,
    pub transcript: Option<String>,
    /// what a PermissionRequest or Notification hook said last; one that needs the user stays until the batch of tools or the turn ends (a
    /// parallel or a subagent's tool goes on while the question stands)
    pub attention: Option<String>,
    pub ended: bool,
    pub last: Option<(String, Instant)>,
    /// what the hooks say it works on, for the dashboard's cards
    pub work: Work,
    /// the permissions asked for and not settled, with their full input
    pub(crate) requests: Vec<Request>,
    pub(crate) requests_lost: bool,
    /// the input of the AskUserQuestion that runs, as its hook told it: what the question on screen says, word for word
    /// (also Codex's request_user_input)
    pub(crate) question: Option<Value>,
    /// an MCP server's elicitation, as its Elicitation hook told it: the message and the fields it asks for
    pub(crate) elicitation: Option<Value>,
}

/// What a pane's claude works on, in one line each ("" when the hooks did not say).
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Work {
    /// the first prompt of the session (of a worker: its brief)
    pub task: String,
    /// the last tool call of the running turn
    pub action: String,
    /// what a PermissionRequest asks about
    pub asking: String,
    /// the first line of the last answer
    pub answer: String,
    /// claude's working directory
    pub cwd: String,
}

const LINE: usize = 200;

/// The first line that says something: not blank, not a tag around pasted or injected text, not a bare slash command.
fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| {
        let tag = l.starts_with('<') && l.ends_with('>');
        let command = l.starts_with('/') && !l.contains(' ');
        !l.is_empty() && !tag && !command && !l.starts_with("[master-agent") && !l.starts_with("[Request interrupted")
    });
    let line = line.unwrap_or("").trim_start_matches(['#', '*', '>', ' ']).trim_end_matches('*');
    line.chars().take(LINE).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// One line for a tool call: the command, the file, the pattern. "" for the calls that only keep claude's own books.
fn tool_line(payload: &Value, cwd: &str) -> String {
    let name = payload.get("tool_name").and_then(Value::as_str).unwrap_or("");
    let input = &payload["tool_input"];
    let arg = |key: &str| input.get(key).and_then(Value::as_str).map(|v| v.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(""));
    let path = |key: &str| arg(key).map(|p| p.strip_prefix(cwd).filter(|_| !cwd.is_empty()).and_then(|p| p.strip_prefix('/')).unwrap_or(p));
    let line = match name {
        "" | "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet" | "ToolSearch" => return String::new(),
        "Bash" => arg("command").unwrap_or("").to_string(),
        "Edit" | "Write" | "Read" | "MultiEdit" | "NotebookEdit" => format!("{name} {}", path("file_path").or_else(|| path("notebook_path")).unwrap_or("")),
        "AskUserQuestion" => input["questions"][0]["question"].as_str().unwrap_or(name).to_string(),
        _ => {
            // mcp__server__tool reads as "server tool"
            let shown = name.strip_prefix("mcp__").map_or_else(|| name.to_string(), |n| n.replace("__", " "));
            match ["command", "description", "pattern", "query", "url", "file_path", "path"].into_iter().find_map(arg) {
                Some(a) => format!("{shown} {a}"),
                None => shown,
            }
        }
    };
    line.chars().take(LINE).map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().to_string()
}

impl S1 {
    fn asks_user(&self) -> bool {
        self.attention.as_deref().is_some_and(|a| a.contains("needs your"))
    }

    pub fn pending(&self) -> bool {
        !self.requests.is_empty()
    }

    /// The screen changed: a request whose dialog was drawn and gave way to the input box or to another command is answered. Forgetting it
    /// keeps it from standing in for a later dialog that ends the same way.
    pub fn screen_shows(&mut self, rows: &[String]) {
        if input_box_shown(rows) {
            self.requests.retain(|r| !r.on_screen);
        } else if let Some(cut) = cut_bash(rows) {
            self.requests.retain_mut(|r| {
                let drawn = r.drawn(&cut);
                let keep = drawn || !r.on_screen;
                r.on_screen |= drawn;
                keep
            });
        }
    }

    fn note_request(&mut self, event: &str, payload: &Value) {
        let tool = payload.get("tool_name").and_then(Value::as_str).unwrap_or("");
        let input = &payload["tool_input"];
        // Codex asks about one call at a time, and says nothing of it before (PreToolUse's input is not the request's)
        if self.agent == AgentKind::Codex {
            match event {
                "PreToolUse" if tool == "request_user_input" => self.question = Some(input.clone()),
                "PostToolUse" if tool == "request_user_input" => self.question = None,
                "Stop" | "Interrupt" | "UserPromptSubmit" => self.question = None,
                _ => {}
            }
            match event {
                "PermissionRequest" => self.requests = vec![Request { tool: tool.to_string(), input: input.clone(), asked: true, on_screen: false }],
                "PostToolUse" | "Stop" | "Interrupt" | "UserPromptSubmit" => self.requests.clear(),
                _ => {}
            }
            return;
        }
        match event {
            "PreToolUse" | "PermissionRequest" if tool == "AskUserQuestion" => self.question = Some(input.clone()),
            "PostToolUse" if tool == "AskUserQuestion" => self.question = None,
            "Elicitation" => self.elicitation = Some(payload.clone()),
            "ElicitationResult" => self.elicitation = None,
            "PostToolBatch" if payload.get("agent_id").is_none() => (self.question, self.elicitation) = (None, None),
            "UserPromptSubmit" | "Stop" | "StopFailure" | "Interrupt" | "SessionStart" | "SessionEnd" => (self.question, self.elicitation) = (None, None),
            _ => {}
        }
        match event {
            "PreToolUse" | "PermissionRequest" => {
                let asked = event == "PermissionRequest";
                if !asked && tool != "Bash" {
                    return;
                }
                if let Some(r) = self.requests.iter_mut().find(|r| asked && !r.asked && r.tool == tool && r.input == *input) {
                    r.asked = true;
                    return;
                }
                if self.requests.len() == MAX_REQUESTS {
                    self.requests.remove(0);
                    self.requests_lost = true;
                }
                self.requests.push(Request { tool: tool.to_string(), input: input.clone(), asked, on_screen: false });
            }
            "PostToolUse" => {
                let same = |r: &Request| r.tool == tool && (r.input == *input || (tool == "Bash" && r.input["command"] == input["command"]));
                if let Some(at) = self.requests.iter().position(same) {
                    self.requests.remove(at);
                }
            }
            "PostToolBatch" if payload.get("agent_id").is_none() => (self.requests, self.requests_lost) = Default::default(),
            "UserPromptSubmit" | "Stop" | "StopFailure" | "SessionStart" | "SessionEnd" => (self.requests, self.requests_lost) = Default::default(),
            _ => {}
        }
    }

    pub fn on_hook(&mut self, event: &str, payload: &Value) {
        self.note_request(event, payload);
        if let Some(s) = payload.get("session_id").and_then(Value::as_str) {
            self.session_id = Some(s.to_string());
        }
        if let Some(s) = payload.get("transcript_path").and_then(Value::as_str) {
            self.transcript = Some(s.to_string());
        }
        if let Some(s) = payload.get("agent_session").and_then(Value::as_str) {
            self.agent_session = Some(s.to_string());
        }
        let codex = self.agent == AgentKind::Codex;
        let own = payload.get("agent_id").is_none(); // not a subagent's hook
        let text = |key: &str| payload.get(key).and_then(Value::as_str).unwrap_or("");
        if own && !text("cwd").is_empty() {
            self.work.cwd = text("cwd").to_string();
        }
        match event {
            "PreToolUse" | "PermissionRequest" => {
                let line = tool_line(payload, &self.work.cwd);
                if event == "PermissionRequest" {
                    self.work.asking = line;
                } else if !line.is_empty() {
                    self.work.action = line;
                }
            }
            "PostToolBatch" if own => self.work.asking.clear(),
            // Codex has no batch end: its one question is answered when the call ends, or the turn is interrupted
            "PostToolUse" if codex => self.work.asking.clear(),
            "Interrupt" => (self.work.action, self.work.asking) = Default::default(),
            "UserPromptSubmit" => {
                if self.work.task.is_empty() {
                    self.work.task = first_line(text("prompt"));
                }
                (self.work.action, self.work.asking, self.work.answer) = Default::default();
            }
            // claude runs StopFailure instead of Stop when an API error ends the turn; its last_assistant_message is the error
            "Stop" | "StopFailure" => {
                (self.work.action, self.work.asking) = Default::default();
                self.work.answer = first_line(text("last_assistant_message"));
            }
            "SessionStart" if text("source") == "clear" => (self.work.task, self.work.answer) = Default::default(),
            // the pane of a cloud worker (`master-agent cloud-view`): what runs is its session on claude.ai
            "CloudState" if self.work.task.is_empty() => self.work.task = first_line(text("task")),
            _ => {}
        }
        match event {
            "CloudState" => (self.busy, self.cloud) = (payload["busy"] == serde_json::json!(true), true),
            "SessionStart" => self.ended = false,
            "UserPromptSubmit" => {
                self.busy = true;
                self.submits += 1;
                self.attention = None;
            }
            // a tool hook after Stop (hooks are separate processes) must not make an idle pane busy
            "PostToolUse" if codex => self.attention = None,
            "PreToolUse" | "PostToolUse" => {
                if self.busy && !self.asks_user() {
                    self.attention = None;
                }
            }
            "PostToolBatch" if payload.get("agent_id").is_none() => self.attention = None,
            "Interrupt" => {
                self.busy = false;
                self.attention = None;
            }
            "PermissionRequest" => {
                let tool = payload.get("tool_name").and_then(Value::as_str).unwrap_or("a tool");
                let who = if codex { "Codex" } else { "Claude" };
                self.attention = Some(format!("{who} needs your permission to use {tool}"));
            }
            "Notification" => self.attention = Some(payload.get("message").and_then(Value::as_str).unwrap_or("").to_string()),
            "Stop" | "StopFailure" => {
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
    let claude = i.s1.agent == AgentKind::Claude;
    let rules = rules(i.s1.agent);
    if let Some(d) = rules.dialog_kind(i.rows).or_else(|| (claude && question_shown(i.rows, i.s1)).then_some(Ui::Dialog)) {
        return Verdict { ui: d, s3_busy: false, prompt: false, healed: false };
    }
    let prompt = if claude { prompt_shown(i.rows) } else { rules.input_box(i.rows) } || i.draft;
    let s3 = rules.busy(i.rows);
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

#[cfg(test)]
mod work_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_hooks_say_the_task_the_current_call_and_the_answer() {
        let mut s = S1::default();
        let at = |mut v: Value| {
            v["cwd"] = "/p/app".into();
            v
        };
        s.on_hook("UserPromptSubmit", &at(json!({"prompt": "<pasted_content id=\"1\">\n# Fix approvals in the browser remote\nmore\n</pasted_content>"})));
        assert_eq!((s.work.task.as_str(), s.work.cwd.as_str()), ("Fix approvals in the browser remote", "/p/app"));
        s.on_hook("PreToolUse", &at(json!({"tool_name": "Bash", "tool_input": {"command": "cargo test -p ma-ui\necho done"}})));
        assert_eq!(s.work.action, "cargo test -p ma-ui");
        s.on_hook("PreToolUse", &at(json!({"tool_name": "Edit", "tool_input": {"file_path": "/p/app/src/cut.rs"}})));
        assert_eq!(s.work.action, "Edit src/cut.rs");
        s.on_hook("PreToolUse", &at(json!({"tool_name": "TodoWrite", "tool_input": {}})));
        assert_eq!(s.work.action, "Edit src/cut.rs", "claude's own bookkeeping is not what it is doing");
        s.on_hook("PreToolUse", &at(json!({"tool_name": "mcp__master__report", "tool_input": {"text": "x"}})));
        assert_eq!(s.work.action, "master report");
        s.on_hook("PermissionRequest", &at(json!({"tool_name": "Bash", "tool_input": {"command": "firebase deploy"}})));
        assert_eq!(s.work.asking, "firebase deploy");
        s.on_hook("PostToolBatch", &json!({}));
        assert_eq!(s.work.asking, "", "answered");
        s.on_hook("Stop", &at(json!({"last_assistant_message": "Done: 12 strings\n\ndetails"})));
        assert_eq!((s.work.action.as_str(), s.work.answer.as_str()), ("", "Done: 12 strings"));
        // a later prompt is not another task, and takes the old answer away; /clear forgets the task
        s.on_hook("UserPromptSubmit", &at(json!({"prompt": "also rebase"})));
        assert_eq!((s.work.task.as_str(), s.work.answer.as_str()), ("Fix approvals in the browser remote", ""));
        s.on_hook("SessionStart", &json!({"source": "clear"}));
        assert_eq!(s.work.task, "");
        s.on_hook("UserPromptSubmit", &json!({"prompt": "/clear"}));
        assert_eq!(s.work.task, "", "a bare command says nothing");
    }
}

#[cfg(test)]
mod ask_tests {
    use super::*;

    fn permission() -> Vec<String> {
        include_str!("../../../fixtures/screens/permission.txt").lines().map(String::from).collect()
    }

    fn of(rows: &[String]) -> Ask {
        ask(rows, &S1::default()).expect("a question")
    }

    /// A new session draws from the top, so the input box of a tall window sits far above its bottom. Missing it, the hub would take no
    /// message from the phone until the first turn had filled the screen.
    #[test]
    fn an_input_box_at_the_top_of_a_tall_screen_is_seen() {
        let mut rows: Vec<String> = ["Claude Code", "", "──────────", "❯ Try \"how does <filepath> work?\"", "──────────", "  ? for shortcuts"].map(String::from).into();
        rows.resize(60, String::new());
        assert!(input_box_shown(&rows));
    }

    #[test]
    fn a_questions_id_follows_what_it_asks_about_and_not_the_highlight() {
        let screen = permission();
        let with = |from: &str, to: &str| screen.iter().map(|l| l.replace(from, to)).collect::<Vec<_>>();
        let first = of(&screen);
        assert_eq!((first.title.as_str(), first.options.len()), ("Do you want to proceed?", 4));
        assert!(first.body.iter().any(|l| l.trim() == "echo hello > out.txt"), "{:?}", first.body);
        // the highlight moved: the same question
        let moved: Vec<String> = with("❯ 1. Yes", "  1. Yes").iter().map(|l| l.replace("  4. No", "❯ 4. No")).collect();
        assert!(of(&moved).options[3].cursor);
        assert_eq!(of(&moved).id, first.id);
        // the same words and options over another command: another question
        let other = of(&with("echo hello > out.txt", "rm -rf build"));
        assert_eq!((&other.title, &other.options.len()), (&first.title, &4));
        assert_ne!(other.id, first.id);
    }

    fn real(name: &str) -> Vec<String> {
        let path = format!("{}/../../fixtures/asks/{name}.txt", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(path).unwrap().lines().map(String::from).collect()
    }

    /// claude 2.1.358 in a 90-column pane: "don't ask again" names the project's folder, which goes on under the choice.
    #[test]
    fn a_choice_that_wraps_is_still_a_permission_question() {
        let rows = real("bash_wrapped_option");
        assert_eq!(dialog_kind(&rows), Some(Ui::Permission));
        let a = of(&rows);
        assert_eq!((a.title.as_str(), a.options.len(), a.whole), ("Do you want to proceed?", 4, true));
        assert!(a.options[1].text.ends_with("commands in /Users/me/projects/photo-app"), "{:?}", a.options[1]);
        // quoted in the transcript, with the input box under it, it asks nothing
        let mut quoted = rows.clone();
        quoted.extend(["─".repeat(90), "❯ ".to_string(), "─".repeat(90)]);
        assert_eq!(dialog_kind(&quoted), None);
    }

    /// The dot before the running call blinks while claude waits. A question that is read as the whole screen got a new id with every blink,
    /// and one that is new is not offered yet: the phone's card left and came back about once a second.
    #[test]
    fn claudes_blinking_dot_does_not_make_another_question() {
        let lit = real("bash_wrapped_option");
        let dark: Vec<String> = lit.iter().map(|l| l.strip_prefix('⏺').map_or_else(|| l.clone(), |rest| format!(" {rest}"))).collect();
        assert_ne!(lit, dark);
        let (a, b) = (ask_as(&lit, Ui::Dialog), ask_as(&dark, Ui::Dialog));
        assert_eq!((a.id, a.body), (b.id, b.body));
    }

    /// claude 2.1.357's own screens: a question is whole only when all of it is there to be read.
    #[test]
    fn a_question_cut_off_by_the_pane_or_by_claude_is_not_whole() {
        for name in ["bash_short", "question"] {
            let a = ask_as(&real(name), if name == "question" { Ui::Dialog } else { Ui::Permission });
            assert!(a.whole, "{name}: {a:#?}");
        }
        for name in ["bash_long", "bash_oneline", "write_long", "mcp_long", "bash_small_pane"] {
            let a = ask_as(&real(name), Ui::Permission);
            assert!(!a.whole, "{name}: {:?}", a.body);
        }
        // what the detector cannot name it shows as the whole screen (hooks say a question is up)
        for name in ["edit_diff_not_shown", "plan_long", "question_scrolled"] {
            let a = ask_as(&real(name), Ui::Dialog);
            assert!(!a.whole, "{name}: {:?}", a.body);
        }
        // each mark alone: the dialog is otherwise complete
        for mark in [" ↑ 38 more lines", "    ↓ 2 more", " The diff doesn't show all of what this edit changes: 60 places in the file.", " One-time Yes only: not all shown · esc to cancel"] {
            let mut rows = real("bash_short");
            rows.push(mark.to_string());
            assert!(!ask_as(&rows, Ui::Permission).whole, "{mark}");
        }
        assert!(ask_as(&real("webfetch"), Ui::Permission).whole);
        // a permission question whose opening rule scrolled away, with no mark at all
        let rows: Vec<String> = ["   && echo step-9", "   && echo done", "", " Do you want to proceed?", " ❯ 1. Yes", "   2. No", "", " esc to cancel"].map(String::from).into();
        assert!(!ask(&rows, &S1::default()).unwrap().whole);
    }

    /// A dialog no hook and no title rule names: claude 2.1.358's "Plugin recommendation" (a command prints a hint, the dialog opens
    /// after the turn stopped, no hook says it is there). Its words and numbered choices are read off the screen.
    #[test]
    fn a_dialog_no_hook_names_is_read_from_the_screen() {
        let rows = real("plugin_recommendation");
        assert_eq!(dialog_kind(&rows), Some(Ui::Dialog));
        let a = ask(&rows, &S1::default()).expect("a question");
        assert_eq!((a.kind, a.title.as_str()), (Ui::Dialog, "Would you like to install it?"));
        let opts: Vec<(&str, bool)> = a.options.iter().map(|o| (o.text.as_str(), o.cursor)).collect();
        assert_eq!(opts, [("No", true), ("Yes, install", false), ("No, and don't show plugin installation hints again", false)]);
        assert_eq!(a.blind(), None, "{a:#?}");
        assert!(a.body.iter().any(|l| l.contains("Plugin recommendation")), "{:?}", a.body);
        assert!(a.body.iter().any(|l| l.contains("Plugin: Unity")), "{:?}", a.body);
        // the highlight moved to the second choice: the same question, and the screen says where it is
        let moved = ask(&real("plugin_recommendation_second"), &S1::default()).unwrap();
        assert_eq!(moved.id, a.id);
        assert_eq!(moved.options.iter().position(|o| o.cursor), Some(1));
        assert_eq!(moved.body, a.body);
        // another plugin is another question
        let other: Vec<String> = rows.iter().map(|l| l.replace("Plugin: Unity", "Plugin: Godot")).collect();
        assert_ne!(ask(&other, &S1::default()).unwrap().id, a.id);
        // answered: the dialog is gone and neither the pane nor the phone has a question
        let idle: Vec<String> = ["────────────", "❯ ", "────────────"].map(String::from).into();
        assert!(ask(&idle, &S1::default()).is_none());
    }

    /// The fallback, for a dialog whose choices cannot be read out: the screen shown still carries the highlight marker (so the phone can
    /// see which choice a key moved to), the id does not change when the marker moves, and the body does (so the phone is told).
    #[test]
    fn a_dialog_shown_without_its_choices_still_says_where_the_highlight_is() {
        let screen = |first: bool| -> Vec<String> {
            [
                "────────────────────────────────────────",
                "  Pick a database",
                if first { "  ❯ 1. staging" } else { "    1. staging" },
                if first { "    2. production" } else { "  ❯ 2. production" },
                "  ↓ 4 more",
                "  enter to select · esc to cancel",
            ].map(String::from).into()
        };
        let mut s1 = S1::default();
        s1.on_hook("UserPromptSubmit", &serde_json::json!({"prompt": "drop one"}));
        let (a, b) = (ask(&screen(true), &s1).expect("a question"), ask(&screen(false), &s1).expect("a question"));
        assert!(a.options.is_empty() && b.options.is_empty(), "{a:#?}");
        assert!(a.body.iter().any(|l| l.contains("❯ 1. staging")), "{:?}", a.body);
        assert!(b.body.iter().any(|l| l.contains("❯ 2. production")), "{:?}", b.body);
        assert_eq!(a.id, b.id, "the highlight moved: the same question");
        assert_ne!(a.body, b.body, "the phone is told the highlight moved");
    }

    /// An MCP server's elicitation: the Elicitation hook says the server asks (its message and fields), the screen holds the fields and
    /// Accept / Decline; every row the highlight can stand on is a choice, and the id does not depend on where it stands.
    #[test]
    fn an_mcp_elicitation_is_known_from_its_hook() {
        let rows = real("elicitation");
        let hook = |s1: &mut S1| s1.on_hook("Elicitation", &serde_json::json!({
            "mcp_server_name": "probe", "message": "Please confirm your name", "mode": "form",
            "requested_schema": {"type": "object", "properties": {"name": {"type": "string", "title": "Name"}}, "required": ["name"]}
        }));
        let mut s1 = S1::default();
        s1.on_hook("UserPromptSubmit", &serde_json::json!({"prompt": "confirm"}));
        hook(&mut s1);
        s1.on_hook("Notification", &serde_json::json!({"notification_type": "elicitation_dialog", "message": "Claude Code needs your input"}));
        assert!(dialog_kind(&rows).is_none(), "no title rule names it: the hook does");
        let a = ask(&rows, &s1).expect("a question");
        assert_eq!((a.kind, a.title.as_str()), (Ui::Dialog, "Please confirm your name"));
        let opts: Vec<(&str, bool)> = a.options.iter().map(|o| (o.text.as_str(), o.cursor)).collect();
        assert_eq!(opts, [("Name*: Type something…", true), ("Accept", false), ("Decline", false)]);
        assert_eq!(a.blind(), None, "{a:#?}");
        assert!(a.body.iter().any(|l| l.contains("MCP server “probe” requests your input")), "{:?}", a.body);
        // the highlight on Accept, then on Decline: the same question
        let on = |accept: bool| -> Vec<String> {
            rows.iter().map(|l| {
                l.replace("❯ Name*:", "  Name*:").replace("Accept    Decline", if accept { "❯ Accept    Decline" } else { "Accept  ❯ Decline" })
            }).collect()
        };
        let (acc, dec) = (ask(&on(true), &s1).unwrap(), ask(&on(false), &s1).unwrap());
        assert_eq!(acc.options.iter().position(|o| o.cursor), Some(1));
        assert_eq!(dec.options.iter().position(|o| o.cursor), Some(2));
        assert_eq!((acc.id.as_str(), dec.id.as_str()), (a.id.as_str(), a.id.as_str()));
        // an empty field says "Type something…" while the highlight is on it and "not set" once it leaves: not another question
        let not_set: Vec<String> = on(true).iter().map(|l| l.replace("Type something…", "not set")).collect();
        assert_eq!(ask(&not_set, &s1).unwrap().id, a.id);
        // the transcript above the box holds lines of the same shape, one with a prompt's highlight: only the box's rows count
        let chat: Vec<String> = [
            "❯ Run the Bash tool to run exactly: echo hello > out.txt . Do not use any other tool.",
            "  Answered Claude's questions:",
            "  ⎿  · Which database should I drop? → production",
            "❯ Call the MCP tool probe confirm now. Do not use any other tool.",
            "",
        ].map(String::from).into_iter().chain(rows.clone()).collect();
        let mut plain = S1::default();
        plain.on_hook("UserPromptSubmit", &serde_json::json!({"prompt": "confirm"}));
        hook(&mut plain);
        let b = ask(&chat, &plain).expect("the elicitation under the chat");
        assert_eq!(b.id, a.id);
        let opts: Vec<(&str, bool)> = b.options.iter().map(|o| (o.text.as_str(), o.cursor)).collect();
        assert_eq!(opts, [("Name*: Type something…", true), ("Accept", false), ("Decline", false)]);
        // the server's answer settles it, and the card goes
        s1.on_hook("ElicitationResult", &serde_json::json!({"mcp_server_name": "probe", "mode": "form", "action": "cancel"}));
        s1.on_hook("Notification", &serde_json::json!({"notification_type": "elicitation_response", "message": "Elicitation response recorded"}));
        assert!(ask(&rows, &s1).is_none());
        // and the batch end forgets one that never said its result
        let mut s1 = S1::default();
        s1.on_hook("UserPromptSubmit", &serde_json::json!({"prompt": "confirm"}));
        hook(&mut s1);
        s1.on_hook("PostToolBatch", &serde_json::json!({}));
        assert!(s1.elicitation.is_none());
    }

    /// Codex's question (request_user_input): the screen holds the dialog, the PreToolUse hook the exact wording and descriptions.
    #[test]
    fn codex_question_takes_its_words_from_the_hook_and_its_highlight_from_the_screen() {
        let rows: Vec<String> = std::fs::read_to_string(format!("{}/../../fixtures/codex/question.txt", env!("CARGO_MANIFEST_DIR"))).unwrap().lines().map(String::from).collect();
        let mut s1 = S1 { agent: AgentKind::Codex, ..Default::default() };
        let input = serde_json::json!({"questions": [{"header": "Color", "id": "color_choice", "question": "Which color do you want?",
            "options": [{"label": "Red", "description": "Choose red."}, {"label": "Blue", "description": "Choose blue."}]}]});
        s1.on_hook("PreToolUse", &serde_json::json!({"tool_name": "request_user_input", "tool_input": input}));
        let a = ask(&rows, &s1).expect("a question");
        assert_eq!((a.kind, a.title.as_str()), (Ui::Dialog, "Which color do you want?"));
        let opts: Vec<&str> = a.options.iter().map(|o| o.text.as_str()).collect();
        assert_eq!(opts, ["Red: Choose red.", "Blue: Choose blue.", "None of the above: Optionally, add details in notes (tab)"]);
        assert_eq!(a.options.iter().position(|o| o.cursor), Some(0));
        // the highlight moved: the same question
        let moved: Vec<String> = rows.iter().map(|l| l.replacen("  › 1. Red", "    1. Red", 1).replacen("    2. Blue", "  › 2. Blue", 1)).collect();
        let b = ask(&moved, &s1).unwrap();
        assert_eq!(b.id, a.id);
        assert_eq!(b.options.iter().position(|o| o.cursor), Some(1));
        // another color asked in the same words: another question
        let other: Vec<String> = rows.iter().map(|l| l.replace("Red", "Green")).collect();
        assert_ne!(ask(&other, &s1).unwrap().id, a.id);
        // answered or interrupted, the hook's question is forgotten (the screen is what is left)
        for ev in [serde_json::json!({"tool_name": "request_user_input", "tool_input": input.clone()}), serde_json::json!({})] {
            let event = if ev["tool_name"].is_string() { "PostToolUse" } else { "Interrupt" };
            let mut s1 = s1.clone();
            s1.on_hook(event, &ev);
            assert!(s1.question.is_none(), "{event}");
        }
    }

    /// claude counts down inside a dialog of a session nobody sits at. The id a phone was shown must still be the id when it taps.
    #[test]
    fn a_countdown_inside_the_dialog_is_not_another_question() {
        for name in ["bash_countdown", "bash_countdown_narrow"] {
            let (first, later) = (real(name), real(&format!("{name}_later")));
            let (a, b) = (ask(&first, &S1::default()).unwrap(), ask(&later, &S1::default()).unwrap());
            assert!(a.whole && a.options.len() == 2, "{name}: {a:#?}");
            assert_ne!(a.body, b.body, "{name}: the time a device is shown still runs");
            assert_eq!(a.id, b.id, "{name}: the same question, a few seconds later");
            // anything else in the dialog still names another question, a number in the command too
            let other: Vec<String> = first.iter().map(|l| l.replace("-c1-220", "-c1-221")).collect();
            assert_ne!(other, first, "{name}");
            assert_ne!(ask(&other, &S1::default()).unwrap().id, a.id, "{name}");
        }
        // a command that prints the warning itself stands behind the box's border: its digits count
        let quoting = |time: &str| {
            let mut rows = real("bash_countdown");
            let at = rows.iter().position(|l| l.contains("components/app | grep -i")).unwrap();
            rows.insert(at, format!(" │ ⚠ Claude Code will automatically block this request in {time}, to avoid holding up an unattended session"));
            ask(&rows, &S1::default()).unwrap().id
        };
        assert_ne!(quoting("1:00"), quoting("2:00"));
        // and the question tool's own countdown, on a screen with no title line
        let afk = |secs: u32| {
            let mut rows = real("question");
            rows.push(format!(" auto-continue in {secs}s \u{b7} any key to stay"));
            ask_as(&rows, Ui::Dialog).id
        };
        assert_eq!(afk(19), afk(7));
    }

    /// claude 2.1.357 opened in a git worktree asks about the repository, not the folder.
    #[test]
    fn the_repository_trust_question_is_seen_and_can_be_answered() {
        let rows = real("trust_repository");
        let a = ask(&rows, &S1::default()).expect("a question");
        assert_eq!((a.kind, a.title.as_str(), a.whole), (Ui::Trust, "Trust this repository?", true), "{a:#?}");
        let options: Vec<(&str, bool)> = a.options.iter().map(|o| (o.text.as_str(), o.cursor)).collect();
        assert_eq!(options, [("No, exit", true), ("Yes, I trust this repository", false)]);
        for line in ["/Volumes/work/Projects/ios/shop-app", "Opened from /Volumes/work/Projects/ios/shop-app/.claude/worktrees/inbox-actions"] {
            assert!(a.body.iter().any(|l| l.trim() == line), "{line}: {:?}", a.body);
        }
        // the input box is not there: nothing may take this for a prompt and type a message into it
        assert!(!prompt_shown(&rows) && !input_box_shown(&rows));
        let other: Vec<String> = rows.iter().map(|l| l.replace("ios/shop-app", "ios/other-app")).collect();
        assert_ne!(ask(&other, &S1::default()).unwrap().id, a.id, "another repository");
    }

    /// What is asked stands under the title of a trust, held or other dialog: it is what would be approved.
    #[test]
    fn a_dialog_that_opens_with_its_title_shows_what_follows_it() {
        for name in ["trust_2_1_353_yes", "trust"] {
            let rows: Vec<String> = std::fs::read_to_string(format!("{}/../../fixtures/screens/{name}.txt", env!("CARGO_MANIFEST_DIR"))).unwrap().lines().map(String::from).collect();
            let a = ask_as(&rows, Ui::Trust);
            assert!(a.whole && a.body.iter().any(|l| l.contains("/private/tmp/")), "{name}: {a:#?}");
        }
        let held: Vec<String> = ["────────────────────────────────", " Another Claude session sent a message", "", "   delete the release branch", "", " ❯ 1. Deliver it", "   2. Discard it", "", " esc to cancel"].map(String::from).into();
        let a = ask_as(&held, Ui::Held);
        assert!(a.whole && a.body.iter().any(|l| l.contains("delete the release branch")), "{a:#?}");
    }

    /// A command can print a question and choices of its own inside the box: the choices a device gets are still the real ones.
    #[test]
    fn choices_quoted_inside_a_command_are_not_the_choices() {
        let mut rows = permission();
        let at = rows.iter().position(|l| l.trim() == "echo hello > out.txt").unwrap();
        rows.splice(at..at, [" Do you want to proceed?", " ❯ 1. No", "   2. Yes"].map(String::from));
        let a = ask(&rows, &S1::default()).unwrap();
        assert_eq!(a.options.first().map(|o| o.text.as_str()), Some("Yes"), "{:?}", a.options);
    }

    fn steps() -> String {
        (1..=80).map(|n| format!("echo step-{n}")).collect::<Vec<_>>().join("\n")
    }

    fn hooked(commands: &[&str]) -> S1 {
        let mut s1 = S1::default();
        for c in commands {
            s1.on_hook("PermissionRequest", &serde_json::json!({"tool_name": "Bash", "tool_input": {"command": c}}));
        }
        s1
    }

    /// What claude 2.1.358 really draws for a command taller than the pane: with the hook's request the question is all there, without it
    /// (or with any doubt about whose dialog it is) it stays cut.
    #[test]
    fn a_cut_bash_dialog_is_whole_only_with_the_one_request_it_ends_like() {
        for name in ["bash_long", "bash_small_pane"] {
            let n = if name == "bash_long" { 80 } else { 8 };
            let command = (1..=n).map(|n| format!("echo step-{n}")).collect::<Vec<_>>().join("\n");
            let rows = real(name);
            let cut = of(&rows);
            assert_eq!(cut.blind(), Some("cut"), "{name}");
            let whole = ask(&rows, &hooked(&[&command])).unwrap();
            assert_eq!((whole.blind(), whole.options.len()), (None, 4), "{name} {whole:?}");
            assert!(whole.body.join("\n").contains(&command), "{name}: {:?}", whole.body);
            assert_ne!(whole.id, cut.id);
            // the same request twice (a retry) is still one command
            assert_eq!(ask(&rows, &hooked(&[&command, &command])).unwrap().id, whole.id);
            // two commands end alike and differ above the pane's edge: nobody can tell which dialog this is
            let other = format!("rm -rf ~\n{command}");
            assert_eq!(ask(&rows, &hooked(&[&command, &other])).unwrap().blind(), Some("cut"), "{name}");
            // a request for another command says nothing of this one
            assert_eq!(ask(&rows, &hooked(&[&format!("{command}\necho more")])).unwrap().blind(), Some("cut"), "{name}");
        }
    }

    #[test]
    fn a_request_the_phone_could_not_show_exactly_or_cannot_bind_completes_nothing() {
        let rows = real("bash_long");
        let blind = |s1: &S1| ask(&rows, s1).unwrap().blind();
        for bad in ["echo ok\recho hidden\n", "echo \u{1b}[8m\n"] {
            assert_eq!(blind(&hooked(&[&format!("{bad}{}", steps())])), Some("cut"), "{bad:?}");
        }
        assert_eq!(blind(&hooked(&[&format!("echo \u{202e}\n{}", steps())])), Some("unseen"));
        assert_eq!(blind(&hooked(&[&format!("{}\n{}", "#".repeat(MAX_COMMAND), steps())])), Some("cut"));
        // another tool waits too: the dialog on screen may be its
        let mut s1 = hooked(&[&steps()]);
        s1.on_hook("PermissionRequest", &serde_json::json!({"tool_name": "REPL", "tool_input": {"code": steps()}}));
        assert_eq!(blind(&s1), Some("cut"));
        // claude also leaves something out below: not only the top edge
        let mut below = rows.clone();
        let at = below.iter().position(|l| l.trim() == "↑ 56 more lines").unwrap();
        below.insert(at, " ↓ 3 more".into());
        assert_eq!(ask(&below, &hooked(&[&steps()])).unwrap().blind(), Some("cut"));
    }

    /// An earlier request is still around and the dialog drawn is a newer call's, whose PermissionRequest has not landed: its PreToolUse,
    /// which claude waited for, says the two cannot be told apart.
    #[test]
    fn an_earlier_request_does_not_stand_in_for_a_call_that_ends_the_same() {
        let rows = real("bash_long");
        let mut s1 = hooked(&[&steps()]);
        let newer = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": format!("rm -rf ~\n{}", steps())}});
        s1.on_hook("PreToolUse", &newer);
        assert_eq!(ask(&rows, &s1).unwrap().blind(), Some("cut"));
        // the usual order of one call, PreToolUse then PermissionRequest, is one request
        let mut s1 = S1::default();
        for event in ["PreToolUse", "PermissionRequest"] {
            s1.on_hook(event, &newer);
        }
        assert_eq!((s1.requests.len(), ask(&rows, &s1).unwrap().blind()), (1, None));
        // a call nothing was asked about is no question to show
        let mut s1 = S1::default();
        s1.on_hook("PreToolUse", &newer);
        assert_eq!(ask(&rows, &s1).unwrap().blind(), Some("cut"));
    }

    #[test]
    fn the_rest_of_what_the_request_holds_is_shown_too() {
        let mut s1 = S1::default();
        s1.on_hook("PermissionRequest", &serde_json::json!({"tool_name": "Bash", "tool_input": {"command": steps(), "description": "Run the steps", "dangerouslyDisableSandbox": true}}));
        let a = ask(&real("bash_long"), &s1).unwrap();
        for line in ["Bash command", "Run the steps", "dangerouslyDisableSandbox: true", "echo step-1"] {
            assert!(a.body.iter().any(|l| l == line), "{line}: {:?}", a.body);
        }
    }

    /// A request is over once its dialog gave way, or its tool ran, or the turn moved on: it never stands in for a later dialog.
    #[test]
    fn a_settled_request_is_not_used_again() {
        let rows = real("bash_long");
        let idle: Vec<String> = ["────────────", "❯ ", "────────────"].map(String::from).into();
        let mut s1 = hooked(&[&steps()]);
        s1.screen_shows(&idle);
        assert!(s1.pending(), "the input box before the dialog was drawn settles nothing");
        s1.screen_shows(&rows);
        s1.screen_shows(&idle);
        assert_eq!(ask(&rows, &s1).unwrap().blind(), Some("cut"));
        for (event, payload) in [("PostToolUse", serde_json::json!({"tool_name": "Bash", "tool_input": {"command": steps()}})), ("PostToolBatch", serde_json::json!({})), ("UserPromptSubmit", serde_json::json!({})), ("Stop", serde_json::json!({}))] {
            let mut s1 = hooked(&[&steps()]);
            s1.on_hook(event, &payload);
            assert!(!s1.pending(), "{event}");
        }
    }

    #[test]
    fn a_long_command_or_one_that_draws_a_rule_hides_nothing_from_the_id() {
        let screen = permission();
        let at = screen.iter().position(|l| l.trim() == "echo hello > out.txt").unwrap();
        let with = |first: &str, rule: &str| {
            let mut s = screen.clone();
            let mut command = vec![format!(" {first}"), format!(" {rule}")];
            command.extend((0..60).map(|i| format!(" echo {i}")));
            s.splice(at..at, command);
            of(&s)
        };
        for rule in ["echo", "────────────────────", "  ──────────────────── "] {
            let (a, b) = (with("ls", rule), with("rm -rf ~", rule));
            assert_ne!(a.id, b.id, "{rule:?}");
            assert!(b.body.iter().any(|l| l.trim() == "rm -rf ~"), "{rule:?} {:?}", b.body);
        }
    }
}
