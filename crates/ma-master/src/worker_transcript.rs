//! Reading a CLI worker's transcript (worker_util.py new_records / turn_end / render / report_out): the answer text of a turn,
//! condensed history lines, the `RESULT` + `REPORT` lines. Redacted on the way out.
use crate::worker_redact::redact;
use crate::worker_text::{one_line, py_strip, strip_control};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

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
            records.push((offset + used as u64, v));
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

/// The turn the transcript stops in the middle of: a key for its prompt (the record's uuid, else its line number). None: the last turn
/// ended (end_turn, or Esc) or nothing was asked yet. A restart that cuts a turn leaves exactly this behind.
pub fn cut_turn(path: Option<&Path>) -> Option<String> {
    let (records, _) = new_records(path, 0);
    let i = records.iter().rposition(|(_, r)| starts_turn(r))?;
    if scan_turn(records[i..].iter().map(|(_, r)| r), 0).is_some() {
        return None;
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
