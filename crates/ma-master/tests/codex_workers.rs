//! Codex workers against a real Manager, real PTYs and a fake codex (tests/fake_codex.py): start, state, send, resume, permission.
mod common;
use common::*;
use serde_json::{json, Value};
use std::path::Path;

/// (never the machine's own ~/.codex: CODEX_HOME is unset and HOME is the test's folder)
fn harness(env: &[(&str, &str)]) -> H {
    let mut h = H::with(|c| {
        let home = c.home.clone().unwrap();
        c.mcp_exe = Some(home.join("hook"));
        c.prefs = Some(home.join("ui.toml"));
    });
    let codex = format!("python3 -I {}", Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_codex.py").display());
    let mut all = vec![("BRIDGE_CODEX", codex.as_str())];
    all.extend_from_slice(env);
    h.set_env(&all);
    h
}

fn start(h: &H, name: &str, brief: &str, more: Value) -> Vec<String> {
    let mut a = json!({"name": name, "cwd": h.repo, "brief": brief, "agent": "codex"});
    a.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    h.ok("worker_start", a)
}

/// The dialog is up and drawn to its end.
fn asking(h: &H) -> bool {
    let s = h.state("api");
    s["ui"] == "permission" && s["since_ms"].as_u64().unwrap_or(0) > 700
}

fn argv(h: &H) -> Vec<String> {
    h.env_dump()["argv"].as_array().unwrap().iter().skip(1).map(|a| a.as_str().unwrap().to_string()).collect()
}

#[test]
fn a_codex_worker_starts_reports_takes_a_message_and_resumes_its_own_session() {
    let h = harness(&[]);
    let lines = start(&h, "api", "line one\nline two", json!({}));
    let sid = fields(&lines, "STARTED")[0][2].clone();
    assert_eq!(fields(&lines, "AGENT")[0], ["AGENT", "api", "codex", "ask"]);
    let added = fields(&lines, "ADDED").into_iter().map(|f| f[1].clone()).collect::<Vec<_>>().join("\n");
    assert!(added.contains("[[hooks.Stop.hooks]]") && added.contains("trusted_hash"), "the added lines are shown: {added}");
    assert!(h.root().join(".codex/master-agent.config.toml").is_file() && !h.root().join(".codex/config.toml").exists(), "only the window's profile is written");
    assert_eq!(h.typed(), ["line one\nline two"], "the whole multi-line message, one submit");
    assert_eq!(argv(&h), ["-p", "master-agent", "--no-daemon", "-s", "workspace-write", "-a", "on-request"]);
    h.settle("api");

    // the window knows the pane by its own id, and keeps Codex's for the resume
    let st = h.state("api");
    assert_eq!((st["agent"].as_str(), st["mode"].as_str(), st["session_id"].as_str()), (Some("codex"), Some("ask"), Some(sid.as_str())), "{st}");
    h.until("kept for resume", || h.meta("api")["agent_session"].is_string() && h.meta("api")["transcript"].is_string());
    let own = h.meta("api")["agent_session"].as_str().unwrap().to_string();
    assert_ne!(own, sid);
    assert_eq!(h.meta("api")["agent"], "codex");

    let turn = h.ok("worker_read", json!({"name": "api", "mode": "turn"}));
    assert_eq!(&turn[..2], ["RESULT\tapi\tdone", "REPORT\tapi\tall done"]);
    assert!(h.ok("worker_send", json!({"name": "api", "text": "again"})).contains(&"SENT\tapi".to_string()));
    h.until("typed", || h.typed().last().is_some_and(|t| t == "again"));
    h.settle("api");
    assert!(h.layer.status_lines(None).contains(&"AGENT\tapi\tcodex\task".to_string()));

    h.ok("worker_stop", json!({"name": "api", "summary": "did the job: all green"}));
    let lines = h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "go on", "resume": true, "permissions": "read-only"}));
    assert_eq!(fields(&lines, "AGENT")[0][3], "read-only");
    assert!(fields(&lines, "ADDED").is_empty(), "nothing to add the second time: {lines:?}");
    h.until("typed", || h.typed().last().is_some_and(|t| t == "go on"));
    let a = argv(&h);
    assert_eq!((a[0].as_str(), a.last().unwrap().as_str()), ("resume", own.as_str()), "{a:?}");
    assert!(a.join(" ").contains("-s read-only -a on-request"), "{a:?}");
}

#[test]
fn more_than_the_users_default_needs_their_words_and_the_default_is_theirs_to_set() {
    let h = harness(&[]);
    let call = |extra: Value| {
        let mut a = json!({"name": "api", "cwd": h.repo, "brief": "b", "agent": "codex"});
        a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        a
    };
    assert!(h.refused("worker_start", call(json!({"permissions": "full"}))).contains("needs user_quote"));
    assert!(h.refused("worker_start", call(json!({"permissions": "full", "user_quote": "nope"}))).contains("user_quote refused"));
    assert!(h.refused("worker_start", call(json!({"permissions": "yolo"}))).contains("is not one of"));
    assert!(h.refused("worker_start", call(json!({"cloud": true}))).contains("does not run in the cloud"));
    assert!(h.refused("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "b", "permissions": "ask"})).contains("for a Codex worker"));
    assert!(!h.notes_dir().join("workers/api").exists(), "a refused start leaves nothing behind");
    let lines = start(&h, "api", "b", json!({"permissions": "full", "user_quote": "GO full"}));
    assert_eq!(fields(&lines, "AGENT")[0][3], "full");
    assert!(argv(&h).join(" ").contains("-s danger-full-access -a never"));

    std::fs::write(h.root().join("ui.toml"), "codex_permissions = full\n").unwrap();
    assert_eq!(fields(&start(&h, "web", "b", json!({})), "AGENT")[0][3], "full");
    std::fs::write(h.root().join("ui.toml"), "codex_permissions = everything\n").unwrap();
    assert!(h.refused("worker_start", json!({"name": "db", "cwd": h.repo, "brief": "b", "agent": "codex"})).contains("codex_permissions"));
}

/// A worker whose box holds `draft`, typed at the Mac.
fn drafted(env: &[(&str, &str)], draft: &str) -> (H, u32) {
    let h = harness(env);
    start(&h, "api", "b", json!({}));
    h.settle("api");
    let id = h.pane("api");
    typed_at_the_mac(&h, id, draft);
    h.until("the draft is seen", || h.state("api")["draft"] == true);
    (h, id)
}

fn typed_at_the_mac(h: &H, id: u32, text: &str) {
    h.m.pane(id).unwrap().user_input(format!("\x1b[200~{}\x1b[201~", text.replace('\n', "\r")).as_bytes());
}

/// The turn is over (with text in the box again, [`H::settle`] would wait for ever).
fn over(h: &H) {
    h.until("the turn is over", || {
        let s = h.state("api");
        s["ui"] == "idle" && s["since_ms"].as_u64().unwrap_or(0) > 600
    });
}

/// The person's own Enter: what the box held is what the agent gets.
fn submits(h: &H, id: u32, draft: &str) {
    let n = h.typed().len();
    h.m.pane(id).unwrap().user_input(b"\r");
    h.until("the person's own submit", || h.typed().len() > n);
    assert_eq!(h.typed().last().map(String::as_str), Some(draft));
}

fn saved_drafts(h: &H) -> Vec<String> {
    let dir = h.root().join(".config/master-agent/state/drafts");
    std::fs::read_dir(dir).into_iter().flatten().map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap()).collect()
}

const DRAFT: &str = "  dòng một: tiếng Việt 🚀\n\nthụt vào 'nháy' \"kép\" $HOME  \n";

/// Codex has no prompt stash: the window takes the typed text out, sends, and types it back. The message goes alone, and the text is in
/// the box as it was, spaces and blank lines at both ends included.
#[test]
fn a_message_from_the_phone_goes_around_the_text_in_a_codex_box() {
    let (h, id) = drafted(&[], DRAFT);
    let before = h.typed().len();
    h.m.send_around_draft(id, "from the phone").unwrap();
    h.until("sent", || h.typed().len() > before);
    assert_eq!(h.typed()[before..], ["from the phone"]);
    over(&h);
    assert_eq!(h.state("api")["draft"], true);
    assert!(saved_drafts(&h).is_empty(), "no copy stays once it is seen back");
    // twice in a row, the second while it works
    h.m.send_around_draft(id, "one").unwrap();
    h.m.send_around_draft(id, "two").unwrap();
    h.until("both", || h.typed().len() == before + 3);
    over(&h);
    submits(&h, id, DRAFT);
}

#[test]
fn worker_send_goes_around_a_codex_draft_too() {
    let (h, id) = drafted(&[], "half a thought");
    assert!(h.ok("worker_send", json!({"name": "api", "text": "from the master"})).contains(&"SENT\tapi".to_string()));
    h.until("sent", || h.typed().last().is_some_and(|t| t == "from the master"));
    over(&h);
    submits(&h, id, "half a thought");
}

/// Text that cannot be typed back (here a folded paste): refused as it stands, and deleted only when the sender, warned, says so, with the
/// token of the box it was warned about.
#[test]
fn a_codex_draft_that_cannot_be_kept_is_deleted_only_on_the_senders_word() {
    let (h, id) = drafted(&[], &"x".repeat(1200));
    let before = h.typed();
    let e = h.m.send_around_draft(id, "from the phone").unwrap_err();
    assert_eq!((e.code, e.msg.contains("folded paste")), ("draft", true), "{}", e.msg);
    let token = e.discard.expect("a choice is offered");
    assert_eq!(h.typed(), before);

    // the box changed since the warning
    h.m.pane(id).unwrap().user_input(b"y");
    let e = h.m.send_discarding(id, "from the phone", true, &token).unwrap_err();
    assert_eq!((e.code, e.msg.contains("changed since")), ("draft", true), "{}", e.msg);
    assert_eq!((h.typed(), h.state("api")["draft"] == true), (before.clone(), true), "a stale confirm deletes nothing");

    h.m.send_discarding(id, "from the phone", true, &e.discard.unwrap()).unwrap();
    h.until("sent", || h.typed().len() > before.len());
    assert_eq!(h.typed()[before.len()..], ["from the phone"], "the message alone");
    h.settle("api");
    assert_eq!(h.state("api")["draft"], false, "the text is gone");
}

#[test]
fn the_master_deletes_a_draft_only_with_the_users_words() {
    let (h, _) = drafted(&[("FAKE_NO_EDITOR", "1")], "half a thought");
    let before = h.typed();
    let why = h.refused("worker_send", json!({"name": "api", "text": "go"}));
    assert!(why.contains("a menu or a popup") && why.contains("discard_draft=") && why.contains("Ask the user"), "{why}");
    let token = why.split("discard_draft=").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
    assert!(h.refused("worker_send", json!({"name": "api", "text": "go", "discard_draft": token})).contains("discard_draft needs user_quote"));
    assert!(h.refused("worker_send", json!({"name": "api", "text": "go", "discard_draft": "0000", "user_quote": "GO"})).contains("changed since"));
    assert_eq!(h.typed(), before);
    assert!(h.ok("worker_send", json!({"name": "api", "text": "go", "discard_draft": token, "user_quote": "GO: delete it"})).contains(&"SENT\tapi".to_string()));
    h.until("sent", || h.typed().len() > before.len());
    assert_eq!(h.typed()[before.len()..], ["go"]);
}

/// The agent asks something right after the message: the box is gone, so the text cannot go back. It is on disk and the sender is told.
#[test]
fn a_draft_that_cannot_go_back_is_kept_on_disk_and_said() {
    let (h, id) = drafted_approve();
    let r = h.m.send_around_draft(id, "run it").unwrap();
    assert!(r["note"].as_str().is_some_and(|n| n.contains("could not be put back") && n.contains("/drafts/")), "{r}");
    assert_eq!(saved_drafts(&h), ["half a thought"]);
}

/// (the first turn of this one is answered before the draft is typed)
fn drafted_approve() -> (H, u32) {
    let h = harness(&[("FAKE_MODE", "approve")]);
    start(&h, "api", "b", json!({}));
    let id = h.pane("api");
    h.until("asking", || asking(&h));
    h.m.pane(id).unwrap().user_input(b"y");
    h.settle("api");
    typed_at_the_mac(&h, id, "half a thought");
    h.until("the draft is seen", || h.state("api")["draft"] == true);
    (h, id)
}

/// The Enter is not taken: the message must not stay where the person's text was.
#[test]
fn a_message_that_is_not_submitted_gives_the_box_back() {
    let (h, id) = drafted(&[], "half a thought");
    let pane = h.m.pane(id).unwrap();
    let env = pane.env();
    let mut deaf = env.clone();
    deaf.insert("FAKE_DEAF_ENTER".into(), "1".into());
    let argv = pane.info()["argv"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect();
    h.m.respawn(id, argv, Some(deaf), None).unwrap();
    h.until("its box", || h.state("api")["ui"] == "idle" && h.m.pane(id).unwrap().input_box());
    typed_at_the_mac(&h, id, "half a thought");
    h.until("the draft is seen", || h.state("api")["draft"] == true);
    let e = h.m.send_around_draft(id, "from the phone").unwrap_err();
    assert_eq!((e.code, e.msg.contains("nothing was sent")), ("busy", true), "{}", e.msg);
    let shown = h.m.pane(id).unwrap().screen_text(40, false).join("\n");
    assert!(shown.contains("half a thought") && !shown.contains("from the phone"), "{shown}");
}

/// The window takes Codex's editor for itself only when it asked: the person's Ctrl+G still runs their own.
#[test]
fn the_persons_own_ctrl_g_runs_their_editor() {
    let marks = tempfile::tempdir().unwrap();
    let editor = marks.path().join("my editor.sh");
    let seen = marks.path().join("seen");
    std::fs::write(&editor, format!("#!/bin/sh\ncp \"$1\" '{}'\n", seen.display())).unwrap();
    std::fs::set_permissions(&editor, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let mine = format!("'{}'", editor.display());
    let (h, id) = drafted(&[("EDITOR", &mine)], "half a thought");
    h.m.pane(id).unwrap().user_input(b"\x07");
    h.until("their editor ran", || std::fs::read_to_string(&seen).is_ok_and(|t| t == "half a thought"));
}

/// Claude accounts are Claude's: a switch leaves a Codex worker running, and a resume never changes a worker's agent.
#[test]
fn a_claude_account_switch_leaves_codex_workers_and_a_resume_keeps_the_agent() {
    let h = harness(&[]);
    start(&h, "api", "b", json!({}));
    h.settle("api");
    h.until("kept", || h.meta("api")["transcript"].is_string());
    let other = ma_core::account::Who { id: "other".into(), org: "other-org".into() };
    let lines = h.layer.account_switch(&other, None, &[]).unwrap();
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(h.state("api")["proc"], "alive");
    h.ok("worker_stop", json!({"name": "api", "summary": "did the job: all green"}));
    let t = h.refused("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "b", "resume": true, "agent": "claude"}));
    assert!(t.contains("keeps its agent"), "{t}");
}

/// A window restart brings a Codex worker back as Codex, in its own session and its mode (no new quote), and continues the cut turn.
#[test]
fn a_window_restart_brings_a_codex_worker_back_and_continues_its_cut_turn() {
    let h = harness(&[("FAKE_WORK_S", "60")]);
    start(&h, "api", "long job", json!({"permissions": "full", "user_quote": "GO full"}));
    h.until("kept", || h.meta("api")["agent_session"].is_string() && h.meta("api")["transcript"].is_string() && h.state("api")["ui"] == "busy");
    let own = h.meta("api")["agent_session"].as_str().unwrap().to_string();
    let snap = h.layer.snapshot_workers();
    assert_eq!((snap.len(), snap[0].state.as_str()), (1, "alive"), "{snap:?}");
    let key = snap[0].cut.clone().expect("the turn in progress is a cut one");

    let old = h.pane("api");
    h.m.kill(old, false, true).unwrap();
    h.until("ended", || h.state("api")["proc"] != "alive");
    h.layer.restore_worker(h.ctx.pane, "api").unwrap();
    assert_eq!(h.layer.continue_cut("api", &key, "go on after the restart"), ma_master::Continued::Sent);
    h.until("typed", || h.typed().last().is_some_and(|t| t == "go on after the restart"));
    let a = argv(&h);
    assert_eq!((a[0].as_str(), a.last().unwrap().as_str()), ("resume", own.as_str()), "{a:?}");
    assert!(a.join(" ").contains("-s danger-full-access -a never"), "{a:?}");
}

#[test]
fn a_permission_question_is_read_whole_and_answered() {
    let approved = tempfile::NamedTempFile::new().unwrap();
    let h = harness(&[("FAKE_MODE", "approve"), ("FAKE_APPROVED", approved.path().to_str().unwrap())]);
    start(&h, "api", "write the file", json!({}));
    h.until("asks", || asking(&h));
    let pane = h.m.pane(h.pane("api")).unwrap();
    let ask = pane.ask().unwrap();
    assert_eq!(ask.title, "Would you like to run the following command?");
    assert!(ask.whole && ask.exact && ask.body.iter().any(|l| l.contains("out.txt")), "{ask:?}");
    assert_eq!(ask.options.len(), 2);
    // nothing is typed into it
    assert!(h.refused("worker_send", json!({"name": "api", "text": "x"})).contains("dialog"));
    h.ok("worker_keys", json!({"name": "api", "keys": ["Enter"], "ask": ask.id, "user_quote": "GO approve"}));
    h.until("answered", || std::fs::read_to_string(approved.path()).unwrap() == "yes");
    h.settle("api");
    assert!(pane.ask().is_none());
    assert_eq!(h.typed(), ["write the file"]);
}

#[test]
fn a_declined_question_ends_the_turn_without_a_stop() {
    let approved = tempfile::NamedTempFile::new().unwrap();
    let h = harness(&[("FAKE_MODE", "approve"), ("FAKE_APPROVED", approved.path().to_str().unwrap())]);
    start(&h, "api", "write the file", json!({}));
    h.until("asks", || asking(&h));
    let ask = h.m.pane(h.pane("api")).unwrap().ask().unwrap();
    h.ok("worker_keys", json!({"name": "api", "keys": ["Esc"], "ask": ask.id, "user_quote": "GO deny"}));
    h.until("declined", || std::fs::read_to_string(approved.path()).unwrap() == "no");
    h.settle("api");
    let st = h.state("api");
    assert_eq!((st["signals"]["s1_busy"].as_bool(), st["signals"]["attention"].as_str()), (Some(false), None), "{st}");
}

/// The phone and browser answer by choice number: the highlight is moved to that choice, then Enter.
#[test]
fn a_device_picks_a_choice_of_a_codex_question_by_its_number() {
    let approved = tempfile::NamedTempFile::new().unwrap();
    let h = harness(&[("FAKE_MODE", "approve"), ("FAKE_APPROVED", approved.path().to_str().unwrap())]);
    start(&h, "api", "write the file", json!({}));
    h.until("asks", || asking(&h));
    let pane = h.m.pane(h.pane("api")).unwrap();
    let ask = pane.ask().unwrap();
    h.until("still", || pane.settled(&ask.id));
    pane.answer_ask(&ask.id, 1).unwrap_or_else(|e| panic!("{}", e.msg));
    h.until("declined", || std::fs::read_to_string(approved.path()).unwrap() == "no");
    h.settle("api");
    assert!(pane.ask().is_none());
}

#[test]
fn a_trust_dialog_is_left_to_the_user_and_the_brief_waits() {
    let h = harness(&[("FAKE_MODE", "trust")]);
    let lines = start(&h, "api", "the brief", json!({}));
    let nu = &fields(&lines, "NEEDS_USER")[0];
    assert_eq!((nu[1].as_str(), nu[2].as_str()), ("api", "trust"));
    assert!(nu[3].contains("Trust and continue"), "{nu:?}");
    assert!(h.typed().is_empty(), "nothing typed into the dialog");
    let _ = h.m.send(h.pane("api"), None, "\r".into(), false, true, false);
    h.until("the dialog is gone", || h.state("api")["ui"] == "idle");
    assert!(h.ok("worker_send", json!({"name": "api", "text": "", "buffered": true})).contains(&"SENT\tapi".to_string()));
    h.until("typed", || h.typed().last().is_some_and(|t| t == "the brief"));
}
