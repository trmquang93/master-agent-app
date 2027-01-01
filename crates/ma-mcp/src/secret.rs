//! The secret-asking tools of master-agent's MCP server: `run_with_secret`, `secret_request` and `form_request`.
//! The MCP process names the destination and passes the request to the master-agent hub on `hub.sock`; the hub asks the user in a
//! dialog on the Mac and on the paired phone at once, puts the value there itself and does the declared step. The value never reaches
//! this process, the model, a log or an event. With no hub running, one is started (the same detached `hub run` a window starts).
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

extern "C" {
    fn setsid() -> i32;
    fn fork() -> i32;
    fn _exit(code: i32) -> !;
}

pub const TOOLS: &[&str] = &["run_with_secret", "secret_request", "form_request"];

/// The longest a command run by the hub may take, and the slack around the phone's wait (safari-mcp's secrets.mjs).
const PUT_SECONDS: u64 = 600;
const MAX_WAIT: i64 = 600;
const MIN_WAIT: i64 = 10;
const MAX_LABEL: usize = 120;
const MIN_LABEL: usize = 10;
const MAX_PREFILL: usize = 40;

pub fn is_tool(name: &str) -> bool {
    TOOLS.contains(&name)
}

pub fn sock() -> PathBuf {
    ma_core::server::socket_dir().join("hub.sock")
}

/// Run one of the two tools and return the hub's answer (JSON text for the model).
pub fn call(name: &str, args: &Value) -> Result<Value, String> {
    let (request, wait) = build(name, args)?;
    Ok(ask_at(&sock(), &request, wait, true))
}

/// The one-line request for `hub.sock` and how long to wait for the user, checked as safari-mcp checks them.
pub fn build(name: &str, args: &Value) -> Result<(Value, u64), String> {
    if !args.is_object() {
        return Err("arguments must be a JSON object".into());
    }
    match name {
        "run_with_secret" => build_run(args),
        "secret_request" => build_request(args),
        "form_request" => build_form(args),
        _ => Err(format!("{name}: not a secret tool")),
    }
}

fn said(args: &Value, key: &str) -> Result<String, String> {
    let raw = args.get(key).and_then(Value::as_str).ok_or_else(|| format!("{key} is required"))?;
    let s = raw.trim();
    let n = s.chars().count();
    if n < MIN_LABEL || n > MAX_LABEL {
        return Err(format!("{key} must be {MIN_LABEL} to {MAX_LABEL} characters"));
    }
    Ok(s.to_string())
}

fn kind_of(args: &Value, default: &'static str) -> Result<&'static str, String> {
    match args.get("kind") {
        None | Some(Value::Null) => Ok(default),
        Some(Value::String(k)) => match k.as_str() {
            "password" => Ok("password"),
            "otp" => Ok("otp"),
            "token" => Ok("token"),
            "text" => Ok("text"),
            _ => Err("kind is password, otp, token or text".into()),
        },
        Some(_) => Err("kind is password, otp, token or text".into()),
    }
}

fn int_of(obj: &Value, key: &str, default: i64, min: i64, max: i64) -> Result<u64, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default as u64),
        Some(v) => match v.as_i64() {
            Some(n) if n >= min && n <= max => Ok(n as u64),
            _ => Err(format!("{key} must be an integer from {min} to {max}")),
        },
    }
}

fn pos_int(obj: &Value, key: &str) -> Result<u64, String> {
    match obj.get(key).and_then(Value::as_i64) {
        Some(n) if n > 0 => Ok(n as u64),
        _ => Err(format!("a page target needs {key} (a positive integer)")),
    }
}

fn bool_of(obj: &Value, key: &str) -> Result<bool, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(v) => v.as_bool().ok_or_else(|| format!("{key} must be a boolean")),
    }
}

fn text_of(obj: &Value, key: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(Value::String(_)) => Ok(None),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from).ok_or_else(|| "no home folder".into())
}

/// `~`, `~/…`, a relative path from here; `.` and `..` folded as node's path.resolve does.
fn resolve_path(raw: &str) -> Result<PathBuf, String> {
    let expanded = if raw == "~" {
        home()?
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home()?.join(rest)
    } else {
        PathBuf::from(raw)
    };
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir().map_err(|e| format!("no current folder: {e}"))?.join(expanded)
    };
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    Ok(out)
}

/// A bare host as safari-mcp's hostOf reads it: lower case, no trailing dot, no port, no path or spaces.
fn hub_host(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() || s.contains('/') || s.chars().any(char::is_whitespace) {
        return String::new();
    }
    let hostport = s.rsplit_once('@').map_or(s, |(_, h)| h);
    let host = if let Some(v6) = hostport.strip_prefix('[') {
        format!("[{}]", v6.split_once(']').map_or(v6, |(h, _)| h))
    } else {
        hostport.split(':').next().unwrap_or("").to_string()
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let good = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || "-._:[]".contains(c));
    if good { host } else { String::new() }
}

fn build_run(args: &Value) -> Result<(Value, u64), String> {
    let label = said(args, "label")?;
    let belongs_to = said(args, "belongs_to")?;
    let after = said(args, "after")?;
    let env_name = args.get("env_name").and_then(Value::as_str).ok_or("env_name is required")?.to_string();
    let command = args.get("command").and_then(Value::as_str).ok_or("command is required")?;
    let n = command.chars().count();
    if !(1..=800).contains(&n) {
        return Err("command must be 1 to 800 characters".into());
    }
    let kind = kind_of(args, "token")?;
    let timeout = int_of(args, "timeoutSeconds", 60, 1, 600)?;
    let wait = int_of(args, "waitSeconds", 120, MIN_WAIT, MAX_WAIT)?;
    let cwd_raw = match args.get("cwd") {
        None | Some(Value::Null) => home()?.to_string_lossy().into_owned(),
        Some(Value::String(s)) if s.is_empty() => home()?.to_string_lossy().into_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err("cwd must be a string".into()),
    };
    let cwd = resolve_path(&cwd_raw)?.to_string_lossy().into_owned();
    let request = json!({
        "t": "secret",
        "kind": kind,
        "note": label,
        "belongs_to": belongs_to,
        "after": after,
        "timeout": wait,
        "target": {"type": "env", "name": env_name, "command": command, "cwd": cwd, "timeout": timeout},
    });
    Ok((request, wait))
}

fn build_request(args: &Value) -> Result<(Value, u64), String> {
    let label = said(args, "label")?;
    let belongs_to = said(args, "belongs_to")?;
    let after = said(args, "after")?;
    let kind = kind_of(args, "password")?;
    let wait = int_of(args, "timeoutSeconds", 120, MIN_WAIT, MAX_WAIT)?;
    let t = args.get("target").ok_or("target is required")?;
    if !t.is_object() {
        return Err("target must be an object".into());
    }
    let frame = match t.get("frame") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err("frame must be a string (a host or URL of the holding document, or \"any\")".into()),
    };
    let boxes = match t.get("boxes") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_i64() {
            Some(n) if (2..=12).contains(&n) => Some(n as u64),
            _ => return Err("boxes must be an integer from 2 to 12".into()),
        },
    };
    let target = match t.get("type").and_then(Value::as_str).ok_or("target.type is required: page, keychain or file")? {
        "page" => {
            let window = pos_int(t, "window")?;
            let tab = pos_int(t, "tab")?;
            let selector = text_of(t, "selector")?;
            let text = text_of(t, "text")?;
            let nth = int_of(t, "nth", 1, 1, i64::MAX)?;
            let submit = bool_of(t, "submit")?;
            let click = text_of(t, "click")?;
            let click_selector = text_of(t, "click_selector")?;
            let framed = frame.is_some() || boxes.is_some();
            if framed {
                // a field inside an iframe or shadow root: named by its label or as split boxes, then at most click (its text)
                if selector.is_some() || submit || click_selector.is_some() {
                    return Err("a field in a frame or shadow root is named by text (its label) only; to sign in after filling, name the button with click (no selector, submit or click_selector)".into());
                }
                if text.is_none() && boxes.is_none() {
                    return Err("a field in a frame or shadow root needs text (its label), or boxes for split code boxes".into());
                }
                if kind == "password" && boxes.is_some() {
                    return Err("boxes is for one-time codes (kind otp or text)".into());
                }
            } else if selector.is_none() && text.is_none() {
                return Err("a page target needs selector or text (the field to fill)".into());
            }
            let mut target = json!({"type": "page", "window": window, "tab": tab, "nth": nth, "submit": submit});
            if let Some(v) = selector {
                target["selector"] = json!(v);
            }
            if let Some(v) = text {
                target["text"] = json!(v);
            }
            if let Some(v) = click {
                target["click"] = json!(v);
            }
            if let Some(v) = click_selector {
                target["click_selector"] = json!(v);
            }
            if let Some(v) = frame {
                target["frame"] = json!(v);
            }
            if let Some(v) = boxes {
                target["boxes"] = json!(v);
            }
            target
        }
        "keychain" => {
            if frame.is_some() || boxes.is_some() {
                return Err("frame and boxes are for a page target".into());
            }
            let raw = t.get("server").and_then(Value::as_str).unwrap_or("");
            let host = hub_host(raw);
            if host.is_empty() {
                return Err("keychain target needs server as a bare host like id1.cloud.huawei.com".into());
            }
            let account = t.get("account").and_then(Value::as_str).filter(|a| !a.is_empty()).ok_or("keychain target needs account (the username)")?;
            json!({"type": "keychain", "server": host, "account": account})
        }
        "file" => {
            if frame.is_some() || boxes.is_some() {
                return Err("frame and boxes are for a page target".into());
            }
            let raw = t.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()).ok_or("a file target needs path")?;
            let path = resolve_path(raw)?.to_string_lossy().into_owned();
            let overwrite = bool_of(t, "overwrite")?;
            json!({"type": "file", "path": path, "overwrite": overwrite})
        }
        other => return Err(format!("target.type is page, keychain or file, not {other:?}")),
    };
    let request = json!({
        "t": "secret",
        "kind": kind,
        "note": label,
        "belongs_to": belongs_to,
        "after": after,
        "timeout": wait,
        "target": target,
    });
    Ok((request, wait))
}

fn build_form(args: &Value) -> Result<(Value, u64), String> {
    let label = said(args, "label")?;
    let belongs_to = said(args, "belongs_to")?;
    let after = said(args, "after")?;
    let pos = |key: &str| match args.get(key).and_then(Value::as_i64) {
        Some(n) if n > 0 => Ok(n as u64),
        _ => Err(format!("{key} must be a positive integer")),
    };
    let (window, tab) = (pos("window")?, pos("tab")?);
    let wait = int_of(args, "timeoutSeconds", 120, MIN_WAIT, MAX_WAIT)?;
    let prefill = match args.get("prefill") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(items)) => {
            if items.len() > MAX_PREFILL {
                return Err(format!("prefill has at most {MAX_PREFILL} entries"));
            }
            items
                .iter()
                .map(|v| {
                    let s = v.as_str().ok_or("prefill entries must be strings like \"Email: me@example.com\"")?.trim();
                    if s.chars().count() > 600 {
                        return Err("a prefill entry is at most 600 characters".into());
                    }
                    let (field, value) = s.split_once(':').ok_or("prefill entries look like \"Field: value\"")?;
                    let (field, value) = (field.trim(), value.trim());
                    if field.is_empty() || value.is_empty() {
                        return Err("prefill entries look like \"Field: value\" (both non-empty)".into());
                    }
                    Ok(json!({"field": field, "value": value}))
                })
                .collect::<Result<Vec<_>, String>>()?
        }
        Some(_) => return Err("prefill must be an array of strings like \"Email: me@example.com\"".into()),
    };
    let submit = bool_of(args, "submit")?;
    let click = text_of(args, "click")?;
    if click.as_ref().is_some_and(|c| c.chars().count() > 80) {
        return Err("click is at most 80 characters".into());
    }
    if submit && click.is_some() {
        return Err("the request takes submit or click, not both".into());
    }
    let mut request = json!({
        "t": "form",
        "note": label,
        "belongs_to": belongs_to,
        "after": after,
        "timeout": wait,
        "window": window,
        "tab": tab,
        "submit": submit,
    });
    if !prefill.is_empty() {
        request["prefill"] = json!(prefill);
    }
    if let Some(c) = click {
        request["click"] = json!(c);
    }
    Ok((request, wait))
}

fn failed(status: &str, error: &str) -> Value {
    json!({"ok": false, "status": status, "error": error})
}

/// A debug build starts a hub only for a folder named for a test (as the window does): never the person's own devices.
fn may_autostart() -> bool {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    set("MASTER_AGENT_HUB_DIR") || (!cfg!(debug_assertions) && !set("MASTER_AGENT_DIR"))
}

/// `master-agent hub run`, detached: its own session, so it outlives the MCP process that started it.
fn spawn_hub() {
    let Ok(exe) = std::env::current_exe() else { return };
    let dir = ma_core::server::socket_dir();
    let _ = std::fs::create_dir_all(&dir);
    let log = || std::fs::OpenOptions::new().create(true).append(true).open(dir.join("hub.log")).map_or_else(|_| std::process::Stdio::null(), std::process::Stdio::from);
    let mut c = std::process::Command::new(exe);
    c.args(["hub", "run", "--wait", "10"]).stdin(std::process::Stdio::null()).stdout(log()).stderr(log());
    unsafe {
        use std::os::unix::process::CommandExt;
        c.pre_exec(|| {
            // double fork: the hub must not stay a descendant of this pane (the window's hub link refuses a process of its own pane),
            // and its own session keeps it alive when this MCP process ends
            let pid = fork();
            if pid < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if pid > 0 {
                _exit(0);
            }
            setsid();
            Ok(())
        });
    }
    match c.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => eprintln!("master-agent mcp: cannot start the hub: {e}"),
    }
}

fn connect(path: &Path, allow_start: bool) -> Option<UnixStream> {
    if let Ok(s) = UnixStream::connect(path) {
        return Some(s);
    }
    if !allow_start || !may_autostart() {
        return None;
    }
    spawn_hub();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
        if let Ok(s) = UnixStream::connect(path) {
            return Some(s);
        }
    }
    None
}

/// One request on the hub socket. Never rejects: `{ok, status: done|cancelled|timed_out|refused|busy|failed, error?, ...facts}`
/// and never the Value. `t` is dropped as safari-mcp does.
pub fn ask_at(path: &Path, request: &Value, wait_secs: u64, allow_start: bool) -> Value {
    let Some(stream) = connect(path, allow_start) else {
        return failed("timed_out", "no master-agent hub is running on this Mac, and it is the hub that asks for secrets: start it (master-agent hub install)");
    };
    let total = Duration::from_secs(wait_secs + PUT_SECONDS + 60);
    let _ = stream.set_read_timeout(Some(total));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut line = request.to_string();
    line.push('\n');
    if (&stream).write_all(line.as_bytes()).is_err() {
        return failed("failed", "the master-agent hub closed the request: it restarted, or it is too old for secrets (master-agent update)");
    }
    let mut got = String::new();
    match BufReader::new(stream).read_line(&mut got) {
        Ok(0) => failed("failed", "the master-agent hub closed the request: it restarted, or it is too old for secrets (master-agent update)"),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => failed("failed", "the master-agent hub did not answer"),
        Err(_) => failed("failed", "the master-agent hub closed the request: it restarted, or it is too old for secrets (master-agent update)"),
        Ok(_) => match serde_json::from_str::<Value>(&got) {
            Ok(Value::Object(mut obj)) => {
                let t = obj.remove("t");
                let want = request["t"].as_str().unwrap_or("secret");
                if t.as_ref().and_then(Value::as_str) == Some(want) {
                    Value::Object(obj)
                } else {
                    failed("failed", "unexpected answer from the hub")
                }
            }
            Ok(_) => failed("failed", "unexpected answer from the hub"),
            Err(_) => failed("failed", "unreadable answer from the hub"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;

    fn with_fake_hub<F: FnOnce(&Path)>(reply: &'static str, f: F) {
        let dir = std::env::temp_dir().join(format!("ma-mcp-secret-{}-{:x}", std::process::id(), rand_suffix()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("hub.sock");
        let l = UnixListener::bind(&sock).unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let srv = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let _ = tx.send(line);
            c.write_all(reply.as_bytes()).unwrap();
            c.flush().unwrap();
        });
        f(&sock);
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!got.is_empty());
        srv.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn rand_suffix() -> u32 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()
    }

    #[test]
    fn keychain_request_is_forwarded_and_only_the_status_comes_back() {
        let mut seen = String::new();
        let args = json!({
            "label": "Password of the minisign release key",
            "belongs_to": "Master Agent release key (~/.minisign/ma.key)",
            "after": "Signs release v0.17.0 and uploads it",
            "kind": "password",
            "target": {"type": "keychain", "server": "ID1.Cloud.Huawei.com.", "account": "me@example.com"},
            "timeoutSeconds": 45,
        });
        with_fake_hub("{\"t\":\"secret\",\"ok\":true,\"status\":\"done\",\"server\":\"id1.cloud.huawei.com\",\"account\":\"me@example.com\"}\n", |sock| {
            let (req, wait) = build("secret_request", &args).unwrap();
            assert_eq!(wait, 45);
            let r = ask_at(sock, &req, wait, false);
            assert_eq!(r, json!({"ok": true, "status": "done", "server": "id1.cloud.huawei.com", "account": "me@example.com"}), "the hub's `t` is dropped, facts are kept");
            assert!(r.get("t").is_none());
            seen = req.to_string();
        });
        let v: Value = serde_json::from_str(&seen).unwrap();
        assert_eq!(v["t"], "secret");
        assert_eq!(v["kind"], "password");
        assert_eq!(v["note"], "Password of the minisign release key");
        assert_eq!(v["belongs_to"], "Master Agent release key (~/.minisign/ma.key)");
        assert_eq!(v["after"], "Signs release v0.17.0 and uploads it");
        assert_eq!(v["timeout"], 45);
        assert_eq!(v["target"], json!({"type": "keychain", "server": "id1.cloud.huawei.com", "account": "me@example.com"}));
    }

    #[test]
    fn file_and_page_targets_are_built_as_the_hub_expects() {
        let file_args = json!({
            "label": "GitHub personal access token (repo scope)",
            "belongs_to": "GitHub account octocat, repository octocat/site",
            "after": "Pushes the release branch to GitHub",
            "kind": "token",
            "target": {"type": "file", "path": "/tmp/../tmp/ma-secret-out", "overwrite": true},
        });
        let (req, wait) = build("secret_request", &file_args).unwrap();
        assert_eq!(wait, 120);
        assert_eq!(req["target"], json!({"type": "file", "path": "/tmp/ma-secret-out", "overwrite": true}));
        let home = home().unwrap().to_string_lossy().into_owned();
        let tilde = json!({
            "label": "Password of the minisign release key",
            "belongs_to": "Master Agent release key (~/.minisign/ma.key)",
            "after": "Signs release v0.17.0 and uploads it",
            "target": {"type": "file", "path": "~/ma-secret-out"},
        });
        assert_eq!(build("secret_request", &tilde).unwrap().0["target"]["path"], format!("{home}/ma-secret-out"));

        let page_args = json!({
            "label": "Password for the shop account",
            "belongs_to": "Shop account me@example.com on example.com",
            "after": "Signs in to the shop",
            "kind": "password",
            "target": {"type": "page", "window": 7, "tab": 2, "selector": "#password", "nth": 1, "click": "Sign in"},
        });
        let (req, wait) = build("secret_request", &page_args).unwrap();
        assert_eq!(wait, 120);
        assert_eq!(req["target"], json!({"type": "page", "window": 7, "tab": 2, "nth": 1, "submit": false, "selector": "#password", "click": "Sign in"}));
    }

    #[test]
    fn frame_and_boxes_targets_carry_the_holder_site_and_the_box_count() {
        let args = json!({
            "label": "Password for the shop account",
            "belongs_to": "Shop account me@example.com on login.other.test",
            "after": "Signs in to the shop",
            "kind": "password",
            "target": {"type": "page", "window": 7, "tab": 2, "text": "Password", "nth": 1, "frame": "login.other.test", "click": "Sign in"},
        });
        let (req, _) = build("secret_request", &args).unwrap();
        assert_eq!(
            req["target"],
            json!({"type": "page", "window": 7, "tab": 2, "nth": 1, "submit": false, "text": "Password", "click": "Sign in", "frame": "login.other.test"})
        );
        let otp = json!({
            "label": "One-time code for the shop account",
            "belongs_to": "Shop account me@example.com",
            "after": "Signs in to the shop",
            "kind": "otp",
            "target": {"type": "page", "window": 7, "tab": 2, "boxes": 6, "frame": "any"},
        });
        let (req, _) = build("secret_request", &otp).unwrap();
        assert_eq!(req["target"], json!({"type": "page", "window": 7, "tab": 2, "nth": 1, "submit": false, "boxes": 6, "frame": "any"}));
        let text_otp = json!({
            "label": "One-time code for the shop account",
            "belongs_to": "Shop account me@example.com",
            "after": "Signs in to the shop",
            "kind": "otp",
            "target": {"type": "page", "window": 7, "tab": 2, "boxes": 6, "text": "Digit 1"},
        });
        let (req, _) = build("secret_request", &text_otp).unwrap();
        assert_eq!(req["target"], json!({"type": "page", "window": 7, "tab": 2, "nth": 1, "submit": false, "text": "Digit 1", "boxes": 6}));
    }

    #[test]
    fn run_with_secret_builds_the_env_target_and_its_own_defaults() {
        let args = json!({
            "label": "Password of the minisign release key",
            "belongs_to": "Master Agent release key (~/.minisign/ma.key)",
            "after": "Signs release v0.17.0 and uploads it",
            "env_name": "MINISIGN_PASSWORD",
            "command": "printf '%s' \"$MINISIGN_PASSWORD\" | minisign -Sm file",
            "timeoutSeconds": 30,
            "waitSeconds": 90,
        });
        let (req, wait) = build("run_with_secret", &args).unwrap();
        assert_eq!(wait, 90);
        assert_eq!(req["kind"], "token", "run_with_secret defaults to a token");
        assert_eq!(req["timeout"], 90);
        let home = home().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            req["target"],
            json!({"type": "env", "name": "MINISIGN_PASSWORD", "command": "printf '%s' \"$MINISIGN_PASSWORD\" | minisign -Sm file", "cwd": home, "timeout": 30})
        );
    }

    #[test]
    fn a_refusal_from_the_hub_comes_back_as_it_is() {
        let args = json!({
            "label": "Password of the minisign release key",
            "belongs_to": "Master Agent release key (~/.minisign/ma.key)",
            "after": "Signs release v0.17.0 and uploads it",
            "target": {"type": "keychain", "server": "example.com", "account": "me"},
        });
        let (req, wait) = build("secret_request", &args).unwrap();
        with_fake_hub("{\"t\":\"secret\",\"ok\":false,\"status\":\"refused\",\"error\":\"too many requests for a secret from this pane: wait some minutes\"}\n", |sock| {
            let r = ask_at(sock, &req, wait, false);
            assert_eq!(r["ok"], false);
            assert_eq!(r["status"], "refused");
            assert_eq!(r["error"], "too many requests for a secret from this pane: wait some minutes");
        });
    }

    #[test]
    fn no_hub_says_so_without_starting_one_when_it_may_not() {
        let path = std::env::temp_dir().join(format!("ma-mcp-no-such-hub-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let args = json!({
            "label": "Password of the minisign release key",
            "belongs_to": "Master Agent release key (~/.minisign/ma.key)",
            "after": "Signs release v0.17.0 and uploads it",
            "target": {"type": "file", "path": "/tmp/ma-secret-out"},
        });
        let (req, wait) = build("secret_request", &args).unwrap();
        let started = Instant::now();
        let r = ask_at(&path, &req, wait, false);
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        assert_eq!(r["ok"], false);
        assert_eq!(r["status"], "timed_out");
        assert!(r["error"].as_str().unwrap().contains("no master-agent hub is running on this Mac"), "{r}");
    }

    #[test]
    fn answers_that_are_not_the_hub_are_failures_not_values() {
        let args = json!({
            "label": "Password of the minisign release key",
            "belongs_to": "Master Agent release key (~/.minisign/ma.key)",
            "after": "Signs release v0.17.0 and uploads it",
            "target": {"type": "file", "path": "/tmp/ma-secret-out"},
        });
        let (req, wait) = build("secret_request", &args).unwrap();
        for (reply, want) in [("{\"ok\":true,\"status\":\"done\"}\n", "unexpected answer from the hub"), ("not json\n", "unreadable answer from the hub"), ("", "closed the request")] {
            with_fake_hub(reply, |sock| {
                let r = ask_at(sock, &req, wait, false);
                assert_eq!(r["ok"], false, "{reply:?}: {r}");
                assert_eq!(r["status"], "failed", "{reply:?}: {r}");
                assert!(r["error"].as_str().unwrap_or("").contains(want), "{reply:?}: {r}");
            });
        }
    }

    #[test]
    fn bad_parameters_are_refused_before_any_hub_is_asked() {
        let good = json!({
            "label": "Password of the minisign release key",
            "belongs_to": "Master Agent release key (~/.minisign/ma.key)",
            "after": "Signs release v0.17.0 and uploads it",
            "env_name": "TOKEN",
            "command": "true",
            "target": {"type": "keychain", "server": "example.com", "account": "me"},
        });
        let bad = |tool: &str, patch: Value, want: &str| {
            let mut a = good.clone();
            for (k, v) in patch.as_object().unwrap() {
                if v.is_null() {
                    a.as_object_mut().unwrap().remove(k);
                } else {
                    a[k] = v.clone();
                }
            }
            let e = build(tool, &a).unwrap_err();
            assert!(e.contains(want), "{tool} {patch}: {e}");
        };
        bad("secret_request", json!({"label": "short"}), "label");
        bad("secret_request", json!({"belongs_to": null}), "belongs_to");
        bad("secret_request", json!({"after": "x".repeat(121)}), "after");
        bad("secret_request", json!({"kind": "pin"}), "kind");
        bad("secret_request", json!({"timeoutSeconds": 5}), "timeoutSeconds");
        bad("secret_request", json!({"target": null}), "target");
        bad("secret_request", json!({"target": {"type": "page"}}), "window");
        bad("secret_request", json!({"target": {"type": "page", "window": 1, "tab": 1}}), "selector or text");
        bad("secret_request", json!({"target": {"type": "page", "window": 1, "tab": 1, "selector": "#p", "text": "Pass", "frame": "any"}}), "named by text");
        bad("secret_request", json!({"target": {"type": "page", "window": 1, "tab": 1, "text": "Pass", "submit": true, "frame": "any"}}), "named by text");
        bad("secret_request", json!({"target": {"type": "page", "window": 1, "tab": 1, "text": "Pass", "click_selector": "#go", "frame": "any"}}), "named by text");
        bad("secret_request", json!({"target": {"type": "page", "window": 1, "tab": 1, "frame": "any"}}), "needs text");
        bad("secret_request", json!({"target": {"type": "page", "window": 1, "tab": 1, "boxes": 6}}), "boxes is for one-time codes");
        bad("secret_request", json!({"target": {"type": "page", "window": 1, "tab": 1, "boxes": 1, "text": "Digit"}}), "boxes must be an integer from 2 to 12");
        bad("secret_request", json!({"target": {"type": "page", "window": 1, "tab": 1, "boxes": 13, "text": "Digit"}}), "boxes must be an integer from 2 to 12");
        bad("secret_request", json!({"target": {"type": "page", "window": 1, "tab": 1, "text": "Pass", "frame": 7}}), "frame must be a string");
        bad("secret_request", json!({"target": {"type": "keychain", "server": "example.com", "account": "me", "frame": "any"}}), "for a page target");
        bad("secret_request", json!({"target": {"type": "keychain", "server": "https://x/y", "account": "me"}}), "bare host");
        bad("secret_request", json!({"target": {"type": "keychain", "server": "example.com"}}), "account");
        bad("secret_request", json!({"target": {"type": "file"}}), "path");
        bad("secret_request", json!({"target": {"type": "env", "name": "X", "command": "x"}}), "target.type");
        bad("run_with_secret", json!({"env_name": null}), "env_name");
        bad("run_with_secret", json!({"command": ""}), "command");
        bad("run_with_secret", json!({"command": "x".repeat(801)}), "command");
        bad("run_with_secret", json!({"timeoutSeconds": 601}), "timeoutSeconds");
        bad("run_with_secret", json!({"waitSeconds": 5}), "waitSeconds");
    }

    #[test]
    fn form_request_is_built_and_its_answer_comes_back_without_values() {
        let args = json!({
            "label": "Sign-up form for shop.example.com",
            "belongs_to": "Shop account me@example.com on shop.example.com",
            "after": "Creates the account and continues to the verification page",
            "window": 7,
            "tab": 2,
            "prefill": ["Country: Vietnam", "E-mail: me@example.com", "Note: a: b = c"],
            "click": "Create account",
        });
        with_fake_hub("{\"t\":\"form\",\"ok\":true,\"status\":\"done\",\"fields\":[{\"i\":0,\"label\":\"Email\",\"result\":\"filled\"}],\"filled\":1}\n", |sock| {
            let (req, wait) = build("form_request", &args).unwrap();
            assert_eq!(wait, 120);
            assert_eq!(req["t"], "form");
            assert_eq!(req["window"], 7);
            assert_eq!(req["tab"], 2);
            assert_eq!(req["submit"], false);
            assert_eq!(req["click"], "Create account");
            assert_eq!(req["prefill"], json!([
                {"field": "Country", "value": "Vietnam"},
                {"field": "E-mail", "value": "me@example.com"},
                {"field": "Note", "value": "a: b = c"},
            ]));
            let r = ask_at(sock, &req, wait, false);
            assert_eq!(r["status"], "done");
            assert_eq!(r["filled"], 1);
            assert!(r.get("t").is_none());
        });
        // a form answer is not a secret answer, nor the other way round
        let (req, wait) = build("form_request", &args).unwrap();
        with_fake_hub("{\"t\":\"secret\",\"ok\":true,\"status\":\"done\"}\n", |sock| {
            let r = ask_at(sock, &req, wait, false);
            assert_eq!((r["ok"].as_bool(), r["status"].as_str()), (Some(false), Some("failed")), "{r}");
        });
        let secret = json!({
            "label": "Password for the shop account",
            "belongs_to": "Shop account me@example.com on example.com",
            "after": "Signs in to the shop",
            "target": {"type": "file", "path": "/tmp/ma-secret-out"},
        });
        let (req, wait) = build("secret_request", &secret).unwrap();
        with_fake_hub("{\"t\":\"form\",\"ok\":true,\"status\":\"done\"}\n", |sock| {
            assert_eq!(ask_at(sock, &req, wait, false)["status"], "failed");
        });
        let mut submit = args.clone();
        submit.as_object_mut().unwrap().remove("click");
        submit["submit"] = json!(true);
        let (req, _) = build("form_request", &submit).unwrap();
        assert_eq!((req["submit"].as_bool(), req.get("click")), (Some(true), None));
    }

    #[test]
    fn bad_form_requests_are_refused_before_any_hub_is_asked() {
        let good = json!({
            "label": "Sign-up form for shop.example.com",
            "belongs_to": "Shop account me@example.com on shop.example.com",
            "after": "Creates the account and continues to the verification page",
            "window": 7,
            "tab": 2,
        });
        let bad = |patch: Value, want: &str| {
            let mut a = good.clone();
            for (k, v) in patch.as_object().unwrap() {
                if v.is_null() {
                    a.as_object_mut().unwrap().remove(k);
                } else {
                    a[k] = v.clone();
                }
            }
            let e = build("form_request", &a).unwrap_err();
            assert!(e.contains(want), "{patch}: {e}");
        };
        bad(json!({"label": "short"}), "label");
        bad(json!({"belongs_to": null}), "belongs_to");
        bad(json!({"after": "x".repeat(121)}), "after");
        bad(json!({"window": 0}), "window");
        bad(json!({"tab": null}), "tab");
        bad(json!({"timeoutSeconds": 5}), "timeoutSeconds");
        bad(json!({"prefill": "Email: me@example.com"}), "prefill");
        bad(json!({"prefill": ["no colon here"]}), "Field: value");
        bad(json!({"prefill": [": value"]}), "both non-empty");
        bad(json!({"prefill": ["Field: "] }), "both non-empty");
        bad(json!({"prefill": [7]}), "strings");
        bad(json!({"submit": true, "click": "Go"}), "submit or click");
        bad(json!({"click": "x".repeat(81)}), "click");
    }
}
