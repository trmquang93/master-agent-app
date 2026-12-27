//! The models and effort levels claude offers on the account a pane runs on, as claude itself lists them: the answer of the
//! `initialize` request of its stream-JSON mode. No model is called and nothing is saved.

use ma_core::pane::Pane;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const KEEP: Duration = Duration::from_secs(600);
const WAIT: Duration = Duration::from_secs(20);

type Key = (PathBuf, Option<PathBuf>, PathBuf);

/// [{"value", "id", "name", "desc", "efforts": [..], "more"}], in claude's order.
pub fn list(pane: &Pane) -> Result<Vec<Value>, String> {
    static KNOWN: OnceLock<Mutex<HashMap<Key, (Instant, Vec<Value>)>>> = OnceLock::new();
    if !pane.agent().is_claude() {
        return Err("Codex changes these in its own menus: send /model or /permissions as a message".into());
    }
    let (cwd, config) = pane.launch();
    let env = pane.env();
    let claude = claude(env.get("PATH").map(String::as_str).unwrap_or("")).ok_or("claude is not on this window's PATH")?;
    let key = (claude.clone(), config.clone(), cwd.clone());
    let known = KNOWN.get_or_init(Default::default);
    if let Some((_, l)) = known.lock().unwrap().get(&key).filter(|(at, _)| at.elapsed() < KEEP) {
        return Ok(l.clone());
    }
    let list = ask(&claude, &cwd, config.as_deref(), env)?;
    known.lock().unwrap().insert(key, (Instant::now(), list.clone()));
    Ok(list)
}

/// The claude a shell would run, past the window's own stand-in for it.
pub(super) fn claude(path: &str) -> Option<PathBuf> {
    std::env::split_paths(path).filter(|d| !d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("shim-"))).map(|d| d.join("claude")).find(|p| p.is_file())
}

fn ask(claude: &Path, cwd: &Path, config: Option<&Path>, env: std::collections::BTreeMap<String, String>) -> Result<Vec<Value>, String> {
    let mut c = Command::new(claude);
    c.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--strict-mcp-config", "--no-session-persistence", "--settings", r#"{"disableAllHooks":true}"#]);
    // not the pane's session and not this window's: only the account and the folder
    c.env_clear().envs(env.iter().filter(|(k, _)| !k.starts_with("MASTER_AGENT_") && !matches!(k.as_str(), "CLAUDECODE" | "CLAUDE_CODE_SESSION_ID" | "CLAUDE_CODE_CHILD_SESSION" | "CLAUDE_CODE_ENTRYPOINT")));
    if let Some(d) = config {
        c.env("CLAUDE_CONFIG_DIR", d);
    }
    let mut child = c.current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("claude did not start: {e}"))?;
    let out = child.stdout.take().ok_or("no output")?;
    let mut input = child.stdin.take().ok_or("no input")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let answer = BufReader::new(out)
            .lines()
            .map_while(Result::ok)
            .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
            .find(|v| v["type"] == "control_response");
        let _ = tx.send(answer);
    });
    let asked = writeln!(input, "{}", json!({"type": "control_request", "request_id": "models", "request": {"subtype": "initialize"}}));
    let answer = asked.ok().and_then(|()| rx.recv_timeout(WAIT).ok().flatten());
    let _ = child.kill();
    let _ = child.wait();
    let answer = answer.ok_or("claude did not list its models")?;
    let list: Vec<Value> = answer["response"]["response"]["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["value"].is_string() && m["displayName"].is_string())
        .map(|m| {
            json!({"value": m["value"], "id": m["resolvedModel"].as_str().unwrap_or(m["value"].as_str().unwrap_or("")), "name": m["displayName"],
                "desc": m["description"].as_str().unwrap_or(""), "efforts": m["supportedEffortLevels"].as_array().cloned().unwrap_or_default(), "more": m["overflow"] == true})
        })
        .collect();
    if list.is_empty() {
        return Err("claude listed no model".into());
    }
    Ok(list)
}
