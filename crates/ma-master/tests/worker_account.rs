//! `worker_start account=<saved command>`: a worker on another Claude account than its master, against a real Manager, real PTYs and a
//! fake claude that answers `auth status` from the fake-account.json of its CLAUDE_CONFIG_DIR.
mod common;
use common::*;
use ma_core::account::{Status, Who};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

fn who(name: &str) -> Who {
    Who::new(&format!("org-{name}"), &format!("{name}@example.com"))
}

fn sign_in(dir: &std::path::Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let said = json!({"loggedIn": true, "orgId": format!("org-{name}"), "email": format!("{name}@example.com")});
    std::fs::write(dir.join("fake-account.json"), said.to_string()).unwrap();
}

/// Saved commands: `b` (bob, its own folder), `home` (dee, ~/.claude), `out` (not signed in), `key` (signs in as more than its
/// folder says, as a command that sets an API key does).
fn window() -> (H, PathBuf) {
    let at = Arc::new(std::sync::OnceLock::<PathBuf>::new());
    let root = at.clone();
    let h = H::with(move |cfg| {
        cfg.accounts = Some(Arc::new(move |name: &str| {
            let root = root.get().unwrap();
            let status = |who: Option<Who>, dir: &str| Status { who, config_dir: root.join(dir).display().to_string(), ..Default::default() };
            match name {
                "b" => Ok(status(Some(who("bob")), "acct-b")),
                "home" => Ok(status(Some(who("dee")), ".claude")),
                "out" => Ok(status(None, "acct-out")),
                "key" => Ok(status(Some(who("kim")), "acct-b")),
                other => Err(format!("account: no saved command `{other}`")),
            }
        }));
    });
    let root = h.root();
    at.set(root.clone()).unwrap();
    sign_in(&root.join("acct-b"), "bob");
    sign_in(&root.join(".claude"), "dee");
    let b = root.join("acct-b");
    (h, b)
}

fn argv(h: &H) -> Vec<String> {
    h.env_dump()["argv"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect()
}

fn start_on(h: &H, name: &str, account: &str) -> Vec<String> {
    h.ok("worker_start", json!({"name": name, "cwd": h.repo, "brief": "the brief", "account": account, "user_quote": "GO"}))
}

fn row(h: &H, name: &str) -> Vec<String> {
    fields(&h.layer.status_lines(Some(name)), "CLI_WORKER").remove(0)
}

#[test]
fn a_worker_starts_under_the_named_account_and_one_without_the_option_is_as_before() {
    let (mut h, b) = window();
    let master_dir = h.root().join("acct-a").display().to_string();
    h.set_env(&[("CLAUDE_CONFIG_DIR", &master_dir), ("ANTHROPIC_API_KEY", "the-masters")]);

    let lines = start_on(&h, "bee", "b");
    assert_eq!(fields(&lines, "WORKER_ACCOUNT")[0][1..], ["bee", "b"]);
    let env = h.env_dump()["env"].clone();
    assert_eq!(env["CLAUDE_CONFIG_DIR"], b.display().to_string());
    assert_eq!(env["MASTER_AGENT_ACCOUNT"], "b");
    for k in ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"] {
        assert!(env.get(k).is_none(), "the master's {k} would sign the worker in as the master");
    }
    let meta = h.meta("bee");
    assert_eq!((meta["own_account"].as_str(), meta["account"].as_str()), (Some("b"), Some(b.to_str().unwrap())));
    assert_eq!(Who::from_json(&meta["who"]), Some(who("bob")));
    assert!(!meta.to_string().contains("example.com"), "{meta}");
    assert_eq!(h.typed(), ["the brief"]);
    assert_eq!(h.state("bee")["account"], "b", "the window shows it");
    assert_eq!(row(&h, "bee").last().unwrap(), "acct=b");
    h.until("it reports from under that account", || h.layer.take_result("bee").unwrap().is_some_and(|r| r.0 == "all done"));

    let lines = h.start("ana", "the brief");
    assert!(fields(&lines, "WORKER_ACCOUNT").is_empty(), "{lines:?}");
    let env = h.env_dump()["env"].clone();
    assert_eq!(env["CLAUDE_CONFIG_DIR"], master_dir.as_str());
    assert_eq!((env["CLAUDE_CODE_OAUTH_TOKEN"].as_str(), env["ANTHROPIC_API_KEY"].as_str()), (Some("keep-me"), Some("the-masters")));
    assert!(env.get("MASTER_AGENT_ACCOUNT").is_none() && h.meta("ana").get("own_account").is_none());
    assert!(h.state("ana").get("account").is_none());
    assert_eq!(row(&h, "ana").last().unwrap(), "acct=acct-a");
}

#[test]
fn a_folder_the_master_trusts_is_marked_trusted_for_the_workers_account() {
    let (mut h, b) = window();
    let root = h.root();
    let master_dir = root.join("acct-a");
    std::fs::create_dir_all(&master_dir).unwrap();
    h.set_env(&[("CLAUDE_CONFIG_DIR", &master_dir.display().to_string())]);
    let key = h.repo.display().to_string();
    std::fs::write(master_dir.join(".claude.json"), json!({"projects": {key.clone(): {"hasTrustDialogAccepted": true}}}).to_string()).unwrap();
    let target = b.join(".claude.json");
    std::fs::write(&target, json!({"theme": "dark", "projects": {}}).to_string()).unwrap();

    start_on(&h, "bee", "b");
    let after: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(after["projects"][&key]["hasTrustDialogAccepted"], true, "the worker's folder is trusted in its account");
    assert_eq!(after["theme"], "dark", "other settings of the target config are kept");
    assert_eq!(after["projects"].as_object().unwrap().len(), 1, "only that exact folder is added");

    // a folder the master does not trust still asks the dialog: its config is not touched
    let other = root.join("untrusted-repo");
    std::fs::create_dir_all(&other).unwrap();
    let before = std::fs::read_to_string(&target).unwrap();
    h.ok("worker_start", json!({"name": "cee", "cwd": other, "brief": "the brief", "account": "b", "user_quote": "GO"}));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), before);
}

#[test]
fn the_default_folder_as_an_account_is_not_named_in_the_environment() {
    let (mut h, _) = window();
    let master_dir = h.root().join("acct-a").display().to_string();
    h.set_env(&[("CLAUDE_CONFIG_DIR", &master_dir)]);
    start_on(&h, "dee", "home");
    assert!(h.env_dump()["env"].get("CLAUDE_CONFIG_DIR").is_none());
    assert_eq!(h.meta("dee")["account"], "");
}

#[test]
fn an_account_that_cannot_be_run_under_is_refused_before_anything_changes() {
    let (h, _) = window();
    h.start("keep", "the brief");
    h.ok("worker_stop", json!({"name": "keep", "summary": "did the job: all green"}));
    for (account, why) in [("nobody", "no saved command"), ("out", "not logged in"), ("key", "alone does not sign in")] {
        for name in ["new", "keep"] {
            let t = h.refused("worker_start", json!({"name": name, "cwd": h.repo, "brief": "b", "account": account, "claim": ["src/x"], "user_quote": "GO"}));
            assert!(t.contains(why), "{t}");
        }
    }
    for extra in [json!({"agent": "codex"}), json!({"cloud": true})] {
        let mut a = json!({"name": "new", "cwd": h.repo, "brief": "b", "account": "b"});
        a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert!(h.refused("worker_start", a).contains("not with agent=codex or cloud"));
    }
    assert!(!h.notes_dir().join("workers/new").exists(), "nothing left behind");
    assert_eq!(h.meta("keep")["stopped"], true, "the earlier worker's record is not removed");
    h.ok("worker_start", json!({"name": "other", "cwd": h.repo, "brief": "b", "claim": ["src/x"]}));
}

#[test]
fn an_account_needs_the_users_own_words() {
    let (h, _) = window();
    h.start("keep", "the brief");
    h.ok("worker_stop", json!({"name": "keep", "summary": "did the job: all green"}));
    for (quote, why) in [(None, "account needs user_quote"), (Some("  "), "account needs user_quote"), (Some("use bob for this"), "account: user_quote refused")] {
        for name in ["bee", "keep"] {
            let mut a = json!({"name": name, "cwd": h.repo, "brief": "b", "account": "b", "claim": ["src/x"]});
            if let Some(q) = quote {
                a["user_quote"] = q.into();
            }
            let t = h.refused("worker_start", a);
            assert!(t.contains(why), "{quote:?}: {t}");
        }
    }
    assert!(!h.notes_dir().join("workers/bee").exists(), "nothing left behind");
    assert_eq!(h.meta("keep")["stopped"], true, "the earlier worker's record is not removed");
    assert_eq!(h.typed(), ["the brief"], "no brief reached the other account");
    let lines = h.ok("worker_start", json!({"name": "bee", "cwd": h.repo, "brief": "b", "account": "b", "claim": ["src/x"], "user_quote": "GO: run it on bob"}));
    assert_eq!(fields(&lines, "WORKER_ACCOUNT")[0][1..], ["bee", "b"]);
}

#[test]
fn a_resume_keeps_the_account_and_checks_the_folder_still_signs_in_to_it() {
    let (h, b) = window();
    start_on(&h, "bee", "b");
    h.settle("bee");
    let sid = h.meta("bee")["session_id"].as_str().unwrap().to_string();
    let resume = json!({"name": "bee", "cwd": h.repo, "brief": "go on", "resume": true});
    h.ok("worker_stop", json!({"name": "bee", "summary": "half done: parser left"}));

    let lines = h.ok("worker_start", resume.clone());
    assert_eq!(fields(&lines, "WORKER_ACCOUNT")[0][1..], ["bee", "b"]);
    assert!(!lines.iter().any(|l| l.contains("resumes under CLAUDE_CONFIG_DIR")), "{lines:?}");
    assert_eq!(h.env_dump()["env"]["CLAUDE_CONFIG_DIR"], b.display().to_string());
    assert_eq!(h.env_dump()["env"]["MASTER_AGENT_ACCOUNT"], "b");
    assert!(argv(&h).windows(2).any(|w| w == ["--resume".to_string(), sid.clone()]));
    h.settle("bee");

    // a dead pane is started again in place, under the same account
    h.ok("worker_send", json!({"name": "bee", "text": "/exit", "force": true, "user_quote": "GO"}));
    h.until("dead", || h.state("bee")["proc"] == "dead");
    std::fs::remove_file(h.root().join("claude-env.json")).unwrap();
    h.ok("worker_start", resume.clone());
    h.until("started", || h.root().join("claude-env.json").exists() && h.state("bee")["ui"] == "idle");
    assert_eq!(h.env_dump()["env"]["CLAUDE_CONFIG_DIR"], b.display().to_string());
    h.ok("worker_stop", json!({"name": "bee", "summary": "half done: parser left"}));

    let mut moved = resume.clone();
    moved["account"] = "home".into();
    assert!(h.refused("worker_start", moved).contains("a resume keeps its account"));
    // the resumes above took no words; a call that names the account does, also the one it already has
    let mut named = resume.clone();
    named["account"] = "b".into();
    assert!(h.refused("worker_start", named.clone()).contains("account needs user_quote"));
    named["user_quote"] = "GO".into();
    h.ok("worker_start", named);
    h.settle("bee");
    h.ok("worker_stop", json!({"name": "bee", "summary": "half done: parser left"}));
    for folder in [json!({"loggedIn": true, "orgId": "org-eve", "email": "eve@example.com"}), json!({"loggedIn": false})] {
        std::fs::write(b.join("fake-account.json"), folder.to_string()).unwrap();
        let t = h.refused("worker_start", resume.clone());
        assert!(t.contains("another account or to none"), "{t}");
    }
    assert_eq!(h.meta("bee")["stopped"], true);

    // a worker of the master's account takes no account on resume
    h.start("ana", "the brief");
    h.ok("worker_stop", json!({"name": "ana", "summary": "did the job: all green"}));
    assert!(h.refused("worker_start", json!({"name": "ana", "cwd": h.repo, "brief": "go on", "resume": true, "account": "b"})).contains("a resume keeps its account"));
}

/// Pass: a folder that signs in by a token of its own (no org, no email) takes a worker and resumes it; a command that alone has
/// the token is still refused.
#[test]
fn an_account_that_signs_in_by_a_token_in_its_folder_takes_a_worker() {
    let at = Arc::new(std::sync::OnceLock::<PathBuf>::new());
    let root = at.clone();
    let token = |dir: &std::path::Path| json!({"loggedIn": true, "authMethod": "oauth_token", "apiProvider": "firstParty", "configDirectory": dir});
    let h = H::with(move |cfg| {
        cfg.accounts = Some(Arc::new(move |name: &str| {
            // what the saved command itself answers: signed in by a token, whether the folder holds it or only the command
            let dir = root.get().unwrap().join(format!("acct-{name}"));
            Ok(ma_core::account::parse_status(&token(&dir).to_string()).unwrap())
        }));
    });
    let root = h.root();
    at.set(root.clone()).unwrap();
    let t = root.join("acct-t");
    std::fs::create_dir_all(&t).unwrap();
    std::fs::write(t.join("fake-account.json"), token(&t).to_string()).unwrap();
    // acct-alias holds no sign-in, acct-b another one
    sign_in(&root.join("acct-b"), "bob");
    for account in ["alias", "b"] {
        let e = h.refused("worker_start", json!({"name": "no", "cwd": h.repo, "brief": "b", "account": account, "user_quote": "GO"}));
        assert!(e.contains("alone does not sign in"), "{e}");
    }

    start_on(&h, "bee", "t");
    assert_eq!(h.env_dump()["env"]["CLAUDE_CONFIG_DIR"], t.display().to_string());
    h.settle("bee");
    h.ok("worker_stop", json!({"name": "bee", "summary": "half done: parser left"}));
    h.ok("worker_start", json!({"name": "bee", "cwd": h.repo, "brief": "go on", "resume": true}));
}

/// Pass: the master moving to another account closes its own workers and leaves the one on an account of its own running and owned.
#[test]
fn a_master_that_moves_accounts_leaves_the_worker_with_its_own_running() {
    let (h, _) = window();
    h.start("ana", "the brief");
    start_on(&h, "bee", "b");
    h.settle("ana");
    h.settle("bee");
    assert!(!h.layer.names_an_account(&["bee".into()]), "nothing to compare with the master's: a restart asks nobody");
    assert!(!h.layer.any_foreign(&["bee".into()], &who("zoe")));

    let lines = h.layer.account_switch(&who("zoe"), None, &[]).unwrap();
    // (ana has no account on record here, so it is not the old account's either: give it one and move again)
    assert!(lines.is_empty(), "a worker with its own account alone is no news: {lines:?}");
    let meta = h.notes_dir().join("workers/ana/meta.json");
    let mut m = h.meta("ana");
    m["who"] = who("ann").json();
    std::fs::write(meta, m.to_string()).unwrap();
    let lines = h.layer.account_switch(&who("zoe"), None, &[]).unwrap();
    let tags: Vec<(&str, &str)> = lines.iter().map(|l| (l.0.as_str(), l.1[0].as_str())).collect();
    assert_eq!(tags, [("ACCOUNT_WORKER", "ana"), ("ACCOUNT_KEPT", "bee")]);
    assert!(lines[1].1.contains(&"account=b".to_string()), "{lines:?}");
    assert_eq!(h.meta("ana")["stopped"], true);
    assert_eq!(h.state("bee")["proc"], "alive");
    h.ok("worker_send", json!({"name": "bee", "text": "still yours?"}));
    h.until("typed", || h.typed().last().is_some_and(|t| t == "still yours?"));

    // a restart on another account asks before the panes are back: it is still named, not closed
    h.m.kill(h.pane("bee"), true, true).unwrap();
    m["stopped"] = false.into();
    m["replaced"] = serde_json::Value::Null;
    m["buffered"] = true.into(); // unfinished: still something without a pane
    std::fs::write(h.notes_dir().join("workers/ana/meta.json"), m.to_string()).unwrap();
    let lines = h.layer.account_switch(&who("zoe"), None, &[]).unwrap();
    assert!(lines.iter().any(|l| l.0 == "ACCOUNT_KEPT" && l.1[0] == "bee"), "{lines:?}");
    assert!(h.meta("bee").get("stopped").is_none_or(|s| s == false));
}
