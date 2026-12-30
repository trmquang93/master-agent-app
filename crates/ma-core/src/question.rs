//! claude's question tool (AskUserQuestion) as a form somebody away from the screen can fill in: the question, every choice with its
//! description, the other questions of the call, the typed answer. The text comes from the call's own input, as its hook told it, when
//! that is what the screen shows; else it is read off the screen. Which choice is marked or under the highlight is always the screen's.
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RowKind {
    #[default]
    Choice,
    /// "Type something": a text field
    Other,
    /// a multiple choice's way on: to the next question
    Next,
    /// the same in the last (or only) one: it sends the answer
    Submit,
    /// no row of the screen: Esc
    Cancel,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub kind: RowKind,
    pub label: String,
    pub desc: String,
    /// ticked, or the answer given before
    pub on: bool,
    #[serde(skip)]
    pub cursor: bool,
}

/// The longest typed answer taken from a device, in characters.
pub const MAX_ANSWER: usize = 2000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub h: String,
    pub done: bool,
}

/// One answer as the review page lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub h: String,
    pub a: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form {
    /// one per question of a call with several; empty for one question
    pub tabs: Vec<Tab>,
    /// which of them is on screen (`tabs.len()`: the review page); None when nothing says
    pub at: Option<usize>,
    pub question: String,
    /// the question's short label
    pub header: String,
    pub multi: bool,
    /// the page that lists the answers and sends them
    pub review: bool,
    pub rows: Vec<Row>,
    /// what stands in the text field
    pub text: String,
    pub answers: Vec<Answer>,
    /// a multiple choice: how long a typed answer may be for the pane to go on showing every choice with its tick (0: no limit of its own)
    #[serde(skip_serializing_if = "is_zero")]
    pub max: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// What the review page says for an answer the pane cannot show.
const NOT_SHOWN: &str = "(too long to show here: see the Mac)";

/// A form found on the screen.
#[derive(Debug)]
pub struct Read {
    pub form: Form,
    /// all of it is known: the hook's input, or a screen that shows it from its first line
    pub whole: bool,
    /// the screen showed the very call the hook told of
    pub told: bool,
}

const REVIEW: [&str; 2] = ["Submit answers", "Cancel"];
const TYPE_HERE: &str = "Type something";

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

/// A numbered choice. Descriptions are set in further than any choice, so a numbered line of one is none.
fn option_line() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^(?:  [❯>] |[❯>] |\s{0,4})(\d{1,2})\.\s+(?:\[([ ✔✓x])\]\s+)?(\S.*)$")
}

fn way_on() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^\s*([❯>])?\s*(Next|Submit)$")
}

fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && !matches!(c, '│' | '✔')).collect()
}

struct Seen {
    n: usize,
    mark: Option<bool>,
    lines: Vec<String>,
    cursor: bool,
}

struct Screen {
    /// the tab line ("Ask  Start ✔   Formats   Submit"), when it is on screen
    strip: Option<String>,
    /// what stands between it and the first choice
    above: Vec<String>,
    options: Vec<Seen>,
    /// the Next/Submit row: its word, and whether the highlight is on it
    way: Option<(String, bool)>,
    cut: bool,
    /// the box's width, its rule's length (0: the rule is out of sight)
    width: usize,
    /// its rows, from the rule to the end of the footer
    height: usize,
}

/// The footer of a question above row `end`: where it starts, and what it says in lower case.
fn footer(rows: &[&str], end: usize) -> Option<(usize, String)> {
    // the footer may be wrapped onto three lines
    let at = (end.saturating_sub(3)..end).find(|&i| {
        let l = rows[i].trim_start();
        ["Enter to", "enter to", "↑/↓", "←/→", "space to", "Space to"].iter().any(|s| l.starts_with(s))
    })?;
    let said = rows[at..end].iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ").to_lowercase();
    said.contains("esc to cancel").then_some((at, said))
}

/// The dialog at the bottom of `rows`: a list of choices over the footer of a question.
fn screen(rows: &[String]) -> Option<Screen> {
    let rows: Vec<&str> = rows.iter().map(|r| r.trim_end()).collect();
    let end = rows.iter().rposition(|r| !r.is_empty())? + 1;
    let (footer, said) = footer(&rows, end)?;
    if !["to select", "to toggle", "to submit", "to confirm", "to switch"].iter().any(|s| said.contains(s)) {
        return None;
    }
    let is_rule = |l: &str| l.len() > 8 && l.chars().all(|c| c == '─');
    let is_strip = |l: &str| {
        let l = l.trim();
        l == "Ask" || l.starts_with("Ask  ") || l.starts_with("Ask · ") || l.contains('☐') || l.contains('☒')
    };
    // the box opens with a rule. Older claude draws one inside it too (above "Chat about this"): the one looked for has the first choice
    // or the tab line below it
    let from = (0..footer)
        .rev()
        .filter(|&i| is_rule(rows[i]))
        .map(|i| i + 1)
        .find(|&i| {
            rows[i..footer].iter().find(|l| !l.is_empty()).is_some_and(|l| is_strip(l))
                || rows[i..footer].iter().any(|l| option_line().captures(l).is_some_and(|c| &c[1] == "1"))
        })
        .unwrap_or(0);
    let width = from.checked_sub(1).map_or(0, |i| rows[i].chars().count());
    let height = end - from.saturating_sub(1);
    let mut s = Screen { strip: None, above: vec![], options: vec![], way: None, cut: false, width, height };
    for line in &rows[from..footer] {
        let t = line.trim();
        if scroll_mark(t) {
            s.cut = true;
        } else if let Some(c) = option_line().captures(line) {
            let n: usize = c[1].parse().ok()?;
            let cursor = line.trim_start().starts_with(['❯', '>']);
            let mark = c.get(2).map(|m| m.as_str() != " ");
            s.options.push(Seen { n, mark, lines: vec![c[3].trim().to_string()], cursor });
        } else if t.is_empty() || is_rule(line) {
        } else if let Some(c) = way_on().captures(line).filter(|_| s.options.iter().any(|o| o.mark.is_some())) {
            s.way = Some((c[2].to_string(), c.get(1).is_some()));
        } else if let Some(o) = s.options.last_mut() {
            o.lines.push(t.to_string());
        } else if s.strip.is_none() && s.above.is_empty() && is_strip(t) {
            s.strip = Some(t.to_string());
        } else {
            s.above.push(t.trim_start_matches('│').trim().to_string());
        }
    }
    let in_order = s.options.windows(2).all(|w| w[1].n == w[0].n + 1);
    let cursors = s.options.iter().filter(|o| o.cursor).count() + usize::from(s.way.as_ref().is_some_and(|w| w.1));
    (!s.options.is_empty() && in_order && cursors == 1).then_some(s)
}

/// What claude writes where part of the dialog is out of sight.
fn scroll_mark(t: &str) -> bool {
    (t.starts_with(['↑', '↓']) && t.contains(" more")) || (t.starts_with('+') && t.contains(" more option"))
}

/// Without blanks and claude's own marks: what a typed text and the rows that show it have in common.
pub fn bare(s: &str) -> String {
    squeeze(s)
}

/// The text field of a typed answer once it has grown past the pane: claude then draws only the end of it, with no number and no
/// highlight mark (any other row under the highlight is drawn with one). What those rows say, as [`bare`].
pub fn field_tail(rows: &[String]) -> Option<String> {
    let rows: Vec<&str> = rows.iter().map(|r| r.trim_end()).collect();
    let end = rows.iter().rposition(|r| !r.is_empty())? + 1;
    let (footer, said) = footer(&rows, end)?;
    if !["to submit", "to confirm"].iter().any(|s| said.contains(s)) {
        return None;
    }
    let body = &rows[..footer];
    if !body.iter().any(|l| scroll_mark(l.trim())) {
        return None;
    }
    let mut lines: Vec<&str> = body.iter().copied().filter(|l| !l.is_empty() && !scroll_mark(l.trim())).collect();
    // (the field's own first line may have scrolled to the very top, still with its mark)
    if lines.iter().skip(1).any(|l| ["❯", "  ❯", "> ", "  > "].iter().any(|m| l.starts_with(m))) {
        return None;
    }
    // a multiple choice has its way on under the field, set in less than the text is
    let indent = |l: &str| l.len() - l.trim_start().len();
    if let [.., before, last] = lines[..] {
        if matches!(last.trim(), "Next" | "Submit") && indent(last) < indent(before) {
            lines.pop();
        }
    }
    Some(squeeze(&lines.join("")))
}

/// A single choice given before ends its line with a tick.
fn unticked(label: &str) -> (&str, bool) {
    label.strip_suffix('✔').map_or((label, false), |l| (l.trim_end(), true))
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

fn options_of(q: &Value) -> &[Value] {
    q["options"].as_array().map_or(&[], Vec::as_slice)
}

/// Whether the screen shows question `q`: every choice of it that is drawn is the start of the label it has there, and the question is
/// the end of the lines above (its start may have scrolled away).
fn shows(s: &Screen, q: &Value) -> bool {
    let options = options_of(q);
    let above = squeeze(&s.above.join(" "));
    let question = squeeze(str_of(q, "question"));
    let fits = s.options.iter().all(|o| match options.get(o.n.wrapping_sub(1)) {
        Some(want) => squeeze(str_of(want, "label")).starts_with(&squeeze(unticked(&o.lines[0]).0)),
        None => o.n >= 1,
    });
    let multi = q["multiSelect"] == true;
    let asked = if above.is_empty() { s.options.iter().any(|o| o.n <= options.len()) } else { question.ends_with(&above) };
    fits && asked && s.options.iter().all(|o| o.mark.is_some() == multi)
}

fn tab_done(strip: &str, header: &str) -> bool {
    let (strip, header) = (squeeze_spaces(strip), squeeze_spaces(header));
    strip.contains(&format!("{header} ✔")) || strip.contains(&format!("☒ {header}"))
}

fn squeeze_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The tabs as the tab line names them, for a screen no hook spoke of.
fn strip_tabs(strip: &str) -> Vec<Tab> {
    let line = strip.strip_prefix("Ask").unwrap_or(strip).trim();
    if line.starts_with('·') {
        return vec![];
    }
    static GAP: OnceLock<Regex> = OnceLock::new();
    re(&GAP, r"\s{2,}|[←→]")
        .split(line)
        .map(str::trim)
        .filter(|t| !t.is_empty() && !matches!(*t, "Submit" | "✔ Submit"))
        .map(|t| {
            let done = t.ends_with('✔') || t.starts_with('☒');
            Tab { h: t.trim_start_matches(['☐', '☒']).trim_end_matches('✔').trim().to_string(), done }
        })
        .collect()
}

/// "Header:  what was chosen", a line per question, longer answers wrapped under their own column.
fn answers(lines: &[String], headers: &[&str]) -> Vec<Answer> {
    let mut out: Vec<Answer> = vec![];
    for line in lines {
        let head = match headers.is_empty() {
            false => headers.iter().find(|h| line.strip_prefix(*h).is_some_and(|r| r.starts_with(':'))).map(|h| (*h, &line[h.len() + 1..])),
            true => line.split_once(":  "),
        };
        match head {
            Some((h, a)) => out.push(Answer { h: h.to_string(), a: a.trim().to_string() }),
            None => {
                if let Some(last) = out.last_mut().filter(|_| !line.starts_with('⚠') && !line.ends_with('?')) {
                    last.a.push(' ');
                    last.a.push_str(line);
                }
            }
        }
    }
    out
}

/// The form on screen. `input`: what the hook said the running AskUserQuestion was called with.
pub fn read(rows: &[String], input: Option<&Value>) -> Option<Read> {
    let s = screen(rows)?;
    let questions: &[Value] = input.and_then(|i| i["questions"].as_array()).map_or(&[], Vec::as_slice);
    let headers: Vec<&str> = questions.iter().map(|q| str_of(q, "header")).collect();
    let several = questions.len() > 1;
    let tabs = |done: &str| -> Vec<Tab> { headers.iter().filter(|_| several).map(|h| Tab { h: h.to_string(), done: tab_done(done, h) }).collect() };
    let strip = s.strip.clone().unwrap_or_default();

    let review = s.options.len() == REVIEW.len() && s.options.iter().zip(REVIEW).all(|(o, want)| o.lines == [want]);
    if review {
        let mut listed = answers(&s.above, &headers);
        // the answers are this call's, or the hook's input is some other one's
        let told = several && (!listed.is_empty() || s.cut) && listed.iter().all(|a| headers.contains(&a.h.as_str()));
        // a long answer pushes the first lines out of sight: the question is still named
        if told && s.cut {
            let first = listed.first().and_then(|a| headers.iter().position(|h| *h == a.h)).unwrap_or(headers.len());
            listed.splice(0..0, headers[..first].iter().map(|h| Answer { h: h.to_string(), a: NOT_SHOWN.into() }));
        }
        if !told && s.strip.is_none() {
            return None;
        }
        let tabs = if told { tabs(&strip) } else { strip_tabs(&strip) };
        let rows = s.options.iter().zip([RowKind::Choice, RowKind::Choice]).map(|(o, kind)| Row { kind, label: o.lines[0].clone(), cursor: o.cursor, ..Row::default() }).collect();
        let at = Some(tabs.len());
        let answers = if told { listed } else { answers(&s.above, &[]) };
        let form = Form { at, tabs, question: "Submit your answers?".into(), review: true, rows, answers, ..Form::default() };
        return Some(Read { form, whole: told || !s.cut, told });
    }

    // the question this screen is on: the one whose whole line it shows, else the only one whose choices fit
    let fitting: Vec<usize> = (0..questions.len()).filter(|&i| shows(&s, &questions[i])).collect();
    let above = squeeze(&s.above.join(" "));
    let found = fitting.iter().copied().find(|&i| squeeze(str_of(&questions[i], "question")) == above).or_else(|| (fitting.len() == 1).then(|| fitting[0]));
    let form = match found {
        Some(at) => told(&s, &questions[at], at, several, tabs(&strip))?,
        None => drawn(&s)?,
    };
    // a multiple choice's ticks are only on the screen: one that is out of sight is not known
    let ticks_hidden = found.is_some_and(|i| form.multi && (1..=options_of(&questions[i]).len()).any(|n| s.options.iter().all(|o| o.n != n)));
    let whole = !ticks_hidden && (found.is_some() || (s.strip.is_some() && !s.cut));
    let mut form = form;
    if form.multi && whole {
        form.max = fits(&s, rows.len());
    }
    Some(Read { form, whole, told: found.is_some() })
}

/// How long the typed answer of a multiple choice may be for the whole dialog to stay on a pane of `rows` rows (0: not known).
/// Words wrap before the edge, so a tenth of each line is left for that.
fn fits(s: &Screen, rows: usize) -> usize {
    // the choice after the call's own is the text field, and its lines are what grows
    let field = s.options.last().map_or(1, |o| o.lines.len());
    let free = rows.saturating_sub(s.height.saturating_sub(field));
    // (the text starts 11 columns in, past the number and the box)
    (free * s.width.saturating_sub(12) * 9 / 10).min(MAX_ANSWER)
}

/// The form of a question the hook told: its words, and the screen's marks and highlight.
fn told(s: &Screen, q: &Value, at: usize, several: bool, tabs: Vec<Tab>) -> Option<Form> {
    let options = options_of(q);
    let multi = q["multiSelect"] == true;
    let seen = |n: usize| s.options.iter().find(|o| o.n == n);
    let mut rows: Vec<Row> = options
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let at = seen(i + 1);
            let on = at.is_some_and(|a| a.mark == Some(true) || unticked(&a.lines[0]).1);
            Row { kind: RowKind::Choice, label: str_of(o, "label").into(), desc: str_of(o, "description").into(), on, cursor: at.is_some_and(|a| a.cursor) }
        })
        .collect();
    // after the call's choices: the text field, then whatever else this claude offers. The field has its place even when the pane does not
    // show it, or every count of arrows past it would be one short.
    let (row, text) = seen(options.len() + 1).map_or_else(|| (Row { kind: RowKind::Other, label: TYPE_HERE.into(), ..Row::default() }, String::new()), field);
    rows.push(row);
    for o in s.options.iter().filter(|o| o.n > options.len() + 1) {
        rows.push(Row { kind: RowKind::Choice, label: o.lines.join(" "), cursor: o.cursor, ..Row::default() });
    }
    if multi {
        let (kind, label) = if several { (RowKind::Next, "Next") } else { (RowKind::Submit, "Submit") };
        rows.push(Row { kind, label: label.into(), cursor: s.way.as_ref().is_some_and(|w| w.1), ..Row::default() });
    }
    // a highlight on a row that is not listed here would make every count of arrows wrong
    (rows.iter().filter(|r| r.cursor).count() == 1).then(|| Form {
        at: several.then_some(at),
        tabs,
        question: str_of(q, "question").into(),
        header: str_of(q, "header").into(),
        multi,
        rows,
        text,
        ..Form::default()
    })
}

/// The text field's row, and what is typed in it.
fn field(o: &Seen) -> (Row, String) {
    let mut lines = o.lines.clone();
    let (first, ticked) = unticked(&lines[0]);
    let (first, mut on) = (first.to_string(), ticked || o.mark == Some(true));
    lines[0] = first;
    let all = lines.join(" ");
    let empty = all.starts_with(TYPE_HERE) && all.len() <= TYPE_HERE.len() + " else".len();
    on &= !empty;
    let text = if empty { String::new() } else { all };
    (Row { kind: RowKind::Other, label: TYPE_HERE.into(), desc: String::new(), on, cursor: o.cursor }, text)
}

/// The form as the screen alone has it: claude's own list, its text field last (older claude: "Chat about this" after that).
fn drawn(s: &Screen) -> Option<Form> {
    let strip = s.strip.as_deref()?;
    let multi = s.options.iter().any(|o| o.mark.is_some());
    let chat = usize::from(s.options.last().is_some_and(|o| o.lines[0].starts_with("Chat about")));
    let other = s.options.len().checked_sub(1 + chat)?;
    let tabs = strip_tabs(strip);
    let mut text = String::new();
    let mut rows: Vec<Row> = s
        .options
        .iter()
        .enumerate()
        .map(|(i, o)| {
            if i == other {
                let (row, typed) = field(o);
                text = typed;
                return row;
            }
            let (label, ticked) = unticked(&o.lines[0]);
            Row { kind: RowKind::Choice, label: label.into(), desc: o.lines[1..].join(" "), on: ticked || o.mark == Some(true), cursor: o.cursor }
        })
        .collect();
    if let Some((word, cursor)) = &s.way {
        let kind = if word == "Next" { RowKind::Next } else { RowKind::Submit };
        rows.push(Row { kind, label: word.clone(), cursor: *cursor, ..Row::default() });
    }
    let header = strip.strip_prefix("Ask · ").filter(|_| tabs.is_empty()).unwrap_or("").to_string();
    Some(Form { tabs, at: None, question: s.above.join(" "), header, multi, rows, text, ..Form::default() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn real(name: &str) -> Vec<String> {
        let path = format!("{}/../../fixtures/asks/{name}.txt", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(path).unwrap().lines().map(String::from).collect()
    }

    /// What the PermissionRequest hook of claude 2.1.358 said for the call the fixtures show.
    fn input() -> Value {
        let opt = |l: &str, d: &str| json!({"label": l, "description": d});
        json!({"questions": [
            {"question": "When should the export start? You must still be able to cancel it.", "header": "Start", "multiSelect": false, "options": [
                opt("On click (Recommended)", "Starts only when someone clicks Export or asks for a file; closing, cancelling or deleting before that stays possible"),
                opt("After 1 minute", "Leaves time to change your mind"), opt("At midnight", "Runs once a day")]},
            {"question": "Which formats should it write?", "header": "Formats", "multiSelect": true, "options": [
                opt("CSV", "For spreadsheets"), opt("JSON", "For other programs"), opt("PDF", "For printing")]},
            {"question": "Who may delete an old export?", "header": "Who", "multiSelect": false, "options": [
                opt("Owner only", "Just the person who made it"), opt("Any member", "Everyone on the team")]},
        ]})
    }

    fn form(name: &str, hook: bool) -> Read {
        let input = input();
        read(&real(name), hook.then_some(&input)).unwrap_or_else(|| panic!("{name}: no form"))
    }

    fn labels(f: &Form) -> Vec<&str> {
        f.rows.iter().map(|r| r.label.as_str()).collect()
    }

    fn cursor(f: &Form) -> usize {
        f.rows.iter().position(|r| r.cursor).unwrap()
    }

    #[test]
    fn a_question_is_read_with_every_choice_and_its_description_and_none_of_the_chat_above_it() {
        for hook in [true, false] {
            let r = form("form_single_narrow", hook);
            let f = r.form;
            assert!(r.whole, "hook {hook}");
            assert_eq!(f.question, "When should the export start? You must still be able to cancel it.", "hook {hook}");
            assert_eq!(labels(&f), ["On click (Recommended)", "After 1 minute", "At midnight", "Type something"], "hook {hook}");
            assert_eq!(f.rows[0].desc, "Starts only when someone clicks Export or asks for a file; closing, cancelling or deleting before that stays possible");
            assert_eq!((f.rows[3].kind, cursor(&f), f.multi, f.review), (RowKind::Other, 0, false, false));
            assert_eq!(f.tabs.iter().map(|t| (t.h.as_str(), t.done)).collect::<Vec<_>>(), [("Start", false), ("Formats", false), ("Who", false)]);
            // which tab is shown is only a colour on screen: the hook's input says it
            assert_eq!(f.at, hook.then_some(0));
        }
    }

    #[test]
    fn a_multiple_choice_has_its_ticks_and_its_way_on() {
        for hook in [true, false] {
            let f = form("form_multi", hook).form;
            assert_eq!(labels(&f), ["CSV", "JSON", "PDF", "Type something", "Next"], "hook {hook}");
            assert!(f.multi && f.rows.iter().all(|r| !r.on));
            assert_eq!(f.tabs[0], Tab { h: "Start".into(), done: true });
            let next = form("form_multi_next", hook).form;
            assert_eq!((next.rows[cursor(&next)].kind, next.rows[0].desc.as_str()), (RowKind::Next, "For spreadsheets"));
        }
    }

    #[test]
    fn a_typed_answer_is_read_back_however_the_pane_wraps_it() {
        let typed = "After the list has 4 recipes, and the owner clearly presses start";
        for name in ["form_typed", "form_typed_40"] {
            for hook in [true, false] {
                let f = form(name, hook).form;
                assert_eq!((f.text.as_str(), f.rows[3].kind, f.rows[3].on), (typed, RowKind::Other, true), "{name} hook {hook}");
                assert_eq!(f.rows[..3].iter().filter(|r| r.on).count(), 0);
            }
        }
    }

    /// The words the long fixtures were typed with.
    fn words(n: usize) -> String {
        let all: String = (0..n / 20 + 1).map(|i| format!("w{i:03} is a demo word. ")).collect();
        all[..n].trim().to_string()
    }

    #[test]
    fn a_field_grown_past_the_pane_is_read_by_its_end() {
        for name in ["form_long_field", "form_long_multi_field"] {
            let shown = field_tail(&real(name)).unwrap_or_else(|| panic!("{name}"));
            let typed = bare(&words(2000));
            assert!(shown.ends_with(&typed[typed.len() - 600..]), "{name}: {shown}");
            // without an editor in its environment claude words the footer of the same field differently
            let bare_env: Vec<String> = real(name)
                .iter()
                .map(|l| l.replace("enter to submit · ctrl+g to edit in VS Code", "↑/↓ to navigate · enter to submit"))
                .map(|l| l.replace("enter to confirm · ctrl+g to edit in VS Code", "↑/↓ to navigate · enter to confirm"))
                .collect();
            assert_eq!(field_tail(&bare_env).as_ref(), Some(&shown), "{name}, no editor");
        }
        // with a row under the highlight that has a mark, or with nothing out of sight, this is not that screen
        for name in ["form_single_narrow", "form_multi_next", "form_long_choices", "form_long_review"] {
            assert_eq!(field_tail(&real(name)), None, "{name}");
        }
    }

    /// Arrows are counted over the rows: one the pane does not show must still be there. A tick that is not on screen is not known.
    #[test]
    fn choices_out_of_sight_keep_their_places_and_a_multiple_choice_with_one_is_not_whole() {
        let single = form("form_long_choices", true);
        assert!(single.whole);
        assert_eq!(labels(&single.form), ["On click (Recommended)", "After 1 minute", "At midnight", "Type something"]);
        let multi = form("form_long_multi_hidden", true);
        assert_eq!(labels(&multi.form), ["CSV", "JSON", "PDF", "Type something", "Next"]);
        assert!(!multi.whole, "JSON is ticked on that screen, out of sight");
        let shown = form("form_multi", true).form;
        assert!(shown.max > 0 && shown.max < MAX_ANSWER, "{}", shown.max);
    }

    #[test]
    fn an_answer_the_review_page_cannot_show_is_still_listed() {
        let f = form("form_long_review", true).form;
        let got: Vec<(&str, &str)> = f.answers.iter().map(|a| (a.h.as_str(), a.a.as_str())).collect();
        assert_eq!(got, [("Start", NOT_SHOWN), ("Formats", "Not answered"), ("Who", "Not answered")]);
    }

    #[test]
    fn the_review_page_lists_the_answers_and_sends_them() {
        for hook in [true, false] {
            let f = form("form_review", hook).form;
            assert_eq!((f.review, f.at, labels(&f)), (true, Some(3), vec!["Submit answers", "Cancel"]), "hook {hook}");
            let got: Vec<(&str, &str)> = f.answers.iter().map(|a| (a.h.as_str(), a.a.as_str())).collect();
            assert_eq!(got, [("Start", "After the list has 4 recipes, and the owner clearly presses start"), ("Formats", "Not answered"), ("Who", "Not answered")]);
        }
    }

    /// Input of an earlier call (its end was never told) says nothing about the screen.
    #[test]
    fn input_that_is_not_what_the_screen_shows_is_not_used() {
        let other = json!({"questions": [{"question": "Drop which database?", "header": "DB", "options": [{"label": "staging"}, {"label": "production"}]}]});
        let f = read(&real("form_multi"), Some(&other)).unwrap().form;
        assert_eq!((f.question.as_str(), f.at), ("Which formats should it write?", None));
    }

    /// claude asks "Do you want to …?" through the tool too: the screen reads like a permission dialog, and is the form all the same.
    #[test]
    fn a_question_that_reads_like_a_permission_one_is_still_a_form() {
        let ask = |t: &str| t.replace("Which formats should it write?", "Do you want to change these?");
        let rows: Vec<String> = real("form_multi").iter().map(|l| ask(l).replace("←/→ to switch", "↑/↓ to navigate")).collect();
        assert!(crate::detect::permission_shown(&rows));
        let hook: Value = serde_json::from_str(&ask(&input().to_string())).unwrap();
        let mut s1 = crate::detect::S1::default();
        s1.on_hook("UserPromptSubmit", &json!({}));
        s1.on_hook("PermissionRequest", &json!({"tool_name": "AskUserQuestion", "tool_input": hook}));
        let ask = crate::detect::ask(&rows, &s1).unwrap();
        assert_eq!(ask.form.map(|f| (f.at, f.multi)), Some((Some(1), true)));
    }

    /// The screen alone says a question too: the hook's words still go before it (which tab is shown, a choice the pane has cut).
    #[test]
    fn what_the_hook_told_goes_before_what_the_screen_alone_says() {
        let mut s1 = crate::detect::S1::default();
        s1.on_hook("UserPromptSubmit", &json!({}));
        s1.on_hook("PreToolUse", &json!({"tool_name": "AskUserQuestion", "tool_input": input()}));
        let ask = crate::detect::ask(&real("form_multi"), &s1).unwrap();
        assert_eq!(ask.form.map(|f| (f.at, f.header)), Some((Some(1), "Formats".into())));
    }

    #[test]
    fn a_screen_that_is_no_question_is_no_form() {
        for name in ["bash_short", "bash_oneline", "trust_repository", "plan_long", "question_scrolled"] {
            assert!(read(&real(name), None).is_none(), "{name}");
        }
    }
}
