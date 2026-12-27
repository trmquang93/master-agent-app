//! The model pill's two ends against real claude, headless, in a temporary folder whose settings have a status line of their own:
//! `cargo test -p master-agent --test model -- --ignored --nocapture`. It needs claude's login. Model and effort are read from the
//! session's transcript and changed through claude's own menu; the status line stays the folder's, and the user's settings file is
//! byte for byte what it was.
use ma_core::{server, Config, Manager};
use ma_proto::SpawnReq;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_master-agent");

fn until(secs: u64, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

#[test]
#[ignore]
fn real_claude_says_its_model_in_the_transcript_and_changes_it_for_one_session_only() {
    let dir = PathBuf::from(format!("/tmp/ma-model-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".claude")).unwrap();
    let dir = dir.canonicalize().unwrap();
    let home = std::env::var("HOME").unwrap();
    let config = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| format!("{home}/.claude"));
    let settings = || std::fs::read_to_string(format!("{config}/settings.json")).unwrap_or_default();
    let before = settings();
    let own = r#"{"statusLine":{"type":"command","command":"echo MY-OWN-STATUS"}}"#;
    std::fs::write(dir.join(".claude/settings.json"), own).unwrap();

    let sock = dir.join("ma.sock");
    let m = Manager::new(Config { exe: PathBuf::from(BIN), sock: Some(sock.clone()), token: None, ..Config::default() });
    server::serve(m.clone(), server::bind(&sock).unwrap());
    let hooks = m.hook_settings();
    assert!(!hooks.contains("statusLine"), "{hooks}");
    let mut env: std::collections::HashMap<String, String> = ["HOME", "USER", "LANG", "TMPDIR", "SHELL", "CLAUDE_CONFIG_DIR"].iter().filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?))).collect();
    env.insert("PATH".into(), format!("{home}/.local/bin:/opt/homebrew/bin:/usr/bin:/bin"));
    let claude = format!("{home}/.local/bin/claude");
    let spawn = |name: &str, more: &[&str]| {
        let mut argv = vec![claude.as_str(), "--permission-mode", "default", "--strict-mcp-config", "--allowedTools", "Bash(sleep:*)", "--settings", &hooks];
        argv.extend(more);
        let req = SpawnReq { name: name.into(), argv: argv.iter().map(|s| s.to_string()).collect(), cwd: dir.display().to_string(), env: env.clone().into_iter().collect(), rows: Some(40), cols: Some(120), on_exit: None, ..Default::default() };
        let id = m.spawn(req).unwrap().id;
        let pane = m.pane(id).unwrap();
        let ui = || pane.state()["ui"].as_str().unwrap_or("").to_string();
        let screen = || pane.screen_text(40, false).join("\n");
        assert!(until(60, || ui() == "trust" || (ui() == "idle" && pane.input_box())), "{}", screen());
        if ui() == "trust" {
            std::thread::sleep(Duration::from_millis(1500));
            let ask = pane.ask().expect("the trust question");
            let yes = ask.options.iter().position(|o| o.text.starts_with("Yes")).expect("a Yes");
            pane.answer_ask(&ask.id, yes).unwrap();
        }
        assert!(until(60, || ui() == "idle" && pane.input_box()), "{}", screen());
        (id, pane)
    };
    let (id, pane) = spawn("model", &["--model", "haiku"]);
    let ui = || pane.state()["ui"].as_str().unwrap_or("").to_string();
    let screen = || pane.screen_text(40, false).join("\n");
    let model = || pane.model().unwrap_or_default();
    let session = || pane.state()["session_id"].as_str().unwrap_or("").to_string();
    let stops = || pane.state()["signals"]["stops"].as_u64().unwrap_or(0);
    let say = |text: &str| {
        let n = stops();
        m.send_around_draft(id, text).unwrap();
        assert!(until(120, || stops() > n && ui() == "idle"), "no answer: {}", screen());
    };
    assert!(screen().contains("MY-OWN-STATUS"), "{}", screen());
    assert_eq!(model(), Value::Null, "no reply yet: nothing");
    say("Reply with OK only.");
    assert!(until(10, || model()["name"] == "Haiku 5.5"), "{}", model());
    eprintln!("after a reply: {}", model());

    let change = |row: &str, id_of: &str, effort: Option<&str>| {
        let t = Instant::now();
        let r = m.set_model(id, row, id_of, effort).map_err(|e| format!("{} {}", e.code, e.msg));
        eprintln!("set {row} {effort:?} at ui={} -> {r:?} in {:?}", ui(), t.elapsed());
        assert!(until(5, || pane.input_box()), "the menu stayed open: {}", screen());
        // what the transcript says afterwards does not undo it
        std::thread::sleep(Duration::from_secs(1));
        if let Ok(v) = &r {
            assert_eq!(&model(), v);
        }
        r
    };
    assert_eq!(change("Sonnet 5.6", "claude-sonnet-5-6", Some("high")).unwrap(), json!({"id": "claude-sonnet-5-6", "name": "Sonnet 5.6", "effort": "high"}));
    assert_eq!(ui(), "idle", "a change of model starts no turn");
    assert_eq!(change("Sonnet 5.6", "claude-sonnet-5-6", Some("low")).unwrap()["effort"], "low");
    // a row under "More models", which has no effort
    assert_eq!(change("Haiku 4.5", "claude-haiku-4-5-20251001", None).unwrap(), json!({"id": "claude-haiku-4-5-20251001", "name": "Haiku 4.5"}));
    assert_eq!(change("Model That Is Not", "x", None).unwrap_err().split(' ').next(), Some("bad_request"));
    say("Reply with OK only.");
    assert_eq!(model(), json!({"id": "claude-haiku-4-5-20251001", "name": "Haiku 4.5"}), "the answer says the same");

    // a switch at the Mac, in claude's menu by hand
    pane.user_input(b"/model\r");
    assert!(until(10, || screen().contains("Select model")), "{}", screen());
    std::thread::sleep(Duration::from_millis(500));
    pane.user_input(b"\x1b[A");
    std::thread::sleep(Duration::from_millis(500));
    pane.user_input(b"s");
    std::thread::sleep(Duration::from_secs(2));
    if screen().contains("Switch model?") {
        pane.user_input(b"\r");
    }
    assert!(until(10, || model()["name"] != "Haiku 4.5"), "the Mac's switch: {} {}", model(), screen());
    let at_mac = model();
    eprintln!("switched at the Mac: {at_mac}");
    say("Reply with OK only.");
    assert_eq!(model()["name"], at_mac["name"]);

    // in the middle of a turn: claude asks "Switch model?", and the turn goes on
    m.send_around_draft(id, "Run the Bash command `sleep 25`, then reply DONE.").unwrap();
    assert!(until(60, || screen().contains("sleep 25") && ui() == "busy"), "{}", screen());
    std::thread::sleep(Duration::from_secs(3));
    let n = stops();
    change("Sonnet 5.6", "claude-sonnet-5-6", Some("low")).unwrap();
    assert_eq!(ui(), "busy", "the turn was not interrupted: {}", screen());
    assert!(until(120, || stops() > n && ui() == "idle"), "the turn did not end: {}", screen());
    assert_eq!(model(), json!({"id": "claude-sonnet-5-6", "name": "Sonnet 5.6", "effort": "low"}));

    // /clear: the same claude, the same model
    let first = session();
    pane.user_input(b"/clear\r");
    assert!(until(20, || session() != first && ui() == "idle"), "{}", screen());
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(model()["name"], "Sonnet 5.6", "{}", model());
    say("Reply with OK only.");
    assert_eq!(model()["name"], "Sonnet 5.6");
    let cleared = session();

    // resume: the model of the last answer, effort not known until claude answers
    assert!(screen().contains("MY-OWN-STATUS"), "{}", screen());
    let _ = m.kill(id, true, true);
    let (resumed, pane2) = spawn("resumed", &["--resume", &cleared]);
    assert!(until(20, || pane2.model().is_some()), "{}", pane2.screen_text(40, false).join("\n"));
    assert_eq!(pane2.model().unwrap(), json!({"id": "claude-sonnet-5-6", "name": "Sonnet 5.6"}));
    let shown = pane2.screen_text(40, false).join("\n");
    assert!(shown.contains("MY-OWN-STATUS") && shown.contains("Sonnet 5.6"), "{shown}");
    let _ = m.kill(resumed, true, true);

    assert_eq!(std::fs::read_to_string(dir.join(".claude/settings.json")).unwrap(), own, "the folder's status line is untouched");
    assert_eq!(settings(), before, "the user's default for new sessions changed");
    let version = std::process::Command::new(&claude).arg("--version").output().unwrap();
    eprintln!("claude {}", String::from_utf8_lossy(&version.stdout).trim());
    let _ = std::fs::remove_dir_all(&dir);
}
