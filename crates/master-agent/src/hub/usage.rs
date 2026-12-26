//! The plan limits of the account a window's claude runs under, as claude itself reports them: `claude -p /usage` in stream-JSON, whose
//! answer carries `usage_report` (the Agent SDK's "SDKUsageReport"). A command of claude's own: no model is called and nothing is saved;
//! no token or keychain item is read here, and the user's status line and settings are not touched.

use ma_core::pane::Pane;
use ma_core::Manager;
use ma_master::worker_files::parse_iso;
use ma_master::worker_tools::worker_env;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A read is told again this long, a failed one shorter; a refresh asks claude again once it is `AGAIN` old.
const KEEP: Duration = Duration::from_secs(60);
const KEEP_FAILED: Duration = Duration::from_secs(15);
const AGAIN: Duration = Duration::from_secs(5);
/// The three calls together stay under the 60 s the hub waits for a window.
const WAIT: Duration = Duration::from_secs(10);
const WAIT_USAGE: Duration = Duration::from_secs(25);
/// The first claude whose `/usage` answers with the report (Agent SDK 0.3.273). An older one might send the words to the model.
const SINCE: (u32, u32, u32) = (2, 1, 273);

type Key = (PathBuf, String, PathBuf);
type Cached = Arc<Mutex<Option<(Instant, Value)>>>;

/// The reply to the hub's `usage`: `{"ok", "age_ms", "usage": {"account", "limits"}}`, or `{"ok": false, "code", "error", "account"?}`.
pub fn read(m: &Manager, pane: &Pane, refresh: bool) -> Value {
    let (cwd, launch) = pane.launch();
    let transcript = pane.state()["transcript"].as_str().filter(|t| !t.is_empty()).map(PathBuf::from);
    let told = m.master_account.lock().unwrap().clone();
    let mut env = pane.env();
    if env.is_empty() {
        env = std::env::vars().collect();
    }
    let home = PathBuf::from(env.get("HOME").map(String::as_str).unwrap_or(""));
    let Some(account) = account(told, transcript.as_deref(), launch.as_deref(), &home) else {
        return fail("no_claude", "No claude has run in this window yet.");
    };
    let Some(claude) = super::models::claude(env.get("PATH").map(String::as_str).unwrap_or("")) else {
        return fail("unavailable", "claude is not on this window's PATH.");
    };
    let env = worker_env(&env, &account);
    static KNOWN: OnceLock<Mutex<HashMap<Key, Cached>>> = OnceLock::new();
    let cached = KNOWN.get_or_init(Default::default).lock().unwrap().entry((claude.clone(), account.clone(), cwd.clone())).or_default().clone();
    // held while claude is asked: two devices asking at once start one claude
    let mut last = cached.lock().unwrap();
    let fresh = last.as_ref().is_some_and(|(at, v)| {
        at.elapsed() < if refresh { AGAIN } else if v["ok"] == true { KEEP } else { KEEP_FAILED }
    });
    if !fresh {
        let answer = ask(&Claude { path: &claude, cwd: &cwd, env: &env }, &account, &home);
        *last = Some((Instant::now(), answer));
    }
    let (at, mut answer) = last.clone().expect("just read");
    answer["age_ms"] = (at.elapsed().as_millis() as u64).into();
    answer
}

fn fail(code: &str, error: &str) -> Value {
    json!({"ok": false, "code": code, "error": error})
}

/// The CLAUDE_CONFIG_DIR the window's claude runs under ("" = the default); None while no claude has been seen. `told` is what the
/// master's own process said; else the folder its transcript is in; else what the pane was started with.
fn account(told: Option<String>, transcript: Option<&Path>, launch: Option<&Path>, home: &Path) -> Option<String> {
    if told.is_some() {
        return told;
    }
    let transcript = transcript?;
    let text = |p: &Path| p.display().to_string();
    // <config>/projects/<folder>/<session>.jsonl
    let config = transcript.parent().and_then(Path::parent).filter(|p| p.file_name().is_some_and(|n| n == "projects")).and_then(Path::parent);
    Some(match config {
        // named as it was started, also when that is the default folder: claude keeps a login of its own for a named one
        Some(c) if launch == Some(c) => text(c),
        Some(c) if c == home.join(".claude") => String::new(),
        Some(c) => text(c),
        None => launch.map(text).unwrap_or_default(),
    })
}

struct Claude<'a> {
    path: &'a Path,
    cwd: &'a Path,
    env: &'a BTreeMap<String, String>,
}

impl Claude<'_> {
    /// What it printed, whatever its exit code; None when it did not start or did not end in time.
    fn run(&self, args: &[&str], wait: Duration) -> Option<String> {
        let mut child = Command::new(self.path).args(args).env_clear().envs(self.env).current_dir(self.cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let mut out = child.stdout.take()?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = out.read_to_string(&mut s);
            let _ = tx.send(s);
        });
        let said = rx.recv_timeout(wait).ok();
        let _ = child.kill();
        let _ = child.wait();
        said
    }
}

fn ask(claude: &Claude, account: &str, home: &Path) -> Value {
    let Some(version) = claude.run(&["--version"], WAIT) else { return fail("unavailable", "claude did not answer.") };
    if !version_of(&version).is_some_and(|v| v >= SINCE) {
        return fail("old_claude", "The claude on this Mac is too old to report usage: update it.");
    }
    let Some(status) = claude.run(&["auth", "status", "--json"], WAIT).and_then(|s| serde_json::from_str::<Value>(&s).ok()) else {
        return fail("unavailable", "claude did not say which account it is signed in to.");
    };
    let folder = match account {
        "" => String::new(),
        a => Path::new(a).strip_prefix(home).map_or_else(|_| a.to_string(), |p| format!("~/{}", p.display())),
    };
    let who = json!({"email": status["email"], "plan": status["subscriptionType"], "org": status["orgName"], "folder": folder});
    let with = |mut v: Value| {
        v["account"] = who.clone();
        v
    };
    if status["loggedIn"] != true {
        return with(fail("signed_out", "claude is not signed in on this account."));
    }
    let args = ["-p", "/usage", "--output-format", "stream-json", "--verbose", "--strict-mcp-config", "--no-session-persistence", "--settings", r#"{"disableAllHooks":true}"#];
    let Some(said) = claude.run(&args, WAIT_USAGE) else { return with(fail("unavailable", "claude did not answer in time.")) };
    match limits(&said) {
        Some(limits) => json!({"ok": true, "usage": {"account": who, "limits": limits}}),
        None => with(fail("no_limits", "claude reported no plan limits for this account. An API key or a cloud provider has none; else try again.")),
    }
}

/// "2.1.358 (Claude Code)"
fn version_of(s: &str) -> Option<(u32, u32, u32)> {
    let mut n = s.split_whitespace().next()?.split(['.', '-']).map(|p| p.parse().ok());
    Some((n.next()??, n.next()??, n.next()??))
}

/// The limits of the report in claude's stream-JSON output; None when it carries none.
fn limits(out: &str) -> Option<Vec<Value>> {
    let report = out.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|v| v["usage_report"].is_object())?;
    let limits: Vec<Value> = report["usage_report"]["rate_limits"]["limits"]
        .as_array()?
        .iter()
        .filter(|l| l["percent"].is_number() && l["kind"].is_string())
        .map(|l| {
            let resets = l["resets_at"].as_str().and_then(parse_iso).map(|s| (s * 1000.0) as u64);
            json!({"kind": l["kind"], "group": l["group"], "percent": l["percent"], "resets_at": resets, "model": l["scope"]["model"]["display_name"], "severity": l["severity"]})
        })
        .collect();
    (!limits.is_empty()).then_some(limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The report of claude 2.1.358 as read on 2026-12-26, with a per-model weekly limit as the SDK documents it.
    const REPORT: &str = r#"{"type":"system","subtype":"init"}
{"type":"assistant","usage_report":{"session":{"total_cost_usd":0},"rate_limits":{"limits":[{"kind":"session","group":"session","percent":89,"resets_at":"2026-12-26T12:40:00+00:00","scope":null,"severity":"warning","is_active":true},{"kind":"weekly_all","group":"weekly","percent":15,"resets_at":"2026-12-28T08:00:00.123Z","scope":null,"severity":"normal","is_active":false},{"kind":"weekly_scoped","group":"weekly","percent":3,"resets_at":null,"scope":{"model":{"display_name":"Opus"}},"severity":"normal"},{"kind":"odd","percent":null}],"extra_usage":{}}}}
{"type":"result","subtype":"success"}"#;

    #[test]
    fn the_limits_are_those_of_the_report_with_reset_times_in_ms() {
        let l = limits(REPORT).unwrap();
        assert_eq!(l.len(), 3, "one with no percent is no limit: {l:?}");
        assert_eq!(l[0], json!({"kind": "session", "group": "session", "percent": 89, "resets_at": 1_798_288_800_000u64, "model": null, "severity": "warning"}));
        assert_eq!((l[1]["resets_at"].as_u64(), &l[2]["model"], &l[2]["resets_at"]), (Some(1_798_444_800_123), &json!("Opus"), &Value::Null));
    }

    #[test]
    fn no_report_is_no_limits_never_a_zero() {
        for out in ["", r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Current session: 89% used"}]}}"#, r#"{"usage_report":{"rate_limits":null}}"#, r#"{"usage_report":{"rate_limits":{"limits":[]}}}"#] {
            assert_eq!(limits(out), None, "{out}");
        }
    }

    #[test]
    fn the_account_is_the_one_the_windows_claude_runs_under() {
        let home = Path::new("/Users/me");
        let at = |told: Option<&str>, t: Option<&str>, launch: Option<&str>| account(told.map(String::from), t.map(Path::new), launch.map(Path::new), home);
        let default = "/Users/me/.claude/projects/-x/s.jsonl";
        let sub = "/Users/me/.claude-sub/projects/-x/s.jsonl";
        assert_eq!(at(None, None, Some("/Users/me/.claude-sub")), None, "no claude seen: no account to speak of");
        assert_eq!(at(Some("/a"), Some(sub), Some("/b")), Some("/a".into()), "what the master's process said wins");
        assert_eq!(at(Some(""), Some(sub), None), Some("".into()));
        assert_eq!(at(None, Some(sub), None), Some("/Users/me/.claude-sub".into()), "an alias set it: only the transcript tells");
        assert_eq!(at(None, Some(default), Some("/Users/me/.claude-sub")), Some("".into()));
        assert_eq!(at(None, Some(default), Some("/Users/me/.claude")), Some("/Users/me/.claude".into()));
        assert_eq!(at(None, Some("/tmp/t.jsonl"), Some("/b")), Some("/b".into()));
    }

    #[test]
    fn only_a_claude_that_answers_the_command_itself_is_asked() {
        assert!(version_of("2.1.358 (Claude Code)\n").unwrap() >= SINCE);
        assert!(version_of("2.1.272 (Claude Code)").unwrap() < SINCE);
        assert_eq!(version_of("claude: command not found"), None);
    }
}
