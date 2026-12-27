//! Codex's rollout file, told in the records the window already reads (Claude Code's transcript shapes), so that turn ends, reports,
//! history and the phone's feed need no second reader. Nothing here says who typed a prompt: it is never called the user's.
use super::launch::Mode;
use serde_json::{json, Value};

const TYPES: [&str; 8] = ["session_meta", "event_msg", "response_item", "turn_context", "world_state", "token_usage_record", "compacted", "inter_agent_communication"];

/// Whether this record is a rollout's (Claude Code's records carry no `payload`).
pub fn is_rollout(record: &Value) -> bool {
    record["payload"].is_object() && record["type"].as_str().is_some_and(|t| TYPES.contains(&t))
}

/// A rollout record as a transcript record; None: it says nothing the window shows.
pub fn normalize(record: &Value) -> Option<Value> {
    if record["type"] != "event_msg" {
        return None;
    }
    let p = &record["payload"];
    let mut out = match p["type"].as_str()? {
        "item_completed" => item(&p["item"])?,
        // (a turn can end with no final message: this ends it all the same)
        "task_complete" => json!({"type": "assistant", "message": {"role": "assistant", "stop_reason": "end_turn", "content": []}}),
        "turn_aborted" => user("[Request interrupted by user]"),
        _ => return None,
    };
    out["timestamp"] = record["timestamp"].clone();
    out["uuid"] = p["item"]["id"].as_str().or_else(|| p["turn_id"].as_str()).map_or(Value::Null, Value::from);
    Some(out)
}

fn user(text: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})
}

fn texts(content: &Value) -> String {
    content.as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")
}

/// Tool calls with their results, in one record.
fn calls(calls: Vec<(String, String, Value, String, bool)>) -> Option<Value> {
    if calls.is_empty() {
        return None;
    }
    let content: Vec<Value> = calls
        .into_iter()
        .flat_map(|(id, name, input, result, failed)| {
            [json!({"type": "tool_use", "id": id, "name": name, "input": input}), json!({"type": "tool_result", "tool_use_id": id, "content": result, "is_error": failed})]
        })
        .collect();
    Some(json!({"type": "assistant", "message": {"role": "assistant", "content": content}}))
}

fn item(it: &Value) -> Option<Value> {
    let id = it["id"].as_str().unwrap_or("").to_string();
    let failed = it["status"].as_str().is_some_and(|s| s != "completed");
    match it["type"].as_str()? {
        "UserMessage" => Some(user(&texts(&it["content"]))),
        "AgentMessage" => {
            let end = if it["phase"] == "final_answer" { json!("end_turn") } else { Value::Null };
            Some(json!({"type": "assistant", "message": {"role": "assistant", "stop_reason": end, "content": [{"type": "text", "text": texts(&it["content"])}]}}))
        }
        "CommandExecution" => {
            // ["/bin/zsh", "-lc", "the command"]
            let command = it["command"].as_array().and_then(|a| a.last()).and_then(Value::as_str).or_else(|| it["command"].as_str()).unwrap_or("");
            let output = it["aggregated_output"].as_str().unwrap_or("").to_string();
            calls(vec![(id, "Bash".into(), json!({"command": command}), output, it["exit_code"].as_i64().is_some_and(|c| c != 0))])
        }
        "McpToolCall" => {
            let name = format!("mcp__{}__{}", it["server"].as_str().unwrap_or(""), it["tool"].as_str().unwrap_or(""));
            calls(vec![(id, name, it["arguments"].clone(), texts(&it["result"]["content"]), failed)])
        }
        "FileChange" => {
            let changes = it["changes"].as_object()?;
            calls(changes.keys().enumerate().map(|(i, path)| (format!("{id}-{i}"), "Edit".to_string(), json!({"file_path": path}), String::new(), failed)).collect())
        }
        "WebSearch" => calls(vec![(id, "WebSearch".into(), json!({"query": it["query"]}), String::new(), failed)]),
        _ => None,
    }
}

/// The last [`settings`] of a rollout, read on from where it got to.
#[derive(Default)]
pub struct Settings {
    path: std::path::PathBuf,
    since: u64,
    read: u64,
    last: Option<(String, Option<String>, Mode)>,
}

impl Settings {
    pub fn last(&self) -> Option<&(String, Option<String>, Mode)> {
        self.last.as_ref()
    }

    /// `since`: unix milliseconds. What an earlier run of a resumed session said is not what this one runs with.
    pub fn read(&mut self, path: &std::path::Path, since: u64) -> Option<(String, Option<String>, Mode)> {
        use std::io::{BufRead, Seek, SeekFrom};
        if self.path != path || self.since != since {
            *self = Settings { path: path.to_path_buf(), since, ..Settings::default() };
        }
        let mut f = std::io::BufReader::new(std::fs::File::open(path).ok()?);
        f.seek(SeekFrom::Start(self.read)).ok()?;
        let mut line = vec![];
        // a half-written line waits
        while f.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) && line.ends_with(b"\n") {
            self.read += line.len() as u64;
            if let Some(s) = serde_json::from_slice(&line).ok().filter(|r: &Value| r["timestamp"].as_str().and_then(millis).is_none_or(|t| t >= since)).and_then(|r| settings(&r)) {
                self.last = Some(s);
            }
            line.clear();
        }
        self.last.clone()
    }
}

/// `2026-12-27T07:01:19.876Z` as unix milliseconds.
fn millis(at: &str) -> Option<u64> {
    let n = |a: usize, b: usize| at.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe, mp) = (y.div_euclid(400), y.rem_euclid(400), (m + 9) % 12);
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + d - 1 - 719468;
    let secs = days * 86400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?;
    u64::try_from(secs * 1000 + n(20, 23).unwrap_or(0)).ok()
}

/// The model, effort and permission mode a record says the session runs with from here on; None: it does not say.
pub fn settings(record: &Value) -> Option<(String, Option<String>, Mode)> {
    let p = &record["payload"];
    let s = match record["type"].as_str()? {
        "turn_context" => p,
        "event_msg" if p["type"] == "thread_settings_applied" => &p["thread_settings"],
        _ => return None,
    };
    let model = s["model"].as_str()?.to_string();
    let effort = ["effort", "reasoning_effort"].iter().find_map(|k| s[*k].as_str()).map(String::from);
    let writes = s["permission_profile"]["file_system"]["entries"].as_array().is_some_and(|e| e.iter().any(|e| e["access"] == "write"));
    let kind = s["sandbox_policy"]["type"].as_str();
    let mode = if kind == Some("danger-full-access") || s["permission_profile"]["type"] == "disabled" {
        Mode::Full
    } else if s["approvals_reviewer"].as_str().is_some_and(|r| r != "user") {
        Mode::Auto
    } else if kind == Some("read-only") || (kind.is_none() && !writes) {
        Mode::ReadOnly
    } else {
        Mode::Ask
    };
    Some((model, effort, mode))
}
