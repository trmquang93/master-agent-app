//! A window's (or the daemon's) side of the hub: it dials `hub.sock`, says what its panes hold whenever that changes, and answers the hub's
//! requests. With no hub it tries again now and then and costs a failed connect. A window that only mirrors a daemon never links: the daemon
//! owns the panes.
use super::{ops, server, status, wire, Paths};
use crate::remote;
use ma_core::Manager;
use ma_master::worker_redact::redact;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RETRY: Duration = Duration::from_secs(2);
/// How often the panes are looked at: while a device watches, and otherwise (a question must still reach the hub).
const WATCHED: Duration = Duration::from_millis(500);
const UNWATCHED: Duration = Duration::from_secs(2);
const AGAIN: Duration = Duration::from_secs(30);
/// A hub is not started more often than this.
const START_EVERY: Duration = Duration::from_secs(30);

pub fn start(m: Arc<Manager>) {
    let paths = Paths::from_env();
    if m.remote().is_some() || !paths.may_link() {
        return;
    }
    std::thread::spawn(move || run(m, paths));
}

fn run(m: Arc<Manager>, paths: Paths) {
    let id = wire::hex(&wire::random::<8>());
    let images = Arc::new(remote::images::Store::new(ma_core::server::socket_dir().join("remote-images")));
    let mut started: Option<Instant> = None;
    while !m.shutdown.load(Ordering::SeqCst) {
        if let Ok(s) = UnixStream::connect(&paths.sock) {
            if ma_core::server::peer_is_me(&s) && !from_a_pane(&m, &s) {
                session(&m, &images, &id, s);
            }
        } else if started.is_none_or(|t| t.elapsed() >= START_EVERY) && paths.may_autostart() && super::store::paired(&paths.dir) {
            // paired devices and no hub (the Mac was restarted): they must find it again
            started = Some(Instant::now());
            super::spawn_hub(0);
        }
        std::thread::sleep(RETRY);
    }
}

/// The other end is a process of one of this window's panes: that is never the hub, which would be able to type into every pane.
fn from_a_pane(m: &Manager, s: &UnixStream) -> bool {
    ma_core::server::peer_pid(s).is_some_and(|pid| ma_core::server::pane_of_pid(m, pid).is_some())
}

/// The folder of the window's work: the master pane's, which every worker was started from.
fn folder(m: &Manager) -> std::path::PathBuf {
    let master = m.master.load(Ordering::SeqCst);
    m.pane(master).map(|p| p.launch().0).unwrap_or_else(|_| std::env::current_dir().unwrap_or_default())
}

fn session(m: &Arc<Manager>, images: &Arc<remote::images::Store>, id: &str, s: UnixStream) {
    let (Ok(out), Ok(read)) = (s.try_clone(), s.try_clone()) else { return };
    let out = Arc::new(Mutex::new(out));
    let write = |v: &Value| writeln!(out.lock().unwrap(), "{v}").is_ok();
    // the master pane may not be there yet: its folder names this window
    let t = Instant::now();
    while m.pane(m.master.load(Ordering::SeqCst)).is_err() && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let folder = folder(m);
    let name = folder.file_name().map_or_else(|| folder.display().to_string(), |n| n.to_string_lossy().into_owned());
    let kind = if m.is_daemon.load(Ordering::SeqCst) { "daemon" } else { "window" };
    if !write(&json!({"t": "source", "link": server::LINK, "id": id, "kind": kind, "name": name, "path": folder})) {
        return;
    }
    let watched = Arc::new(AtomicBool::new(false));
    let closed = Arc::new(AtomicBool::new(false));
    {
        let (m, images, out, watched, closed) = (m.clone(), images.clone(), out.clone(), watched.clone(), closed.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(read).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                match v["t"].as_str() {
                    Some("watched") => watched.store(v["on"] == true, Ordering::SeqCst),
                    // a file's pieces are written in the order they came, so they are taken here, one at a time
                    Some("req") if v["req"]["op"] == "upload" => {
                        let res = ops::handle(&m, &images, &v["req"]);
                        let _ = writeln!(out.lock().unwrap(), "{}", json!({"t": "res", "rid": v["rid"], "res": res}));
                    }
                    Some("req") => {
                        // a send waits for its proof: never on the thread that reads
                        let (m, images, out) = (m.clone(), images.clone(), out.clone());
                        std::thread::spawn(move || {
                            let res = ops::handle(&m, &images, &v["req"]);
                            let _ = writeln!(out.lock().unwrap(), "{}", json!({"t": "res", "rid": v["rid"], "res": res}));
                        });
                    }
                    // the person at the Mac hears of every new phone, so that one they did not pair does not go unnoticed
                    Some("paired") => {
                        let text = |k: &str| v[k].as_str().unwrap_or("?").chars().filter(|c| !c.is_control()).collect::<String>();
                        m.notify(None, format!("A new device was paired: {} ({}). Not you? Remove it: Ctrl-] m", text("label"), text("mode")), "report".into());
                    }
                    Some("error") => eprintln!("hub: {}", v["error"].as_str().unwrap_or("?")),
                    _ => {}
                }
            }
            closed.store(true, Ordering::SeqCst);
        });
    }
    report(m, &watched, &closed, || state(m), write);
    let _ = s.shutdown(std::net::Shutdown::Both);
}

/// Tells the hub what `build` says whenever that changes, until the link closes. A panic in `build` costs that one look: were this
/// thread to end, the hub would keep the window's last state for good.
fn report(m: &Manager, watched: &AtomicBool, closed: &AtomicBool, mut build: impl FnMut() -> Value, write: impl Fn(&Value) -> bool) {
    let (mut sent, mut at): (Option<Value>, Instant) = (None, Instant::now());
    let mut looked: Option<Instant> = None;
    while !closed.load(Ordering::SeqCst) && !m.shutdown.load(Ordering::SeqCst) {
        let every = if watched.load(Ordering::SeqCst) { WATCHED } else { UNWATCHED };
        if looked.is_none_or(|t| t.elapsed() >= every) {
            looked = Some(Instant::now());
            if let Ok(state) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut build)) {
                let key = without_ages(&state);
                if sent.as_ref() != Some(&key) || at.elapsed() >= AGAIN {
                    if !write(&json!({"t": "state", "state": state})) {
                        break;
                    }
                    (sent, at) = (Some(key), Instant::now());
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Screen text for a device: redacted, no control characters.
fn text(s: &str) -> String {
    redact(s).chars().filter(|c| !c.is_control()).collect()
}

/// claude's title without the state mark it puts in front. While it works the mark is a spinner that turns every few hundred
/// milliseconds: kept, three in four of the events a device gets would be nothing but that.
fn unmarked(title: &str) -> &str {
    let mut c = title.chars();
    match (c.next(), c.next()) {
        (Some('◐' | '◓' | '◑' | '◒' | '✳' | '\u{2800}'..='\u{28ff}'), Some(' ')) => c.as_str(),
        _ => title,
    }
}

/// Why a device cannot be shown exactly what this question would approve, if it cannot: it may then only cancel it. None: it is all there.
pub(super) fn blind(a: &ma_core::detect::Ask) -> Option<&'static str> {
    a.blind().or_else(|| {
        let body = a.body.join("\n");
        let typed = a.form.iter().map(|f| f.text.as_str());
        let mut shown = [a.title.as_str(), body.as_str()].into_iter().chain(a.options.iter().map(|o| o.text.as_str())).chain(typed);
        shown.any(|t| redact(t) != t).then_some("redacted")
    })
}

/// The question's lines as a device shows them: redacted, without the box's side borders, the indentation they all share and the blank
/// lines at either end. The id is over the screen's own lines, so nothing here changes which question an answer is for.
fn body_lines(body: &[String]) -> Vec<String> {
    let lines: Vec<String> = redact(&body.join("\n")).lines().map(|l| {
        let l = l.trim_end();
        let l = l.strip_suffix('│').unwrap_or(l);
        let l = l.trim_start().strip_prefix('│').unwrap_or(l);
        l.chars().filter(|c| !c.is_control()).collect::<String>().trim_end().to_string()
    }).collect();
    let indent = lines.iter().filter(|l| !l.is_empty()).map(|l| l.len() - l.trim_start_matches(' ').len()).min().unwrap_or(0);
    let first = lines.iter().position(|l| !l.is_empty()).unwrap_or(lines.len());
    let last = lines.iter().rposition(|l| !l.is_empty()).map_or(first, |i| i + 1);
    lines[first..last].iter().map(|l| l.get(indent..).unwrap_or("").to_string()).collect()
}

fn pane_of(p: &ma_core::pane::Pane, master: u32) -> Value {
    let s = p.state();
    let title = s["title"].as_str().unwrap_or("");
    // a question still being drawn is not offered yet: half of it can read like all of it
    let ask = p.ask().filter(|a| p.settled(&a.id)).map(|a| {
        let blind = blind(&a);
        // no choices to tap on a question that cannot be approved
        let options: Vec<Value> = a.options.iter().filter(|_| blind.is_none()).map(|o| json!({"n": o.n, "text": text(&o.text), "cursor": o.cursor})).collect();
        // a request told by its hook is not a picture of the screen: nothing in it is a border
        let body = if a.exact { redact(&a.body.join("\n")).lines().map(String::from).collect() } else { body_lines(&a.body) };
        let mut ask = json!({"id": a.id, "kind": a.kind, "title": text(&a.title), "body": body, "options": options});
        if let Some(why) = blind {
            ask["blind"] = why.into();
        } else if let Some(form) = &a.form {
            // nothing here needs redacting: a form with a secret in it is blind
            ask["form"] = serde_json::to_value(form).unwrap_or_default();
        }
        ask
    });
    let transcript = s["transcript"].as_str().filter(|t| !t.is_empty()).map(std::path::Path::new);
    let chat = transcript.is_some();
    let ask = ask.unwrap_or(Value::Null);
    // every state in which a turn is open: busy, or stopped on a dialog or a held message
    let working = s["proc"] == "alive" && !matches!(s["ui"].as_str(), Some("idle" | "starting"));
    let line = status::line(&ask, working, transcript, &p.screen_text(40, false), title);
    // only the master's: a device shows it on the card of the window
    let said = transcript.filter(|_| p.id == master).and_then(status::answer);
    let codex = !p.agent().is_claude();
    let mut model = p.model().unwrap_or(Value::Null);
    let title = if codex { ma_ui::cards::codex_topic(title) } else { unmarked(title).to_string() };
    // the app draws the model's name: a Codex pane's says what it is and how much it may do without asking
    if codex {
        let mode = s["mode"].as_str().unwrap_or("");
        if !model.is_object() {
            model = json!({});
        }
        model["name"] = format!("Codex · {mode}").into();
    }
    let mut out = json!({
        "said": said,
        "pane": p.id, "pid": s["pid"], "name": p.name, "role": if p.id == master { "master" } else { "worker" },
        "proc": s["proc"], "ui": s["ui"], "since_ms": s["since_ms"], "ended_ms": s["ended_ms"], "exit_status": s["exit_status"],
        "line": text(&line), "title": text(&title),
        "draft": s["draft"], "held": s["held"], "chat": chat, "ask": ask, "model": model,
    });
    if let Some(t) = p.suggestion().filter(|t| offered(&s, !ask.is_null()) && text(t) == *t) {
        out["suggestion"] = json!({"text": t, "turn": s["signals"]["submits"]});
    }
    if codex {
        out["agent"] = s["agent"].clone();
        out["mode"] = s["mode"].clone();
    }
    out
}

/// Whether the ghost text in claude's box is to be offered: a turn has ended (before that it is an example to start with) and the
/// pane now only waits to be told what is next.
fn offered(s: &Value, asking: bool) -> bool {
    !asking && s["proc"] == "alive" && s["ui"] == "idle" && s["held"] != true && s["signals"]["s1_busy"] != true && s["signals"]["stops"].as_u64() > Some(0)
}

/// Everything a device shows of this window.
pub fn state(m: &Manager) -> Value {
    let master = m.master.load(Ordering::SeqCst);
    let mut panes: Vec<Value> = m.panes().iter().map(|p| pane_of(p, master)).collect();
    panes.sort_by_key(|p| p["pane"].as_u64());
    let board = serde_json::to_value(m.board_items()).unwrap_or_default();
    let mut state = json!({"at": remote::unix_ms(), "master_pane": master, "panes": panes, "focus": board["focus"], "items": board["items"], "done": board["done"]});
    // a window that takes and gives files says so, with their limits: a device offers it then
    state["files"] = json!({"max": remote::files::MAX_FILE, "relay_max": remote::files::RELAY_MAX_FILE});
    // only a window that can be opened with another saved command says so: a device offers the switch then
    if let Ok(account) = m.account_action(&json!({"action": "state"})) {
        state["account"] = account;
    }
    state
}

/// The state without what grows by itself, to tell whether anything changed.
fn without_ages(state: &Value) -> Value {
    let mut s = state.clone();
    if let Value::Object(o) = &mut s {
        o.remove("at");
    }
    for p in s["panes"].as_array_mut().into_iter().flatten() {
        if let Value::Object(o) = p {
            o.remove("since_ms");
            o.remove("ended_ms");
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    /// The screen of the report: claude at work, its update notice over the input box, a tip, the status bar.
    fn screen(notice: &str, said: &str) -> Vec<u8> {
        let rows = [
            said,
            "  ⎿  Running…",
            "",
            "✻ Forging… (2h 3m · ↓ 12.0k tokens · esc to interrupt)",
            "  ⎿  Tip: Use /btw to ask a quick side question",
            "",
            notice,
            "────────────────────────────────────────────────────────────",
            "❯ ",
            "────────────────────────────────────────────────────────────",
            "  ➜  proj  ⎇ main",
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · esc to interrupt",
        ];
        rows.join("\r\n").into_bytes()
    }

    const NOTICES: [&str; 2] = ["                              ✔ Update installed · /restart to apply", "                              ✔ Update installed · Restart to update"];

    fn pane(m: &std::sync::Arc<ma_core::Manager>, draws: &[u8]) -> std::sync::Arc<ma_core::pane::Pane> {
        let p = m
            .spawn(ma_proto::SpawnReq { name: "w".into(), argv: vec!["cat".into()], cwd: "/tmp".into(), env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(), rows: Some(40), cols: Some(120), on_exit: None, ..Default::default() })
            .unwrap();
        p.feed(draws);
        m.pane(p.id).unwrap()
    }

    fn line(m: &ma_core::Manager) -> String {
        super::state(m)["panes"][0]["line"].as_str().unwrap().to_string()
    }

    /// claude's ghost text as recorded (fixtures/suggestion), in a pane whose hooks said what `hooks` says.
    fn ghost(recorded: &[u8], hooks: &[&str]) -> Value {
        let m = ma_core::Manager::new(ma_core::config::Config::default());
        let p = m
            .spawn(ma_proto::SpawnReq { name: "w".into(), argv: vec!["cat".into()], cwd: "/tmp".into(), env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(), rows: Some(30), cols: Some(90), on_exit: None, ..Default::default() })
            .unwrap();
        for h in hooks {
            p.on_hook(h, &Value::Null);
        }
        p.feed(recorded);
        // idle only once the output has been quiet for a moment
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while p.state()["ui"] != "idle" && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let out = super::state(&m)["panes"][0].clone();
        let _ = m.kill(p.id, true, true);
        out
    }

    #[test]
    fn a_suggestion_is_told_once_a_turn_has_ended_and_only_whole() {
        const SHOWN: &[u8] = include_bytes!("../../../../fixtures/suggestion/suggestion.raw");
        const TURN: [&str; 2] = ["UserPromptSubmit", "Stop"];
        let pane = ghost(SHOWN, &TURN);
        assert_eq!(pane["suggestion"], json!({"text": "run the tests", "turn": 1}), "{pane}");
        assert_eq!(pane["draft"], false, "{pane}");
        // no turn has ended here; claude is at work again
        for hooks in [&[][..], &["UserPromptSubmit", "Stop", "UserPromptSubmit"]] {
            let pane = ghost(SHOWN, hooks);
            assert!(pane.get("suggestion").is_none(), "{hooks:?}: {pane}");
        }
        for none in [&include_bytes!("../../../../fixtures/suggestion/placeholder.raw")[..], include_bytes!("../../../../fixtures/suggestion/accepted.raw")] {
            let pane = ghost(none, &TURN);
            assert!(pane.get("suggestion").is_none(), "{pane}");
        }
        // one that the redaction would change is not sent at all: a tap could only send something else
        let secret = format!("\x1b[2J\x1b[H{0}\r\n❯ \x1b[2muse ghp_{1}\x1b[22m\r\n{0}", "─".repeat(90), "a1B2c3D4e5".repeat(4));
        let pane = ghost(secret.as_bytes(), &TURN);
        assert!(pane.get("suggestion").is_none() && !pane.to_string().contains("ghp_"), "{pane}");
    }

    #[test]
    fn claudes_own_update_notice_is_never_a_panes_line() {
        for notice in NOTICES {
            let m = ma_core::Manager::new(ma_core::config::Config::default());
            pane(&m, &screen(notice, "⏺ Running the parallel QA flows"));
            assert_eq!(line(&m), "Running the parallel QA flows", "{notice}");
            // nothing of claude's on the screen: the title, never the notice
            let m = ma_core::Manager::new(ma_core::config::Config::default());
            pane(&m, &[b"\x1b]0;\xe2\x9c\xb3 Fix the passkey login\x07".to_vec(), screen(notice, "")].concat());
            assert_eq!(line(&m), "Fix the passkey login", "{notice}");
        }
    }

    fn user(text: &str) -> Value {
        json!({"type": "user", "message": {"content": text}})
    }
    fn said(text: &str) -> Value {
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}})
    }
    fn call(id: &str, name: &str, input: Value) -> Value {
        json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
    }
    fn result(id: &str) -> Value {
        json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": "ok"}]}})
    }

    /// A device sees what a Codex pane is and how much it may do without asking, and its title without the spinner and folder.
    #[test]
    fn a_codex_pane_says_its_agent_and_mode() {
        let m = ma_core::Manager::new(ma_core::config::Config::default());
        let p = m
            .spawn(ma_proto::SpawnReq {
                name: "cx".into(),
                argv: ["cat", "-u"].map(String::from).to_vec(),
                cwd: "/tmp".into(),
                env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(),
                agent: ma_proto::AgentKind::Codex,
                ..Default::default()
            })
            .unwrap();
        p.feed("\x1b]0;\u{280b} Fix the parser | proj\x07".as_bytes());
        let pane = &super::state(&m)["panes"][0];
        assert_eq!((pane["agent"].as_str(), pane["mode"].as_str(), pane["title"].as_str()), (Some("codex"), Some("ask"), Some("Fix the parser")), "{pane}");
        assert_eq!(pane["model"]["name"], "Codex · ask");
        assert!(crate::hub::models::list(&p).unwrap_err().contains("/model"));
    }

    #[test]
    fn a_working_claudes_turning_title_changes_nothing_a_device_is_told() {
        let m = ma_core::Manager::new(ma_core::config::Config::default());
        let p = pane(&m, b"\x1b]0;\xe2\x97\x90 Fix the passkey login\x07");
        let seen = super::without_ages(&super::state(&m));
        assert_eq!(seen["panes"][0]["title"], "Fix the passkey login");
        for turned in ["\u{25d1} ", "\u{2810} ", "\u{2733} "] {
            p.feed(format!("\x1b]0;{turned}Fix the passkey login\x07").as_bytes());
            assert_eq!(super::without_ages(&super::state(&m)), seen, "{turned:?}");
        }
    }

    /// A panic while the state is built ended the thread that tells the hub, and the window stayed as the hub last saw it.
    #[test]
    fn a_panic_while_the_state_is_built_does_not_end_the_reports() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let m = ma_core::Manager::new(ma_core::config::Config::default());
        let (watched, closed) = (AtomicBool::new(true), AtomicBool::new(false));
        let (mut looks, sent) = (0, std::cell::RefCell::new(vec![]));
        let build = || {
            looks += 1;
            assert!(looks > 1, "the first look panics");
            json!({"n": looks})
        };
        super::report(&m, &watched, &closed, build, |v| {
            sent.borrow_mut().push(v.clone());
            closed.store(true, Ordering::SeqCst);
            true
        });
        assert_eq!(sent.into_inner(), [json!({"t": "state", "state": {"n": 2}})]);
    }

    #[test]
    fn the_line_follows_the_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let m = ma_core::Manager::new(ma_core::config::Config::default());
        let p = pane(&m, &screen(NOTICES[0], "⏺ Bash(cargo test)"));
        let mut records = vec![user("fix the login")];
        let mut now = |hook: &str, more: Vec<Value>| {
            records.extend(more);
            std::fs::write(&path, records.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
            if hook == "Stop" {
                // the recorded screen of a claude at rest: the spinner on the old one would keep the pane busy
                p.feed(b"\x1b[2J\x1b[H");
                p.feed(&std::fs::read(format!("{}/../../fixtures/screens/idle.ansi", env!("CARGO_MANIFEST_DIR"))).unwrap());
            }
            p.on_hook(hook, &json!({"transcript_path": path}));
            // a pane that has just drawn may still be "starting"
            let t = std::time::Instant::now();
            let want = if hook == "Stop" { "idle" } else { "busy" };
            while p.state()["ui"] != want && t.elapsed() < std::time::Duration::from_secs(20) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert_eq!(p.state()["ui"], want);
            line(&m)
        };
        assert_eq!(now("UserPromptSubmit", vec![]), "Working on: fix the login");
        // before claude has answered there is nothing to show as its answer
        assert!(super::status::answer(&path).is_none());
        assert_eq!(now("UserPromptSubmit", vec![said("I found it. Now the **session** check in `auth.rs`.")]), "Now the session check in auth.rs.");
        assert_eq!(now("UserPromptSubmit", vec![call("t1", "Bash", json!({"command": "cargo test -p auth", "description": "Run the auth tests"}))]), "Run the auth tests");
        assert_eq!(now("UserPromptSubmit", vec![result("t1"), call("t2", "Read", json!({"file_path": "/x/src/auth.rs"}))]), "Reading auth.rs");
        assert_eq!(now("UserPromptSubmit", vec![result("t2")]), "Now the session check in auth.rs.");
        let reply = "## Result\n\n- **Fixed** the [login](https://example.com) with key sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n\nMore below.";
        let done = now("Stop", vec![said(reply)]);
        assert!(done.starts_with("Fixed the login with key ") && !done.contains("aaaaaaaa"), "{done}");
        // the answer a device shows on the master's card is its last line
        assert_eq!(super::status::answer(&path).as_deref(), Some("More below."));
        let report = call("r1", "mcp__master__report", json!({"text": "Login fixed, 12 tests pass.\nDetails follow."}));
        assert_eq!(now("Stop", vec![user("report"), report, result("r1"), said("Reported.")]), "Login fixed, 12 tests pass.");
        // a later turn with no report: its own reply, not the old report
        assert_eq!(now("Stop", vec![user("and now?"), said("Nothing else to do.")]), "Nothing else to do.");
    }

    #[test]
    fn a_waiting_pane_says_its_question() {
        let ask = json!({"kind": "permission", "title": "Do you want to proceed?", "body": ["Bash command", "npm run deploy"]});
        assert_eq!(super::status::line(&ask, true, None, &[], ""), "npm run deploy");
        assert_eq!(super::status::line(&json!({"kind": "dialog", "title": "Merge now?", "body": []}), true, None, &[], ""), "Merge now?");
    }

    #[test]
    fn a_question_with_characters_nobody_sees_is_blind() {
        let ask = |body: &str, whole| ma_core::detect::Ask { id: "1".into(), kind: ma_proto::Ui::Permission, title: "Do you want to proceed?".into(), body: vec![body.into()], options: vec![], whole, exact: false, form: None };
        assert_eq!(super::blind(&ask("echo ok", true)), None);
        assert_eq!(super::blind(&ask("echo ok", false)), Some("cut"));
        assert_eq!(super::blind(&ask("rm \u{202e}txt.exe", true)), Some("unseen"));
        assert_eq!(super::blind(&ask("-----BEGIN PRIVATE KEY-----", true)), Some("redacted"));
    }

    #[test]
    fn the_trust_and_countdown_questions_can_be_approved_from_a_device() {
        for name in ["trust_repository", "bash_countdown"] {
            let rows: Vec<String> = std::fs::read_to_string(format!("{}/../../fixtures/asks/{name}.txt", env!("CARGO_MANIFEST_DIR"))).unwrap().lines().map(String::from).collect();
            let a = ma_core::detect::ask(&rows, &Default::default()).expect(name);
            assert_eq!(super::blind(&a), None, "{name}: shown whole, nothing hidden");
        }
    }

    #[test]
    fn a_device_gets_the_questions_lines_without_the_box_and_the_shared_indentation() {
        let screen: Vec<String> = ["", "│ Bash command", "│", "│   ls -a | wc -l        │", "│   | sort", ""].map(String::from).into();
        assert_eq!(super::body_lines(&screen), ["Bash command", "", "  ls -a | wc -l", "  | sort"]);
        assert!(super::body_lines(&[]).is_empty());
    }
}
