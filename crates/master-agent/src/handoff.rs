//! Standalone window, prefix R, y: the panes are not ended. The window freezes its manager, starts `master-agent adopt` (a daemon), sends it the
//! master fds of the panes and the listener of its control socket over a socketpair (SCM_RIGHTS) with a snapshot of everything it knows, waits for
//! its word, and only then lets go: its caller runs the same binary again as a window attached to that daemon (the exec closes the old fds).
//!
//! ```text
//! window                                                       adopt (new process, own session)
//!   freeze: new requests wait, readers parked, nothing typed
//!   socketpair, spawn adopt --fd N
//!   [fds + snapshot] ------------------------------------>     build the panes around the fds (readers start: the window's are parked)
//!   <---------------------------------------- {"ok",pid}       (nothing is served yet)
//!   "go" ------------------------------------------------->     serve the listener, write daemon.json, tool layer, updater, resume state
//!   <-------------------------------------- {"live":true}
//!   exec: attach (same pid, same terminal)                       the daemon is the only user of the fds
//!   any failure, or no word in time: "abort", SIGKILL adopt, thaw the manager; the caller restarts everything as before (and says why)
//! ```
//! `abort` (or a window that is gone before "go") never ends a pane: the adopt process holds copies of the fds only, and exits.
use crate::{daemon_files, daemon_slot, shared_colors, slot_files, tool_layer, ENV_DAEMON_SLOT};
use anyhow::{bail, Context, Result};
use ma_core::handoff::{recv_fds, send_fds, ManagerSnap};
use ma_core::{server, Config, Manager};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const MAGIC: &[u8] = b"MAFD1";
/// How long the adopt process has to take over (build the panes), and then to be serving.
const ADOPT_WAIT: Duration = Duration::from_secs(10);
const LIVE_WAIT: Duration = Duration::from_secs(5);

/// MASTER_AGENT_HANDOFF_WAIT_S shortens both waits (tests: a daemon that never answers).
fn waits() -> (Duration, Duration) {
    match std::env::var("MASTER_AGENT_HANDOFF_WAIT_S").ok().and_then(|v| v.parse::<f64>().ok()) {
        Some(s) => (Duration::from_secs_f64(s), Duration::from_secs_f64(s)),
        None => (ADOPT_WAIT, LIVE_WAIT),
    }
}
/// How long one try of the freeze waits for what is in flight (a tool call, a message being typed, a reader between two reads), and how long the
/// tries go on in all: a pane that is slow (its program does not read its input just now, the machine is under load) catches up in a while, and a
/// handoff that is refused costs the user their panes' turns. MASTER_AGENT_FREEZE_WAIT_S sets the try (tests); the patience is five tries.
const FREEZE_WAIT: Duration = Duration::from_secs(8);
const FREEZE_TRIES: u32 = 5;

fn freeze_waits() -> (Duration, Duration) {
    let one = std::env::var("MASTER_AGENT_FREEZE_WAIT_S").ok().and_then(|v| v.parse::<f64>().ok()).filter(|s| s.is_finite() && *s > 0.0).map_or(FREEZE_WAIT, Duration::from_secs_f64);
    (one, one * FREEZE_TRIES)
}

/// Why panes were not handed over.
#[derive(Debug)]
pub enum Refused {
    /// the panes could not be frozen (one is too slow, a tool call does not end): nothing was touched, every pane runs in this window as before
    Kept(String),
    /// the handoff began and failed, or cannot be tried: the caller restarts the panes the way it always did
    Failed(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Kept(s) | Refused::Failed(s) => f.write_str(s),
        }
    }
}

/// What the window gives the daemon besides the panes.
pub struct Window {
    pub sock: PathBuf,
    pub token: String,
    pub shim: Option<PathBuf>,
    pub state_file: Option<PathBuf>,
    pub no_update: bool,
}

/// A daemon that answers on daemon.json: (pid). A handoff does not take its place: it takes a slot of its own.
fn live_daemon() -> Option<u32> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(slot_files(None).1).ok()?).ok()?;
    let mut s = UnixStream::connect(v["sock"].as_str()?).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    writeln!(s, "{}", json!({"id": 0, "op": "hello", "proto": ma_proto::PROTO, "token": v["token"]})).ok()?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).ok()?;
    (serde_json::from_str::<Value>(&line).ok()?["ok"] == true).then(|| v["pid"].as_u64().unwrap_or(0) as u32)
}

/// Hand the panes of `m` to a new daemon. Ok: the daemon runs, owns the panes and answers on the same control socket (and daemon.json); the
/// caller must not touch the panes any more and runs the window again. Err: nothing was handed over, everything runs as before (the manager is thawed).
/// Returns the daemon's pid, the pids of the children the window stays the parent of, and the slot the daemon took (another one runs).
pub fn hand_over(m: &Arc<Manager>, w: &Window) -> Result<(u32, Vec<u32>, Option<String>), Refused> {
    // the window's pid names the slot: no other window can pick it
    let slot = live_daemon().map(|_| std::process::id().to_string()).or_else(|| daemon_slot().map(String::from));
    let listener = m.listener_fd.load(std::sync::atomic::Ordering::SeqCst);
    if listener < 0 {
        return Err(Refused::Failed("the control socket is not served from this process".into()));
    }
    let t0 = std::time::Instant::now();
    let (attempt, patience) = freeze_waits();
    // a slow pane gets time to catch up (each try lets the waiting requests through before the next one); only a pane that never does is a refusal
    let frozen = m
        .handoff_freeze_patiently(attempt, patience, |why, after| eprintln!("restart: waiting, {why} ({} s)", after.as_secs()))
        .map_err(Refused::Kept)?;
    let t_frozen = t0.elapsed();
    let pids: Vec<u32> = frozen.snap.panes.iter().filter(|p| p.alive).map(|p| p.pid).collect();
    let r = (|| -> Result<u32, String> {
        let mut fds = vec![listener];
        fds.extend(&frozen.fds);
        if fds.len() > ma_core::handoff::MAX_FDS {
            return Err(format!("{} panes are too many to hand over at once", frozen.fds.len()));
        }
        let (mine, theirs) = UnixStream::pair().map_err(|e| e.to_string())?;
        let log = std::fs::OpenOptions::new().create(true).append(true).open(server::socket_dir().join("daemon.log")).map_err(|e| format!("daemon.log: {e}"))?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut c = std::process::Command::new(exe);
        let their_fd = theirs.as_raw_fd();
        c.arg("adopt").arg("--fd").arg(their_fd.to_string());
        if let Some(s) = &slot {
            c.env(ENV_DAEMON_SLOT, s);
        }
        c.stdin(std::process::Stdio::null()).stdout(log.try_clone().map_err(|e| e.to_string())?).stderr(log);
        unsafe {
            // its own session (a closed terminal must not end it), and the one descriptor it is given stays open across the exec
            std::os::unix::process::CommandExt::pre_exec(&mut c, move || {
                libc::setsid();
                libc::fcntl(their_fd, libc::F_SETFD, 0);
                Ok(())
            });
        }
        let mut child = c.spawn().map_err(|e| format!("cannot start the daemon: {e}"))?;
        drop(theirs);
        let pid = child.id();
        let r = talk(&mine, &fds, m, &frozen.snap, w);
        if let Err(e) = &r {
            let _ = (&mine).write_all(b"abort\n");
            let _ = child.kill();
            let _ = child.wait(); // (it holds copies of the master fds: it must be gone before the panes are ended)
            return Err(e.clone());
        }
        Ok(pid)
    })();
    let r = r.map_err(Refused::Failed);
    match r {
        Ok(pid) => {
            // the gap in which nothing on the control socket was answered (connections wait in its queue): hooks retry for 1.2 s, tools for 3
            eprintln!("handoff: froze in {} ms, daemon pid {pid} serving after {} ms in all ({} panes)", t_frozen.as_millis(), t0.elapsed().as_millis(), pids.len());
            Ok((pid, pids, slot))
        }
        Err(e) => {
            m.handoff_thaw(frozen);
            Err(e)
        }
    }
}

fn talk(sock: &UnixStream, fds: &[i32], m: &Arc<Manager>, snap: &ManagerSnap, w: &Window) -> Result<(), String> {
    let cfg = &m.cfg;
    let header = json!({
        "sock": w.sock, "token": w.token, "shim": w.shim, "state_file": w.state_file, "no_update": w.no_update, "window_pid": std::process::id(),
        "truecolor": cfg.truecolor, "colorterm": cfg.colorterm, "term": cfg.term, "colors": &*cfg.colors.read().unwrap(),
        "seed": crate::resume::export_seed().map(|s| crate::restart::manifest_value(&s)),
        "snap": snap,
    });
    send_fds(sock, MAGIC, fds).map_err(|e| format!("cannot pass the descriptors: {e}"))?;
    let mut s = sock;
    writeln!(s, "{header}").map_err(|e| format!("cannot send the snapshot: {e}"))?;
    let mut r = BufReader::new(sock.try_clone().map_err(|e| e.to_string())?);
    let (adopt_wait, live_wait) = waits();
    sock.set_read_timeout(Some(adopt_wait)).ok();
    let reply = |r: &mut BufReader<UnixStream>, what: &str| -> Result<Value, String> {
        let mut line = String::new();
        match r.read_line(&mut line) {
            Ok(0) => Err(format!("the daemon ended before it {what} (see daemon.log)")),
            Ok(_) => serde_json::from_str::<Value>(&line).map_err(|e| format!("the daemon's answer is not understood: {e}")),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Err(format!("the daemon did not confirm that it {what} in time")),
            Err(e) => Err(e.to_string()),
        }
    };
    let v = reply(&mut r, "took the panes over")?;
    if v["ok"] != true {
        return Err(format!("the daemon refused: {}", v["error"].as_str().unwrap_or("?")));
    }
    sock.set_read_timeout(Some(live_wait)).ok();
    writeln!(s, "go").map_err(|e| e.to_string())?;
    let v = reply(&mut r, "was serving")?;
    if v["live"] != true {
        return Err(format!("the daemon could not go live: {}", v["error"].as_str().unwrap_or("?")));
    }
    Ok(())
}

// ---- the adopt process -------------------------------------------------------------------------------------------------------------------

/// `master-agent adopt --fd N`: the receiving end (see the module comment).
pub fn adopt_cmd(fd: i32) -> Result<()> {
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }
    let sock = unsafe { UnixStream::from_raw_fd(fd) };
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    let mut magic = [0u8; MAGIC.len()]; // (exactly the first message: the snapshot follows on the same stream)
    let (n, mut fds) = recv_fds(&sock, &mut magic).context("no descriptors came")?;
    if &magic[..n] != MAGIC {
        bail!("not a handoff: {:?}", &magic[..n]);
    }
    let mut r = BufReader::new(sock.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line).context("no snapshot came")?;
    let mut h: Value = serde_json::from_str(&line).context("the snapshot is not understood")?;
    let mut out = &sock;
    // test hooks: a daemon that refuses, or never answers
    if std::env::var_os("MASTER_AGENT_TEST_ADOPT_HANG").is_some() {
        std::thread::sleep(Duration::from_secs(600));
    }
    if std::env::var_os("MASTER_AGENT_TEST_ADOPT_FAIL").is_some() {
        let e = anyhow::anyhow!("MASTER_AGENT_TEST_ADOPT_FAIL is set");
        let _ = writeln!(out, "{}", json!({"ok": false, "error": format!("{e:#}")}));
        return Err(e);
    }
    let fail = |out: &mut &UnixStream, e: &anyhow::Error| {
        let _ = writeln!(out, "{}", json!({"ok": false, "error": format!("{e:#}")}));
    };
    let built = (|| -> Result<(Arc<Manager>, UnixListener, PathBuf, String)> {
        let snap: ManagerSnap = serde_json::from_value(h["snap"].take()).context("the manager snapshot")?;
        let colors = serde_json::from_value(h["colors"].take()).unwrap_or_default();
        let sock_path = PathBuf::from(h["sock"].as_str().context("no socket path")?);
        let token = h["token"].as_str().context("no token")?.to_string();
        let cfg = Config {
            sock: Some(sock_path.clone()),
            token: Some(token.clone()),
            truecolor: h["truecolor"].as_bool().unwrap_or(true),
            colorterm: h["colorterm"].as_str().map(String::from),
            term: h["term"].as_str().map(String::from),
            colors: shared_colors(colors),
            wake_events: crate::wake_events(),
            ..Config::default()
        };
        let m = Manager::new(cfg);
        let l: OwnedFd = fds.remove(0);
        let listener = UnixListener::from(l);
        m.adopt(snap, fds).map_err(|e| anyhow::anyhow!(e))?;
        Ok((m, listener, sock_path, token))
    })();
    let (m, listener, sock_path, token) = match built {
        Ok(b) => b,
        Err(e) => {
            fail(&mut out, &e);
            return Err(e);
        }
    };
    writeln!(out, "{}", json!({"ok": true, "pid": std::process::id()}))?;
    // the window's word: go, abort, or nothing (it died: the panes are ours alone, carry on)
    let mut word = String::new();
    let _ = r.read_line(&mut word);
    if word.trim() == "abort" {
        // we hold copies of the master fds only: ending now ends nothing
        std::process::exit(0);
    }
    unsafe {
        libc::signal(libc::SIGTERM, crate::on_term as *const () as usize);
        libc::signal(libc::SIGINT, crate::on_term as *const () as usize);
    }
    let tools = tool_layer(&m);
    server::serve_with(m.clone(), listener, tools);
    let (_, state) = daemon_files();
    let me = json!({"sock": sock_path, "token": token, "pid": std::process::id()});
    let write_state = |f: &PathBuf| -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = f.with_extension("tmp");
        std::fs::write(&tmp, me.to_string())?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&tmp, f)?;
        Ok(())
    };
    let state_file = h["state_file"].as_str().map(PathBuf::from);
    if let Err(e) = write_state(&state).and_then(|_| state_file.as_ref().map_or(Ok(()), |f| write_state(f))) {
        fail(&mut out, &e);
        return Err(e);
    }
    writeln!(out, "{}", json!({"live": true}))?;
    drop(r);
    drop(sock);
    let seed = h["seed"].as_object().map(|_| h["seed"].to_string()).and_then(|t| crate::restart::parse_manifest(&t, crate::restart::now(), None));
    let shim = h["shim"].as_str().map(PathBuf::from);
    crate::daemon_loop(&m, &sock_path, &state, state_file.as_deref(), shim, h["no_update"].as_bool().unwrap_or(false), seed, h["window_pid"].as_u64().map(|p| p as u32), false);
    Ok(())
}
