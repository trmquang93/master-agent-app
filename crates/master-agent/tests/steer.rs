//! A message typed into a working claude steers it: the pane takes it at once, claude reads it at its next step, inside the same turn.
//! Real claude, headless, in a temporary folder: `cargo test -p master-agent --test steer -- --ignored --nocapture`.
use ma_core::{server, Config, Manager};
use ma_proto::SpawnReq;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_master-agent");

fn until(what: &str, secs: u64, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        if Instant::now() >= end {
            eprintln!("TIMEOUT: {what}");
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    true
}

fn records(path: &str) -> Vec<Value> {
    std::fs::read_to_string(path).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

#[test]
#[ignore]
fn real_claude_takes_a_message_sent_mid_turn_before_the_turn_ends() {
    let dir = PathBuf::from(format!("/tmp/ma-steer-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let sock = dir.join("ma.sock");
    let m = Manager::new(Config { exe: PathBuf::from(BIN), sock: Some(sock.clone()), token: None, ..Config::default() });
    server::serve(m.clone(), server::bind(&sock).unwrap());

    // only what claude needs: nothing of a window or session this test runs inside
    let home = std::env::var("HOME").unwrap();
    let mut env: std::collections::HashMap<String, String> = ["HOME", "USER", "LANG", "TMPDIR", "SHELL", "CLAUDE_CONFIG_DIR"].iter().filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?))).collect();
    env.insert("PATH".into(), format!("{home}/.local/bin:/opt/homebrew/bin:/usr/bin:/bin"));
    let claude = format!("{home}/.local/bin/claude");
    let argv = [claude.as_str(), "--model", "haiku", "--setting-sources", "project", "--permission-mode", "default", "--strict-mcp-config", "--allowedTools", "Bash(sleep:*)", "--settings", &m.hook_settings()];
    let id = m
        .spawn(SpawnReq { name: "steer".into(), argv: argv.iter().map(|s| s.to_string()).collect(), cwd: dir.display().to_string(), env: env.into_iter().collect(), rows: Some(40), cols: Some(120), on_exit: None, ..Default::default() })
        .unwrap()
        .id;
    let pane = m.pane(id).unwrap();
    let screen = |what: &str| eprintln!("---- screen: {what} ----\n{}\n---- ui={} draft={}", pane.screen_text(40, false).join("\n").trim_end(), pane.state()["ui"], pane.state()["draft"]);
    let ui = || pane.state()["ui"].as_str().unwrap_or("").to_string();

    // a new folder asks to be trusted
    until("the input box or the trust question", 60, || ui() == "trust" || (ui() == "idle" && pane.input_box()));
    if ui() == "trust" {
        std::thread::sleep(Duration::from_millis(1500));
        let ask = pane.ask().expect("the trust question");
        let yes = ask.options.iter().position(|o| o.text.starts_with("Yes")).expect("a Yes");
        pane.answer_ask(&ask.id, yes).unwrap();
    }
    assert!(until("idle", 60, || ui() == "idle" && pane.input_box()), "claude did not start: {}", pane.screen_text(40, false).join("\n"));

    let send = |text: &str| {
        let t = Instant::now();
        // the call a phone's message goes through
        let r = m.send_around_draft(id, text).map_err(|e| format!("{} {}", e.code, e.msg));
        eprintln!("send {text:?} at ui={} -> {r:?} in {:?}", ui(), t.elapsed());
        r
    };
    send("Run the Bash command `sleep 20`, then run `sleep 21` as a second, separate call. Then reply with one short line.").expect("the first message");
    assert!(until("a tool is running", 60, || pane.screen_text(40, false).join("\n").contains("sleep 20") && ui() == "busy"));
    std::thread::sleep(Duration::from_secs(3));

    let first = send("Also put the word PINEAPPLE in that line.");
    screen("one message queued");
    let second = send("And the word MANGO too.");
    screen("two messages queued");
    let png = dir.join("dot.png");
    std::fs::write(&png, [137u8, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130]).unwrap();
    let photo = send(&format!("And the word KIWI, after looking at this picture:\n{}", png.display()));
    screen("three messages queued");

    // a draft typed at the Mac, two lines of it: the phone goes on sending around it, and it stays
    pane.user_input(b"half typed at the Mac\x1b\rand its second line");
    std::thread::sleep(Duration::from_millis(500));
    let over_draft = send("And the word PLUM.");
    screen("sent around a draft while busy");
    let again = send("And the word FIG.");
    screen("and once more");
    let kept = pane.screen_text(40, false).join("\n");
    // a slash command and a shell-mode line: claude does not put these back by itself
    let clear = || {
        for _ in 0..80 {
            pane.user_input(b"\x7f");
        }
        std::thread::sleep(Duration::from_millis(600));
    };
    let mut others = vec![];
    for (draft, message) in [("/model son", "And the word LIME."), ("!echo left alone", "And the word PEAR.")] {
        clear();
        pane.user_input(draft.as_bytes());
        std::thread::sleep(Duration::from_millis(1200));
        let r = send(message);
        screen(draft);
        others.push((r, pane.screen_text(40, false).join("\n").contains(draft.trim_start_matches('!'))));
    }
    clear();

    let transcript = pane.state()["transcript"].as_str().unwrap_or("").to_string();
    assert!(!transcript.is_empty(), "no transcript path from the hooks");
    until("the turn ended", 180, || ui() == "idle" && records(&transcript).iter().any(|r| r["message"]["stop_reason"] == "end_turn"));
    std::thread::sleep(Duration::from_secs(3));
    screen("after the turn");
    let all = records(&transcript);
    for (n, r) in all.iter().enumerate() {
        let kind = r["type"].as_str().unwrap_or("");
        let line = match kind {
            "queue-operation" => format!("{} {} {}", r["operation"], r["reason"], r["content"]),
            "attachment" if r["attachment"]["type"] == "queued_command" => format!("queued_command {}", r["attachment"]),
            "user" | "assistant" => format!("{} {}", r["message"]["stop_reason"], r["message"]["content"]),
            _ => continue,
        };
        eprintln!("REC {n} {kind} {} {}", r["timestamp"], line.chars().take(600).collect::<String>());
    }
    eprintln!("TRANSCRIPT {transcript}\nsubmits seen by the window: {}", pane.state()["signals"]["submits"]);
    pane.kill(true);

    assert!(first.is_ok() && second.is_ok() && photo.is_ok(), "{first:?} {second:?} {photo:?}");
    assert!(over_draft.is_ok() && again.is_ok(), "{over_draft:?} {again:?}");
    assert!(others.iter().all(|(r, back)| r.is_ok() && *back), "{others:?}");
    assert!(kept.contains("half typed at the Mac") && kept.contains("and its second line"), "the draft is in the box: {kept}");
    let end = all.iter().position(|r| r["message"]["stop_reason"] == "end_turn").expect("the turn ended");
    let steered = all.iter().position(|r| r["type"] == "attachment" && r["attachment"]["type"] == "queued_command" && r["attachment"]["prompt"].to_string().contains("PINEAPPLE")).expect("the message was taken mid-turn");
    assert!(steered < end, "read after the turn: record {steered}, end {end}");
    // (claude files its thinking and its words as records of their own, both closing the turn)
    let answer: String = all.iter().filter(|r| r["type"] == "assistant").flat_map(|r| r["message"]["content"].as_array().into_iter().flatten()).filter_map(|b| b["text"].as_str()).collect();
    assert!(answer.contains("PINEAPPLE") && answer.contains("MANGO") && answer.contains("KIWI") && answer.contains("PLUM") && answer.contains("FIG"), "{answer}");
    let said = |w: &str| all.iter().filter(|r| (r["type"] == "user" && r["message"]["content"].to_string().contains(w)) || (r["type"] == "attachment" && r["attachment"]["prompt"].to_string().contains(w))).count();
    assert_eq!((said("PINEAPPLE"), said("PLUM."), said("FIG."), said("half typed at the Mac")), (1, 1, 1, 0), "each once, and never the draft");
    assert_eq!((said("LIME."), said("PEAR."), said("left alone")), (1, 1, 0), "each once, and the shell line never ran");
    let _ = std::fs::remove_dir_all(Path::new(&dir));
}
