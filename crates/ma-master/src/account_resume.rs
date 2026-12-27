//! Native resume across accounts. The window asks once, in a pane only the user answers, whether the master and the unfinished workers go
//! on with their own conversations on the other account. Yes: their session files (nothing else) are copied there and claude forks each one.
//! No, or anything that cannot be resumed: the reference-file way of account.rs, as if nothing had been asked.
use crate::account::{Line, Old};
use crate::cloud_tools::is_cloud;
use crate::worker::{Inner, WorkerLayer};
use crate::worker_files::*;
use crate::worker_restore::WorkerSnap;
use crate::worker_transcript::{new_records, user_text};
use ma_core::account::{Seen, Who};
use ma_core::detect::{self, COPY_TITLE_START, OWNER_TITLE, RESUME_TITLE};
use ma_proto::tool::{CallCtx, Role};
use ma_proto::SpawnReq;
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The question, for the program of the pane that asks it (`master-agent ask-resume`).
pub const QUESTION_ENV: &str = "MASTER_AGENT_QUESTION";
/// That program's exit status for "Yes". Anything else (No, a killed pane) is no.
pub const YES_EXIT: i32 = 10;

/// The only text typed for the user into a resumed session whose turn was cut.
const CONTINUE: &str = "The user switched Claude accounts and this session was resumed on the other one. Background tasks of the old process are gone: check the state of your files and jobs, then continue your task where it stopped; do not redo steps that are already finished.";

/// The same conversation going on under a new session id.
pub struct Fork {
    pub from: String,
    pub to: String,
}

impl Fork {
    /// claude's arguments for it.
    pub fn args(&self) -> [String; 5] {
        ["--resume".into(), self.from.clone(), "--fork-session".into(), "--session-id".into(), self.to.clone()]
    }
}

/// The master runs on another account: what that is about.
pub struct Move {
    pub who: Who,
    /// its CLAUDE_CONFIG_DIR ("" the default, ~/.claude): where the sessions are copied to
    pub account: String,
    /// what the question calls it (a saved command's name), and its email ("" not known; shown masked, never written down)
    pub label: String,
    pub email: String,
    /// the master conversation that is left behind unless resumed (None: claude keeps it itself, /login)
    pub left: Option<Seen>,
    /// workers a saved state was about to bring back (their panes are gone)
    pub saved: Vec<WorkerSnap>,
}

/// What a yes would resume, with the tokens each reads again.
pub struct Plan {
    pub master: Option<u64>,
    pub workers: Vec<(String, u64)>,
}

/// Open the master again: with its conversation (a fork), or fresh.
pub type OpenMaster = Box<dyn Fn(Option<&Fork>) -> Result<(), String> + Send>;
/// Takes the lines of an ACCOUNT message; true: the master is about to be opened again, so it waits for the new claude.
pub type Said = Box<dyn Fn(Vec<Line>, bool) + Send>;

/// What claude reads again when it resumes this transcript: the size of its last request and answer. (claude writes its own words, such
/// as "You've hit your limit", as an answer of no tokens: the request before it says the size.)
pub fn tokens(transcript: &Path) -> u64 {
    let (records, _) = new_records(Some(transcript), 0);
    let answers = records.iter().rev().filter(|(_, r)| r["type"] == "assistant" && r["isSidechain"] != true);
    let size = |r: &Value| -> u64 {
        ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens"].iter().filter_map(|k| r["message"]["usage"][*k].as_u64()).sum()
    };
    answers.map(|(_, r)| size(r)).find(|n| *n > 0).unwrap_or(0)
}

/// A copy that is private and never goes over a file that says something else.
fn copy_private(from: &Path, to: &Path) -> std::io::Result<()> {
    let bytes = std::fs::read(from)?;
    match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(to) {
        Ok(mut f) => f.write_all(&bytes),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && std::fs::read(to)? == bytes => Ok(()),
        Err(e) => Err(e),
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        // (a link is not followed: only this session's own files leave the account's folder)
        match e.file_type()? {
            t if t.is_dir() => copy_tree(&e.path(), &to.join(e.file_name()))?,
            t if t.is_file() => copy_private(&e.path(), &to.join(e.file_name()))?,
            _ => {}
        }
    }
    Ok(())
}

/// The files of one session, `<sid>.jsonl` and `<sid>/`, into the same project folder under `config_dir`. Nothing else is read.
pub fn copy_session(transcript: &Path, config_dir: &Path) -> std::io::Result<()> {
    let (Some(from), Some(sid)) = (transcript.parent(), transcript.file_stem()) else { return Err(std::io::ErrorKind::InvalidInput.into()) };
    let Some(slug) = from.file_name() else { return Err(std::io::ErrorKind::InvalidInput.into()) };
    let to = config_dir.join("projects").join(slug);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&to)?;
    // (the same folder under another sign-in: nothing to copy)
    if std::fs::canonicalize(from)? == std::fs::canonicalize(&to)? {
        return Ok(());
    }
    if from.join(sid).is_dir() {
        copy_tree(&from.join(sid), &to.join(sid))?;
    }
    let mut name = sid.to_os_string();
    name.push(".jsonl");
    copy_private(transcript, &to.join(name))
}

fn thousands(n: u64) -> String {
    format!("{}k", n.div_ceil(1000))
}

/// `q•••@example.com`.
pub fn masked(email: &str) -> String {
    match email.split_once('@') {
        Some((name, domain)) => format!("{}•••@{domain}", name.chars().take(1).collect::<String>()),
        None => String::new(),
    }
}

fn question(mv: &Move, plan: &Plan) -> String {
    let who = masked(&mv.email);
    let account = match (mv.label.is_empty(), who.is_empty()) {
        (true, true) => "the one claude is signed in to now".to_string(),
        (true, false) => who,
        (false, true) => mv.label.clone(),
        (false, false) => format!("{} ({who})", mv.label),
    };
    let master = plan.master.map(|t| ("master".to_string(), t));
    let each: Vec<(String, u64)> = master.into_iter().chain(plan.workers.iter().cloned()).collect();
    let total = each.iter().map(|x| x.1).sum();
    let parts: Vec<String> = each.iter().map(|(n, t)| format!("{n} {}", thousands(*t))).collect();
    let parts = parts.chunks(3).map(|c| format!("   {}", c.join(", "))).collect::<Vec<_>>().join("\n");
    format!(
        " {RESUME_TITLE}\n\n Account: {account}\n These conversations, with the files they read, will be\n shared with that account.\n \
         About {} tokens are read again:\n{parts}",
        thousands(total)
    )
}

impl Inner {
    fn config_dir(&self, account: &str) -> PathBuf {
        if account.is_empty() {
            self.home().join(".claude")
        } else {
            PathBuf::from(account)
        }
    }

    fn master_transcript(&self, left: &Seen) -> Option<PathBuf> {
        Some(PathBuf::from(&left.transcript)).filter(|p| p.is_file()).or_else(|| find_transcript(&self.home(), "", &left.sid))
    }

    /// The unfinished ones that have a conversation claude can go on with here (a cloud session stays where it is).
    fn resumable(&self, o: &Old) -> Option<(PathBuf, u64)> {
        if o.state == "done" || is_cloud(&o.meta) {
            return None;
        }
        let t = self.transcript(&o.meta)?;
        let n = tokens(&t);
        (n > 0).then_some((t, n))
    }

    fn resume_plan(&self, mv: &Move) -> Option<Plan> {
        self.cfg.mcp_exe.as_ref()?;
        let master = mv.left.as_ref().filter(|l| !l.sid.is_empty()).and_then(|l| self.master_transcript(l)).map(|t| tokens(&t)).filter(|n| *n > 0);
        let workers: Vec<(String, u64)> = self.old_workers(&mv.who, &mv.saved).iter().filter_map(|o| self.resumable(o).map(|r| (o.name.clone(), r.1))).collect();
        (master.is_some() || !workers.is_empty()).then_some(Plan { master, workers })
    }

    /// The question, in `pane` (the master's, whose claude ends) or in a pane of its own. None: the window is ending.
    fn ask(&self, text: String, pane: Option<u32>) -> Option<bool> {
        let exe = self.cfg.mcp_exe.as_ref()?.display().to_string();
        let argv = vec![exe, "ask-resume".to_string()];
        let id = match pane {
            Some(id) => {
                let mut env = self.m.pane(id).ok()?.env();
                env.insert(QUESTION_ENV.into(), text);
                self.m.respawn(id, argv, Some(env), None).map(|_| id)
            }
            None => {
                let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
                env.insert(QUESTION_ENV.into(), text);
                let cwd = std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default();
                self.m.spawn(SpawnReq { name: "account".into(), argv, cwd, env, ..SpawnReq::default() }).map(|p| p.id)
            }
        };
        let id = match id {
            Ok(id) => id,
            Err(e) => {
                self.m.notify(None, format!("another account: the question could not be asked, nothing is resumed: {}", e.msg), "error".into());
                return Some(false);
            }
        };
        self.m.notify(Some(id), "Another account: answer whether to resume the sessions there.".into(), "report".into());
        let yes = loop {
            if self.m.shutdown.load(Ordering::SeqCst) {
                return None;
            }
            let Ok(p) = self.m.pane(id) else { break false };
            let s = p.state();
            if s["proc"] != "alive" {
                break s["exit_status"] == json!(YES_EXIT);
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        if pane.is_none() {
            let _ = self.m.kill(id, true, true);
        }
        Some(yes)
    }

    /// Answer claude's two questions about a session of another account, for a pane this window resumed on the user's yes, until claude is
    /// at its prompt. Nothing is typed into it before, one key at a time, and Enter only once the wanted line is highlighted: the first
    /// question starts on "Exit Claude Code", the second on "Go Back". Nothing else is answered: the folder-trust question stays the
    /// user's. The session id claude ended on.
    fn answer_claude(&self, pane: u32) -> Result<String, String> {
        let wait = Duration::from_secs(std::env::var("MASTER_AGENT_RESUME_WAIT_S").ok().and_then(|v| v.parse().ok()).unwrap_or(120));
        let mut end = Instant::now() + wait;
        let mut entered: Option<(String, Instant)> = None;
        let mut idle_since: Option<Instant> = None;
        loop {
            if self.m.shutdown.load(Ordering::SeqCst) {
                return Err("the window is ending".into());
            }
            let p = self.m.pane(pane).map_err(|e| e.msg)?;
            let s = p.state();
            let last = || p.screen_text(12, false).into_iter().rev().map(|l| l.trim().to_string()).find(|l| !l.is_empty()).unwrap_or_default();
            if s["proc"] != "alive" || s["title"] == json!(ma_core::HOME_TITLE) {
                return Err(format!("claude ended: {}", last()));
            }
            let sid = s["session_id"].as_str().unwrap_or("");
            let mut at_prompt = false;
            if s["ui"] == "trust" {
                end = Instant::now() + wait;
            } else if let Some(ask) = p.ask() {
                let want = if ask.title == OWNER_TITLE {
                    Some("Copy to ")
                } else {
                    ask.title.starts_with(COPY_TITLE_START).then_some("Continue")
                };
                let to = want.and_then(|w| ask.options.iter().position(|o| o.text.starts_with(w)));
                let fresh = entered.as_ref().is_none_or(|(id, at)| *id != ask.id || at.elapsed() > Duration::from_secs(5));
                if let (Some(to), Some(at), true) = (to, ask.options.iter().position(|o| o.cursor), fresh) {
                    let key = match to.cmp(&at) {
                        std::cmp::Ordering::Greater => "Down",
                        std::cmp::Ordering::Less => "Up",
                        std::cmp::Ordering::Equal => "Enter",
                    };
                    // (refused while the question is still being drawn: the next look tries again)
                    if p.send_keys_seen(Some(&ask.id), &[key.to_string()]).is_ok() && key == "Enter" {
                        entered = Some((ask.id.clone(), Instant::now()));
                    }
                }
            } else {
                at_prompt = !sid.is_empty() && s["ui"] == "idle" && detect::input_box_shown(&p.screen_text(200, false));
            }
            // (the history is drawn before the question is: the prompt has to stay)
            idle_since = at_prompt.then(|| idle_since.unwrap_or_else(Instant::now));
            if idle_since.is_some_and(|t| t.elapsed() >= PROMPT_STAYS) {
                return Ok(sid.to_string());
            }
            if Instant::now() > end {
                return Err(format!("it did not reach its prompt: {}", last()));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// How long the input box of a resumed claude has to stay before it counts.
const PROMPT_STAYS: Duration = Duration::from_millis(1500);

/// One worker forked into a pane under the new account.
struct Resumed {
    name: String,
    fork: Fork,
    pane: u32,
    focus: String,
    /// meta.json's words before
    before: Value,
}

impl Inner {
    /// The old pane is closed first (it must not go on by itself, and its transcript is then final), then its session is copied.
    fn fork_worker(self: &Arc<Self>, ctx: &CallCtx, mv: &Move, o: &Old) -> Result<Resumed, String> {
        let (transcript, _) = self.resumable(o).ok_or("no conversation")?;
        let _lock = self.worker_lock(&o.name).map_err(|e| e.0)?;
        let d = self.dir(&o.name).map_err(|e| e.0)?;
        self.kill_pane(&o.meta);
        copy_session(&transcript, &self.config_dir(&mv.account)).map_err(|e| format!("its session files were not copied: {e}"))?;
        let fork = Fork { from: o.meta["session_id"].as_str().unwrap_or("").to_string(), to: uuid4() };
        let meta = update_meta(
            &d,
            &[("session_id", json!(fork.to)), ("fork_of", json!(fork.from)), ("account", json!(mv.account)), ("who", mv.who.json()), ("stopped", json!(false)), ("buffered", json!(false))],
        )
        .map_err(|e| e.0)?;
        self.notes.rename_session(&fork.from, &fork.to);
        let r = Resumed { name: o.name.clone(), pane: 0, focus: o.meta["focus"].as_str().unwrap_or("-").to_string(), before: o.meta.clone(), fork };
        let started = self.spawn(ctx, &meta, true, &mv.account).and_then(|pane| {
            let sock = self.m.cfg.sock.as_ref().map(|s| s.display().to_string()).unwrap_or_default();
            update_meta(&d, &[("pane", json!(pane)), ("sock", json!(sock))]).map(|_| pane)
        });
        match started {
            Ok(pane) => Ok(Resumed { pane, ..r }),
            Err(e) => {
                self.unfork(&r);
                Err(e.0)
            }
        }
    }

    /// claude is on another id than the record names: every record follows it (else a later resume opens the stale copy).
    fn follow(&self, r: &mut Resumed, sid: &str) {
        let Ok(d) = self.dir(&r.name) else { return };
        if sid.is_empty() || sid == r.fork.to {
            return;
        }
        let _ = update_meta(&d, &[("session_id", json!(sid))]);
        self.notes.rename_session(&r.fork.to, sid);
        r.fork.to = sid.to_string();
    }

    /// The resumed worker at its prompt: the records name its final id, it is told to go on, and reading starts from there.
    fn go_on(&self, r: &mut Resumed) -> Result<(), String> {
        let sid = self.answer_claude(r.pane)?;
        self.follow(r, &sid);
        if let Err(e) = self.m.send(r.pane, None, CONTINUE.into(), false, false, false) {
            self.m.notify(Some(r.pane), format!("worker {} is resumed; it was not told to go on: {}", r.name, e.msg), "error".into());
            return Ok(());
        }
        let sid = self.m.pane(r.pane).ok().and_then(|p| p.state()["session_id"].as_str().map(String::from)).unwrap_or_default();
        self.follow(r, &sid);
        // the fork's transcript holds the whole history: what the master reads and waits for starts at this message
        let Ok(d) = self.dir(&r.name) else { return Ok(()) };
        let Some(meta) = load_json(&meta_path(&d)).ok().flatten() else { return Ok(()) };
        let (records, _) = new_records(self.transcript(&meta).as_deref(), 0);
        if let Some((at, _)) = records.iter().rev().find(|(_, x)| user_text(x).is_some_and(|t| t == CONTINUE)) {
            let _ = update_meta(&d, &[("read_off", json!(at)), ("wait_off", json!(at))]);
        }
        Ok(())
    }

    /// The worker's record as it was: the reference-file way takes it from here.
    fn unfork(&self, r: &Resumed) {
        let Ok(d) = self.dir(&r.name) else { return };
        let b = &r.before;
        let _ = update_meta(&d, &[("session_id", b["session_id"].clone()), ("fork_of", Value::Null), ("account", b["account"].clone()), ("who", b["who"].clone())]);
        self.notes.rename_session(&r.fork.to, b["session_id"].as_str().unwrap_or(""));
    }

    fn lines_of(&self, mv: &Move, left: Option<&Seen>, saved: &[WorkerSnap]) -> Vec<Line> {
        self.account_switch(&mv.who, left, saved).unwrap_or_else(|e| {
            self.m.notify(None, format!("another account: the old work is not resumed, but {}", e.0), "error".into());
            vec![]
        })
    }

    fn open(&self, open: &Option<OpenMaster>, fork: Option<&Fork>) {
        if let Some(Err(e)) = open.as_ref().map(|f| f(fork)) {
            self.m.notify(None, format!("the master did not start again: {e}"), "error".into());
        }
    }

    /// The window expects the new account from here on: no hook of a resumed session reports it as news.
    fn expect(&self, mv: &Move) {
        let mut seen = self.m.master_seen.lock().unwrap();
        if seen.as_ref().is_none_or(|s| s.who != mv.who) {
            *seen = Some(Seen { who: mv.who.clone(), ..Default::default() });
        }
        *self.m.master_account.lock().unwrap() = Some(mv.account.clone());
    }

    /// The user's yes: fork what can be, close the rest with reference files, then see each resumed one to its prompt.
    fn resume_all(self: &Arc<Self>, mv: Move, plan: Plan, open: Option<OpenMaster>, said: Said) {
        let ctx = CallCtx { role: Role::Master, pane: self.m.master.load(Ordering::SeqCst) };
        self.expect(&mv);
        // (the old claude of the master's pane ended when the question took the pane)
        let master = mv.left.as_ref().filter(|_| plan.master.is_some() && open.is_some()).and_then(|l| {
            let t = self.master_transcript(l)?;
            match copy_session(&t, &self.config_dir(&mv.account)) {
                Ok(()) => Some(Fork { from: l.sid.clone(), to: uuid4() }),
                Err(e) => {
                    self.m.notify(None, format!("the master's session files were not copied, it starts fresh: {e}"), "error".into());
                    None
                }
            }
        });
        if let Some(f) = &master {
            self.notes.rename_session(&f.from, &f.to);
        }
        let mut resumed = vec![];
        // the ones whose pane was closed for a resume that did not happen are still unfinished work
        let mut left_over = mv.saved.clone();
        for o in self.old_workers(&mv.who, &mv.saved) {
            if !plan.workers.iter().any(|w| w.0 == o.name) {
                continue;
            }
            match self.fork_worker(&ctx, &mv, &o) {
                Ok(r) => resumed.push(r),
                Err(e) => {
                    self.m.notify(None, format!("worker {} is not resumed: {e}", o.name), "error".into());
                    left_over.push(snap_of(&o.name));
                }
            }
        }
        // (the resumed ones are of this account now: only the others are closed)
        let mut lines = self.lines_of(&mv, mv.left.as_ref().filter(|_| master.is_none()), &left_over);
        if master.is_some() {
            lines.push(("ACCOUNT_RESUMED".to_string(), vec!["master".to_string()]));
        }
        lines.extend(resumed.iter().map(|r| ("ACCOUNT_RESUMED".to_string(), vec![r.name.clone(), format!("focus={}", r.focus)])));
        // nothing is typed into the master until claude's own questions about it are answered
        self.m.resuming_master.store(master.is_some(), Ordering::SeqCst);
        said(lines, open.is_some());
        self.open(&open, master.as_ref());
        if master.is_none() {
            self.m.asking_account.store(false, Ordering::SeqCst);
        }
        let (failed, fresh_master) = std::thread::scope(|s| {
            let workers: Vec<_> = resumed
                .into_iter()
                .map(|mut r| {
                    let me = self.clone();
                    s.spawn(move || me.go_on(&mut r).err().map(|e| (r, e)))
                })
                .collect();
            let fresh_master = master.as_ref().and_then(|f| {
                let r = self.answer_claude(self.m.master.load(Ordering::SeqCst));
                match r {
                    Ok(sid) => {
                        if sid != f.to {
                            self.notes.rename_session(&f.to, &sid);
                        }
                        None
                    }
                    Err(e) => Some((f, e)),
                }
            });
            if fresh_master.is_none() {
                self.m.resuming_master.store(false, Ordering::SeqCst);
                self.m.asking_account.store(false, Ordering::SeqCst);
            }
            (workers.into_iter().filter_map(|t| t.join().ok().flatten()).collect::<Vec<_>>(), fresh_master)
        });
        if self.m.shutdown.load(Ordering::SeqCst) {
            return;
        }
        if let Some((f, e)) = fresh_master {
            self.m.notify(None, format!("the master's session is not resumed, it starts fresh: {e}"), "error".into());
            self.notes.rename_session(&f.to, &f.from);
            said(self.lines_of(&mv, mv.left.as_ref(), &[]), true);
            self.open(&open, None);
            self.m.resuming_master.store(false, Ordering::SeqCst);
            self.m.asking_account.store(false, Ordering::SeqCst);
        }
        for (r, e) in failed {
            self.m.notify(None, format!("worker {} is not resumed: {e}", r.name), "error".into());
            self.unfork(&r);
            said(self.lines_of(&mv, None, &[snap_of(&r.name)]), false);
        }
    }
}

fn snap_of(name: &str) -> WorkerSnap {
    WorkerSnap { name: name.into(), ..Default::default() }
}

impl WorkerLayer {
    /// The running master's hook named another account (/login, or another command typed in its pane): the lines of the reference-file way,
    /// or None while the user is asked about the unfinished workers, in a pane of its own. The master stays as claude has it.
    pub(crate) fn account_changed(&self, who: &Who, left: Option<&Seen>, transcript: &str, said: Said) -> Result<Option<Vec<Line>>, String> {
        // (<config dir>/projects/<folder>/<sid>.jsonl)
        let dir = Path::new(transcript).ancestors().nth(3).filter(|d| !d.as_os_str().is_empty() && **d != self.0.home().join(".claude"));
        let account = dir.map(|d| d.display().to_string()).or_else(|| self.0.m.master_account.lock().unwrap().clone()).unwrap_or_default();
        let account = if Path::new(&account) == self.0.home().join(".claude") { String::new() } else { account };
        let mv = Move { who: who.clone(), account, label: String::new(), email: String::new(), left: left.cloned(), saved: vec![] };
        match self.resume_plan(&mv).filter(|p| !p.workers.is_empty()) {
            Some(plan) => {
                self.ask_and_move(mv, Plan { master: None, ..plan }, None, None, said);
                Ok(None)
            }
            None => self.account_switch(who, left, &[]).map(Some),
        }
    }

    /// What could be resumed for `mv`; None: nothing, and the reference-file way applies without a question.
    pub fn resume_plan(&self, mv: &Move) -> Option<Plan> {
        self.0.resume_plan(mv)
    }

    /// Ask, then do what the user said. Returns at once. `pane`: where to ask (None: a pane of its own).
    pub fn ask_and_move(&self, mv: Move, plan: Plan, pane: Option<u32>, open: Option<OpenMaster>, said: Said) {
        let me = self.0.clone();
        me.m.asking_account.store(true, Ordering::SeqCst);
        std::thread::spawn(move || {
            match me.ask(question(&mv, &plan), pane) {
                Some(true) => me.resume_all(mv, plan, open, said),
                Some(false) => {
                    me.expect(&mv);
                    said(me.lines_of(&mv, mv.left.as_ref(), &mv.saved), open.is_some());
                    me.open(&open, None);
                }
                None => {}
            }
            me.m.asking_account.store(false, Ordering::SeqCst);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn a_session_is_copied_private_and_never_over_another_file() {
        let t = tempfile::tempdir().unwrap();
        let from = t.path().join("a/projects/-p");
        std::fs::create_dir_all(from.join("S/tool-results")).unwrap();
        std::fs::write(from.join("S.jsonl"), "one").unwrap();
        std::fs::write(from.join("S/tool-results/x.txt"), "out").unwrap();
        std::fs::write(from.join("OTHER.jsonl"), "not this one").unwrap();
        std::fs::write(t.path().join("secret"), "credential").unwrap();
        symlink(t.path().join("secret"), from.join("S/link")).unwrap();
        let b = t.path().join("b");
        copy_session(&from.join("S.jsonl"), &b).unwrap();
        let to = b.join("projects/-p");
        for f in ["S.jsonl", "S/tool-results/x.txt"] {
            assert_eq!(std::fs::metadata(to.join(f)).unwrap().permissions().mode() & 0o777, 0o600, "{f}");
        }
        assert!(!to.join("OTHER.jsonl").exists() && !to.join("S/link").exists());
        copy_session(&from.join("S.jsonl"), &b).expect("the same bytes again are fine");
        std::fs::write(to.join("S.jsonl"), "theirs").unwrap();
        assert!(copy_session(&from.join("S.jsonl"), &b).is_err());
        assert_eq!(std::fs::read_to_string(to.join("S.jsonl")).unwrap(), "theirs");
        copy_session(&from.join("S.jsonl"), &t.path().join("a")).expect("the same folder: nothing to do");
    }

    /// Pass: a session that ended on claude's own "You've hit your limit" (no tokens), the very reason to switch, is still resumable.
    #[test]
    fn a_session_that_ended_on_the_usage_limit_still_has_its_size() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join("s.jsonl");
        let answer = |n: u64| format!("{}\n", json!({"type": "assistant", "message": {"usage": {"input_tokens": n, "cache_read_input_tokens": n, "output_tokens": 0}}}));
        std::fs::write(&t, answer(1000) + &answer(0)).unwrap();
        assert_eq!(tokens(&t), 2000);
    }

    #[test]
    fn the_question_names_the_account_masked_and_sums_the_tokens() {
        let mv = Move { who: Who::new("o", "bob@example.com"), account: String::new(), label: "b".into(), email: "bob@example.com".into(), left: None, saved: vec![] };
        let q = question(&mv, &Plan { master: Some(180_200), workers: vec![("parser".into(), 33_100)] });
        assert!(q.contains("Account: b (b•••@example.com)") && !q.contains("bob@"), "{q}");
        assert!(q.contains("About 214k tokens") && q.contains("master 181k, parser 34k"), "{q}");
    }
}
