//! Worker rules: workers.toml picks account/model/args/agent by the master's `type` and the clock/folder; first match wins,
//! overrides need the user's words, a bad file is a clear error, a resume keeps what it started with, and worker_rules shows/sets.
mod common;
use common::*;
use ma_core::account::{Status, Who};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

fn rules_path(h: &H) -> PathBuf {
    h.root().join(".config/master-agent/workers.toml")
}

fn write_rules(h: &H, text: &str) {
    let p = rules_path(h);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, text).unwrap();
}

fn argv(h: &H) -> Vec<String> {
    h.env_dump()["argv"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect()
}

fn after(argv: &[String], flag: &str) -> Option<String> {
    argv.iter().position(|a| a == flag).and_then(|i| argv.get(i + 1).cloned())
}

fn tail(h: &H, n: usize) -> Vec<String> {
    let v = argv(h);
    v[v.len() - n..].to_vec()
}

#[test]
fn no_file_or_no_match_behaves_as_before() {
    let h = H::new();
    // no workers.toml at all: a `type` is accepted but changes nothing
    let lines = h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "b", "type": "release"}));
    assert!(fields(&lines, "WORKER_RULE").is_empty(), "{lines:?}");
    assert!(after(&argv(&h), "--model").is_none());
    assert!(h.meta("api").get("rule").is_none());
    assert!(h.state("api").get("rule").is_none());
    h.settle("api");

    // a file with a rule that does not match this folder: unchanged
    write_rules(&h, "[[rule]]\nwhen = { folder = \"/definitely/not/this/repo\" }\nuse = { model = \"never\" }\n");
    let lines = h.ok("worker_start", json!({"name": "web", "cwd": h.repo, "brief": "b"}));
    assert!(fields(&lines, "WORKER_RULE").is_empty(), "{lines:?}");
    assert!(after(&argv(&h), "--model").is_none());
    assert!(h.meta("web").get("rule").is_none());
}

#[test]
fn first_matching_rule_picks_the_worker_and_the_reply_window_and_status_name_it() {
    let h = H::new();
    write_rules(
        &h,
        r#"
[types]
release = "Shipping a version"
code = "Writing or fixing code"

[[rule]]
when = { type = "release" }
use = { model = "rule-first", args = ["--effort", "high"] }

[[rule]]
when = { type = "release" }
use = { model = "rule-second" }

[[rule]]
when = { folder = "REPO" }
use = { model = "in-repo" }

[[rule]]
use = { model = "fallback" }
"#
        .replace("REPO", &h.repo.display().to_string())
        .as_str(),
    );
    let lines = h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "b", "type": "release"}));
    let rule = fields(&lines, "WORKER_RULE");
    assert_eq!(rule.len(), 1, "{lines:?}");
    assert_eq!(rule[0][1..3], ["api", "#1"], "{rule:?}");
    assert!(rule[0][3].contains("type=release") && rule[0][3].contains("model=rule-first"), "{rule:?}");
    assert_eq!(after(&argv(&h), "--model").as_deref(), Some("rule-first"));
    assert_eq!(tail(&h, 2), ["--effort", "high"], "the rule's args end the command line");
    let meta = h.meta("api");
    assert_eq!((meta["model"].as_str(), meta["rule"].as_str()), (Some("rule-first"), Some("#1")));
    assert_eq!(json!(meta["args"]), json!(["--effort", "high"]));
    assert_eq!(h.state("api")["rule"], "#1", "the pane state says which rule ran it");
    let status = h.layer.status_lines(Some("api")).join("\n");
    assert!(status.contains("WORKER_RULE\tapi\t#1"), "{status}");
    h.settle("api");

    // `code` has no rule of its own: the folder rule (#3) comes before the catch-all (#4)
    let lines = h.ok("worker_start", json!({"name": "web", "cwd": h.repo, "brief": "b", "type": "code"}));
    assert_eq!(fields(&lines, "WORKER_RULE")[0][2], "#3");
    assert_eq!(after(&argv(&h), "--model").as_deref(), Some("in-repo"));
    h.settle("web");

    // a folder outside the rule: the catch-all (#4)
    let other = h.root().join("other-repo");
    std::fs::create_dir_all(&other).unwrap();
    let lines = h.ok("worker_start", json!({"name": "doc", "cwd": other, "brief": "b", "type": "code"}));
    assert_eq!(fields(&lines, "WORKER_RULE")[0][2], "#4");
    assert_eq!(after(&argv(&h), "--model").as_deref(), Some("fallback"));
}

#[test]
fn type_is_required_when_any_rule_uses_types_and_unknown_names_are_refused() {
    let h = H::new();
    write_rules(
        &h,
        r#"
[types]
release = "Shipping a version"
code = "Writing or fixing code"

[[rule]]
when = { type = "release" }
use = { model = "opus" }
"#,
    );
    for (args, why) in [
        (json!({"name": "no", "cwd": h.repo, "brief": "b"}), vec!["type is required", "release: Shipping a version", "code: Writing or fixing code"]),
        (json!({"name": "no", "cwd": h.repo, "brief": "b", "type": "meeting"}), vec!["meeting", "release: Shipping a version", "code: Writing or fixing code"]),
    ] {
        let t = h.refused("worker_start", args);
        for w in why {
            assert!(t.contains(w), "missing {w:?}: {t}");
        }
        assert!(!h.notes_dir().join("workers/no").exists(), "nothing left behind");
    }
    let lines = h.ok("worker_start", json!({"name": "ok", "cwd": h.repo, "brief": "b", "type": "release"}));
    assert_eq!(fields(&lines, "WORKER_RULE")[0][2], "#1");
    assert_eq!(after(&argv(&h), "--model").as_deref(), Some("opus"));
}

#[test]
fn account_model_and_args_that_differ_from_the_rule_need_the_users_words() {
    let h = H::new();
    write_rules(&h, "[types]\nt = \"task\"\n\n[[rule]]\nwhen = { type = \"t\" }\nuse = { model = \"rule-model\", args = [\"--effort\", \"low\"] }\n");
    for (args, why) in [
        (json!({"model": "other"}), vec!["model", "rule #1", "user_quote"]),
        (json!({"args": ["--effort", "high"]}), vec!["args", "rule #1", "user_quote"]),
    ] {
        let mut a = json!({"name": "x", "cwd": h.repo, "brief": "b", "type": "t"});
        a.as_object_mut().unwrap().extend(args.as_object().unwrap().clone());
        let t = h.refused("worker_start", a);
        for w in why {
            assert!(t.contains(w), "missing {w:?}: {t}");
        }
        assert!(!h.notes_dir().join("workers/x").exists(), "nothing left behind");
    }
    // the same values as the rule need no quote
    let lines = h.ok("worker_start", json!({"name": "same", "cwd": h.repo, "brief": "b", "type": "t", "model": "rule-model", "args": ["--effort", "low"]}));
    assert_eq!(fields(&lines, "WORKER_RULE")[0][2], "#1");
    assert_eq!(after(&argv(&h), "--model").as_deref(), Some("rule-model"));
    h.settle("same");
    // with the user's words the master's values win
    let lines = h.ok("worker_start", json!({"name": "forced", "cwd": h.repo, "brief": "b", "type": "t", "model": "other", "args": ["--effort", "high"], "user_quote": "GO"}));
    assert_eq!(fields(&lines, "WORKER_RULE")[0][2], "#1");
    assert_eq!(after(&argv(&h), "--model").as_deref(), Some("other"));
    assert_eq!(tail(&h, 2), ["--effort", "high"]);
}

/// accounts: `b` (bob, its own folder `acct-b`), `home` (dee, ~/.claude), `out` (not signed in)
fn accounts_window() -> H {
    let at = Arc::new(std::sync::OnceLock::<PathBuf>::new());
    let root = at.clone();
    let h = H::with(move |cfg| {
        cfg.accounts = Some(Arc::new(move |name: &str| {
            let root = root.get().unwrap();
            let status = |who: Option<Who>, dir: &str| Status { who, config_dir: root.join(dir).display().to_string(), ..Default::default() };
            match name {
                "b" => Ok(status(Some(Who::new("org-bob", "bob@example.com")), "acct-b")),
                "home" => Ok(status(Some(Who::new("org-dee", "dee@example.com")), ".claude")),
                "out" => Ok(status(None, "acct-out")),
                other => Err(format!("account: no saved command `{other}`")),
            }
        }));
    });
    let root = h.root();
    at.set(root.clone()).unwrap();
    for (dir, name) in [("acct-b", "bob"), (".claude", "dee")] {
        let d = root.join(dir);
        std::fs::create_dir_all(&d).unwrap();
        let said = json!({"loggedIn": true, "orgId": format!("org-{name}"), "email": format!("{name}@example.com")});
        std::fs::write(d.join("fake-account.json"), said.to_string()).unwrap();
    }
    h
}

#[test]
fn a_rules_account_counts_as_consent_and_a_different_account_is_refused() {
    let mut h = accounts_window();
    let master_dir = h.root().join("acct-a").display().to_string();
    h.set_env(&[("CLAUDE_CONFIG_DIR", &master_dir)]);
    write_rules(
        &h,
        "[types]\ndelegate = \"Hand off\"\nmain = \"Own task\"\n\n[[rule]]\nwhen = { type = \"delegate\" }\nuse = { account = \"b\" }\n\n[[rule]]\nwhen = { type = \"main\" }\nuse = { account = \"master\" }\n",
    );
    // the rule's account needs no user_quote: the file is the user's consent
    let lines = h.ok("worker_start", json!({"name": "bee", "cwd": h.repo, "brief": "b", "type": "delegate"}));
    assert_eq!(fields(&lines, "WORKER_ACCOUNT")[0][1..], ["bee", "b"]);
    assert_eq!(fields(&lines, "WORKER_RULE")[0][2], "#1");
    assert_eq!(h.env_dump()["env"]["CLAUDE_CONFIG_DIR"], h.root().join("acct-b").display().to_string());
    assert_eq!(h.meta("bee")["own_account"], "b");
    assert_eq!(h.meta("bee")["rule"], "#1");
    h.settle("bee");

    // the master naming the same account needs no quote either
    let lines = h.ok("worker_start", json!({"name": "same", "cwd": h.repo, "brief": "b", "type": "delegate", "account": "b"}));
    assert_eq!(fields(&lines, "WORKER_ACCOUNT")[0][1..], ["same", "b"]);
    h.settle("same");

    // another account than the rule's: refused without the user's words; with them, the master's wins
    let t = h.refused("worker_start", json!({"name": "other", "cwd": h.repo, "brief": "b", "type": "delegate", "account": "home"}));
    assert!(t.contains("account") && t.contains("#1") && t.contains("user_quote"), "{t}");
    let lines = h.ok("worker_start", json!({"name": "other", "cwd": h.repo, "brief": "b", "type": "delegate", "account": "home", "user_quote": "GO"}));
    assert_eq!(fields(&lines, "WORKER_ACCOUNT")[0][1..], ["other", "home"]);
    assert_eq!(h.meta("other")["own_account"], "home");
    h.settle("other");

    // account = "master": runs on the master's account, no own account recorded
    let lines = h.ok("worker_start", json!({"name": "mine", "cwd": h.repo, "brief": "b", "type": "main"}));
    assert!(fields(&lines, "WORKER_ACCOUNT").is_empty(), "{lines:?}");
    assert_eq!(fields(&lines, "WORKER_RULE")[0][2], "#2");
    assert_eq!(h.env_dump()["env"]["CLAUDE_CONFIG_DIR"], master_dir);
    assert!(h.meta("mine").get("own_account").is_none());
}

#[test]
fn a_bad_file_is_a_clear_error_and_leaves_other_workers_alone() {
    let h = H::new();
    let lines = h.start("keep", "the brief");
    assert!(fields(&lines, "WORKER_RULE").is_empty());
    write_rules(&h, "[[rule]]\nwhen = { days = \"mon-funday\" }\nuse = { model = \"x\" }\n");
    let t = h.refused("worker_start", json!({"name": "new", "cwd": h.repo, "brief": "b"}));
    assert!(t.contains("workers.toml") && t.contains("is not a day"), "the error names the file and the reason: {t}");
    assert!(!h.notes_dir().join("workers/new").exists(), "nothing left behind");
    assert_eq!(h.state("keep")["proc"], "alive", "the earlier worker is not touched");
}

#[test]
fn a_resume_keeps_what_the_worker_started_with_and_does_not_read_the_rules_again() {
    let h = H::new();
    write_rules(&h, "[types]\nt = \"task\"\n\n[[rule]]\nwhen = { type = \"t\" }\nuse = { model = \"rule-model\", args = [\"--effort\", \"low\"] }\n");
    h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "b", "type": "t"}));
    let started = argv(&h);
    h.settle("api");
    h.ok("worker_stop", json!({"name": "api", "summary": "half done: parser left"}));

    // change the rules (to another model and then to a broken file): the resume keeps what it started with
    write_rules(&h, "[types]\nt = \"task\"\n\n[[rule]]\nwhen = { type = \"t\" }\nuse = { model = \"other-model\" }\n");
    std::fs::remove_file(h.root().join("claude-env.json")).unwrap();
    let lines = h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "go on", "resume": true}));
    h.until("resumed", || h.root().join("claude-env.json").exists() && h.state("api")["ui"] == "idle");
    let resumed = argv(&h);
    assert_eq!(after(&resumed, "--model"), after(&started, "--model"));
    assert_eq!(after(&resumed, "--model").as_deref(), Some("rule-model"));
    assert_eq!(json!(&resumed[resumed.len() - 2..]), json!(["--effort", "low"]));
    assert!(fields(&lines, "WORKER_RULE").is_empty(), "a resume applies no rule");
    assert_eq!(h.meta("api")["rule"], "#1", "the record keeps the rule it started with");
    assert_eq!(h.state("api")["rule"], "#1", "so does the window");

    h.ok("worker_stop", json!({"name": "api", "summary": "half done: parser left"}));
    write_rules(&h, "this is not toml [[[\n");
    std::fs::remove_file(h.root().join("claude-env.json")).unwrap();
    h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "finish", "resume": true}));
    h.until("resumed again", || h.root().join("claude-env.json").exists() && h.state("api")["ui"] == "idle");
    assert_eq!(after(&argv(&h), "--model").as_deref(), Some("rule-model"));
}

#[test]
fn worker_rules_shows_and_sets_the_file_with_the_users_words() {
    let h = H::new();
    // missing file: show says so
    let lines = h.ok("worker_rules", json!({}));
    assert_eq!(fields(&lines, "WORKER_RULES")[0][1..], [rules_path(&h).display().to_string(), "none".into()]);
    // setting needs user_quote
    let text = "[types]\ncode = \"Writing code\"\n\n[[rule]]\nwhen = { type = \"code\" }\nuse = { model = \"from-set\" }\n";
    let t = h.refused("worker_rules", json!({"action": "set", "text": text}));
    assert!(t.contains("user_quote"), "{t}");
    assert!(!rules_path(&h).exists());
    // an invalid set is refused and writes nothing
    let t = h.refused("worker_rules", json!({"action": "set", "text": "[[rule]]\nuse = { model = 3 }\n", "user_quote": "GO"}));
    assert!(t.contains("must be a string"), "{t}");
    assert!(!rules_path(&h).exists());
    // a valid set writes it (mode 0600) and shows the parsed types and rules
    let lines = h.ok("worker_rules", json!({"action": "set", "text": text, "user_quote": "GO"}));
    assert_eq!(fields(&lines, "WORKER_RULES_SET")[0][1], rules_path(&h).display().to_string());
    assert_eq!(fields(&lines, "TYPE")[0][1..], ["code", "Writing code"]);
    assert_eq!(fields(&lines, "RULE")[0][1..3], ["#1", "when type=code -> use model=from-set"]);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(rules_path(&h)).unwrap().permissions().mode() & 0o777, 0o600);
    // show reads it back
    let lines = h.ok("worker_rules", json!({"action": "show"}));
    assert!(fields(&lines, "RULE")[0][2].contains("model=from-set"));
    // and worker_start uses it (the type label selects the rule; no model in the call)
    let lines = h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "b", "type": "code"}));
    assert_eq!(fields(&lines, "WORKER_RULE")[0][2], "#1");
    assert_eq!(after(&argv(&h), "--model").as_deref(), Some("from-set"));
    // an invalid file on disk is a clear error on show too
    std::fs::write(rules_path(&h), "[[rule]]\nuse = { nope = 1 }\n").unwrap();
    let t = h.refused("worker_rules", json!({"action": "show"}));
    assert!(t.contains("unknown key `nope`"), "{t}");
}
