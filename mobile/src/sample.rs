//! The sample data: three made-up Macs inside the app that answer like a hub, so every screen and action can be seen without one. The
//! same shape of data as `master-agent hub demo` and the app's mockups. Nothing leaves the phone.
use base64::Engine as _;
use serde_json::{json, Value};

const MIN: u64 = 60_000;

/// What the demo QR says. The app's own scanner opens the sample data for it: no Mac, no network, no key, and it never expires.
pub const DEMO_URL: &str = "masteragent://demo";

/// The Macs: (key, name, mode, offline).
pub const MACS: [(&str, &str, &str, bool); 3] = [("sample-mbp", "MacBook Pro", "control", false), ("sample-mini", "Mac mini", "control", false), ("sample-studio", "Mac Studio", "view", true)];

struct Window {
    mac: &'static str,
    id: &'static str,
    name: &'static str,
    panes: Vec<Value>,
    items: Value,
    done: Value,
    feeds: Vec<(u64, Vec<Value>)>,
}

pub struct Sample {
    windows: Vec<Window>,
    /// the first answer to schema-migrate is refused, as when the question changed under the finger
    refused: bool,
    /// the files "sent": their id, name and size
    uploads: Vec<(String, String, u64)>,
}

/// What a request did: the reply, whether the window changed, and a pane that moves on later.
pub struct Done {
    pub reply: Value,
    pub changed: Option<Value>,
    pub later: Option<(u64, String, u64)>,
}

fn pane(n: u64, name: &str, ui: &str, since_ms: u64, line: &str) -> Value {
    let model = if n == 1 { json!({"id": "claude-opus-5-6", "name": "Opus 5.6", "effort": "high"}) } else { json!({"id": "claude-sonnet-5-6", "name": "Sonnet 5.6", "effort": "high"}) };
    json!({"pane": n, "name": name, "role": if n == 1 { "master" } else { "worker" }, "proc": "alive", "ui": ui, "since_ms": since_ms,
           "line": line, "title": name, "chat": true, "ask": null, "model": model})
}

/// The made-up model list of the demo, as a Mac would send it.
fn models() -> Vec<Value> {
    let all = json!(["low", "medium", "high", "xhigh", "max"]);
    [
        ("opus", "claude-opus-5-6", "Opus 5.6", "For complex work and everyday tasks", true, false),
        ("sonnet", "claude-sonnet-5-6", "Sonnet 5.6", "Most efficient for simpler tasks", true, false),
        ("fable", "claude-fable-5-2", "Fable 5.2", "For your toughest challenges", true, false),
        ("haiku", "claude-haiku-5-5", "Haiku 5.5", "Fastest for quick answers", true, false),
        ("claude-haiku-4-5", "claude-haiku-4-5", "Haiku 4.5", "Fastest for quick answers", false, true),
    ]
    .into_iter()
    .map(|(value, id, name, desc, effort, more)| json!({"value": value, "id": id, "name": name, "desc": desc, "efforts": if effort { all.clone() } else { json!([]) }, "more": more}))
    .collect()
}

fn permission(id: &str, body: &[&str], second: &str) -> Value {
    json!({"id": id, "kind": "permission", "title": "Do you want to proceed?", "body": body, "options": [
        {"n": 1, "text": "Yes", "cursor": true},
        {"n": 2, "text": second, "cursor": false},
        {"n": 3, "text": "No, and tell Claude what to do differently", "cursor": false}]})
}

fn ask_of(window: &str, pane: u64) -> Option<Value> {
    Some(match (window, pane) {
        ("shop", 2) => permission("sample-publish", &["Bash command", "Deploy the web build to hosting", "npm run build && firebase deploy --only hosting"], "Yes, and don't ask again for firebase deploy in this folder"),
        ("shop", 3) => permission("sample-migrate", &["Edit file", "db/migrations/0042_orders.sql", "+ALTER TABLE orders ADD COLUMN paid_at timestamptz;"], "Yes, and don't ask again this session"),
        ("api", 1) => json!({"id": "sample-merge", "kind": "dialog", "title": "Merge PR #218 now or wait for QA?", "body": ["The master asks", "PR #218 passed review. QA is running, about 20 minutes left."], "options": [
            {"n": 1, "text": "Merge now", "cursor": true}, {"n": 2, "text": "Wait for QA", "cursor": false}]}),
        _ => return None,
    })
}

/// A master's pane with the last line of its latest answer.
fn answered(mut p: Value, said: &str) -> Value {
    p["said"] = said.into();
    p
}

fn asking(mut p: Value, window: &str) -> Value {
    if let Some(a) = ask_of(window, p["pane"].as_u64().unwrap_or(0)) {
        p["line"] = if a["kind"] == "permission" { a["body"][1].clone() } else { a["title"].clone() };
        p["ui"] = if a["kind"] == "permission" { "permission".into() } else { "dialog".into() };
        p["ask"] = a;
    }
    p
}

fn item(id: &str, kind: &str, text: &str, due: &str) -> Value {
    json!({"id": id, "kind": kind, "text": text, "since": "", "due": due})
}

fn user(text: &str) -> Value {
    json!({"k": "user", "text": text})
}
fn said(text: &str) -> Value {
    json!({"k": "assistant", "text": text})
}
fn tool(id: &str, name: &str, cat: &str, target: &str, input: &str) -> Value {
    json!({"k": "tool", "id": id, "name": name, "cat": cat, "target": target, "input": input})
}
fn result(id: &str, text: &str) -> Value {
    json!({"k": "result", "id": id, "text": text, "err": false})
}

/// The picture of the sample: a drawn checkout page.
fn shot() -> Value {
    json!({"t": "image/jpeg", "d": base64::engine::general_purpose::STANDARD.encode(include_bytes!("sample-shot.jpg"))})
}

fn chat(window: &str, pane: u64, name: &str) -> Vec<Value> {
    match (window, pane) {
        ("shop", 2) => vec![
            user("Build the web app and put it on hosting"),
            said("The build is clean, 0 warnings. The last step is the deploy to hosting."),
            tool("t1", "Bash", "run", "npm run build", "npm run build"),
            result("t1", "built in 12s, 0 warnings"),
            tool("t2", "mcp__browser__screenshot", "other", "checkout page", "checkout page"),
            json!({"k": "result", "id": "t2", "text": "Screenshot taken", "err": false, "pics": [shot()]}),
        ],
        ("shop", 4) => vec![
            user("The cart test fails at the tax step. Can you fix it?"),
            said("It is the rounding: `sum` is cast to `f32` before the tax is applied, so orders above 16 million are off by **1 dong**."),
            tool("r1", "Read", "read", "cart.rs", "src/cart.rs"),
            result("r1", "fn total(lines: &[u64]) -> u64 {"),
            tool("r2", "Read", "read", "tax.rs", "src/tax.rs"),
            result("r2", "pub const VAT: u64 = 8;"),
            tool("b1", "Bash", "run", "cargo test -p price", "cargo test -p price"),
            result("b1", "1 failed"),
            tool("b2", "Bash", "run", "git diff --stat", "git diff --stat"),
            result("b2", ""),
            tool("b3", "Bash", "run", "rg f32 src", "rg f32 src"),
            result("b3", "src/cart.rs:42: sum as f32 * 1.08"),
            json!({"k": "tool", "id": "e1", "name": "Edit", "cat": "edit", "target": "cart.rs", "input": "src/cart.rs", "diff": {"path": "src/cart.rs", "add": 2, "del": 1, "rows": [
                [" ", 41, "let sum = lines.iter().sum();"], ["-", 42, "sum as f32 * 1.08"], ["+", 42, "// VND has no minor unit"], ["+", 43, "(sum * 108 + 50) / 100"], [" ", 44, "}"]]}}),
            result("e1", "The file src/cart.rs has been updated."),
            said("Switched to integers. Running the 48 checkout tests again."),
            json!({"k": "tool", "id": "p1", "name": "TodoWrite", "cat": "todo", "todos": [{"text": "Reproduce the rounding bug", "status": "completed"}, {"text": "Fix cart.rs", "status": "completed"},
                {"text": "Run all checkout tests again", "status": "in_progress"}, {"text": "Report back to the master", "status": "pending"}]}),
        ],
        ("shop", 1) => vec![
            user("Where does each worker stand?"),
            said("Here is where they stand:\n\n| Worker | State | What it is doing | Tests |\n|---|:---:|---|---:|\n| `checkout-tests` | **busy** | Fixing the rounding in `cart.rs` before the tax step | 47/48 |\n| `publish-build` | waiting | Ready to deploy the web build, needs your yes | 112/112 |\n| `schema-migrate` | waiting | Editing `0042_orders.sql` | 9/9 |\n| `price-api` | **busy** | Running `cargo test -p price` | — |\n\nTwo wait for you; the rest goes on by itself."),
        ],
        ("api", 1) => vec![user("Merge every reviewed PR in this round"), {
            // an answer that names a file: the Mac sends its picture along, with the path as written
            let mut linked = shot();
            linked["p"] = "qa/checkout-preview.png".into();
            json!({"k": "assistant", "text": "PR #218 passed review but QA is not done. The page as it looks now: [checkout-preview.png](qa/checkout-preview.png), details in [notes.md](qa/notes.md). Asking to be sure.", "pics": [linked]})
        }],
        _ => vec![user("How is it going?"), said(&format!("{name}: working on it, I will report when it is done."))],
    }
}

fn keyed(mut entries: Vec<Value>, from: usize) -> Vec<Value> {
    for (n, e) in entries.iter_mut().enumerate() {
        e["o"] = (from + n).into();
        e["i"] = 0.into();
    }
    entries
}

impl Window {
    fn new(mac: &'static str, id: &'static str, name: &'static str, panes: Vec<Value>, items: Value, done: Value) -> Window {
        let feeds = panes.iter().map(|p| (p["pane"].as_u64().unwrap(), keyed(chat(id, p["pane"].as_u64().unwrap(), p["name"].as_str().unwrap()), 0))).collect();
        Window { mac, id, name, panes: panes.into_iter().map(|p| asking(p, id)).collect(), items, done, feeds }
    }
    fn state(&self, now: u64) -> Value {
        // one folder deeper than a card is wide, to show how it is cut
        let path = match self.id {
            "docs" => "~/Projects/open-source/documentation-platform.worktrees/api-reference-redesign/docs-site".to_string(),
            _ => format!("~/Projects/{}", self.name),
        };
        json!({"id": self.id, "kind": "window", "name": self.name, "path": path, "at": now, "master_pane": 1,
               "panes": self.panes, "items": self.items, "done": self.done, "files": {"max": 100u64 << 20, "relay_max": 50u64 << 20}})
    }
    fn pane(&mut self, n: u64) -> Option<&mut Value> {
        self.panes.iter_mut().find(|p| p["pane"] == n)
    }
    fn set(&mut self, n: u64, ui: &str, line: &str, ask: Value) {
        if let Some(p) = self.pane(n) {
            (p["ui"], p["line"], p["ask"], p["since_ms"]) = (ui.into(), line.into(), ask, 0.into());
        }
    }
    fn append(&mut self, n: u64, entry: Value) {
        if let Some((_, f)) = self.feeds.iter_mut().find(|(p, _)| *p == n) {
            let mut e = entry;
            e["o"] = f.len().into();
            e["i"] = 0.into();
            f.push(e.clone());
            // the card of the window shows the master's latest answer
            if e["k"] == "assistant" && n == 1 {
                if let Some(p) = self.pane(n) {
                    p["said"] = e["text"].clone();
                }
            }
        }
    }
}

impl Default for Sample {
    fn default() -> Self {
        Self::new()
    }
}

impl Sample {
    pub fn new() -> Sample {
        let shop = Window::new(
            "sample-mbp",
            "shop",
            "shop-app",
            vec![
                answered(pane(1, "Master", "busy", MIN, "Waiting for 2 workers before merging"), "Two wait for you; the rest goes on by itself."),
                pane(2, "publish-build", "idle", 2 * MIN, ""),
                pane(3, "schema-migrate", "idle", 6 * MIN, ""),
                pane(4, "checkout-tests", "busy", 1000, "Fixing money rounding in cart.rs"),
                pane(5, "price-api", "busy", 18_000, "Running cargo test -p price"),
                pane(6, "copy-review", "idle", 23 * MIN, "Done: 12 strings reviewed, 3 need a decision"),
            ],
            json!([item("i1", "ask", "Decide the shipping fee for small orders: orders under 200k now ship for 30k, the courier asks 36k from January. Keep the price and take the loss, raise it to 35k, or make shipping free above 200k? Finance needs the answer before the checkout page is translated.", "today"), item("i2", "wait", "Map API key from the partner", "tomorrow"), item("i3", "later", "New icon for the empty screen", "")]),
            json!([{"name": "icon-export", "summary": "Exported 24 icons", "how": "stopped"}]),
        );
        let docs = Window::new(
            "sample-mbp",
            "docs",
            "docs-site",
            vec![answered(pane(1, "Master", "busy", MIN, "Waiting for 3 workers"), "Three workers are on the docs: API pages, search and screenshots. I will merge when all three report."), pane(2, "api-pages", "busy", MIN, "Writing the API pages"), pane(3, "search", "busy", 2 * MIN, "Building the search index"), pane(4, "screenshots", "busy", 4 * MIN, "Retaking screenshots")],
            json!([item("i4", "wait", "Screenshots of the new build", "26 Dec")]),
            json!([]),
        );
        let levels = Window::new(
            "sample-mbp",
            "levels",
            "game-levels",
            vec![answered(pane(1, "Master", "idle", 14 * MIN, "Done for today"), "Done for today: 4 new levels are in and the difficulty is tuned."), pane(2, "level-editor", "idle", 14 * MIN, "Added 4 levels"), pane(3, "balance", "idle", 31 * MIN, "Tuned the difficulty")],
            json!([]),
            json!([]),
        );
        let api = Window::new(
            "sample-mini",
            "api",
            "api-v2",
            vec![answered(pane(1, "Master", "idle", 11 * MIN, ""), "PR #218 passed review but QA is not done. Asking to be sure."), pane(2, "rate-limit", "busy", 2 * MIN, "Writing tests for the 429 limit"), pane(3, "migrate-ci", "busy", 5 * MIN, "Running CI on the release branch"), pane(4, "changelog", "idle", 40 * MIN, "Changelog written")],
            json!([item("i5", "ask", "Merge PR #218 now or wait for QA?", "today"), item("i6", "wait", "CI of the release branch", "today")]),
            json!([]),
        );
        let infra = Window::new("sample-studio", "infra", "infra", vec![pane(1, "Master", "idle", 120 * MIN, "Last known: 2 workers idle"), pane(2, "dns", "idle", 130 * MIN, "Records updated"), pane(3, "backup", "idle", 140 * MIN, "Backup verified")], json!([]), json!([]));
        Sample { windows: vec![shop, docs, levels, api, infra], refused: false, uploads: Vec::new() }
    }

    /// The windows of a Mac, as `master` events carry them.
    pub fn masters(&self, mac: &str, now: u64) -> Vec<Value> {
        self.windows.iter().filter(|w| w.mac == mac).map(|w| w.state(now)).collect()
    }

    pub fn request(&mut self, mac: &str, req: &Value, now: u64) -> Done {
        let op = req["op"].as_str().unwrap_or("");
        let rid = req["rid"].clone();
        let done = |mut reply: Value, changed: Option<Value>, later: Option<(u64, String, u64)>| {
            reply["ev"] = "reply".into();
            reply["rid"] = rid.clone();
            if reply["ok"].is_null() {
                reply["ok"] = true.into();
            }
            Done { reply, changed, later }
        };
        let no = |code: &str, error: &str| done(json!({"ok": false, "code": code, "error": error}), None, None);
        let n = req["pane"].as_u64().unwrap_or(0);
        let wanted = req["master"].as_str().unwrap_or("");
        let Some(w) = self.windows.iter_mut().find(|w| w.mac == mac && w.id == wanted) else {
            return match op {
                "push_register" | "rename" | "logout" | "view_only" => done(json!({}), None, None),
                _ => no("gone", "no such window"),
            };
        };
        let Some(p) = w.pane(n).map(|p| p.clone()) else { return no("no_pane", "no such pane") };
        match op {
            "feed" => {
                let feed = w.feeds.iter().find(|(x, _)| *x == n).map(|(_, f)| f.clone()).unwrap_or_default();
                let after = req["after"].as_u64();
                let items: Vec<Value> = feed.iter().filter(|e| after.is_none_or(|a| e["o"].as_u64() >= Some(a))).cloned().collect();
                done(json!({"items": items, "offset": feed.len(), "reset": after.is_none(), "more": false, "start": 0}), None, None)
            }
            "screen" => done(json!({"rows": ["$ cargo test -p price", "running 48 tests", p["line"].clone()]}), None, None),
            "commands" => done(json!({"items": commands()}), None, None),
            "models" => done(json!({"models": models()}), None, None),
            "usage" => done(usage(w.id, now), None, None),
            "model" => {
                let Some(m) = models().into_iter().find(|m| m["value"] == req["value"]) else { return no("bad_request", "no such model") };
                let mut chosen = json!({"id": m["id"], "name": m["name"]});
                if req["effort"].is_string() {
                    chosen["effort"] = req["effort"].clone();
                }
                if let Some(p) = w.pane(n) {
                    p["model"] = chosen.clone();
                }
                let changed = w.state(now);
                done(json!({"model": chosen}), Some(changed), None)
            }
            // the sample keeps no bytes: a file is there at once
            "upload" => {
                let id = req["upload"].as_str().map_or_else(|| format!("{:032x}", self.uploads.len() + 1), String::from);
                if req["upload"].is_null() {
                    self.uploads.push((id.clone(), req["name"].as_str().unwrap_or("file").to_string(), req["size"].as_u64().unwrap_or(0)));
                }
                let got = req["d"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()).map_or(0, |d| d.len() as u64);
                done(json!({"upload": id, "have": req["at"].as_u64().unwrap_or(0) + got}), None, None)
            }
            "file" => {
                let bytes = b"Demo file: on a real Mac, this is the file itself.";
                let mut answer = json!({"at": 0, "size": bytes.len(), "d": base64::engine::general_purpose::STANDARD.encode(bytes)});
                // a tapped path is answered with what the file is, too
                if let Some(path) = req["path"].as_str() {
                    (answer["id"], answer["n"], answer["k"]) = ("de30".into(), path.rsplit('/').next().unwrap_or(path).into(), "text".into());
                }
                done(answer, None, None)
            }
            "send" => {
                if p["ask"].is_object() {
                    return no("dialog", "a question is open");
                }
                if p["ui"] == "busy" && req["queue"] != true {
                    return no("busy", "the pane is working");
                }
                let mut text = req["text"].as_str().unwrap_or("").to_string();
                // pictures alone say so: a message with no words would be an empty bubble
                let pictures = req["images"].as_array().map_or(0, Vec::len);
                if text.is_empty() && pictures > 0 {
                    text = format!("{pictures} photo{}", if pictures == 1 { "" } else { "s" });
                }
                let mut files = vec![];
                for id in req["files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if let Some((id, name, size)) = self.uploads.iter().find(|u| u.0 == id) {
                        let path = format!("/demo/{name}");
                        text = if text.is_empty() { path.clone() } else { format!("{text}\n{path}") };
                        let kind = match name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
                            "mp4" | "mov" | "m4v" | "webm" => "video",
                            "mp3" | "m4a" | "wav" => "audio",
                            "pdf" => "pdf",
                            "zip" => "zip",
                            _ => "text",
                        };
                        files.push(json!({"id": id, "n": name, "size": size, "k": kind, "p": path}));
                    }
                }
                let text = text.as_str();
                let mut said_by_person = user(text);
                if !files.is_empty() {
                    said_by_person["files"] = files.into();
                }
                w.append(n, said_by_person);
                // what was sent shows in the chat, as the Mac would send it back
                for d in req["images"].as_array().into_iter().flatten() {
                    w.append(n, json!({"k": "note", "text": "[image]", "pic": {"t": "image/jpeg", "d": d}}));
                }
                w.append(n, said("Demo reply: on a real Mac, Claude answers you here."));
                w.set(n, "busy", text, Value::Null);
                let changed = w.state(now);
                done(json!({"result": {"delivered": true}}), Some(changed), Some((3000, w.id.to_string(), n)))
            }
            "keys" => {
                if p["ask"].is_object() && req["ask"] != p["ask"]["id"] {
                    return no("dialog", "the question changed");
                }
                if p["ui"] == "busy" && req["keys"] == json!(["Esc"]) {
                    w.append(n, json!({"k": "note", "text": "Interrupted"}));
                    w.set(n, "idle", "Interrupted", Value::Null);
                    let changed = w.state(now);
                    return done(json!({}), Some(changed), None);
                }
                done(json!({}), None, None)
            }
            "answer" => {
                let id = p["ask"]["id"].clone();
                let choice = req["choice"].as_u64().unwrap_or(u64::MAX);
                let options = p["ask"]["options"].as_array().map_or(0, Vec::len) as u64;
                if id.is_null() || req["ask"] != id || choice >= options {
                    return no("dialog", "the question changed");
                }
                if w.id == "shop" && n == 3 && !self.refused {
                    self.refused = true;
                    let other = permission("sample-migrate-2", &["Edit file", "db/migrations/0042_orders.sql", "+DROP TABLE orders_old;"], "Yes, and don't ask again this session");
                    w.set(n, "permission", "db/migrations/0042_orders.sql", other);
                    let changed = w.state(now);
                    return done(json!({"ok": false, "code": "dialog", "error": "the question changed"}), Some(changed), None);
                }
                let picked = p["ask"]["options"][choice as usize]["text"].as_str().unwrap_or("").to_string();
                let picked = req["text"].as_str().map_or(picked, String::from);
                let refused = picked.starts_with("No,");
                w.append(n, json!({"k": "note", "text": format!("You answered: {picked}")}));
                w.set(n, if refused { "idle" } else { "busy" }, if refused { "Waiting for what to do instead" } else { "Working" }, Value::Null);
                let changed = w.state(now);
                done(json!({}), Some(changed), Some((10_000, w.id.to_string(), n)))
            }
            "push_register" | "rename" | "logout" | "view_only" => done(json!({}), None, None),
            _ => no("unknown_op", "unknown request"),
        }
    }

    /// The while is over: a question comes back, a turn ends. The window as it is now.
    pub fn later(&mut self, window: &str, n: u64, now: u64) -> Option<(&'static str, Value)> {
        let w = self.windows.iter_mut().find(|w| w.id == window)?;
        match ask_of(w.id, n) {
            Some(a) => {
                let line = if a["kind"] == "permission" { a["body"][1].as_str() } else { a["title"].as_str() }.unwrap_or("").to_string();
                let ui = if a["kind"] == "permission" { "permission" } else { "dialog" };
                w.set(n, ui, &line, a)
            }
            None => w.set(n, "idle", "Done", Value::Null),
        }
        Some((w.mac, w.state(now)))
    }
}

/// Made-up plan limits of the demo: two accounts on one Mac, and one window whose account has none.
fn usage(window: &str, now: u64) -> Value {
    let (email, plan, session, weekly) = match window {
        "shop" => ("alex@example.com", "pro", 86, 14),
        "docs" => ("team@example.com", "max", 23, 41),
        "api" => ("alex@example.com", "pro", 47, 62),
        _ => return json!({"ok": false, "code": "no_limits", "error": "claude reported no plan limits for this account. An API key or a cloud provider has none; else try again."}),
    };
    let limit = |kind: &str, percent: u64, ms: u64| json!({"kind": kind, "percent": percent, "resets_at": now + ms, "severity": if percent >= 80 { "warning" } else { "normal" }});
    let mut limits = vec![limit("session", session, 85 * MIN), limit("weekly_all", weekly, 2 * 24 * 60 * MIN)];
    if plan == "max" {
        let mut opus = limit("weekly_scoped", 8, 2 * 24 * 60 * MIN);
        opus["model"] = "Opus".into();
        limits.push(opus);
    }
    json!({"age_ms": 0, "usage": {"account": {"email": email, "plan": plan, "folder": ""}, "limits": limits}})
}

/// The made-up command list of the demo: built-in commands, a project's own and skills, as a Mac would send them.
fn commands() -> Vec<Value> {
    [
        ("clear", "Start a new conversation"),
        ("code-review", "Review the current diff for bugs"),
        ("compact", "Summarise the conversation so far"),
        ("context", "Show what fills the context"),
        ("deploy-preview", "Project: build and publish a preview"),
        ("init", "Write a CLAUDE.md for this project"),
        ("model", "Choose the model"),
        ("new-pr", "Skill: open a pull request with screenshots"),
        ("qa-workflow", "Skill: test a change and collect evidence"),
        ("rename", "Name this conversation"),
        ("review", "Review a pull request"),
        ("security-review", "Look for security problems in the changes"),
        ("usage", "Plan usage limits"),
    ]
    .iter()
    .map(|(n, d)| json!({"n": n, "d": d}))
    .collect()
}
