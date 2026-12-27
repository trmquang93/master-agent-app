//! A message sent over text typed and not sent in a Codex pane: the text is taken out, the message goes, the text is back. The real
//! Codex CLI, headless, in a temporary home of its own, talking to a local stand-in for the model (no account, no network):
//! `MA_REAL_CODEX=$(which codex) cargo test -p master-agent --test codex_draft -- --ignored --nocapture`
use ma_core::{Config, Manager};
use ma_proto::{AgentKind, SpawnReq};
use serde_json::Value;
use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Rig {
    m: Arc<Manager>,
    id: u32,
    dir: tempfile::TempDir,
    mock: Child,
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Ok(p) = self.m.pane(self.id) {
            p.kill(true);
        }
        let _ = self.mock.kill();
        let _ = self.mock.wait();
    }
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Rig {
    fn new(rows: u16) -> Rig {
        let codex = std::env::var("MA_REAL_CODEX").expect("MA_REAL_CODEX: the codex binary");
        let dir = tempfile::Builder::new().prefix("ma-codex-draft").tempdir_in("/tmp").unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (home, work) = (root.join("home"), root.join("work"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let mut mock = Command::new("python3")
            .arg("-I")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/mock_responses.py"))
            .arg(root.join("said.jsonl"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut port = String::new();
        std::io::BufReader::new(mock.stdout.take().unwrap()).read_line(&mut port).unwrap();
        let config = format!(
            "model = \"mock-model\"\nmodel_provider = \"mock\"\ncheck_for_update_on_startup = false\n[model_providers.mock]\nname = \"mock\"\nbase_url = \"http://127.0.0.1:{}/v1\"\nwire_api = \"responses\"\nrequest_max_retries = 0\nstream_max_retries = 0\n[analytics]\nenabled = false\n[projects.\"{}\"]\ntrust_level = \"trusted\"\n[tui]\nscreen_reader_detection_done = true\n",
            port.trim(),
            work.display()
        );
        std::fs::write(home.join("config.toml"), config).unwrap();
        // the person's own editor: it only shows what the box holds, and leaves it
        let editor = root.join("look.sh");
        std::fs::write(&editor, format!("#!/bin/sh\ncp \"$1\" '{}'\nexit 1\n", root.join("box.txt").display())).unwrap();
        std::os::unix::fs::PermissionsExt::set_mode(&mut std::fs::metadata(&editor).unwrap().permissions(), 0o700);
        std::fs::set_permissions(&editor, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let m = Manager::new(Config::default());
        let env = [
            ("HOME", home.display().to_string()),
            ("CODEX_HOME", home.display().to_string()),
            ("MASTER_AGENT_STATE_DIR", root.join("state").display().to_string()),
            ("PATH", "/usr/bin:/bin".to_string()),
            ("LANG", "en_US.UTF-8".to_string()),
            ("VISUAL", editor.display().to_string()),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .into_iter()
        .collect();
        let argv = [codex.as_str(), "--no-daemon", "-s", "read-only", "-a", "on-request"].map(String::from).to_vec();
        let id = m.spawn(SpawnReq { name: "cx".into(), argv, cwd: work.display().to_string(), env, rows: Some(rows), cols: Some(100), agent: AgentKind::Codex, ..Default::default() }).unwrap().id;
        let rig = Rig { m, id, dir, mock };
        until("codex at its box", || rig.screen().contains("mock-model default") && rig.screen().contains("Ask Codex"));
        std::thread::sleep(Duration::from_millis(1500));
        rig
    }

    fn screen(&self) -> String {
        self.m.pane(self.id).unwrap().screen_text(200, false).join("\n")
    }
    fn state(&self) -> Value {
        self.m.pane(self.id).unwrap().state()
    }
    fn keys(&self, bytes: &[u8]) {
        self.m.pane(self.id).unwrap().user_input(bytes);
        std::thread::sleep(Duration::from_millis(400));
    }
    /// A paste, as a terminal hands it over.
    fn paste(&self, text: &str) {
        self.keys(format!("\x1b[200~{}\x1b[201~", text.replace('\n', "\r")).as_bytes());
    }
    /// What the box holds, exactly: the person's own Ctrl+G, to their own editor.
    fn held(&self) -> String {
        let file = self.dir.path().join("box.txt");
        let _ = std::fs::remove_file(&file);
        self.keys(b"\x07");
        until("the person's editor ran", || file.exists());
        std::thread::sleep(Duration::from_millis(800));
        std::fs::read_to_string(file).unwrap()
    }
    fn said(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.dir.path().join("said.jsonl")).unwrap_or_default();
        log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()["text"].as_str().unwrap().to_string()).collect()
    }
    fn idle(&self) {
        until("the turn is over", || self.state()["ui"] == "idle");
        std::thread::sleep(Duration::from_millis(400));
    }
    fn send(&self, text: &str) -> Result<Value, (String, String, Option<String>)> {
        let t = Instant::now();
        let r = self.m.send_around_draft(self.id, text).map_err(|e| (e.code.to_string(), e.msg, e.discard));
        eprintln!("send {text:?} -> {r:?} in {:?}", t.elapsed());
        r
    }
    fn empty(&self) {
        for _ in 0..20 {
            self.keys(&[[0x7f].repeat(200), b"\x1b[3~".repeat(200)].concat());
            if self.state()["draft"] != true {
                break;
            }
        }
        // one more, for what is left and draws nothing
        self.keys(&[[0x7f].repeat(200), b"\x1b[3~".repeat(200)].concat());
        until("the box is empty", || self.state()["draft"] != true);
    }
    fn show(&self, what: &str) {
        eprintln!("---- {what} ----\n{}\n----", self.screen().trim_end());
    }
    /// No draft left on disk once it is seen back in the box.
    fn kept_files(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("state/drafts")).map_or(0, |d| d.count())
    }

    /// The draft in the box survives `message`, and only the message was submitted.
    fn survives(&self, draft: &str, typed: impl Fn(&Rig), message: &str) {
        typed(self);
        until("the draft is seen", || self.state()["draft"] == true);
        let was = self.held();
        assert_eq!(was, draft, "what was typed is what the box holds");
        let before = self.said().len();
        self.show("draft typed");
        self.send(message).unwrap_or_else(|e| panic!("{e:?}\n{}", self.screen()));
        until("the message reached the model", || self.said().len() > before);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(self.said().len(), before + 1, "{:#?}", self.said());
        assert_eq!(self.said()[before], message, "the message alone, never the draft");
        self.idle();
        self.show("after the send");
        assert_eq!(self.held(), draft, "the draft is back exactly");
        assert_eq!(self.kept_files(), 0);
        assert_eq!(self.said().len(), before + 1, "the draft was not submitted");
    }
}

const VIET: &str = "  dòng một: tiếng Việt ạảãâầấậ 🚀 漢字  \n\n    thụt vào, \"nháy\" `tick` \\ $HOME @ 5\n\ncuối cùng   \n\n";

#[test]
#[ignore]
fn drafts_come_back_exactly_around_a_message() {
    let r = Rig::new(40);
    r.survives(VIET, |r| r.paste(VIET), "from the phone 1");
    r.empty();
    let wrapped = "một câu rất dài không xuống dòng ".repeat(14);
    r.survives(&wrapped, |r| r.paste(&wrapped), "from the phone 2\nsecond line");
    r.empty();
    let long = (0..28).map(|i| format!("dòng {i}: {}", "chữ ".repeat(8))).collect::<Vec<_>>().join("\n");
    assert!(long.chars().count() > 1000);
    let in_parts = |r: &Rig| long.split_inclusive('\n').collect::<Vec<_>>().chunks(10).for_each(|c| r.paste(&c.concat()));
    r.survives(&long, in_parts, "from the phone 3");
    r.empty();
    // the same, with a folded paste that has scrolled out of view: refused, the box as it was
    r.paste(&"folded ".repeat(200));
    r.keys(b"\n");
    in_parts(&r);
    until("the draft is seen", || r.state()["draft"] == true);
    assert!(!r.screen().contains("Pasted Content"), "the paste is out of view:\n{}", r.screen());
    let before = (r.held(), r.said().len());
    let e = r.send("over a hidden paste").expect_err("hidden paste");
    assert_eq!(e.0, "draft", "{e:?}");
    assert_eq!((r.held(), r.said().len()), before, "nothing changed, nothing sent");
    r.empty();
    r.survives("!echo left alone", |r| r.keys(b"!echo left alone"), "from the phone 4");
    r.empty();
    r.survives("/review only the tests", |r| r.paste("/review only the tests"), "from the phone 5");
    r.empty();

    // the cursor in the middle stays there
    r.paste("abcdef\nsecond");
    for _ in 0..9 {
        r.keys(b"\x1b[D");
    }
    r.send("from the phone 6").unwrap();
    r.idle();
    r.keys(b"X");
    assert_eq!(r.held(), "abcdXef\nsecond");
    r.empty();
}

#[test]
#[ignore]
fn a_draft_taller_than_the_pane_comes_back_and_a_working_codex_takes_the_message() {
    let r = Rig::new(16);
    let tall = (0..30).map(|i| format!("row {i}")).collect::<Vec<_>>().join("\n");
    r.survives(&tall, |r| r.paste(&tall), "from the phone");
    r.empty();

    // while it works: the message joins the turn, the draft stays
    r.paste("start");
    r.keys(b"\r");
    until("working", || r.state()["ui"] == "busy");
    r.paste("half typed\nwhile it works");
    r.send("steer one").unwrap();
    r.send("steer two").unwrap();
    r.idle();
    assert_eq!(r.held(), "half typed\nwhile it works");
    until("both arrived", || r.said().iter().any(|s| s.contains("steer two")));
    assert!(r.said().iter().all(|s| !s.contains("half typed")), "{:?}", r.said());

    // keys typed at the Mac during the send wait for it: no part of the message, and after the draft
    let at = &r;
    std::thread::scope(|t| {
        let send = t.spawn(|| at.send("third"));
        std::thread::sleep(Duration::from_millis(300));
        at.m.pane(at.id).unwrap().user_input(b" more");
        send.join().unwrap().unwrap();
    });
    r.idle();
    assert_eq!(r.held(), "half typed\nwhile it works more");
    assert!(r.said().iter().any(|s| s == "third"), "{:?}", r.said());
}

#[test]
#[ignore]
fn what_cannot_be_kept_is_refused_and_deleted_only_on_the_senders_word() {
    let r = Rig::new(40);
    let png = r.dir.path().join("work/a.png");
    let pixel = [
        &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89"[..],
        b"\0\0\0\x0bIDATx\x9cc\0\x01\0\0\x05\0\x01\x0d\x0a\x2d\xb4",
        b"\0\0\0\0IEND\xae\x42\x60\x82",
    ]
    .concat();
    std::fs::write(&png, pixel).unwrap();
    type Make<'a> = Box<dyn Fn(&Rig) + 'a>;
    let cases: Vec<(&str, Make)> = vec![
        ("a folded paste", Box::new(|r: &Rig| r.paste(&"pasted ".repeat(200)))),
        ("an image", Box::new(|r: &Rig| {
            r.paste(&png.display().to_string());
            r.keys(b"look at it");
        })),
        ("a file popup", Box::new(|r: &Rig| r.keys(b"see @a"))),
        ("a slash popup", Box::new(|r: &Rig| r.keys(b"/mod"))),
        ("a skill mention", Box::new(|r: &Rig| {
            r.keys(b"use $");
            r.keys(b"\r");
        })),
    ];
    for (n, (what, make)) in cases.iter().enumerate() {
        make(&r);
        std::thread::sleep(Duration::from_millis(600));
        until("the draft is seen", || r.state()["draft"] == true);
        r.show(what);
        let shown = |r: &Rig| r.screen().lines().rev().find(|l| l.starts_with('›')).unwrap_or("").to_string();
        let was = shown(&r);
        let before = r.said().len();
        let message = format!("phone {n}");
        let (code, why, token) = r.send(&message).expect_err(what);
        eprintln!("{what}: {why}");
        assert_eq!(code, "draft", "{what}");
        assert_eq!((shown(&r), r.said().len()), (was.clone(), before), "{what}: nothing changed, nothing sent");
        let token = token.expect("the sender may choose");
        // a token of another state of the box deletes nothing
        r.keys(b"\x1b[D");
        let e = r.m.send_discarding(r.id, &message, true, &token).expect_err("stale");
        assert_eq!((e.code, e.msg.contains("changed since")), ("draft", true), "{what}: {}", e.msg);
        assert_eq!(r.said().len(), before, "{what}: a stale confirm sends nothing");
        let token = e.discard.unwrap();
        r.m.send_discarding(r.id, &message, true, &token).unwrap_or_else(|e| panic!("{what}: {} {}\n{}", e.code, e.msg, r.screen()));
        until("it reached the model", || r.said().len() == before + 1);
        assert_eq!(r.said()[before], message, "{what}: the message alone");
        r.idle();
        assert_eq!(r.state()["draft"], false, "{what}: the box is empty\n{}", r.screen());
    }
}
