//! What the crate must refuse, keep and create: no Python needed.
mod common;
mod scenarios;

use common::*;
use ma_notes::json::Value as Nv;
use ma_notes::{lock, pyjson, start, Notes};
use serde_json::Value;
use std::path::Path;

fn golden_tree() -> std::collections::BTreeMap<String, String> {
    let g: Value =
        serde_json::from_str(&std::fs::read_to_string(golden_path("main.json")).unwrap()).unwrap();
    g["tree"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
        .collect()
}

/// Files the skill wrote (recorded from its Python run, with unknown keys injected) load and write back to the
/// same bytes, and the unknown keys, the unknown file and its odd bytes are still there after every command.
#[test]
fn recorded_notes_round_trip_byte_stable_and_keep_unknown_keys() {
    let tree = golden_tree();
    let mut checked = 0;
    for (path, text) in &tree {
        if ["focus.json", "items.json", "config.json", "sessions.json"]
            .iter()
            .any(|n| path.ends_with(n))
        {
            let v: Nv = ma_notes::json::from_str(text).unwrap();
            assert_eq!(
                &pyjson::dump_indent1(&v),
                text,
                "{path} does not round trip"
            );
            checked += 1;
        }
    }
    assert!(checked >= 5, "only {checked} files");
    let focus = tree
        .iter()
        .find(|(k, _)| k.ends_with("ung-dung-quan-ly-don-han-aaaa/focus.json"))
        .map(|(_, v)| v)
        .unwrap();
    assert!(
        focus.contains("\"x-unknown\""),
        "unknown key of focus.json lost"
    );
    assert!(
        tree.iter()
            .any(|(k, v)| k.ends_with("focus.json") && v.contains("\"x-worker\"")),
        "unknown key of a worker lost"
    );
    let items = tree
        .iter()
        .find(|(k, _)| k.ends_with("ung-dung-quan-ly-don-han-aaaa/items.json"))
        .map(|(_, v)| v)
        .unwrap();
    assert!(
        items.contains("\"x-top\""),
        "unknown key of items.json lost"
    );
    assert_eq!(
        tree["focus/ung-dung-quan-ly-don-han-aaaa/plans.json"],
        "{\n \"plans\": {}\n}"
    );
    assert_eq!(
        tree["focus/ung-dung-quan-ly-don-han-aaaa/briefs/b1.md"], "brief \u{e9}\r\n",
        "an unknown file changed"
    );
    assert_eq!(tree["state/duty-sweep-state.json"], "{\"x\":1}");
    // an unknown key keeps its place between the known ones
    let pos = |k: &str| focus.find(k).unwrap();
    assert!(pos("\"title\"") < pos("\"x-unknown\"") && pos("\"x-unknown\"") < pos("\"session\""));
}

/// A corrupt file is refused and never overwritten.
#[test]
fn corrupt_json_is_refused_and_left_alone() {
    let sb = Sandbox::new();
    let side = sb.side("c");
    let me = Who::cli("A", "aaaa1111-0000-4000-8000-0000000000aa");
    assert_eq!(
        run_rs(&side, &me, 0, &["focus", "join", "--title", "x"]).code,
        0
    );
    let focus = only_focus(&side);
    for (file, argv) in [
        ("focus.json", vec!["items", "add", "--kind", "ask", "q"]),
        ("items.json", vec!["items", "add", "--kind", "ask", "q"]),
    ] {
        if file == "items.json" {
            assert_eq!(
                run_rs(&side, &me, 1, &["items", "add", "--kind", "ask", "first"]).code,
                0
            );
        }
        let path = focus.join(file);
        std::fs::write(&path, "{\"half\": ").unwrap();
        let before = tree(&side.notes);
        let out = run_rs(&side, &me, 2, &argv);
        assert_eq!(out.code, 2, "{file}: {:?}", out.lines);
        assert!(
            out.lines[0].starts_with("ERROR\tunreadable JSON in"),
            "{:?}",
            out.lines
        );
        assert_eq!(
            before,
            tree(&side.notes),
            "{file}: a refused command wrote something"
        );
        std::fs::write(&path, "{}").unwrap_or(());
        if file == "focus.json" {
            // restore a readable record for the next round
            let _ = std::fs::remove_file(&path);
            std::fs::write(&path, pyjson::dump_indent1(&ma_notes::json!({"id": focus.file_name().unwrap().to_str().unwrap(), "title": "x", "session": ma_notes::json!({"host": me.me().host, "cli": me.me().cli, "app": "unknown", "attached": "2026-12-15T10:22:38+00:00", "heartbeat": "2026-12-15T10:22:38+00:00"}), "past_sessions": ma_notes::json!([]), "workers": ma_notes::json!([]), "claims": ma_notes::json!([])}))).unwrap();
        }
    }
}

#[test]
fn notes_folder_refusals_say_what_to_do() {
    let sb = Sandbox::new();
    let e = |r: ma_notes::Result<Notes>| r.err().expect("refused").to_string();
    assert!(e(Notes::open("relative/path"))
        .starts_with("--notes must be an absolute path, got: relative/path"));
    let nowhere = sb.root.join("nope");
    assert!(e(Notes::open(nowhere.to_str().unwrap()))
        .starts_with("NOT_ATTACHED: not a notes folder yet (no config.json)"));
    assert!(e(Notes::open_or_create(nowhere.to_str().unwrap()))
        .starts_with("NOT_ATTACHED: not a notes folder (no config.json)"));
    let proj = sb.root.join("p");
    std::fs::create_dir_all(&proj).unwrap();
    let ok = proj.join(".claude/session-bridge-notes");
    assert!(
        Notes::open_or_create(ok.to_str().unwrap()).is_ok(),
        "a new folder is accepted at <project>/.claude/session-bridge-notes"
    );
    let other = proj.join("elsewhere");
    assert!(e(Notes::open_or_create(other.to_str().unwrap()))
        .contains("A new notes folder is only created at"));
    let missing_parent = sb.root.join("zz/.claude/session-bridge-notes");
    assert!(
        Notes::open_or_create(missing_parent.to_str().unwrap()).is_err(),
        "the project folder must exist"
    );
}

#[test]
fn a_held_lock_makes_a_timed_lock_fail_and_release_frees_it() {
    let sb = Sandbox::new();
    let path = sb.root.join("state/x.lock");
    let g = lock::locked(&path, None).unwrap();
    let err = lock::locked(&path, Some(0.15)).err().expect("busy");
    assert!(err.to_string().starts_with("lock busy: "), "{err}");
    drop(g);
    assert!(lock::locked(&path, Some(0.15)).is_ok());
}

/// `start` on a fresh git project: creates the folder's focus, renders the open items, keeps the notes out
/// of git through .git/info/exclude (once).
#[test]
fn start_creates_the_focus_and_excludes_the_notes_from_git_once() {
    let sb = Sandbox::new();
    let proj = sb.root.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&proj)
        .status()
        .unwrap()
        .success());
    // the user's own global ignore file (it may ignore .claude/) must not decide this test
    assert!(std::process::Command::new("git")
        .args(["config", "core.excludesFile", "/dev/null"])
        .current_dir(&proj)
        .status()
        .unwrap()
        .success());
    let notes = Notes::for_project(&proj, true).unwrap();
    assert_eq!(
        notes.root,
        std::fs::canonicalize(&proj)
            .unwrap()
            .join(".claude/session-bridge-notes")
    );
    let me = Who::cli("A", "aaaa1111-0000-4000-8000-0000000000aa").me();
    let none = ma_notes::SessionsArg::Auto;
    let lines = notes
        .start(&me, Some("Fresh project"), false, None, &none)
        .unwrap();
    assert!(
        lines[0].starts_with("CREATED\tfresh-project-aaaa\tFresh project"),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("EXCLUDED\t/.claude/session-bridge-notes/ added to ")),
        "{lines:?}"
    );
    let exclude = std::fs::read_to_string(proj.join(".git/info/exclude")).unwrap();
    assert!(exclude.contains("\n# master-agent notes\n/.claude/session-bridge-notes/\n"));
    assert!(
        notes
            .root
            .join("focus/fresh-project-aaaa/items.json")
            .is_file()
            && notes.root.join("config.json").is_file()
    );
    let again = notes
        .start(&me, Some("Fresh project"), false, None, &none)
        .unwrap();
    assert!(
        again[0].starts_with("MINE\tfresh-project-aaaa"),
        "{again:?}"
    );
    assert!(
        !again.iter().any(|l| l.starts_with("EXCLUDED")),
        "excluded twice: {again:?}"
    );
    assert_eq!(
        std::fs::read_to_string(proj.join(".git/info/exclude")).unwrap(),
        exclude
    );
    let git_sees = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&proj)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&git_sees.stdout).trim().is_empty(),
        "git still sees the notes: {}",
        String::from_utf8_lossy(&git_sees.stdout)
    );
}

#[test]
fn identity_comes_from_the_session_variables_like_the_skill() {
    let get = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
                .unwrap_or_default()
        }
    };
    let m = ma_notes::Me::from_lookup(get(&[("CLAUDE_CODE_SESSION_ID", "abc")])).unwrap();
    assert_eq!(
        (m.host.as_str(), m.cli.as_str(), m.app.as_str()),
        ("cli_abc", "abc", "unknown")
    );
    let m = ma_notes::Me::from_lookup(get(&[
        ("CLAUDE_CODE_HOST_SESSION_ID", "local_x"),
        ("CLAUDE_CODE_SESSION_ID", "abc"),
        (
            "CLAUDE_CODE_EXECPATH",
            "/U/Library/Application Support/Claude-2/claude-code/1/claude",
        ),
    ]))
    .unwrap();
    assert_eq!((m.host.as_str(), m.app.as_str()), ("local_x", "Claude-2"));
    assert!(ma_notes::Me::from_lookup(get(&[])).is_err());
}

/// The recorded run of the skill prints every TAG the three scripts have (so the equality above covers them all).
#[test]
fn the_scenarios_print_every_tag_of_focus_items_and_memory() {
    let mut seen = std::collections::BTreeSet::new();
    for name in ["main.json", "rotation.json"] {
        let g: Value =
            serde_json::from_str(&std::fs::read_to_string(golden_path(name)).unwrap()).unwrap();
        for s in g["steps"].as_array().unwrap() {
            for l in s["lines"].as_array().unwrap() {
                seen.insert(l.as_str().unwrap().split('\t').next().unwrap().to_string());
            }
        }
    }
    let want = [
        "FOCUS",
        "MINE",
        "CREATED",
        "ASK",
        "NEW_NEEDS_TITLE",
        "TAKEN_OVER",
        "ATTACHED",
        "PRUNED",
        "OTHER_APP",
        "WORKER",
        "OWNED",
        "REMOVED",
        "MOVED",
        "CLAIMED",
        "OVERLAP",
        "USE_WORKTREE",
        "RELEASED",
        "HEARTBEAT",
        "NOT_ATTACHED",
        "DUTY",
        "NO_DUTY",
        "EARLIER_STOP",
        "NOTICE",
        "ITEM",
        "DONE",
        "ADDED",
        "QUEUED",
        "ROTATED",
        "LOCKED",
        "UNLOCKED",
        "EXPIRED",
        "NOTIFY",
        "MESSAGE",
        "UNREACHABLE",
        "ERROR",
    ];
    let missing: Vec<&&str> = want
        .iter()
        .filter(|t| {
            !seen.contains(**t)
                && !seen
                    .iter()
                    .any(|s| s.starts_with("ERROR") && **t == "ERROR")
        })
        .collect();
    assert!(
        missing.is_empty(),
        "tags the scenarios never print: {missing:?} (seen: {seen:?})"
    );
}

const NOTES_REL: &str = ".claude/session-bridge-notes";

/// A project with no .git but with its notes folder (config.json) right in cwd: the notes are found.
#[test]
fn no_git_folder_with_notes_in_cwd_resolves_to_them() {
    let sb = Sandbox::new();
    let proj = sb.root.join("nogit");
    std::fs::create_dir_all(proj.join(NOTES_REL)).unwrap();
    std::fs::write(proj.join(NOTES_REL).join("config.json"), "{}").unwrap();
    for create in [false, true] {
        let notes = Notes::for_project(&proj, create).unwrap();
        assert_eq!(
            notes.root,
            std::fs::canonicalize(&proj).unwrap().join(NOTES_REL)
        );
    }
}

/// Parent folders are not searched; a notes-named folder without config.json is not picked; a folder with neither refuses as before.
#[test]
fn no_git_folder_without_its_own_configured_notes_still_refuses() {
    let sb = Sandbox::new();
    let proj = sb.root.join("nogit");
    let sub = proj.join("a/b");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(proj.join(NOTES_REL)).unwrap();
    std::fs::write(proj.join(NOTES_REL).join("config.json"), "{}").unwrap();
    let stray = sb.root.join("stray");
    std::fs::create_dir_all(stray.join(NOTES_REL)).unwrap();
    let bare = sb.root.join("bare");
    std::fs::create_dir_all(&bare).unwrap();
    for cwd in [sub, proj.join("a"), stray, bare] {
        let Err(e) = Notes::for_project(&cwd, false) else {
            panic!("{cwd:?} must not resolve to a notes folder")
        };
        assert!(
            e.message.starts_with("not inside a git repository and no notes folder here"),
            "{}",
            e.message
        );
    }
}

/// A project folder with no .git: a read-only look refuses and creates nothing; the window's opening of a master makes the
/// notes folder and config.json, and from then on a read-only look finds them (timers read what a master made).
#[test]
fn no_git_project_folder_gets_its_notes_made_by_the_window() {
    let sb = Sandbox::new();
    let proj = sb.root.join("fresh");
    std::fs::create_dir_all(&proj).unwrap();
    let e = Notes::for_project(&proj, false).err().expect("read-only look refuses before any master ran");
    assert!(e.message.starts_with("not inside a git repository and no notes folder here"), "{}", e.message);
    assert!(!proj.join(".claude").exists(), "a read-only look created the notes folder");
    assert_eq!(Notes::for_project(&proj, true).unwrap().root, std::fs::canonicalize(&proj).unwrap().join(NOTES_REL), "a master can open here: the notes folder is <cwd>/.claude/session-bridge-notes");
    let root = Notes::ensure_for_master(&proj).unwrap();
    let real = std::fs::canonicalize(&proj).unwrap();
    assert_eq!(root, real.join(NOTES_REL));
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(root.join("config.json")).unwrap()).unwrap();
    assert_eq!(cfg["repo"], real.display().to_string(), "config.json names the project folder");
    assert_eq!(Notes::for_project(&proj, false).unwrap().root, root, "timers read the notes the window made");
    // a subfolder is its own project folder (no parent search): read-only refuses, opening a master accepts it
    let sub = proj.join("a/b");
    std::fs::create_dir_all(&sub).unwrap();
    assert!(Notes::for_project(&sub, false).is_err());
    assert_eq!(Notes::for_project(&sub, true).unwrap().root, std::fs::canonicalize(&sub).unwrap().join(NOTES_REL));
    // a git repo still resolves to its root and creates nothing until a master starts
    let repo = sb.root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&repo).status().unwrap().success());
    assert_eq!(Notes::ensure_for_master(&repo).unwrap(), std::fs::canonicalize(&repo).unwrap().join(NOTES_REL));
    assert!(!repo.join(".claude").exists(), "a git repository behaves as before: nothing made at open");
}

/// The home folder and "/" are refused with the reason and what to do (no bridge.py), wherever the path leads by symlinks.
#[test]
fn home_folder_and_root_refuse_with_reason_and_what_to_do() {
    let sb = Sandbox::new();
    let home = sb.root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let r = start::refused_folder(&home, Some(&home)).expect("home refused");
    for want in [
        "keeps a project's notes in a folder inside the project",
        ".claude/session-bridge-notes",
        "will not put them in the home folder",
        "Open master-agent in a project folder instead",
        "mkdir ~/my-project && cd ~/my-project && master-agent",
    ] {
        assert!(r.contains(want), "{want:?} missing from: {r}");
    }
    assert!(!r.contains("bridge.py"), "the refusal names no skill script: {r}");
    let link = sb.root.join("link-to-home");
    std::os::unix::fs::symlink(&home, &link).unwrap();
    assert_eq!(start::refused_folder(&link, Some(&home)).as_deref(), Some(r.as_str()), "a symlink to home is refused too");
    assert!(start::refused_folder(&home.join("project"), Some(&home)).is_none(), "a project folder inside home is fine");
    let root = start::refused_folder(Path::new("/"), Some(&home)).expect("root refused");
    assert!(root.contains("will not put them in \"/\" (the root of the disk)") && root.contains("Open master-agent in a project folder instead") && !root.contains("bridge.py"), "{root}");
    // notes_dir applies the root refusal itself (no HOME override needed) and makes nothing there
    let e = Notes::for_project(Path::new("/"), true).err().expect("/ refused");
    assert!(e.message.contains("the root of the disk") && !e.message.contains("bridge.py"), "{}", e.message);
    assert!(!Path::new("/.claude").exists(), "nothing created in /");
}

/// A git repo keeps resolving to its own notes folder, even when a parent folder above it also has one.
#[test]
fn git_repo_still_resolves_to_its_own_notes_folder() {
    let sb = Sandbox::new();
    let outer = sb.root.join("outer");
    let repo = outer.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(outer.join(NOTES_REL)).unwrap();
    std::fs::write(outer.join(NOTES_REL).join("config.json"), "{}").unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let notes = Notes::for_project(&repo.join("src"), true).unwrap();
    assert_eq!(
        notes.root,
        std::fs::canonicalize(&repo).unwrap().join(NOTES_REL)
    );
}
