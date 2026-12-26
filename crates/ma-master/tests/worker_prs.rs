//! A worker's own gh / glab command opens a PR: the hook records it, the PR lane then tells its events, and the worker's RESULT names it.
//! The worker starts with no PR, branch or worktree on record (it began in the main checkout and made its own worktree). The fake gh / glab
//! of the sweep fixture are on the PATH of the lane; nothing here talks to a real forge.
mod ev;
use ev::*;
use ma_master::{PrLane, WorkerCalls, WorkerEvents};
use ma_proto::tool::ToolLayer;
use serde_json::{json, Value};
use std::path::PathBuf;

const A: &str = "aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111";
const C: &str = "cccc3333cccc3333cccc3333cccc3333cccc3333";

struct T {
    e: E,
    f: Fixture,
    sid: String,
}

impl T {
    /// A worker "pr1" of the fixture's focus with nothing on record, and a worktree wt-n on branch feat-n it has not told anybody about.
    fn new(host: &str) -> T {
        let e = E::new();
        let f = Fixture::at(e.root(), host, None);
        sh(&f.repo, "git worktree add -q ../wt-n -b feat-n");
        e.start("pr1", "the brief");
        let meta: Value = serde_json::from_str(&std::fs::read_to_string(e.notes_dir().join("workers/pr1/meta.json")).unwrap()).unwrap();
        let sid = meta["session_id"].as_str().unwrap().to_string();
        let t = T { e, f, sid };
        t.edit_focus(|rec| rec["workers"].as_array_mut().unwrap().push(json!({"id": format!("cli_{}", t.sid), "name": "pr1", "prs": [], "branch": "", "worktree": ""})));
        t
    }

    fn focus_path(&self) -> PathBuf {
        self.f.notes.join(format!("focus/{FOCUS}/focus.json"))
    }

    fn edit_focus(&self, f: impl FnOnce(&mut Value)) {
        let mut rec: Value = serde_json::from_str(&std::fs::read_to_string(self.focus_path()).unwrap()).unwrap();
        f(&mut rec);
        std::fs::write(self.focus_path(), serde_json::to_string_pretty(&rec).unwrap()).unwrap();
    }

    fn worker(&self) -> Value {
        let rec: Value = serde_json::from_str(&std::fs::read_to_string(self.focus_path()).unwrap()).unwrap();
        rec["workers"].as_array().unwrap().iter().find(|w| w["name"] == "pr1").unwrap().clone()
    }

    fn lane(&self) -> PrLane {
        PrLane::new(self.f.notes.clone(), FOCUS.into(), self.f.cfg())
    }

    fn wt_n(&self) -> String {
        std::fs::canonicalize(self.f.root().join("wt-n")).unwrap().display().to_string()
    }

    /// The PostToolUse of a Bash call that ran `command` in the main checkout and printed `out`.
    fn bash(&self, command: &str, out: &str) {
        let p = json!({"session_id": self.sid, "cwd": self.f.repo, "hook_event_name": "PostToolUse", "tool_name": "Bash",
                       "tool_input": {"command": command}, "tool_response": {"stdout": out, "stderr": "", "interrupted": false}});
        self.e.workers.on_hook(&self.e.wctx("pr1"), "PostToolUse", &p);
    }
}

fn tags(l: &[ma_master::Line]) -> Vec<&str> {
    l.iter().map(|x| x.tag.as_str()).collect()
}

fn red() -> Value {
    json!([{"name": "build", "conclusion": "FAILURE"}])
}

#[test]
fn a_github_pr_the_worker_opened_is_recorded_and_its_merge_reaches_the_master() {
    let t = T::new("github.com");
    let mut open = pr(21, "new thing", "feat-n", A, "OPEN");
    open["statusCheckRollup"] = red();
    t.f.set_prs("gh", json!([open.clone()]));
    assert!(t.lane().poll().is_empty(), "nobody's PR: no event, which is the problem");
    assert_eq!(t.worker()["prs"], json!([]));

    t.bash("git push -u origin feat-n && cd ../wt-n && gh pr create --draft --fill", "Creating pull request for feat-n into main in o/r\n\nhttps://github.com/o/r/pull/21\n");
    let w = t.worker();
    assert_eq!((w["prs"].clone(), w["branch"].as_str(), w["worktree"].as_str()), (json!([21]), Some("feat-n"), Some(t.wt_n().as_str())), "{w}");

    let l = t.lane().poll();
    assert_eq!(tags(&l), ["CI_RED"], "{l:?}");
    assert!(l[0].detail.contains("worker=pr1"), "{}", l[0].detail);
    let mut merged = pr(21, "new thing", "feat-n", A, "MERGED");
    merged["mergeCommit"] = json!({"oid": C});
    t.f.set_prs("gh", json!([merged]));
    let l = t.lane().poll();
    assert_eq!(tags(&l), ["MERGED"], "{l:?}");
    assert_eq!(l[0].label, "#21 new thing");
    assert!(l[0].detail.contains("worker=pr1"), "{}", l[0].detail);
}

#[test]
fn a_gitlab_mr_on_a_self_hosted_host_in_a_subgroup_is_recorded_and_its_merge_reaches_the_master() {
    // the host has no "gitlab" in its name: the notes config says it is one
    let t = T::new("code.internal.example");
    let cfg_path = t.f.notes.join("config.json");
    let mut cfg: Value = serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    cfg["gitlab_hosts"] = json!(["code.internal.example"]);
    std::fs::write(&cfg_path, cfg.to_string()).unwrap();
    let mr = |merge: &str| json!({"iid": 21, "title": "mr 21", "web_url": "u", "draft": false, "has_conflicts": merge.is_empty(), "source_branch": "feat-n", "sha": A, "merge_commit_sha": merge});
    t.f.set_prs("glab", json!([mr("")]));
    assert!(t.lane().poll().is_empty(), "nobody's MR");

    t.bash("cd ../wt-n && glab mr create --fill --yes", "!21 mr 21\nhttps://code.internal.example/team/sub/proj/-/merge_requests/21\n\nCreating merge request for feat-n into main in team/sub/proj\n");
    let w = t.worker();
    assert_eq!((w["prs"].clone(), w["branch"].as_str(), w["worktree"].as_str()), (json!([21]), Some("feat-n"), Some(t.wt_n().as_str())), "{w}");

    let l = t.lane().poll();
    assert_eq!(tags(&l), ["CONFLICT"], "{l:?}");
    assert!(l[0].detail.contains("worker=pr1") && l[0].detail.contains("provider=gitlab"), "{}", l[0].detail);
    t.f.set_prs("glab", json!([]));
    std::fs::write(t.f.data.join("glab-merged.json"), json!([mr(C)]).to_string()).unwrap();
    let l = t.lane().poll();
    assert_eq!(tags(&l), ["MERGED"], "{l:?}");
    assert!(l[0].detail.contains("worker=pr1") && l[0].detail.contains("provider=gitlab"), "{}", l[0].detail);
}

#[test]
fn recording_is_idempotent_and_never_overwrites_what_the_master_set() {
    let t = T::new("github.com");
    t.edit_focus(|rec| {
        let w = &mut rec["workers"].as_array_mut().unwrap().last_mut().unwrap();
        w["branch"] = json!("set-by-hand");
        w["prs"] = json!([5]);
    });
    let out = "https://github.com/o/r/pull/21\n";
    t.bash("cd ../wt-n && gh pr create --fill", out);
    t.bash("cd ../wt-n && gh pr create --fill", out);
    t.bash("gh pr edit 21 --add-label x", out);
    let w = t.worker();
    assert_eq!(w["prs"], json!([5, 21]), "once, sorted, the earlier one kept");
    assert_eq!(w["branch"], "set-by-hand");
    assert_eq!(w["worktree"], t.wt_n(), "only the empty field was filled");
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(t.e.notes_dir().join("workers/pr1/meta.json")).unwrap()).unwrap();
    assert_eq!(meta["prs_opened"].as_array().unwrap().len(), 1);
}

#[test]
fn a_pr_command_that_is_about_another_pr_or_prints_nothing_changes_nothing() {
    let t = T::new("github.com");
    let before = std::fs::read_to_string(t.focus_path()).unwrap();
    t.bash("gh pr list", "https://github.com/o/r/pull/3\n");
    t.bash("gh pr view 3 --json url", "https://github.com/o/r/pull/3\n");
    t.bash("grep -rn \"gh pr create\" docs", "docs/a.md:3: https://github.com/o/r/pull/4\n");
    t.bash("gh pr create --body 'see https://github.com/o/r/pull/9'", "error: not logged in\n");
    t.bash("gh pr merge 12", "");
    // a payload without cwd, without a response, or of a master pane
    t.e.workers.on_hook(&t.e.wctx("pr1"), "PostToolUse", &json!({}));
    t.e.workers.on_hook(&t.e.wctx("pr1"), "PostToolUse", &json!({"tool_input": {"command": "gh pr create"}}));
    t.e.workers.on_hook(&t.e.mctx(), "PostToolUse", &json!({"cwd": t.f.repo, "tool_input": {"command": "gh pr create"}, "tool_response": "https://github.com/o/r/pull/8"}));
    assert_eq!(std::fs::read_to_string(t.focus_path()).unwrap(), before);
    assert!(!std::fs::read_to_string(t.e.notes_dir().join("workers/pr1/meta.json")).unwrap().contains("prs_opened"));
}

#[test]
fn a_worker_that_no_focus_holds_changes_no_focus_but_its_result_still_names_the_pr() {
    let t = T::new("github.com");
    t.edit_focus(|rec| rec["workers"].as_array_mut().unwrap().retain(|w| w["name"] != "pr1"));
    let before = std::fs::read_to_string(t.focus_path()).unwrap();
    t.bash("cd ../wt-n && gh pr create --fill", "https://github.com/o/r/pull/21\n");
    assert_eq!(std::fs::read_to_string(t.focus_path()).unwrap(), before);
    t.e.events.report("pr1", FOCUS, "done");
    assert_eq!(t.e.bus_lines().last().unwrap(), "RESULT\tpr1\tfalse\tPR #21 https://github.com/o/r/pull/21 (ready) | done");
}

#[test]
fn the_result_of_a_worker_that_opened_prs_starts_with_them_and_stays_in_the_limit() {
    let t = T::new("github.com");
    t.bash("cd ../wt-n && gh pr create --draft --fill", "https://github.com/o/r/pull/21\n");
    t.e.events.report("pr1", FOCUS, "half way");
    t.bash("gh pr ready", "✓ Pull request o/r#21 is marked as \"ready for review\"\n");
    t.bash("glab mr create --fill", "https://gitlab.example.com/g/p/-/merge_requests/7\n");
    let long = "word ".repeat(200);
    t.e.events.job_report("pr1", &long, false, false);
    let lines = t.e.bus_lines();
    assert_eq!(lines[0], "RESULT\tpr1\tfalse\tPR #21 https://github.com/o/r/pull/21 (draft) | half way");
    let last: Vec<&str> = lines.last().unwrap().split('\t').collect();
    assert_eq!((last[0], last[1], last[2], last.len()), ("RESULT", "pr1", "false", 4), "the line keeps its three fields");
    assert!(last[3].starts_with("PR #21 https://github.com/o/r/pull/21 (ready) | MR !7 https://gitlab.example.com/g/p/-/merge_requests/7 (ready) | word word"), "{}", last[3]);
    assert!(last[3].chars().count() <= 300, "{}", last[3].chars().count());
    // the report's own Stop is still known as already told: the plain text is what is compared
    assert_eq!(t.e.events.bus().since(0).iter().filter(|x| x.tag == "RESULT").count(), 2);
}

#[test]
fn many_prs_never_push_the_text_over_the_limit_and_urls_give_way_first() {
    let t = T::new("github.com");
    for n in 100..105 {
        t.bash("gh pr create --fill", &format!("https://git.example.com/some/very/long/group/path/with/subgroups/project/-/pull/{n}\n"));
    }
    t.bash("glab mr create --fill", "https://git.example.com/some/very/long/group/path/with/subgroups/project/-/merge_requests/9\n");
    t.e.events.report("pr1", FOCUS, "the report text");
    let f = t.e.bus_lines().last().unwrap().split('\t').nth(3).unwrap().to_string();
    assert!(f.chars().count() <= 300 && f.contains("the report text"), "{f}");
    assert!(f.contains("MR !9") && f.contains("PR #104") && !f.contains("PR #100"), "the newest three: {f}");
}
