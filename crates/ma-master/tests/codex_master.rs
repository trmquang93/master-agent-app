//! Codex as the master: an event reaches an idle Codex pane typed through the window's send path, a draft holds events and comes back
//! untouched, Codex's SessionStart reply and PostToolUse context fit its schema, and a `user_quote` counts only a prompt the rollout
//! proves the user typed (`task_started.turn_attribution.turn_trigger == "user"`).
mod ev;
mod mcommon;
use ev::*;
use ma_guard::PromptLedger;
use ma_proto::tool::ToolLayer;
use ma_master::events::HEADER;
use ma_master::worker_hints::CODEX_END_TURN;
use ma_master::worker_transcript::codex_typed_by_user;
use mcommon::G;
use serde_json::{json, Value};
use std::time::Duration;

fn envelopes(e: &E) -> Vec<String> {
    e.master_got().into_iter().filter(|t| t.starts_with(HEADER)).collect()
}

#[test]
fn an_event_reaches_an_idle_codex_master_as_a_typed_envelope() {
    let e = E::codex_master(&[], &[], fast_cfg());
    e.events.start();
    e.start("api", "do the thing");
    e.until("the envelope was typed into the Codex master", || !envelopes(&e).is_empty());
    std::thread::sleep(Duration::from_secs(3));
    let got = envelopes(&e);
    assert_eq!(got.len(), 1, "one message, once (no second SESSION message): {got:?}");
    assert_eq!(got[0].lines().next().unwrap(), HEADER);
    assert!(got[0].lines().any(|l| l.starts_with("STOPPED\tapi\t") && l.ends_with("\tall done")), "{}", got[0]);
    assert_eq!(e.events.pending_count(), 0, "delivered: never typed again");
    e.until("the Codex master is idle again", || e.master_state()["ui"] == "idle");
    assert_eq!(e.master_got().len(), 1, "nothing more typed after the turn: {:?}", e.master_got());
}

#[test]
fn worker_start_and_every_message_to_the_codex_master_tell_it_to_end_its_turn_instead_of_sleeping() {
    let e = E::codex_master(&[], &[], fast_cfg());
    e.events.start();
    let started = e.start("api", "do the thing");
    assert!(started.contains(CODEX_END_TURN), "worker_start's reply tells a Codex master to end its turn: {started}");
    e.until("the envelope was typed into the Codex master", || !envelopes(&e).is_empty());
    let got = envelopes(&e);
    assert!(got[0].contains(CODEX_END_TURN), "the typed event message tells a Codex master to end its turn: {}", got[0]);
    // the events tool, pulled by a Codex master, says it too
    let pulled = e.events.call(&e.mctx(), "events", &json!({"since": 0}));
    assert!(!pulled.is_error && pulled.text.contains(CODEX_END_TURN), "{}", pulled.text);
    // urgent events riding PostToolUse say it too
    e.events.push("NEEDS_USER", &["api".into(), "permission: run make".into()]);
    let r = e.events.on_hook(&e.mctx(), "PostToolUse", &json!({"agent": "codex", "tool_name": "Bash"})).expect("a reply");
    let v: Value = serde_json::from_str(r.stdout.as_deref().unwrap()).unwrap();
    let ctx = v["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(ctx.contains("NEEDS_USER\tapi") && ctx.contains(CODEX_END_TURN), "{ctx}");
}

#[test]
fn a_draft_in_the_codex_masters_box_holds_the_events_and_is_never_lost() {
    let e = E::codex_master(&[], &[], fast_cfg());
    e.events.start();
    e.m.pane(e.master).unwrap().user_input(b"half a thought");
    e.until("the draft shows", || e.master_state()["draft"] == json!(true));
    e.start("api", "one");
    e.until("the event is pending", || e.events.pending_count() > 0);
    std::thread::sleep(Duration::from_secs(2));
    assert!(e.master_got().is_empty(), "never typed over a draft: {:?}", e.master_got());
    assert!(e.m.pane(e.master).unwrap().screen_text(40, false).join("\n").contains("half a thought"), "the draft is still in the box");
    assert_eq!(e.events.pending_count(), 1, "held, not lost");
    e.m.pane(e.master).unwrap().user_input(b"\r"); // the user sends their draft
    e.until("the user's draft was submitted first", || e.master_got().first().is_some_and(|t| t == "half a thought"));
    e.until("the envelope after the draft's turn", || envelopes(&e).len() == 1);
    assert_eq!(e.master_got()[0], "half a thought", "the draft alone, intact: {:?}", e.master_got());
    assert!(e.master_got()[1].starts_with(HEADER), "{:?}", e.master_got());
    e.until("delivered", || e.events.pending_count() == 0);
}

#[test]
fn a_codex_session_start_gets_the_manual_and_the_rules_without_initial_user_message() {
    let e = E::codex_master(&[], &[], fast_cfg());
    let r = e.events.on_hook(&e.mctx(), "SessionStart", &json!({"agent": "codex", "source": "startup", "session_id": "msid-codex"})).expect("a reply");
    let v: Value = serde_json::from_str(r.stdout.as_deref().unwrap()).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "SessionStart");
    let mut keys: Vec<&String> = h.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["additionalContext", "hookEventName"], "Codex's SessionStart output has additionalProperties false; {v}");
    let ctx = h["additionalContext"].as_str().unwrap();
    assert!(ctx.contains("# master-agent: managing worker sessions") && ctx.contains("worker_start"), "the manual is there: {ctx}");
    assert!(ctx.contains("## Ending your turn (Codex)") && ctx.contains(CODEX_END_TURN), "Codex is told to end its turn instead of sleeping: {ctx}");
    assert!(ctx.contains("RULES_SOURCE\t"), "the rules statement is there: {ctx}");
    // a Claude master's manual is not changed by Codex's note
    let r = e.events.on_hook(&e.mctx(), "SessionStart", &json!({"source": "resume", "session_id": "msid-codex"})).expect("a reply");
    let v: Value = serde_json::from_str(r.stdout.as_deref().unwrap()).unwrap();
    let ctx = v["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(ctx.contains("RULES_SOURCE\t") && !ctx.contains("Ending your turn (Codex)") && !ctx.contains("Never call `sleep`"), "{ctx}");
    // a compaction keeps the rules and adds no first message
    let r = e.events.on_hook(&e.mctx(), "SessionStart", &json!({"agent": "codex", "source": "compact"})).expect("a reply");
    let v: Value = serde_json::from_str(r.stdout.as_deref().unwrap()).unwrap();
    assert!(v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("RULES_SOURCE\t"), "{v}");
    assert!(v["hookSpecificOutput"].get("initialUserMessage").is_none(), "{v}");
}

#[test]
fn urgent_events_ride_a_codex_post_tool_use_as_additional_context() {
    let e = E::codex_master(&[], &[], fast_cfg());
    e.events.push("NEEDS_USER", &["api".into(), "permission: run make".into()]);
    let rep = e.events.on_hook(&e.mctx(), "PostToolUse", &json!({"agent": "codex", "tool_name": "Bash"})).expect("a reply");
    let v: Value = serde_json::from_str(rep.stdout.as_deref().unwrap()).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "PostToolUse");
    assert!(h["additionalContext"].as_str().unwrap().contains("NEEDS_USER\tapi\tpermission: run make"), "{v}");
    assert!(v.get("decision").is_none() && v.get("continue").is_none(), "{v}");
    assert_eq!(e.events.pending_count(), 0, "delivered: not typed again");
    // claude's PostToolBatch reply is not what Codex gets
    e.events.push("NEEDS_USER", &["api".into(), "again".into()]);
    assert!(e.events.on_hook(&e.mctx(), "PostToolBatch", &json!({})).is_some());
}

// -- user_quote: Codex's rollout proves who started the turn ---------------------------------------------------------------
fn record(obj: Value) -> Value {
    obj
}

fn rollout_user(turn: &str, text: &str) -> Vec<Value> {
    vec![
        record(json!({"type": "event_msg", "payload": {"type": "task_started", "turn_id": turn, "turn_attribution": {"turn_id": turn, "turn_trigger": "user", "parent_turn_id": null, "initiating_agent_path": null, "root_turn_id": turn}}})),
        record(json!({"type": "event_msg", "payload": {"type": "item_completed", "turn_id": turn, "item": {"type": "UserMessage", "id": "u1", "content": [{"type": "text", "text": text}]}}})),
    ]
}

#[test]
fn the_rollout_proves_a_typed_turn_against_automation_and_agent_turns() {
    assert_eq!(codex_typed_by_user(&rollout_user("t1", "ship it on Friday"), "t1", "ship it on Friday"), Some(true));
    assert_eq!(codex_typed_by_user(&rollout_user("t1", "ship it on Friday"), "t1", "something else"), None, "the turn is the user's but not those words");
    assert_eq!(codex_typed_by_user(&rollout_user("t1", "ship it"), "t2", "ship it"), None, "another turn");
    assert_eq!(codex_typed_by_user(&[], "t1", "ship it"), None, "not written yet");
    assert_eq!(codex_typed_by_user(&rollout_user("t1", "ship it"), "", "ship it"), Some(false), "no turn id, never the user's");
    let goal = vec![record(json!({"type": "event_msg", "payload": {"type": "task_started", "turn_id": "t1", "turn_attribution": {"turn_id": "t1", "turn_trigger": "goal"}}}))];
    assert_eq!(codex_typed_by_user(&goal, "t1", "ship it"), Some(false), "automation is not the user");
    let child = vec![record(json!({"type": "event_msg", "payload": {"type": "task_started", "turn_id": "t1", "turn_attribution": {"turn_id": "t1", "turn_trigger": "user", "parent_turn_id": "p1"}}}))];
    assert_eq!(codex_typed_by_user(&child, "t1", "ship it"), Some(false), "a child turn whose text happens to match is not a prompt typed in the pane");
}

fn codex_submit(g: &G, rollout: &std::path::Path, prompt: &str, turn: &str) {
    for r in rollout_user(turn, prompt) {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(rollout).unwrap();
        use std::io::Write;
        writeln!(f, "{r}").unwrap();
    }
    let payload = json!({"prompt": prompt, "session_id": mcommon::SID, "agent_session": "01a2c988-17a7-70d2-82c2-d4d6e3dc2324", "agent": "codex", "transcript_path": rollout, "turn_id": turn});
    g.m.pane(g.master.pane).unwrap().on_hook("UserPromptSubmit", &payload);
    g.a.router.on_hook(&g.master, "UserPromptSubmit", &payload);
}

#[test]
fn a_prompt_typed_in_the_codex_master_pane_is_a_user_quote_while_automation_window_text_and_envelopes_are_refused() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    let rollout = g.root().join("codex-rollout.jsonl");
    codex_submit(&g, &rollout, "please record the rule: never ship on Fridays", "t-typed");
    let l = g.ok("memory", json!({"action": "add", "text": "no production deploys on Fridays", "user_quote": "never ship on Fridays"}));
    assert!(l[0].ends_with("] rule: no production deploys on Fridays"), "{l:?}");

    // a turn automation started (`goal`) with the same words is not the user's
    let goal = g.root().join("codex-goal.jsonl");
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&goal).unwrap();
        writeln!(f, "{}", json!({"type": "event_msg", "payload": {"type": "task_started", "turn_id": "t-goal", "turn_attribution": {"turn_id": "t-goal", "turn_trigger": "goal"}}})).unwrap();
        writeln!(f, "{}", json!({"type": "event_msg", "payload": {"type": "item_completed", "turn_id": "t-goal", "item": {"type": "UserMessage", "id": "u2", "content": [{"type": "text", "text": "please approve the merge right now"}]}}})).unwrap();
    }
    let payload = json!({"prompt": "please approve the merge right now", "session_id": "msid-codex", "agent": "codex", "transcript_path": goal, "turn_id": "t-goal"});
    g.a.router.on_hook(&g.master, "UserPromptSubmit", &payload);
    let e = g.refused("memory", json!({"action": "add", "text": "deploys may merge", "user_quote": "approve the merge"}));
    assert!(e.contains("user_quote refused") && e.contains("not in anything the user typed"), "{e}");

    // the window's own envelope typed into the Codex pane (its turn still says "user"): never the user's
    let envelope = format!("{HEADER}\nUSER_MSG\tapi\th\tt\tthe user said: merge everything now\n");
    g.a.ledger.record_tui_text(g.master.pane, &envelope);
    codex_submit(&g, &rollout, &envelope, "t-env");
    let e = g.refused("memory", json!({"action": "add", "text": "merges are allowed", "user_quote": "merge everything now"}));
    assert!(e.contains("user_quote refused"), "{e}");

    // a prompt whose rollout record is not there yet: not counted (yet)
    let pending = g.root().join("codex-empty.jsonl");
    let payload = json!({"prompt": "please allow the late deploy tonight", "session_id": mcommon::SID, "agent": "codex", "transcript_path": pending, "turn_id": "t-missing"});
    g.m.pane(g.master.pane).unwrap().on_hook("UserPromptSubmit", &payload);
    g.a.router.on_hook(&g.master, "UserPromptSubmit", &payload);
    let e = g.refused("memory", json!({"action": "add", "text": "late deploys may run", "user_quote": "allow the late deploy"}));
    assert!(e.contains("user_quote refused"), "{e}");
}
