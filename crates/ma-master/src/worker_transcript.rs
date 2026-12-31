//! Reading a CLI worker's transcript (worker_util.py new_records / turn_end / render / report_out): the answer text of a turn,
//! condensed history lines, the `RESULT` + `REPORT` lines. Redacted on the way out.
use crate::worker_redact::redact;
use crate::worker_text::{one_line, py_strip, strip_control};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const REPORT_CHARS: usize = 4000;

/// (records with the byte offset after each, new offset): the complete transcript records from `offset`; a half-written line waits.
pub fn new_records(path: Option<&Path>, offset: u64) -> (Vec<(u64, Value)>, u64) {
    let Some(path) = path else { return (vec![], offset) };
    let Ok(mut f) = std::fs::File::open(path) else { return (vec![], offset) };
    if f.seek(SeekFrom::Start(offset)).is_err() {
        return (vec![], offset);
    }
    let mut data = vec![];
    if f.read_to_end(&mut data).is_err() {
        return (vec![], offset);
    }
    let (mut records, mut used) = (vec![], 0usize);
    for raw in data.split_inclusive(|b| *b == b'\n') {
        if !raw.ends_with(b"\n") {
            break;
        }
        used += raw.len();
        if let Ok(v @ Value::Object(_)) = serde_json::from_slice::<Value>(raw) {
            // a Codex rollout is told in the same records
            let v = if ma_agent::codex::history::is_rollout(&v) { ma_agent::codex::history::normalize(&v) } else { Some(v) };
            if let Some(v) = v {
                records.push((offset + used as u64, v));
            }
        }
    }
    (records, offset + used as u64)
}

pub fn assistant_text(record: &Value) -> String {
    let content = &record["message"]["content"];
    match content {
        Value::String(s) => py_strip(s).to_string(),
        Value::Array(bs) => {
            let t: Vec<&str> = bs.iter().filter(|b| b["type"] == "text").map(|b| b["text"].as_str().unwrap_or("")).collect();
            py_strip(&t.join("\n")).to_string()
        }
        _ => String::new(),
    }
}

/// A user pressed Esc: the transcript gets a user record `[Request interrupted by user]` (and no end_turn).
pub fn interrupt_mark(record: &Value) -> bool {
    if record["type"] != "user" || record["isSidechain"].as_bool().unwrap_or(false) {
        return false;
    }
    let text = match &record["message"]["content"] {
        Value::Array(bs) => bs.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join(" "),
        Value::String(s) => s.clone(),
        _ => return false,
    };
    py_strip(&text).starts_with("[Request interrupted by user")
}

/// A turn ended since `wait_off`: (offset to continue from, text of the turn's last answer, interrupted). A turn ends with an
/// assistant record whose stop_reason is end_turn, or is cut by Esc (the interrupt mark).
pub fn turn_end(path: Option<&Path>, wait_off: u64) -> Option<(u64, String, bool)> {
    let (records, end) = new_records(path, wait_off);
    scan_turn(records.iter().map(|(_, r)| r), end)
}

fn scan_turn<'a>(records: impl Iterator<Item = &'a Value>, end: u64) -> Option<(u64, String, bool)> {
    let (mut ended, mut interrupted, mut text) = (false, false, String::new());
    for record in records {
        if interrupt_mark(record) {
            ended = true;
            interrupted = true;
            continue;
        }
        if record["type"] != "assistant" || record["isSidechain"].as_bool().unwrap_or(false) || !record["message"].is_object() {
            continue;
        }
        let stop = record["message"]["stop_reason"].as_str();
        if stop != Some("stop_sequence") {
            let t = assistant_text(record);
            if !t.is_empty() {
                text = t;
            }
        }
        if stop == Some("end_turn") {
            ended = true;
            interrupted = false;
        }
    }
    ended.then_some((end, text, interrupted))
}

/// Whether claude's last act was its `report` call: no tool use after it, waiting (Poll) aside. A tool called from a REPL script has a record
/// of its own after the script's, so a report from a script and work later in the same script count too.
pub fn ends_on_report(path: Option<&Path>) -> bool {
    let report = format!("mcp__{}__report", ma_proto::tool::SERVER_NAME);
    let mut last = false;
    for (_, r) in &new_records(path, 0).0 {
        // other record types (request logs) repeat earlier messages
        if r["type"] != "assistant" || r["isSidechain"].as_bool().unwrap_or(false) {
            continue;
        }
        for b in r["message"]["content"].as_array().into_iter().flatten() {
            if b["type"] == "tool_use" && b["name"] != "Poll" {
                last = b["name"] == report.as_str();
            }
        }
    }
    last
}

/// Whether `record` is the transcript's entry for the submitted `prompt`, and if so whether the user typed it. Claude Code says who made
/// a prompt only here (`origin`), not in the hook's payload: a task notification, a scheduled job, a usage-limit continuation and another
/// session's message all come through UserPromptSubmit like typing. A prompt typed while claude works is a `queued_command` attachment, a
/// slash command is recorded as its tags. None: not that prompt's record.
pub fn typed_by_user(record: &Value, prompt: &str) -> Option<bool> {
    if record["isSidechain"].as_bool().unwrap_or(false) {
        return None;
    }
    let (content, origin) = match record["type"].as_str() {
        Some("user") => (&record["message"]["content"], &record["origin"]),
        Some("attachment") if record["attachment"]["type"] == "queued_command" => (&record["attachment"]["prompt"], &record["attachment"]["origin"]),
        _ => return None,
    };
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(bs) => bs.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => return None,
    };
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let command = prompt.split_whitespace().next().filter(|w| w.starts_with('/'));
    let same = words(&text) == words(prompt) || command.is_some_and(|c| text.contains(&format!("<command-name>{c}</command-name>")));
    same.then(|| origin["kind"] == "human")
}

/// [`typed_by_user`] for a prompt just submitted: ask the returned check until its record is there (claude writes it after the hook).
pub fn typed_check(transcript: PathBuf, prompt: String) -> ma_guard::TypedCheck {
    let mut offset = std::fs::metadata(&transcript).map_or(0, |m| m.len());
    Box::new(move || {
        let (records, end) = new_records(Some(&transcript), offset);
        let typed = records.iter().find_map(|(_, r)| typed_by_user(r, &prompt));
        if typed.is_none() {
            offset = end;
        }
        typed
    })
}

/// Codex's rollout: the user typed `prompt` in turn `turn` only when that turn's `task_started` says so (`turn_trigger` "user", and no
/// parent turn or agent path started it) and a `UserMessage` of that turn has those words. None: the rollout has not said yet.
pub fn codex_typed_by_user(records: &[Value], turn: &str, prompt: &str) -> Option<bool> {
    if turn.is_empty() {
        return Some(false);
    }
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let want = words(prompt);
    let (mut attributed, mut said) = (None, false);
    for r in records {
        let p = &r["payload"];
        if r["type"] != "event_msg" {
            continue;
        }
        if p["type"] == "task_started" {
            let a = &p["turn_attribution"];
            if a["turn_id"].as_str().or_else(|| p["turn_id"].as_str()) == Some(turn) {
                let user = a["turn_trigger"].as_str() == Some("user") && a["parent_turn_id"].is_null() && a["initiating_agent_path"].is_null();
                attributed = Some(user);
            }
        } else if p["type"] == "item_completed" && p["turn_id"].as_str() == Some(turn) && p["item"]["type"] == "UserMessage" {
            let text: String = p["item"]["content"].as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n");
            if words(&text) == want {
                said = true;
            }
        }
    }
    match attributed {
        Some(true) if said => Some(true),
        Some(true) => None,
        _ => attributed,
    }
}

/// The complete JSON records of a rollout written from `offset` on; a half-written line waits.
fn rollout_records(path: &Path, offset: u64) -> (Vec<Value>, u64) {
    let Ok(mut f) = std::fs::File::open(path) else { return (vec![], offset) };
    if f.seek(SeekFrom::Start(offset)).is_err() {
        return (vec![], offset);
    }
    let mut data = vec![];
    if f.read_to_end(&mut data).is_err() {
        return (vec![], offset);
    }
    let (mut out, mut used) = (vec![], 0usize);
    for raw in data.split_inclusive(|b| *b == b'\n') {
        if !raw.ends_with(b"\n") {
            break;
        }
        used += raw.len();
        if let Ok(v @ Value::Object(_)) = serde_json::from_slice::<Value>(raw) {
            out.push(v);
        }
    }
    (out, offset + used as u64)
}

/// [`codex_typed_by_user`] for a prompt just submitted: read the rollout on as Codex writes it.
pub fn codex_typed_check(transcript: PathBuf, prompt: String, turn: String) -> ma_guard::TypedCheck {
    let (mut offset, mut records) = (0u64, Vec::<Value>::new());
    Box::new(move || {
        let (new, end) = rollout_records(&transcript, offset);
        offset = end;
        records.extend(new);
        codex_typed_by_user(&records, &turn, &prompt)
    })
}

/// A user record that starts a turn: a typed prompt, not a tool result.
fn starts_turn(r: &Value) -> bool {
    if r["type"] != "user" || r["isSidechain"].as_bool().unwrap_or(false) || interrupt_mark(r) {
        return false;
    }
    match &r["message"]["content"] {
        Value::String(_) => true,
        Value::Array(bs) => bs.iter().any(|b| b["type"] == "text" || b["type"] == "image"),
        _ => false,
    }
}

/// The words of a user record that starts a turn.
pub fn user_text(r: &Value) -> Option<String> {
    if !starts_turn(r) {
        return None;
    }
    let text = match &r["message"]["content"] {
        Value::String(s) => s.clone(),
        Value::Array(bs) => bs.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => return None,
    };
    Some(py_strip(&text).to_string()).filter(|t| !t.is_empty())
}

/// claude's own record that a background command ended.
fn task_notification(r: &Value) -> bool {
    r["origin"]["kind"] == "task-notification"
}

/// The turn the transcript stops in the middle of: a key for its prompt (the record's uuid, else its line number). None: the last turn
/// ended (end_turn, or Esc) or nothing was asked yet. A restart that cuts a turn leaves exactly this behind.
pub fn cut_turn(path: Option<&Path>) -> Option<String> {
    let (records, _) = new_records(path, 0);
    let ended = |from: usize, to: usize| scan_turn(records[from..to].iter().map(|(_, r)| r), 0).is_some();
    let mut i = records.iter().rposition(|(_, r)| starts_turn(r))?;
    if ended(i, records.len()) {
        return None;
    }
    // A resumed claude notes the background commands the restart ended: a task notification nothing answers. It is not a new turn: the
    // one it follows, if that never ended, is still the cut one (and has the key the snapshot took).
    let mut end = records.len();
    while task_notification(&records[i].1) && !records[i + 1..end].iter().any(|(_, r)| r["type"] == "assistant") {
        let Some(before) = records[..i].iter().rposition(|(_, r)| starts_turn(r)) else { break };
        if ended(before, i) {
            break;
        }
        (i, end) = (before, i);
    }
    Some(records[i].1["uuid"].as_str().map(String::from).unwrap_or_else(|| format!("line{i}")))
}

/// The last turn that finished (whatever `wait_off` says): its final answer text and whether Esc cut it.
pub fn last_finished_turn(path: Option<&Path>) -> Option<(String, bool)> {
    let (records, _) = new_records(path, 0);
    let mut turn_start = 0;
    let mut last = None;
    for (i, (_, r)) in records.iter().enumerate() {
        if starts_turn(r) {
            turn_start = i;
        }
        let end = r["type"] == "assistant" && !r["isSidechain"].as_bool().unwrap_or(false) && r["message"]["stop_reason"] == "end_turn" || interrupt_mark(r);
        if end {
            if let Some((_, t, i)) = scan_turn(records[turn_start..=i].iter().map(|(_, r)| r), 0) {
                last = Some((t, i));
            }
        }
    }
    last
}

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub fn summary(block: &Value) -> String {
    let inp = &block["input"];
    for key in ["command", "file_path", "path", "pattern", "url", "description", "prompt"] {
        if let Some(s) = inp.get(key).and_then(|v| v.as_str()) {
            return clip(&one_line(&redact(s)), 160);
        }
    }
    let empty = json!({});
    clip(&one_line(&redact(&crate::worker_files::py_dumps(if inp.is_null() { &empty } else { inp }))), 160)
}

/// Condensed history lines (TEXT / TOOL / RESULT) of transcript records.
pub fn render(name: &str, records: &[(u64, Value)]) -> Vec<String> {
    let mut out = vec![];
    for (_, ev) in records {
        match ev["type"].as_str() {
            Some("assistant") => {
                let blocks: Vec<Value> = match &ev["message"]["content"] {
                    Value::String(s) => vec![json!({"type": "text", "text": s})],
                    Value::Array(a) => a.clone(),
                    _ => vec![],
                };
                for b in blocks.iter().filter(|b| b.is_object()) {
                    let t = b["text"].as_str().unwrap_or("");
                    if b["type"] == "text" && !py_strip(t).is_empty() {
                        let text = redact(py_strip(t));
                        let more = if text.chars().count() > 1500 { "..." } else { "" };
                        out.push(format!("TEXT\t{name}\t{}{more}", one_line(&clip(&text, 1500))));
                    } else if b["type"] == "tool_use" {
                        out.push(format!("TOOL\t{name}\t{}\t{}", b["name"].as_str().unwrap_or("?"), summary(b)));
                    }
                }
            }
            Some("result") => {
                let text = ev["result"].as_str().filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| {
                    let mut t = ev["subtype"].as_str().filter(|s| !s.is_empty()).unwrap_or("no text").to_string();
                    if let Some(errs) = ev["errors"].as_array().filter(|a| !a.is_empty()) {
                        t += &format!(": {}", errs.iter().map(|e| e.as_str().map(String::from).unwrap_or(e.to_string())).collect::<Vec<_>>().join("; "));
                    }
                    t
                });
                let err = ev["is_error"].as_bool().unwrap_or(false);
                out.push(format!("RESULT\t{name}\t{}\t{}", if err { "true" } else { "false" }, one_line(&redact(&text))));
            }
            _ => {}
        }
    }
    out
}

/// `RESULT name done|error`, then the worker's whole final message as `REPORT name <line>` lines: redacted whole, then cut at
/// REPORT_CHARS (the cut never hides a secret) with a closing `[truncated]` line.
pub fn report_lines(name: &str, is_error: bool, text: &str) -> Vec<String> {
    let t = strip_control(&redact(text));
    let t = py_strip(&t);
    let t = if t.is_empty() { "no text" } else { t };
    let mut out = vec![format!("RESULT\t{name}\t{}", if is_error { "error" } else { "done" })];
    for line in clip(t, REPORT_CHARS).split('\n') {
        out.push(format!("REPORT\t{name}\t{}", line.replace('\t', " ")));
    }
    if t.chars().count() > REPORT_CHARS {
        out.push(format!("REPORT\t{name}\t[truncated]"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(text: &str, stop: &str) -> Value {
        json!({"type": "assistant", "message": {"role": "assistant", "stop_reason": stop, "content": [{"type": "text", "text": text}]}})
    }

    /// Pass: the notification a resume appends for a killed background command does not hide the cut turn.
    #[test]
    fn an_unanswered_task_notification_leaves_the_cut_turn_cut() {
        let ask = |uuid: &str| json!({"type": "user", "uuid": uuid, "message": {"role": "user", "content": "do it"}});
        let note = json!({"type": "user", "uuid": "n", "origin": {"kind": "task-notification"}, "message": {"role": "user", "content": "<task-notification>stopped</task-notification>"}});
        let none = say("No response requested.", "stop_sequence");
        let cut = |records: &[Value]| cut_turn(Some(&file(records).1));
        assert_eq!(cut(&[ask("a"), say("working", "tool_use"), none.clone(), note.clone()]).as_deref(), Some("a"));
        // after a finished turn the notification is a turn of its own, and an answered one that was cut is too
        assert_eq!(cut(&[ask("a"), say("done", "end_turn"), note.clone()]).as_deref(), Some("n"));
        assert_eq!(cut(&[ask("a"), say("working", "tool_use"), note.clone(), say("on it", "tool_use")]).as_deref(), Some("n"));
        assert_eq!(cut(&[ask("a"), say("working", "tool_use"), note, say("done", "end_turn")]), None);
    }

    fn file(records: &[Value]) -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.jsonl");
        std::fs::write(&p, records.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
        (d, p)
    }

    #[test]
    fn a_turn_the_transcript_stops_in_the_middle_of_is_cut_and_keyed_by_its_prompt() {
        let user = |u: &str, t: &str| json!({"type": "user", "uuid": u, "message": {"content": t}});
        let tool_result = json!({"type": "user", "uuid": "tr", "message": {"content": [{"type": "tool_result", "content": "ok"}]}});
        // a prompt, a tool call, its result: no end_turn yet
        let (_d, p) = file(&[user("u1", "do it"), say("calling", "tool_use"), tool_result.clone()]);
        assert_eq!(cut_turn(Some(&p)).as_deref(), Some("u1"), "a tool result is not a new prompt");
        // the turn ended: nothing is cut; a new prompt after it, unanswered, is the cut one
        let (_d, p) = file(&[user("u1", "do it"), say("done", "end_turn")]);
        assert_eq!(cut_turn(Some(&p)), None);
        let (_d, p) = file(&[user("u1", "do it"), say("done", "end_turn"), user("u2", "and then"), say("working", "tool_use")]);
        assert_eq!(cut_turn(Some(&p)).as_deref(), Some("u2"));
        // Esc ended it: not cut; no uuid: the line number keys it; no transcript, no prompt: None
        let (_d, p) = file(&[user("u1", "x"), json!({"type": "user", "message": {"content": [{"type": "text", "text": "[Request interrupted by user]"}]}})]);
        assert_eq!(cut_turn(Some(&p)), None);
        let (_d, p) = file(&[say("old", "end_turn"), json!({"type": "user", "message": {"content": "no uuid"}})]);
        assert_eq!(cut_turn(Some(&p)).as_deref(), Some("line1"));
        assert_eq!(cut_turn(None), None);
        assert_eq!(cut_turn(Some(Path::new("/nonexistent/s.jsonl"))), None);
    }

    #[test]
    fn a_turn_ends_with_end_turn_and_gives_its_last_text() {
        let (_d, p) = file(&[json!({"type": "user", "message": {"content": "hi"}}), say("working", "tool_use"), say("done\nline", "end_turn")]);
        let (end, text, interrupted) = turn_end(Some(&p), 0).unwrap();
        assert_eq!((text.as_str(), interrupted), ("done\nline", false));
        assert_eq!(end, std::fs::metadata(&p).unwrap().len());
        assert!(turn_end(Some(&p), end).is_none(), "consumed");
    }

    #[test]
    fn esc_ends_a_turn_as_interrupted_and_a_half_line_waits() {
        let (_d, p) = file(&[say("so far", "tool_use"), json!({"type": "user", "message": {"content": [{"type": "text", "text": "[Request interrupted by user]"}]}})]);
        assert_eq!(turn_end(Some(&p), 0).map(|t| (t.1, t.2)), Some(("so far".into(), true)));
        let mut s = std::fs::read_to_string(&p).unwrap();
        s.push_str("{\"type\": \"assis");
        std::fs::write(&p, &s).unwrap();
        let (recs, off) = new_records(Some(&p), 0);
        assert_eq!(recs.len(), 2);
        assert!(off < s.len() as u64);
    }

    #[test]
    fn last_finished_turn_skips_an_unfinished_one() {
        let (_d, p) = file(&[
            json!({"type": "user", "message": {"content": "one"}}),
            say("first answer", "end_turn"),
            json!({"type": "user", "message": {"content": "two"}}),
            say("thinking", "tool_use"),
        ]);
        assert_eq!(last_finished_turn(Some(&p)), Some(("first answer".into(), false)));
    }

    #[test]
    fn ends_on_report_until_a_tool_is_used_after_it() {
        let used = |name: &str| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": name}]}});
        let ends = |recs: &[Value]| ends_on_report(Some(&file(recs).1));
        let report = used("mcp__master__report");
        assert!(ends(&[used("REPL"), report.clone(), used("Poll"), say("bye", "end_turn")]));
        assert!(!ends(&[report.clone(), used("REPL")]), "another script");
        assert!(!ends(&[used("REPL"), report.clone(), used("Bash")]), "work later in the report's own script");
        assert!(ends(&[used("Bash"), report.clone(), json!({"type": "api-request-blob", "message": used("Bash")["message"]})]), "a request log repeats old calls");
        let mut sub = used("Bash");
        sub["isSidechain"] = json!(true);
        assert!(ends(&[report, sub]), "a subagent's tools are not the worker's");
        assert!(!ends(&[used("Bash"), say("bye", "end_turn")]), "never reported");
        assert!(!ends_on_report(None));
    }

    #[test]
    fn report_lines_redact_and_cut() {
        let l = report_lines("api", false, "all done\ntoken=abcdef1234567890");
        assert_eq!(l, ["RESULT\tapi\tdone", "REPORT\tapi\tall done", "REPORT\tapi\ttoken=[redacted]"]);
        let long = "x".repeat(4100);
        let l = report_lines("api", true, &long);
        assert_eq!((l[0].as_str(), l.last().unwrap().as_str()), ("RESULT\tapi\terror", "REPORT\tapi\t[truncated]"));
    }

    #[test]
    fn render_condenses_text_and_tools() {
        let rec = json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "hi\nthere"}, {"type": "tool_use", "name": "Bash", "input": {"command": "ls -la"}}]}});
        assert_eq!(render("api", &[(1, rec)]), ["TEXT\tapi\thi\\nthere", "TOOL\tapi\tBash\tls -la"]);
    }
}
