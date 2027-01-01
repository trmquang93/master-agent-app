//! The control socket: JSON lines over a unix socket (dir 0700, socket 0600, peer uid checked).
use crate::manager::Manager;
use crate::tap::{Frame, Tap};
use base64::Engine;
use crate::pane::ApiErr;
use ma_proto::tool::{self, CallCtx, NoTools, Role, ToolLayer};
use ma_proto::{code, err, ok, Envelope, Request, PROTO};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The binary version the daemon reports in its hello reply. MASTER_AGENT_TEST_DAEMON_VERSION overrides it (tests: a daemon of another version).
pub fn daemon_version() -> String {
    std::env::var("MASTER_AGENT_TEST_DAEMON_VERSION").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// Where sockets and the daemon's files live (MASTER_AGENT_DIR overrides: tests, a second daemon).
pub fn socket_dir() -> PathBuf {
    match std::env::var("MASTER_AGENT_DIR") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => PathBuf::from(format!("/tmp/master-agent-{}", unsafe { libc::geteuid() })),
    }
}

pub fn bind(path: &Path) -> std::io::Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, "a master-agent already listens there"));
        }
        std::fs::remove_file(path)?;
    }
    let l = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(l)
}

/// The other end of the socket runs as this user.
pub fn peer_is_me(s: &UnixStream) -> bool {
    #[cfg(target_os = "macos")]
    unsafe {
        let (mut uid, mut gid) = (0u32, 0u32);
        libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == libc::geteuid()
    }
    #[cfg(not(target_os = "macos"))]
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut _, &mut len) == 0
            && cred.uid == libc::geteuid()
    }
}

/// The pid of the process on the other end (the one that connected).
pub fn peer_pid(s: &UnixStream) -> Option<u32> {
    #[cfg(target_os = "macos")]
    unsafe {
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        (libc::getsockopt(s.as_raw_fd(), libc::SOL_LOCAL, libc::LOCAL_PEERPID, &mut pid as *mut _ as *mut _, &mut len) == 0 && pid > 0).then_some(pid as u32)
    }
    #[cfg(not(target_os = "macos"))]
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        (libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut _, &mut len) == 0 && cred.pid > 0).then_some(cred.pid as u32)
    }
}

/// The program file a process runs (None: gone, or not to be known).
pub fn exe_of(pid: u32) -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    unsafe {
        use std::os::unix::ffi::OsStringExt;
        let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let n = libc::proc_pidpath(pid as libc::c_int, buf.as_mut_ptr().cast(), buf.len() as u32);
        (n > 0).then(|| {
            buf.truncate(n as usize);
            std::ffi::OsString::from_vec(buf).into()
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }
}

/// The parent of a process (None: gone, or the top).
pub fn parent_of(pid: u32) -> Option<u32> {
    #[cfg(target_os = "macos")]
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let n = libc::proc_pidinfo(pid as i32, libc::PROC_PIDTBSDINFO, 0, &mut info as *mut _ as *mut _, size);
        (n == size && info.pbi_ppid > 0).then_some(info.pbi_ppid)
    }
    #[cfg(not(target_os = "macos"))]
    {
        // /proc/<pid>/stat: "pid (comm) S ppid ..." and comm may hold spaces and parentheses: cut after the last ')'
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = &stat[stat.rfind(')')? + 1..];
        rest.split_whitespace().nth(1)?.parse::<u32>().ok().filter(|p| *p > 0)
    }
}

/// The pane whose child process is this process or one of its ancestors (the nearest one).
pub fn pane_of_pid(m: &Manager, pid: u32) -> Option<u32> {
    let pids: Vec<(u32, u32)> = m.panes().iter().filter_map(|p| {
        let st = p.st.lock().unwrap();
        (st.pid != 0 && st.proc == ma_proto::Proc::Alive).then_some((st.pid, p.id))
    }).collect();
    let mut cur = pid;
    for _ in 0..64 {
        if let Some((_, id)) = pids.iter().find(|(p, _)| *p == cur) {
            return Some(*id);
        }
        cur = parent_of(cur).filter(|p| *p > 1)?;
    }
    None
}

/// Whether `pid` runs in no pane of any window whose socket is in `dir`: what may speak from one window to another. A pane's environment
/// names its window's socket, so neither its own (which must be readable) nor a parent's may name one of `dir`. Like the other pane checks
/// this is defence in depth, not a sandbox: a process that sets out to can shed both its parents and its environment.
pub fn outside_panes(pid: u32, dir: &Path) -> bool {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let dir = real(dir);
    // (a system binary such as nc shows none: not a window)
    let Some(mut env) = crate::procenv::proc_env(pid).filter(|e| !e.is_empty()) else { return false };
    let mut cur = pid;
    for _ in 0..64 {
        if env.iter().filter_map(|v| v.strip_prefix("MASTER_AGENT_SOCK=")).any(|s| Path::new(s).parent().is_some_and(|d| real(d) == dir)) {
            return false;
        }
        let Some(parent) = parent_of(cur).filter(|p| *p > 1) else { break };
        cur = parent;
        env = crate::procenv::proc_env(cur).unwrap_or_default(); // (`login` is root's and says nothing)
    }
    true
}

/// Who a tool call comes from: the pane its process descends from (master if that is the master pane, else a worker). A caller that
/// descends from no pane is the master only when it proved the token (or the server has none): the debugging / test path.
pub fn caller(m: &Manager, peer: Option<u32>, token_proved: bool) -> Option<CallCtx> {
    if let Some(pane) = peer.and_then(|pid| pane_of_pid(m, pid)) {
        let master = m.master.load(std::sync::atomic::Ordering::SeqCst);
        return Some(CallCtx { role: if master != 0 && pane == master { Role::Master } else { Role::Worker }, pane });
    }
    token_proved.then(|| CallCtx { role: Role::Master, pane: m.master.load(std::sync::atomic::Ordering::SeqCst) })
}

fn is_master(m: &Manager, pane: u32) -> bool {
    pane == m.master.load(std::sync::atomic::Ordering::SeqCst)
}

/// Whether a connection may drive the window: type into panes, start and end them, attach to it. `from`: the pane its process
/// descends from. A process of a pane is judged by where it runs, not by a token it holds: the master pane's is the window's own
/// home screen or the person's shell there, another pane's is refused. A process of no pane needs the token.
fn may_drive(m: &Manager, from: Option<u32>, authed: bool) -> Result<(), &'static str> {
    match from {
        Some(p) if is_master(m, p) => Ok(()),
        Some(_) => Err("a process of a pane other than the master may not drive the window"),
        None if authed => Ok(()),
        None => Err("say hello first (with the token)"),
    }
}

/// Accept connections on a thread; returns at once. No tools: every tool call is answered "not implemented".
pub fn serve(m: Arc<Manager>, listener: UnixListener) {
    serve_with(m, listener, Arc::new(NoTools))
}

/// [serve] with the tool layer that answers the `tool` op and the hook replies.
pub fn serve_with(m: Arc<Manager>, listener: UnixListener, tools: Arc<dyn ToolLayer>) {
    m.listener_fd.store(listener.as_raw_fd(), std::sync::atomic::Ordering::SeqCst);
    std::thread::spawn(move || loop {
        // frozen (the panes are being handed to another process): nothing is accepted here; connections wait in the socket's queue, which the
        // new owner of the listener reads
        if m.frozen() {
            std::thread::sleep(std::time::Duration::from_millis(10));
            continue;
        }
        let mut p = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, 100) } <= 0 {
            continue;
        }
        let Ok((conn, _)) = listener.accept() else { continue };
        if !peer_is_me(&conn) {
            continue;
        }
        let (m, tools) = (m.clone(), tools.clone());
        std::thread::spawn(move || client(m, tools, conn));
    });
}

fn client(m: Arc<Manager>, tools: Arc<dyn ToolLayer>, conn: UnixStream) {
    let token_free = m.cfg.token.is_none();
    let mut authed = token_free;
    let peer = peer_pid(&conn);
    // looked up once, as the connection comes in: a pid that ends and is used again must not change who this is
    let from = peer.and_then(|pid| pane_of_pid(&m, pid));
    let Ok(mut out) = conn.try_clone() else { return };
    for line in BufReader::new(conn).lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Envelope>(&line) {
            Err(e) => err(&Value::Null, code::BAD_REQUEST, e),
            Ok(env) => {
                if let Request::Attach { terminal } = &env.req {
                    if let Err(why) = may_drive(&m, from, authed) {
                        let _ = writeln!(out, "{}", err(&env.id, code::UNAUTHORIZED, why));
                        continue;
                    }
                    attach_session(&m, &env.id, terminal.as_deref(), &mut out);
                    return;
                }
                // frozen (the panes are being handed to another process): the request was not looked at; the client sends it again to the new owner
                let Some(_answering) = m.try_enter() else {
                    if writeln!(out, "{}", err(&env.id, ma_proto::code::HANDOFF, "the window is handing its panes to a daemon: send it again")).is_err() {
                        break;
                    }
                    continue;
                };
                handle(&m, &*tools, peer, from, &env.id, env.req, &mut authed)
            }
        };
        if writeln!(out, "{reply}").is_err() {
            break;
        }
    }
}

fn handle(m: &Arc<Manager>, tools: &dyn ToolLayer, peer: Option<u32>, from: Option<u32>, id: &Value, req: Request, authed: &mut bool) -> Value {
    match req {
        Request::Hello { proto, token, version } => {
            if proto != PROTO {
                let theirs = version.map_or(String::new(), |v| format!(" (v{v})"));
                return err(id, code::PROTO_MISMATCH, format!("server speaks proto {PROTO} (v{}), client {proto}{theirs}: quit the daemon (prefix q) and start again", daemon_version()));
            }
            // (a process of the master pane proves itself by where it runs: it is not given the token)
            if let Some(want) = m.cfg.token.as_ref().filter(|_| !from.is_some_and(|p| is_master(m, p))) {
                if token.as_deref() != Some(want.as_str()) {
                    return err(id, code::UNAUTHORIZED, "bad token");
                }
            }
            *authed = true;
            return ok(id, json!({"proto": PROTO, "version": daemon_version(), "pid": std::process::id(), "hook_settings": m.hook_settings()}));
        }
        Request::Hook { pane, event, payload } => {
            // a hook counts only from its own pane's process tree: not from another pane, nor from a process of no pane
            if from != Some(pane) {
                return err(id, code::UNAUTHORIZED, format!("hook of pane {pane} from a process that is not of that pane"));
            }
            return match m.pane(pane) {
                Ok(p) => {
                    // Codex's payload, told under the session id the window knows the pane by
                    let payload = match p.agent() {
                        ma_proto::AgentKind::Claude => payload,
                        ma_proto::AgentKind::Codex => ma_agent::codex::hook::normalize(&event, &payload, p.st.lock().unwrap().spec.session.as_deref()),
                    };
                    if event != tool::WAIT_EVENTS && event != tool::ACCOUNT_CHECK {
                        p.on_hook(&event, &payload);
                    }
                    let master = m.master.load(std::sync::atomic::Ordering::SeqCst);
                    let ctx = CallCtx { role: if master != 0 && pane == master { Role::Master } else { Role::Worker }, pane };
                    let mut answer = match tools.on_hook(&ctx, &event, &payload) {
                        Some(r) => json!({"reply": r}),
                        None => json!({}),
                    };
                    // (the master's claude is asked who it is signed in to: `/login` changes that in place)
                    if ctx.role == ma_proto::tool::Role::Master && matches!(event.as_str(), "SessionStart" | "UserPromptSubmit") {
                        answer["account"] = true.into();
                    }
                    ok(id, answer)
                }
                Err(e) => fail(id, e),
            };
        }
        // ancestry is the credential of these two: no hello, no token
        Request::Whoami {} => {
            return match caller(m, peer, *authed) {
                Some(c) => {
                    if let Ok(p) = m.pane(c.pane) {
                        p.mcp.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    ok(id, json!({"role": c.role, "pane": c.pane}))
                }
                None => err(id, code::UNAUTHORIZED, "this process does not descend from a pane of this window"),
            };
        }
        Request::Peer { args } => {
            let dir = m.cfg.sock.as_deref().and_then(Path::parent);
            if from.is_some() || !peer.zip(dir).is_some_and(|(pid, dir)| outside_panes(pid, dir)) {
                return err(id, code::UNAUTHORIZED, "a process of a pane may not speak between windows");
            }
            return match tools.peer(&args) {
                Some(v) => ok(id, v),
                None => err(id, code::BAD_REQUEST, "no window-to-window here"),
            };
        }
        Request::Tool { name, args } => {
            let Some(c) = caller(m, peer, *authed) else {
                return err(id, code::UNAUTHORIZED, "this process does not descend from a pane of this window");
            };
            let Some(def) = tool::def(&name) else {
                return err(id, code::UNKNOWN_TOOL, format!("no tool {name}"));
            };
            if !def.allows(c.role) {
                return err(id, code::FORBIDDEN, format!("{name} is not a tool of a {}", c.role.as_str()));
            }
            if !(args.is_object() || args.is_null()) {
                return err(id, code::BAD_REQUEST, "args must be a JSON object");
            }
            if let Ok(p) = m.pane(c.pane) {
                p.mcp.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            if c.role == Role::Master && peer.is_some_and(|pid| pane_of_pid(m, pid).is_some()) {
                // the account lives in the environment of claude itself (an alias sets it for claude only, not for this window)
                // (only of a process in a pane: a client that says the token is not claude)
                if let Some(v) = peer.and_then(|pid| crate::procenv::proc_env_var(pid, "CLAUDE_CONFIG_DIR")) {
                    *m.master_account.lock().unwrap() = Some(v.unwrap_or_default());
                }
            }
            let out = tools.call(&c, &name, &args);
            return ok(id, json!({"text": out.text, "is_error": out.is_error}));
        }
        _ => {}
    }
    if let Err(why) = may_drive(m, from, *authed) {
        return err(id, code::UNAUTHORIZED, why);
    }
    let r: Result<Value, ApiErr> = (|| match req {
        Request::Spawn(spec) => {
            let p = m.spawn(spec)?;
            let pid = p.st.lock().unwrap().pid;
            Ok(json!({"pane": p.id, "pid": pid}))
        }
        Request::Respawn { pane, argv, env, cwd } => {
            let p = m.respawn(pane, argv, env, cwd)?;
            let pid = p.st.lock().unwrap().pid;
            Ok(json!({"pane": p.id, "pid": pid}))
        }
        Request::State { pane } => Ok(m.pane(pane)?.state()),
        Request::List {} => Ok(json!({"panes": m.panes().iter().map(|p| p.state()).collect::<Vec<_>>()})),
        Request::Send { pane, msg_id, text, queue, force, buffered } => m.send(pane, msg_id, text, queue, force, buffered),
        Request::Hold { pane, text } => {
            m.pane(pane)?.hold(text);
            Ok(json!({}))
        }
        Request::Screen { pane, lines, scrollback } => Ok(json!({"rows": m.pane(pane)?.screen_text(lines, scrollback)})),
        Request::Kill { pane, remove, drop_hold } => {
            m.kill(pane, remove, drop_hold)?;
            Ok(json!({}))
        }
        Request::Layout { action, pane } => {
            let local = m.layout.lock().unwrap().as_ref().map(|f| f(&action, pane));
            match local {
                Some(r) => r.map_err(|e| ApiErr::new(code::BAD_REQUEST, e)),
                None => m.remote_layout(&action, pane).map_err(|e| ApiErr::new(code::BAD_REQUEST, e)),
            }
        }
        Request::Notify { pane, text, level } => {
            m.notify(pane, text, level);
            Ok(json!({}))
        }
        Request::Input { pane, data } => {
            let bytes = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()).map_err(|e| ApiErr::new(code::BAD_REQUEST, e.to_string()))?;
            m.pane(pane)?.user_input(&bytes);
            Ok(json!({}))
        }
        Request::Resize { pane, rows, cols } => {
            m.pane(pane)?.resize(rows.max(1), cols.max(1));
            Ok(json!({}))
        }
        Request::LayoutReply { rid, result, error } => {
            m.layout_reply(rid, match error {
                Some(e) => Err(e),
                None => Ok(result),
            });
            Ok(json!({}))
        }
        Request::Colors { colors } => {
            let c = serde_json::from_value(colors).map_err(|e| ApiErr::new(code::BAD_REQUEST, e.to_string()))?;
            *m.cfg.colors.write().unwrap() = c;
            Ok(json!({}))
        }
        Request::Update { action } => m.update_action(&action).map(|()| json!({})).map_err(|e| ApiErr::new(code::BAD_REQUEST, e)),
        Request::ResumeLast {} => m.resume_last().map_err(|e| ApiErr::new(code::BAD_REQUEST, e)),
        Request::Account { args } => m.account_action(&args).map_err(|e| ApiErr::new(code::BAD_REQUEST, e)),
        Request::Drain { on } => {
            m.draining.store(on, std::sync::atomic::Ordering::SeqCst);
            Ok(json!({}))
        }
        Request::Shutdown { restart } => {
            // a restart would lose the open account question: its pane would answer to nobody
            if restart && m.asking_account.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(ApiErr::new(code::BUSY, "answer the account question first"));
            }
            if restart {
                m.restart.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            m.broadcast(json!({"ev": "quit"})); // a window attached to this daemon ends with it, without an error
            m.shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(json!({}))
        }
        Request::Whoami {} | Request::Tool { .. } | Request::Peer { .. } => unreachable!(),
        Request::Hello { .. } | Request::Hook { .. } | Request::Attach { .. } => unreachable!(),
    })();
    match r {
        Ok(v) => ok(id, v),
        Err(e) => fail(id, e),
    }
}

fn fail(id: &Value, e: ApiErr) -> Value {
    err(id, e.code, e.msg)
}

/// The UI takes over this connection: the reply holds every pane's snapshot, then frames stream until it closes.
fn attach_session(m: &Arc<Manager>, id: &Value, terminal: Option<&str>, out: &mut UnixStream) {
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    // a window may connect while the daemon is still opening its master pane (the notes folder, the profile of a Codex master):
    // wait for it, so the reply names the master and carries its snapshot
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while m.master.load(std::sync::atomic::Ordering::SeqCst) == 0 && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let (tap, rx) = Tap::new(8192);
    if let Some(t) = terminal.and_then(crate::desktop::Terminal::known) {
        let _ = tap.terminal.set(t);
    }
    let panes: Vec<Value> = m
        .attach(tap.clone())
        .into_iter()
        .map(|(snap, state)| {
            let mut i = snap.info;
            i["snap"] = b64(&snap.ansi).into();
            i["state"] = state;
            i
        })
        .collect();
    let reply = ok(id, json!({"proto": PROTO, "panes": panes, "master": m.master.load(std::sync::atomic::Ordering::SeqCst), "ask_master": m.ask_master.load(std::sync::atomic::Ordering::SeqCst), "notes_refusal": m.notes_refusal.lock().unwrap().clone(), "update": m.update_status(), "items": serde_json::to_value(m.board_items()).unwrap_or_default()}));
    if writeln!(out, "{reply}").is_err() {
        m.detach(&tap);
        return;
    }
    loop {
        use crossbeam_channel::RecvTimeoutError;
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(frame) => {
                let line = match frame {
                    Frame::Out(pane, bytes) => json!({"ev": "out", "pane": pane, "b64": b64(&bytes)}),
                    Frame::Json(v) => v,
                };
                // "quit" is the last frame too: the daemon ends right behind it and waits for it to be written (daemon() in main.rs)
                if writeln!(out, "{line}").is_err() || line["ev"] == "bye" || line["ev"] == "quit" {
                    break;
                }
                tap.written.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if tap.overflow.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = writeln!(out, "{}", json!({"ev": "bye", "reason": "too slow: attach again"}));
            break;
        }
    }
    m.detach(&tap);
}
