//! Lane C: the worker tools of the master (worker_start, worker_send, worker_keys, worker_read, worker_stop, worker_view, focus) as one
//! [`ToolLayer`] on the ma-core [`Manager`]. Semantics, texts and files are worker_tui.py's (and worker.py's, focus.py's); the notes
//! side (focus records, claims) sits behind [`WorkerNotes`], the user's-own-words gate behind [`QuoteGate`], and what lane D wants
//! to hear (a pane that ended, a job's report) behind [`WorkerEvents`].
use crate::worker_files::BErr;
use crate::worker_hints::{with_do, word_line, Words, CODEX_END_TURN};
use crate::worker_notes::WorkerNotes;
use ma_core::Manager;
use ma_proto::tool::{CallCtx, HookReply, ToolLayer, ToolOut};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The tools this layer answers (route them: `Router::new().route(WorkerLayer::TOOLS, Arc::new(layer))`).
pub const TOOLS: &[&str] = &["worker_start", "worker_send", "worker_keys", "worker_read", "worker_stop", "worker_view", "worker_rules", "focus"];

/// Does the user's own typed text allow this? `quote` is what the model says the user wrote. Lane E (gates) checks it against
/// the prompts the user really typed in the master pane; [`AnyQuote`] only demands that there is one.
pub trait QuoteGate: Send + Sync {
    fn accept(&self, ctx: &CallCtx, quote: &str) -> Result<(), String>;
    /// Words the user took back (the rule that held them is gone): a prompt still remembered no longer allows anything with them.
    fn forget(&self, _words: &str) {}
}

pub struct AnyQuote;

impl QuoteGate for AnyQuote {
    fn accept(&self, _: &CallCtx, quote: &str) -> Result<(), String> {
        if quote.trim().is_empty() {
            Err("the quote is empty".into())
        } else {
            Ok(())
        }
    }
}

/// What the worker tools tell the events lane.
pub trait WorkerEvents: Send + Sync {
    /// A worker's pane ended on its own (not stopped by a tool): `status` is its exit status.
    fn pane_ended(&self, _name: &str, _session: &str, _status: Option<i32>) {}
    /// A `job` worker finished its turn: its report (redacted, whole). Then its pane is stopped unless it was started with keep.
    /// `ends_on_report`: its `report` call was the last thing it did (see [`crate::worker_transcript::ends_on_report`]).
    fn job_report(&self, _name: &str, _text: &str, _interrupted: bool, _ends_on_report: bool) {}
    /// A `job` worker was closed after its report (nobody calls worker_stop for it). `linked`: the open items about it, as (id, kind, text).
    fn job_closed(&self, _name: &str, _session: &str, _linked: &[(String, String, String)]) {}
    /// A tool result told the master that this worker's pane waits on a dialog (its NEEDS_USER line): the window need not say it again.
    fn dialog_told(&self, _name: &str) {}
    /// The master sent keys into this worker's dialog: that it is gone afterwards is no news to it.
    fn dialog_answered_by_master(&self, _name: &str) {}
}

pub struct NoEvents;
impl WorkerEvents for NoEvents {}

/// The account a saved start command of the home screen is signed in to, by the command's name; Err: what to tell the master.
pub type Accounts = Arc<dyn Fn(&str) -> Result<ma_core::account::Status, String> + Send + Sync>;

#[derive(Clone)]
pub struct WorkerCfg {
    pub words: Words,
    /// how long a start / send waits for the input box (worker_tmux READY_WAIT_S)
    pub ready_wait: Duration,
    /// a send this recent counts as busy: the screen has not repainted yet (BUSY_SEND_S)
    pub busy_send_s: f64,
    /// a transcript this fresh counts as busy (BUSY_FILE_S)
    pub busy_file_s: f64,
    /// the master's environment, from which a worker's is made; None: the master pane's own, else this process's
    pub base_env: Option<BTreeMap<String, String>>,
    /// the claude command (BRIDGE_CLAUDE in the master's environment, else `claude`)
    pub claude: Option<Vec<String>>,
    /// HOME, where transcripts are looked for
    pub home: Option<PathBuf>,
    /// the master-agent binary: when set, a worker's claude gets the `master` MCP server (ask_master, report) and its allow rule
    pub mcp_exe: Option<PathBuf>,
    /// the command of a cloud worker's pane, its folder added; None: `master-agent cloud-view` (what the hooks run)
    pub viewer: Option<Vec<String>>,
    /// how long `claude --cloud` has to print the session it made
    pub cloud_wait: Duration,
    /// ui.toml, for the user's settings; None: none
    pub prefs: Option<PathBuf>,
    /// the saved commands `worker_start account=` may name; None: none
    pub accounts: Option<Accounts>,
}

impl Default for WorkerCfg {
    fn default() -> Self {
        let f = |k: &str, d: f64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        WorkerCfg {
            words: Words::Tool,
            ready_wait: Duration::from_secs_f64(f("BRIDGE_TMUX_READY_S", 60.0)),
            busy_send_s: f("BRIDGE_TMUX_BUSY_S", 2.0),
            busy_file_s: f("BRIDGE_TMUX_FILE_S", 1.5),
            base_env: None,
            claude: None,
            home: None,
            mcp_exe: None,
            viewer: None,
            cloud_wait: Duration::from_secs(120),
            prefs: None,
            accounts: None,
        }
    }
}

/// What a tool prints: the skill's lines. `early` are the lines the skill's focus.py prints at once (OWNED, REMOVED), before the
/// ones worker.py collects and prints at the end.
pub struct Out {
    pub early: Vec<String>,
    pub lines: Vec<String>,
    pub words: Words,
}

impl Out {
    pub fn new(words: Words) -> Out {
        Out { early: vec![], lines: vec![], words }
    }

    pub fn out(&mut self, fields: &[&str]) {
        self.lines.push(fields.join("\t"));
    }

    pub fn finish(self, err: Option<BErr>) -> ToolOut {
        let mut lines: Vec<String> = self.early;
        lines.extend(self.lines);
        if let Some(e) = &err {
            lines.push(format!("ERROR\t{}", e.0.replace('\n', " ")));
        }
        let words = self.words;
        let lines: Vec<String> = lines.iter().map(|l| word_line(l, words)).collect();
        let text = with_do(&lines, words).join("\n");
        if err.is_some() {
            ToolOut::err(text)
        } else {
            ToolOut::ok(text)
        }
    }
}

pub(crate) struct Inner {
    pub m: Arc<Manager>,
    pub notes: Arc<dyn WorkerNotes>,
    pub gate: Arc<dyn QuoteGate>,
    pub events: Arc<dyn WorkerEvents>,
    pub cfg: WorkerCfg,
    /// something the board shows just changed (an ended worker was recorded): look at once, not at the next poll
    pub nudge: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Clone)]
pub struct WorkerLayer(pub(crate) Arc<Inner>);

impl WorkerLayer {
    pub const TOOLS: &'static [&'static str] = TOOLS;

    pub fn new(m: Arc<Manager>, notes: Arc<dyn WorkerNotes>) -> WorkerLayer {
        WorkerLayer(Arc::new(Inner { m, notes, gate: Arc::new(AnyQuote), events: Arc::new(NoEvents), cfg: WorkerCfg::default(), nudge: None }))
    }

    fn rebuild(self, f: impl FnOnce(&mut Inner)) -> WorkerLayer {
        let i = Arc::try_unwrap(self.0).unwrap_or_else(|_| panic!("configure a WorkerLayer before it is shared"));
        let mut i = i;
        f(&mut i);
        WorkerLayer(Arc::new(i))
    }

    /// `CLI_WORKER` lines (+ `PANE_GONE` / `NEEDS_USER`) of the window workers: for master_status.
    /// The workers a window restart takes along: (name, cwd), sorted by name.
    pub fn taken_along(&self) -> Vec<(String, String)> {
        self.0.taken_along()
    }

    pub fn status_lines(&self, only: Option<&str>) -> Vec<String> {
        self.0.status_lines(only)
    }

    pub fn status_lines_for(&self, only: Option<&str>, mine: Option<&str>) -> Vec<String> {
        self.0.status_lines_for(only, mine)
    }

    /// Type the brief that waited behind a dialog, now that the pane shows its input box. None: nothing is held for this worker.
    pub fn type_held(&self, name: &str) -> Option<Result<(), String>> {
        self.0.type_held(name).map_err(|e| e.0).transpose()
    }

    /// The workers a restart takes along, in pane order (before the panes end).
    pub fn snapshot_workers(&self) -> Vec<crate::WorkerSnap> {
        self.0.snapshot_workers()
    }

    /// One worker back in a pane under its own session id; does not wait for anything (see worker_restore).
    pub fn restore_worker(&self, master: u32, name: &str) -> Result<(), String> {
        self.0.restore_worker(master, name).map_err(|e| e.0)
    }

    /// The worker was stopped on purpose (`worker_stop`).
    pub fn is_stopped(&self, name: &str) -> bool {
        self.0.is_stopped(name)
    }

    pub fn worker_session(&self, name: &str) -> Option<String> {
        self.0.worker_session(name)
    }

    /// (the pane runs, else the last words on its screen)
    pub fn worker_alive(&self, name: &str) -> (bool, String) {
        self.0.worker_alive(name)
    }

    /// The fixed message that continues a turn the restart cut, once per cut turn.
    pub fn continue_cut(&self, name: &str, key: &str, text: &str) -> crate::Continued {
        self.0.continue_cut(name, key, text)
    }

    /// The same lines with their `do <TAG>:` hints, as the skill's `status` prints them.
    pub fn status_text(&self, only: Option<&str>) -> String {
        self.0.status_text(only)
    }

    pub fn status_text_for(&self, only: Option<&str>, mine: Option<&str>) -> String {
        self.0.status_text_for(only, mine)
    }

    /// The turn that ended since the last call (the skill's `wait` without waiting): (text, interrupted); moves the read mark.
    pub fn take_result(&self, name: &str) -> Result<Option<(String, bool)>, String> {
        self.0.take_result(name).map_err(|e| e.0)
    }

    pub fn with_gate(self, gate: Arc<dyn QuoteGate>) -> WorkerLayer {
        self.rebuild(|i| i.gate = gate)
    }

    pub fn with_events(self, events: Arc<dyn WorkerEvents>) -> WorkerLayer {
        self.rebuild(|i| i.events = events)
    }

    /// Called when a stop recorded an ended worker for the board (the items watch's nudge).
    pub fn with_nudge(self, nudge: Arc<dyn Fn() + Send + Sync>) -> WorkerLayer {
        self.rebuild(|i| i.nudge = Some(nudge))
    }

    pub fn with_cfg(self, cfg: WorkerCfg) -> WorkerLayer {
        self.rebuild(|i| i.cfg = cfg)
    }
}

impl ToolLayer for WorkerLayer {
    fn call(&self, ctx: &CallCtx, name: &str, args: &Value) -> ToolOut {
        let i = &self.0;
        let mut o = Out::new(i.cfg.words);
        let r = match name {
            "worker_start" => i.start(ctx, args, &mut o),
            "worker_send" => i.send(ctx, args, &mut o),
            "worker_keys" => i.keys(ctx, args, &mut o),
            "worker_read" => i.read(ctx, args, &mut o),
            "worker_stop" => i.stop(ctx, args, &mut o),
            "worker_view" => i.view(ctx, args, &mut o),
            "worker_rules" => i.worker_rules(ctx, args, &mut o),
            "focus" => i.focus(ctx, args, &mut o),
            other => Err(BErr(format!("{other}: not a worker tool"))),
        };
        let mut out = o.finish(r.err());
        // a Codex master sleeps to wait for the worker unless it is told to end its turn (its events arrive only when idle)
        if name == "worker_start" && ctx.role == ma_proto::tool::Role::Master && self.0.m.pane(ctx.pane).is_ok_and(|p| p.agent() == ma_proto::AgentKind::Codex) {
            out.text.push_str("\n\n");
            out.text.push_str(CODEX_END_TURN);
        }
        out
    }

    /// A worker's Stop ends a `job`: its report goes to the events lane and its pane is stopped (unless it was started with keep).
    fn on_hook(&self, ctx: &CallCtx, event: &str, payload: &Value) -> Option<HookReply> {
        match event {
            "Stop" => self.0.job_stop(ctx.pane),
            // a worker's own gh / glab command that opened a PR: recorded, so the PR lane knows whose it is and the RESULT names it
            "PostToolUse" if ctx.role == ma_proto::tool::Role::Worker => self.0.pr_hook(ctx, payload),
            _ => {}
        }
        None
    }
}
