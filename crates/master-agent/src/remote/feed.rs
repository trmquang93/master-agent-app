//! A worker's transcript as the phone's chat: its turns (what was asked, what claude answered, the tools it ran and what they
//! returned), read from the session's JSONL. Everything goes through the one redaction before it is cut, so a cut never hides a
//! secret; tool inputs are the short summary the window's own transcript view shows, results are cut short, long answers too.
use ma_master::worker_redact::redact;
use ma_master::worker_text::{py_strip, strip_control};
use ma_master::worker_transcript::{interrupt_mark, new_records, summary};
use serde_json::{json, Value};
use std::path::Path;

/// The first read of a transcript looks at this much of its end (a long session is megabytes), and sends at most this many items / characters.
const TAIL_BYTES: u64 = 256 * 1024;
const TAIL_ITEMS: usize = 60;
const TAIL_CHARS: usize = 100_000;
const DELTA_ITEMS: usize = 200;
const ANSWER_CHARS: usize = 4000;
const RESULT_CHARS: usize = 600;
const RESULT_LINES: usize = 8;

fn cut(s: String, n: usize) -> (String, bool) {
    if s.chars().count() <= n { (s, false) } else { (s.chars().take(n).collect(), true) }
}

fn clean(s: &str) -> String {
    py_strip(&strip_control(&redact(s))).to_string()
}

/// What a tool returned, as short text: a plain string, or the text blocks of a list.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(bs) => bs.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The feed items of one transcript record, in order. `o` (the byte offset after the record) and the position in the record make an item's key.
/// Items: user (a typed prompt), assistant (an answer; `end` when it closed the turn), tool (name + short input, `id` to pair its result),
/// result (`id`, text, `err`), note (an interrupt, an image). Sub-agent records, hidden reminders and thinking are left out.
pub fn items_of(offset: u64, record: &Value) -> Vec<Value> {
    let mut out = vec![];
    let kind = record["type"].as_str().unwrap_or("");
    if (kind != "user" && kind != "assistant") || record["isSidechain"].as_bool().unwrap_or(false) || !record["message"].is_object() {
        return out;
    }
    if interrupt_mark(record) {
        out.push(json!({"k": "note", "text": "Interrupted"}));
    } else {
        let blocks: Vec<Value> = match &record["message"]["content"] {
            Value::String(s) => vec![json!({"type": "text", "text": s})],
            Value::Array(a) => a.clone(),
            _ => vec![],
        };
        let end = kind == "assistant" && record["message"]["stop_reason"] == "end_turn";
        for b in blocks.iter().filter(|b| b.is_object()) {
            match b["type"].as_str() {
                Some("text") => {
                    let t = clean(b["text"].as_str().unwrap_or(""));
                    if t.is_empty() || t.starts_with("<system-reminder>") {
                        continue;
                    }
                    let (text, cut) = cut(t, ANSWER_CHARS);
                    let mut v = json!({"k": if kind == "user" { "user" } else { "assistant" }, "text": text});
                    if cut {
                        v["cut"] = true.into();
                    }
                    if end {
                        v["end"] = true.into();
                    }
                    out.push(v);
                }
                Some("tool_use") => out.push(json!({"k": "tool", "id": b["id"], "name": b["name"].as_str().unwrap_or("?"), "input": summary(b)})),
                Some("tool_result") => {
                    let t = clean(&result_text(&b["content"]));
                    let lines: Vec<&str> = t.lines().collect();
                    let shown = lines.iter().take(RESULT_LINES).copied().collect::<Vec<_>>().join("\n");
                    let (text, cut_chars) = cut(shown, RESULT_CHARS);
                    let mut v = json!({"k": "result", "id": b["tool_use_id"], "text": text, "err": b["is_error"].as_bool().unwrap_or(false)});
                    if cut_chars || lines.len() > RESULT_LINES {
                        v["cut"] = true.into();
                    }
                    out.push(v);
                }
                Some("image") => out.push(json!({"k": "note", "text": "[image]"})),
                _ => {}
            }
        }
    }
    for (i, v) in out.iter_mut().enumerate() {
        v["o"] = offset.into();
        v["i"] = i.into();
    }
    out
}

pub struct Feed {
    pub items: Vec<Value>,
    /// where the next read continues from
    pub offset: u64,
    /// the file is not the one the phone had (shorter than its offset): replace, do not append
    pub reset: bool,
    /// older turns exist that were not sent
    pub more: bool,
}

/// `after` None: the end of the transcript (the last turns). Some(offset): what was written since, or the end again with `reset` when the
/// file got shorter than that (a new session in the same path).
pub fn read(path: &Path, after: Option<u64>) -> Option<Feed> {
    let size = std::fs::metadata(path).ok()?.len();
    let (from, reset) = match after {
        Some(o) if o <= size => (o, false),
        Some(_) => (size.saturating_sub(TAIL_BYTES), true),
        None => (size.saturating_sub(TAIL_BYTES), false),
    };
    let (records, offset) = new_records(Some(path), from);
    let mut items: Vec<Value> = records.iter().flat_map(|(o, r)| items_of(*o, r)).collect();
    let tail = after.is_none() || reset;
    let mut more = tail && from > 0;
    if tail {
        let (mut chars, mut keep) = (0usize, 0usize);
        for v in items.iter().rev() {
            chars += v["text"].as_str().map_or(0, |t| t.chars().count()) + v["input"].as_str().map_or(0, |t| t.chars().count());
            if keep >= TAIL_ITEMS || chars > TAIL_CHARS {
                break;
            }
            keep += 1;
        }
        more |= keep < items.len();
        items.drain(..items.len() - keep);
    } else if items.len() > DELTA_ITEMS {
        items.drain(..items.len() - DELTA_ITEMS);
    }
    Some(Feed { items, offset, reset, more })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(line: &str) -> Value {
        serde_json::from_str(line).unwrap()
    }

    #[test]
    fn a_turn_becomes_prompt_answer_collapsed_tool_and_its_result() {
        let user = items_of(10, &rec(r#"{"type":"user","message":{"role":"user","content":"Run ls for me"}}"#));
        assert_eq!(user, vec![json!({"k": "user", "text": "Run ls for me", "o": 10, "i": 0})]);
        let a = items_of(
            20,
            &rec(r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Looking."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls -la","description":"list"}}]}}"#),
        );
        assert_eq!(a[0], json!({"k": "assistant", "text": "Looking.", "o": 20, "i": 0}));
        assert_eq!(a[1], json!({"k": "tool", "id": "t1", "name": "Bash", "input": "ls -la", "o": 20, "i": 1}));
        assert_eq!(a.len(), 2, "thinking is not shown");
        let r = items_of(30, &rec(r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"total 0\nfile"}]}}"#));
        assert_eq!(r, vec![json!({"k": "result", "id": "t1", "text": "total 0\nfile", "err": false, "o": 30, "i": 0})]);
        let end = items_of(40, &rec(r#"{"type":"assistant","message":{"stop_reason":"end_turn","content":[{"type":"text","text":"Done."}]}}"#));
        assert_eq!(end[0]["end"], true);
    }

    #[test]
    fn reminders_sidechains_other_records_and_interrupts() {
        assert!(items_of(1, &rec(r#"{"type":"user","message":{"content":[{"type":"text","text":"<system-reminder>hidden</system-reminder>"}]}}"#)).is_empty());
        assert!(items_of(1, &rec(r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"sub-agent"}]}}"#)).is_empty());
        assert!(items_of(1, &rec(r#"{"type":"attachment","x":1}"#)).is_empty());
        assert!(items_of(1, &rec(r#"{"type":"mode","mode":"x"}"#)).is_empty());
        let i = items_of(1, &rec(r#"{"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#));
        assert_eq!(i[0]["k"], "note");
    }

    #[test]
    fn a_secret_is_redacted_before_it_is_cut_and_everything_long_is_cut() {
        let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        // the secret sits across the cut: redact first, so no prefix of it survives
        let long = format!("{}{}", "x ".repeat(ANSWER_CHARS / 2 - 8), secret);
        let a = items_of(1, &rec(&json!({"type": "assistant", "message": {"content": [{"type": "text", "text": long}]}}).to_string()));
        let t = a[0]["text"].as_str().unwrap();
        assert!(!t.contains("ghp_"), "no part of the token: {}", &t[t.len().saturating_sub(40)..]);
        assert!(t.contains("x x"), "the text around it stays");
        let plain = items_of(1, &rec(&json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "y".repeat(ANSWER_CHARS + 5)}]}}).to_string()));
        assert_eq!((plain[0]["text"].as_str().unwrap().chars().count(), plain[0]["cut"].as_bool()), (ANSWER_CHARS, Some(true)));
        let tool = items_of(1, &rec(&json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "a", "name": "Bash", "input": {"command": format!("curl -H 'Authorization: Bearer {secret}' http://x")}}]}}).to_string()));
        assert!(!tool[0]["input"].as_str().unwrap().contains("ghp_"));
        let many = (0..30).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let r = items_of(1, &rec(&json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "a", "is_error": true, "content": [{"type": "text", "text": many}]}]}}).to_string()));
        assert_eq!(r[0]["text"].as_str().unwrap().lines().count(), RESULT_LINES);
        assert_eq!((r[0]["cut"].as_bool(), r[0]["err"].as_bool()), (Some(true), Some(true)));
        let pw = items_of(1, &rec(&json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "a", "content": "DB_PASSWORD=hunter2hunter2 ok"}]}}).to_string()));
        assert!(!pw[0]["text"].as_str().unwrap().contains("hunter2"));
    }

    fn write_file(name: &str, lines: &[String]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ma-feed-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("s.jsonl");
        std::fs::write(&p, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        p
    }

    #[test]
    fn the_first_read_is_the_end_and_a_later_read_is_what_was_added_and_a_new_file_resets() {
        let line = |i: usize| json!({"type": "user", "message": {"content": format!("prompt {i}")}}).to_string();
        let p = write_file("tail", &(0..100).map(line).collect::<Vec<_>>());
        let first = read(&p, None).unwrap();
        assert_eq!(first.items.len(), TAIL_ITEMS);
        assert!(first.more && !first.reset);
        assert_eq!(first.items.last().unwrap()["text"], "prompt 99");
        // nothing new: nothing, at the same offset
        let same = read(&p, Some(first.offset)).unwrap();
        assert!(same.items.is_empty() && same.offset == first.offset);
        // two more records and a half-written one
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        use std::io::Write;
        writeln!(f, "{}\n{}", line(100), line(101)).unwrap();
        write!(f, "{{\"type\":\"user\",\"mess").unwrap();
        let more = read(&p, Some(first.offset)).unwrap();
        assert_eq!(more.items.iter().map(|v| v["text"].as_str().unwrap().to_string()).collect::<Vec<_>>(), ["prompt 100", "prompt 101"]);
        assert!(more.offset > first.offset && !more.reset, "the half line waits");
        // a shorter file than the phone's offset: a new session in the same path
        std::fs::write(&p, format!("{}\n", line(7))).unwrap();
        let reset = read(&p, Some(more.offset)).unwrap();
        assert!(reset.reset);
        assert_eq!(reset.items[0]["text"], "prompt 7");
        assert!(read(&p.with_file_name("nope.jsonl"), None).is_none());
    }
}
