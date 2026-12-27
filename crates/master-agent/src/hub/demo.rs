//! `hub demo`: the real hub, on a folder and a socket of its own, with three made-up windows behind it (the data of the app's mockups), for
//! developing an app without a Mac full of agents. The code stays good after use. Every request answers as a window would:
//! - `schema-migrate`: the first answer is refused as "the question changed" (another command takes its place), the next one is accepted;
//! - an accepted answer sets the worker to work, and it asks again 10 seconds later;
//! - `send` adds the message and a reply to the chat.
use super::{ops, push, server, unlock, Paths};
use crate::remote;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MIN: u64 = 60_000;

struct Window {
    id: &'static str,
    name: &'static str,
    /// pane objects as a window says them
    panes: Vec<Value>,
    items: Value,
    done: Value,
    /// answers refused so far, to show the "changed" case once
    refused: bool,
}

fn pane(n: u64, name: &str, ui: &str, since_ms: u64, line: &str) -> Value {
    let role = if n == 1 { "master" } else { "worker" };
    json!({"pane": n, "name": name, "role": role, "proc": "alive", "ui": ui, "since_ms": since_ms, "ended_ms": null, "exit_status": null,
           "line": line, "title": name, "draft": false, "held": false, "chat": true, "ask": null,
           "model": {"id": "claude-sonnet-5-6", "name": "Sonnet 5.6", "effort": "high"}})
}

/// The models the sample account offers.
fn models() -> Value {
    let efforts = ["low", "medium", "high", "xhigh", "max"];
    let model = |value: &str, id: &str, name: &str, desc: &str| json!({"value": value, "id": id, "name": name, "desc": desc, "efforts": efforts, "more": false});
    json!([
        model("opus", "claude-opus-5-6", "Opus 5.6", "For complex work and everyday tasks"),
        model("sonnet", "claude-sonnet-5-6", "Sonnet 5.6", "Most efficient for simpler tasks"),
        model("haiku", "claude-haiku-5-5", "Haiku 5.5", "Fastest for quick answers"),
    ])
}

/// Made-up plan limits: two accounts, and one window whose account has none.
fn usage(window: &str) -> Value {
    let (email, plan, session, weekly) = match window {
        "shop" => ("alex@example.com", "pro", 86, 14),
        "docs" => ("team@example.com", "max", 23, 41),
        _ => return json!({"ok": false, "code": "no_limits", "error": "claude reported no plan limits for this account. An API key or a cloud provider has none; else try again."}),
    };
    let limit = |kind: &str, group: &str, percent: u64, ms: u64| {
        json!({"kind": kind, "group": group, "percent": percent, "resets_at": remote::unix_ms() + ms, "model": null, "severity": if percent >= 80 { "warning" } else { "normal" }})
    };
    json!({"ok": true, "age_ms": 0, "usage": {"account": {"email": email, "plan": plan, "org": null, "folder": ""},
        "limits": [limit("session", "session", session, 85 * MIN), limit("weekly_all", "weekly", weekly, 2 * 24 * 60 * MIN)]}})
}

fn permission(id: &str, body: &[&str], second: &str) -> Value {
    json!({"id": id, "kind": "permission", "title": "Do you want to proceed?", "body": body, "options": [
        {"n": 1, "text": "Yes", "cursor": true},
        {"n": 2, "text": second, "cursor": false},
        {"n": 3, "text": "No, and tell Claude what to do differently", "cursor": false}]})
}

fn ask_of(window: &str, pane: u64) -> Option<Value> {
    Some(match (window, pane) {
        ("shop", 2) => permission("demo-publish", &["Bash command", "npm run build && firebase deploy --only hosting", "Deploy the web build to hosting"], "Yes, and don't ask again for firebase deploy in this folder"),
        ("shop", 3) => permission("demo-migrate", &["Edit file", "db/migrations/0042_orders.sql", "+ALTER TABLE orders ADD COLUMN paid_at timestamptz;"], "Yes, and don't ask again this session"),
        _ => return None,
    })
}

fn asking(mut p: Value, window: &str) -> Value {
    if let Some(a) = ask_of(window, p["pane"].as_u64().unwrap_or(0)) {
        p["line"] = a["body"][1].clone();
        p["ui"] = "permission".into();
        p["ask"] = a;
    }
    p
}

fn item(id: &str, kind: &str, text: &str, due: &str) -> Value {
    json!({"id": id, "kind": kind, "text": text, "session": "", "worker": "", "since": "2026-12-22", "due": due})
}

/// A master's pane with the last line of its latest answer.
fn answered(mut p: Value, said: &str) -> Value {
    p["said"] = said.into();
    p
}

fn windows() -> Vec<Window> {
    vec![
        Window {
            id: "shop",
            name: "shop-app",
            panes: vec![
                answered(pane(1, "master", "busy", MIN, "Đang chờ 2 worker trả kết quả rồi mới gộp"), "Trả lời 2 worker đang chờ, phần còn lại tự chạy tiếp."),
                asking(pane(2, "publish-build", "idle", 2 * MIN, ""), "shop"),
                asking(pane(3, "schema-migrate", "idle", 6 * MIN, ""), "shop"),
                pane(4, "checkout-tests", "busy", 1000, "Sửa làm tròn tiền trong cart.rs"),
                pane(5, "price-api", "busy", 18_000, "Running cargo test -p price"),
                pane(6, "copy-review", "idle", 23 * MIN, "Xong: 12 chuỗi đã rà, 3 chuỗi cần chốt"),
            ],
            items: json!([item("i1", "ask", "Chốt giá ship cho đơn dưới 200k", "2026-12-23"), item("i2", "wait", "Khoá API bản đồ từ đối tác", "2026-12-24"), item("i3", "later", "Đổi icon màn hình trống", "")]),
            done: json!([{"name": "icon-export", "summary": "Exported 24 icons", "ended_ms": remote::unix_ms() - 60 * MIN, "how": "stopped", "status": null}]),
            refused: false,
        },
        Window {
            id: "docs",
            name: "docs-site",
            panes: vec![answered(pane(1, "master", "busy", MIN, "Chờ 3 worker"), "Đã giao 3 việc, đang chờ báo cáo."), pane(2, "api-pages", "busy", MIN, "Viết trang API"), pane(3, "search", "busy", 2 * MIN, "Đánh chỉ mục tìm kiếm"), pane(4, "screenshots", "busy", 4 * MIN, "Chụp lại ảnh")],
            items: json!([item("i4", "wait", "Ảnh chụp màn hình bản mới", "2026-12-26")]),
            done: json!([]),
            refused: false,
        },
        Window {
            id: "levels",
            name: "game-levels",
            panes: vec![answered(pane(1, "master", "idle", 14 * MIN, "Xong việc của hôm nay"), "Xong việc của hôm nay: 4 màn mới, độ khó đã chỉnh."), pane(2, "level-editor", "idle", 14 * MIN, "Đã thêm 4 màn"), pane(3, "balance", "idle", 31 * MIN, "Đã chỉnh độ khó")],
            items: json!([]),
            done: json!([]),
            refused: false,
        },
    ]
}

/// A chat as Claude Code writes it, so the items a device gets are the real reader's.
fn transcript(name: &str) -> String {
    let user = |t: &str| json!({"type": "user", "message": {"content": t}});
    let said = |t: &str, stop: &str| json!({"type": "assistant", "message": {"stop_reason": stop, "content": [{"type": "text", "text": t}]}});
    let call = |id: &str, tool: &str, input: Value| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]}});
    let result = |id: &str, out: &str| json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": out}]}});
    let lines = match name {
        "publish-build" => vec![
            user("Build bản web rồi đưa lên hosting"),
            said("Bản build sạch, 0 cảnh báo. Bước cuối là đưa lên hosting.", "tool_use"),
            call("t1", "Bash", json!({"command": "npm run build"})),
            result("t1", "built in 12s, 0 warnings"),
        ],
        "checkout-tests" => vec![
            user("Test giỏ hàng đang đỏ ở bước tính thuế, sửa giúp anh nhé"),
            said("Lỗi nằm ở phép làm tròn: `sum` bị đổi sang `f32` rồi mới nhân thuế, nên đơn trên 16 triệu lệch **1 đồng**.", "tool_use"),
            call("t1", "Read", json!({"file_path": "/Users/me/shop-app/src/cart.rs"})),
            result("t1", "fn total(lines: &[u64]) -> u64 {"),
            call("t2", "Edit", json!({"file_path": "/Users/me/shop-app/src/cart.rs", "old_string": "let sum = lines.iter().sum();\nsum as f32 * 1.08\n}", "new_string": "let sum = lines.iter().sum();\n// VND has no minor unit\n(sum * 108 + 50) / 100\n}"})),
            result("t2", "The file src/cart.rs has been updated."),
            said("Đã chuyển sang số nguyên. Đang chạy lại 48 test thanh toán.", "tool_use"),
            call("t3", "TodoWrite", json!({"todos": [{"content": "Tái hiện lỗi làm tròn", "status": "completed"}, {"content": "Sửa cart.rs", "status": "completed"}, {"content": "Chạy lại toàn bộ test thanh toán", "status": "in_progress"}, {"content": "Báo kết quả cho master", "status": "pending"}]})),
        ],
        other => vec![user("Tiến độ thế nào?"), said(&format!("{other}: đang làm, sẽ báo khi xong."), "end_turn")],
    };
    lines.iter().map(|l| format!("{l}\n")).collect()
}

fn append(path: &Path, record: Value) {
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(path) {
        let _ = writeln!(f, "{record}");
    }
}

impl Window {
    fn state(&self) -> Value {
        json!({"at": remote::unix_ms(), "master_pane": 1, "panes": self.panes, "focus": self.name, "items": self.items, "done": self.done})
    }
    fn pane(&mut self, n: u64) -> Option<&mut Value> {
        self.panes.iter_mut().find(|p| p["pane"] == n)
    }
    fn set(&mut self, n: u64, ui: &str, line: &str, ask: Value) {
        if let Some(p) = self.pane(n) {
            (p["ui"], p["line"], p["ask"], p["since_ms"]) = (ui.into(), line.into(), ask, 0.into());
        }
    }

    /// A request, and what happens to the window a while later.
    fn handle(&mut self, dir: &Path, req: &Value) -> (Value, Option<(Duration, u64)>) {
        let n = req["pane"].as_u64().unwrap_or(0);
        let Some(p) = self.pane(n).map(|p| p.clone()) else { return (json!({"ok": false, "code": "no_pane", "error": "no such pane"}), None) };
        let path = dir.join(format!("{}-{n}.jsonl", self.id));
        if !path.exists() {
            let _ = std::fs::write(&path, transcript(p["name"].as_str().unwrap_or("?")));
        }
        let no = |code: &str, error: &str| (json!({"ok": false, "code": code, "error": error}), None);
        let ok = json!({"ok": true});
        match req["op"].as_str().unwrap_or("") {
            "feed" => {
                let after = req["after"].as_u64();
                let older = req["before"].as_u64();
                let feed = match older {
                    Some(b) => remote::feed::read_older(&path, b, None),
                    None => remote::feed::read_with(&path, after, None),
                };
                match feed {
                    Some(f) => (json!({"ok": true, "items": f.items, "offset": f.offset, "reset": f.reset || (after.is_none() && older.is_none()), "older": older.is_some(), "more": f.more, "start": f.start}), None),
                    None => (json!({"ok": true, "none": true}), None),
                }
            }
            "screen" => (json!({"ok": true, "rows": ["$ cargo test -p price", "running 48 tests", p["line"].clone()]}), None),
            "commands" => (json!({"ok": true, "items": [{"n": "compact", "d": "Summarise the conversation so far", "k": "builtin"}, {"n": "clear", "d": "Start a new conversation", "k": "builtin"}]}), None),
            "models" => (json!({"ok": true, "models": models()}), None),
            "usage" => (usage(self.id), None),
            "model" => {
                let list = models();
                let Some(m) = list.as_array().into_iter().flatten().find(|m| m["value"] == req["value"]) else { return no("bad_request", "no such model") };
                let now = json!({"id": m["id"], "name": m["name"], "effort": req["effort"].as_str().unwrap_or("high")});
                if let Some(pane) = self.pane(n) {
                    pane["model"] = now.clone();
                }
                (json!({"ok": true, "model": now}), None)
            }
            "send" => {
                if p["ask"].is_object() {
                    return no("dialog", "permission");
                }
                if p["ui"] == "busy" && req["queue"] != true {
                    return no("busy", "the pane is working");
                }
                let text = req["text"].as_str().unwrap_or("");
                append(&path, json!({"type": "user", "message": {"content": text}}));
                append(&path, json!({"type": "assistant", "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": "Đã nhận."}]}}));
                self.set(n, "busy", text, Value::Null);
                (json!({"ok": true, "result": {"delivered": true}, "images": req["images"].as_array().map_or(0, Vec::len)}), Some((Duration::from_secs(3), n)))
            }
            "keys" => {
                if p["ask"].is_object() && req["ask"] != p["ask"]["id"] {
                    return no("dialog", "the question changed: look again before answering");
                }
                if req["keys"].as_array().into_iter().flatten().any(|k| !ops::KEYS.iter().any(|a| k == a)) {
                    return no("bad_request", "unknown key");
                }
                (ok, None)
            }
            "answer" => {
                let id = p["ask"]["id"].clone();
                let choice = req["choice"].as_u64().unwrap_or(u64::MAX);
                if id.is_null() || req["ask"] != id || choice >= 3 {
                    return no("dialog", "the question changed: look again before answering");
                }
                if self.id == "shop" && n == 3 && !self.refused {
                    self.refused = true;
                    let other = permission("demo-migrate-2", &["Edit file", "db/migrations/0042_orders.sql", "+DROP TABLE orders_old;"], "Yes, and don't ask again this session");
                    self.set(n, "permission", "db/migrations/0042_orders.sql", other);
                    return no("dialog", "the question changed: look again before answering");
                }
                let line = if choice == 2 { "Waiting for what to do instead" } else { "Working" };
                self.set(n, if choice == 2 { "idle" } else { "busy" }, line, Value::Null);
                (ok, Some((Duration::from_secs(10), n)))
            }
            _ => no("unknown_op", "unknown request"),
        }
    }

    /// The while is over: a question comes back, a turn ends.
    fn later(&mut self, n: u64) {
        match ask_of(self.id, n) {
            Some(a) => {
                let line = a["body"][1].as_str().unwrap_or("").to_string();
                self.set(n, "permission", &line, a)
            }
            None => self.set(n, "idle", "Xong", Value::Null),
        }
    }
}

/// The demo never touches the real screen: a made-up one, locked, whose password is `demo`, locked again half a minute after it opens.
fn demo_screen(dir: &Path) -> Result<Arc<dyn unlock::Screen>> {
    let at = dir.join("screen");
    std::fs::create_dir_all(&at)?;
    std::fs::write(at.join("password"), "demo")?;
    std::fs::write(at.join("state"), "locked")?;
    let state = at.join("state");
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        if std::fs::read_to_string(&state).is_ok_and(|s| s == "unlocked") {
            std::thread::sleep(Duration::from_secs(30));
            let _ = std::fs::write(&state, "locked");
        }
    });
    Ok(Arc::new(unlock::Fake { dir: at }))
}

/// One made-up window on the hub's socket until the hub is gone.
fn window(sock: PathBuf, dir: PathBuf, mut w: Window) {
    let Ok(s) = UnixStream::connect(sock) else { return };
    let Ok(read) = s.try_clone() else { return };
    let out = Arc::new(Mutex::new(s));
    let say = |v: Value| writeln!(out.lock().unwrap(), "{v}").is_ok();
    let path = format!("/Users/me/Projects/{}", w.name);
    say(json!({"t": "source", "link": server::LINK, "id": w.id, "kind": "window", "name": w.name, "path": path}));
    say(json!({"t": "state", "state": w.state()}));
    let (tx, rx) = crossbeam_channel::unbounded::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(read).lines().map_while(Result::ok) {
            if serde_json::from_str(&line).is_ok_and(|v| tx.send(v).is_err()) {
                break;
            }
        }
    });
    let mut due: Vec<(Instant, u64)> = vec![];
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(v) if v["t"] == "req" => {
                let (res, later) = w.handle(&dir, &v["req"]);
                due.extend(later.map(|(d, n)| (Instant::now() + d, n)));
                let changed = matches!(v["req"]["op"].as_str(), Some("send" | "answer" | "model"));
                if !say(json!({"t": "res", "rid": v["rid"], "res": res})) || (changed && !say(json!({"t": "state", "state": w.state()}))) {
                    return;
                }
            }
            Ok(_) => {}
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(_) => return,
        }
        let now = Instant::now();
        let ripe: Vec<u64> = due.iter().filter(|d| d.0 <= now).map(|d| d.1).collect();
        due.retain(|d| d.0 > now);
        for n in ripe {
            w.later(n);
            if !say(json!({"t": "state", "state": w.state()})) {
                return;
            }
        }
    }
}

pub fn run(listen: SocketAddr) -> Result<()> {
    unsafe {
        libc::signal(libc::SIGTERM, crate::on_term as *const () as usize);
        libc::signal(libc::SIGINT, crate::on_term as *const () as usize);
    }
    // a short path of its own: a unix socket's name is at most ~100 bytes
    let dir = PathBuf::from(format!("/tmp/ma-hub-demo-{}", std::process::id()));
    let paths = Paths { dir: dir.join("hub"), sock: dir.join("hub.sock") };
    ma_core::server::bind(&paths.sock).and_then(|_| std::fs::remove_file(&paths.sock)).context("cannot use the demo folder")?;
    let opts = server::Options { dir: paths.dir.clone(), sock: paths.sock.clone(), listen: Some(listen), web_listen: None, pair_ttl: Duration::from_secs(365 * 24 * 3600), wait: None, reusable_code: true, name: Some("Demo Mac".into()), screen: demo_screen(&dir)? };
    let push = push::configured(&Paths::from_env().dir);
    let hub = std::thread::spawn(move || server::run(opts, push, &|| crate::STOP.load(Ordering::SeqCst)));
    let t = Instant::now();
    while UnixStream::connect(&paths.sock).is_err() {
        if hub.is_finished() || t.elapsed() > Duration::from_secs(5) {
            anyhow::bail!("the demo hub did not start");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    for w in windows() {
        let (sock, dir) = (paths.sock.clone(), dir.clone());
        std::thread::spawn(move || window(sock, dir, w));
    }
    let s = UnixStream::connect(&paths.sock)?;
    let v = super::admin(s, json!({"t": "admin", "cmd": "pair", "mode": "control"}))?;
    super::admin(UnixStream::connect(&paths.sock)?, json!({"t": "admin", "cmd": "unlock", "on": true}))?;
    let url = v["pairing"]["url"].as_str().with_context(|| format!("not listening on {listen}: {}", v["error"]))?;
    println!("{}", remote::qr_ansi(&remote::qr_modules(url)));
    println!("Demo hub: sample data, the code stays good. Ctrl-C ends it.\n{url}");
    std::io::stdout().flush()?;
    let _ = hub.join();
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
