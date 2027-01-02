//! A daemon (Manager + control socket + the worker layer) with a fake claude TUI in real PTYs, a fake master pane whose environment
//! is the one the workers are made from, and the in-memory notes.
#![allow(dead_code)]
use ma_core::{server, Config, Manager};
use ma_master::{FakeNotes, QuoteGate, WorkerCfg, WorkerEvents, WorkerLayer};
use ma_proto::tool::{CallCtx, Role, Router, ToolLayer};
use ma_proto::SpawnReq;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const FOCUS: &str = "web-aaaa";

#[derive(Default)]
pub struct Rec {
    pub ended: Mutex<Vec<(String, String, Option<i32>)>>,
    pub jobs: Mutex<Vec<(String, String, bool)>>,
    pub closed: Mutex<Vec<(String, String)>>,
}

impl WorkerEvents for Rec {
    fn pane_ended(&self, name: &str, session: &str, status: Option<i32>) {
        self.ended.lock().unwrap().push((name.into(), session.into(), status));
    }
    fn job_report(&self, name: &str, text: &str, interrupted: bool, _: bool) {
        self.jobs.lock().unwrap().push((name.into(), text.into(), interrupted));
    }
    fn job_closed(&self, name: &str, session: &str, _: &[(String, String, String)]) {
        self.closed.lock().unwrap().push((name.into(), session.into()));
    }
}

/// Accepts only a quote that contains "GO" (what lane E will check against the user's real prompts).
pub struct GoQuote;
impl QuoteGate for GoQuote {
    fn accept(&self, _: &CallCtx, q: &str) -> Result<(), String> {
        if q.contains("GO") { Ok(()) } else { Err("not a prompt the user typed".into()) }
    }
}

pub struct H {
    pub dir: tempfile::TempDir,
    pub m: Arc<Manager>,
    pub notes: Arc<FakeNotes>,
    pub layer: WorkerLayer,
    pub rec: Arc<Rec>,
    pub ctx: CallCtx,
    pub repo: PathBuf,
    pub sock: PathBuf,
    pub master_env: BTreeMap<String, String>,
}

pub fn fake_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude_tui.py")
}

impl H {
    pub fn new() -> H {
        H::with(|_| {})
    }

    pub fn with(tweak: impl FnOnce(&mut WorkerCfg)) -> H {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let hook = root.join("hook");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_hook.py"), &hook).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let sock = root.join("s.sock");
        let m = Manager::new(Config { exe: hook, sock: Some(sock.clone()), paste_pause_ms: 150, ..Config::default() });
        let notes = Arc::new(FakeNotes::new(repo.join(".claude/session-bridge-notes"), FOCUS));
        let mut cfg = WorkerCfg {
            words: ma_master::worker_hints::Words::Skill,
            ready_wait: Duration::from_secs(10),
            busy_send_s: 0.0,
            busy_file_s: 0.0,
            home: Some(root.clone()),
            claude: Some(vec!["python3".into(), "-I".into(), fake_path().display().to_string()]),
            ..WorkerCfg::default()
        };
        tweak(&mut cfg);
        let rec = Arc::new(Rec::default());
        let layer = WorkerLayer::new(m.clone(), notes.clone()).with_cfg(cfg).with_events(rec.clone()).with_gate(Arc::new(GoQuote));
        let router = Router::new().route(WorkerLayer::TOOLS, Arc::new(layer.clone())).hook(Arc::new(layer.clone()));
        server::serve_with(m.clone(), server::bind(&sock).unwrap(), Arc::new(router));
        let mut env: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in [
            ("PATH", std::env::var("PATH").unwrap()),
            ("HOME", root.display().to_string()),
            ("FAKE_LOG", root.join("claude.log").display().to_string()),
            ("FAKE_ENV_DUMP", root.join("claude-env.json").display().to_string()),
            ("FAKE_HOOKS", "1".into()),
            ("FAKE_WORK_S", "1.5".into()),
            ("FAKE_ANSWER", "all done".into()),
            ("CLAUDE_CODE_SESSION_ID", "master-session".into()),
            ("BRIDGE_SOMETHING", "x".into()),
            ("MASTER_AGENT_TOKEN_COPY", "y".into()),
            ("TMUX", "/x,1,2".into()),
            ("CLAUDE_CODE_OAUTH_TOKEN", "keep-me".into()),
        ] {
            env.insert(k.into(), v);
        }
        let master = m
            .spawn(SpawnReq { name: "master".into(), argv: vec!["sleep".into(), "600".into()], cwd: root.display().to_string(), env: env.clone(), ..SpawnReq::default() })
            .unwrap();
        H { dir, m, notes, layer, rec, ctx: CallCtx { role: Role::Master, pane: master.id }, repo, sock, master_env: env }
    }

    pub fn root(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path()).unwrap()
    }

    /// Change what the workers will inherit (the master pane's environment).
    pub fn set_env(&mut self, pairs: &[(&str, &str)]) {
        for (k, v) in pairs {
            self.master_env.insert((*k).into(), (*v).into());
        }
        self.m.respawn(self.ctx.pane, vec!["sleep".into(), "600".into()], Some(self.master_env.clone()), None).unwrap();
    }

    pub fn call(&self, tool: &str, args: Value) -> (bool, String) {
        let o = self.layer.call(&self.ctx, tool, &args);
        (o.is_error, o.text)
    }

    /// A call that must succeed; its lines.
    pub fn ok(&self, tool: &str, args: Value) -> Vec<String> {
        let (err, text) = self.call(tool, args);
        assert!(!err, "{tool} failed:\n{text}");
        text.lines().map(String::from).collect()
    }

    /// A call that must be refused; its text.
    pub fn refused(&self, tool: &str, args: Value) -> String {
        let (err, text) = self.call(tool, args);
        assert!(err, "{tool} was not refused:\n{text}");
        text
    }

    pub fn start(&self, name: &str, brief: &str) -> Vec<String> {
        self.ok("worker_start", json!({"name": name, "cwd": self.repo, "brief": brief}))
    }

    pub fn notes_dir(&self) -> PathBuf {
        self.repo.join(".claude/session-bridge-notes")
    }

    pub fn meta(&self, name: &str) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.notes_dir().join("workers").join(name).join("meta.json")).unwrap()).unwrap()
    }

    pub fn pane(&self, name: &str) -> u32 {
        self.meta(name)["pane"].as_u64().unwrap() as u32
    }

    pub fn state(&self, name: &str) -> Value {
        self.m.pane(self.pane(name)).map(|p| p.state()).unwrap_or(json!({"proc": "gone", "ui": "gone"}))
    }

    pub fn until(&self, what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(25);
        while Instant::now() < end {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("timeout: {what}");
    }

    /// The pane is idle and has been for a while (a turn that just ended still shows as busy for a moment).
    pub fn settle(&self, name: &str) {
        self.until("idle", || {
            let s = self.state(name);
            // (the fake claude logs a submitted message before it redraws: until then its box still shows the message as a draft)
            s["ui"] == "idle" && s["since_ms"].as_u64().unwrap_or(0) > 600 && s["draft"] != json!(true)
        });
    }

    /// What the fake claude received, in order.
    pub fn typed(&self) -> Vec<String> {
        std::fs::read_to_string(self.root().join("claude.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap()["text"].as_str().unwrap().to_string())
            .collect()
    }

    pub fn env_dump(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.root().join("claude-env.json")).unwrap()).unwrap()
    }
}

impl Drop for H {
    fn drop(&mut self) {
        for p in self.m.panes() {
            let _ = self.m.kill(p.id, true, true);
        }
    }
}

pub fn fields(lines: &[String], tag: &str) -> Vec<Vec<String>> {
    lines.iter().filter(|l| l.split('\t').next() == Some(tag)).map(|l| l.split('\t').map(String::from).collect()).collect()
}
