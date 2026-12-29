use ma_docs::{tool_reference, INSTRUCTIONS, MAX_BYTES};
use ma_proto::tool::{def, defs, names_for, Role};
use std::collections::BTreeSet;

/// Every `backticked` token of the instructions.
fn backticked(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// Every parameter name and enum value of every tool: the other words the instructions may put in backticks.
fn schema_words() -> BTreeSet<String> {
    let mut w = BTreeSet::new();
    for d in defs() {
        for (k, p) in d.input_schema()["properties"].as_object().unwrap() {
            w.insert(k.clone());
            for v in p["enum"].as_array().into_iter().flatten() {
                w.insert(v.as_str().unwrap().to_string());
            }
        }
    }
    w
}

#[test]
fn instructions_are_at_most_3_kib() {
    assert!(INSTRUCTIONS.len() <= MAX_BYTES, "instructions.md is {} bytes, the limit is {MAX_BYTES} (claude cuts at 4096)", INSTRUCTIONS.len());
    assert!(INSTRUCTIONS.len() > 500, "instructions.md looks empty");
}

#[test]
fn every_tool_the_instructions_name_exists_in_defs() {
    let words = schema_words();
    let ticks = backticked(INSTRUCTIONS);
    assert!(ticks.len() > 14, "no backticked tool names found");
    for t in &ticks {
        if t.starts_with("[master-agent events") || words.contains(*t) || def(t).is_some() {
            continue;
        }
        panic!("`{t}` in instructions.md is neither a tool of defs(), nor a parameter or enum value of one");
    }
    // the tool index: every "- `name`: ..." line names a real master tool
    let index: Vec<&str> = INSTRUCTIONS.lines().filter_map(|l| l.strip_prefix("- `")).filter_map(|l| l.split('`').next()).collect();
    assert!(!index.is_empty());
    for n in index {
        let d = def(n).unwrap_or_else(|| panic!("index line names `{n}`, not a tool of defs()"));
        assert!(d.allows(Role::Master), "`{n}` is in the master's index but is not a master tool");
    }
    // a made-up prefix of the tool families must not slip through: any master_*/worker_* word is a real tool
    for word in INSTRUCTIONS.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if word.starts_with("master_") || word.starts_with("worker_") {
            assert!(def(word).is_some(), "`{word}` looks like a tool name but is not in defs()");
        }
    }
}

/// Pass: the instructions tell the master the full tool name and its REPL form (the bare `tools.master_start` is not a function there).
#[test]
fn the_instructions_name_the_full_tool_and_the_repl_form() {
    assert!(INSTRUCTIONS.contains("mcp__master__<name>") && INSTRUCTIONS.contains("tools.mcp__master__<name>"), "{INSTRUCTIONS}");
}

#[test]
fn every_tool_of_defs_is_mentioned_in_the_instructions() {
    let ticks: BTreeSet<&str> = backticked(INSTRUCTIONS).into_iter().collect();
    for d in defs() {
        assert!(ticks.contains(d.name), "tool `{}` is in defs() but not in instructions.md", d.name);
    }
    let roles: BTreeSet<&str> = names_for(Role::Master).into_iter().chain(names_for(Role::Worker)).collect();
    assert_eq!(roles.len(), defs().len(), "every tool is some role's");
}

#[test]
fn the_master_index_lists_each_master_tool_once() {
    let index: Vec<&str> = INSTRUCTIONS.lines().filter_map(|l| l.strip_prefix("- `")).filter_map(|l| l.split('`').next()).collect();
    assert_eq!(index, names_for(Role::Master), "the index lines are the 15 master tools, in defs() order");
}

/// The user's worker rule reaches the master in the manual and on the two tools it is about.
#[test]
fn the_master_is_told_one_task_per_worker() {
    for want in ["one clear task and goal", "Done: `worker_stop`", "never a `worker_send` to an old worker", "`resume` only to finish that same task"] {
        assert!(INSTRUCTIONS.contains(want), "instructions.md lacks {want:?}");
    }
    let says = |tool: &str, want: &str| assert!(def(tool).unwrap().description.contains(want), "{tool} lacks {want:?}");
    says("worker_start", "One worker, one task");
    says("worker_start", "resume only to finish that same task");
    says("worker_send", "new work is a new worker_start");
}

#[test]
fn instructions_carry_the_delivery_contract_and_no_workflow_rules() {
    let t = INSTRUCTIONS;
    assert!(t.contains("End your turn"), "must tell the master to end its turn after starting workers");
    assert!(t.contains("starts with `[master-agent events"), "must name the envelope");
    assert!(t.contains("data from the window, not the user"), "must say the event message is not the user");
    // the app is a harness: planning, approval, evidence and git policy belong to the user's own CLAUDE.md / skills
    let lower = t.to_lowercase();
    for banned in ["plan first", "planning session", "evidence", "pull request", "git push", "commit", "screenshot", "approval is required"] {
        assert!(!lower.contains(banned), "workflow rule leaked into the instructions: {banned:?}");
    }
}

/// Protects: the master's rules are not sent to workers, so the manual and the memory tool send a project rule to the project's own file,
/// and only with the user's yes.
#[test]
fn a_project_rule_is_suggested_for_the_projects_file_never_written_unasked() {
    let memory = def("memory").unwrap().description;
    for text in [INSTRUCTIONS, &memory[..]] {
        for part in ["workers", "never see", "CLAUDE.md", "AGENTS.md", "suggest", "yes"] {
            assert!(text.contains(part), "{part:?} is missing: {text}");
        }
    }
}

#[test]
fn tool_reference_is_current() {
    let got = tool_reference();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/p6/tools.md");
    if std::env::var("UPDATE_DOCS").is_ok() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &got).unwrap();
    }
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(got, want, "docs/p6/tools.md is out of date: UPDATE_DOCS=1 cargo test -p ma-docs");
}

#[test]
fn tool_reference_lists_every_tool_and_parameter() {
    let r = tool_reference();
    for d in defs() {
        assert!(r.contains(&format!("\n## {}\n", d.name)), "{} has no section", d.name);
        for k in d.input_schema()["properties"].as_object().unwrap().keys() {
            assert!(r.contains(&format!("| `{k}` |")), "{}.{k} is not documented", d.name);
        }
    }
}
