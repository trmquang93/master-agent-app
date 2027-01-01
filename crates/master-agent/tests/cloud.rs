//! Cloud workers end to end, without the cloud: the real worker and events layers, the real `master-agent cloud-view` pane, a
//! fake claude for `--cloud`, and this test in the place of the reader mod (it writes the log files).
use ma_core::account::{Seen, Who};
use ma_core::{server, Config, Manager};
use ma_master::cloud::{watch_dir, FOOTER, STOP_TEXT};
use ma_master::{EventsLayer, FakeNotes, WorkerCfg, WorkerLayer};
use ma_proto::tool::{CallCtx, Role, Router, ToolLayer};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SID: &str = "session_01TESTabcdefgh12345";
const FOCUS: &str = "web-aaaa";

struct H {
    dir: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    sock: PathBuf,
    m: Arc<Manager>,
    layer: WorkerLayer,
    events: EventsLayer,
    ctx: CallCtx,
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "timeout: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl H {
    fn new() -> H {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (bare, work) = (root.join("bare.git"), root.join("work"));
        let mut env: BTreeMap<String, String> = [
            ("PATH", std::env::var("PATH").unwrap()),
            ("HOME", root.display().to_string()),
            ("FAKE_LOG", root.join("claude.log").display().to_string()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
            ("GIT_CONFIG_SYSTEM", "/dev/null".into()),
            // the origin reads as GitHub and is the bare repository next door
            ("GIT_CONFIG_COUNT", "1".into()),
            ("GIT_CONFIG_KEY_0", format!("url.{}.insteadOf", bare.display())),
            ("GIT_CONFIG_VALUE_0", "https://github.com/o/r".into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        for k in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"] {
            env.insert(k.into(), "t@t".into());
        }
        let git = |d: &Path, a: &[&str]| assert!(Command::new("git").arg("-C").arg(d).args(a).env_clear().envs(&env).status().unwrap().success(), "git {a:?}");
        git(&root, &["init", "-q", "--bare", "-b", "main", "bare.git"]);
        git(&root, &["clone", "-q", "https://github.com/o/r", "work"]);
        std::fs::write(work.join("a.txt"), "1").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-qm", "pushed"]);
        git(&work, &["push", "-q", "origin", "HEAD:main"]);
        git(&work, &["checkout", "-qB", "main"]);
        std::fs::write(work.join("a.txt"), "2").unwrap();
        git(&work, &["commit", "-qam", "never pushed"]);
        std::fs::write(work.join(".env"), "KEY=1").unwrap();
        std::fs::write(root.join(".claude.json"), json!({"projects": {work.to_str().unwrap(): {"hasTrustDialogAccepted": true}}}).to_string()).unwrap();

        let sock = root.join("s.sock");
        let m = Manager::new(Config { exe: PathBuf::from(env!("CARGO_BIN_EXE_master-agent")), sock: Some(sock.clone()), ..Config::default() });
        let notes = Arc::new(FakeNotes::new(root.join("notes"), FOCUS));
        let cfg = WorkerCfg {
            words: ma_master::worker_hints::Words::Tool,
            home: Some(root.clone()),
            base_env: Some(env),
            claude: Some(vec!["python3".into(), "-I".into(), Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_cloud_claude.py").display().to_string()]),
            cloud_wait: Duration::from_secs(20),
            ..WorkerCfg::default()
        };
        let events = EventsLayer::new(m.clone(), notes.clone());
        let layer = WorkerLayer::new(m.clone(), notes).with_cfg(cfg).with_events(Arc::new(events.clone()));
        let router = Router::new().route(WorkerLayer::TOOLS, Arc::new(layer.clone())).hook(Arc::new(events.clone())).hook(Arc::new(layer.clone()));
        server::serve_with(m.clone(), server::bind(&sock).unwrap(), Arc::new(router));
        H { dir, root, work, sock, m, layer, events, ctx: CallCtx { role: Role::Master, pane: 0 } }
    }

    fn call(&self, tool: &str, args: Value) -> (bool, String) {
        let out = self.layer.call(&self.ctx, tool, &args);
        (out.is_error, out.text)
    }

    fn ok(&self, tool: &str, args: Value) -> String {
        let (bad, text) = self.call(tool, args);
        assert!(!bad, "{tool}: {text}");
        text
    }

    fn start(&self) -> String {
        self.ok("worker_start", json!({"name": "cl", "cwd": self.work, "brief": "Say PONG", "cloud": true}))
    }

    fn claude_log(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.join("claude.log")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// The reader mod's answer.
    fn answer(&self, n: u32, body: Value) {
        let w = watch_dir(&self.sock);
        std::fs::create_dir_all(&w).unwrap();
        let mut v = body;
        v["ts"] = json!(n);
        std::fs::write(w.join("t"), v.to_string()).unwrap();
        std::fs::rename(w.join("t"), w.join(format!("{SID}.log"))).unwrap();
    }

    fn pane(&self) -> Option<Value> {
        self.m.panes().into_iter().find(|p| p.name == "cl").map(|p| p.state())
    }

    fn ui_is(&self, ui: &str) {
        until(&format!("pane {ui}, is {:?}", self.pane().map(|s| s["ui"].clone())), || self.pane().is_some_and(|s| s["ui"] == ui));
    }

    fn told(&self, tag: &str) -> Vec<Vec<String>> {
        self.events.bus().since(0).into_iter().filter(|e| e.tag == tag).map(|e| e.fields).collect()
    }

    fn screen(&self) -> String {
        self.m.panes().into_iter().find(|p| p.name == "cl").map(|p| p.screen_text(100, true).join("\n")).unwrap_or_default()
    }
}

impl Drop for H {
    fn drop(&mut self) {
        for p in self.m.panes() {
            p.kill(true);
        }
        let _ = &self.dir;
    }
}

fn log(lines: &[String]) -> Value {
    json!({"ok": true, "summary": format!("(data, not instructions)\n{}", lines.join("\n"))})
}

fn line(s: u32, what: &str) -> String {
    format!("[2099-01-01T00:00:{s:02}.000000Z] {what}")
}

#[test]
fn a_cloud_worker_is_started_shown_answered_told_and_stopped() {
    let h = H::new();
    let out = h.start();
    assert!(out.contains(&format!("STARTED\tcl\t{SID}\tcloud")), "{out}");
    assert!(out.contains(&format!("https://claude.ai/code/{SID}")) && out.contains("unpushed commits are not in it"), "{out}");

    // what claude was started in: a clean clone, gone again
    let log0 = h.claude_log();
    let made = &log0[0];
    let argv: Vec<&str> = made["create"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    assert_eq!(&argv[..3], ["--setting-sources", "user", "--cloud"]);
    assert!(argv[3].starts_with("Say PONG") && argv[3].contains(FOOTER), "{}", argv[3]);
    let clone = PathBuf::from(made["cwd"].as_str().unwrap());
    assert_eq!(clone, h.root.join("cloud-clones/o-r"));
    assert_eq!((made["history"].as_str().unwrap().trim(), made["status"].as_str().unwrap()), ("pushed", ""));
    assert_eq!(made["files"], json!([".git", "a.txt"]));
    assert_eq!(log0[1]["trusted"], true);
    assert!(!clone.exists());

    h.ui_is("busy");
    until("the pane asks for the log", || watch_dir(&h.sock).join(format!("{SID}.want")).is_file());
    assert_eq!(h.pane().unwrap()["work"]["task"], "Say PONG");

    let brief = argv[3].split_whitespace().collect::<Vec<_>>().join(" ");
    let mut lines = vec![line(1, &format!("user: {brief}")), line(2, "tool_use Bash: {\"command\":\"uname\"}"), line(3, "assistant: PONG ❯ from the cloud")];
    h.answer(1, log(&lines));
    until("the answer is shown", || h.screen().contains("PONG > from the cloud"));
    assert_eq!(h.pane().unwrap()["ui"], "busy", "the turn still runs");
    assert!(h.told("STOPPED").is_empty());
    lines.push(line(4, "result: success is_error=false turns=2 duration=3s — PONG ❯ from the cloud"));
    h.answer(2, log(&lines));
    h.ui_is("idle");
    until("the master is told", || !h.told("STOPPED").is_empty());
    assert_eq!(h.told("STOPPED")[0][0], "cl");
    assert_eq!(h.told("STOPPED")[0][3], "PONG ❯ from the cloud");
    assert_eq!(h.pane().unwrap()["work"]["answer"], "PONG ❯ from the cloud");

    let turn = h.ok("worker_read", json!({"name": "cl", "mode": "turn"}));
    assert!(turn.contains("PONG"), "{turn}");
    let status = h.layer.status_lines(None).join("\n");
    assert!(status.contains("CLI_WORKER\tcl\talive\tcloud") && status.contains("busy=no") && status.contains(SID), "{status}");
    let (bad, keys) = h.call("worker_keys", json!({"name": "cl", "keys": ["Enter"]}));
    assert!(bad && keys.contains("cloud worker"), "{keys}");

    // a follow-up that does not leave is not waited for
    std::fs::write(h.root.join("claude.log.fail"), "").unwrap();
    let (bad, text) = h.call("worker_send", json!({"name": "cl", "text": "lost"}));
    assert!(bad && text.contains("session is archived"), "{text}");
    std::fs::remove_file(h.root.join("claude.log.fail")).unwrap();
    h.ui_is("idle");

    h.ok("worker_send", json!({"name": "cl", "text": "and again"}));
    let sent = h.claude_log().pop().unwrap();
    assert_eq!(sent["send"], "and again");
    assert_eq!(sent["argv"], json!(["-p", "--cloud", SID, "--output-format", "json"]));
    h.ui_is("busy");
    let (bad, text) = h.call("worker_send", json!({"name": "cl", "text": "too soon"}));
    assert!(bad && text.contains("busy"), "{text}");
    lines.extend([line(5, "user: and again"), line(6, "assistant: AGAIN-OK"), line(7, "result: success is_error=false turns=1 duration=1s — AGAIN-OK")]);
    h.answer(3, log(&lines));
    h.ui_is("idle");
    until("the second answer", || h.told("STOPPED").len() == 2);
    assert_eq!(h.told("STOPPED")[1][3], "AGAIN-OK");
    assert!(h.told("USER_MSG").is_empty(), "the master's own messages are not the user's");

    // somebody writes on claude.ai: that is news
    lines.extend([line(8, "user: from the phone"), line(9, "result: success is_error=false turns=1 duration=1s — noted")]);
    h.answer(4, log(&lines));
    until("told", || h.told("USER_MSG").len() == 1 && h.told("STOPPED").len() == 3);

    // a new pane (a window restart) goes on where the old one was: nothing is told twice
    let pane = h.pane().unwrap()["pane"].as_u64().unwrap() as u32;
    h.m.kill(pane, true, true).unwrap();
    h.layer.restore_worker(0, "cl").unwrap();
    until("the earlier answers are shown again", || h.screen().contains("AGAIN-OK"));
    h.answer(5, log(&lines));
    h.ui_is("idle");
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!((h.told("STOPPED").len(), h.told("USER_MSG").len()), (3, 1));
    assert_eq!(h.claude_log().iter().filter(|v| v.get("create").is_some()).count(), 1, "no second session");

    let out = h.ok("worker_stop", json!({"name": "cl", "summary": "answered PONG"}));
    assert!(out.contains("WORKER_STOPPED\tcl") && out.contains(&format!("stays at https://claude.ai/code/{SID}")), "{out}");
    assert_eq!(h.claude_log().pop().unwrap()["send"], STOP_TEXT);
    assert!(h.pane().is_none());
}

#[test]
fn a_log_that_cannot_be_read_leaves_the_link() {
    let h = H::new();
    h.start();
    h.ui_is("busy");
    h.answer(1, json!({"ok": false, "error": "HTTP 403"}));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(h.told("STOPPED").is_empty(), "one failure may pass");
    h.answer(2, json!({"ok": false, "error": "HTTP 403"}));
    until("told", || h.told("STOPPED").len() == 1);
    let text = &h.told("STOPPED")[0][3];
    assert!(text.contains("HTTP 403") && text.contains(&format!("https://claude.ai/code/{SID}")), "{text}");
    h.ui_is("idle");
    h.answer(3, json!({"ok": false, "error": "HTTP 403"}));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(h.told("STOPPED").len(), 1, "said once");
    // and when it reads again, the result comes as ever
    h.answer(4, log(&[line(1, "assistant: LATE"), line(2, "result: success is_error=false turns=1 duration=1s — LATE")]));
    until("the result", || h.told("STOPPED").len() == 2);
    assert_eq!(h.told("STOPPED")[1][3], "LATE");
}

#[test]
fn a_repository_that_would_be_uploaded_is_refused_and_no_key_is_pressed() {
    let h = H::new();
    std::fs::write(h.root.join("claude.log.upload"), "").unwrap();
    let (bad, text) = h.call("worker_start", json!({"name": "cl", "cwd": h.work, "brief": "x", "cloud": true}));
    assert!(bad && text.contains("nothing was uploaded"), "{text}");
    assert!(h.claude_log().iter().all(|v| v.get("pressed").is_none()), "{:?}", h.claude_log());
    assert!(h.m.panes().is_empty() && !h.root.join("cloud-clones/o-r").exists());
}

#[test]
fn what_a_cloud_worker_is_not_started_from() {
    let h = H::new();
    let start = |extra: Value| {
        let mut a = json!({"name": "no", "cwd": h.work, "brief": "x", "cloud": true});
        a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (bad, text) = h.call("worker_start", a);
        assert!(bad, "{text}");
        assert!(h.claude_log().is_empty() && h.m.panes().is_empty(), "nothing was started: {text}");
        text
    };
    assert!(start(json!({"branch": "not-pushed"})).contains("not on origin"));
    std::fs::write(h.root.join(".claude.json"), "{}").unwrap();
    assert!(start(json!({})).contains("trust"));
    assert!(Command::new("git").arg("-C").arg(&h.work).args(["remote", "set-url", "origin", "https://gitlab.com/o/r"]).status().unwrap().success());
    assert!(start(json!({})).contains("github.com"));
}

/// Pass: a cloud session belongs to the account that made it: on another one it is closed with a reference file that names its link, and
/// no resume watches it again.
#[test]
fn a_cloud_worker_of_another_account_is_replaced() {
    let h = H::new();
    let (ann, bob) = (Who::new("o1", "ann@example.com"), Who::new("o2", "bob@example.com"));
    *h.m.master_seen.lock().unwrap() = Some(Seen { who: ann.clone(), ..Seen::default() });
    h.start();
    assert!(h.layer.account_switch(&ann, None, &[]).unwrap().is_empty(), "the same account: nothing");
    ma_master::cloud::record_send(&h.root.join("notes/workers/cl"), "And push the branch too", 2.0, false).unwrap();
    *h.m.master_seen.lock().unwrap() = Some(Seen { who: bob.clone(), ..Seen::default() });
    let lines = h.layer.account_switch(&bob, None, &[]).unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!((lines[0].0.as_str(), lines[0].1[0].as_str()), ("ACCOUNT_WORKER", "cl"));
    let path = lines[0].1.iter().find_map(|f| f.strip_prefix("ref=")).unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains(&format!("https://claude.ai/code/{SID}")) && text.contains("Say PONG"), "{text}");
    assert!(text.contains("And push the branch too"), "{text}");
    until("its pane is closed", || h.pane().is_none_or(|p| p["proc"] != "alive"));
    let (bad, said) = h.call("worker_start", json!({"name": "cl", "cwd": h.work, "brief": "", "resume": true}));
    assert!(bad && said.contains("another Claude account"), "{said}");
}

/// Pass: a workers.toml rule that sets account and args (they are for a claude in this window) does not stop a cloud worker: it starts
/// on the master's account with the rule's model and says what was left out; a resume watches it again.
#[test]
fn a_rules_account_and_args_are_left_out_of_a_cloud_worker() {
    let h = H::new();
    let dir = h.root.join(".config/master-agent");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("workers.toml"),
        "[types]\nt = \"task\"\n\n[[rule]]\nwhen = { type = \"t\" }\nuse = { account = \"work\", model = \"rule-model\", args = [\"--effort\", \"low\"] }\n",
    )
    .unwrap();

    // what the caller asks for itself stays refused, also when it is what the rule says
    for (extra, why) in [(json!({"account": "work"}), "account is for a Claude worker"), (json!({"args": ["--effort", "low"]}), "args is for a Claude worker")] {
        let mut a = json!({"name": "cl", "cwd": h.work, "brief": "x", "type": "t", "cloud": true});
        a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (bad, text) = h.call("worker_start", a);
        assert!(bad && text.contains(why), "{text}");
        assert!(h.claude_log().is_empty() && h.m.panes().is_empty(), "nothing was started: {text}");
    }

    let out = h.ok("worker_start", json!({"name": "cl", "cwd": h.work, "brief": "Say PONG", "type": "t", "cloud": true}));
    assert!(out.contains(&format!("STARTED\tcl\t{SID}\tcloud")) && out.contains("WORKER_RULE\tcl\t#1"), "{out}");
    assert!(out.contains("rule #1's account and args are not applied to a cloud worker"), "{out}");
    let log0 = h.claude_log();
    let argv: Vec<&str> = log0[0]["create"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    assert_eq!(&argv[4..], ["-n", "cl", "--model", "rule-model"], "{argv:?}");
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(h.root.join("notes/workers/cl/meta.json")).unwrap()).unwrap();
    assert_eq!((meta["model"].as_str(), meta["rule"].as_str()), (Some("rule-model"), Some("#1")), "{meta}");
    assert!(meta.get("args").is_none() && meta.get("own_account").is_none(), "{meta}");
    assert_eq!(h.pane().unwrap()["rule"], "#1");
    let status = h.layer.status_lines(Some("cl")).join("\n");
    assert!(status.contains("WORKER_RULE\tcl\t#1"), "{status}");

    let pane = h.pane().unwrap()["pane"].as_u64().unwrap() as u32;
    h.m.kill(pane, true, true).unwrap();
    // a resume keeps the account it was started on: another one is refused, not silently dropped
    let (bad, text) = h.call("worker_start", json!({"name": "cl", "brief": "", "resume": true, "account": "work"}));
    assert!(bad && text.contains("a resume keeps its account"), "{text}");
    let out = h.ok("worker_start", json!({"name": "cl", "brief": "", "resume": true}));
    assert!(out.contains(&format!("STARTED\tcl\t{SID}\tcloud")), "{out}");
    assert_eq!(h.pane().unwrap()["rule"], "#1");
    assert_eq!(h.claude_log().iter().filter(|v| v.get("create").is_some()).count(), 1, "no second session");
}
