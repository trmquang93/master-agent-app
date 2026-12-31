//! Shared by tests/events.rs and tests/sweep.rs: a daemon whose master pane is a fake claude TUI (so it has an input box, a draft, busy and
//! idle like the real one), a worker layer and the events layer, plus a git fixture for the PR lane with a fake gh / glab on PATH.
#![allow(dead_code)]
use ma_core::{server, Config, Manager};
use ma_master::{EventsCfg, EventsLayer, FakeNotes, PrCfg, WorkerCfg, WorkerLayer};
use ma_proto::tool::{CallCtx, Role, Router, ToolLayer};
use ma_proto::SpawnReq;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const FOCUS: &str = "web-aaaa";

pub fn fake_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude_tui.py")
}

pub fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(25);
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timeout: {what}");
}

pub fn fast_cfg() -> EventsCfg {
    EventsCfg {
        tick: Duration::from_millis(50),
        coalesce: Duration::from_millis(300),
        settle: Duration::from_millis(400),
        pr_every: Duration::ZERO,
        due_every: Duration::from_secs(3600),
        memory_every: Duration::from_millis(200),
        ..EventsCfg::default()
    }
}

pub struct E {
    pub dir: tempfile::TempDir,
    pub m: Arc<Manager>,
    pub notes: Arc<FakeNotes>,
    pub workers: WorkerLayer,
    pub events: EventsLayer,
    pub master: u32,
    pub repo: PathBuf,
    pub master_env: BTreeMap<String, String>,
    pub worker_env: BTreeMap<String, String>,
}

impl E {
    pub fn new() -> E {
        E::with(&[], &[], fast_cfg())
    }

    /// extra environment of the fake master and of the fake workers, and the events configuration
    pub fn with(master_extra: &[(&str, &str)], worker_extra: &[(&str, &str)], cfg: EventsCfg) -> E {
        E::build(master_extra, worker_extra, cfg, false)
    }

    /// The master's claude runs the background hook that wakes it with the events.
    pub fn waking(master_extra: &[(&str, &str)]) -> E {
        E::build(master_extra, &[], EventsCfg { confirm: Duration::from_millis(1500), ..fast_cfg() }, true)
    }

    /// A master pane that is Codex (tests/fake_codex.py, the real TUI screens, hooks read from the window's own profile).
    pub fn codex_master(master_extra: &[(&str, &str)], worker_extra: &[(&str, &str)], cfg: EventsCfg) -> E {
        E::build_with(master_extra, worker_extra, cfg, false, true)
    }

    fn build(master_extra: &[(&str, &str)], worker_extra: &[(&str, &str)], cfg: EventsCfg, wake_events: bool) -> E {
        E::build_with(master_extra, worker_extra, cfg, wake_events, false)
    }

    fn build_with(master_extra: &[(&str, &str)], worker_extra: &[(&str, &str)], cfg: EventsCfg, wake_events: bool, codex: bool) -> E {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let hook = root.join("hook");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_hook.py"), &hook).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let sock = root.join("s.sock");
        let m = Manager::new(Config { exe: hook.clone(), sock: Some(sock.clone()), paste_pause_ms: 150, wake_events, ..Config::default() });
        let notes = Arc::new(FakeNotes::new(repo.join(".claude/session-bridge-notes"), FOCUS));
        let base = |log: &str| -> BTreeMap<String, String> {
            let mut env = BTreeMap::new();
            for (k, v) in [
                ("PATH", std::env::var("PATH").unwrap()),
                ("HOME", root.display().to_string()),
                ("FAKE_LOG", root.join(log).display().to_string()),
                ("FAKE_HOOKS", "1".into()),
                ("FAKE_FULL_PROMPT", "1".into()),
                ("FAKE_WORK_S", "1.5".into()),
                ("FAKE_ANSWER", "all done".into()),
            ] {
                env.insert(k.into(), v);
            }
            env
        };
        let (mut master_env, mut worker_env) = (base("master.log"), base("workers.log"));
        master_env.insert("FAKE_ANSWER".into(), "master saw it".into());
        master_env.insert("FAKE_SOURCE".into(), "resume".into()); // a startup would make the window type its own SESSION message
        master_env.insert("FAKE_TRANSCRIPT".into(), root.join("master.jsonl").display().to_string());
        for (k, v) in master_extra {
            master_env.insert((*k).into(), v.replace("@ROOT", &root.display().to_string()));
        }
        for (k, v) in worker_extra {
            worker_env.insert((*k).into(), (*v).into());
        }
        let mut cfg = cfg;
        if let Some(p) = cfg.pr.path.as_mut() {
            *p = p.replace("@ROOT", &root.display().to_string());
        }
        let events = EventsLayer::new(m.clone(), notes.clone());
        let slot: Arc<Mutex<Option<WorkerLayer>>> = Arc::new(Mutex::new(None));
        let s2 = slot.clone();
        let events = events.with_cfg(cfg);
        events.set_status(move |n| s2.lock().unwrap().as_ref().map(|w| w.status_lines(Some(n))).unwrap_or_default());
        let wcfg = WorkerCfg {
            words: ma_master::worker_hints::Words::Tool,
            ready_wait: Duration::from_secs(10),
            busy_send_s: 0.0,
            busy_file_s: 0.0,
            home: Some(root.clone()),
            base_env: Some(worker_env.clone()),
            claude: Some(vec!["python3".into(), "-I".into(), fake_path().display().to_string()]),
            ..WorkerCfg::default()
        };
        let workers = WorkerLayer::new(m.clone(), notes.clone()).with_cfg(wcfg).with_events(Arc::new(events.clone()));
        *slot.lock().unwrap() = Some(workers.clone());
        let w2 = workers.clone();
        events.set_held_brief(move |n| w2.type_held(n));
        let router = Router::new()
            .route(WorkerLayer::TOOLS, Arc::new(workers.clone()))
            .route(EventsLayer::TOOLS, Arc::new(events.clone()))
            .hook(Arc::new(workers.clone()))
            .hook(Arc::new(events.clone()));
        server::serve_with(m.clone(), server::bind(&sock).unwrap(), Arc::new(router));
        let (argv, agent, session) = if codex {
            let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_codex.py");
            let base = vec!["python3".to_string(), "-I".into(), fake.display().to_string()];
            let penv: BTreeMap<String, String> = [("PATH", std::env::var("PATH").unwrap()), ("HOME", root.display().to_string())].map(|(k, v)| (k.to_string(), v)).into();
            ma_agent::codex::profile::ensure(&base, &hook, &penv).unwrap();
            let mut a = base;
            a.extend(["-p", "master-agent", "--no-daemon", "-s", "workspace-write", "-a", "on-request"].map(String::from));
            (a, ma_proto::AgentKind::Codex, Some("msid-codex".to_string()))
        } else {
            (vec!["python3".into(), "-I".into(), fake_path().display().to_string(), "--settings".into(), m.master_hook_settings()], ma_proto::AgentKind::Claude, None)
        };
        let master = m
            .spawn(SpawnReq { name: "master".into(), argv, cwd: root.display().to_string(), env: master_env.clone(), agent, session, ..SpawnReq::default() })
            .unwrap()
            .id;
        m.master.store(master, std::sync::atomic::Ordering::SeqCst);
        let e = E { dir, m, notes, workers, events, master, repo, master_env, worker_env };
        e.until("the master shows its input box", || e.master_state()["ui"] == "idle");
        e
    }

    pub fn root(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path()).unwrap()
    }

    pub fn until(&self, what: &str, f: impl Fn() -> bool) {
        until(what, f)
    }

    pub fn master_state(&self) -> Value {
        self.m.pane(self.master).unwrap().state()
    }

    pub fn mctx(&self) -> CallCtx {
        CallCtx { role: Role::Master, pane: self.master }
    }

    pub fn start(&self, name: &str, brief: &str) -> String {
        let o = self.workers.call(&self.mctx(), "worker_start", &json!({"name": name, "cwd": self.repo, "brief": brief}));
        assert!(!o.is_error, "{}", o.text);
        o.text
    }

    pub fn start_job(&self, name: &str, brief: &str) {
        let o = self.workers.call(&self.mctx(), "worker_start", &json!({"name": name, "cwd": self.repo, "brief": brief, "job": true}));
        assert!(!o.is_error, "{}", o.text);
    }

    pub fn notes_dir(&self) -> PathBuf {
        self.repo.join(".claude/session-bridge-notes")
    }

    pub fn worker_pane(&self, name: &str) -> u32 {
        let meta: Value = serde_json::from_str(&std::fs::read_to_string(self.notes_dir().join("workers").join(name).join("meta.json")).unwrap()).unwrap();
        meta["pane"].as_u64().unwrap() as u32
    }

    pub fn wctx(&self, name: &str) -> CallCtx {
        CallCtx { role: Role::Worker, pane: self.worker_pane(name) }
    }

    /// What the fake master received, in order (one entry per submitted message).
    pub fn master_got(&self) -> Vec<String> {
        texts(&self.root().join("master.log"))
    }

    pub fn workers_got(&self) -> Vec<String> {
        texts(&self.root().join("workers.log"))
    }

    pub fn events_file(&self) -> String {
        std::fs::read_to_string(self.notes_dir().join("state/events.jsonl")).unwrap_or_default()
    }

    /// tag lines of everything on the bus
    pub fn bus_lines(&self) -> Vec<String> {
        self.events.bus().since(0).iter().map(|e| e.line()).collect()
    }
}

impl Drop for E {
    fn drop(&mut self) {
        self.events.stop();
        for p in self.m.panes() {
            let _ = self.m.kill(p.id, true, true);
        }
    }
}

pub fn texts(p: &Path) -> Vec<String> {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["text"].as_str().unwrap().to_string())
        .collect()
}

// -- the PR lane fixture ------------------------------------------------------------------------------------------------------
pub fn sh(dir: &Path, cmd: &str) -> String {
    let o = Command::new("sh").arg("-c").arg(cmd).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "{cmd}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

pub struct Fixture {
    pub root: PathBuf,
    _dir: Option<tempfile::TempDir>,
    pub repo: PathBuf,
    pub notes: PathBuf,
    pub bin: PathBuf,
    pub data: PathBuf,
}

const FAKE_TOOL: &str = "#!/bin/sh\necho \"$@\" >> \"DATA/calls\"\n[ -f \"DATA/sleep\" ] && sleep $(cat \"DATA/sleep\")\n[ -f \"DATA/fail\" ] && { cat \"DATA/fail\" >&2; exit 1; }\ncase \"$*\" in *--merged*) cat \"DATA/NAME-merged.json\" 2>/dev/null || echo '[]' ;; *) cat \"DATA/NAME.json\" ;; esac\n";

impl Fixture {
    /// A repo with an origin URL, worktrees for two branches, a notes folder with the focus and three workers. host: the origin's host.
    pub fn new(host: &str) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        Fixture::at(root, host, Some(dir))
    }

    /// The same inside an existing folder (the E harness's root: its repo/ and notes are the ones the events layer reads).
    pub fn at(root: PathBuf, host: &str, dir: Option<tempfile::TempDir>) -> Fixture {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        sh(&repo, "git init -q -b main && git config user.email a@b.c && git config user.name n && echo a > f.txt && git add f.txt && git commit -q -m init");
        sh(&repo, &format!("git remote add origin https://{host}/o/r.git"));
        sh(&repo, "git worktree add -q ../wt-a -b feat-a && git worktree add -q ../wt-c -b feat-c");
        let (bin, data) = (root.join("bin"), root.join("data"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        for n in ["gh", "glab"] {
            let p = bin.join(n);
            std::fs::write(&p, FAKE_TOOL.replace("DATA", &data.display().to_string()).replace("NAME", n)).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let notes = repo.join(".claude/session-bridge-notes");
        let f = Fixture { root, _dir: dir, repo, notes, bin, data };
        f.write_notes();
        f
    }

    pub fn root(&self) -> PathBuf {
        self.root.clone()
    }

    fn write_notes(&self) {
        let w = |p: &str, v: Value| {
            let p = self.notes.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, serde_json::to_string_pretty(&v).unwrap()).unwrap();
        };
        let r = self.root();
        w("config.json", json!({"repo": self.repo, "bot": "review-bot"}));
        let now = "2026-12-16T10:00:00Z";
        w(
            &format!("focus/{FOCUS}/focus.json"),
            json!({
                "id": FOCUS, "title": "web",
                "session": {"host": "cli_master-session", "cli": "master-session", "app": "unknown", "attached": now, "heartbeat": now},
                "past_sessions": [], "claims": [], "past_work": [],
                "workers": [
                    {"id": "cli_sid-api", "name": "api", "prs": [7], "branch": "feat-a", "worktree": r.join("wt-a")},
                    {"id": "cli_sid-web", "name": "web", "prs": [], "branch": "feat-b"},
                    {"id": "cli_sid-docs", "name": "docs", "prs": [], "branch": "feat-c", "worktree": r.join("wt-c")},
                ],
            }),
        );
        w(&format!("focus/{FOCUS}/state/sweep-state.json"), json!({}));
    }

    pub fn state_path(&self) -> PathBuf {
        self.notes.join(format!("focus/{FOCUS}/state/sweep-state.json"))
    }

    pub fn state(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.state_path()).unwrap()).unwrap()
    }

    pub fn set_prs(&self, tool: &str, v: Value) {
        std::fs::write(self.data.join(format!("{tool}.json")), v.to_string()).unwrap();
    }

    pub fn path(&self) -> String {
        format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap())
    }

    pub fn cfg(&self) -> PrCfg {
        PrCfg { path: Some(self.path()), ..PrCfg::default() }
    }

    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.data.join("calls")).unwrap_or_default().lines().map(String::from).collect()
    }
}

/// A gh pr as gh prints it.
pub fn pr(number: i64, title: &str, branch: &str, head: &str, state: &str) -> Value {
    json!({"number": number, "title": title, "isDraft": false, "mergeable": "MERGEABLE", "headRefName": branch, "headRefOid": head,
           "state": state, "mergedAt": null, "mergeCommit": null, "reviews": [], "statusCheckRollup": []})
}
