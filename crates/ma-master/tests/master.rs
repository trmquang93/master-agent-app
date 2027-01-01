//! The master tools on REAL ma-notes behind the REAL router (ma-guard gate + redaction), a fake claude TUI for workers. The skill's Python
//! (bridge.py start, memory.py, items.py) is the oracle for the TAG lines: recorded in tests/golden/master_lines.json, and run live when a
//! Python 3.11+ is on PATH (MA_ORACLE_PYTHON) and the skill folder is there (MA_ORACLE_DIR).
mod mcommon;
use mcommon::*;
use ma_proto::tool::ToolLayer;
use serde_json::{json, Value};

fn tabs(lines: &[String], tag: &str) -> Vec<Vec<String>> {
    fields(lines, tag)
}

#[test]
fn master_start_creates_a_focus_then_reattaches_and_names_what_to_read() {
    let g = G::new();
    let l = g.ok("master_start", json!({"title": "Probe work"}));
    assert_eq!(tabs(&l, "CREATED")[0][1..], ["probe-work-sido", "Probe work"]);
    let next = tabs(&l, "NEXT");
    assert_eq!(next.len(), 1, "the sweep's NEXT is not part of the harness: {l:?}");
    assert!(next[0][1].contains("notes.md (top)") && next[0][1].contains("focus/probe-work-sido/open-items.md"), "{next:?}");
    assert!(g.notes_dir().join("focus/probe-work-sido/focus.json").is_file());
    let rec: Value = serde_json::from_str(&std::fs::read_to_string(g.notes_dir().join("focus/probe-work-sido/focus.json")).unwrap()).unwrap();
    assert_eq!(rec["session"]["host"], format!("cli_{SID}"), "the skill's identity of a CLI master, from the hook's session id");
    let l = g.ok("master_start", json!({}));
    assert_eq!(tabs(&l, "MINE")[0][1..], ["probe-work-sido", "Probe work"]);
}

#[test]
fn master_start_before_claudes_hooks_reported_a_session_says_so() {
    let g = G::new();
    let p = g.m.spawn(ma_proto::SpawnReq { name: "m3".into(), argv: vec!["sleep".into(), "60".into()], cwd: g.root().display().to_string(), env: [("PATH".to_string(), std::env::var("PATH").unwrap())].into(), ..Default::default() }).unwrap();
    let ctx = ma_proto::tool::CallCtx { role: ma_proto::tool::Role::Master, pane: p.id };
    let (err, t) = g.call_as(&ctx, "master_start", json!({"title": "x"}));
    assert!(err && t.contains("is not known yet") && t.contains("hooks"), "{t}");
    let (err, t) = g.call_as(&ctx, "master_status", json!({}));
    assert!(!err && t.contains("NOT_ATTACHED") && t.contains("LAYERS"), "status still answers: {t}");
}

/// The scenario both the skill and the tools run: (label, session, tool call, skill script + args).
fn scenario() -> Vec<(&'static str, usize, &'static str, Value, &'static str, Vec<&'static str>)> {
    vec![
        ("start", 1, "master_start", json!({"title": "Probe work"}), "bridge.py", vec!["start", "--title", "Probe work"]),
        ("start again", 1, "master_start", json!({}), "bridge.py", vec!["start"]),
        ("memory decision", 1, "memory", json!({"action": "add", "text": "decision: use rust"}), "memory.py", vec!["add", "--kind", "decision", "use rust"]),
        ("memory default kind, spaces squashed", 1, "memory", json!({"action": "add", "text": "x  y"}), "memory.py", vec!["add", "--kind", "fact", "x  y"]),
        ("item with due (ISO T accepted)", 1, "items", json!({"action": "add", "text": "wait: ship it", "due": "2026-12-20T10:00"}), "items.py", vec!["add", "--kind", "wait", "--due", "2026-12-20 10:00", "ship it"]),
        ("item ask", 1, "items", json!({"action": "add", "text": "ask: who pays"}), "items.py", vec!["add", "--kind", "ask", "who pays"]),
        ("items list", 1, "items", json!({"action": "list"}), "items.py", vec!["list"]),
        ("item done", 1, "items", json!({"action": "done", "id": "i1"}), "items.py", vec!["done", "i1"]),
        ("item done unknown", 1, "items", json!({"action": "done", "id": "i9"}), "items.py", vec!["done", "i9"]),
        ("item bad due", 1, "items", json!({"action": "add", "text": "x", "due": "tomorrow"}), "items.py", vec!["add", "--kind", "wait", "--due", "tomorrow", "x"]),
        ("second master sees the first's focus", 2, "master_start", json!({}), "bridge.py", vec!["start"]),
        ("second master may not attach it", 2, "master_start", json!({"attach": "probe-work-sido"}), "bridge.py", vec!["start", "--attach", "probe-work-sido"]),
        ("second master creates its own", 2, "master_start", json!({"title": "Second"}), "bridge.py", vec!["start", "--title", "Second"]),
    ]
}

fn golden_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/master_lines.json")
}

/// bridge.py start also prints REGISTERED (the skill's inbox watcher), HOOKS_MISSING and the sweep's NEXT: not the harness's.
fn skill_only(l: &str) -> bool {
    l.starts_with("REGISTERED\t") || l.starts_with("HOOKS_MISSING\t") || (l.starts_with("NEXT\t") && l.contains("sweep.py"))
}

#[test]
fn tag_lines_equal_the_skills_golden_and_the_live_skill() {
    let g = G::new();
    let mut got: Vec<(String, Vec<String>)> = vec![];
    for (label, who, tool, args, _, _) in scenario() {
        let ctx = if who == 1 { g.master } else { g.other };
        let (_, text) = g.call_as(&ctx, tool, args);
        got.push((label.to_string(), normalize(&text.lines().map(String::from).collect::<Vec<_>>(), &g.repo)));
    }
    // live oracle: the skill's own scripts on a twin repo
    let mut live: Option<Vec<(String, Vec<String>)>> = None;
    if let Some(dir) = oracle_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = std::fs::canonicalize(tmp.path()).unwrap().join("repo");
        git_init(&repo);
        let home = std::fs::canonicalize(tmp.path()).unwrap().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mut v = vec![];
        for (label, who, _, _, script, args) in scenario() {
            let lines: Vec<String> = skill(&dir, &repo, &home, if who == 1 { SID } else { SID2 }, script, &args).into_iter().filter(|l| !skill_only(l)).collect();
            v.push((label.to_string(), normalize(&lines, &repo)));
        }
        live = Some(v);
    }
    let as_json = |v: &Vec<(String, Vec<String>)>| json!(v.iter().map(|(k, l)| json!({"step": k, "lines": l})).collect::<Vec<_>>());
    if std::env::var("MASTER_AGENT_RECORD").is_ok() {
        let v = live.as_ref().expect("recording needs the live skill");
        std::fs::create_dir_all(golden_path().parent().unwrap()).unwrap();
        std::fs::write(golden_path(), serde_json::to_string_pretty(&as_json(v)).unwrap() + "\n").unwrap();
    }
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(golden_path()).expect("tests/golden/master_lines.json (MASTER_AGENT_RECORD=1 with the skill on this machine writes it)")).unwrap();
    assert_eq!(as_json(&got), golden, "the tools' lines differ from what the skill printed (recorded)");
    if let Some(v) = live {
        assert_eq!(as_json(&got), as_json(&v), "the tools' lines differ from the live skill's");
    }
}

#[test]
fn taking_over_a_focus_needs_a_quote_the_user_typed_in_the_master_pane() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    let id = "probe-work-sido";
    // another master: refused without force, and force without a quote
    let (err, t) = g.call_as(&g.other, "master_start", json!({"attach": id}));
    assert!(err && t.contains("--force"), "{t}");
    let (err, t) = g.call_as(&g.other, "master_start", json!({"attach": id, "force": true}));
    assert!(err && t.contains("force needs user_quote"), "{t}");
    let (err, t) = g.call_as(&g.other, "master_start", json!({"attach": id, "force": true, "user_quote": "take it over please"}));
    assert!(err && t.contains("user_quote refused") && t.contains("not in anything the user typed"), "a made-up quote: {t}");
    // text typed into the OTHER pane's master by the user counts for that pane only
    g.user_types(&g.master, "yes, take over probe-work-sido from the other master");
    let (err, t) = g.call_as(&g.other, "master_start", json!({"attach": id, "force": true, "user_quote": "take over probe-work-sido"}));
    assert!(err && t.contains("user_quote refused"), "the quote was typed in another pane: {t}");
    g.user_types(&g.other, "yes, take over probe-work-sido from the other master");
    let (err, t) = g.call_as(&g.other, "master_start", json!({"attach": id, "force": true, "user_quote": "take over probe-work-sido"}));
    assert!(!err, "{t}");
    assert!(t.starts_with("PRUNED") || t.contains("ATTACHED\t"), "{t}");
    // the first master finds its focus gone
    let (_, t) = g.call("master_status", json!({}));
    assert!(t.contains("TAKEN_OVER"), "{t}");
    // force without attach is nonsense
    assert!(g.call("master_start", json!({"force": true, "user_quote": "x"})).1.contains("force only applies to attach"));
}

#[test]
fn memory_adds_reads_and_edits_notes_md_under_the_skills_lock() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    g.user_types(&g.master, "never push on red, please");
    assert!(g.ok("memory", json!({"action": "add", "text": "never push on red", "user_quote": "never push on red"}))[0].contains("] rule: never push on red"));
    assert!(g.ok("memory", json!({"action": "add", "text": "plain fact"}))[0].contains("] fact: plain fact"));
    let r = g.ok("memory", json!({"action": "read"}));
    assert!(r[0].starts_with("NOTES\t") && r.iter().any(|l| l.contains("rule: never push on red")), "{r:?}");
    // edit: one place, under the lock, queued adds of others are flushed at the unlock
    let l = g.ok("memory", json!({"action": "edit", "old": "plain fact", "new": "plain fact, edited"}));
    assert!(l[0].starts_with("EDITED\t") && l.iter().any(|x| x.starts_with("UNLOCKED")), "{l:?}");
    assert!(std::fs::read_to_string(g.notes_dir().join("notes.md")).unwrap().contains("fact: plain fact, edited"));
    assert!(!g.notes_dir().join("state/memory-lease.json").exists(), "the lease is released");
    assert!(g.refused("memory", json!({"action": "edit", "old": "nope nope", "new": "x"})).contains("old is not in notes.md"));
    assert!(!g.notes_dir().join("state/memory-lease.json").exists(), "a failed edit releases the lease too");
    g.ok("memory", json!({"action": "add", "text": "fact: same words"}));
    g.ok("memory", json!({"action": "add", "text": "fact: same words"}));
    assert!(g.refused("memory", json!({"action": "edit", "old": "same words", "new": "x"})).contains("occurs 2 times"));
    assert!(g.refused("memory", json!({"action": "add"})).contains("needs text"));
    assert!(g.refused("memory", json!({"action": "zap"})).contains("add, read or edit"));
}

#[test]
fn memory_is_not_redacted_but_every_other_output_is() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    // a made-up token of the shape of a GitHub one, not a real secret
    let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    g.ok("items", json!({"action": "add", "text": format!("rotate {secret}")}));
    let l = g.ok("items", json!({"action": "list"}));
    assert!(l.iter().all(|x| !x.contains(secret)) && l[0].contains("[redacted]"), "{l:?}");
    g.ok("memory", json!({"action": "add", "text": format!("fact: the old token was {secret}")}));
    assert!(g.ok("memory", json!({"action": "read"})).iter().any(|x| x.contains(secret)), "the user's own notes are shown as they are");
}

#[test]
fn master_status_shows_focus_workers_claims_items_and_the_layers() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    g.ok("items", json!({"action": "add", "text": "ask: who pays"}));
    let l = g.ok("worker_start", json!({"name": "api", "cwd": g.repo, "brief": "say hi", "claim": ["src/api"]}));
    assert!(l.iter().any(|x| x.starts_with("STARTED\tapi")), "{l:?}");
    // the worker's focus record is in the real notes: owned, with its claim
    let rec: Value = serde_json::from_str(&std::fs::read_to_string(g.notes_dir().join("focus/probe-work-sido/focus.json")).unwrap()).unwrap();
    assert_eq!(rec["workers"].as_array().unwrap().len(), 1, "{rec}");
    assert_eq!(rec["claims"][0]["name"], "api");
    let l = g.ok("master_status", json!({}));
    let f = &tabs(&l, "FOCUS")[0];
    assert_eq!(f[1..4], ["probe-work-sido", "live", "Probe work"]);
    assert_eq!(f[4..6], ["items=1", "workers=1"], "{f:?}");
    let w = &tabs(&l, "CLI_WORKER")[0];
    assert_eq!((w[1].as_str(), w[3].as_str()), ("api", "tui"), "{w:?}");
    assert_eq!(tabs(&l, "CLAIM")[0][1], "api");
    assert!(tabs(&l, "ITEM")[0][5].contains("who pays"));
    let layers = &tabs(&l, "LAYERS")[0];
    assert!(layers[1].starts_with("notes=ok:") && layers[2..] == ["workers=ok", "events=missing", "gates=ok"], "{layers:?}");
    // a second master's overlapping claim names the other worker (the real notes decide, not a fake)
    let (_, t) = g.call_as(&g.other, "master_start", json!({"title": "Second", "new": true}));
    assert!(t.contains("CREATED"), "{t}");
    let (err, t) = g.call_as(&g.other, "worker_start", json!({"name": "web", "cwd": g.repo, "brief": "b", "claim": ["src/api/routes"]}));
    assert!(t.contains("OVERLAP\tprobe-work-sido\tapi"), "{t} (err={err})");
}

/// i364: master_status named another focus's dead worker as PANE_GONE, whose hint suggested worker_start or worker_stop, both refused.
#[test]
fn master_status_names_another_focus_dead_worker_without_suggesting_refused_calls() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    let (err, t) = g.call_as(&g.other, "master_start", json!({"title": "Second", "new": true}));
    assert!(!err && t.contains("CREATED"), "{t}");
    let (err, t) = g.call_as(&g.other, "worker_start", json!({"name": "web", "cwd": g.repo, "brief": "b"}));
    assert!(!err, "{t}");
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(g.notes_dir().join("workers/web/meta.json")).unwrap()).unwrap();
    let pane = meta["pane"].as_u64().unwrap() as u32;
    g.m.kill(pane, false, true).unwrap();
    g.until("the pane is dead", || g.m.pane(pane).map_or(true, |p| p.state()["proc"] != "alive"));
    let lines = g.ok("master_status", json!({}));
    let status = lines.join("\n");
    assert!(status.contains("CLI_WORKER\tweb\tdead"), "{status}");
    let gone = fields(&lines, "PANE_GONE_OTHER");
    assert_eq!(gone.len(), 1, "one line for the other focus's dead worker: {status}");
    let owner = gone[0][3].clone();
    assert!(fields(&lines, "PANE_GONE").is_empty(), "no actionable PANE_GONE hint: {status}");
    assert!(!status.contains("do PANE_GONE:"), "{status}");
    assert!(lines.iter().any(|l| l.starts_with("do PANE_GONE_OTHER:") && l.contains("another focus")), "{status}");
    let refused = g.refused("worker_stop", json!({"name": "web", "summary": "done"}));
    assert!(refused.contains(&format!("worker web belongs to focus {owner}, not to yours")), "{refused}");
    let refused = g.refused("worker_start", json!({"name": "web", "cwd": g.repo, "brief": "x", "resume": true}));
    assert!(refused.contains(&format!("worker web belongs to focus {owner}, not to yours")), "{refused}");
}

#[test]
fn a_workers_question_and_report_leave_the_skills_agents_file_and_a_json_record() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    g.ok("worker_start", json!({"name": "api", "cwd": g.repo, "brief": "say hi"}));
    let w = g.worker_ctx("api");
    let (err, t) = g.call_as(&w, "ask_master", json!({"question": "which db? password=hunter2hunter2"}));
    assert!(!err && t.starts_with("ASKED\tapi\tfocus/probe-work-sido/agents/api.md"), "{t}");
    let (err, t) = g.call_as(&w, "report", json!({"text": "done: 3 files"}));
    assert!(!err && t.starts_with("REPORTED\tapi"), "{t}");
    let md = std::fs::read_to_string(g.notes_dir().join("focus/probe-work-sido/agents/api.md")).unwrap();
    assert!(md.contains(" question\nwhich db? password=[redacted]") && md.contains(" report\ndone: 3 files") && !md.contains("hunter2"), "{md}");
    let recs: Vec<Value> = std::fs::read_to_string(g.notes_dir().join("focus/probe-work-sido/state/worker-events.jsonl")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(recs.len(), 2);
    assert_eq!((recs[0]["type"].as_str(), recs[0]["worker"].as_str(), recs[0]["focus"].as_str()), (Some("question"), Some("api"), Some("probe-work-sido")));
    assert_eq!(recs[1]["type"], "report");
    // the master role may not use them, and the window refuses a worker's master tools (the role check of the socket is in tests/mcp.rs)
    assert!(g.refused("ask_master", json!({"question": "q"})).contains("is a tool of a worker"));
    // a pane that is no worker (no meta.json) gets a plain refusal
    let (err, t) = g.call_as(&ma_proto::tool::CallCtx { role: ma_proto::tool::Role::Worker, pane: g.other.pane }, "report", json!({"text": "x"}));
    assert!(err && t.contains("is not a worker of this window"), "{t}");
}

#[test]
fn the_router_answers_every_tool_but_the_two_of_lane_d_and_the_hooks_reach_the_layers() {
    let g = G::new();
    for t in ["master_start", "master_status", "worker_start", "worker_send", "worker_read", "worker_stop", "worker_view", "memory", "items", "focus"] {
        let (_, text) = g.call(t, json!({}));
        assert!(!text.contains("not implemented"), "{t}: {text}");
    }
    for t in ["events", "notify_user"] {
        assert!(g.refused(t, json!({})).contains("not implemented"), "{t} is lane D's: the fallback answers");
    }
    // a heartbeat from the hooks keeps the focus's session fresh
    g.ok("master_start", json!({"title": "Probe work"}));
    let before = std::fs::read_to_string(g.notes_dir().join("focus/probe-work-sido/focus.json")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert!(g.a.router.on_hook(&g.master, "Stop", &json!({})).is_none());
    let after = std::fs::read_to_string(g.notes_dir().join("focus/probe-work-sido/focus.json")).unwrap();
    assert_ne!(before, after, "the Stop hook wrote a heartbeat");
}

/// A fresh project folder with no .git and no notes folder yet: read-only looks create nothing, master_start makes the notes
/// folder and config.json, and the whole master flow (memory, worker_start) works there.
#[test]
fn a_project_with_no_git_runs_the_whole_master_flow() {
    let g = G::no_git();
    assert!(!g.repo.join(".git").exists());
    assert!(!g.notes_dir().exists());
    assert!(g.a.notes.notes_existing().is_none(), "a read-only look (timers) refuses and creates nothing");
    assert!(!g.notes_dir().exists(), "the read-only look made no notes folder");
    let l = g.ok("master_status", json!({}));
    assert!(tabs(&l, "LAYERS")[0][1].starts_with("notes=ok:"), "{l:?}");
    assert!(!g.notes_dir().exists(), "master_status alone made no notes folder");
    g.ok("master_start", json!({"title": "Probe work"}));
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(g.notes_dir().join("config.json")).unwrap()).unwrap();
    assert_eq!(cfg["repo"], std::fs::canonicalize(&g.repo).unwrap().display().to_string(), "config.json names the project folder");
    assert!(g.a.notes.notes_existing().is_some(), "timers read the notes once a master made them");
    assert!(g.ok("memory", json!({"action": "add", "text": "decision: no git here"}))[0].contains("] decision: no git here"));
    assert!(g.ok("memory", json!({"action": "read"})).iter().any(|x| x.contains("decision: no git here")));
    let l = g.ok("worker_start", json!({"name": "api", "cwd": g.repo, "brief": "say hi"}));
    assert!(l.iter().any(|x| x.starts_with("STARTED\tapi")), "{l:?}");
    assert!(g.notes_dir().join("workers/api/meta.json").is_file());
    let l = g.ok("master_status", json!({}));
    assert_eq!(tabs(&l, "FOCUS")[0][4..6], ["items=0", "workers=1"], "{l:?}");
    // the PR lane (sweep) skips a root that is not a git repository instead of failing
    let lane = ma_master::PrLane::new(g.notes_dir(), "probe-work-sido".into(), ma_master::PrCfg::default());
    assert!(lane.poll().is_empty());
    assert!(!g.repo.join(".git").exists(), "nothing created a .git");
}

#[test]
fn the_update_line_says_only_what_the_master_may_know_and_never_tells_it_to_act() {
    use ma_master::master_tools::update_line;
    let st = |v: Value| update_line(&v);
    assert_eq!(st(json!({"state": "installed", "version": "0.2.0"})).unwrap(), "UPDATE\tinstalled 0.2.0; takes effect when the user restarts the window (Ctrl-] R). Do not restart it yourself.");
    // behind a daemon (attach mode) the window restart does not apply the daemon's own code
    assert_eq!(ma_master::master_tools::update_line_for(&json!({"state": "installed", "version": "0.2.0"}), true).unwrap(), "UPDATE\tinstalled 0.2.0; Ctrl-] R restarts the window only (the daemon runs the older binary and keeps its code); its own code needs Ctrl-] R then e (restart everything). Do not restart it yourself.");
    assert_eq!(ma_master::master_tools::update_line_for(&json!({"state": "notice", "version": "0.3.0", "note": "n"}), true), st(json!({"state": "notice", "version": "0.3.0", "note": "n"})), "only the installed line differs");
    assert_eq!(st(json!({"state": "installed", "version": "0.2.0", "dismissed": true})).as_deref().map(|l| l.starts_with("UPDATE\tinstalled")), Some(true), "a restart is still pending after the chip is dismissed");
    assert_eq!(st(json!({"state": "notice", "version": "0.3.0", "cmd": "brew upgrade master-agent"})).unwrap(), "UPDATE\t0.3.0 is out (by hand: brew upgrade master-agent); the user decides. Do not update or restart the window yourself.");
    assert!(st(json!({"state": "notice", "version": "0.3.0", "note": "no build for this platform"})).unwrap().contains("no build for this platform"));
    assert_eq!(st(json!({"state": "notice", "version": "0.3.0", "dismissed": true})), None, "a dismissed notice is not repeated to the master");
    for quiet in [json!({"state": "idle"}), json!({"state": "checking", "version": null}), json!({"state": "downloading", "version": "0.2.0"}), json!({"state": "failed", "error": "HTTP 500"}), json!({"state": "disabled", "note": "dev"}), json!({})] {
        assert_eq!(st(quiet.clone()), None, "{quiet}");
    }
}

fn focus_worker(g: &G) -> Value {
    let rec: Value = serde_json::from_str(&std::fs::read_to_string(g.notes_dir().join("focus/probe-work-sido/focus.json")).unwrap()).unwrap();
    rec["workers"][0].clone()
}

#[test]
fn focus_own_takes_pr_and_docs_pr_by_hand_and_master_status_shows_them_in_prs() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    g.ok("worker_start", json!({"name": "api", "cwd": g.repo, "brief": "say hi"}));
    let l = g.ok("master_status", json!({}));
    assert!(tabs(&l, "WORKER").is_empty(), "no PRs on record: no WORKER line: {l:?}");
    let l = g.ok("focus", json!({"action": "own", "name": "api", "pr": ["12", "#7", "!9"], "docs_pr": [3]}));
    assert!(l[0].starts_with("OWNED\t"), "{l:?}");
    let w = focus_worker(&g);
    assert_eq!((w["prs"].clone(), w["docs_prs"].clone()), (json!([7, 9, 12]), json!([3])));
    g.ok("focus", json!({"action": "own", "name": "api", "pr": [12, 30]}));
    assert_eq!(focus_worker(&g)["prs"], json!([7, 9, 12, 30]), "added once, numbers or strings");
    let l = g.ok("master_status", json!({}));
    let w = &tabs(&l, "WORKER")[0];
    assert_eq!((w[2].as_str(), w[4].as_str()), ("api", "prs=7,9,12,30"), "{w:?}");
    let e = g.refused("focus", json!({"action": "own", "name": "api", "pr": ["twelve"]}));
    assert!(e.contains("not a PR number"), "{e}");
    assert_eq!(focus_worker(&g)["prs"], json!([7, 9, 12, 30]));
}

#[test]
fn a_workers_own_gh_command_is_recorded_through_the_real_notes_and_shown_by_master_status() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    g.ok("worker_start", json!({"name": "api", "cwd": g.repo, "brief": "say hi"}));
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&g.repo).args(["-c", "user.email=a@b.c", "-c", "user.name=n"]).args(args).status().unwrap().success());
    git(&["commit", "-q", "--allow-empty", "-m", "init"]);
    git(&["checkout", "-q", "-b", "feat-g"]);
    let w = g.worker_ctx("api");
    let p = json!({"cwd": g.repo, "tool_name": "Bash", "tool_input": {"command": "gh pr create --fill"}, "tool_response": {"stdout": "https://github.com/o/r/pull/5\n", "stderr": ""}});
    g.a.router.on_hook(&w, "PostToolUse", &p);
    let rec = focus_worker(&g);
    assert_eq!((rec["prs"].clone(), rec["branch"].as_str(), rec["worktree"].as_str()), (json!([5]), Some("feat-g"), Some(std::fs::canonicalize(&g.repo).unwrap().to_str().unwrap())));
    let l = g.ok("master_status", json!({}));
    assert_eq!(tabs(&l, "WORKER")[0][4], "prs=5");
}
