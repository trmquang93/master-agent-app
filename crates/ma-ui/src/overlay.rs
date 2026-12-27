//! Transcript overlay: the session's JSONL as clean scrollable text (better than raw scrollback of an Ink UI).
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use crate::table;
use serde_json::Value;
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    User,
    Assistant,
    Tool,
}

fn one_line(s: &str, n: usize) -> String {
    let t: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > n { format!("{}…", t.chars().take(n).collect::<String>()) } else { t }
}

fn tool_summary(input: &Value) -> String {
    for key in ["command", "file_path", "path", "pattern", "url", "description", "prompt"] {
        if let Some(s) = input.get(key).and_then(Value::as_str) {
            return one_line(s, 160);
        }
    }
    one_line(&input.to_string(), 160)
}

/// (kind, text) entries of a transcript, in order; unknown record types are skipped.
pub fn parse(jsonl: &str) -> Vec<(Kind, String)> {
    let mut out = Vec::new();
    for line in jsonl.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        // a Codex rollout is told in the same records
        let v = if ma_agent::codex::history::is_rollout(&v) {
            let Some(v) = ma_agent::codex::history::normalize(&v) else { continue };
            v
        } else {
            v
        };
        let kind = v["type"].as_str().unwrap_or("");
        if kind != "user" && kind != "assistant" {
            continue;
        }
        let content = &v["message"]["content"];
        let blocks: Vec<Value> = match content {
            Value::String(s) => vec![serde_json::json!({"type": "text", "text": s})],
            Value::Array(a) => a.clone(),
            _ => continue,
        };
        for b in blocks {
            match b["type"].as_str() {
                Some("text") => {
                    let t = b["text"].as_str().unwrap_or("").trim().to_string();
                    if t.is_empty() || t.starts_with("<system-reminder>") {
                        continue;
                    }
                    out.push((if kind == "user" { Kind::User } else { Kind::Assistant }, t));
                }
                Some("tool_use") => out.push((Kind::Tool, format!("{}: {}", b["name"].as_str().unwrap_or("?"), tool_summary(&b["input"])))),
                Some("tool_result") => {
                    let c = match &b["content"] {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    out.push((Kind::Tool, format!("⎿ {}", one_line(&c, 160))));
                }
                _ => {}
            }
        }
    }
    out
}

/// Hard-wrap by display width.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let (mut cur, mut w) = (String::new(), 0);
        for ch in raw.chars() {
            let cw = ch.width().unwrap_or(0);
            if w + cw > width {
                out.push(std::mem::take(&mut cur));
                w = 0;
            }
            cur.push(ch);
            w += cw;
        }
        out.push(cur);
    }
    out
}

pub struct Overlay {
    pub title: String,
    pub entries: Vec<(Kind, String)>,
    /// scroll offset in wrapped lines from the top; None = follow the bottom
    pub scroll: Option<usize>,
}

impl Overlay {
    /// Wrapped, styled lines for a width.
    pub fn lines(&self, width: usize) -> Vec<(Kind, String)> {
        let mut out = Vec::new();
        for (k, t) in &self.entries {
            let (first, rest) = match k {
                Kind::User => ("▌ ", "  "),
                Kind::Assistant => ("  ", "  "),
                Kind::Tool => ("⚙ ", "  "),
            };
            for (i, l) in table::layout(t, width.saturating_sub(2), wrap).into_iter().enumerate() {
                out.push((*k, format!("{}{}", if i == 0 { first } else { rest }, l)));
            }
            if *k != Kind::Tool {
                out.push((*k, String::new()));
            }
        }
        out
    }

    /// Returns true when the overlay should close.
    pub fn key(&mut self, k: &KeyEvent, total: usize, height: usize) -> bool {
        let max = total.saturating_sub(height);
        let cur = self.scroll.unwrap_or(max);
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let set = |me: &mut Overlay, v: usize| me.scroll = if v >= max { None } else { Some(v) };
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('t') => return true,
            KeyCode::Char('j') | KeyCode::Down => set(self, cur + 1),
            KeyCode::Char('k') | KeyCode::Up => set(self, cur.saturating_sub(1)),
            KeyCode::Char('d') if ctrl => set(self, cur + height / 2),
            KeyCode::Char('u') if ctrl => set(self, cur.saturating_sub(height / 2)),
            KeyCode::PageDown | KeyCode::Char(' ') => set(self, cur + height.saturating_sub(1)),
            KeyCode::PageUp => set(self, cur.saturating_sub(height.saturating_sub(1))),
            KeyCode::Char('g') | KeyCode::Home => self.scroll = Some(0),
            KeyCode::Char('G') | KeyCode::End => self.scroll = None,
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_the_visible_conversation_only() {
        let jsonl = r#"{"type":"mode","mode":"x"}
{"type":"user","message":{"role":"user","content":"Chạy lệnh ls giúp tôi"}}
{"type":"attachment","x":1}
{"type":"assistant","message":{"content":[{"type":"text","text":"Được rồi."},{"type":"tool_use","name":"Bash","input":{"command":"ls -la","description":"list"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"total 0\nfile"}]}}
{"type":"user","message":{"content":[{"type":"text","text":"<system-reminder>hidden</system-reminder>"}]}}
{"type":"assistant","message":{"content":[{"type":"text","text":"Xong."}]}}"#;
        let e = parse(jsonl);
        assert_eq!(
            e,
            vec![
                (Kind::User, "Chạy lệnh ls giúp tôi".to_string()),
                (Kind::Assistant, "Được rồi.".to_string()),
                (Kind::Tool, "Bash: ls -la".to_string()),
                (Kind::Tool, "⎿ total 0 file".to_string()),
                (Kind::Assistant, "Xong.".to_string()),
            ]
        );
    }

    #[test]
    fn a_codex_rollout_reads_as_the_same_conversation() {
        let rollout = r#"{"timestamp":"t","type":"session_meta","payload":{}}
{"timestamp":"t","type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","id":"u","content":[{"type":"text","text":"run ls"}]}}}
{"timestamp":"t","type":"event_msg","payload":{"type":"item_completed","item":{"type":"CommandExecution","id":"c","command":["/bin/zsh","-lc","ls"],"aggregated_output":"a.rs","exit_code":0,"status":"completed"}}}
{"timestamp":"t","type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","id":"a","content":[{"type":"Text","text":"one file"}],"phase":"final_answer"}}}"#;
        let got = parse(rollout);
        assert_eq!(got.iter().map(|e| e.1.as_str()).collect::<Vec<_>>(), ["run ls", "Bash: ls", "⎿ a.rs", "one file"]);
    }

    #[test]
    fn wraps_by_display_width() {
        assert_eq!(wrap("日本語日本語", 6), vec!["日本語", "日本語"]);
        assert_eq!(wrap("abc\ndef", 10), vec!["abc", "def"]);
        assert_eq!(wrap("ệ́ệ́ệ́", 3).len(), 1, "combining marks take no width");
    }

    #[test]
    fn scrolls_and_follows_the_bottom() {
        let mut o = Overlay { title: "t".into(), entries: vec![], scroll: None };
        let k = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert!(!o.key(&k('k'), 100, 10));
        assert_eq!(o.scroll, Some(89));
        o.key(&k('j'), 100, 10);
        assert_eq!(o.scroll, None, "back at the bottom: follow");
        o.key(&k('g'), 100, 10);
        assert_eq!(o.scroll, Some(0));
        assert!(o.key(&k('q'), 100, 10));
    }
}
