//! What a window restart needs from the worker side: a snapshot of the workers in pane order (before the panes end), one worker
//! brought back under its own session id (after), and the one fixed message that continues a turn the restart cut.
use crate::cloud_tools::{in_window, is_cloud};
use crate::worker::{Inner, Out};
use crate::worker_files::*;
use crate::worker_tools::truthy;
use crate::worker_transcript::cut_turn;
use ma_proto::tool::{CallCtx, Role};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One worker as the old window saw it, for the restart manifest. Nothing the user typed: `draft` only says that there was some.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkerSnap {
    pub name: String,
    pub cwd: String,
    pub sid: String,
    pub pane: u32,
    /// alive | dialog | dead
    pub state: String,
    /// the turn in progress: its key (see worker_transcript::cut_turn)
    pub cut: Option<String>,
    /// trust | permission | dialog | held, when the pane waits for the user
    pub dialog: Option<String>,
    /// a brief or message the window held for a dialog (lost)
    pub held: bool,
    /// the input box holds text (lost)
    pub draft: bool,
    /// the CLAUDE_CONFIG_DIR it runs under ("" = the default; None: not recorded)
    pub account: Option<String>,
    /// the paths it claimed (the notes keep them: this is a copy for whoever reads the saved state)
    pub claim: Vec<String>,
    /// "tui" (a window worker) or "cloud" (the view of a cloud session): the kinds that are saved
    pub backend: String,
    /// the focus that owns it
    pub focus: String,
}

/// The claims of the focus records, read once per snapshot: focus/<id>/focus.json has `claims: [{name, paths}]`.
#[derive(Default)]
pub(crate) struct FocusClaims(std::collections::HashMap<String, Value>);

impl FocusClaims {
    pub(crate) fn of(&mut self, root: &std::path::Path, focus: &str, worker: &str) -> Vec<String> {
        if focus.is_empty() || focus.contains('/') || focus.contains("..") {
            return vec![];
        }
        let rec = self.0.entry(focus.to_string()).or_insert_with(|| std::fs::read_to_string(root.join("focus").join(focus).join("focus.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null));
        rec["claims"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["name"].as_str() == Some(worker))
            .flat_map(|c| c["paths"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(String::from)))
            .collect()
    }
}

/// How a continue ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Continued {
    Sent,
    /// this cut turn was continued before (the marker in meta.json), or it is not cut any more
    Skipped(String),
    Failed(String),
}

impl Inner {
    pub(crate) fn refuse_while_draining(&self) -> R<()> {
        if self.m.draining.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(BErr::new("window restarting after current turns: nothing new is started or sent (Esc in the restart box cancels)"));
        }
        Ok(())
    }

    /// The window workers a restart takes along, in pane order: started by this window and not stopped, whether the claude in them runs,
    /// waits on a dialog or has ended.
    pub fn snapshot_workers(&self) -> Vec<WorkerSnap> {
        let Ok(rd) = std::fs::read_dir(self.root().join("workers")) else { return vec![] };
        let mut claims = FocusClaims::default();
        let mut out: Vec<WorkerSnap> = rd
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let meta = load_json(&meta_path(&self.dir(&name).ok()?)).ok()??;
                let (state, busy) = self.state_and_busy(&meta);
                if !in_window(&meta) || !matches!(state, "alive" | "dialog" | "dead") {
                    return None;
                }
                let info = self.pane_info(&meta).unwrap_or(Value::Null);
                let focus = meta["focus"].as_str().unwrap_or("").to_string();
                Some(WorkerSnap {
                    account: meta["account"].as_str().map(String::from),
                    claim: claims.of(&self.root(), &focus, &name),
                    backend: meta["backend"].as_str().unwrap_or("tui").to_string(),
                    focus,
                    cwd: meta["cwd"].as_str().unwrap_or("").to_string(),
                    sid: meta["session_id"].as_str().unwrap_or("").to_string(),
                    pane: meta["pane"].as_u64().unwrap_or(0) as u32,
                    state: state.to_string(),
                    // a cloud turn is not cut by a restart: it runs on there
                    cut: if busy && !is_cloud(&meta) { cut_turn(self.transcript(&meta).as_deref()) } else { None },
                    dialog: (state == "dialog").then(|| info["ui"].as_str().unwrap_or("dialog").to_string()),
                    held: truthy(&meta["buffered"]),
                    draft: info["draft"] == json!(true),
                    name,
                })
            })
            .collect();
        out.sort_by_key(|w| (w.pane, w.name.clone()));
        out
    }

    /// The worker was stopped on purpose (`worker_stop`): a saved state never brings it back.
    pub fn is_stopped(&self, name: &str) -> bool {
        self.dir(name).ok().and_then(|d| load_json(&meta_path(&d)).ok().flatten()).map_or(false, |m| truthy(&m["stopped"]))
    }

    /// One worker back in a pane under its own session id (the same path as `worker_start resume`), as the master pane `master`. Does not
    /// wait for the master's session, and does not refuse when the master has no focus yet: the worker's own focus is in its meta.json.
    pub fn restore_worker(self: &Arc<Self>, master: u32, name: &str) -> R<()> {
        let ctx = CallCtx { role: Role::Master, pane: master };
        let _lock = self.worker_lock(name)?;
        let d = self.dir(name)?;
        let meta = load_meta(&d)?;
        let focus = meta["focus"].as_str().unwrap_or("").to_string();
        let mut o = Out::new(self.cfg.words);
        self.resume(&ctx, &json!({}), &mut o, name, &d, &focus, true)
    }

    /// The session id claude reported for the worker's pane (its SessionStart hook), if it has.
    pub fn worker_session(&self, name: &str) -> Option<String> {
        let meta = load_json(&meta_path(&self.dir(name).ok()?)).ok()??;
        self.pane_info(&meta)?["session_id"].as_str().filter(|s| !s.is_empty()).map(String::from)
    }

    /// (alive, why): the pane runs, or the last words on its screen.
    pub fn worker_alive(&self, name: &str) -> (bool, String) {
        let Some(meta) = self.dir(name).ok().and_then(|d| load_json(&meta_path(&d)).ok().flatten()) else { return (false, "no such worker".into()) };
        match self.pane_info(&meta) {
            Some(i) if i["proc"] == "alive" => (true, String::new()),
            _ => {
                let screen = self.screen_text_of(&meta);
                let why = screen.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("the pane ended").to_string();
                (false, why)
            }
        }
    }

    fn screen_text_of(&self, meta: &Value) -> String {
        meta["pane"].as_u64().and_then(|p| self.m.pane(p as u32).ok()).map(|p| p.screen_text(12, false).join("\n")).unwrap_or_default()
    }

    /// Type `text` into a resumed worker whose turn the restart cut (`key`: worker_transcript::cut_turn at the snapshot), once. Guards: the
    /// transcript still ends in that turn; no continue was typed for that key before (meta.json, written BEFORE typing); and the normal
    /// send path (prompt ready, no draft, no dialog) takes it. A second cut of the continued turn has a new key and gets one more.
    pub fn continue_cut(&self, name: &str, key: &str, text: &str) -> Continued {
        let r = (|| -> R<Continued> {
            let _lock = self.worker_lock(name)?;
            let d = self.dir(name)?;
            let end = Instant::now() + Duration::from_secs(90);
            let mut o = Out::new(self.cfg.words);
            loop {
                let meta = load_meta(&d)?;
                if meta["continued"].as_str() == Some(key) {
                    return Ok(Continued::Skipped("already continued".into()));
                }
                if cut_turn(self.transcript(&meta).as_deref()).as_deref() != Some(key) {
                    return Ok(Continued::Skipped("the turn is not cut any more".into()));
                }
                match self.check_send(&mut o, &json!({}), name, &meta) {
                    Ok(()) => {
                        update_meta(&d, &[("continued", json!(key))])?; // logged before it is typed: a retry never types it twice
                        record_sent(&d, text)?;
                        self.send_to(&mut o, &meta, &d, text, false, false, false)?;
                        return Ok(Continued::Sent);
                    }
                    Err(e) if (e.0.contains("busy") || e.0.contains("starting")) && Instant::now() < end => std::thread::sleep(Duration::from_millis(500)),
                    Err(e) => return Err(e),
                }
            }
        })();
        r.unwrap_or_else(|e| Continued::Failed(e.0))
    }
}
