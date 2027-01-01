//! Lane G: [`WorkerNotes`] over lane B's `ma-notes` (what the daemon uses instead of [`crate::FakeNotes`]), and who the master is.
//!
//! * The notes folder is the project's `.claude/session-bridge-notes` (the project = the folder the daemon runs in, like the master pane),
//!   or `MASTER_AGENT_NOTES` when set (the skill's `--notes`).
//! * The master's identity is the skill's `cli_<session id>`: the session id is what claude's hooks reported for the master pane
//!   (SessionStart / UserPromptSubmit payload), so a skill master and this one see each other as two CLI sessions.
use crate::worker_notes::{NotesResult, WorkerNotes};
use ma_core::Manager;
use ma_notes::json as nj;
use ma_notes::{Me, Notes, NotesError, OwnArgs, SessionsArg, NOTES_TAIL};
use ma_proto::tool::CallCtx;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct NotesAdapter {
    m: Arc<Manager>,
    project: PathBuf,
    explicit: Option<String>,
    claude_cmd: Option<Vec<String>>,
    cache: Mutex<Option<Notes>>,
}

fn refusal(e: NotesError) -> String {
    e.message
}

/// What the window does when it opens a master in `project`: make the notes folder and `config.json` for a project that is not
/// a git repository (Claude and Codex masters alike; a git repo or worktree is left as before, MASTER_AGENT_NOTES is the skill's
/// explicit folder). The home folder and "/" come back as the refusal to show the user.
pub fn ensure_for_master(project: &Path) -> Result<(), String> {
    if std::env::var("MASTER_AGENT_NOTES").ok().is_some_and(|s| !s.is_empty()) {
        return Ok(());
    }
    ma_notes::Notes::ensure_for_master(project).map(|_| ()).map_err(refusal)
}

impl NotesAdapter {
    /// `project`: the folder whose repository holds the notes (the daemon's working directory).
    pub fn new(m: Arc<Manager>, project: impl Into<PathBuf>) -> NotesAdapter {
        let explicit = std::env::var("MASTER_AGENT_NOTES").ok().filter(|s| !s.is_empty());
        NotesAdapter { m, project: project.into(), explicit, claude_cmd: None, cache: Mutex::new(None) }
    }

    /// The notes folder at this absolute path (the skill's `--notes`) instead of the project's.
    pub fn with_notes_arg(mut self, arg: impl Into<String>) -> NotesAdapter {
        self.explicit = Some(arg.into());
        self
    }

    /// The command that answers `agents --json --all` (default: BRIDGE_CLAUDE, else `claude`).
    pub fn with_claude_cmd(mut self, cmd: Vec<String>) -> NotesAdapter {
        self.claude_cmd = Some(cmd);
        self
    }

    pub fn project(&self) -> &Path {
        &self.project
    }

    /// The notes folder (found once, then kept); the skill's refusal text when this is not a project that can hold one.
    pub fn notes(&self) -> Result<Notes, String> {
        let mut c = self.cache.lock().unwrap();
        if let Some(n) = c.as_ref() {
            return Ok(n.clone());
        }
        let n = match &self.explicit {
            Some(a) => Notes::open_or_create(a),
            None => Notes::for_project(&self.project, true),
        }
        .map_err(refusal)?;
        let n = self.finish(n);
        *c = Some(n.clone());
        Ok(n)
    }

    fn finish(&self, n: Notes) -> Notes {
        let mut n = n.with_folder(&self.project);
        if let Some(cmd) = &self.claude_cmd {
            n.claude_cmd = cmd.clone();
        }
        n
    }

    /// The notes folder if there is one already; never makes one (what a timer or a window reads with: a fresh project gets no folder from it).
    pub fn notes_existing(&self) -> Option<Notes> {
        let mut c = self.cache.lock().unwrap();
        if let Some(n) = c.as_ref() {
            return Some(n.clone());
        }
        let n = match &self.explicit {
            Some(a) => Notes::open(a),
            None => Notes::for_project(&self.project, false),
        }
        .ok()?;
        let n = self.finish(n);
        *c = Some(n.clone());
        Some(n)
    }

    /// The session id claude reported for this pane (hook payload), else the name of its transcript file.
    pub fn session_of(&self, pane: u32) -> Option<String> {
        let st = self.m.pane(pane).ok()?.state();
        st["session_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| st["transcript"].as_str().and_then(|t| Path::new(t).file_stem()).map(|s| s.to_string_lossy().into_owned()))
    }

    /// The skill's `identity()` of the master pane `ctx.pane`.
    pub fn me(&self, ctx: &CallCtx) -> Result<Me, String> {
        match self.session_of(ctx.pane) {
            Some(sid) => Ok(Me::new(&format!("cli_{sid}"), &sid, "unknown")),
            None => Err(format!("the session of pane {} is not known yet: claude's hooks have not reported it (try again in a moment; `master-agent doctor` checks the hooks)", ctx.pane)),
        }
    }

    /// Notes and identity together.
    pub fn with_me(&self, ctx: &CallCtx) -> Result<(Notes, Me), String> {
        Ok((self.notes()?, self.me(ctx)?))
    }

    /// Where the notes folder is (or would be), for callers that cannot fail.
    pub fn root_path(&self) -> PathBuf {
        self.notes().map(|n| n.root).unwrap_or_else(|_| match &self.explicit {
            Some(a) => PathBuf::from(a),
            None => self.project.join(NOTES_TAIL),
        })
    }

    fn lines(&self, f: impl FnOnce(&Notes, &Me) -> ma_notes::Result<Vec<String>>, ctx: &CallCtx) -> NotesResult {
        let (n, me) = self.with_me(ctx)?;
        f(&n, &me).map_err(refusal)
    }
}

impl WorkerNotes for NotesAdapter {
    fn root(&self) -> PathBuf {
        self.root_path()
    }

    fn my_focus(&self, ctx: &CallCtx) -> Result<String, String> {
        let (n, me) = self.with_me(ctx)?;
        let rec = n.my_record(&me).map_err(refusal)?;
        Ok(rec.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string())
    }

    fn owner_of(&self, worker: &str) -> Option<String> {
        let recs = self.notes().ok()?.load_all().ok()?;
        recs.values()
            .find(|r| r.get("workers").and_then(|w| w.as_array()).map_or(false, |w| w.iter().any(|x| x.get("id").and_then(|i| i.as_str()) == Some(worker))))
            .and_then(|r| r.get("id").and_then(|i| i.as_str()).map(String::from))
    }

    fn own(&self, ctx: &CallCtx, worker: &str, name: Option<&str>, remove: bool) -> NotesResult {
        let a = OwnArgs { worker: worker.into(), name: name.map(String::from), remove, ..OwnArgs::default() };
        self.lines(|n, me| n.own(me, &a), ctx)
    }

    fn own_prs(&self, ctx: &CallCtx, worker: &str, name: Option<&str>, prs: &[i64], docs_prs: &[i64]) -> NotesResult {
        let a = OwnArgs { worker: worker.into(), name: name.map(String::from), pr: prs.to_vec(), docs_pr: docs_prs.to_vec(), ..OwnArgs::default() };
        self.lines(|n, me| n.own(me, &a), ctx)
    }

    fn claim(&self, ctx: &CallCtx, name: &str, paths: &[String]) -> NotesResult {
        self.lines(|n, me| n.claim(me, name, paths), ctx)
    }

    fn release(&self, ctx: &CallCtx, name: &str) -> NotesResult {
        self.lines(|n, me| n.release_claim(me, Some(name), None), ctx)
    }

    fn move_worker(&self, ctx: &CallCtx, worker: &str, to: &str) -> NotesResult {
        self.lines(|n, me| n.move_worker(me, worker, to), ctx)
    }

    fn join(&self, ctx: &CallCtx, title: Option<&str>) -> NotesResult {
        self.lines(|n, me| n.join(me, title, false, &SessionsArg::Auto), ctx)
    }

    fn prune(&self, ctx: &CallCtx) -> NotesResult {
        self.lines(|n, me| n.prune(me, &SessionsArg::Auto), ctx)
    }

    fn rules(&self, ctx: &CallCtx) -> Vec<String> {
        // never makes a notes folder: a project without one has no rules
        let Some(n) = self.notes_existing() else { return vec![] };
        let _ = n.migrate_archived_rules();
        let focus = self.me(ctx).ok().and_then(|me| n.my_record(&me).ok()).and_then(|r| r.get("id").and_then(|v| v.as_str()).map(String::from));
        n.rules_for(focus.as_deref()).unwrap_or_default()
    }

    fn drop_worker(&self, ids: &[&str]) {
        if let Some(n) = self.notes_existing() {
            let _ = n.drop_worker(ids);
        }
    }

    fn release_master(&self, sid: &str) {
        if let Some(n) = self.notes_existing() {
            let _ = n.release_host(&format!("cli_{sid}"));
        }
    }

    fn rename_session(&self, old: &str, new: &str) {
        if let Some(n) = self.notes_existing() {
            let _ = n.rename_session(old, new);
        }
    }

    fn append_inbox(&self, focus: &str, record: &Value) {
        let Ok(n) = self.notes() else { return };
        if !ma_notes::focus::valid_focus_id(focus) {
            return;
        }
        let Ok(v) = nj::from_str(&record.to_string()) else { return };
        let _ = ma_notes::pyjson::append_line(&n.root.join("focus").join(focus).join("state/inbox.jsonl"), &v);
    }
}
