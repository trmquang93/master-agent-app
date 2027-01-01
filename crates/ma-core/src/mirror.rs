//! The UI side of a daemon: attach over the control socket, mirror every pane (own emulator, fed by the stream), send keys and
//! resizes back. The UI code does not know the difference from in-process panes.
use crate::config::Config;
use crate::manager::{Manager, UiEvent};
use crate::pane::Pane;
use crate::tap::Remote;
use base64::Engine;
use crossbeam_channel::{unbounded, Sender};
use ma_proto::PROTO;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// Requests go out on their own connection, written by one thread, answers read and dropped by another.
struct Conn {
    tx: Sender<Value>,
    /// for the one request whose answer is wanted (the account box): a connection of its own
    sock: std::path::PathBuf,
    token: String,
}

impl Remote for Conn {
    fn account(&self, args: &Value) -> Result<Value, String> {
        let mut s = UnixStream::connect(&self.sock).map_err(|e| format!("cannot reach the daemon: {e}"))?;
        // (every saved command is asked; a switch closes workers first)
        let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(60)));
        let mut r = BufReader::new(s.try_clone().map_err(|e| e.to_string())?);
        hello(&mut s, &mut r, &self.token)?;
        writeln!(s, "{}", json!({"id": 0, "op": "account", "args": args})).map_err(|e| e.to_string())?;
        let mut line = String::new();
        r.read_line(&mut line).map_err(|e| format!("the daemon did not answer: {e}"))?;
        let mut v: Value = serde_json::from_str(&line).map_err(|e| format!("the daemon did not answer: {e}"))?;
        if v["ok"] != true {
            return Err(v["error"].as_str().unwrap_or("the daemon refused (an older daemon? restart everything: prefix R, then e)").to_string());
        }
        v.as_object_mut().map(|o| o.remove("ok"));
        Ok(v)
    }
    fn input(&self, pane: u32, bytes: &[u8]) {
        let _ = self.tx.send(json!({"id": 0, "op": "input", "pane": pane, "data": b64(bytes)}));
    }
    fn resize(&self, pane: u32, rows: u16, cols: u16) {
        let _ = self.tx.send(json!({"id": 0, "op": "resize", "pane": pane, "rows": rows, "cols": cols}));
    }
    fn respawn(&self, pane: u32, argv: Vec<String>) {
        let _ = self.tx.send(json!({"id": 0, "op": "respawn", "pane": pane, "argv": argv}));
    }
    fn shutdown(&self) {
        let _ = self.tx.send(json!({"id": 0, "op": "shutdown"}));
        // give the writer thread a moment to put it on the wire before the process ends
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    fn restart(&self) {
        let _ = self.tx.send(json!({"id": 0, "op": "shutdown", "restart": true}));
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    fn drain(&self, on: bool) {
        let _ = self.tx.send(json!({"id": 0, "op": "drain", "on": on}));
    }
    fn update(&self, action: &str) {
        let _ = self.tx.send(json!({"id": 0, "op": "update", "action": action}));
    }
    fn layout_reply(&self, rid: u64, r: Result<Value, String>) {
        let v = match r {
            Ok(result) => json!({"id": 0, "op": "layout_reply", "rid": rid, "result": result}),
            Err(e) => json!({"id": 0, "op": "layout_reply", "rid": rid, "error": e}),
        };
        let _ = self.tx.send(v);
    }
}

/// What to tell the user when the daemon was built from another version than this window (None: the same). The protocol is the same
/// (a different PROTO is refused at hello), so everything works; what the daemon runs is old (or new) code until it is restarted.
pub fn version_skew(daemon: Option<&str>, window: &str) -> Option<String> {
    match daemon {
        Some(d) if d == window => None,
        Some(d) => Some(format!("daemon is {d}, window is {window}: restart everything to update the daemon (prefix R, then e)")),
        None => Some(format!("daemon is older than 0.5.0 (it does not say), window is {window}: restart everything to update the daemon (prefix R, then e)")),
    }
}

/// The binary version of this window.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The hello reply's fields (the daemon's version, pid) when it accepted us.
fn hello(s: &mut UnixStream, r: &mut BufReader<UnixStream>, token: &str) -> Result<Value, String> {
    writeln!(s, "{}", json!({"id": 0, "op": "hello", "proto": PROTO, "token": token, "version": VERSION})).map_err(|e| e.to_string())?;
    let mut line = String::new();
    r.read_line(&mut line).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&line).map_err(|e| format!("bad hello reply: {e}"))?;
    if v["ok"] != true {
        return Err(format!("the daemon refused: {}", v["error"].as_str().unwrap_or("?")));
    }
    Ok(v)
}

pub struct Attached {
    pub manager: Arc<Manager>,
    pub master: u32,
    pub ask_master: bool,
    /// why the project notes were refused when the master opened (home folder or "/"), for the window to show: None when they were fine
    pub notes_refusal: Option<String>,
    /// the daemon's binary version from its hello (None: a daemon that does not report one)
    pub daemon_version: Option<String>,
}

fn make_pane(m: &Arc<Manager>, remote: &Arc<dyn Remote>, p: &Value) -> Arc<Pane> {
    let (rows, cols) = (p["rows"].as_u64().unwrap_or(24) as u16, p["cols"].as_u64().unwrap_or(80) as u16);
    let argv: Vec<String> = p["argv"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let pane = Pane::mirror(p["pane"].as_u64().unwrap_or(0) as u32, p["name"].as_str().unwrap_or("?"), argv, rows, cols, remote.clone(), m.cfg.clone(), m.event_sender());
    if let Some(s) = p["snap"].as_str() {
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(s) {
            pane.feed(&bytes);
        }
    }
    if p["state"].is_object() {
        pane.apply_state(&p["state"]);
    }
    pane
}

/// Connect, take over the screens, and keep them in sync on a thread. Errors are the text to show the user.
pub fn attach(sock: &Path, token: &str, cfg: Config) -> Result<Attached, String> {
    // 1. the request connection
    let mut rs = UnixStream::connect(sock).map_err(|e| format!("cannot reach the daemon at {}: {e}", sock.display()))?;
    let mut rr = BufReader::new(rs.try_clone().map_err(|e| e.to_string())?);
    let hello_reply = hello(&mut rs, &mut rr, token)?;
    let daemon_version = hello_reply["version"].as_str().map(String::from);
    let (tx, rx) = unbounded::<Value>();
    std::thread::spawn(move || {
        while let Ok(v) = rx.recv() {
            if writeln!(rs, "{v}").is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        let mut line = String::new();
        while rr.read_line(&mut line).map_or(false, |n| n > 0) {
            line.clear();
        }
    });
    // the terminal the window is in: the daemon answers the panes' colour queries with its colours
    if !cfg.colors.read().unwrap().is_empty() {
        let _ = tx.send(json!({"id": 0, "op": "colors", "colors": serde_json::to_value(&*cfg.colors.read().unwrap()).unwrap_or_default()}));
    }
    let remote: Arc<dyn Remote> = Arc::new(Conn { tx, sock: sock.to_path_buf(), token: token.to_string() });
    let m = Manager::new_mirror(cfg, remote.clone());
    // 2. the stream connection: its first reply carries the snapshots
    let mut ss = UnixStream::connect(sock).map_err(|e| e.to_string())?;
    let mut sr = BufReader::new(ss.try_clone().map_err(|e| e.to_string())?);
    hello(&mut ss, &mut sr, token)?;
    writeln!(ss, "{}", json!({"id": 1, "op": "attach", "terminal": crate::desktop::Terminal::from_env().map(|t| t.name())})).map_err(|e| e.to_string())?;
    let mut line = String::new();
    sr.read_line(&mut line).map_err(|e| e.to_string())?;
    let reply: Value = serde_json::from_str(&line).map_err(|e| format!("bad attach reply: {e}"))?;
    if reply["ok"] != true {
        return Err(format!("attach refused: {}", reply["error"].as_str().unwrap_or("?")));
    }
    for p in reply["panes"].as_array().cloned().unwrap_or_default() {
        let pane = make_pane(&m, &remote, &p);
        m.mirror_add(pane);
    }
    if reply["update"].is_object() {
        m.mirror_update(reply["update"].clone());
    }
    if let Ok(items) = serde_json::from_value::<ma_proto::BoardItems>(reply["items"].clone()) {
        m.mirror_items(items);
    }
    let master = reply["master"].as_u64().unwrap_or(0) as u32;
    let ask_master = reply["ask_master"].as_bool().unwrap_or(false);
    let notes_refusal = reply["notes_refusal"].as_str().filter(|s| !s.is_empty()).map(String::from);
    let m2 = m.clone();
    std::thread::spawn(move || {
        let tx = m2.event_sender();
        let mut why = "the daemon ended or the connection dropped".to_string();
        let mut line = String::new();
        loop {
            line.clear();
            if !sr.read_line(&mut line).map_or(false, |n| n > 0) {
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            let id = v["pane"].as_u64().unwrap_or(0) as u32;
            match v["ev"].as_str().unwrap_or("") {
                "out" => {
                    if let (Ok(p), Some(s)) = (m2.pane(id), v["b64"].as_str()) {
                        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(s) {
                            p.feed(&bytes);
                        }
                    }
                }
                "added" => {
                    let pane = make_pane(&m2, &remote, &v);
                    m2.mirror_add(pane);
                }
                "removed" => m2.mirror_remove(id),
                "exit" => {
                    let _ = tx.try_send(UiEvent::Exit(id));
                }
                "reset" => {
                    if let Ok(p) = m2.pane(id) {
                        p.reset_screen(v["rows"].as_u64().unwrap_or(24) as u16, v["cols"].as_u64().unwrap_or(80) as u16);
                    }
                }
                "state" => {
                    for st in v["panes"].as_array().into_iter().flatten() {
                        if let Ok(p) = m2.pane(st["pane"].as_u64().unwrap_or(0) as u32) {
                            p.apply_state(st);
                        }
                    }
                }
                "notify" => {
                    let _ = tx.try_send(UiEvent::Notify { pane: v["pane"].as_u64().map(|x| x as u32), text: v["text"].as_str().unwrap_or("").into(), level: v["level"].as_str().unwrap_or("").into() });
                }
                "update" => m2.mirror_update(v.clone()),
                "items" => {
                    if let Ok(items) = serde_json::from_value::<ma_proto::BoardItems>(v.clone()) {
                        m2.mirror_items(items);
                    }
                }
                "alert" => {
                    // off this thread: the panes' output does not wait for the UI
                    let (m3, remote, v) = (m2.clone(), remote.clone(), v.clone());
                    std::thread::spawn(move || {
                        let t = |k: &str| v[k].as_str().unwrap_or("");
                        if m3.alert_here(t("title"), t("body"), v["until"].as_u64().unwrap_or(0)) {
                            remote.layout_reply(v["rid"].as_u64().unwrap_or(0), Ok(json!({})));
                        }
                    });
                }
                "layout" => {
                    let rid = v["rid"].as_u64().unwrap_or(0);
                    let r = match m2.layout.lock().unwrap().as_ref() {
                        Some(f) => f(v["action"].as_str().unwrap_or(""), v["pane"].as_u64().map(|x| x as u32)),
                        None => Err("the UI is not ready".to_string()),
                    };
                    remote.layout_reply(rid, r);
                }
                "quit" => {
                    // the daemon was told to end (the home screen's Quit): the window ends with it, it is not a lost connection
                    m2.shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
                    return;
                }
                "bye" => {
                    why = v["reason"].as_str().unwrap_or("detached by the daemon").to_string();
                    break;
                }
                _ => {}
            }
        }
        let _ = tx.send(UiEvent::Detached(why));
    });
    Ok(Attached { manager: m, master, ask_master, notes_refusal, daemon_version })
}

#[cfg(test)]
mod tests {
    use super::version_skew;

    #[test]
    fn a_daemon_of_another_version_is_named_plainly_and_the_same_version_says_nothing() {
        assert_eq!(version_skew(Some("0.5.1"), "0.5.1"), None);
        assert_eq!(
            version_skew(Some("0.5.0"), "0.5.1").as_deref(),
            Some("daemon is 0.5.0, window is 0.5.1: restart everything to update the daemon (prefix R, then e)")
        );
        assert!(version_skew(None, "0.5.1").unwrap().starts_with("daemon is older than 0.5.0"));
    }
}
