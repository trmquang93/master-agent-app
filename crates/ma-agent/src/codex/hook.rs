//! Codex's hooks send Claude-like payloads. Two things differ for the window: the session id is Codex's own, not the one the window
//! knows the pane by, and there is no `PostToolBatch`.
use serde_json::{json, Value};

/// The events the profile registers.
pub const EVENTS: [&str; 8] = ["SessionStart", "UserPromptSubmit", "PreToolUse", "PermissionRequest", "PostToolUse", "Stop", "Interrupt", "SessionEnd"];

/// The payload as the window's state and tools read it: under the window's `session` id, Codex's own in `agent_session` (only of the
/// events of the main turn, which are the ones that name the thread to resume).
pub fn normalize(event: &str, payload: &Value, session: Option<&str>) -> Value {
    let mut p = if payload.is_object() { payload.clone() } else { json!({}) };
    let theirs = p["session_id"].clone();
    let main = matches!(event, "SessionStart" | "UserPromptSubmit" | "Stop") && p.get("agent_id").is_none();
    let o = p.as_object_mut().unwrap();
    o.insert("agent".into(), "codex".into());
    match session {
        Some(s) => o.insert("session_id".into(), s.into()),
        None => o.remove("session_id"),
    };
    if main && theirs.is_string() {
        o.insert("agent_session".into(), theirs);
    } else {
        o.remove("transcript_path");
    }
    p
}
