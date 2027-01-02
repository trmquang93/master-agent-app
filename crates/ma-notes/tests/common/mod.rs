//! Shared by the ma-notes tests: a sandbox with two copies of one notes folder (one for the skill's
//! Python, one for this crate), a mini command line that runs the same argv through both, and the
//! comparison of what they print and write.
#![allow(dead_code)]

use ma_notes::focus::{OwnArgs, SessionsArg};
use ma_notes::json::Value as Nv;
use ma_notes::{Clock, Me, Notes};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const T0: i64 = 1797330158; // 2026-12-15T10:22:38Z
pub const OFFSET: i64 = 7 * 3600; // the fake local zone: UTC+7, so local and UTC stamps differ
pub const CONFIG_REPO: &str = "/work/project";

/// The interpreter of every Python oracle: MA_ORACLE_PYTHON, else `python3` on PATH.
pub fn python() -> String {
    std::env::var("MA_ORACLE_PYTHON").unwrap_or_else(|_| "python3".into())
}

/// The oracle needs Python 3.11+: `datetime.fromisoformat` takes a trailing "Z" from there on, and an older one
/// would answer None where the skill (written for a newer one) gives a time. None (with the reason) when it is older.
pub fn python_unfit() -> Option<String> {
    let out = Command::new(python())
        .args(["-I", "-c", "import sys; print(sys.version_info[0], sys.version_info[1], sys.version.split()[0])"])
        .output();
    let text = match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => return Some(format!("{} does not run", python())),
    };
    let mut it = text.split_whitespace();
    let (major, minor): (u32, u32) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?);
    let ver = it.next().unwrap_or("?");
    ((major, minor) < (3, 11))
        .then(|| format!("{} {ver} lacks fromisoformat Z support, set MA_ORACLE_PYTHON", python()))
}

pub fn skill_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(
        std::env::var("MA_SKILL_DIR")
            .unwrap_or_else(|_| "/nonexistent/oracle-dir".into()),
    );
    if !dir.join("focus.py").is_file() {
        return None;
    }
    if let Some(why) = python_unfit() {
        eprintln!("SKIPPED: python3 oracle unusable: {why}");
        return None;
    }
    Some(dir)
}

/// Skips the calling test (with a note) when the skill's Python is not on this machine.
#[macro_export]
macro_rules! need_skill {
    () => {
        match common::skill_dir() {
            Some(d) => d,
            None => {
                eprintln!("SKIPPED: the master-agent skill (Python oracle) is not on this machine");
                return;
            }
        }
    };
}

pub fn support(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/support")
        .join(name)
}

#[derive(Clone, Debug)]
pub struct Who {
    pub label: &'static str,
    pub host_session: Option<&'static str>,
    pub cli_session: Option<&'static str>,
    pub app_dir: Option<&'static str>,
}

impl Who {
    pub fn cli(label: &'static str, id: &'static str) -> Who {
        Who {
            label,
            host_session: None,
            cli_session: Some(id),
            app_dir: None,
        }
    }
    pub fn app(label: &'static str, host: &'static str, app: &'static str) -> Who {
        Who {
            label,
            host_session: Some(host),
            cli_session: Some("c0ffee"),
            app_dir: Some(app),
        }
    }
    fn vars(&self) -> Vec<(String, String)> {
        let mut v = vec![];
        if let Some(h) = self.host_session {
            v.push(("CLAUDE_CODE_HOST_SESSION_ID".to_string(), h.to_string()));
        }
        if let Some(c) = self.cli_session {
            v.push(("CLAUDE_CODE_SESSION_ID".to_string(), c.to_string()));
        }
        if let Some(a) = self.app_dir {
            v.push((
                "CLAUDE_CODE_EXECPATH".to_string(),
                format!("/Users/x/Library/Application Support/{a}/claude-code/1.0/claude"),
            ));
        }
        v
    }
    pub fn me(&self) -> Me {
        let vars = self.vars();
        Me::from_lookup(|k| {
            vars.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        })
        .unwrap()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Out {
    pub lines: Vec<String>,
    pub code: i32,
}

pub struct Sandbox {
    pub tmp: tempfile::TempDir,
    pub root: PathBuf,
}

pub struct Side {
    pub name: &'static str,
    pub root: PathBuf,
    pub notes: PathBuf,
    pub home: PathBuf,
}

impl Sandbox {
    pub fn new() -> Sandbox {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        Sandbox { tmp, root }
    }

    /// An empty notes folder with the skill's config.json (the repo it belongs to is fixed, so both sides match).
    pub fn side(&self, name: &'static str) -> Side {
        let root = self.root.join(name);
        let notes = root.join("proj/.claude/session-bridge-notes");
        let home = root.join("home");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(
            notes.join("config.json"),
            ma_notes::pyjson::dump_indent1(&ma_notes::json!({ "repo": CONFIG_REPO })),
        )
        .unwrap();
        Side {
            name,
            root,
            notes,
            home,
        }
    }
}

/// Every file below `root`, by relative path.
pub fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, root, out);
            } else {
                out.insert(
                    p.strip_prefix(root).unwrap().to_string_lossy().into_owned(),
                    std::fs::read(&p).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
            let m = std::fs::metadata(&src).unwrap().modified().unwrap();
            let _ = std::fs::File::options()
                .write(true)
                .open(&dst)
                .and_then(|f| f.set_modified(m));
        }
    }
}

// -- running one command --------------------------------------------------------
pub fn run_py(skill: &Path, side: &Side, who: &Who, at: i64, argv: &[&str]) -> Out {
    let (module, sub, rest) = (argv[0], argv[1], &argv[2..]);
    let mut cmd = Command::new(python());
    cmd.env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", &side.home)
        .env(
            "BRIDGE_REGISTRY",
            side.home.join(".claude/session-bridge/bridges.json"),
        )
        .env(
            "BRIDGE_CLAUDE",
            format!(
                "{} {}",
                support("fake_claude.sh").display(),
                side.home.join("claude-fails").display()
            ),
        )
        .env("FAKE_NOW", (T0 + at).to_string())
        .env("FAKE_LOCAL_OFFSET", OFFSET.to_string())
        .args(["-I", "-B"])
        .arg(support("driver.py"))
        .arg(skill)
        .arg(module)
        .arg(sub)
        .arg("--notes")
        .arg(&side.notes)
        .args(rest);
    for (k, v) in who.vars() {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("python3 runs");
    let mut lines: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(String::from)
        .collect();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.trim().is_empty() {
        lines.push(format!("STDERR {}", err.trim()));
    }
    Out {
        lines,
        code: out.status.code().unwrap_or(-1),
    }
}

pub fn notes_for(side: &Side, at: i64) -> Notes {
    let mut n = Notes::open(side.notes.to_str().unwrap())
        .unwrap()
        .with_clock(Clock::Fixed {
            unix: T0 + at,
            local_offset: OFFSET,
        });
    n.claude_cmd = vec![
        support("fake_claude.sh").to_string_lossy().into_owned(),
        side.home
            .join("claude-fails")
            .to_string_lossy()
            .into_owned(),
    ];
    n.home = side.home.clone();
    n.claude_config_dir = None;
    n
}

fn opt(rest: &[&str], flag: &str) -> Option<String> {
    rest.iter()
        .position(|a| *a == flag)
        .and_then(|i| rest.get(i + 1))
        .map(|s| s.to_string())
}
fn multi(rest: &[&str], flag: &str) -> Vec<String> {
    rest.iter()
        .enumerate()
        .filter(|(_, a)| **a == flag)
        .filter_map(|(i, _)| rest.get(i + 1))
        .map(|s| s.to_string())
        .collect()
}
fn has(rest: &[&str], flag: &str) -> bool {
    rest.contains(&flag)
}
fn sessions_arg(rest: &[&str]) -> ma_notes::Result<SessionsArg> {
    match opt(rest, "--sessions") {
        None => Ok(SessionsArg::Auto),
        Some(f) => SessionsArg::from_json(&std::fs::read_to_string(&f).unwrap()),
    }
}

/// The skill's command line, run through this crate.
pub fn dispatch(n: &Notes, me: &Me, argv: &[&str]) -> ma_notes::Result<Vec<String>> {
    let (module, sub, rest) = (argv[0], argv[1], &argv[2..]);
    match (module, sub) {
        ("focus", "join") => n.join(
            me,
            opt(rest, "--title").as_deref(),
            has(rest, "--new"),
            &sessions_arg(rest)?,
        ),
        ("focus", "list") => n.list(me, &sessions_arg(rest)?),
        ("focus", "attach") => n.attach(me, rest[0], has(rest, "--force"), &sessions_arg(rest)?),
        ("focus", "own") => n.own(
            me,
            &OwnArgs {
                worker: opt(rest, "--worker").unwrap(),
                name: opt(rest, "--name"),
                worktree: opt(rest, "--worktree"),
                branch: opt(rest, "--branch"),
                repo: opt(rest, "--repo"),
                pr: multi(rest, "--pr")
                    .iter()
                    .map(|s| s.parse().unwrap())
                    .collect(),
                docs_pr: multi(rest, "--docs-pr")
                    .iter()
                    .map(|s| s.parse().unwrap())
                    .collect(),
                remove: has(rest, "--remove"),
            },
        ),
        ("focus", "move") => n.move_worker(
            me,
            &opt(rest, "--worker").unwrap(),
            &opt(rest, "--to").unwrap(),
        ),
        ("focus", "claim") => n.claim(me, &opt(rest, "--name").unwrap(), &multi(rest, "--path")),
        ("focus", "release") => n.release_claim(
            me,
            opt(rest, "--name").as_deref(),
            opt(rest, "--worker").as_deref(),
        ),
        ("focus", "prune") => n.prune(me, &sessions_arg(rest)?),
        ("focus", "heartbeat") => n.heartbeat(me),
        ("focus", "duty") => n.duty(me),
        ("items", "add") => n.items_add(
            me,
            &opt(rest, "--kind").unwrap(),
            opt(rest, "--session").as_deref(),
            opt(rest, "--due").as_deref(),
            None,
            rest.last().unwrap(),
        ),
        ("items", "done") => {
            n.items_done(me, &rest.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        }
        ("items", "list") => n.items_list(me),
        ("items", "render") => n.items_render(me).map(|_| vec![]),
        ("memory", "add") => n.memory_add(me, &opt(rest, "--kind").unwrap(), rest.last().unwrap()),
        ("memory", "lock") => n.memory_lock(me),
        ("memory", "unlock") => n.memory_unlock(me, opt(rest, "--changed").as_deref()),
        _ => panic!("unknown command {argv:?}"),
    }
}

pub fn run_rs(side: &Side, who: &Who, at: i64, argv: &[&str]) -> Out {
    let n = notes_for(side, at);
    match dispatch(&n, &who.me(), argv) {
        Ok(lines) => Out { lines, code: 0 },
        Err(e) => Out {
            lines: e.lines(),
            code: 2,
        },
    }
}

// -- scenarios ------------------------------------------------------------------
pub enum Step {
    Cmd {
        who: Who,
        at: i64,
        argv: Vec<&'static str>,
    },
    /// Edits files the same way in both copies (unknown keys, seeded inbox lines, old mtimes ...).
    Setup(&'static str, Box<dyn Fn(&Side)>),
}

pub fn cmd(who: &Who, at: i64, argv: &[&'static str]) -> Step {
    Step::Cmd {
        who: who.clone(),
        at,
        argv: argv.to_vec(),
    }
}

/// Replace the folder's own path in output, so the two copies print the same.
fn norm(side: &Side, lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .map(|l| l.replace(side.notes.to_str().unwrap(), "<NOTES>"))
        .collect()
}

/// `@ROOT` in an argument is the side's own folder (a file both copies read).
fn subst(side: &Side, argv: &[&str]) -> Vec<String> {
    argv.iter()
        .map(|a| a.replace("@ROOT", side.root.to_str().unwrap()))
        .collect()
}

/// Edit a JSON file of a side in place, through this crate's own writer.
pub fn edit_json(path: &Path, f: impl FnOnce(&mut Nv)) {
    let mut v = ma_notes::json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    f(&mut v);
    std::fs::write(path, ma_notes::pyjson::dump_indent1(&v)).unwrap();
}

/// The only focus folder of a side.
pub fn only_focus(side: &Side) -> PathBuf {
    let dirs: Vec<_> = std::fs::read_dir(side.notes.join("focus"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    assert_eq!(dirs.len(), 1, "{dirs:?}");
    dirs[0].clone()
}

pub struct Record {
    pub steps: Vec<Value>,
    pub tree: BTreeMap<String, String>,
}

impl Record {
    pub fn to_json(&self) -> Value {
        json!({"steps": self.steps, "tree": self.tree})
    }
}

fn tree_text(side: &Side) -> BTreeMap<String, String> {
    tree(&side.notes)
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                String::from_utf8_lossy(&v).replace(side.notes.to_str().unwrap(), "<NOTES>"),
            )
        })
        .collect()
}

/// Runs the steps on a fresh notes folder with Rust only.
pub fn run_rust_only(steps: &[Step]) -> Record {
    let sb = Sandbox::new();
    let side = sb.side("rs");
    let mut rec = vec![];
    for step in steps {
        match step {
            Step::Setup(_, f) => f(&side),
            Step::Cmd { who, at, argv } => {
                let argv_s = subst(&side, argv);
                let refs: Vec<&str> = argv_s.iter().map(String::as_str).collect();
                let o = run_rs(&side, who, *at, &refs);
                rec.push(json!({"who": who.label, "at": at, "argv": argv, "code": o.code, "lines": norm(&side, &o.lines)}));
            }
        }
    }
    Record {
        steps: rec,
        tree: tree_text(&side),
    }
}

pub fn run_both(skill: &Path, steps: &[Step]) -> Record {
    run_both_opts(skill, steps, false)
}

fn first_diff(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

/// Runs the steps through the skill's Python and through this crate, one copy of the folder each, and
/// stops at the first step whose output or files differ. Returns the Python side's record.
/// `redact`: a mismatch reports only where it is, never the content (a copy of real notes).
pub fn run_both_opts(skill: &Path, steps: &[Step], redact: bool) -> Record {
    let sb = Sandbox::new();
    let (py, rs) = (sb.side("py"), sb.side("rs"));
    let mut rec = vec![];
    for (i, step) in steps.iter().enumerate() {
        match step {
            Step::Setup(_, f) => {
                f(&py);
                f(&rs);
            }
            Step::Cmd { who, at, argv } => {
                let (pa, ra) = (subst(&py, argv), subst(&rs, argv));
                let (pr, rr): (Vec<&str>, Vec<&str>) = (
                    pa.iter().map(String::as_str).collect(),
                    ra.iter().map(String::as_str).collect(),
                );
                let (p, r) = (
                    run_py(skill, &py, who, *at, &pr),
                    run_rs(&rs, who, *at, &rr),
                );
                let (pl, rl) = (norm(&py, &p.lines), norm(&rs, &r.lines));
                if redact {
                    assert!(
                        (&pl, p.code) == (&rl, r.code),
                        "step {i} {} {argv:?}: output differs (content hidden: real notes)",
                        who.label
                    );
                } else {
                    assert_eq!(
                        (&pl, p.code),
                        (&rl, r.code),
                        "step {i} {} {argv:?}: output differs (left = Python skill, right = Rust)",
                        who.label
                    );
                }
                let (tp, tr) = (tree_text(&py), tree_text(&rs));
                for k in tp.keys().chain(tr.keys()) {
                    if redact {
                        let (a, b) = (tp.get(k), tr.get(k));
                        assert!(a == b, "step {i} {} {argv:?}: file {k} differs at byte {} (content hidden: real notes)", who.label, first_diff(a.map(|s| s.as_bytes()).unwrap_or(&[]), b.map(|s| s.as_bytes()).unwrap_or(&[])));
                    } else {
                        assert_eq!(tp.get(k), tr.get(k), "step {i} {} {argv:?}: file {k} differs (left = Python skill, right = Rust)", who.label);
                    }
                }
                rec.push(
                    json!({"who": who.label, "at": at, "argv": argv, "code": p.code, "lines": pl}),
                );
            }
        }
    }
    Record {
        steps: rec,
        tree: tree_text(&py),
    }
}

pub fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}
