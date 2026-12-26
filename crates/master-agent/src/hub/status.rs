//! The line under a session's name on a device: what the session is doing. A question it waits on is known already; else it is read
//! from the transcript; from the screen only what claude itself said, so that nothing of Claude Code's own (update notices, tips, the
//! spinner, the status bar, hints) can show.
use crate::remote::feed::items_of;
use ma_master::worker_redact::redact;
use ma_master::worker_transcript::new_records;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

const LINE_CHARS: usize = 200;
/// A transcript is read from its end: this much, then more when that holds nothing to say (one huge record).
const TAILS: [u64; 3] = [256 * 1024, 1024 * 1024, 4 * 1024 * 1024];

/// `ask` is the question as the device gets it (null: none), `working` whether the pane is in a turn, `rows` its screen.
pub fn line(ask: &Value, working: bool, transcript: Option<&Path>, rows: &[String], title: &str) -> String {
    let asked = one_line(&question(ask));
    if !asked.is_empty() {
        return asked;
    }
    transcript.and_then(|p| cached(p, if working { Read::Current } else { Read::Outcome })).unwrap_or_else(|| on_screen(rows, title))
}

/// A question in one line, as the phone app words it.
fn question(ask: &Value) -> String {
    let at = |i: usize| ask["body"][i].as_str().unwrap_or("").trim();
    if ask["kind"] == "permission" && !at(1).is_empty() {
        return match at(0) {
            "Bash command" => at(1).to_string(),
            "Edit file" | "Write file" | "Create file" => format!("Edit {}?", at(1)),
            other => format!("{other}: {}", at(1)),
        };
    }
    ask["title"].as_str().filter(|t| !t.is_empty()).map_or_else(|| at(0).to_string(), String::from)
}

/// Redacted, without control characters or runs of blanks, cut.
fn one_line(s: &str) -> String {
    let s: String = redact(s).chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| !c.is_control()).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(LINE_CHARS).collect()
}

/// `[label](address)` is its label; bold and code marks go.
fn unmarked(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        let link = rest[open..].find("](").and_then(|mid| rest[open + mid..].find(')').map(|end| (mid, mid + end)));
        let Some((mid, end)) = link else { break };
        out.push_str(rest[..open].trim_end_matches('!'));
        out.push_str(&rest[open + 1..open + mid]);
        rest = &rest[open + end + 1..];
    }
    out.push_str(rest);
    out.replace("**", "").replace('`', "")
}

/// The lines of an answer that say something, without their markdown, each with whether it is a heading. Code blocks, tables and rules are left out.
fn said(text: &str) -> Vec<(String, bool)> {
    let mut fenced = false;
    text.lines().filter_map(|l| {
        let mut l = l.trim();
        if l.starts_with("```") || l.starts_with("~~~") {
            fenced = !fenced;
            return None;
        }
        if fenced || l.starts_with('|') || l.chars().all(|c| "-*_= ".contains(c)) {
            return None;
        }
        let heading = l.starts_with('#');
        l = l.trim_start_matches(['#', '>']).trim_start();
        l = ["- [ ] ", "- [x] ", "- ", "* ", "+ "].iter().find_map(|m| l.strip_prefix(m)).unwrap_or(l);
        let numbered = l.trim_start_matches(|c: char| c.is_ascii_digit());
        if numbered.len() < l.len() {
            l = numbered.strip_prefix(". ").unwrap_or(l);
        }
        let l = one_line(&unmarked(l));
        (!l.is_empty()).then_some((l, heading))
    }).collect()
}

fn first_line(text: &str) -> Option<String> {
    let lines = said(text);
    lines.iter().find(|l| !l.1).or(lines.first()).map(|l| l.0.clone())
}

fn latest_sentence(text: &str) -> Option<String> {
    let line = said(text).pop()?.0;
    let start = [". ", "! ", "? "].iter().filter_map(|end| line.rmatch_indices(end).next().map(|(i, m)| i + m.len())).max();
    Some(line[start.unwrap_or(0)..].to_string())
}

/// A running tool in words: what claude says the call does, else its verb and what it acts on.
fn step(item: &Value, input: &Value) -> String {
    if let Some(d) = input["description"].as_str().map(one_line).filter(|d| !d.is_empty()) {
        return d;
    }
    let target = item["target"].as_str().unwrap_or("");
    let name = item["name"].as_str().unwrap_or("?");
    let verb = match item["cat"].as_str().unwrap_or("") {
        "run" | "ask" if !target.is_empty() => return one_line(target),
        "read" => "Reading",
        "edit" => "Editing",
        "search" => "Searching",
        "list" => "Listing",
        "fetch" => "Fetching",
        "web" => "Searching the web:",
        "todo" => return "Updating the plan".into(),
        _ => "Running",
    };
    one_line(&format!("{verb} {}", if target.is_empty() { name } else { target }))
}

/// The items of the records, newest first, each tool with what it was called with.
fn newest_first(records: &[(u64, Value)]) -> impl Iterator<Item = (Value, Value)> + '_ {
    records.iter().rev().flat_map(|(offset, record)| {
        items_of(*offset, record).into_iter().rev().map(move |item| {
            let blocks = record["message"]["content"].as_array();
            let input = blocks.and_then(|b| b.iter().find(|b| b["type"] == "tool_use" && b["id"] == item["id"])).map_or(Value::Null, |b| b["input"].clone());
            (item, input)
        })
    })
}

/// In a turn: the tool that runs, else claude's latest sentence, else the last tool, else what was asked.
fn current(records: &[(u64, Value)]) -> Option<String> {
    let mut finished = HashSet::new();
    let mut ran = None;
    for (item, input) in newest_first(records) {
        match item["k"].as_str()? {
            "result" => {
                finished.insert(item["id"].to_string());
            }
            "tool" if !finished.contains(&item["id"].to_string()) => return Some(step(&item, &input)),
            "tool" => {
                ran.get_or_insert_with(|| step(&item, &input));
            }
            "assistant" => {
                if let Some(s) = latest_sentence(item["text"].as_str().unwrap_or("")) {
                    return Some(s);
                }
            }
            "user" if item["from"] == "the window" => return ran.or_else(|| Some("Reading what the workers sent".into())),
            "user" => return ran.or_else(|| first_line(item["text"].as_str().unwrap_or("")).map(|t| one_line(&format!("Working on: {t}")))),
            _ => {}
        }
    }
    ran
}

/// Between turns: what the last turn reported or asked the master, else the first line of claude's last reply.
fn outcome(records: &[(u64, Value)]) -> Option<String> {
    let mut reply = None;
    for (item, input) in newest_first(records) {
        match item["k"].as_str()? {
            "assistant" if reply.is_none() => reply = first_line(item["text"].as_str().unwrap_or("")),
            "tool" => {
                let told = match item["name"].as_str() {
                    Some("mcp__master__report") => input["text"].as_str(),
                    Some("mcp__master__ask_master") => input["question"].as_str(),
                    _ => None,
                };
                if let Some(line) = told.and_then(|t| first_line(&redact(t))) {
                    return Some(line);
                }
            }
            "user" if reply.is_some() => return reply,
            _ => {}
        }
    }
    reply
}

fn read(path: &Path, len: u64, what: Read) -> Option<String> {
    for tail in TAILS {
        let from = len.saturating_sub(tail);
        let (records, _) = new_records(Some(path), from);
        let line = match what {
            Read::Current => current(&records),
            Read::Outcome => outcome(&records),
            Read::Answer => answered(&records),
        };
        if line.is_some() || from == 0 {
            return line;
        }
    }
    None
}

/// The last line that says something of claude's latest answer.
fn answered(records: &[(u64, Value)]) -> Option<String> {
    newest_first(records)
        .filter(|(item, _)| item["k"] == "assistant")
        .find_map(|(item, _)| said(&redact(item["text"].as_str().unwrap_or(""))).pop().map(|l| l.0))
}

/// What a device shows of the master's latest answer.
pub fn answer(transcript: &Path) -> Option<String> {
    cached(transcript, Read::Answer)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Read {
    /// the line between turns
    Outcome,
    /// the line in a turn
    Current,
    Answer,
}

/// The panes are looked at twice a second: a transcript that has not changed is not read again.
fn cached(path: &Path, what: Read) -> Option<String> {
    type Seen = HashMap<(PathBuf, Read), (u64, Option<SystemTime>, Option<String>)>;
    static SEEN: OnceLock<Mutex<Seen>> = OnceLock::new();
    let meta = std::fs::metadata(path).ok()?;
    let (len, modified, key) = (meta.len(), meta.modified().ok(), (path.to_path_buf(), what));
    let seen = SEEN.get_or_init(Default::default);
    if let Some((l, m, line)) = seen.lock().unwrap().get(&key) {
        if (*l, *m) == (len, modified) {
            return line.clone();
        }
    }
    let line = read(path, len, what);
    seen.lock().unwrap().insert(key, (len, modified, line.clone()));
    line
}

/// With no transcript to read: the last thing claude wrote on the screen (its lines start with a dot), else the terminal's title.
/// Everything else on a screen may be Claude Code's own.
fn on_screen(rows: &[String], title: &str) -> String {
    let wrote = rows.iter().rev().filter_map(|r| ["⏺ ", "● "].iter().find_map(|dot| r.trim_start().strip_prefix(dot)));
    if let Some(line) = wrote.filter(|l| !l.contains("How is Claude doing")).map(|l| one_line(&unmarked(l))).find(|l| !l.is_empty()) {
        return line;
    }
    // the title opens with a spinner glyph; its own name says nothing
    let title = one_line(title.trim_start_matches(|c: char| !c.is_alphanumeric()));
    if title == "Claude Code" { String::new() } else { title }
}
