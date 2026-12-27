//! A rollout told as the records the window reads.
use ma_agent::codex::history::{is_rollout, normalize, Settings};
use ma_agent::codex::launch::Mode;
use serde_json::{json, Value};

fn event(payload: Value) -> Value {
    json!({"timestamp": "2026-12-27T07:01:19.876Z", "ordinal": 1, "type": "event_msg", "payload": payload})
}

fn item(item: Value) -> Value {
    normalize(&event(json!({"type": "item_completed", "turn_id": "t", "item": item}))).unwrap()
}

#[test]
fn a_turn() {
    let user = item(json!({"type": "UserMessage", "id": "u", "content": [{"type": "text", "text": "do it"}]}));
    assert_eq!((user["type"].as_str(), user["message"]["content"][0]["text"].as_str(), user["origin"].is_null()), (Some("user"), Some("do it"), true));

    let run = item(json!({"type": "CommandExecution", "id": "c", "command": ["/bin/zsh", "-lc", "ls -a"], "aggregated_output": "x", "exit_code": 1, "status": "failed"}));
    assert_eq!(run["message"]["content"][0], json!({"type": "tool_use", "id": "c", "name": "Bash", "input": {"command": "ls -a"}}));
    assert_eq!(run["message"]["content"][1]["is_error"], true);

    let report = item(json!({"type": "McpToolCall", "id": "m", "server": "master", "tool": "report", "arguments": {"text": "done"}, "result": {"content": [{"type": "text", "text": "ok"}]}, "status": "completed"}));
    assert_eq!(report["message"]["content"][0]["name"], "mcp__master__report");

    let edit = item(json!({"type": "FileChange", "id": "f", "changes": {"/p/a": {"type": "add"}}, "status": "completed"}));
    assert_eq!(edit["message"]["content"][0]["input"]["file_path"], "/p/a");

    let last = item(json!({"type": "AgentMessage", "id": "a", "content": [{"type": "Text", "text": "Done."}], "phase": "final_answer"}));
    assert_eq!((last["message"]["stop_reason"].as_str(), last["message"]["content"][0]["text"].as_str()), (Some("end_turn"), Some("Done.")));

    let stopped = normalize(&event(json!({"type": "turn_aborted", "reason": "interrupted"}))).unwrap();
    assert!(stopped["message"]["content"][0]["text"].as_str().unwrap().starts_with("[Request interrupted by user"));
    assert_eq!(normalize(&event(json!({"type": "token_count"}))), None);
    assert!(is_rollout(&event(json!({"type": "token_count"}))) && !is_rollout(&user));
}

#[test]
fn the_mode_an_earlier_run_had_is_not_this_ones() {
    let dir = std::env::temp_dir().join(format!("ma-agent-history-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rollout.jsonl");
    let turn = |at: &str, sandbox: &str| json!({"timestamp": at, "type": "turn_context", "payload": {"model": "m", "effort": "low", "approval_policy": "never", "sandbox_policy": {"type": sandbox}}}).to_string() + "\n";
    std::fs::write(&path, turn("2026-12-27T07:00:00.000Z", "danger-full-access")).unwrap();
    // 2026-12-27T07:00:00Z
    let t0 = 1798354800000;
    let mut s = Settings::default();
    assert_eq!(s.read(&path, t0).map(|x| x.2), Some(Mode::Full));
    assert_eq!(s.read(&path, t0 + 1), None);
    let both = std::fs::read_to_string(&path).unwrap() + &turn("2026-12-27T07:00:05.000Z", "read-only");
    std::fs::write(&path, both).unwrap();
    assert_eq!(s.read(&path, t0 + 1).map(|x| x.2), Some(Mode::ReadOnly));
    std::fs::remove_dir_all(dir).unwrap();
}
