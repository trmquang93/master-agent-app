//! The worker tools against a real Manager, real PTYs and a fake claude TUI (tests/fake_claude_tui.py, drawn from the real 2.1.348 screens).
mod common;
use common::*;
use ma_master::worker_text::echo_hash;
use serde_json::json;
use std::time::Duration;

fn sid_of(lines: &[String]) -> String {
    fields(lines, "STARTED")[0][2].clone()
}

#[test]
fn start_runs_claude_in_a_pane_in_the_folder_and_types_the_brief_once() {
    let h = H::new();
    let lines = h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "line one\nline two", "model": "haiku"}));
    let sid = sid_of(&lines);
    assert_eq!(lines[0], format!("OWNED\tcli_{sid}\t{FOCUS}"), "the skill's focus.py prints OWNED before the collected lines");
    let meta = h.meta("api");
    assert_eq!((meta["backend"].as_str(), meta["session_id"].as_str(), meta["cwd"].as_str()), (Some("tui"), Some(sid.as_str()), Some(h.repo.to_str().unwrap())));
    assert_eq!(meta["session"], format!("bridge-{FOCUS}"));
    assert_eq!(meta["focus"], FOCUS);
    assert_eq!(h.typed(), ["line one\nline two"], "the whole multi-line message, one submit");
    let seen = h.env_dump();
    let argv: Vec<&str> = seen["argv"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    let after = |f: &str| argv[argv.iter().position(|a| *a == f).unwrap() + 1];
    assert_eq!((after("--session-id"), after("--permission-mode"), after("--model")), (sid.as_str(), "bypassPermissions", "haiku"));
    assert!(serde_json::from_str::<serde_json::Value>(after("--settings")).unwrap()["hooks"].is_object(), "the window hears the turns");
    assert_eq!(std::fs::canonicalize(seen["cwd"].as_str().unwrap()).unwrap(), std::fs::canonicalize(&h.repo).unwrap());
    let ledger = std::fs::read_to_string(h.notes_dir().join("workers/api/sent.jsonl")).unwrap();
    assert_eq!(ledger.lines().count(), 1);
    assert!(ledger.contains(&echo_hash("line one\nline two")));
    assert_eq!(h.notes.workers_of(FOCUS), [format!("cli_{sid}")]);
}

/// Pass: `args` end claude's command line (nothing the window adds follows them, so none can be taken as their value), the resume of
/// that worker has them too, and a worker started without any has none.
#[test]
fn args_end_the_claude_command_and_the_resume_keeps_them() {
    let h = H::new();
    let tail = |n: usize| {
        let argv = h.env_dump()["argv"].as_array().unwrap().clone();
        argv[argv.len() - n..].to_vec()
    };
    let args = json!(["--effort", "medium", "--add-dir", "/tmp"]);
    h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "b", "args": args}));
    assert_eq!(json!(tail(4)), args);
    h.settle("api");
    h.ok("worker_stop", json!({"name": "api", "summary": "half done: parser left"}));
    std::fs::remove_file(h.root().join("claude-env.json")).unwrap();
    h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "go on", "resume": true}));
    h.until("resumed", || h.root().join("claude-env.json").exists() && h.state("api")["ui"] == "idle");
    assert!(h.env_dump()["argv"].as_array().unwrap().contains(&json!("--resume")));
    assert_eq!(json!(tail(4)), args);

    h.start("web", "b");
    assert!(!h.env_dump()["argv"].as_array().unwrap().contains(&json!("--effort")));
    assert_eq!(tail(2)[0], "--settings");
}

/// Pass: a flag the window manages or one that gets around its gates, in any spelling, a value that would be claude's prompt, and
/// args for a worker that is not a claude of this window start nothing.
#[test]
fn args_the_window_cannot_allow_are_refused() {
    let h = H::new();
    let refused = |extra: serde_json::Value, want: &str| {
        let mut a = json!({"name": "api", "cwd": h.repo, "brief": "b"});
        a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let t = h.refused("worker_start", a);
        assert!(t.contains(want), "{extra}: {t}");
        assert!(!h.notes_dir().join("workers/api").exists(), "{extra}");
    };
    for flag in [
        "--session-id", "--resume", "--continue", "--fork-session", "--settings", "--setting-sources", "--permission-mode",
        "--dangerously-skip-permissions", "--allow-dangerously-skip-permissions", "--print", "--model", "--mcp-config", "--strict-mcp-config",
        "--bare", "--safe-mode", "--bg", "--background", "--from-pr", "--teleport", "--cloud", "--worktree",
    ] {
        for arg in [flag.to_string(), format!("{flag}=x")] {
            refused(json!({"args": ["--effort", "low", arg]}), &format!("args: `{arg}` is not allowed"));
        }
    }
    // short flags, also with the value or other flags in the same word
    for arg in ["-r", "-c", "-p", "-w", "-rabc", "-dp", "-p=x"] {
        refused(json!({"args": [arg]}), &format!("args: `{arg}` is not allowed"));
    }
    refused(json!({"args": ["--model", "opus"]}), "use `model`");
    refused(json!({"args": ["--verbose", "--"]}), "args: `--` is not allowed");
    refused(json!({"args": ["mcp", "list"]}), "args must begin with a flag");
    refused(json!({"args": "--effort medium"}), "args must be an array of strings");
    refused(json!({"args": ["--effort", 3]}), "args must be an array of strings");
    refused(json!({"args": ["--verbose"], "agent": "codex"}), "args is for a Claude worker in this window");
    refused(json!({"args": ["--verbose"], "cloud": true}), "args is for a Claude worker in this window");
}

#[test]
fn a_brief_that_starts_with_a_slash_gets_a_harmless_first_line_and_stays_out_of_every_file() {
    let h = H::new();
    let brief = "/leading slash; -rf $HOME\nsecret-ish\n!bang ü";
    h.start("api", brief);
    assert_eq!(h.typed(), [format!("Brief:\n{brief}")]);
    let ledger = std::fs::read_to_string(h.notes_dir().join("workers/api/sent.jsonl")).unwrap();
    assert!(ledger.contains(&echo_hash(&format!("Brief:\n{brief}"))));
    for e in walk(&h.notes_dir().join("workers")) {
        assert!(!std::fs::read_to_string(&e).unwrap().contains("secret-ish"), "{}", e.display());
    }
}

fn walk(p: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut v = vec![];
    for e in std::fs::read_dir(p).unwrap().flatten() {
        if e.path().is_dir() { v.extend(walk(&e.path())) } else { v.push(e.path()) }
    }
    v
}

#[test]
fn the_masters_identity_and_the_windows_token_never_reach_the_worker() {
    let mut h = H::new();
    let acct = h.root().join(".claude-acct").display().to_string();
    h.set_env(&[("CLAUDE_CONFIG_DIR", &acct)]);
    h.start("api", "b");
    let env = &h.env_dump()["env"];
    assert_eq!(env["CLAUDE_CONFIG_DIR"], acct.as_str());
    assert_eq!(env["CLAUDE_CODE_OAUTH_TOKEN"], "keep-me");
    for k in ["CLAUDE_CODE_SESSION_ID", "BRIDGE_SOMETHING", "MASTER_AGENT_TOKEN_COPY", "TMUX", "BRIDGE_CLAUDE"] {
        assert!(env.get(k).is_none(), "{k} reached the worker");
    }
    assert!(env["MASTER_AGENT_SOCK"].is_string() && env["MASTER_AGENT_PANE"].is_string(), "the hook the window gave claude needs these");
    assert_eq!(env["TERM"], "xterm-256color");
    assert_eq!(h.meta("api")["account"], acct.as_str());
}

#[test]
fn a_worker_runs_under_the_account_of_the_masters_claude_even_when_the_window_itself_has_none() {
    // "claude-sub" is an alias that sets CLAUDE_CONFIG_DIR for claude only: the window's own environment never has it
    let mut h = H::new();
    h.set_env(&[("CLAUDE_CONFIG_DIR", "/wrong/window-env")]);
    let acct = h.root().join(".claude-acct").display().to_string();
    *h.m.master_account.lock().unwrap() = Some(acct.clone());
    h.start("api", "b");
    assert_eq!(h.env_dump()["env"]["CLAUDE_CONFIG_DIR"], acct.as_str());
    assert_eq!(h.meta("api")["account"], acct.as_str());
    // the default account ('' ) removes the variable instead of inheriting the window's
    *h.m.master_account.lock().unwrap() = Some(String::new());
    h.start("web", "b");
    assert!(h.env_dump()["env"].get("CLAUDE_CONFIG_DIR").is_none());
    assert_eq!(h.meta("web")["account"], "");
}

#[test]
fn a_running_name_is_refused_and_a_stopped_one_may_be_reused() {
    let h = H::new();
    h.start("api", "the brief");
    let t = h.refused("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "b"}));
    assert!(t.contains("is running"), "{t}");
    h.ok("worker_stop", json!({"name": "api", "summary": "did the job: all green"}));
    assert_eq!(fields(&h.start("api", "again"), "STARTED")[0][1], "api");
    assert_eq!(h.typed(), ["the brief", "again"]);
    assert!(h.refused("worker_start", json!({"name": "x", "cwd": "relative", "brief": "b"})).contains("--cwd must be an absolute path"));
    assert!(h.refused("worker_start", json!({"name": "Bad Name", "cwd": h.repo, "brief": "b"})).contains("not a worker name"));
    assert!(h.refused("worker_start", json!({"name": "x", "cwd": h.repo, "brief": "  "})).contains("empty brief"));
    assert!(!h.notes_dir().join("workers/x").exists(), "a refused start leaves nothing behind");
}

#[test]
fn send_refusals_never_type_and_queue_and_force_are_the_ways_through() {
    let h = H::new();
    h.start("api", "the brief");
    h.settle("api");
    assert!(h.ok("worker_send", json!({"name": "api", "text": "first"})).contains(&"SENT\tapi".to_string()));
    let busy = h.refused("worker_send", json!({"name": "api", "text": "second"}));
    assert!(busy.contains("ERROR\tbusy") && busy.contains("--queue"), "{busy}");
    assert_eq!(h.typed(), ["the brief", "first"]);
    h.settle("api");
    assert!(h.refused("worker_send", json!({"name": "api", "text": "/clear"})).contains("would run a slash command"));
    assert!(h.refused("worker_send", json!({"name": "api", "text": "!ls"})).contains("ERROR\t"));
    assert!(h.ok("worker_send", json!({"name": "api", "text": "see /etc/hosts"})).contains(&"SENT\tapi".to_string()), "a slash inside is just text");
    h.until("typed", || h.typed().last().map_or(false, |t| t == "see /etc/hosts") && h.state("api")["draft"] != json!(true));
    assert!(h.refused("worker_send", json!({"name": "api", "text": "z"})).contains("busy"));
    h.ok("worker_send", json!({"name": "api", "text": "queued", "queue": true}));
    h.until("queued was submitted", || h.typed().last().map_or(false, |t| t == "queued") && h.state("api")["draft"] != json!(true));
    // force needs the user's words, and the gate decides whether they are
    h.settle("api");
    assert!(h.refused("worker_send", json!({"name": "api", "text": "/compact", "force": true})).contains("force needs user_quote"));
    assert!(h.refused("worker_send", json!({"name": "api", "text": "/compact", "force": true, "user_quote": "nope"})).contains("user_quote refused"));
    assert!(h.ok("worker_send", json!({"name": "api", "text": "/compact", "force": true, "user_quote": "GO: send /compact"})).contains(&"SENT\tapi".to_string()));
    h.until("/compact was submitted", || h.typed().last().map_or(false, |t| t == "/compact") && h.state("api")["draft"] != json!(true));
    assert!(h.refused("worker_send", json!({"name": "api", "text": "  "})).contains("empty message"));
}

#[test]
fn a_draft_in_the_input_box_is_not_mixed_with_the_message_unless_forced() {
    let mut h = H::new();
    let draft = h.root().join("draft").display().to_string();
    h.set_env(&[("FAKE_DRAFT_FILE", &draft)]);
    h.start("api", "the brief");
    h.settle("api");
    std::fs::write(&draft, "half a thought").unwrap();
    h.until("the draft shows", || h.state("api")["draft"] == json!(true));
    let t = h.refused("worker_send", json!({"name": "api", "text": "the message"}));
    assert!(t.contains("ERROR\tdraft"), "{t}");
    assert_eq!(h.typed(), ["the brief"], "nothing was typed");
    assert_eq!(std::fs::read_to_string(h.notes_dir().join("workers/api/sent.jsonl")).unwrap().lines().count(), 1, "and nothing recorded");
    h.ok("worker_send", json!({"name": "api", "text": "the message", "force": true, "user_quote": "GO"}));
    assert_eq!(h.typed().last().unwrap(), "half a thoughtthe message");
}

#[test]
fn a_trust_dialog_is_never_answered_the_brief_waits_and_buffered_types_it_after_the_user_answered() {
    let mut h = H::new();
    h.set_env(&[("FAKE_MODE", "trust")]);
    let lines = h.start("api", "the brief");
    let nu = fields(&lines, "NEEDS_USER");
    assert_eq!((nu[0][1].as_str(), nu[0][2].as_str()), ("api", "trust"));
    assert_eq!(h.meta("api")["buffered"], true);
    assert_eq!(h.state("api")["held"], true);
    assert!(h.typed().is_empty(), "nothing typed into the dialog");
    let t = h.refused("worker_send", json!({"name": "api", "text": "x"}));
    assert!(t.contains("NEEDS_USER\tapi\ttrust"), "{t}");
    assert!(h.layer.status_lines(None).iter().any(|l| l.starts_with("NEEDS_USER\tapi\ttrust")));
    // the user picks "Yes" in the pane (Down, Enter): through the pane's own typing path
    let pane = h.pane("api");
    let _ = h.m.send(pane, None, "\x1b[B".into(), false, true, false); // Down, Enter: no turn starts, so the send reports not_submitted
    h.until("the dialog is gone", || h.state("api")["ui"] == "idle");
    assert!(h.ok("worker_send", json!({"name": "api", "text": "", "buffered": true})).contains(&"SENT\tapi".to_string()));
    h.until("typed", || h.typed().last().map_or(false, |t| t == "the brief"));
    assert_eq!(h.meta("api")["buffered"], false);
    assert_eq!(h.state("api")["held"], false);
}

#[test]
fn read_shows_the_screen_redacted_the_history_once_and_the_last_turn() {
    let mut h = H::new();
    h.set_env(&[("FAKE_ANSWER", "all done\nline two")]);
    h.start("api", "the brief");
    h.settle("api");
    let pane = h.pane("api");
    h.m.send(pane, None, "password=hunter2hunter2".into(), false, true, false).unwrap();
    h.settle("api");
    let out = h.ok("worker_read", json!({"name": "api", "mode": "screen"}));
    let text = out.join("\n");
    assert!(!text.contains("hunter2") && text.contains("[redacted]"), "{text}");
    assert_eq!(&fields(&out, "READ")[0][..3], ["READ", "api", "alive"]);
    assert!(fields(&out, "SCREEN").iter().any(|l| l[2].contains("Claude Code")));
    let first = h.ok("worker_read", json!({"name": "api", "mode": "history"}));
    assert_eq!(&fields(&first, "TEXT")[0][1..], ["api", "all done\\nline two"]);
    assert!(fields(&h.ok("worker_read", json!({"name": "api", "mode": "history"})), "TEXT").is_empty(), "read once");
    assert_eq!(fields(&h.ok("worker_read", json!({"name": "api", "mode": "history", "lines": 1})), "TEXT").len(), 1);
    let turn = h.ok("worker_read", json!({"name": "api", "mode": "turn"}));
    assert_eq!(&turn[..3], ["RESULT\tapi\tdone", "REPORT\tapi\tall done", "REPORT\tapi\tline two"]);
    assert!(fields(&turn, "READ")[0][2] == "alive" && turn.iter().any(|l| l.starts_with("do RESULT: ")));
}

#[test]
fn status_names_the_states_and_a_pane_number_another_worker_took_is_not_this_worker() {
    let h = H::new();
    let sid = sid_of(&h.start("api", "b"));
    h.settle("api");
    let row = fields(&h.layer.status_lines(None), "CLI_WORKER").remove(0);
    assert_eq!(row[..8], ["CLI_WORKER".to_string(), "api".into(), "alive".into(), "tui".into(), h.pane("api").to_string(), h.repo.display().to_string(), sid.clone(), "busy=no".into()]);
    assert_eq!(row[9], "acct=default");
    h.ok("worker_send", json!({"name": "api", "text": "again"}));
    assert_eq!(fields(&h.layer.status_lines(None), "CLI_WORKER")[0][7], "busy=yes");
    h.settle("api");
    h.start("bob", "b");
    let bob = h.pane("bob");
    ma_master::worker_files::update_meta(&h.notes_dir().join("workers/api"), &[("pane", json!(bob))]).unwrap();
    assert_eq!(fields(&h.layer.status_lines(Some("api")), "CLI_WORKER")[0][2], "gone");
}

#[test]
fn a_process_that_ends_reaches_the_owner_as_a_stop_and_resume_respawns_it_in_place() {
    let h = H::new();
    let sid = sid_of(&h.start("api", "b"));
    h.settle("api");
    let pane = h.pane("api");
    h.ok("worker_send", json!({"name": "api", "text": "/exit", "force": true, "user_quote": "GO"}));
    h.until("the pane is dead", || h.state("api")["proc"] == "dead");
    h.until("the stop reached the inbox", || !h.notes.inbox().is_empty());
    let (focus, rec) = h.notes.inbox().remove(0);
    assert_eq!((focus.as_str(), rec["text"].as_str(), rec["host"].as_str(), rec["session"].as_str()), (FOCUS, Some("[pane ended, exit status 0]"), Some(format!("cli_{sid}").as_str()), Some(sid.as_str())));
    h.until("the event", || !h.rec.ended.lock().unwrap().is_empty());
    assert_eq!(h.rec.ended.lock().unwrap()[0], ("api".to_string(), sid.clone(), Some(0)));
    assert!(h.layer.status_lines(None).contains(&"PANE_GONE\tapi\tdead".to_string()));
    assert!(h.refused("worker_send", json!({"name": "api", "text": "x"})).contains("worker api is dead"));
    let started = fields(&h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "welcome back", "resume": true})), "STARTED").remove(0);
    assert_eq!((started[2].as_str(), started[4].as_str()), (sid.as_str(), pane.to_string().as_str()), "the same pane, restarted in place");
    h.until("typed", || h.typed().last().map_or(false, |t| t == "welcome back"));
    let argv = h.env_dump()["argv"].clone();
    let argv: Vec<&str> = argv.as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    assert_eq!(argv[argv.iter().position(|a| *a == "--resume").unwrap() + 1], sid);
    assert!(!argv.contains(&"--session-id"));
    assert!(h.refused("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "x", "resume": true})).contains("is running"));
}

#[test]
fn a_send_right_after_a_resume_waits_for_the_input_box_instead_of_typing_into_a_loading_claude() {
    let mut h = H::new();
    h.start("api", "b");
    h.settle("api");
    h.ok("worker_send", json!({"name": "api", "text": "/exit", "force": true, "user_quote": "GO"}));
    h.until("dead", || h.state("api")["proc"] == "dead");
    h.set_env(&[("FAKE_START_S", "3")]);
    h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "", "resume": true}));
    assert_eq!(h.state("api")["ui"], "starting");
    assert!(h.ok("worker_send", json!({"name": "api", "text": "after the resume"})).contains(&"SENT\tapi".to_string()));
    h.until("submitted", || h.typed().last().map_or(false, |t| t == "after the resume"));
}

#[test]
fn stop_removes_the_pane_keeps_the_session_says_nothing_to_the_owner_and_resume_takes_the_worker_back() {
    let h = H::new();
    let sid = sid_of(&h.start("api", "b"));
    h.settle("api");
    let pane = h.pane("api");
    let out = h.ok("worker_stop", json!({"name": "api", "summary": "did the job: all green"}));
    assert_eq!(out, [format!("REMOVED\tcli_{sid}\t{FOCUS}"), format!("WORKER_STOPPED\tapi\t{sid}")]);
    assert!(h.m.pane(pane).is_err());
    assert!(h.notes.workers_of(FOCUS).is_empty());
    assert_eq!(fields(&h.layer.status_lines(None), "STOPPED_WORKERS")[0], ["STOPPED_WORKERS", "1", "recent: api"]);
    assert_eq!(fields(&h.layer.status_lines(Some("api")), "CLI_WORKER")[0][2], "stopped");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(h.notes.inbox().is_empty(), "a stop on purpose is no news");
    assert!(h.rec.ended.lock().unwrap().is_empty());
    assert!(h.refused("worker_send", json!({"name": "api", "text": "x"})).contains("worker api is stopped"));
    let started = fields(&h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "back", "resume": true})), "STARTED").remove(0);
    assert_eq!(started[2], sid);
    assert_eq!(h.notes.workers_of(FOCUS), [format!("cli_{sid}")]);
    assert_eq!(h.meta("api")["stopped"], false);
    h.until("typed", || h.typed().last().map_or(false, |t| t == "back"));
    // keep: only the ownership goes; the pane runs on
    let out = h.ok("worker_stop", json!({"name": "api", "keep": true}));
    assert!(out[0].starts_with("REMOVED\t") && out[1].starts_with("NOTICE\t"), "{out:?}");
    assert_eq!(h.state("api")["proc"], "alive");
}

/// Stopped workers must not fill master_status (every call pays for each line); those that may need action stay listed.
#[test]
fn status_collapses_stopped_workers_and_lists_the_rest() {
    let h = H::new();
    for n in ["s1", "s2", "s3", "s4", "s5", "s6", "live", "dead"] {
        h.start(n, "b");
        h.settle(n);
    }
    for n in ["s1", "s2", "s3", "s4", "s5", "s6"] {
        h.ok("worker_stop", json!({"name": n, "summary": "done"}));
    }
    h.ok("worker_send", json!({"name": "dead", "text": "/exit", "force": true, "user_quote": "GO"}));
    h.until("dead", || h.state("dead")["proc"] == "dead");
    let lines = h.layer.status_lines(None);
    let listed: Vec<_> = fields(&lines, "CLI_WORKER").into_iter().map(|f| (f[1].clone(), f[2].clone())).collect();
    assert_eq!(listed, [("dead".to_string(), "dead".to_string()), ("live".into(), "alive".into())]);
    assert!(lines.contains(&"PANE_GONE\tdead\tdead".to_string()), "{lines:?}");
    assert_eq!(fields(&lines, "STOPPED_WORKERS"), [["STOPPED_WORKERS", "6", "recent: s6, s5, s4, s3, s2"]]);
}

#[test]
fn a_job_reports_when_its_turn_ends_and_is_then_stopped_unless_kept() {
    let h = H::new();
    let sid = sid_of(&h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "do it", "job": true})));
    h.until("the report", || !h.rec.jobs.lock().unwrap().is_empty());
    assert_eq!(h.rec.jobs.lock().unwrap()[0], ("api".to_string(), "all done".to_string(), false));
    h.until("the pane is stopped", || h.m.pane(h.pane("api")).is_err());
    h.until("marked stopped", || h.meta("api")["stopped"] == true);
    h.until("disowned", || h.notes.workers_of(FOCUS).is_empty());
    assert!(h.notes.inbox().is_empty());
    assert_eq!(*h.rec.closed.lock().unwrap(), [("api".to_string(), sid.clone())], "the master hears the job's worker was closed");
    h.ok("worker_start", json!({"name": "kept", "cwd": h.repo, "brief": "do it", "job": true, "keep": true}));
    h.until("the second report", || h.rec.jobs.lock().unwrap().len() == 2);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(h.state("kept")["proc"], "alive", "keep leaves the pane");
    assert_eq!(h.rec.closed.lock().unwrap().len(), 1, "a kept worker was not closed");
    assert_eq!(h.notes.workers_of(FOCUS).len(), 1);
}

#[test]
fn claims_overlap_other_focuses_and_the_user_s_words() {
    let h = H::new();
    h.ok("worker_start", json!({"name": "a", "cwd": h.repo, "brief": "b", "claim": ["src/api"]}));
    assert_eq!(h.notes.claims_of(FOCUS), [("a".to_string(), vec!["src/api".to_string()])]);
    let t = h.refused("worker_start", json!({"name": "b", "cwd": h.repo, "brief": "b", "claim": ["src/api/x"]}));
    assert!(t.contains("claim overlap: worker a (focus web-aaaa) holds src/api, which overlaps src/api/x"), "{t}");
    assert!(!h.notes_dir().join("workers/b").exists());
    assert_eq!(h.notes.claims_of(FOCUS).len(), 1, "the refused start's claim is released");
    // the focus tool warns instead of refusing
    let l = h.ok("focus", json!({"action": "claim", "name": "c", "claim": ["src/api"]}));
    assert!(l.iter().any(|x| x.starts_with("OVERLAP\t")) && l.iter().any(|x| x.starts_with("USE_WORKTREE")), "{l:?}");
    assert_eq!(h.ok("focus", json!({"action": "release", "name": "c"})), [format!("RELEASED\tc\t{FOCUS}")]);
    // another focus's worker
    let ghost = h.notes_dir().join("workers/ghost");
    std::fs::create_dir_all(&ghost).unwrap();
    ma_master::worker_files::write_meta(&ghost, &json!({"name": "ghost", "backend": "tui", "session_id": "s1", "focus": "other", "pane": 999, "cwd": "/x"})).unwrap();
    h.notes.plant("other", "cli_s1");
    for tool in ["worker_send", "worker_stop", "worker_read", "worker_keys"] {
        let t = h.refused(tool, json!({"name": "ghost", "text": "x", "mode": "screen", "keys": ["Enter"]}));
        assert!(t.contains("belongs to focus other, not to yours (web-aaaa)"), "{tool}: {t}");
    }
    assert!(h.refused("worker_send", json!({"name": "ghost", "text": "x", "any_focus": true})).contains("any_focus needs user_quote"));
    let t = h.refused("worker_send", json!({"name": "ghost", "text": "x", "any_focus": true, "user_quote": "GO"}));
    assert!(t.contains("worker ghost is gone"), "past the owner check: {t}");
    assert!(h.refused("focus", json!({"action": "move", "name": "ghost", "to": FOCUS})).contains("moving another focus's worker needs user_quote"));
    assert_eq!(h.ok("focus", json!({"action": "move", "name": "ghost", "to": FOCUS, "user_quote": "GO"})), [format!("MOVED\tcli_s1\tother\t{FOCUS}")]);
    assert!(h.notes.workers_of(FOCUS).contains(&"cli_s1".to_string()));
    assert_eq!(h.ok("focus", json!({"action": "join"})), [format!("MINE\t{FOCUS}")]);
    assert!(h.ok("focus", json!({"action": "prune"})).is_empty());
}

#[test]
fn view_goes_to_the_windows_layout_and_prints_the_viewer_lines() {
    let h = H::new();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let s2 = seen.clone();
    *h.m.layout.lock().unwrap() = Some(Box::new(move |a, p| {
        s2.lock().unwrap().push((a.to_string(), p));
        Ok(json!({"was_visible": a != "column_show"}))
    }));
    h.start("api", "b");
    assert_eq!(h.ok("worker_view", json!({"action": "hide"})), ["VIEWER_DETACHED\tmaster-agent window"]);
    assert_eq!(h.ok("worker_view", json!({"action": "show"}))[0], "VIEWER_OPENED\tmaster-agent window");
    h.ok("worker_view", json!({"action": "zoom", "name": "api"}));
    h.ok("worker_view", json!({"action": "focus", "name": "api"}));
    h.ok("worker_view", json!({"action": "rebalance"}));
    h.ok("worker_view", json!({"action": "grid"}));
    h.ok("worker_view", json!({"action": "dashboard"}));
    // the old name is an alias of the dashboard (no longer in the schema): the window gets the same command, the reply names the dashboard
    assert_eq!(h.ok("worker_view", json!({"action": "rail"})), ["LAYOUT\tdashboard\t-"]);
    let pane = Some(h.pane("api"));
    assert_eq!(*seen.lock().unwrap(), [("column_hide".to_string(), None), ("column_show".to_string(), None), ("zoom".to_string(), pane), ("focus".to_string(), pane), ("rebalance".to_string(), None), ("arrange_grid".to_string(), None), ("arrange_dashboard".to_string(), None), ("arrange_dashboard".to_string(), None)]);
    assert!(h.refused("worker_view", json!({"action": "zoom"})).contains("zoom needs name"));
}

#[test]
fn closing_a_worker_tells_the_master_to_clean_up_after_it() {
    let h = H::with(|c| c.words = ma_master::worker_hints::Words::Tool);
    h.start("api", "b");
    h.settle("api");
    let out = h.ok("worker_stop", json!({"name": "api", "summary": "did the job: all green"}));
    let line = "do WORKER_STOPPED: clean up what it left (build outputs, temp folders, a finished worktree); keep uncommitted work and anything still in use";
    assert_eq!(out.iter().filter(|l| *l == line).count(), 1, "{out:?}");
}

#[test]
fn tool_wording_names_tools_not_the_skill_s_commands() {
    let h = H::with(|c| c.words = ma_master::worker_hints::Words::Tool);
    h.start("api", "b");
    h.settle("api");
    h.m.kill(h.pane("api"), false, false).unwrap();
    h.until("dead", || h.state("api")["proc"] == "dead");
    let t = h.refused("worker_send", json!({"name": "api", "text": "x"}));
    assert!(t.contains("`worker_start` (name=api, resume=true)") && !t.contains("worker.py"), "{t}");
    let t = h.refused("worker_send", json!({"name": "api", "text": "/x"}));
    assert!(!t.contains("--raw") && !t.contains("worker.py"), "{t}");
}


/// What a window restart takes along: the workers of this window that are running (alive, waiting on a dialog) or whose process ended,
/// not the ones the master stopped and not the ones with no pane any more. Sorted by name, with the folder each runs in.
#[test]
fn taken_along_lists_alive_dialog_dead_workers_not_stopped_or_gone() {
    let mut h = H::new();
    let repo = h.repo.display().to_string();
    h.start("api", "alive one");
    h.start("old", "to be stopped");
    h.ok("worker_stop", json!({"name": "old", "summary": "did the job: all green"}));
    h.start("died", "its process ends");
    h.m.kill(h.pane("died") as u32, false, true).unwrap(); // the process ends, the pane stays: "dead"
    h.start("vanished", "its pane is removed");
    h.m.kill(h.pane("vanished") as u32, true, true).unwrap(); // pane removed: "gone"
    h.set_env(&[("FAKE_MODE", "trust")]);
    h.start("asks", "waits on the folder-trust question");
    h.until("the dialog shows", || h.state("asks")["ui"] == "trust");
    assert_eq!(h.state("died")["proc"], "dead");
    let want: Vec<(String, String)> = ["api", "asks", "died"].iter().map(|n| (n.to_string(), repo.clone())).collect();
    assert_eq!(h.layer.taken_along(), want);
}

// ---- worker_keys: named keys into a pane, as a terminal sends them ---------------------------------------------------------------------

fn raw_log(h: &H) -> Vec<u8> {
    std::fs::read(h.root().join("keys.raw")).unwrap_or_default()
}

fn with_raw(extra: &[(&str, &str)]) -> H {
    let mut h = H::new();
    let raw = h.root().join("keys.raw").display().to_string();
    let mut env = vec![("FAKE_RAW", raw.as_str())];
    env.extend_from_slice(extra);
    h.set_env(&env);
    h
}

fn wait_raw(h: &H, from: usize, want: &[u8]) {
    h.until("the pane read the bytes", || raw_log(h).len() >= from + want.len());
    assert_eq!(&raw_log(h)[from..], want);
}

#[test]
fn keys_reach_the_pane_as_a_terminal_sends_them_and_no_enter_is_added() {
    let h = with_raw(&[]);
    h.start("api", "the brief");
    h.settle("api");
    let from = raw_log(&h).len();
    let out = h.ok("worker_keys", json!({"name": "api", "keys": ["Up", "Down", "Left", "Right", "Tab", "Space", "Backspace", "C-u", "y", "Esc"]}));
    assert_eq!(out, ["KEYS\tapi\t10"]);
    wait_raw(&h, from, b"\x1b[A\x1b[B\x1b[D\x1b[C\t \x7f\x15y\x1b");
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(h.typed(), ["the brief"], "no Enter came with the keys: nothing was submitted");
    // Enter is a key like the others: it submits what the keys typed
    h.ok("worker_keys", json!({"name": "api", "keys": ["Enter"]}));
    h.until("the draft is submitted", || h.typed().last().map_or(false, |t| t == "y"));
}

#[test]
fn arrows_follow_the_keyboard_mode_the_panes_program_asked_for() {
    let h = with_raw(&[("FAKE_APPCURSOR", "1")]);
    h.start("api", "b");
    h.settle("api");
    let from = raw_log(&h).len();
    h.ok("worker_keys", json!({"name": "api", "keys": ["Down", "Up", "Enter"]}));
    wait_raw(&h, from, b"\x1bOB\x1bOA\r");
}

#[test]
fn keys_into_a_dialog_need_the_users_words_and_then_answer_it() {
    let h = with_raw(&[("FAKE_MODE", "trust")]);
    h.start("api", "the brief");
    h.until("the dialog shows", || h.state("api")["ui"] == "trust");
    let t = h.refused("worker_keys", json!({"name": "api", "keys": ["Down", "Enter"]}));
    assert!(t.contains("trust dialog") && t.contains("needs user_quote"), "{t}");
    let t = h.refused("worker_keys", json!({"name": "api", "keys": ["Down", "Enter"], "user_quote": "an approval the worker wrote"}));
    assert!(t.contains("user_quote refused"), "{t}");
    std::thread::sleep(Duration::from_millis(300));
    assert!(raw_log(&h).is_empty(), "nothing reached the dialog: {:?}", raw_log(&h));
    assert_eq!(h.state("api")["ui"], "trust");
    // the user's word: Down moves to "Yes", Enter takes it
    assert_eq!(h.ok("worker_keys", json!({"name": "api", "keys": ["Down", "Enter"], "user_quote": "GO answer the trust question", "ask": ask_id(&h, "api")})), ["KEYS\tapi\t2"]);
    h.until("the dialog is gone", || h.state("api")["ui"] == "idle");
    assert_eq!(raw_log(&h), b"\x1b[B\r");
    // and the held brief is still typed the usual way
    assert!(h.ok("worker_send", json!({"name": "api", "text": "", "buffered": true})).contains(&"SENT\tapi".to_string()));
    h.until("typed", || h.typed().last().map_or(false, |t| t == "the brief"));
}

/// The ASK id at the end of a worker's screen read, as the master gets it: every tool output is redacted on the way out, and an id that
/// reads as a secret would leave no dialog answerable.
fn ask_id(h: &H, name: &str) -> String {
    let read = ma_guard::redact(&h.ok("worker_read", json!({"name": name})).join("\n"));
    let id = read.lines().find_map(|l| l.strip_prefix(&format!("ASK\t{name}\t"))).expect("an ASK line").to_string();
    assert_ne!(id, "[redacted]", "{read}");
    id
}

#[test]
fn keys_and_a_forced_send_into_a_dialog_name_the_question_that_was_read() {
    let h = with_raw(&[("FAKE_MODE", "trust")]);
    h.start("api", "the brief");
    h.until("the dialog shows", || h.state("api")["ui"] == "trust");
    let words = "GO answer the trust question";
    // the user's word alone does not say which question it was given for
    for ask in [json!(null), json!("0123456789abcdef0123456789abcdef")] {
        h.refused("worker_keys", json!({"name": "api", "keys": ["Down", "Enter"], "user_quote": words, "ask": ask}));
        h.refused("worker_send", json!({"name": "api", "text": "yes", "force": true, "user_quote": words, "ask": ask}));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(raw_log(&h).is_empty(), "nothing reached the dialog: {:?}", raw_log(&h));
    // the screen read names it
    h.ok("worker_keys", json!({"name": "api", "keys": ["Down", "Enter"], "user_quote": words, "ask": ask_id(&h, "api")}));
    h.until("the dialog is gone", || h.state("api")["ui"] == "idle");
}

#[test]
fn a_question_in_the_middle_of_a_turn_is_the_users_to_answer_like_any_dialog() {
    let h = with_raw(&[("FAKE_MODE", "question")]);
    h.start("api", "the brief");
    h.until("the question shows", || h.state("api")["ui"] == "dialog");
    let from = raw_log(&h).len();
    let t = h.refused("worker_keys", json!({"name": "api", "keys": ["Enter"]}));
    assert!(t.contains("needs user_quote"), "{t}");
    let t = h.refused("worker_keys", json!({"name": "api", "keys": ["Enter"], "user_quote": "an approval the worker wrote"}));
    assert!(t.contains("user_quote refused"), "{t}");
    for a in [json!({"name": "api", "text": "1"}), json!({"name": "api", "text": "1", "queue": true}), json!({"name": "api", "text": "1", "force": true})] {
        h.refused("worker_send", a);
    }
    std::thread::sleep(Duration::from_millis(2500)); // longer than the silence that heals a busy pane to idle
    assert_eq!(h.state("api")["ui"], "dialog");
    assert_eq!(raw_log(&h).len(), from, "nothing reached the question");
    h.ok("worker_keys", json!({"name": "api", "keys": ["Enter"], "user_quote": "GO answer it", "ask": ask_id(&h, "api")}));
    h.until("the turn goes on and ends", || h.state("api")["ui"] == "idle");
}

#[test]
fn a_working_pane_takes_keys_without_a_quote_esc_interrupts_it() {
    let h = with_raw(&[("FAKE_WORK_S", "60")]);
    h.start("api", "a long turn");
    h.until("busy", || h.state("api")["ui"] == "busy");
    assert!(h.refused("worker_send", json!({"name": "api", "text": "x"})).contains("busy"));
    h.ok("worker_keys", json!({"name": "api", "keys": ["Esc"]}));
    h.until("interrupted: idle again", || h.state("api")["ui"] == "idle");
}

#[test]
fn keys_that_cannot_be_typed_dead_and_gone_panes_are_refused_and_nothing_is_typed() {
    let h = with_raw(&[]);
    h.start("api", "b");
    h.settle("api");
    let from = raw_log(&h).len();
    for (keys, why) in [(json!([]), "keys is empty"), (json!(["Down", "a\nb"]), "control characters"), (json!(["C-1"]), "C-<letter>"), (json!(["\u{1b}[31m"]), "control characters")] {
        let t = h.refused("worker_keys", json!({"name": "api", "keys": keys}));
        assert!(t.contains(why), "{keys}: {t}");
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(raw_log(&h).len(), from, "a refused call typed nothing, not even its good entries");
    h.start("died", "b");
    h.m.kill(h.pane("died"), false, true).unwrap();
    assert!(h.refused("worker_keys", json!({"name": "died", "keys": ["Enter"]})).contains("worker died is dead"));
    h.start("vanished", "b");
    h.m.kill(h.pane("vanished"), true, true).unwrap();
    assert!(h.refused("worker_keys", json!({"name": "vanished", "keys": ["Enter"]})).contains("worker vanished is gone"));
    assert!(h.refused("worker_keys", json!({"name": "nobody", "keys": ["Enter"]})).contains("nobody"));
}

#[test]
fn focused_says_which_pane_the_window_has_focused() {
    let h = H::new();
    h.start("api", "b");
    let (api, master) = (h.pane("api"), h.ctx.pane);
    let focus = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(master));
    let f2 = focus.clone();
    *h.m.layout.lock().unwrap() = Some(Box::new(move |a, _| {
        assert_eq!(a, "info");
        Ok(json!({"focus": f2.load(std::sync::atomic::Ordering::SeqCst)}))
    }));
    assert_eq!(h.ok("worker_view", json!({"action": "focused"})), [format!("FOCUSED\tmaster\t{master}")]);
    focus.store(api, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(h.ok("worker_view", json!({"action": "focused"})), [format!("FOCUSED\tapi\t{api}")]);
}

// ---- a window restart: the snapshot, one worker back, the continue message (restore.rs of master-agent drives them) -----------------------------

/// A worker of another window in the same notes folder names a pane of THAT window: the number may collide with one here, and it is not taken along.
#[test]
fn taken_along_ignores_workers_of_another_window() {
    let h = H::new();
    h.start("api", "mine");
    h.start("theirs", "another window's");
    let d = h.notes_dir().join("workers/theirs");
    ma_master::worker_files::update_meta(&d, &[("sock", json!("/tmp/another-window/1.sock"))]).unwrap();
    let names: Vec<String> = h.layer.taken_along().into_iter().map(|w| w.0).collect();
    assert_eq!(names, ["api"], "the other window's worker has a pane number that means nothing here");
    assert_eq!(fields(&h.layer.status_lines(Some("theirs")), "CLI_WORKER")[0][2], "gone");
}

/// The snapshot lists the workers in pane order (not name order): that is the order the new panes are numbered in.
#[test]
fn the_snapshot_lists_workers_in_pane_order_with_their_session_ids() {
    let h = H::new();
    let zed = sid_of(&h.start("zed", "first"));
    let amy = sid_of(&h.start("amy", "second"));
    let snap = h.layer.snapshot_workers();
    assert_eq!(snap.iter().map(|w| (w.name.as_str(), w.sid.as_str())).collect::<Vec<_>>(), [("zed", zed.as_str()), ("amy", amy.as_str())]);
    assert!(snap[0].pane < snap[1].pane);
    assert_eq!(h.layer.taken_along().iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["amy", "zed"], "taken_along keeps its name order");
}

/// A turn the restart cut (process ended, no end_turn) is continued with the fixed message exactly once; asking again does nothing.
#[test]
fn a_cut_turn_is_continued_once_and_asking_again_does_nothing() {
    let mut h = H::new();
    h.set_env(&[("FAKE_WORK_S", "300")]);
    let sid = sid_of(&h.start("api", "long job"));
    h.until("the turn runs", || h.state("api")["ui"] == "busy");
    let snap = h.layer.snapshot_workers();
    let key = snap[0].cut.clone().expect("a busy worker with an unfinished turn is cut");
    h.m.kill(h.pane("api"), false, true).unwrap(); // the restart's SIGTERM: the process ends mid-turn
    h.until("the pane is dead", || h.state("api")["proc"] == "dead");
    h.layer.restore_worker(h.ctx.pane, "api").unwrap();
    h.until("the resumed claude reports its session", || h.layer.worker_session("api").as_deref() == Some(sid.as_str()));
    assert_eq!(h.layer.continue_cut("api", &key, "CONTINUE-NOW"), ma_master::Continued::Sent);
    assert_eq!(h.layer.continue_cut("api", &key, "CONTINUE-NOW"), ma_master::Continued::Skipped("already continued".into()));
    h.until("typed", || h.typed().iter().any(|t| t == "CONTINUE-NOW"));
    std::thread::sleep(Duration::from_millis(700));
    let typed = h.typed();
    assert_eq!(typed.iter().filter(|t| *t == "CONTINUE-NOW").count(), 1, "{typed:?}");
    assert_eq!(typed.iter().filter(|t| *t == "long job").count(), 1, "the prompt is not typed again: {typed:?}");
    assert_eq!(h.meta("api")["continued"], json!(key), "logged for the guard");
}

/// A turn that ended is not cut: no key, and a stale key (the turn finished meanwhile) is skipped, not typed.
#[test]
fn a_finished_turn_has_no_cut_key_and_a_stale_one_is_skipped() {
    let h = H::new();
    h.start("api", "quick");
    h.settle("api");
    assert_eq!(h.layer.snapshot_workers()[0].cut, None);
    assert_eq!(h.layer.continue_cut("api", "line0", "CONTINUE-NOW"), ma_master::Continued::Skipped("the turn is not cut any more".into()));
    assert!(!h.typed().iter().any(|t| t == "CONTINUE-NOW"));
}


// ---- the ended record: a worker stopped with a summary stays on the board's Done column ----------------------------------------------

fn done_file(h: &H) -> std::path::PathBuf {
    h.notes_dir().join("focus").join(FOCUS).join("done.json")
}

fn done_records(h: &H) -> Vec<serde_json::Value> {
    let t = std::fs::read_to_string(done_file(h)).unwrap_or_default();
    serde_json::from_str::<serde_json::Value>(&t).map(|v| v["done"].as_array().cloned().unwrap_or_default()).unwrap_or_default()
}

#[test]
fn stopping_without_a_summary_is_refused_and_touches_nothing_while_keep_needs_none() {
    let h = H::new();
    h.start("api", "b");
    h.settle("api");
    let pane = h.pane("api");
    for args in [json!({"name": "api"}), json!({"name": "api", "summary": ""}), json!({"name": "api", "summary": "  \n\t "}), json!({"name": "api", "keep": false})] {
        let t = h.refused("worker_stop", args.clone());
        assert!(t.contains("summary") && t.contains("worker_stop"), "the error tells the caller to pass a summary: {t}");
        assert_eq!(h.state("api")["proc"], "alive", "{args}: the pane runs on");
        assert!(h.m.pane(pane).is_ok(), "{args}: the pane is still there");
        assert_ne!(h.meta("api")["stopped"], true, "{args}");
        assert!(done_records(&h).is_empty(), "{args}");
    }
    // keep only drops ownership of a running pane: no summary, no record
    let out = h.ok("worker_stop", json!({"name": "api", "keep": true}));
    assert!(out.iter().any(|l| l.starts_with("NOTICE\t")), "{out:?}");
    assert_eq!(h.state("api")["proc"], "alive");
    assert!(done_records(&h).is_empty());
}

#[test]
fn stopping_with_a_summary_keeps_an_ended_record_the_done_column_reads() {
    let h = H::new();
    h.start("api", "b");
    h.settle("api");
    let before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    // the summary is redacted, control characters go, a long one is cut; its first line is what the card shows
    let long = "x".repeat(5000);
    let out = h.ok("worker_stop", json!({"name": "api", "summary": format!("Fixed the parser.\u{1b}[31m\nAll 12 tests pass. token sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAA {long}")}));
    assert!(out.iter().any(|l| l.starts_with("WORKER_STOPPED\tapi\t")), "{out:?}");
    let recs = done_records(&h);
    assert_eq!(recs.len(), 1, "{recs:?}");
    let r = &recs[0];
    assert_eq!((r["name"].as_str(), r["how"].as_str(), r["status"].clone()), (Some("api"), Some("stopped"), serde_json::Value::Null), "{r}");
    let s = r["summary"].as_str().unwrap();
    assert!(s.starts_with("Fixed the parser.") && s.contains("\nAll 12 tests pass."), "{s}");
    assert!(!s.contains('\u{1b}') && !s.contains("sk-ant-api03-AAAA"), "no control characters, no secret: {s}");
    assert!(s.chars().count() <= 2000, "{}", s.chars().count());
    let at = r["ended_ms"].as_u64().unwrap();
    assert!(at >= before && at < before + 20_000, "{at} vs {before}");
    // the pane itself is gone: the record is all the board has of it
    assert!(h.m.pane(h.pane("api")).is_err());
    // written whole, privately
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(done_file(&h)).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_pane_that_had_already_ended_is_recorded_with_its_exit_status() {
    let h = H::new();
    h.start("died", "its process ends");
    h.m.kill(h.pane("died"), false, true).unwrap(); // the process ends, the pane stays: "dead"
    h.until("dead", || h.state("died")["proc"] == "dead");
    h.ok("worker_stop", json!({"name": "died", "summary": "Gave up: the build never finished."}));
    let r = &done_records(&h)[0];
    assert_eq!((r["name"].as_str(), r["how"].as_str()), (Some("died"), Some("ended")), "{r}");
}

#[test]
fn the_record_list_is_newest_first_one_per_name_and_at_most_ten() {
    let h = H::new();
    for n in 0..12 {
        let name = format!("w{n:02}");
        h.start(&name, "b");
        h.ok("worker_stop", json!({"name": name, "summary": format!("summary {n}")}));
        std::thread::sleep(Duration::from_millis(5));
    }
    let names: Vec<String> = done_records(&h).iter().map(|r| r["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, (2..12).rev().map(|n| format!("w{n:02}")).collect::<Vec<_>>(), "the ten that ended last, newest first");
    // the same name again replaces its record (and moves it to the front)
    h.ok("worker_start", json!({"name": "w05", "cwd": h.repo, "brief": "again", "resume": true}));
    assert!(done_records(&h).iter().all(|r| r["name"] != "w05"), "a worker that runs again has no ended record");
    h.ok("worker_stop", json!({"name": "w05", "summary": "second round"}));
    let recs = done_records(&h);
    assert_eq!((recs[0]["name"].as_str(), recs[0]["summary"].as_str(), recs.len()), (Some("w05"), Some("second round"), 10), "{recs:?}");
    assert_eq!(recs.iter().filter(|r| r["name"] == "w05").count(), 1);
}

#[test]
fn a_job_that_is_stopped_after_its_report_leaves_the_report_as_its_summary() {
    let h = H::new();
    h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "do it", "job": true}));
    h.until("the report", || !h.rec.jobs.lock().unwrap().is_empty());
    h.until("the record", || !done_records(&h).is_empty());
    let r = &done_records(&h)[0];
    assert_eq!((r["name"].as_str(), r["summary"].as_str(), r["how"].as_str()), (Some("api"), Some("all done"), Some("stopped")), "{r}");
}

/// Protects: the master's rules stay with the master: a brief, and a resume's brief, are typed as written, with nothing put after them.
#[test]
fn a_brief_is_typed_as_written_also_when_the_master_has_rules() {
    let h = H::new();
    h.notes.set_rules(&["2026-12-01 10:00 [web-aaaa] rule: never deploy on Friday"]);
    h.start("api", "build the thing");
    assert_eq!(h.typed(), ["build the thing"]);
    let ledger = std::fs::read_to_string(h.notes_dir().join("workers/api/sent.jsonl")).unwrap();
    assert!(ledger.contains(&echo_hash("build the thing")), "what is recorded as sent is what was typed");
    h.ok("worker_stop", json!({"name": "api", "summary": "built"}));
    h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "welcome back", "resume": true}));
    h.until("the resume's brief", || h.typed().len() == 2);
    assert_eq!(h.typed()[1], "welcome back");
}
