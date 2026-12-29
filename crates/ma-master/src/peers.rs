//! The masters of the user's other windows on this Mac: the tool `masters` and the windows' side of `op: peer` (docs/masters.md).
//!
//! Every window (and the daemon) listens on a socket in one folder, so listing is asking each of them. A message is not taken from who
//! brings it: the sender's window pokes (`from`, `msg`), and the receiver fetches the words from the socket of `from`. So only what a window's
//! own master tool put in its outbox arrives, with the folder and focus that window says itself.
use crate::events::{excerpt, EventsLayer};
use crate::worker_notes::WorkerNotes;
use ma_core::{server, Manager};
use ma_proto::tool::{CallCtx, Role, ToolLayer, ToolOut};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const TOOLS: &[&str] = &["masters"];
/// The event a message arrives as: `PEER_MESSAGE from folder focus text`.
pub const TAG: &str = "PEER_MESSAGE";
/// A message is short.
pub const MAX_CHARS: usize = 500;
/// Messages a window takes in `PERIOD`: two masters that answer each other for ever stop here.
pub const PER_PERIOD: usize = 10;
const PERIOD: Duration = Duration::from_secs(600);
/// Another window has this long to answer.
const ANSWER: Duration = Duration::from_secs(3);
/// The most of an answer that is read.
const MAX_REPLY: u64 = 64 * 1024;
const NAME_CHARS: usize = 200;

/// Why another window gave no answer.
enum No {
    /// nothing listens: a socket file left behind
    Gone,
    Silent,
    /// it runs a version without this
    Old,
    Said(String),
}

struct Inner {
    m: Arc<Manager>,
    notes: Arc<dyn WorkerNotes>,
    events: EventsLayer,
    /// messages on their way, by id: (the window they are for, the words)
    outbox: Mutex<HashMap<String, (String, String)>>,
    /// when the messages of the last `PERIOD` came
    heard: Mutex<VecDeque<Instant>>,
    sent: AtomicU64,
}

#[derive(Clone)]
pub struct PeersLayer(Arc<Inner>);

/// One field of a line: redacted, no tabs, newlines or control characters.
fn shown(v: &Value) -> String {
    excerpt(v.as_str().unwrap_or(""), NAME_CHARS)
}

fn pane_state(s: &Value) -> &'static str {
    if s["proc"] != json!("alive") {
        "dead"
    } else if s["title"] == json!(ma_core::HOME_TITLE) {
        "no claude"
    } else {
        match s["ui"].as_str() {
            Some("idle") => "idle",
            Some("busy") => "busy",
            Some("starting") => "starting",
            _ => "waiting for the user",
        }
    }
}

impl PeersLayer {
    pub fn new(m: Arc<Manager>, notes: Arc<dyn WorkerNotes>, events: EventsLayer) -> PeersLayer {
        PeersLayer(Arc::new(Inner { m, notes, events, outbox: Default::default(), heard: Default::default(), sent: AtomicU64::new(0) }))
    }

    /// This window: the folder of the sockets and its socket's name in it.
    fn here(&self) -> Option<(PathBuf, String)> {
        let sock = self.0.m.cfg.sock.as_ref()?;
        Some((sock.parent()?.to_path_buf(), sock.file_stem()?.to_str()?.to_string()))
    }

    /// The other windows' ids.
    fn others(&self) -> Vec<String> {
        let Some((dir, me)) = self.here() else { return vec![] };
        let mut ids: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.strip_suffix(".sock").map(String::from))
            .filter(|id| *id != me && id != "hub")
            .collect();
        ids.sort();
        ids
    }

    fn ask(&self, id: &str, args: Value) -> Result<Value, No> {
        let Some((dir, me)) = self.here() else { return Err(No::Gone) };
        // an id is a file name in the folder, never a path
        if id.is_empty() || id == me || id == "hub" || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(No::Gone);
        }
        let mut s = UnixStream::connect(dir.join(format!("{id}.sock"))).map_err(|_| No::Gone)?;
        if !server::peer_is_me(&s) {
            return Err(No::Gone);
        }
        let _ = s.set_read_timeout(Some(ANSWER));
        let _ = s.set_write_timeout(Some(ANSWER));
        writeln!(s, "{}", json!({"id": 1, "op": "peer", "args": args})).map_err(|_| No::Silent)?;
        let mut line = String::new();
        BufReader::new((&s).take(MAX_REPLY)).read_line(&mut line).map_err(|_| No::Silent)?;
        let v: Value = serde_json::from_str(&line).map_err(|_| No::Silent)?;
        // who answered (asked after the answer: after a handoff it is the daemon): a pane's process that listens in the folder is no window
        if !server::peer_pid(&s).is_some_and(|pid| server::outside_panes(pid, &dir)) {
            return Err(No::Gone);
        }
        match (v["ok"].as_bool(), v["code"].as_str()) {
            (Some(true), _) => match v["refused"].as_str() {
                Some(why) => Err(No::Said(excerpt(why, NAME_CHARS))),
                None => Ok(v),
            },
            (_, Some(ma_proto::code::BAD_REQUEST)) => Err(No::Old),
            _ => Err(No::Silent),
        }
    }

    fn master_state(&self) -> (u32, &'static str, String) {
        let master = self.0.m.master.load(Ordering::SeqCst);
        match self.0.m.pane(master) {
            Ok(p) => (master, pane_state(&p.state()), p.launch().0.display().to_string()),
            Err(_) => (master, "no claude", String::new()),
        }
    }

    /// The title of the focus the master holds; empty: none. Reading makes no notes folder.
    fn focus(&self, master: u32) -> String {
        let root = self.0.notes.root();
        if !root.is_dir() {
            return String::new();
        }
        let Ok(id) = self.0.notes.my_focus(&CallCtx { role: Role::Master, pane: master }) else { return String::new() };
        let file = std::fs::read_to_string(root.join("focus").join(&id).join("focus.json")).ok();
        file.and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v["title"].as_str().map(String::from)).unwrap_or(id)
    }

    /// What this window tells another.
    fn info(&self) -> Value {
        let (master, state, folder) = self.master_state();
        let workers: Vec<Value> = self.0.m.panes().iter().filter(|p| p.id != master).map(|p| json!({"name": p.name, "state": pane_state(&p.state())})).collect();
        json!({"folder": folder, "focus": self.focus(master), "state": state, "workers": workers})
    }

    /// Another window has words for this one: fetch them from it and tell the master.
    fn poke(&self, from: &str, msg: &str) -> Result<Value, String> {
        let (master, state, folder) = self.master_state();
        if matches!(state, "dead" | "no claude") {
            return Err("no claude runs in that window's master pane".into());
        }
        let Some((_, me)) = self.here() else { return Err("that window has no socket".into()) };
        // held while the words are fetched: two pokes never share the last place
        let mut heard = self.0.heard.lock().unwrap();
        heard.retain(|t| t.elapsed() < PERIOD);
        if heard.len() >= PER_PERIOD {
            return Err(format!("that window took {PER_PERIOD} messages in the last {} minutes: wait", PERIOD.as_secs() / 60));
        }
        let got = self.ask(from, json!({"what": "fetch", "msg": msg, "to": me})).map_err(|_| "the sending window did not confirm the message")?;
        let text = excerpt(got["text"].as_str().unwrap_or(""), MAX_CHARS);
        if text.is_empty() {
            return Err("an empty message".into());
        }
        heard.push_back(Instant::now());
        self.0.events.push(TAG, &[from.to_string(), shown(&got["folder"]), shown(&got["focus"]), text]);
        Ok(json!({"folder": folder, "master": master}))
    }

    fn list(&self) -> String {
        let mut out = vec![];
        let mut old = 0;
        for id in self.others() {
            match self.ask(&id, json!({"what": "info"})) {
                Ok(v) => {
                    out.push(format!("MASTER\t{id}\t{}\t{}\tfocus: {}", shown(&v["folder"]), shown(&v["state"]), shown(&v["focus"])));
                    for w in v["workers"].as_array().into_iter().flatten() {
                        out.push(format!("WORKER\t{id}\t{}\t{}", shown(&w["name"]), shown(&w["state"])));
                    }
                }
                Err(No::Silent) => out.push(format!("SILENT\t{id}\tdid not answer")),
                Err(No::Old) => old += 1,
                Err(No::Gone | No::Said(_)) => {}
            }
        }
        if out.is_empty() {
            out.push("NONE\tno other master-agent window answers on this Mac".into());
        }
        if old > 0 {
            out.push(format!("OLD\t{old} window(s) run a version without this: they show up after a restart"));
        }
        out.join("\n")
    }

    fn send(&self, to: &str, text: &str) -> Result<String, String> {
        let text = text.trim();
        let n = text.chars().count();
        if n == 0 || n > MAX_CHARS {
            return Err(format!("text must be 1 to {MAX_CHARS} characters, this is {n}"));
        }
        let Some((_, me)) = self.here() else { return Err("this window has no socket".into()) };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let msg = format!("{now:x}-{}", self.0.sent.fetch_add(1, Ordering::SeqCst));
        self.0.outbox.lock().unwrap().insert(msg.clone(), (to.to_string(), excerpt(text, MAX_CHARS)));
        let r = self.ask(to, json!({"what": "poke", "from": me, "msg": msg}));
        self.0.outbox.lock().unwrap().remove(&msg);
        match r {
            Ok(v) => Ok(format!("SENT\t{to}\t{}", shown(&v["folder"]))),
            Err(No::Gone) => Err(format!("no window {to:?}: masters (action=list) gives the ids")),
            Err(No::Silent) => Err(format!("window {to} did not answer: it may or may not have the message")),
            Err(No::Old) => Err(format!("window {to} runs a version without this: the user restarts it first")),
            Err(No::Said(why)) => Err(format!("not sent: {why}")),
        }
    }
}

impl ToolLayer for PeersLayer {
    fn call(&self, _: &CallCtx, _: &str, args: &Value) -> ToolOut {
        let s = |k: &str| args[k].as_str().unwrap_or("");
        match s("action") {
            "list" => ToolOut::ok(self.list()),
            "send" => self.send(s("to"), s("text")).map_or_else(ToolOut::err, ToolOut::ok),
            _ => ToolOut::err("action must be list or send"),
        }
    }

    fn peer(&self, args: &Value) -> Option<Value> {
        let s = |k: &str| args[k].as_str().unwrap_or("");
        let r = match s("what") {
            "info" => Ok(self.info()),
            "poke" => self.poke(s("from"), s("msg")),
            "fetch" => {
                let mut outbox = self.0.outbox.lock().unwrap();
                // once, and only to the window it was written for
                match outbox.get(s("msg")).is_some_and(|m| m.0 == s("to")).then(|| outbox.remove(s("msg"))).flatten() {
                    Some((_, text)) => {
                        drop(outbox);
                        let (master, _, folder) = self.master_state();
                        Ok(json!({"text": text, "folder": folder, "focus": self.focus(master)}))
                    }
                    None => Err("no such message".into()),
                }
            }
            _ => return None,
        };
        Some(r.unwrap_or_else(|why: String| json!({"refused": why})))
    }
}
