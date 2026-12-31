//! In-app restart (prefix R, or ctl {"op":"layout","action":"restart"}): the window ends every pane, writes what the next start needs to a
//! manifest, and runs the same binary again in the same process (exec: pid and terminal stay). The new start resumes the master's claude
//! session (--resume), runs the home screen's saved command again, and resumes the workers the old window took along. See docs/restart.
use anyhow::Result;
use ma_core::account::Who;
use ma_core::Manager;
use ma_master::{EventsLayer, WorkerLayer, WorkerSnap};
use serde_json::{json, Value};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Set by the old process for the exec: the manifest to take. Removed by the new one before any pane starts (children copy the environment).
pub const ENV_MANIFEST: &str = "MASTER_AGENT_RESTART";
/// The home screen's saved command line (plus --resume), for the master pane's prompt script to run first. Set only around spawn_master.
pub const ENV_RESUME_LINE: &str = "MASTER_AGENT_RESUME_LINE";
/// Set along with ENV_MANIFEST: the window's layout of the old window (restart-ui-<pid>.json).
pub const ENV_UI: &str = "MASTER_AGENT_RESTART_UI";
/// Set by a window-only restart (attach mode, prefix R): the new window says that the panes kept running. Removed at once by the new process.
pub const ENV_WINDOW: &str = "MASTER_AGENT_WINDOW_RESTART";
/// A line for the new window's status bar (the handoff of the panes worked, or why it did not): set by the old process for the exec, removed at once.
pub const ENV_NOTE: &str = "MASTER_AGENT_RESTART_NOTE";
/// The pids of the panes' children the old window handed to a daemon: the new window is still their parent and waits for them (reap.rs).
pub const ENV_REAP: &str = "MASTER_AGENT_REAP_PIDS";
/// `master-agent --restore <manifest>`: the manifest is taken whatever its age.
pub const ENV_NO_TTL: &str = "MASTER_AGENT_RESTART_ANY_AGE";
/// A manifest older than this is not ours any more (a crash between the write and the exec).
const TTL_S: u64 = 120;

/// What the tool layer of this process is made of: the two layers a restart reads (workers) and writes to (events).
pub struct Tools {
    pub workers: WorkerLayer,
    pub events: EventsLayer,
}

pub static TOOLS: OnceLock<Tools> = OnceLock::new();

/// What the old window knew before it ended its panes. Additive on top of 0.1.0's v1 (sid, line, workers' name and cwd): a reader ignores
/// fields it does not know and treats missing ones as "not known". Nothing the user typed is in it: `draft` only says there was some.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Manifest {
    pub at: u64,
    /// the master claude's session id; None: no claude was running in the master pane
    pub sid: Option<String>,
    /// the command line the home screen chose (home mode only)
    pub line: Option<String>,
    /// the account the master's session ran on (hashes), and its transcript
    pub who: Option<Who>,
    pub transcript: Option<String>,
    /// the master was in the middle of a turn
    pub master_cut: bool,
    /// the master's input box held text (lost)
    pub master_draft: bool,
    /// the workers to resume, in the old pane order
    pub workers: Vec<WorkerSnap>,
    /// the master's folder (the saved state of "Resume the last work" is keyed by it; a restart manifest leaves it out)
    pub folder: Option<String>,
    /// the window process that keeps this state up to date (its pid and control socket): while it runs, the work is not lost
    pub owner: Option<Owner>,
}

/// Who writes a saved state: alive means a window still has the work.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Owner {
    pub pid: u32,
    pub sock: String,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn manifest_path(pid: u32) -> PathBuf {
    ma_core::server::socket_dir().join(format!("restart-{pid}.json"))
}

/// The layout of the old window (by names) travels in its own file: the process that owns the screen writes it, which is not the daemon that
/// writes the manifest in attach mode.
pub fn ui_path(pid: u32) -> PathBuf {
    ma_core::server::socket_dir().join(format!("restart-ui-{pid}.json"))
}

/// The whole file or none of it: a temp file of its own (0600), written and fsynced, then renamed over `path`; the folder is fsynced after.
/// A crash before the rename leaves the old file untouched (and a temp file nobody reads).
fn write_private(path: &Path, text: &str) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Some(d) = path.parent() {
        if let Ok(d) = std::fs::File::open(d) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

/// Written 0600 (the folder is 0700), whole or not at all.
pub fn write_manifest(path: &Path, m: &Manifest) -> Result<()> {
    write_private(path, &manifest_value(m).to_string())
}

pub fn manifest_value(m: &Manifest) -> Value {
    let w = |w: &WorkerSnap| {
        json!({"name": w.name, "cwd": w.cwd, "sid": w.sid, "pane": w.pane, "state": w.state, "busy": w.cut.is_some(), "cut": w.cut,
               "dialog": w.dialog, "held": w.held, "draft": w.draft, "account": w.account, "claim": w.claim, "backend": w.backend, "focus": w.focus})
    };
    json!({"v": 1, "at": m.at, "master": {"sid": m.sid, "line": m.line, "busy": m.master_cut, "draft": m.master_draft, "who": m.who.as_ref().map(Who::json), "transcript": m.transcript},
           "folder": m.folder, "owner": m.owner.as_ref().map(|o| json!({"pid": o.pid, "sock": o.sock})),
           "workers": m.workers.iter().map(w).collect::<Vec<_>>()})
}

pub fn write_ui(path: &Path, ui: &Value) -> Result<()> {
    write_private(path, &json!({"at": now(), "ui": ui}).to_string())
}

/// The layout file at `path`, once (deleted whatever it holds); None when missing, unreadable or older than the manifest's TTL.
pub fn take_ui(path: &Path, now: u64) -> Option<Value> {
    let text = std::fs::read_to_string(path);
    let _ = std::fs::remove_file(path);
    let v: Value = serde_json::from_str(&text.ok()?).ok()?;
    (now.saturating_sub(v["at"].as_u64()?) <= TTL_S && v["ui"].is_object()).then(|| v["ui"].clone())
}

/// The manifest at `path`, once: the file is deleted whatever it holds. None when it is missing, unreadable or older than TTL_S at `now`.
#[cfg(test)]
pub fn take_manifest(path: &Path, now: u64) -> Option<Manifest> {
    take_manifest_ttl(path, now, Some(TTL_S))
}

/// `ttl` None: any age (`--restore` with an explicit path, after a failed exec). A `v` newer than this binary knows is read as far as it is readable.
pub fn take_manifest_ttl(path: &Path, now: u64, ttl: Option<u64>) -> Option<Manifest> {
    let text = std::fs::read_to_string(path);
    let _ = std::fs::remove_file(path);
    parse_manifest(&text.ok()?, now, ttl)
}

pub fn parse_manifest(text: &str, now: u64, ttl: Option<u64>) -> Option<Manifest> {
    let v: Value = serde_json::from_str(text).ok()?;
    let at = v["at"].as_u64()?;
    if v["v"].as_u64().map_or(true, |n| n < 1) || ttl.map_or(false, |t| now.saturating_sub(at) > t) {
        return None;
    }
    let s = |x: &Value| x.as_str().filter(|s| !s.is_empty()).map(String::from);
    let b = |x: &Value| x.as_bool().unwrap_or(false);
    let mut workers: Vec<WorkerSnap> = v["workers"]
        .as_array()?
        .iter()
        .filter_map(|w| {
            Some(WorkerSnap {
                name: w["name"].as_str()?.to_string(),
                cwd: w["cwd"].as_str()?.to_string(),
                sid: w["sid"].as_str().unwrap_or("").to_string(),
                pane: w["pane"].as_u64().unwrap_or(0) as u32,
                state: w["state"].as_str().unwrap_or("alive").to_string(),
                cut: s(&w["cut"]).or_else(|| b(&w["busy"]).then(|| "unknown".to_string())),
                dialog: s(&w["dialog"]),
                held: b(&w["held"]),
                draft: b(&w["draft"]),
                account: w["account"].as_str().map(String::from),
                claim: w["claim"].as_array().map(|c| c.iter().filter_map(|p| p.as_str().map(String::from)).collect()).unwrap_or_default(),
                backend: w["backend"].as_str().unwrap_or("tui").to_string(),
                focus: w["focus"].as_str().unwrap_or("").to_string(),
            })
        })
        .collect();
    // pane order when it is known (a 0.1.0 manifest has none: its order, sorted by name, stays)
    if workers.iter().any(|w| w.pane != 0) {
        workers.sort_by_key(|w| w.pane);
    }
    let owner = v["owner"]["pid"].as_u64().map(|pid| Owner { pid: pid as u32, sock: v["owner"]["sock"].as_str().unwrap_or("").to_string() });
    Some(Manifest { at, sid: s(&v["master"]["sid"]), line: s(&v["master"]["line"]), who: Who::from_json(&v["master"]["who"]), transcript: s(&v["master"]["transcript"]), master_cut: b(&v["master"]["busy"]), master_draft: b(&v["master"]["draft"]), workers, folder: s(&v["folder"]), owner })
}

/// The manifest `--restore [path]` names: the path itself, else the newest restart-<pid>.json of the socket folder.
pub fn restore_flag_path(arg: &str) -> Option<PathBuf> {
    if !arg.is_empty() {
        return Some(PathBuf::from(arg)).filter(|p| p.is_file());
    }
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(ma_core::server::socket_dir())
        .ok()?
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("restart-") && !n.starts_with("restart-ui-") && n.ends_with(".json")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    found.sort();
    found.pop().map(|(_, p)| p)
}

/// This process was started by a restart: its manifest (taken, and the variable removed so no pane inherits it).
pub fn take_from_env() -> Option<Manifest> {
    let p = std::env::var_os(ENV_MANIFEST)?;
    std::env::remove_var(ENV_MANIFEST);
    let any_age = std::env::var_os(ENV_NO_TTL).is_some();
    std::env::remove_var(ENV_NO_TTL);
    take_manifest_ttl(Path::new(&p), now(), if any_age { None } else { Some(TTL_S) })
}

/// The old window's layout, when this process was started by a restart that left one (the screen's owner takes it, not the daemon).
pub fn take_ui_from_env() -> Option<Value> {
    let p = std::env::var_os(ENV_UI)?;
    std::env::remove_var(ENV_UI);
    take_ui(Path::new(&p), now())
}

/// A claude command line with its own session flags replaced by `--resume <sid>`. Only for a `claude` (by file name); anything else, and no sid, is
/// returned as given. `--resume` / `-r` take the next word when it is not a flag; `--continue` / `-c` / `--session-id X` are dropped.
pub fn with_resume(argv: &[String], sid: Option<&str>) -> Vec<String> {
    let is_claude = argv.first().map_or(false, |a| Path::new(a).file_name().map_or(false, |n| n == "claude"));
    let (Some(sid), true) = (sid, is_claude) else { return argv.to_vec() };
    let mut out = vec![argv[0].clone()];
    let mut i = 1;
    while i < argv.len() {
        let a = argv[i].as_str();
        i += 1;
        match a {
            "--resume" | "-r" => {
                if argv.get(i).map_or(false, |n| !n.starts_with('-')) {
                    i += 1;
                }
            }
            "--session-id" => i += 1,
            "--continue" | "-c" => {}
            _ if a.starts_with("--resume=") || a.starts_with("--session-id=") => {}
            _ => out.push(a.to_string()),
        }
    }
    out.extend(["--resume".to_string(), sid.to_string()]);
    out
}

/// What the new binary has to do: answer `--version` in 3 s. MASTER_AGENT_TEST_EXE replaces the binary (tests).
pub fn preflight() -> Result<(), String> {
    let exe = match std::env::var_os("MASTER_AGENT_TEST_EXE") {
        Some(e) => PathBuf::from(e),
        None => std::env::current_exe().map_err(|e| format!("cannot find the executable: {e}"))?,
    };
    let mut c = std::process::Command::new(&exe).arg("--version").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        match c.try_wait() {
            Ok(Some(st)) if st.success() => return Ok(()),
            Ok(Some(st)) => return Err(format!("{} --version failed ({st})", exe.display())),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = c.kill();
                let _ = c.wait();
                return Err(format!("{} --version did not answer in 3 s", exe.display()));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Run this binary again with the same arguments, in this process. Returns only when that failed.
pub fn exec_again(manifest: Option<&Path>, ui: Option<&Path>) -> anyhow::Error {
    exec_with(manifest, ui, false)
}

/// Attach mode, prefix R: only the window runs again (the new binary, the same arguments, the same pid and terminal) and attaches to the
/// daemon that is still running. No manifest: nothing was ended.
pub fn exec_window(ui: Option<&Path>) -> anyhow::Error {
    exec_with(None, ui, true)
}

/// Standalone, prefix R, y: the panes live in a daemon now; this process becomes its window (`attach`, same pid and terminal). `note` is the
/// banner, `reap` the pids of the children it keeps waiting for.
pub fn exec_attach(ui: Option<&Path>, args: Vec<std::ffi::OsString>, note: &str, reap: &str, slot: Option<&str>) -> anyhow::Error {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return anyhow::anyhow!("the panes are in a daemon now, but this window cannot start again: cannot find the executable: {e}"),
    };
    let mut c = std::process::Command::new(&exe);
    c.args(args).env(ENV_NOTE, note).env(ENV_REAP, reap);
    if let Some(s) = slot {
        c.env(crate::ENV_DAEMON_SLOT, s);
    }
    if let Some(u) = ui {
        c.env(ENV_UI, u);
    }
    let e = std::os::unix::process::CommandExt::exec(&mut c);
    anyhow::anyhow!("the panes are in a daemon now and keep running, but this window cannot start again: cannot run {}: {e} (master-agent attach opens a window on them)", exe.display())
}

/// The note the old process left for this window's status bar (once).
pub fn take_note() -> Option<String> {
    let n = std::env::var(ENV_NOTE).ok().filter(|n| !n.is_empty());
    std::env::remove_var(ENV_NOTE);
    n
}

/// True once, when this process is the new window of a window-only restart.
pub fn take_window_restart() -> bool {
    std::env::var_os(ENV_WINDOW).map(|_| std::env::remove_var(ENV_WINDOW)).is_some()
}

fn exec_with(manifest: Option<&Path>, ui: Option<&Path>, window: bool) -> anyhow::Error {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return anyhow::anyhow!("restart failed: cannot find the executable: {e}"),
    };
    let mut c = std::process::Command::new(&exe);
    c.args(std::env::args_os().skip(1));
    if let Some(s) = crate::daemon_slot() {
        c.env(crate::ENV_DAEMON_SLOT, s);
    }
    if let Some(m) = manifest {
        c.env(ENV_MANIFEST, m);
    }
    if let Some(u) = ui {
        c.env(ENV_UI, u);
    }
    if window {
        c.env(ENV_WINDOW, "1");
    }
    if let Some(p) = crate::reap::export() {
        c.env(ENV_REAP, p);
    }
    let e = std::os::unix::process::CommandExt::exec(&mut c);
    anyhow::anyhow!("restart failed: cannot run {}: {e}{}", exe.display(), manifest.map_or(String::new(), |m| format!(" (restart manifest: {})", m.display())))
}

/// At wind-down, before the panes end: what the next start needs. `shim`: the home-screen mode's shim dir (its home-choice file holds the
/// command that is running); None: `-- <cmd>` mode, where a live master pane is the claude.
pub fn snapshot(m: &Manager, workers: Vec<WorkerSnap>, shim: Option<&Path>) -> Manifest {
    let st = m.pane(m.master.load(std::sync::atomic::Ordering::SeqCst)).map(|p| p.state()).unwrap_or(Value::Null);
    // (the home screen's choice file: the command on its first line; a "Resume the last work" adds the --resume on a second one)
    let line = shim.and_then(|s| std::fs::read_to_string(s.join("home-choice")).ok()).and_then(|l| l.lines().next().map(|l| l.trim().to_string())).filter(|l| !l.is_empty());
    let running = if shim.is_some() { line.is_some() } else { st["proc"] == "alive" };
    let sid = st["session_id"].as_str().filter(|s| !s.is_empty() && running).map(String::from);
    let cut = sid.is_some() && st["ui"] == "busy" && ma_master::worker_transcript::cut_turn(st["transcript"].as_str().map(Path::new)).is_some();
    let mut mf = Manifest { at: now(), master_cut: cut, master_draft: sid.is_some() && st["draft"] == json!(true), line: line.filter(|_| sid.is_some()), sid, workers, ..Default::default() };
    stamp(m, &mut mf);
    mf
}

/// Which account `mf.sid` ran on, as its hooks said it.
pub fn stamp(m: &Manager, mf: &mut Manifest) {
    let seen = m.master_seen.lock().unwrap().clone().filter(|s| mf.sid.as_deref() == Some(s.sid.as_str()));
    mf.who = seen.as_ref().map(|s| s.who.clone());
    mf.transcript = seen.map(|s| s.transcript).filter(|t| !t.is_empty());
}

/// The master pane's command for this start. Home mode (no `-- <cmd>`): the saved line goes to the pane's prompt script in ENV_RESUME_LINE
/// (call `spawn_done` after spawn_master); `-- <cmd>`: the command with --resume.
pub fn master_argv(claude: &[String], mf: Option<&Manifest>) -> Vec<String> {
    let Some(mf) = mf else { return claude.to_vec() };
    if claude.is_empty() {
        // (a line without a session: the gate took it out, another account: the command runs afresh)
        if let Some(line) = &mf.line {
            std::env::set_var(ENV_RESUME_LINE, mf.sid.as_ref().map_or_else(|| line.clone(), |sid| format!("{line} --resume {sid}")));
        }
        return vec![];
    }
    with_resume(claude, mf.sid.as_deref())
}

pub fn spawn_done() {
    std::env::remove_var(ENV_RESUME_LINE);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn with_resume_replaces_session_flags_and_only_for_claude() {
        let r = |a: &str, sid: Option<&str>| with_resume(&v(a), sid).join(" ");
        assert_eq!(r("/x/claude", Some("S")), "/x/claude --resume S");
        assert_eq!(r("claude --model m", Some("S")), "claude --model m --resume S");
        assert_eq!(r("claude --resume old --model m", Some("S")), "claude --model m --resume S");
        assert_eq!(r("claude -r old", Some("S")), "claude --resume S");
        assert_eq!(r("claude --resume=old", Some("S")), "claude --resume S");
        assert_eq!(r("claude --resume --model m", Some("S")), "claude --model m --resume S", "a picker --resume has no value to eat");
        assert_eq!(r("claude -c --model m", Some("S")), "claude --model m --resume S");
        assert_eq!(r("claude --continue", Some("S")), "claude --resume S");
        assert_eq!(r("claude --session-id old --model m", Some("S")), "claude --model m --resume S");
        assert_eq!(r("claude --session-id=old", Some("S")), "claude --resume S");
        // not claude, or nothing to resume: as given
        assert_eq!(r("/bin/sh -c x", Some("S")), "/bin/sh -c x");
        assert_eq!(r("claude --resume old", None), "claude --resume old");
        assert!(with_resume(&[], Some("S")).is_empty());
    }

    #[test]
    fn restart_manifest_is_0600_taken_once_and_expires() {
        let dir = std::env::temp_dir().join(format!("ma-restart-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("restart-1.json");
        let snap = WorkerSnap { name: "ana".into(), cwd: "/w/a".into(), sid: "W1".into(), pane: 2, state: "alive".into(), cut: Some("u-9".into()), dialog: None, held: true, draft: false, account: Some("/a/.claude-sub".into()), claim: vec!["src/a".into()], backend: "tui".into(), focus: "f1".into() };
        let m = Manifest { at: 1000, who: Some(Who::new("o", "a@x.io")), transcript: Some("/t.jsonl".into()), sid: Some("S".into()), line: Some("claude --model x".into()), master_cut: true, master_draft: false, workers: vec![snap], folder: Some("/p".into()), owner: Some(Owner { pid: 7, sock: "/s.sock".into() }) };
        write_manifest(&p, &m).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(take_manifest(&p, 1005), Some(m.clone()));
        assert_eq!(take_manifest(&p, 1005), None, "taken once");
        assert!(!p.exists());
        write_manifest(&p, &m).unwrap();
        assert_eq!(take_manifest(&p, 1000 + TTL_S), Some(m.clone()), "120 s is still fresh");
        write_manifest(&p, &m).unwrap();
        assert_eq!(take_manifest(&p, 1000 + TTL_S + 1), None, "121 s old: not ours any more");
        assert!(!p.exists(), "and deleted");
        std::fs::write(&p, "not json").unwrap();
        assert_eq!(take_manifest(&p, 1000), None);
        assert!(!p.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The manifest 0.1.0 wrote (fixtures/restart/): sid, line, workers with name and cwd only. It restores as far as it goes.
    #[test]
    fn a_0_1_0_manifest_still_loads() {
        let m = parse_manifest(include_str!("../../../fixtures/restart/manifest-0.1.0.json"), 1005, Some(TTL_S)).unwrap();
        assert_eq!((m.sid.as_deref(), m.line.as_deref()), (Some("11111111-1111-4111-8111-111111111111"), Some("claude --model opus")));
        let names: Vec<_> = m.workers.iter().map(|w| (w.name.as_str(), w.cwd.as_str(), w.sid.as_str(), w.cut.is_some())).collect();
        assert_eq!(names, vec![("ana", "/w/a", "", false), ("bob", "/w/b", "", false)], "name order stays when no pane is known");
        assert!(!m.master_cut && !m.master_draft);
    }

    #[test]
    fn unknown_future_fields_and_a_newer_version_are_read_as_far_as_they_go() {
        let text = r#"{"v": 7, "at": 1000, "future": {"x": 1}, "master": {"sid": "S", "line": null, "busy": true, "colour": "red"},
            "workers": [{"name": "b", "cwd": "/b", "pane": 3, "sid": "B", "busy": true, "cut": "u1", "ghost": []}, {"name": "a", "cwd": "/a", "pane": 2, "dialog": "trust"}, {"cwd": "/no-name"}]}"#;
        let m = parse_manifest(text, 1001, Some(TTL_S)).unwrap();
        assert_eq!(m.sid.as_deref(), Some("S"));
        assert!(m.master_cut);
        assert_eq!(m.workers.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), ["a", "b"], "pane order, the one without a name dropped");
        assert_eq!(m.workers[1].cut.as_deref(), Some("u1"));
        assert_eq!(m.workers[0].dialog.as_deref(), Some("trust"));
        // not a manifest at all: nothing, never a panic
        for bad in ["", "[]", "{}", "{\"v\": 0, \"at\": 1000, \"workers\": []}", "{\"v\": 1, \"at\": 1000}", "\u{0}garbage"] {
            assert!(parse_manifest(bad, 1001, Some(TTL_S)).is_none(), "{bad:?}");
        }
        // an explicit --restore ignores the age
        assert!(parse_manifest(text, 1000 + 86_400, Some(TTL_S)).is_none());
        assert!(parse_manifest(text, 1000 + 86_400, None).is_some());
    }

    #[test]
    fn the_layout_file_is_0600_taken_once_and_expires() {
        let dir = std::env::temp_dir().join(format!("ma-restart-ui-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("restart-ui-1.json");
        write_ui(&p, &json!({"focus": "ana", "zoom": null, "column": true, "master_pct": 40, "rail": "bob"})).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        let ui = take_ui(&p, now()).unwrap();
        assert_eq!((ui["focus"].as_str(), ui["master_pct"].as_u64()), (Some("ana"), Some(40)));
        assert!(!p.exists() && take_ui(&p, now()).is_none(), "taken once");
        write_ui(&p, &json!({"focus": "ana"})).unwrap();
        assert!(take_ui(&p, now() + TTL_S + 5).is_none(), "expired");
        assert!(!p.exists(), "and deleted");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
