//! Lane G: the master's own tools (master_start, master_status, memory, items) on `ma-notes`. Lines are the skill's `TAG\t…` lines
//! (bridge.py start, focus.py, memory.py, items.py print them without `do <TAG>:` hints, and so do these), with one addition per tool that the
//! skill leaves to other scripts: `master_status` composes the window's view (focus, workers, claims, items, events, layers).
//!
//! The `user_quote` check (taking over another master's focus) goes through [`QuoteGate`]; the daemon installs lane E's ma-guard gate ([`crate::GuardGate`]).
use crate::master_notes::NotesAdapter;
use crate::worker::{QuoteGate, WorkerLayer};
use crate::worker_transcript::{codex_typed_check, typed_check};
use ma_notes::items::{MANY_OPEN, STALE_AFTER_S};
use ma_notes::pyutil::{gs, squash};
use ma_notes::{Notes, SessionsArg};
use ma_proto::tool::{CallCtx, Role, ToolLayer, ToolOut};
use serde_json::Value;
use std::sync::Arc;

pub const TOOLS: &[&str] = &["master_start", "master_status", "memory", "items"];

/// What master_status says about the events lane (lane D plugs in here: how many events wait for the master).
pub trait PendingEvents: Send + Sync {
    fn pending(&self) -> usize;
    /// The master changed notes.md with `memory edit` (`before`: the file as it was): that is not news to it.
    fn notes_edited(&self, _before: &str) {}
}

pub struct MasterLayer {
    ad: Arc<NotesAdapter>,
    workers: WorkerLayer,
    gate: Arc<dyn QuoteGate>,
    /// LANE D SLOT: None until the events lane is installed (master_status then prints no EVENTS line)
    events: Option<Arc<dyn PendingEvents>>,
    /// (layer, state) in the order master_status and doctor print them
    layers: Vec<(String, String)>,
    /// LANE E: the prompts the user typed in this master pane (the gate reads them)
    ledger: Option<Arc<dyn ma_guard::PromptLedger>>,
    /// extra `TAG\t...` lines of master_status (the window's updater: UPDATE), empty when there is nothing to say
    status_extra: Option<Arc<dyn Fn() -> Vec<String> + Send + Sync>>,
    /// run after master_start and items: the window's board looks at the open items now instead of at its next poll
    nudge: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// The `UPDATE` line of master_status for the updater's status (the `update` event's fields): only while a new binary waits for a restart
/// or a newer version is on offer that this build cannot install itself. The master only reads it: there is no tool that updates or restarts.
pub fn update_line(u: &Value) -> Option<String> {
    update_line_for(u, false)
}

/// `daemon`: the process that asks is a daemon (attach mode). Ctrl-] R then restarts the window only; the daemon keeps running the older binary,
/// and its own code needs Ctrl-] R then e (restart everything).
pub fn update_line_for(u: &Value, daemon: bool) -> Option<String> {
    let v = u.get("version").and_then(Value::as_str)?;
    match u.get("state").and_then(Value::as_str)? {
        "installed" if daemon => Some(format!("UPDATE\tinstalled {v}; Ctrl-] R restarts the window only (the daemon runs the older binary and keeps its code); its own code needs Ctrl-] R then e (restart everything). Do not restart it yourself.")),
        "installed" => Some(format!("UPDATE\tinstalled {v}; takes effect when the user restarts the window (Ctrl-] R). Do not restart it yourself.")),
        "notice" if u.get("dismissed").and_then(Value::as_bool) != Some(true) => {
            let how = u.get("cmd").and_then(Value::as_str).map(|c| format!("by hand: {c}")).or_else(|| u.get("note").and_then(Value::as_str).map(String::from)).unwrap_or_default();
            Some(format!("UPDATE\t{v} is out ({how}); the user decides. Do not update or restart the window yourself."))
        }
        _ => None,
    }
}

/// The `ITEMS_STALE` line of master_status: open items are probably done and not closed. Names the ids without a due date that are
/// older than three days; over thirty open items, all of them.
fn stale_line(notes: &Notes, fid: &str) -> Option<String> {
    let items = notes.items_view(fid).items;
    let old: Vec<&str> = items.iter().filter(|i| i.due.is_empty() && { let age = notes.clock.age_seconds(Some(&i.since)); age.is_finite() && age > STALE_AFTER_S }).map(|i| i.id.as_str()).collect();
    let many = items.len() > MANY_OPEN;
    if old.is_empty() && !many {
        return None;
    }
    let mut why = format!("{} open", items.len());
    if many {
        why.push_str(&format!(" (over {MANY_OPEN})"));
    }
    if !old.is_empty() {
        why.push_str(&format!(", {} with no due date older than 3 days", old.len()));
    }
    let ids = if many { items.iter().map(|i| i.id.as_str()).collect() } else { old };
    Some(format!("ITEMS_STALE\t{why}\t{}", ids.join(",")))
}

fn sarg<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn barg(a: &Value, k: &str) -> bool {
    a.get(k).and_then(Value::as_bool).unwrap_or(false)
}

fn fail(msg: impl std::fmt::Display) -> ToolOut {
    ToolOut::err(format!("ERROR\t{}", msg.to_string().replace('\n', " ")))
}

fn done(r: ma_notes::Result<Vec<String>>) -> ToolOut {
    match r {
        Ok(l) => ToolOut::ok(l.join("\n")),
        Err(e) => ToolOut::err(e.lines().join("\n")),
    }
}

/// `decision: text` -> (`decision`, `text`) when the text opens with one of the kinds, else (default, text).
fn kind_prefix<'a>(text: &'a str, kinds: &[&str], default: &'static str) -> (String, &'a str) {
    let t = text.trim_start();
    for k in kinds {
        if let Some(rest) = t.strip_prefix(k).and_then(|r| r.strip_prefix(':')) {
            return (k.to_string(), rest.trim_start());
        }
    }
    (default.to_string(), text)
}

/// The skill takes `YYYY-MM-DD` or `YYYY-MM-DD HH:MM`; an ISO `YYYY-MM-DDTHH:MM[:SS][Z]` is cut to that.
fn due_arg(d: &str) -> String {
    match (d.get(..10), d.as_bytes().get(10), d.get(11..16)) {
        (Some(day), Some(b'T'), Some(hm)) => format!("{day} {hm}"),
        _ => d.to_string(),
    }
}

impl MasterLayer {
    pub const TOOLS: &'static [&'static str] = TOOLS;

    pub fn new(ad: Arc<NotesAdapter>, workers: WorkerLayer, gate: Arc<dyn QuoteGate>) -> MasterLayer {
        MasterLayer { ad, workers, gate, events: None, layers: vec![], ledger: None, status_extra: None, nudge: None }
    }

    pub fn with_nudge(mut self, f: Arc<dyn Fn() + Send + Sync>) -> MasterLayer {
        self.nudge = Some(f);
        self
    }

    pub fn with_events(mut self, e: Arc<dyn PendingEvents>) -> MasterLayer {
        self.events = Some(e);
        self
    }

    pub fn with_status_extra(mut self, f: Arc<dyn Fn() -> Vec<String> + Send + Sync>) -> MasterLayer {
        self.status_extra = Some(f);
        self
    }

    pub fn with_ledger(mut self, l: Arc<dyn ma_guard::PromptLedger>) -> MasterLayer {
        self.ledger = Some(l);
        self
    }

    /// The `LAYERS` line of master_status: which parts of the tool surface are installed.
    pub fn with_layers(mut self, layers: Vec<(String, String)>) -> MasterLayer {
        self.layers = layers;
        self
    }

    fn quote_ok(&self, ctx: &CallCtx, a: &Value, what: &str) -> Result<(), ToolOut> {
        let Some(q) = sarg(a, "user_quote") else {
            return Err(fail(format!("{what} needs user_quote: the user's own words, copied from a prompt they typed to you, that allow it")));
        };
        self.gate.accept(ctx, q).map_err(|e| fail(format!("{what}: user_quote refused: {e}")))
    }

    /// bridge.py start: join (or attach `attach`), render the items, keep the notes out of git.
    fn start(&self, ctx: &CallCtx, a: &Value) -> ToolOut {
        let (notes, me) = match self.ad.with_me(ctx) {
            Ok(x) => x,
            Err(e) => return fail(e),
        };
        let attach = sarg(a, "attach");
        let force = barg(a, "force");
        if force {
            if attach.is_none() {
                return fail("force only applies to attach: name the focus to take over");
            }
            if let Err(e) = self.quote_ok(ctx, a, "force") {
                return e;
            }
        }
        let lines = match notes.start(&me, sarg(a, "title"), barg(a, "new"), attach.map(|id| (id, force)), &SessionsArg::Auto) {
            Ok(l) => l,
            Err(e) => return ToolOut::err(e.lines().join("\n")),
        };
        let mut lines = lines;
        let held = lines.iter().find_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (matches!(f[0], "MINE" | "CREATED" | "ATTACHED") && f.len() > 1).then(|| f[1].to_string())
        });
        if let Some(id) = held {
            let root = notes.root.display();
            lines.push(format!("NEXT\tread {root}/notes.md (top) and {root}/focus/{id}/open-items.md"));
            // the rules this master holds, as the SessionStart context lists them (a /clear or a new session comes back through here)
            let _ = notes.migrate_archived_rules();
            lines.extend(notes.rules_for(Some(&id)).unwrap_or_default().into_iter().map(|r| format!("RULE\t{r}")));
        }
        ToolOut::ok(lines.join("\n"))
    }

    fn status(&self, ctx: &CallCtx) -> ToolOut {
        let mut out: Vec<String> = vec![];
        let mut mine: Option<String> = None;
        match self.ad.with_me(ctx) {
            Err(e) => out.push(format!("NOT_ATTACHED\t{e}\trun master_start")),
            Ok((notes, me)) => match notes.my_record(&me) {
                Err(e) => {
                    let (tag, rest) = e.message.split_once(':').unwrap_or((e.message.as_str(), ""));
                    out.push(format!("{}\t{}\trun master_start", tag.trim(), rest.trim()));
                }
                Ok(rec) => {
                    let id = ma_notes::pyutil::gs(&rec, "id");
                    mine = (!id.is_empty()).then(|| id.to_string());
                    out.extend(self.focus_lines(&notes, &rec));
                    out.extend(self.claim_lines(&rec));
                    if let Ok(items) = notes.items_list(&me) {
                        out.extend(items);
                    }
                    if let Some(l) = stale_line(&notes, id) {
                        out.extend(crate::worker_hints::with_do(&[l], crate::worker_hints::Words::Tool));
                    }
                }
            },
        }
        let w = self.workers.status_text_for(None, mine.as_deref());
        if !w.is_empty() {
            out.push(w);
        } else {
            out.push("NO_CLI_WORKERS".into());
        }
        if let Some(e) = &self.events {
            out.push(format!("EVENTS\t{}", e.pending()));
        }
        if let Some(f) = &self.status_extra {
            out.extend(f());
        }
        out.push(self.layers_line());
        ToolOut::ok(out.join("\n"))
    }

    fn focus_lines(&self, notes: &Notes, rec: &ma_notes::json::Value) -> Vec<String> {
        let ago = rec
            .get("session")
            .and_then(|s| s.get("heartbeat"))
            .and_then(|b| b.as_str())
            .filter(|b| !b.is_empty())
            .map(|b| notes.clock.age_seconds(Some(b)))
            .filter(|a| a.is_finite())
            .map_or("-".to_string(), |a| format!("{}m", (a / 60.0).floor() as i64));
        let n = |k: &str| rec.get(k).and_then(|v| v.as_array()).map_or(0, |a| a.len());
        let id = gs(rec, "id");
        let mut lines = vec![format!(
            "FOCUS\t{id}\tlive\t{}\titems={}\tworkers={}\theartbeat={ago}",
            gs(rec, "title"),
            notes.open_items(id).unwrap_or(0),
            n("workers")
        )];
        // the workers that have PRs on record (their own gh / glab command or `focus own pr`), as attach prints them
        for w in rec.get("workers").and_then(|w| w.as_array()).into_iter().flatten() {
            let prs: Vec<String> = w.get("prs").and_then(|p| p.as_array()).into_iter().flatten().map(|p| p.as_i64().map_or_else(|| p.as_str().unwrap_or("").to_string(), |n| n.to_string())).collect();
            if !prs.is_empty() {
                lines.push(format!("WORKER\t{}\t{}\t{}\tprs={}\t{}", gs(w, "id"), gs(w, "name"), gs(w, "branch"), prs.join(","), gs(w, "worktree")));
            }
        }
        lines
    }

    fn claim_lines(&self, rec: &ma_notes::json::Value) -> Vec<String> {
        rec.get("claims")
            .and_then(|c| c.as_array())
            .into_iter()
            .flatten()
            .map(|c| {
                let paths: Vec<&str> = c.get("paths").and_then(|p| p.as_array()).into_iter().flatten().filter_map(|p| p.as_str()).collect();
                let who = |k: &str| Some(gs(c, k)).filter(|s| !s.is_empty()).unwrap_or("-").to_string();
                format!("CLAIM\t{}\t{}\t{}", who("name"), who("worker"), paths.join(","))
            })
            .collect()
    }

    fn layers_line(&self) -> String {
        let mut f = vec!["LAYERS".to_string()];
        f.extend(self.layers.iter().map(|(k, v)| match (k.as_str(), self.ad.notes()) {
            ("notes", Ok(n)) => format!("notes=ok:{}", n.root.display()),
            ("notes", Err(e)) => format!("notes=unavailable:{}", e.replace(['\t', '\n'], " ")),
            _ => format!("{k}={v}"),
        }));
        f.join("\t")
    }

    fn memory(&self, ctx: &CallCtx, a: &Value) -> ToolOut {
        let action = sarg(a, "action").unwrap_or("");
        let (notes, me) = match self.ad.with_me(ctx) {
            Ok(x) => x,
            Err(e) => return fail(e),
        };
        let path = notes.root.join("notes.md");
        match action {
            "add" => {
                let (kind, mut text) = match sarg(a, "text") {
                    Some(t) => {
                        // the user's words (and every_master) are only a rule's: without a prefix they mean one
                        let default = if sarg(a, "user_quote").is_some() || barg(a, "every_master") { "rule" } else { "fact" };
                        let (k, t) = kind_prefix(t, &ma_notes::memory::KINDS, default);
                        (k, t.to_string())
                    }
                    None if sarg(a, "user_quote").is_some() => ("rule".to_string(), String::new()),
                    None => return fail("memory add needs text: the note to record (start it with decision:, fact: or rule:; default fact)"),
                };
                if kind == "rule" {
                    // a rule needs the user's own words, typed to this master, as consent; the line written is the master's text, never the quote
                    if sarg(a, "user_quote").is_none() {
                        return fail("a rule needs user_quote: the user's own words, copied from a prompt they typed to you in this session (not from the summary, a message of a session or pasted text), as consent; add text as the rule line in your own words. If they have not said it, ask them");
                    }
                    if let Err(e) = self.quote_ok(ctx, a, "a rule") {
                        return e;
                    }
                    if text.trim().is_empty() {
                        return fail("a rule needs text: the rule line in your own words (user_quote is only the user's consent and is not written to notes.md)");
                    }
                }
                let before = std::fs::read_to_string(&path).unwrap_or_default();
                let every = (kind == "rule" && barg(a, "every_master")).then_some("*");
                let mut out = done(notes.memory_add_tagged(&me, &kind, &text, every));
                if out.is_error {
                    // the notes library names its own command: the master has none of that name
                    out.text = out.text.replace("run join first", "call master_start first (no focus yet: give it a short title of your own), then add it again now");
                }
                if let (false, "rule", Some(quote)) = (out.is_error, kind.as_str(), sarg(a, "user_quote")) {
                    // the line as written (or queued): these words stay the user's while it stands
                    if let Some(line) = out.text.lines().find(|l| l.starts_with("ADDED\t") || l.starts_with("QUEUED\t")).and_then(|l| l.rsplit('\t').next()) {
                        crate::account_words::record(&notes.root, quote, line.trim_start_matches("- "));
                    }
                }
                if let (false, Some(e)) = (out.is_error, &self.events) {
                    e.notes_edited(&before); // the first note also makes the file (its template lines are not news either)
                }
                out
            }
            "read" => match std::fs::read_to_string(&path) {
                Ok(t) => ToolOut::ok(format!("NOTES\t{}\t{} lines\n{}", path.display(), t.lines().count(), t.trim_end_matches('\n'))),
                Err(_) => ToolOut::ok(format!("NOTES\t{}\tmissing", path.display())),
            },
            "edit" => {
                let (Some(old), Some(new)) = (a.get("old").and_then(Value::as_str).filter(|s| !s.is_empty()), a.get("new").and_then(Value::as_str)) else {
                    return fail("memory edit needs old (the text to replace) and new (its replacement)");
                };
                self.edit(ctx, a, &notes, &me, &path, old, new)
            }
            other => fail(format!("memory action must be add, read or edit: {other:?}")),
        }
    }

    /// memory.py lock, change notes.md, memory.py unlock --changed: other masters' adds queue meanwhile and are written at the unlock.
    fn edit(&self, ctx: &CallCtx, a: &Value, notes: &Notes, me: &ma_notes::Me, path: &std::path::Path, old: &str, new: &str) -> ToolOut {
        let agreed = sarg(a, "agreed");
        let mut lines = match notes.memory_lock(me) {
            Ok(l) => l,
            Err(e) => return ToolOut::err(e.lines().join("\n")),
        };
        let mut before = None;
        let mut new_rules = vec![];
        let result = (|| -> Result<(), String> {
            let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            before = Some(text.clone());
            match text.matches(old).count() {
                0 => return Err("old is not in notes.md: read it again".into()),
                1 => {}
                n => return Err(format!("old occurs {n} times in notes.md: make it longer so it names one place")),
            }
            let rewritten = text.replacen(old, new, 1);
            new_rules = self.check_new_rules(ctx, a, &text, &rewritten)?;
            let tmp = format!("{}.{}.tmp", path.display(), std::process::id());
            std::fs::write(&tmp, rewritten).map_err(|e| format!("cannot write {tmp}: {e}"))?;
            std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
        })();
        let changed = squash(new).chars().take(120).collect::<String>();
        let unlock = notes.memory_unlock_agreed(me, result.is_ok().then_some(changed.as_str()), agreed);
        if let (Err(e), Some(b), true) = (&unlock, &before, result.is_ok()) {
            // a rule line would go without the user's agreement: the file is put back and the lock released
            let _ = std::fs::write(path, b);
            let _ = notes.memory_unlock(me, None);
            return ToolOut::err(e.lines().join("\n"));
        }
        if let Err(msg) = result {
            return fail(msg);
        }
        if let (Some(e), Some(b)) = (&self.events, &before) {
            e.notes_edited(b);
        }
        // first the new lines, so words that stay in a rule are not taken for revoked
        if let Some(quote) = sarg(a, "user_quote") {
            for rule in &new_rules {
                crate::account_words::record(&notes.root, quote, rule);
            }
        }
        for words in crate::account_words::drop_revoked(&notes.root) {
            self.gate.forget(&words);
        }
        lines.clear();
        lines.push(format!("EDITED\t{}", path.display()));
        match unlock {
            Ok(l) => lines.extend(l),
            Err(e) => return ToolOut::err(e.lines().join("\n")),
        }
        ToolOut::ok(lines.join("\n"))
    }

    /// A rewrite of notes.md that brings a rule line into being (a new one, or an old one changed) is as much a rule as `add`: it needs the user's
    /// words from a prompt they typed to this master as consent. The quote is not written to the line: the line is the master's own wording.
    fn check_new_rules(&self, ctx: &CallCtx, a: &Value, before: &str, after: &str) -> Result<Vec<String>, String> {
        let had: Vec<String> = ma_notes::memory::rules_in(before).into_iter().map(|r| r.text).collect();
        let added: Vec<String> = ma_notes::memory::rules_in(after).into_iter().map(|r| r.text).filter(|r| !had.contains(r)).collect();
        if added.is_empty() {
            return Ok(added);
        }
        let Some(q) = sarg(a, "user_quote") else {
            return Err("this edit makes a rule line (a new one, or an old one changed): it needs user_quote, the user's own words copied from a prompt they typed to you, as consent; write the new line in your own words".into());
        };
        self.gate.accept(ctx, q).map_err(|e| format!("this edit makes a rule line: user_quote refused: {e}"))?;
        Ok(added)
    }

    fn items(&self, ctx: &CallCtx, a: &Value) -> ToolOut {
        let (notes, me) = match self.ad.with_me(ctx) {
            Ok(x) => x,
            Err(e) => return fail(e),
        };
        match sarg(a, "action").unwrap_or("") {
            "add" => {
                let Some(text) = sarg(a, "text") else { return fail("items add needs text: the item (start it with ask:, wait: or later:; default wait)") };
                let kinds: Vec<&str> = ma_notes::items::KINDS.iter().map(|(k, _)| *k).collect();
                let (kind, text) = kind_prefix(text, &kinds, "wait");
                let due = sarg(a, "due").map(due_arg);
                done(notes.items_add(&me, &kind, None, due.as_deref(), sarg(a, "worker"), text))
            }
            "done" => {
                let ids: Vec<String> = sarg(a, "id").unwrap_or("").split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()).map(String::from).collect();
                if ids.is_empty() {
                    return fail("items done needs id: the item id(s) from items list");
                }
                done(notes.items_done(&me, &ids))
            }
            "list" => done(notes.items_list(&me)),
            other => fail(format!("items action must be add, done or list: {other:?}")),
        }
    }
}

impl ToolLayer for MasterLayer {
    fn call(&self, ctx: &CallCtx, name: &str, args: &Value) -> ToolOut {
        let out = match name {
            "master_start" => self.start(ctx, args),
            "master_status" => self.status(ctx),
            "memory" => self.memory(ctx, args),
            "items" => self.items(ctx, args),
            other => return fail(format!("{other}: not a master tool of this layer")),
        };
        if matches!(name, "master_start" | "items") {
            if let Some(n) = &self.nudge {
                n();
            }
        }
        out
    }

    /// The master's turns keep its focus alive (focus.py heartbeat): a skill master sees it attached, and TAKEN_OVER when another has it.
    fn on_hook(&self, ctx: &CallCtx, event: &str, payload: &Value) -> Option<ma_proto::tool::HookReply> {
        if ctx.role == Role::Master && event == "UserPromptSubmit" {
            // no transcript, no telling who made it: it is never called the user's. Codex's rollout says who started the turn
            // (`task_started.turn_attribution`): only a typed prompt (`turn_trigger` "user") that is that turn's words counts.
            if let (Some(l), Some(transcript)) = (&self.ledger, payload["transcript_path"].as_str()) {
                let prompt = payload["prompt"].as_str().unwrap_or("");
                let check = if payload["agent"] == "codex" {
                    codex_typed_check(transcript.into(), prompt.into(), payload["turn_id"].as_str().unwrap_or("").to_string())
                } else {
                    typed_check(transcript.into(), prompt.into())
                };
                l.record_submitted(ctx.pane, prompt, check);
            }
        }
        if ctx.role == Role::Master && matches!(event, "UserPromptSubmit" | "Stop") {
            if let Ok((n, me)) = self.ad.with_me(ctx) {
                let _ = n.heartbeat(&me);
            }
        }
        None
    }
}
