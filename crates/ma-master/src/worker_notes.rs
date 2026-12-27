//! The narrow notes interface the worker tools need (focus ownership and claims). Lane B's `ma-notes` implements it later; until
//! then [`FakeNotes`] keeps the same facts in memory. Every call returns the skill's `TAG\t…` lines (focus.py's output) or a refusal
//! text (an `ERROR` message). `ctx` says which master asks (its pane); the implementation maps it to the session identity.
use ma_proto::tool::CallCtx;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Mutex;

pub type NotesResult = Result<Vec<String>, String>;

pub trait WorkerNotes: Send + Sync {
    /// The notes folder: <project>/.claude/session-bridge-notes (workers/<name>/ and state/ live in it).
    fn root(&self) -> PathBuf;
    /// The focus this master holds (focus.py my_focus); an Err is the skill's refusal (NOT_ATTACHED, TAKEN_OVER).
    fn my_focus(&self, ctx: &CallCtx) -> Result<String, String>;
    /// The focus whose worker list holds `worker` (`cli_<session id>` or the bare id), if any.
    fn owner_of(&self, worker: &str) -> Option<String>;
    /// `focus.py own --worker W [--name N] [--remove]`: OWNED / REMOVED (+ EARLIER_STOP) lines.
    fn own(&self, ctx: &CallCtx, worker: &str, name: Option<&str>, remove: bool) -> NotesResult;
    /// `focus.py own --worker W --name N --pr N… --docs-pr N…`: as `own`, and the PR numbers are added to the worker's record (idempotent).
    fn own_prs(&self, ctx: &CallCtx, worker: &str, name: Option<&str>, prs: &[i64], docs_prs: &[i64]) -> NotesResult;
    /// `focus.py claim --name N --path P…`: CLAIMED, then OVERLAP focus holder theirs ours, then USE_WORKTREE. Warns, never refuses.
    fn claim(&self, ctx: &CallCtx, name: &str, paths: &[String]) -> NotesResult;
    /// `focus.py release --name N`: RELEASED lines.
    fn release(&self, ctx: &CallCtx, name: &str) -> NotesResult;
    /// `focus.py move --worker W --to ID`: MOVED lines.
    fn move_worker(&self, ctx: &CallCtx, worker: &str, to: &str) -> NotesResult;
    /// `focus.py join [--title T]`: MINE / ASK / CREATED lines.
    fn join(&self, ctx: &CallCtx, title: Option<&str>) -> NotesResult;
    /// `focus.py prune`: PRUNED lines.
    fn prune(&self, ctx: &CallCtx) -> NotesResult;
    /// One record appended to <focus>/state/inbox.jsonl (a pane that ended on its own is told to its owner as a stop).
    fn append_inbox(&self, focus: &str, record: &Value);
    /// The rules the master of pane `ctx.pane` holds (notes.md: the hand-written ones and those its focus recorded), as written, newest last.
    /// Brings archived rules back into notes.md once. None without a notes folder; the default has none.
    fn rules(&self, _ctx: &CallCtx) -> Vec<String> {
        vec![]
    }
    /// The window closed a worker (`cli_<sid>` or bare id) by itself: out of its focus, claims released, no master needed.
    fn drop_worker(&self, _ids: &[&str]) {}
    /// The master's session `sid` is left for good: its focus is free to attach.
    fn release_master(&self, _sid: &str) {}
    /// The session `old` goes on as `new` (a fork on another account), as master or worker.
    fn rename_session(&self, _old: &str, _new: &str) {}
}

/// In-memory notes: one master (any pane), its focus, the other focuses' workers and claims. For tests and until ma-notes lands.
pub struct FakeNotes {
    root: PathBuf,
    mine: String,
    st: Mutex<Fake>,
}

#[derive(Default)]
struct Fake {
    /// focus id -> worker ids
    workers: Vec<(String, Vec<String>)>,
    /// (focus, name, worker, paths)
    claims: Vec<(String, String, String, Vec<String>)>,
    inbox: Vec<(String, Value)>,
    names: Vec<(String, String)>,
    /// (worker, PR number), (worker, docs PR number)
    prs: Vec<(String, i64)>,
    docs_prs: Vec<(String, i64)>,
    rules: Vec<String>,
}

fn overlaps(one: &str, other: &str) -> bool {
    let (one, other) = (one.to_lowercase(), other.to_lowercase());
    one == "." || other == "." || one == other || one.starts_with(&format!("{other}/")) || other.starts_with(&format!("{one}/"))
}

impl FakeNotes {
    pub fn new(root: impl Into<PathBuf>, my_focus: &str) -> FakeNotes {
        let f = FakeNotes { root: root.into(), mine: my_focus.into(), st: Mutex::new(Fake::default()) };
        f.add_focus(my_focus);
        f
    }

    pub fn add_focus(&self, id: &str) {
        let mut s = self.st.lock().unwrap();
        if !s.workers.iter().any(|(f, _)| f == id) {
            s.workers.push((id.into(), vec![]));
        }
    }

    /// Another focus holds this worker (a record the test planted).
    pub fn plant(&self, focus: &str, worker: &str) {
        self.add_focus(focus);
        let mut s = self.st.lock().unwrap();
        s.workers.iter_mut().find(|(f, _)| f == focus).unwrap().1.push(worker.into());
    }

    /// The rules the master holds (what `rules` answers).
    pub fn set_rules(&self, rules: &[&str]) {
        self.st.lock().unwrap().rules = rules.iter().map(|r| r.to_string()).collect();
    }

    pub fn workers_of(&self, focus: &str) -> Vec<String> {
        self.st.lock().unwrap().workers.iter().find(|(f, _)| f == focus).map(|(_, w)| w.clone()).unwrap_or_default()
    }

    pub fn claims_of(&self, focus: &str) -> Vec<(String, Vec<String>)> {
        self.st.lock().unwrap().claims.iter().filter(|c| c.0 == focus).map(|c| (c.1.clone(), c.3.clone())).collect()
    }

    pub fn inbox(&self) -> Vec<(String, Value)> {
        self.st.lock().unwrap().inbox.clone()
    }

    /// The PR numbers recorded for a worker, sorted.
    pub fn prs_of(&self, worker: &str) -> Vec<i64> {
        let mut v: Vec<i64> = self.st.lock().unwrap().prs.iter().filter(|(w, _)| w == worker).map(|(_, n)| *n).collect();
        v.sort();
        v
    }

    pub fn docs_prs_of(&self, worker: &str) -> Vec<i64> {
        let mut v: Vec<i64> = self.st.lock().unwrap().docs_prs.iter().filter(|(w, _)| w == worker).map(|(_, n)| *n).collect();
        v.sort();
        v
    }

    pub fn name_of(&self, worker: &str) -> Option<String> {
        self.st.lock().unwrap().names.iter().find(|(w, _)| w == worker).map(|(_, n)| n.clone())
    }
}

impl WorkerNotes for FakeNotes {
    fn root(&self) -> PathBuf {
        self.root.clone()
    }

    fn rules(&self, _: &CallCtx) -> Vec<String> {
        self.st.lock().unwrap().rules.clone()
    }

    fn my_focus(&self, _: &CallCtx) -> Result<String, String> {
        Ok(self.mine.clone())
    }

    fn owner_of(&self, worker: &str) -> Option<String> {
        self.st.lock().unwrap().workers.iter().find(|(_, w)| w.iter().any(|x| x == worker)).map(|(f, _)| f.clone())
    }

    fn own(&self, _: &CallCtx, worker: &str, name: Option<&str>, remove: bool) -> NotesResult {
        let mut s = self.st.lock().unwrap();
        if let Some(other) = s.workers.iter().find(|(f, w)| *f != self.mine && w.iter().any(|x| x == worker)).map(|(f, _)| f.clone()) {
            return Err(format!("{worker} is owned by focus {other}; use move"));
        }
        let mine = self.mine.clone();
        let list = &mut s.workers.iter_mut().find(|(f, _)| *f == mine).unwrap().1;
        if remove {
            list.retain(|w| w != worker);
            s.claims.retain(|c| c.2 != worker);
            return Ok(vec![format!("REMOVED\t{worker}\t{mine}")]);
        }
        if !list.iter().any(|w| w == worker) {
            list.push(worker.into());
        }
        if let Some(n) = name {
            s.names.retain(|(w, _)| w != worker);
            s.names.push((worker.into(), n.into()));
            for c in s.claims.iter_mut().filter(|c| c.1 == n && c.2.is_empty()) {
                c.2 = worker.into();
            }
        }
        Ok(vec![format!("OWNED\t{worker}\t{mine}")])
    }

    fn own_prs(&self, ctx: &CallCtx, worker: &str, name: Option<&str>, prs: &[i64], docs_prs: &[i64]) -> NotesResult {
        let out = self.own(ctx, worker, name, false)?;
        let mut s = self.st.lock().unwrap();
        for n in prs {
            if !s.prs.contains(&(worker.to_string(), *n)) {
                s.prs.push((worker.to_string(), *n));
            }
        }
        for n in docs_prs {
            if !s.docs_prs.contains(&(worker.to_string(), *n)) {
                s.docs_prs.push((worker.to_string(), *n));
            }
        }
        Ok(out)
    }

    fn claim(&self, _: &CallCtx, name: &str, paths: &[String]) -> NotesResult {
        let mut s = self.st.lock().unwrap();
        let wanted: Vec<String> = paths.iter().map(|p| p.trim().trim_end_matches('/').to_string()).collect();
        let mut found = vec![];
        for (f, n, w, theirs) in s.claims.iter().filter(|c| !(c.0 == self.mine && c.1 == name)) {
            for t in theirs {
                for o in &wanted {
                    if overlaps(t, o) {
                        found.push(format!("OVERLAP\t{f}\t{}\t{t}\t{o}", if n.is_empty() { w } else { n }));
                    }
                }
            }
        }
        let worker = s.workers.iter().find(|(f, _)| *f == self.mine).and_then(|(_, w)| w.iter().find(|w| s.names.iter().any(|(x, n)| x == *w && n == name)).cloned()).unwrap_or_default();
        let mine = self.mine.clone();
        match s.claims.iter_mut().find(|c| c.0 == mine && c.1 == name) {
            Some(c) => {
                for p in &wanted {
                    if !c.3.contains(p) {
                        c.3.push(p.clone());
                    }
                }
            }
            None => s.claims.push((mine, name.into(), worker, wanted.clone())),
        }
        let mut out = vec![format!("CLAIMED\t{name}\t{}", wanted.join(","))];
        let overlap = !found.is_empty();
        out.extend(found);
        if overlap {
            out.push("USE_WORKTREE\ttell the user; start it with use_worktree true and name the other worker in the brief".into());
        }
        Ok(out)
    }

    fn release(&self, _: &CallCtx, name: &str) -> NotesResult {
        let mut s = self.st.lock().unwrap();
        let n = s.claims.len();
        let mine = self.mine.clone();
        s.claims.retain(|c| !(c.0 == mine && c.1 == name));
        if s.claims.len() == n {
            return Err(format!("no claim with name {name} in {mine}"));
        }
        Ok(vec![format!("RELEASED\t{name}\t{mine}")])
    }

    fn move_worker(&self, _: &CallCtx, worker: &str, to: &str) -> NotesResult {
        let mut s = self.st.lock().unwrap();
        let Some(src) = s.workers.iter().find(|(_, w)| w.iter().any(|x| x == worker)).map(|(f, _)| f.clone()) else {
            return Err(format!("no focus owns {worker}"));
        };
        if !s.workers.iter().any(|(f, _)| f == to) {
            return Err(format!("no such focus: {to}"));
        }
        if src != to {
            s.workers.iter_mut().find(|(f, _)| *f == src).unwrap().1.retain(|w| w != worker);
            s.workers.iter_mut().find(|(f, _)| f == to).unwrap().1.push(worker.into());
            for c in s.claims.iter_mut().filter(|c| c.2 == worker) {
                c.0 = to.into();
            }
        }
        Ok(vec![format!("MOVED\t{worker}\t{src}\t{to}")])
    }

    fn join(&self, _: &CallCtx, _: Option<&str>) -> NotesResult {
        Ok(vec![format!("MINE\t{}", self.mine)])
    }

    fn prune(&self, _: &CallCtx) -> NotesResult {
        Ok(vec![])
    }

    fn append_inbox(&self, focus: &str, record: &Value) {
        self.st.lock().unwrap().inbox.push((focus.into(), record.clone()));
    }
}
