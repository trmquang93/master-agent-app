//! The deletion of typed text a sender chose to lose, against the real claude: its box is emptied, whatever it holds, before the
//! message is typed. A local mock API, a temporary config folder, no login and no network.
//! `MA_REAL_CLAUDE=<path> cargo test -p master-agent --test claude_discard -- --ignored --nocapture`
use ma_core::{server, Config, Manager};
use ma_proto::SpawnReq;
use serde_json::json;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn until(what: &str, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(30);
    while !f() {
        if Instant::now() >= end {
            eprintln!("TIMEOUT: {what}");
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// (stopped when a check fails too: it holds the test's output open)
struct Mock(std::process::Child);
impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

#[test]
#[ignore]
fn real_claude_is_emptied_before_the_message_of_a_sender_who_chose_to() {
    let claude = std::env::var("MA_REAL_CLAUDE").expect("MA_REAL_CLAUDE");
    let dir = PathBuf::from(format!("/tmp/ma-discard-{}", std::process::id()));
    let (home, work) = (dir.join("home"), dir.join("work"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let work = work.canonicalize().unwrap();
    let said = dir.join("said.jsonl");
    let mut mock = Mock(Command::new("python3").arg("-I").arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_messages.py")).arg(&said).stdout(Stdio::piped()).spawn().unwrap());
    let mut port = String::new();
    std::io::BufReader::new(mock.0.stdout.take().unwrap()).read_line(&mut port).unwrap();
    let key = "sk-ant-mock-000000000000000000000000";
    let config = json!({"hasCompletedOnboarding": true, "theme": "dark", "customApiKeyResponses": {"approved": [&key[key.len() - 20..]], "rejected": []},
        "projects": {work.display().to_string(): {"hasTrustDialogAccepted": true}}});
    std::fs::write(home.join(".claude.json"), config.to_string()).unwrap();

    let sock = dir.join("ma.sock");
    let m = Manager::new(Config { exe: PathBuf::from(env!("CARGO_BIN_EXE_master-agent")), sock: Some(sock.clone()), token: None, ..Config::default() });
    server::serve(m.clone(), server::bind(&sock).unwrap());
    let env = [("HOME", home.display().to_string()), ("CLAUDE_CONFIG_DIR", home.display().to_string()), ("PATH", "/usr/bin:/bin".into()), ("LANG", "en_US.UTF-8".into()),
        ("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{}", port.trim())), ("ANTHROPIC_API_KEY", key.into()),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()), ("DISABLE_AUTOUPDATER", "1".into())];
    let argv = [claude.as_str(), "--setting-sources", "project", "--strict-mcp-config", "--settings", &m.hook_settings()];
    let id = m
        .spawn(SpawnReq { name: "discard".into(), argv: argv.iter().map(|s| s.to_string()).collect(), cwd: work.display().to_string(),
            env: env.into_iter().map(|(k, v)| (k.to_string(), v)).collect(), rows: Some(30), cols: Some(90), ..Default::default() })
        .unwrap()
        .id;
    let pane = m.pane(id).unwrap();
    let screen = || pane.screen_text(30, false).join("\n");
    let state = || pane.state();
    let idle = || state()["ui"] == "idle" && pane.input_box();
    assert!(until("claude's box", idle), "claude did not start:\n{}", screen());
    let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
    let keys = |b: &[u8]| {
        pane.user_input(b);
        pause(400);
    };
    let paste = |t: &str| keys(format!("\x1b[200~{}\x1b[201~", t.replace('\n', "\r")).as_bytes());
    let got = || -> Vec<String> {
        std::fs::read_to_string(&said).unwrap_or_default().lines().flat_map(|l| serde_json::from_str::<Vec<String>>(l).unwrap()).collect()
    };
    let long = "một đoạn rất dài, long pasted line. ".repeat(60);
    let cases: [(&str, &str); 6] = [
        ("one line", "half a thought"),
        ("lines, blank ones and Vietnamese", "\n\ndòng một\n\n  dòng hai 🚀  \n"),
        ("a folded paste", &long),
        ("a shell-mode line", "!"),
        ("a slash command with its menu open", "/model son"),
        ("a mention with its menu open", "look at @"),
    ];
    // with no stash of the person's, a draft is kept, a menu over it or not (a space closes these)
    for (n, draft) in ["/model son", "/help", "look at @", "!echo kept"].into_iter().enumerate() {
        keys(&draft.as_bytes()[..1]);
        keys(&draft.as_bytes()[1..]);
        assert!(until("the draft is seen", || state()["draft"] == true), "{draft}");
        pause(600);
        let message = format!("KEPT number {n}");
        let r = m.send_around_draft(id, &message);
        eprintln!("kept {draft:?} -> {r:?}");
        r.unwrap_or_else(|e| panic!("{draft}: {} {}\n{}", e.code, e.msg, screen()));
        assert!(until("the request", || got().contains(&message)), "{draft}: {:?}", got());
        assert!(until("the draft is back", || state()["ui"] == "idle" && state()["draft"] == true), "{draft}\n{}", screen());
        pause(600);
        let shown = draft.trim_start_matches('!');
        assert!(screen().contains(shown), "{draft}: not back as it was:\n{}", screen());
        keys(&[0x7f].repeat(100));
        assert!(until("an empty box", || idle() && state()["draft"] == false), "{draft}\n{}", screen());
    }
    // a stash of the person's own is what makes claude's box unkeepable
    for (n, (what, draft)) in cases.into_iter().enumerate() {
        paste("the stash of before");
        keys(b"\x13");
        match draft {
            "!" => {
                keys(b"!");
                keys(b"touch ran-by-mistake");
            }
            d if d.starts_with('/') || d.ends_with('@') => keys(d.as_bytes()),
            d => paste(d),
        }
        assert!(until("the draft is seen", || state()["draft"] == true), "{what}: no draft\n{}", screen());
        pause(600);
        eprintln!("---- {what}: typed ----\n{}", screen().trim_end());
        let message = format!("MESSAGE number {n}");
        let e = m.send_around_draft(id, &message).expect_err(what);
        let token = e.discard.clone().unwrap_or_else(|| panic!("{what}: no choice offered: {} {}", e.code, e.msg));
        let before = got().len();
        let t = Instant::now();
        let r = m.send_discarding(id, &message, true, &token);
        eprintln!("{what}: refused ({}) then discarded -> {r:?} in {:?}", e.msg, t.elapsed());
        r.unwrap_or_else(|e| panic!("{what}: {} {}\n{}", e.code, e.msg, screen()));
        assert!(until("the request", || got().len() > before), "{what}: nothing reached the API\n{}", screen());
        pause(1500);
        let new: Vec<String> = got()[before..].to_vec();
        assert!(new.contains(&message), "{what}: the message did not arrive alone: {new:?}");
        assert!(!new.iter().any(|t| t.contains("ran-by-mistake") || t.contains("dòng một") || t.contains("half a thought")), "{what}: {new:?}");
        assert!(!work.join("ran-by-mistake").exists(), "{what}: the shell line ran");
        eprintln!("---- {what}: after ----\n{}", screen().trim_end());
        // the person's stash is back in the box, untouched
        assert!(until("idle", || state()["ui"] == "idle"));
        assert!(screen().contains("❯\u{a0}the stash of before") || screen().contains("❯ the stash of before"), "{what}: the stash of before is gone:\n{}", screen());
        keys(&[0x7f].repeat(100));
        assert!(until("an empty box", || idle() && state()["draft"] == false), "{what}\n{}", screen());
    }
    drop(mock);
    let _ = m.kill(id, true, true);
    let _ = std::fs::remove_dir_all(&dir);
}
