//! Lane G: the daemon's tool layer. One place that builds the [`Router`] from the layers that exist, with marked slots for the ones
//! still to come (lane D: events, notify_user, the worker-event sink; lane E: the user_quote gate, more hooks).
//!
//! | tools | layer | lane |
//! | master_start, master_status, memory, items | [`MasterLayer`] on ma-notes | G (here) |
//! | worker_start/send/read/stop/view, focus | [`WorkerLayer`] | C |
//! | ask_master, report | [`AgentTools`] | G (here) |
//! | events, notify_user | `Slots::extra` (lane D); until then the `fallback` the caller gives (the stub: "not implemented yet") | D |
use crate::master_agents::{AgentTools, NoCalls, WorkerCalls};
use crate::master_notes::NotesAdapter;
use crate::master_tools::{MasterLayer, PendingEvents};
use crate::worker::{QuoteGate, WorkerCfg, WorkerEvents, WorkerLayer};
use ma_core::Manager;
use ma_proto::tool::{CallCtx, Router, ToolLayer};
use std::path::PathBuf;
use std::sync::Arc;

/// Lane E's gate behind the worker layer's trait: a quote counts only when it is in a prompt the user typed in the master pane.
pub struct GuardGate(pub ma_guard::QuoteGate);

impl QuoteGate for GuardGate {
    fn accept(&self, ctx: &CallCtx, quote: &str) -> Result<(), String> {
        self.0.check(ctx.pane, Some(quote)).map_err(|e| e.message("this action"))
    }

    fn forget(&self, words: &str) {
        self.0.forget(words);
    }
}

/// A shared layer as a layer (Redacting wants an owned one).
struct Shared(Arc<dyn ToolLayer>);

impl ToolLayer for Shared {
    fn call(&self, ctx: &CallCtx, name: &str, args: &serde_json::Value) -> ma_proto::tool::ToolOut {
        self.0.call(ctx, name, args)
    }
    fn on_hook(&self, ctx: &CallCtx, event: &str, payload: &serde_json::Value) -> Option<ma_proto::tool::HookReply> {
        self.0.on_hook(ctx, event, payload)
    }
}

pub struct MasterOpts {
    /// the folder whose repository holds the notes: where the daemon runs, like the master pane
    pub project: PathBuf,
    /// the master-agent binary: workers get the `master` MCP server (ask_master, report) through it
    pub exe: Option<PathBuf>,
    /// the notes folder when it is not the project's (MASTER_AGENT_NOTES)
    pub notes_arg: Option<String>,
    /// `claude agents --json --all` command (default BRIDGE_CLAUDE, else claude)
    pub claude_cmd: Option<Vec<String>>,
    /// worker settings (default: WorkerCfg::default with mcp_exe = exe)
    pub worker_cfg: Option<WorkerCfg>,
}

impl MasterOpts {
    pub fn new(project: impl Into<PathBuf>, exe: Option<PathBuf>) -> MasterOpts {
        MasterOpts { project: project.into(), exe, notes_arg: None, claude_cmd: None, worker_cfg: None }
    }
}

/// What later lanes plug in. Every field is optional: an empty `Slots::default()` is a working window.
#[derive(Default)]
pub struct Slots {
    /// LANE E: the user_quote gate (default: ma-guard's, fed from the master pane's UserPromptSubmit); a test may put its own here
    pub gate: Option<Arc<dyn QuoteGate>>,
    /// LANE D SLOT: hears a pane that ended and a job's report
    pub worker_events: Option<Arc<dyn WorkerEvents>>,
    /// LANE D SLOT: hears ask_master and report at once (the files are written first)
    pub worker_calls: Option<Arc<dyn WorkerCalls>>,
    /// LANE D SLOT: how many events wait for the master (master_status prints EVENTS)
    pub pending_events: Option<Arc<dyn PendingEvents>>,
    /// LANE D SLOT: the `events` and `notify_user` tools: (tool names, layer)
    pub extra: Vec<(Vec<&'static str>, Arc<dyn ToolLayer>)>,
    /// what answers the other windows of this Mac (peers.rs)
    pub peers: Option<Arc<dyn ToolLayer>>,
    /// LANE D / E SLOT: layers that see every hook (the Stop / UserPromptSubmit of the panes, a PreToolUse guard)
    pub hooks: Vec<Arc<dyn ToolLayer>>,
}

pub struct Assembled {
    pub router: Router,
    pub notes: Arc<NotesAdapter>,
    pub workers: WorkerLayer,
    pub master: Arc<MasterLayer>,
    /// The prompts the user typed in the master pane. LANE D: call `record_tui_text(master pane, text)` BEFORE typing an envelope or a nudge
    /// into the master pane, or the hook that follows would count it as the user's words.
    pub ledger: Arc<ma_guard::MemLedger>,
    /// The open items of the master's focus for the window's board. Not started here (a test of the tools would get a thread): the process that owns
    /// the window calls `items.start()`.
    pub items: Arc<crate::ItemsWatch>,
}

/// Build the daemon's tool layer. `fallback` answers the tools nobody routed (events, notify_user until lane D).
pub fn assemble(m: Arc<Manager>, opts: MasterOpts, slots: Slots, fallback: Arc<dyn ToolLayer>) -> Assembled {
    let mut ad = NotesAdapter::new(m.clone(), opts.project);
    if let Some(a) = opts.notes_arg {
        ad = ad.with_notes_arg(a);
    }
    if let Some(c) = opts.claude_cmd {
        ad = ad.with_claude_cmd(c);
    }
    let notes = Arc::new(ad);

    let ledger = ma_guard::MemLedger::new();
    let gate: Arc<dyn QuoteGate> = slots.gate.unwrap_or_else(|| Arc::new(GuardGate(ma_guard::QuoteGate::new(ledger.clone()))));
    let mut cfg = opts.worker_cfg.unwrap_or_default();
    if cfg.mcp_exe.is_none() {
        cfg.mcp_exe = opts.exe;
    }
    let items = crate::ItemsWatch::new(&m, notes.clone());
    let nudge = items.clone();
    let mut workers = WorkerLayer::new(m.clone(), notes.clone()).with_cfg(cfg).with_gate(gate.clone()).with_nudge(Arc::new(move || nudge.nudge()));
    if let Some(e) = slots.worker_events {
        workers = workers.with_events(e);
    }

    let events_state = if slots.extra.iter().any(|(t, _)| t.contains(&"events")) { "ok" } else { "missing" };
    let layers = vec![
        ("notes".to_string(), "ok".to_string()),
        ("workers".to_string(), "ok".to_string()),
        ("events".to_string(), events_state.to_string()),
        ("gates".to_string(), "ok".to_string()),
    ];
    let update_m = m.clone();
    let nudge = items.clone();
    let mut master = MasterLayer::new(notes.clone(), workers.clone(), gate)
        .with_layers(layers)
        .with_ledger(ledger.clone())
        .with_nudge(Arc::new(move || nudge.nudge()))
        .with_status_extra(Arc::new(move || {
            let restore = update_m.restore_report().map(|r| format!("RESTORE\t{r}"));
            update_m.update_status().and_then(|u| crate::master_tools::update_line_for(&u, update_m.is_daemon.load(std::sync::atomic::Ordering::SeqCst))).into_iter().chain(restore).collect()
        }));
    if let Some(p) = slots.pending_events {
        master = master.with_events(p);
    }
    let master = Arc::new(master);
    let agents = Arc::new(AgentTools::new(notes.clone(), m, slots.worker_calls.unwrap_or_else(|| Arc::new(NoCalls))));

    // every tool output is redacted (lane E), except the user's own notes
    let redacted = |l: Arc<dyn ToolLayer>| -> Arc<dyn ToolLayer> { Arc::new(ma_guard::Redacting::new(Shared(l)).skip(&["memory"])) };
    let mut router = Router::new()
        .route(MasterLayer::TOOLS, redacted(master.clone()))
        .route(WorkerLayer::TOOLS, redacted(Arc::new(workers.clone())))
        .route(AgentTools::TOOLS, redacted(agents))
        .hook(Arc::new(workers.clone()))
        .hook(master.clone());
    for (names, layer) in slots.extra {
        // the Router wants 'static names: the lane passes its own constants
        router = router.route(&names, layer);
    }
    for h in slots.hooks {
        router = router.hook(h);
    }
    if let Some(p) = slots.peers {
        router = router.peers(p);
    }
    Assembled { router: router.fallback(fallback), notes, workers, master, ledger, items }
}
