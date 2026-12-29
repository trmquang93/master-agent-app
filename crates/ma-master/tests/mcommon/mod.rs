//! A daemon (Manager + the REAL layers of `ma_master::assemble` over real ma-notes in a throwaway git repo) with two master panes (each with the
//! session id its hooks "reported"), a fake claude TUI for workers, and the skill's Python as an optional oracle.
#![allow(dead_code)]
use ma_core::{Config, Manager};
use ma_master::{assemble, Assembled, MasterOpts, Slots, WorkerCfg};
use ma_proto::tool::{CallCtx, NoTools, Role, ToolLayer};
use ma_proto::SpawnReq;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const SID: &str = "sidone-0000-0000-0000-000000000001";
pub const SID2: &str = "sidtwo-0000-0000-0000-000000000002";

pub struct G {
    pub dir: tempfile::TempDir,
    pub m: Arc<Manager>,
    pub a: Assembled,
    pub repo: PathBuf,
    pub master: CallCtx,
    pub other: CallCtx,
}

pub fn fake_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude_tui.py")
}

fn worker_cfg(root: &Path, accounts: Option<ma_master::Accounts>) -> WorkerCfg {
    WorkerCfg {
        words: ma_master::worker_hints::Words::Tool,
        ready_wait: Duration::from_secs(10),
        busy_send_s: 0.0,
        busy_file_s: 0.0,
        home: Some(root.to_path_buf()),
        claude: Some(vec!["python3".into(), "-I".into(), fake_path().display().to_string()]),
        accounts,
        ..WorkerCfg::default()
    }
}

fn assembled(m: &Arc<Manager>, repo: &Path, cfg: WorkerCfg) -> Assembled {
    let mut opts = MasterOpts::new(repo, None);
    opts.claude_cmd = Some(vec!["/usr/bin/false".into()]); // no `claude agents`: the plain CLI's session list is just absent
    opts.worker_cfg = Some(cfg);
    assemble(m.clone(), opts, Slots::default(), Arc::new(NoTools))
}

pub fn git_init(repo: &Path) {
    std::fs::create_dir_all(repo).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).arg(repo).status().unwrap().success());
}

impl G {
    pub fn new() -> G {
        G::build(false, None)
    }

    /// With the saved commands of a home screen, for `worker_start account=`.
    pub fn with_accounts(accounts: ma_master::Accounts) -> G {
        G::build(false, Some(accounts))
    }

    /// The window restarts over the same notes: the prompts the user typed are forgotten, what is on disk stays.
    pub fn restart(&mut self, accounts: ma_master::Accounts) {
        let cfg = worker_cfg(&self.root(), Some(accounts));
        self.a = assembled(&self.m, &self.repo, cfg);
    }

    /// A project folder with NO .git: only its `.claude/session-bridge-notes/config.json`; the daemon runs in that folder.
    pub fn no_git() -> G {
        G::build(true, None)
    }

    fn build(no_git: bool, accounts: Option<ma_master::Accounts>) -> G {
        // the user's global gitignore (it may ignore .claude) must not decide whether the notes need a .git/info/exclude entry
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
            std::env::set_var("GIT_CONFIG_SYSTEM", "/dev/null");
        });
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let hook = root.join("hook");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_hook.py"), &hook).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = root.join("repo");
        if no_git {
            std::fs::create_dir_all(&repo).unwrap();
            let notes = repo.join(".claude/session-bridge-notes");
            std::fs::create_dir_all(&notes).unwrap();
            std::fs::write(notes.join("config.json"), json!({"repo": repo}).to_string()).unwrap();
        } else {
            git_init(&repo);
        }
        let sock = root.join("s.sock");
        let m = Manager::new(Config { exe: hook, sock: Some(sock.clone()), paste_pause_ms: 150, ..Config::default() });
        let a = assembled(&m, &repo, worker_cfg(&root, accounts));
        let mut env: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in [
            ("PATH", std::env::var("PATH").unwrap()),
            ("HOME", root.display().to_string()),
            ("FAKE_LOG", root.join("claude.log").display().to_string()),
            ("FAKE_HOOKS", "1".into()),
            ("FAKE_WORK_S", "1".into()),
            ("FAKE_ANSWER", "all done".into()),
        ] {
            env.insert(k.into(), v);
        }
        let mk = |name: &str, sid: &str| {
            let p = m.spawn(SpawnReq { name: name.into(), argv: vec!["sleep".into(), "600".into()], cwd: root.display().to_string(), env: env.clone(), ..SpawnReq::default() }).unwrap();
            p.on_hook("SessionStart", &json!({"session_id": sid}));
            CallCtx { role: Role::Master, pane: p.id }
        };
        let master = mk("master", SID);
        let other = mk("master2", SID2);
        m.master.store(master.pane, std::sync::atomic::Ordering::SeqCst);
        let g = G { dir, m, a, repo, master, other };
        let router = &g.a.router;
        let _ = router;
        g
    }

    pub fn root(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path()).unwrap()
    }

    pub fn notes_dir(&self) -> PathBuf {
        self.repo.join(".claude/session-bridge-notes")
    }

    pub fn call_as(&self, ctx: &CallCtx, tool: &str, args: Value) -> (bool, String) {
        let o = self.a.router.call(ctx, tool, &args);
        (o.is_error, o.text)
    }

    pub fn call(&self, tool: &str, args: Value) -> (bool, String) {
        self.call_as(&self.master, tool, args)
    }

    pub fn ok(&self, tool: &str, args: Value) -> Vec<String> {
        let (err, text) = self.call(tool, args);
        assert!(!err, "{tool} failed:\n{text}");
        text.lines().map(String::from).collect()
    }

    pub fn refused(&self, tool: &str, args: Value) -> String {
        let (err, text) = self.call(tool, args);
        assert!(err, "{tool} was not refused:\n{text}");
        text
    }

    /// The user types `text` in the master pane (claude's UserPromptSubmit hook, then the record that says they typed it).
    pub fn user_types(&self, ctx: &CallCtx, text: &str) {
        self.submits(ctx, text, Some(json!({"type": "user", "origin": {"kind": "human"}, "message": {"role": "user", "content": text}})));
    }

    /// A prompt is submitted in the master pane: the UserPromptSubmit hook, then `record` in its transcript (None: never written).
    pub fn submits(&self, ctx: &CallCtx, text: &str, record: Option<Value>) {
        let transcript = self.dir.path().join(format!("transcript-{}.jsonl", ctx.pane));
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&transcript).unwrap();
        let payload = json!({"prompt": text, "transcript_path": transcript});
        self.m.pane(ctx.pane).unwrap().on_hook("UserPromptSubmit", &payload);
        self.a.router.on_hook(ctx, "UserPromptSubmit", &payload);
        if let Some(r) = record {
            std::io::Write::write_all(&mut file, format!("{r}\n").as_bytes()).unwrap();
        }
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

    pub fn worker_ctx(&self, name: &str) -> CallCtx {
        let meta: Value = serde_json::from_str(&std::fs::read_to_string(self.notes_dir().join("workers").join(name).join("meta.json")).unwrap()).unwrap();
        CallCtx { role: Role::Worker, pane: meta["pane"].as_u64().unwrap() as u32 }
    }
}

impl Drop for G {
    fn drop(&mut self) {
        for p in self.m.panes() {
            let _ = self.m.kill(p.id, true, true);
        }
    }
}

pub fn fields(lines: &[String], tag: &str) -> Vec<Vec<String>> {
    lines.iter().filter(|l| l.split('\t').next() == Some(tag)).map(|l| l.split('\t').map(String::from).collect()).collect()
}

// ---- the skill's Python as the oracle -------------------------------------------------------------------------------------------

/// The interpreter of the oracle: MA_ORACLE_PYTHON, else python3 (needs 3.11+: fromisoformat takes a trailing Z).
pub fn python() -> String {
    std::env::var("MA_ORACLE_PYTHON").unwrap_or_else(|_| "python3".into())
}

pub fn oracle_dir() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var("MA_ORACLE_DIR").unwrap_or_else(|_| "/nonexistent/oracle-dir".into()));
    if !d.join("bridge.py").is_file() {
        eprintln!("SKIPPED live oracle: the skill folder is absent");
        return None;
    }
    let out = Command::new(python()).args(["-I", "-c", "import sys; print(sys.version_info[0], sys.version_info[1])"]).output().ok()?;
    let t = String::from_utf8_lossy(&out.stdout).to_string();
    let v: Vec<u32> = t.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    if v.len() < 2 || (v[0], v[1]) < (3, 11) {
        eprintln!("SKIPPED live oracle: {} is Python {t:?}, the skill needs 3.11+ (set MA_ORACLE_PYTHON)", python());
        return None;
    }
    Some(d)
}

/// One skill command in `repo` as session `sid` (home is private, claude agents is absent): its stdout lines (stderr too).
pub fn skill(dir: &Path, repo: &Path, home: &Path, sid: &str, script: &str, args: &[&str]) -> Vec<String> {
    let o = Command::new(python())
        .arg("-I")
        .arg(dir.join(script))
        .args(args)
        .current_dir(repo)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home)
        .env("CLAUDE_CODE_SESSION_ID", sid)
        .env("BRIDGE_CLAUDE", "/usr/bin/false")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    let mut t = String::from_utf8_lossy(&o.stdout).to_string();
    t.push_str(&String::from_utf8_lossy(&o.stderr));
    t.lines().map(String::from).collect()
}

/// Lines with what differs between two runs made equal: the repo path, minute stamps.
pub fn normalize(lines: &[String], repo: &Path) -> Vec<String> {
    let re = regex::Regex::new(r"\d{4}-\d\d-\d\d \d\d:\d\d").unwrap();
    let real = std::fs::canonicalize(repo).unwrap().display().to_string();
    lines.iter().map(|l| re.replace_all(&l.replace(&real, "<R>"), "<TS>").into_owned()).collect()
}
