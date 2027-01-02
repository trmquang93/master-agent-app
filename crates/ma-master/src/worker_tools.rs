//! The commands behind the tools: worker.py start / send / read / stop / viewer / resume and focus.py own / move / claim, on the
//! Manager (the window's panes) instead of worker.py's socket client. Names of functions follow worker_tui.py.
use crate::cloud_tools::{in_window, is_cloud};
use crate::done::clean_summary;
use crate::worker::{Inner, Out};
use crate::worker_account::own_account;
use crate::worker_codex::{agent_of, is_codex, Mode};
use crate::worker_files::*;
use crate::worker_redact::redact;
use crate::worker_text::{clean_text, guard_text, one_line, py_strip};
use crate::worker_transcript::{cut_turn, ends_on_report, last_finished_turn, new_records, render, report_lines, turn_end};
use ma_core::pane::ApiErr;
use ma_proto::tool::CallCtx;
use ma_proto::{code, AgentKind, SpawnReq};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct CodexKept {
    session: Option<String>,
    transcript: Option<String>,
    mode: Option<Mode>,
}

/// What a worker rule decided for one start.
#[derive(Clone, Debug)]
pub(crate) struct RuleApplied {
    /// "#1": the rule's 1-based place in workers.toml
    pub(crate) label: String,
    /// one line: when ... -> use ...
    pub(crate) summary: String,
}

#[derive(Clone, Debug)]
struct AccountPick {
    name: String,
    /// false when the user's consent is already proved (a rule, or the quote that let the master override one)
    need_words: bool,
}

/// The effective start of a new worker: from the call, or from the first matching rule of workers.toml.
#[derive(Clone, Debug)]
pub(crate) struct StartPlan {
    agent: String,
    pub(crate) model: String,
    args: Vec<String>,
    account: Option<AccountPick>,
    pub(crate) rule: Option<RuleApplied>,
    /// what the rule sets and a cloud worker cannot take: "account", "args"
    pub(crate) not_applied: Vec<&'static str>,
}

/// What the window shows that only the user answers.
const DIALOG_UI: [&str; 4] = ["trust", "dialog", "permission", "held"];

/// bridge_common.SCRUB_ENV / KEEP_ENV: a worker must not look like the master that started it.
const SCRUB_ENV: [&str; 12] = [
    "CLAUDE_CODE_HOST_SESSION_ID", "CLAUDE_CODE_SESSION_ID", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED", "CLAUDE_CODE_MESSAGING_SOCKET", "CLAUDE_CODE_MESSAGING_TOKEN", "CLAUDE_CODE_EXECPATH", "CLAUDE_PID",
    "AI_AGENT", "CLAUDE_CODE_CHILD_NOTES_DIR",
];
const KEEP_ENV: [&str; 9] = [
    "CLAUDE_CONFIG_DIR", "CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY", "CLAUDE_CODE_SKIP_BEDROCK_AUTH",
    "CLAUDE_CODE_SKIP_VERTEX_AUTH", "CLAUDE_CODE_OAUTH_TOKEN", "BRIDGE_REGISTRY", "BRIDGE_SETTINGS",
];

/// True when the variable must not reach a worker: a prefix scrub, not a list of names.
pub fn scrubbed(name: &str) -> bool {
    if SCRUB_ENV.contains(&name) {
        return true;
    }
    ["CLAUDE", "BRIDGE_", "MASTER_AGENT_"].iter().any(|p| name.starts_with(p)) && !KEEP_ENV.contains(&name)
}

/// The master's environment minus its identity, the account set explicitly, and no tmux of the master's.
pub fn worker_env(base: &BTreeMap<String, String>, account: &str) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> =
        base.iter().filter(|(k, _)| !scrubbed(k) && !matches!(k.as_str(), "TMUX" | "TMUX_PANE")).map(|(k, v)| (k.clone(), v.clone())).collect();
    env.remove("CLAUDE_CONFIG_DIR");
    if !account.is_empty() {
        env.insert("CLAUDE_CONFIG_DIR".into(), account.into());
    }
    env
}

/// POSIX-ish shlex.split (BRIDGE_CLAUDE is split like a shell command).
pub fn shlex_split(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut have) = (vec![], String::new(), false);
    let mut cs = s.chars().peekable();
    while let Some(c) = cs.next() {
        match c {
            '\'' => {
                have = true;
                for d in cs.by_ref() {
                    if d == '\'' {
                        break;
                    }
                    cur.push(d);
                }
            }
            '"' => {
                have = true;
                while let Some(d) = cs.next() {
                    match d {
                        '"' => break,
                        '\\' if matches!(cs.peek(), Some('"') | Some('\\')) => cur.push(cs.next().unwrap()),
                        _ => cur.push(d),
                    }
                }
            }
            '\\' => {
                have = true;
                if let Some(d) = cs.next() {
                    cur.push(d);
                }
            }
            c if c.is_whitespace() => {
                if have {
                    out.push(std::mem::take(&mut cur));
                    have = false;
                }
            }
            c => {
                have = true;
                cur.push(c);
            }
        }
    }
    if have {
        out.push(cur);
    }
    out
}

pub(crate) fn which(prog: &str, path: &str) -> Option<String> {
    path.split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join(prog)).find(|p| p.is_file()).map(|p| p.display().to_string())
}

// -- arguments -----------------------------------------------------------------------------------------------------
pub(crate) fn sarg<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(|v| v.as_str())
}
fn req<'a>(a: &'a Value, k: &str) -> R<&'a str> {
    sarg(a, k).filter(|s| !s.is_empty()).ok_or_else(|| BErr(format!("{k} is required")))
}
pub(crate) fn flag(a: &Value, k: &str) -> bool {
    a.get(k).and_then(|v| v.as_bool()).unwrap_or(false)
}
fn list(a: &Value, k: &str) -> Vec<String> {
    a.get(k).and_then(|v| v.as_array()).map(|x| x.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default()
}
/// The flags `args` may not carry: the ones the window sets itself, and the ones that drop its hooks or take the session out of its pane.
const REFUSED_ARGS: &[&str] = &[
    "--session-id", "--resume", "--continue", "--fork-session", "--from-pr", "--teleport", "--settings", "--setting-sources",
    "--permission-mode", "--dangerously-skip-permissions", "--allow-dangerously-skip-permissions", "--print", "--model", "--mcp-config",
    "--strict-mcp-config", "--bare", "--safe-mode", "--bg", "--background", "--cloud", "--worktree",
];

/// worker_start's `args`, as claude gets them; refused: what the window manages, and what would be claude's prompt and not a flag.
fn claude_args(a: &Value) -> R<Vec<String>> {
    let args: Vec<String> = match a.get("args") {
        None | Some(Value::Null) => vec![],
        Some(v) => serde_json::from_value(v.clone()).map_err(|_| BErr::new("args must be an array of strings"))?,
    };
    check_args(args)
}

/// The same checks for args that come from a worker rule or from the call.
fn check_args(args: Vec<String>) -> R<Vec<String>> {
    if args.first().is_some_and(|x| !x.starts_with('-')) {
        return Err(BErr::new("args must begin with a flag: a bare word would be claude's prompt or command (the task goes in brief)"));
    }
    for x in &args {
        let name = x.split('=').next().unwrap_or(x);
        // -r, -c, -p and -w are --resume, --continue, --print and --worktree; claude reads several short flags in one word
        let short = x.starts_with('-') && !x.starts_with("--") && name.contains(['r', 'c', 'p', 'w']);
        if x == "--" || short || REFUSED_ARGS.contains(&name) {
            let why = if name == "--model" { "use `model`" } else { "the window manages it, or it gets around the window's gates" };
            return Err(BErr(format!("args: `{x}` is not allowed: {why}")));
        }
    }
    Ok(args)
}

/// PR or MR numbers of an argument: a list (or one value) of integers or strings like "12", "#12", "!12".
fn numbers(a: &Value, k: &str) -> R<Vec<i64>> {
    let items: Vec<&Value> = match a.get(k) {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(v)) => v.iter().collect(),
        Some(v) => vec![v],
    };
    items
        .into_iter()
        .map(|v| {
            let n = v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().trim_start_matches(['#', '!']).parse().ok()));
            n.filter(|n| *n > 0).ok_or_else(|| BErr(format!("{k}: {v} is not a PR number (use the number: 12, #12 or !12)")))
        })
        .collect()
}

pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map_or(true, |f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

impl Inner {
    pub(crate) fn root(&self) -> PathBuf {
        self.notes.root()
    }

    pub(crate) fn dir(&self, name: &str) -> R<PathBuf> {
        folder(&self.root(), name)
    }

    /// One start, send, stop or resume of a worker at a time (two masters, two calls): they wait for each other.
    pub(crate) fn worker_lock(&self, name: &str) -> R<FileLock> {
        self.dir(name)?;
        FileLock::acquire(&self.root().join("state").join(format!("worker-{name}.lock")))
    }

    fn my_focus(&self, ctx: &CallCtx) -> R<String> {
        self.notes.my_focus(ctx).map_err(BErr)
    }

    pub(crate) fn master_env(&self, ctx: &CallCtx) -> BTreeMap<String, String> {
        if let Some(e) = &self.cfg.base_env {
            return e.clone();
        }
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        if let Ok(p) = self.m.pane(ctx.pane) {
            let e = p.st.lock().unwrap().spec.env.clone();
            if !e.is_empty() {
                env = e;
            }
        }
        // the account the master's claude really runs under wins over the window's own environment
        if let Some(a) = self.m.master_account.lock().unwrap().clone() {
            env.remove("CLAUDE_CONFIG_DIR");
            if !a.is_empty() {
                env.insert("CLAUDE_CONFIG_DIR".into(), a);
            }
        }
        env
    }

    /// The master's Claude account: its CLAUDE_CONFIG_DIR ('' = the default, ~/.claude). A worker always runs under it.
    pub(crate) fn account(&self, ctx: &CallCtx) -> String {
        self.master_env(ctx).get("CLAUDE_CONFIG_DIR").cloned().unwrap_or_default()
    }

    pub(crate) fn home(&self) -> PathBuf {
        self.cfg
            .home
            .clone()
            .or_else(|| self.cfg.base_env.as_ref().and_then(|e| e.get("HOME")).map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_default()
    }

    pub(crate) fn transcript(&self, meta: &Value) -> Option<PathBuf> {
        if is_cloud(meta) {
            // the one its pane writes from the cloud log
            return meta["transcript"].as_str().map(PathBuf::from).filter(|p| p.is_file());
        }
        if is_codex(meta) {
            // its rollout, as the pane's hooks named it
            return meta["transcript"].as_str().map(PathBuf::from).filter(|p| p.is_file());
        }
        let acct = meta["account"].as_str().filter(|s| !s.is_empty()).map(String::from).or_else(|| {
            self.cfg.base_env.as_ref().map_or_else(|| std::env::var("CLAUDE_CONFIG_DIR").ok(), |e| e.get("CLAUDE_CONFIG_DIR").cloned())
        });
        find_transcript(&self.home(), acct.as_deref().unwrap_or(""), meta["session_id"].as_str().unwrap_or(""))
    }

    /// The CLAUDE_CONFIG_DIR a resumed session must run under: the account recorded at start, else the dir whose projects/ holds
    /// the transcript, else the master's.
    fn resume_account(&self, ctx: &CallCtx, meta: &Value) -> String {
        if let Some(a) = meta.get("account") {
            return a.as_str().unwrap_or("").to_string();
        }
        let master = self.account(ctx);
        let Some(path) = find_transcript(&self.home(), &master, meta["session_id"].as_str().unwrap_or("")) else { return master };
        let root = path.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).map(|p| std::fs::canonicalize(p).unwrap_or(p.into()));
        let default = std::fs::canonicalize(self.home().join(".claude")).unwrap_or_else(|_| self.home().join(".claude"));
        let mine = std::fs::canonicalize(if master.is_empty() { default.clone() } else { PathBuf::from(&master) }).unwrap_or_default();
        match root {
            Some(r) if r == mine => master,
            Some(r) if r == default => String::new(),
            Some(r) => r.display().to_string(),
            None => master,
        }
    }

    // -- gates ---------------------------------------------------------------------------------------------------------
    /// `what` (force, any_focus, a move of another focus's worker) needs the user's own words.
    pub(crate) fn need_quote(&self, ctx: &CallCtx, a: &Value, what: &str) -> R<()> {
        let q = sarg(a, "user_quote").map(py_strip).unwrap_or("");
        if q.is_empty() {
            return Err(BErr(format!("{what} needs user_quote: the user's own words, copied from a prompt they typed to you, that allow it")));
        }
        self.gate.accept(ctx, q).map_err(|e| BErr(format!("{what}: user_quote refused: {e}")))
    }

    /// The focus a worker belongs to: the one that owns `cli_<session id>`, else the one meta.json recorded.
    fn owner_focus(&self, meta: &Value) -> Option<String> {
        let sid = meta["session_id"].as_str().unwrap_or("");
        let owner = if sid.is_empty() { None } else { self.notes.owner_of(&format!("cli_{sid}")).or_else(|| self.notes.owner_of(sid)) };
        owner.or_else(|| meta["focus"].as_str().filter(|s| !s.is_empty()).map(String::from))
    }

    /// The worker belongs to one focus (the one that owns `cli_<session id>`, else the one meta.json recorded): another master may
    /// not send to it, stop it, resume it or take it, unless `any_focus` (the user's word).
    fn check_owner(&self, ctx: &CallCtx, a: &Value, name: &str, meta: &Value) -> R<()> {
        if flag(a, "any_focus") {
            return self.need_quote(ctx, a, "any_focus");
        }
        let owner_id = self.owner_focus(meta);
        let mine = self.my_focus(ctx)?;
        match owner_id {
            Some(o) if o != mine => Err(BErr(format!(
                "worker {name} belongs to focus {o}, not to yours ({mine}): ask that master, or --any-focus when the user says so"
            ))),
            _ => Ok(()),
        }
    }

    // -- the window's view of a pane ------------------------------------------------------------------------------------
    /// The pane's state, or None when the worker has none (never started, removed, or a restarted window that numbers another
    /// pane the same: the name must match).
    pub(crate) fn pane_info(&self, meta: &Value) -> Option<Value> {
        // a worker of another window (same notes folder) names a pane of that window: the number means nothing here
        if let (Some(mine), Some(theirs)) = (self.m.cfg.sock.as_ref(), meta["sock"].as_str().filter(|s| !s.is_empty())) {
            if mine.display().to_string() != theirs {
                return None;
            }
        }
        let p = self.m.pane(meta["pane"].as_u64()? as u32).ok()?;
        let st = p.state();
        (st["name"] == meta["name"]).then_some(st)
    }

    /// (state, busy): state is alive|dead|gone|dialog|stopped.
    pub(crate) fn state_and_busy(&self, meta: &Value) -> (&'static str, bool) {
        if truthy(&meta["stopped"]) {
            return ("stopped", false);
        }
        let Some(info) = self.pane_info(meta) else { return ("gone", false) };
        if info["proc"] != "alive" {
            return ("dead", false);
        }
        if is_cloud(meta) {
            // its screen is a log, never a dialog
            let busy = self.dir(meta["name"].as_str().unwrap_or("")).map_or(false, |d| crate::cloud::State::load(&d).busy(crate::cloud::sends(&d).len()));
            return ("alive", busy);
        }
        let ui = info["ui"].as_str().unwrap_or("");
        if DIALOG_UI.contains(&ui) {
            return ("dialog", false);
        }
        let last_send = meta["last_send"].as_f64().unwrap_or(0.0);
        let busy = ui == "busy"
            || unix_now() - last_send < self.cfg.busy_send_s
            || file_age(self.transcript(meta).as_deref()) < self.cfg.busy_file_s;
        ("alive", busy)
    }

    fn screen_text(&self, meta: &Value, lines: usize, scrollback: bool) -> String {
        meta["pane"].as_u64().and_then(|p| self.m.pane(p as u32).ok()).map(|p| p.screen_text(lines, scrollback).join("\n")).unwrap_or_default()
    }

    /// The NEEDS_USER line of a pane that shows a dialog: `trust` (with the one step) or the generic `dialog`.
    fn needs_dialog(&self, o: &mut Out, name: &str, ui: Option<&str>, buffered: bool) {
        self.events.dialog_told(name);
        if ui == Some("trust") {
            // the window's own tools: it types the held brief itself (events.rs, ANSWERED); the skill's words stay as worker.py says them
            let then = match (buffered, o.words) {
                (true, crate::worker_hints::Words::Tool) => "the window types the held brief by itself and tells you (ANSWERED)".to_string(),
                (true, crate::worker_hints::Words::Skill) => format!("`worker.py send --name {name} --buffered` types the brief"),
                (false, _) => "send the brief again".to_string(),
            };
            let codex = self.dir(name).ok().and_then(|d| load_json(&meta_path(&d)).ok().flatten()).is_some_and(|m| is_codex(&m));
            let pick = if codex { "pick `Trust and continue`" } else { "the cursor starts on `No, exit`: pick Yes" };
            o.out(&[
                "NEEDS_USER",
                name,
                "trust",
                &format!("open the pane and answer the folder-trust question once ({pick}); then {then} (if the pane ended: `worker.py resume --name {name}`)"),
            ]);
        } else {
            o.out(&["NEEDS_USER", name, "dialog"]);
        }
    }

    /// ready | dialog | timeout: the input box is showing, empty, and the pane is not working.
    fn wait_ready(&self, meta: &Value) -> &'static str {
        let give_up = Instant::now() + self.cfg.ready_wait;
        loop {
            if let Some(info) = self.pane_info(meta) {
                if info["proc"] == "alive" {
                    let ui = info["ui"].as_str().unwrap_or("");
                    if DIALOG_UI.contains(&ui) {
                        return "dialog";
                    }
                    if ui == "idle" && info["draft"] != json!(true) {
                        return "ready";
                    }
                }
            }
            if Instant::now() >= give_up {
                return "timeout";
            }
            std::thread::sleep(ms(250));
        }
    }

    // -- the claude command ----------------------------------------------------------------------------------------------
    /// The claude this window's workers run (BRIDGE_CLAUDE in the master's environment, else `claude` on its PATH).
    pub(crate) fn claude_program(&self, env: &BTreeMap<String, String>) -> Vec<String> {
        let mut claude = self.cfg.claude.clone().unwrap_or_else(|| {
            let c = shlex_split(env.get("BRIDGE_CLAUDE").map(String::as_str).unwrap_or(""));
            if c.is_empty() { vec!["claude".into()] } else { c }
        });
        if claude.len() == 1 && !claude[0].contains('/') {
            let found = which(&claude[0], env.get("PATH").map(String::as_str).unwrap_or(""));
            claude[0] = found.unwrap_or_else(|| claude[0].clone());
        }
        claude
    }

    fn claude_argv(&self, ctx: &CallCtx, meta: &Value, resume: bool) -> Vec<String> {
        let mut claude = self.claude_program(&self.master_env(ctx));
        let sid = meta["session_id"].as_str().unwrap_or("").to_string();
        // resumed on another account: a fork of the old conversation, until the fork has a transcript of its own
        match meta["fork_of"].as_str().filter(|_| resume && self.transcript(meta).is_none()) {
            Some(from) => claude.extend(crate::account_resume::Fork { from: from.into(), to: sid }.args()),
            None => claude.extend([if resume { "--resume" } else { "--session-id" }.to_string(), sid]),
        }
        claude.extend([
            "--permission-mode".into(),
            meta["permission_mode"].as_str().unwrap_or("bypassPermissions").to_string(),
        ]);
        if let Some(m) = meta["model"].as_str().filter(|s| !s.is_empty()) {
            claude.extend(["--model".to_string(), m.to_string()]);
        }
        let mut settings: Value = serde_json::from_str(&self.m.hook_settings()).unwrap_or_else(|_| json!({}));
        if let Some(exe) = &self.cfg.mcp_exe {
            settings["permissions"] = json!({"allow": [ma_proto::tool::ALLOW_RULE]});
            let mut srv = json!({"command": exe, "args": ["mcp"]});
            if let Some(sock) = &self.m.cfg.sock {
                srv["env"] = json!({"MASTER_AGENT_SOCK": sock});
            }
            claude.push(format!("--mcp-config={}", json!({"mcpServers": {ma_proto::tool::SERVER_NAME: srv}})));
        }
        claude.extend(["--settings".to_string(), settings.to_string()]);
        // the call's own, last: nothing of the window's follows that one of them could take as its value
        claude.extend(list(meta, "args"));
        claude
    }

    /// The command of this worker's pane; `resume`: go on with the session it has.
    fn argv(&self, ctx: &CallCtx, meta: &Value, resume: bool) -> Vec<String> {
        match agent_of(meta) {
            AgentKind::Claude => self.claude_argv(ctx, meta, resume),
            AgentKind::Codex => self.codex_argv(ctx, meta, meta["agent_session"].as_str().filter(|_| resume)),
        }
    }

    pub(crate) fn spawn(self: &Arc<Self>, ctx: &CallCtx, meta: &Value, resume: bool, account: &str) -> R<u32> {
        let agent = agent_of(meta);
        let mut env = self.pane_env(ctx, own_account(meta), account);
        if let Some(rule) = meta["rule"].as_str().filter(|r| !r.is_empty()) {
            env.insert(ma_core::account::RULE_ENV.into(), one_line(rule));
        }
        let spec = SpawnReq {
            name: meta["name"].as_str().unwrap_or("").to_string(),
            argv: self.argv(ctx, meta, resume),
            cwd: meta["cwd"].as_str().unwrap_or("").to_string(),
            env,
            agent,
            // Codex names its sessions itself: its hooks are told under the window's id
            session: (!agent.is_claude()).then(|| meta["session_id"].as_str().unwrap_or("").to_string()),
            ..SpawnReq::default()
        };
        let pane = self.m.spawn(spec).map_err(|e| BErr(e.msg))?;
        self.watch(meta, pane.id);
        Ok(pane.id)
    }

    pub(crate) fn kill_pane(&self, meta: &Value) {
        if let Some(p) = meta["pane"].as_u64() {
            let _ = self.m.kill(p as u32, true, true);
        }
    }

    /// A pane whose process ends on its own tells the owning focus (worker.py _tui_died): `[pane ended, exit status S]`.
    pub(crate) fn watch(self: &Arc<Self>, meta: &Value, pane: u32) {
        let me = self.clone();
        let (name, sid) = (meta["name"].as_str().unwrap_or("").to_string(), meta["session_id"].as_str().unwrap_or("").to_string());
        let pid = self.m.pane(pane).map(|p| p.state()["pid"].clone()).unwrap_or(Value::Null);
        std::thread::spawn(move || {
            let mut kept = CodexKept::default();
            loop {
                std::thread::sleep(ms(200));
                if me.m.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let Ok(p) = me.m.pane(pane) else { return };
                let st = p.state();
                if st["pid"] != pid || st["stopped"] == json!(true) {
                    return; // respawned, or ended by a tool on purpose
                }
                if st["agent"] == "codex" {
                    me.keep_codex(&name, &sid, &p, &st, &mut kept);
                }
                if st["proc"] == "dead" {
                    me.pane_ended(&name, &sid, st["exit_status"].as_i64().map(|s| s as i32));
                    return;
                }
            }
        });
    }

    /// What only the running pane knows of a Codex worker, kept for its resume and its readers: its session id, its rollout, and the
    /// permission mode (the user may change it in the pane).
    fn keep_codex(&self, name: &str, sid: &str, p: &ma_core::pane::Pane, st: &Value, kept: &mut CodexKept) {
        let mode = p.model().and_then(|m| m["mode"].as_str().and_then(Mode::parse));
        let now = (st["agent_session"].as_str().map(String::from), st["transcript"].as_str().map(String::from), mode);
        if (now.0.is_none() && now.1.is_none()) || (&now.0, &now.1, now.2) == (&kept.session, &kept.transcript, kept.mode) {
            return;
        }
        let Ok(d) = self.dir(name) else { return };
        if !load_json(&meta_path(&d)).ok().flatten().is_some_and(|m| m["session_id"] == sid) {
            return;
        }
        let mut fields = vec![];
        if let Some(s) = &now.0 {
            fields.push(("agent_session", json!(s)));
        }
        if let Some(t) = &now.1 {
            fields.push(("transcript", json!(t)));
        }
        if let Some(m) = now.2 {
            fields.push(("permission_mode", json!(m.name())));
        }
        if update_meta(&d, &fields).is_ok() {
            *kept = CodexKept { session: now.0, transcript: now.1, mode: now.2 };
        }
    }

    fn pane_ended(&self, name: &str, sid: &str, status: Option<i32>) {
        let Ok(d) = self.dir(name) else { return };
        let Ok(Some(meta)) = load_json(&meta_path(&d)) else { return };
        if !in_window(&meta) || truthy(&meta["stopped"]) || meta["session_id"] != sid {
            return;
        }
        let owner = self.notes.owner_of(&format!("cli_{sid}")).or_else(|| self.notes.owner_of(sid));
        if let Some(f) = owner {
            let s = status.map_or("?".to_string(), |s| s.to_string());
            self.notes.append_inbox(
                &f,
                &json!({"type": "stop", "ts": local_stamp(), "session": sid, "host": format!("cli_{sid}"), "cwd": meta["cwd"], "text": format!("[pane ended, exit status {s}]")}),
            );
        }
        self.events.pane_ended(name, sid, status);
    }

    // -- sending ----------------------------------------------------------------------------------------------------------
    /// The ERROR of a refused send, in the words the skill uses.
    fn refusal(&self, o: &mut Out, name: &str, e: &ApiErr, buffered: bool, ui: Option<String>) -> BErr {
        match e.code {
            code::DEAD => BErr(format!("worker {name} is dead: `worker.py resume --name {name}` continues it")),
            code::DIALOG => {
                self.needs_dialog(o, name, ui.as_deref().or(Some(&e.msg)), buffered);
                BErr(format!("worker {name} shows a dialog only the user answers (in its pane); if the pane shows none (misdetected), --force types anyway"))
            }
            code::BUSY => busy_err(name),
            code::DRAFT => draft_err(name),
            code::NOT_SUBMITTED => BErr(format!("not_submitted: worker {name}'s pane did not start a turn; look at it with `worker.py read --name {name}` or the viewer")),
            code::NO_HOLD => BErr(format!("worker {name} has no buffered brief")),
            code::NO_PANE => BErr(format!("worker {name} is gone: `worker.py resume --name {name}` continues it")),
            _ => BErr(e.msg.clone()),
        }
    }

    /// Type one message through the window (once: the msg_id makes a retry a repeat).
    pub(crate) fn send_to(&self, o: &mut Out, meta: &Value, d: &Path, text: &str, queue: bool, force: bool, buffered: bool) -> R<()> {
        let pane = meta["pane"].as_u64().unwrap_or(0) as u32;
        let sent = self.m.send(pane, Some(hex_id()), text.to_string(), queue, force, buffered);
        self.sent(o, meta, d, buffered, sent)
    }

    /// What a send of the window's came to, as the tool says it.
    fn sent(&self, o: &mut Out, meta: &Value, d: &Path, buffered: bool, sent: Result<Value, ApiErr>) -> R<()> {
        update_meta(d, &[("last_send", json!(unix_now()))])?;
        match sent {
            Ok(v) => {
                if let Some(note) = v["note"].as_str() {
                    o.out(&["NOTICE", meta["name"].as_str().unwrap_or(""), note]);
                }
                Ok(())
            }
            // the user's text cannot be kept: only the user can say that it may be deleted
            Err(e) if e.discard.is_some() => Err(BErr(format!(
                "draft: worker {}: {} Ask the user, telling them that sending deletes that text. Only if they agree: worker_send again with discard_draft={} and user_quote (their words)",
                meta["name"].as_str().unwrap_or(""),
                e.msg,
                e.discard.unwrap_or_default()
            ))),
            Err(e) => {
                let ui = if e.code == code::DIALOG { self.pane_info(meta).and_then(|i| i["ui"].as_str().map(String::from)) } else { None };
                Err(self.refusal(o, meta["name"].as_str().unwrap_or(""), &e, buffered, ui))
            }
        }
    }

    pub(crate) fn check_send(&self, o: &mut Out, a: &Value, name: &str, meta: &Value) -> R<()> {
        let (queue, force, buffered) = (flag(a, "queue"), flag(a, "force"), flag(a, "buffered"));
        let discards = sarg(a, "discard_draft").is_some_and(|t| !py_strip(t).is_empty());
        let (state, busy) = self.state_and_busy(meta);
        let mut info = if state == "alive" || state == "dialog" { self.pane_info(meta) } else { None };
        let held = truthy(&meta["buffered"]);
        if state == "dialog" && !force {
            let ui = info.as_ref().and_then(|i| i["ui"].as_str().map(String::from));
            self.needs_dialog(o, name, ui.as_deref(), held);
            return Err(BErr(format!("worker {name} shows a dialog only the user answers (in its pane); if the pane shows none (misdetected), --force types anyway")));
        }
        if state != "alive" && state != "dialog" {
            return Err(BErr(format!("worker {name} is {state}: `worker.py resume --name {name}` continues it")));
        }
        if buffered && !held {
            let typed = if truthy(&meta["brief_typed"]) { ": it was typed when the dialog was answered" } else { "" };
            return Err(BErr(format!("worker {name} has no buffered brief{typed}")));
        }
        if busy && !(queue || force) {
            return Err(busy_err(name));
        }
        if info.as_ref().map_or(false, |i| i["ui"] == "starting") && !force {
            // claude is still loading (a resumed session takes a while): typing now is lost
            let ready = self.wait_ready(meta);
            if ready == "dialog" {
                let ui = self.pane_info(meta).and_then(|i| i["ui"].as_str().map(String::from));
                self.needs_dialog(o, name, ui.as_deref(), held);
                return Err(BErr(format!("worker {name} shows a dialog only the user answers (in its pane)")));
            }
            if ready != "ready" {
                let menu = if is_codex(meta) { ", or a menu is open in its pane" } else { "" };
                return Err(BErr(format!("worker {name} is still starting (no input box yet{menu}): send again in a few seconds")));
            }
            info = self.pane_info(meta);
        }
        // (the window takes a Codex draft out and types it back around the message, or says why it cannot)
        if info.as_ref().map_or(false, |i| i["draft"] == json!(true)) && !force && !discards && !is_codex(meta) {
            return Err(draft_err(name));
        }
        if buffered && !force {
            // the brief is typed into the input box, so it must be there (as `start` waits for it)
            let ready = self.wait_ready(meta);
            if ready != "ready" {
                return Err(BErr(format!(
                    "worker {name} is not at its input box ({ready}): answer its pane first, then `worker.py send --name {name} --buffered` again"
                )));
            }
        }
        Ok(())
    }

    /// The held brief once the dialog in front of it was answered (the window calls this, not a tool). None: nothing held.
    pub(crate) fn type_held(&self, name: &str) -> R<Option<()>> {
        let _lock = self.worker_lock(name)?;
        let d = self.dir(name)?;
        let meta = load_meta(&d)?;
        let Some(info) = self.pane_info(&meta).filter(|i| truthy(&meta["buffered"]) && i["held"] == json!(true)) else { return Ok(None) };
        if info["ui"] != "idle" {
            return Err(BErr::new("it is not at its input box"));
        }
        if info["draft"] == json!(true) {
            return Err(BErr::new("its input box has a draft"));
        }
        // refusal's own lines (NEEDS_USER, ...) have no tool result to go to
        self.send_to(&mut Out::new(self.cfg.words), &meta, &d, "", false, false, true)?;
        update_meta(&d, &[("buffered", json!(false)), ("brief_typed", json!(true))])?;
        Ok(Some(()))
    }

    // -- worker_send -------------------------------------------------------------------------------------------------------
    pub(crate) fn send(&self, ctx: &CallCtx, a: &Value, o: &mut Out) -> R<()> {
        let name = req(a, "name")?;
        self.refuse_while_draining()?;
        let _lock = self.worker_lock(name)?;
        let d = self.dir(name)?;
        let meta = load_meta(&d)?;
        self.check_owner(ctx, a, name, &meta)?;
        let (buffered, force) = (flag(a, "buffered"), flag(a, "force"));
        if force {
            self.need_quote(ctx, a, "force")?;
        }
        // deleting what the user typed: their words, as for force
        let discard = sarg(a, "discard_draft").map(py_strip).filter(|t| !t.is_empty());
        if discard.is_some() {
            if force || buffered {
                return Err(BErr::new("discard_draft goes with a plain message: not with force or buffered"));
            }
            self.need_quote(ctx, a, "discard_draft")?;
        }
        let mut text = if buffered { String::new() } else { clean_text(sarg(a, "text").unwrap_or("")) };
        if !buffered && py_strip(&text).is_empty() {
            return Err(BErr::new("empty message"));
        }
        if is_cloud(&meta) {
            return self.send_cloud(ctx, a, o, name, &d, &meta, &text);
        }
        if meta["backend"] != "tui" {
            return Err(BErr(format!("worker {name} is not a window worker (backend {})", meta["backend"].as_str().unwrap_or("?"))));
        }
        if !buffered {
            text = guard_text(&text, force, false).map_err(BErr)?;
        }
        self.check_send(o, a, name, &meta)?;
        if !buffered {
            record_sent(&d, &text)?; // before it is typed: the Stop hook may read the transcript at once
        }
        if buffered {
            update_meta(&d, &[("buffered", json!(false))])?;
        }
        // a forced message into a dialog ends in an Enter that answers it
        if force && self.state_and_busy(&meta).0 == "dialog" {
            self.need_ask(a, name, &meta)?;
            self.events.dialog_answered_by_master(name);
        }
        match discard {
            Some(token) => {
                let pane = meta["pane"].as_u64().unwrap_or(0) as u32;
                let sent = self.m.send_discarding(pane, &text, flag(a, "queue"), token);
                self.sent(o, &meta, &d, false, sent)?;
            }
            None => self.send_to(o, &meta, &d, &text, flag(a, "queue"), force, buffered)?,
        }
        o.out(&["SENT", name]);
        Ok(())
    }

    /// Typing into a worker's dialog names the question it was decided on (the ASK id of `worker_read`'s screen): the dialog on screen
    /// may be another one by now, under the same title and choices.
    fn need_ask(&self, a: &Value, name: &str, meta: &Value) -> R<String> {
        let now = meta["pane"].as_u64().and_then(|p| self.m.pane(p as u32).ok()).and_then(|p| p.ask()).map(|q| q.id);
        match (sarg(a, "ask"), now) {
            (Some(seen), Some(now)) if py_strip(seen) == now => Ok(now),
            (seen, _) => Err(BErr(format!(
                "worker {name}'s dialog {}: read it with worker_read (mode=screen), check what it asks, and pass its ASK id as `ask`",
                if seen.is_some() { "is not the one that `ask` names (it changed)" } else { "needs `ask`, the question you answer" }
            ))),
        }
    }

    // -- worker_keys -------------------------------------------------------------------------------------------------------
    /// Named keys into the pane, no Enter of their own. A pane that shows a dialog is the user's to answer: keys into it need the
    /// user's own words (`user_quote`), like `force` of worker_send. Any other living pane takes them, busy or not (Esc interrupts).
    pub(crate) fn keys(&self, ctx: &CallCtx, a: &Value, o: &mut Out) -> R<()> {
        let name = req(a, "name")?;
        let _lock = self.worker_lock(name)?;
        let d = self.dir(name)?;
        let meta = load_meta(&d)?;
        self.check_owner(ctx, a, name, &meta)?;
        let keys = list(a, "keys");
        if is_cloud(&meta) {
            return Err(BErr(format!("worker {name} is a cloud worker: it takes no keys, only messages (worker_send)")));
        }
        if meta["backend"] != "tui" {
            return Err(BErr(format!("worker {name} is not a window worker (backend {})", meta["backend"].as_str().unwrap_or("?"))));
        }
        let (state, _) = self.state_and_busy(&meta);
        let seen = match state {
            "alive" => None,
            "dialog" => {
                let ui = self.pane_info(&meta).and_then(|i| i["ui"].as_str().map(String::from)).unwrap_or_default();
                self.need_quote(ctx, a, &format!("keys into worker {name}'s {ui} dialog (only the user answers it: use this on their explicit word)"))?;
                Some(self.need_ask(a, name, &meta)?)
            }
            other => return Err(BErr(format!("worker {name} is {other}: `worker.py resume --name {name}` continues it"))),
        };
        let pane = meta["pane"].as_u64().unwrap_or(0) as u32;
        if seen.is_some() {
            self.events.dialog_answered_by_master(name);
        }
        match self.m.pane(pane).and_then(|p| p.send_keys_seen(seen.as_deref(), &keys)) {
            Ok(_) => {
                o.out(&["KEYS", name, &keys.len().to_string()]);
                Ok(())
            }
            Err(e) => Err(match e.code {
                code::DEAD => BErr(format!("worker {name} is dead: `worker.py resume --name {name}` continues it")),
                code::NO_PANE => BErr(format!("worker {name} is gone: `worker.py resume --name {name}` continues it")),
                _ => BErr(e.msg),
            }),
        }
    }

    // -- worker_start --------------------------------------------------------------------------------------------------------
    /// What `focus.py own --worker cli_<sid> --name N` does: the Stop hook reports the session as `cli_<sid>`.
    pub(crate) fn register(&self, ctx: &CallCtx, o: &mut Out, sid: &str, name: &str) -> R<()> {
        let worker = format!("cli_{sid}");
        match self.notes.own(ctx, &worker, Some(name), false) {
            Ok(lines) => {
                o.early.extend(lines);
                Ok(())
            }
            Err(e) => Err(BErr(format!("the worker runs but no focus owns it ({e}); run: focus.py own --worker {worker} --name {name}"))),
        }
    }

    /// `stop` ends the worker for good: it leaves its focus, so it is not kept in the focus's worker list forever.
    fn disown(&self, ctx: &CallCtx, o: &mut Out, meta: &Value) {
        let Some(sid) = meta["session_id"].as_str().filter(|s| !s.is_empty()) else { return };
        for w in [format!("cli_{sid}"), sid.to_string()] {
            if self.notes.owner_of(&w).is_some() {
                match self.notes.own(ctx, &w, None, true) {
                    Ok(lines) => o.early.extend(lines),
                    Err(e) => o.out(&["NOTICE", &format!("worker {} stays in its focus: {e}", meta["name"].as_str().unwrap_or(""))]),
                }
                return;
            }
        }
    }

    /// workers.toml: next to commands.toml (MASTER_AGENT_CONFIG / XDG_CONFIG_HOME / HOME, as the window resolves it).
    fn rules_path(&self, ctx: &CallCtx) -> PathBuf {
        let env = self.master_env(ctx);
        crate::worker_rules::rules_path(&|k| env.get(k).cloned())
    }

    /// workers.toml applied to a new start: the first matching rule picks agent, model, args and account; the master only labels
    /// `type`. account / model / args / agent the master gave that differ from the rule need the user's words. No file or no
    /// matching rule: behaviour as before.
    fn plan_start(&self, ctx: &CallCtx, a: &Value, cwd: &str) -> R<StartPlan> {
        let path = self.rules_path(ctx);
        let rules = crate::worker_rules::load(&path).map_err(BErr)?;
        let explicit_agent = sarg(a, "agent").map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        let master_agent = explicit_agent.clone().unwrap_or_else(|| "claude".to_string());
        let master_model = sarg(a, "model").unwrap_or("").to_string();
        let master_args_given = matches!(a.get("args"), Some(v) if !v.is_null());
        let master_args = claude_args(a)?;
        let master_account = sarg(a, "account").map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        let mut plan = StartPlan {
            agent: master_agent,
            model: master_model.clone(),
            args: master_args.clone(),
            account: master_account.clone().map(|name| AccountPick { name, need_words: true }),
            rule: None,
            not_applied: vec![],
        };
        let Some(rules) = rules else { return Ok(plan) };
        let type_label = rules.check_type(sarg(a, "type")).map_err(BErr)?;
        let home = self.home().display().to_string();
        let now = crate::worker_rules::LocalNow::now();
        let Some(rule) = rules.first_match(type_label.as_deref(), cwd, &home, now) else { return Ok(plan) };
        let label = rule.label();
        let u = &rule.use_;
        if let Some(ra) = &u.agent {
            match &explicit_agent {
                Some(ma) if ma != ra => self.need_words(ctx, a, &format!("agent (rule {label} says `{ra}`)"))?,
                Some(_) => {}
                None => plan.agent = ra.clone(),
            }
        }
        if let Some(rm) = &u.model {
            if master_model.is_empty() {
                plan.model = rm.clone();
            } else if &master_model != rm {
                self.need_words(ctx, a, &format!("model (rule {label} says `{rm}`)"))?;
            }
        }
        // a rule's args and account are for a claude in this window: a cloud worker goes on without them (what the call itself
        // names is still refused)
        let cloud = flag(a, "cloud");
        if cloud {
            if !master_args_given && u.args.as_ref().is_some_and(|x| !x.is_empty()) {
                plan.not_applied.push("args");
            }
            if master_account.is_none() && u.account.as_ref().is_some_and(|x| x != "master") {
                plan.not_applied.insert(0, "account");
            }
        }
        if let Some(ra) = u.args.as_ref().filter(|_| !cloud) {
            if master_args_given {
                if &master_args != ra {
                    self.need_words(ctx, a, &format!("args (rule {label} sets them)"))?;
                }
            } else {
                plan.args = check_args(ra.clone()).map_err(|e| BErr(format!("rule {label}: {}", e.0)))?;
            }
        }
        if let Some(ra) = u.account.as_ref().filter(|_| !cloud) {
            if ra == "master" {
                if let Some(ma) = &master_account {
                    self.need_words(ctx, a, &format!("account (rule {label} says the master's account)"))?;
                    plan.account = Some(AccountPick { name: ma.clone(), need_words: false });
                } else {
                    plan.account = None;
                }
            } else if let Some(ma) = &master_account {
                if ma.eq_ignore_ascii_case(ra) {
                    plan.account = Some(AccountPick { name: ra.clone(), need_words: false });
                } else {
                    self.need_words(ctx, a, &format!("account (rule {label} says `{ra}`)"))?;
                    plan.account = Some(AccountPick { name: ma.clone(), need_words: false });
                }
            } else {
                plan.account = Some(AccountPick { name: ra.clone(), need_words: false });
            }
        }
        plan.rule = Some(RuleApplied { label, summary: rule.summary() });
        Ok(plan)
    }

    /// `worker_rules`: show the user's workers.toml as read (types and rules), or set it whole (validated, mode 0600; needs the
    /// user's own words).
    pub(crate) fn worker_rules(&self, ctx: &CallCtx, a: &Value, o: &mut Out) -> R<()> {
        let action = sarg(a, "action").map(str::trim).filter(|s| !s.is_empty()).unwrap_or("show");
        let path = self.rules_path(ctx);
        let show = |r: &crate::worker_rules::Rules, o: &mut Out| {
            for (n, d) in &r.types {
                o.out(&["TYPE", n, d]);
            }
            for rule in &r.rules {
                o.out(&["RULE", &rule.label(), &rule.summary()]);
            }
        };
        match action {
            "show" => match crate::worker_rules::load(&path).map_err(BErr)? {
                None => {
                    o.out(&["WORKER_RULES", &path.display().to_string(), "none"]);
                    o.out(&["NOTICE", "no workers.toml: worker_start behaves as before (no rules)"]);
                }
                Some(r) => {
                    o.out(&["WORKER_RULES", &path.display().to_string()]);
                    show(&r, o);
                }
            },
            "set" => {
                self.need_quote(ctx, a, "worker_rules set")?;
                let text = sarg(a, "text").ok_or_else(|| BErr::new("text is required for set: the whole workers.toml"))?;
                crate::worker_rules::save(&path, text).map_err(BErr)?;
                o.out(&["WORKER_RULES_SET", &path.display().to_string()]);
                if let Some(r) = crate::worker_rules::load(&path).map_err(BErr)? {
                    show(&r, o);
                }
            }
            other => return Err(BErr(format!("action: `{other}` is not one of show, set"))),
        }
        Ok(())
    }

    pub(crate) fn start(self: &Arc<Self>, ctx: &CallCtx, a: &Value, o: &mut Out) -> R<()> {
        let name = req(a, "name")?;
        self.refuse_while_draining()?;
        let _lock = self.worker_lock(name)?;
        let d = self.dir(name)?;
        let old = if d.is_dir() { load_json(&meta_path(&d))?.unwrap_or_else(|| json!({})) } else { json!({}) };
        if truthy(&old) {
            self.check_owner(ctx, a, name, &old)?;
        }
        let focus = self.my_focus(ctx)?;
        if flag(a, "resume") {
            return self.resume(ctx, a, o, name, &d, &focus, false);
        }
        // validate --cwd first, then the brief (a wrong call must not eat the brief)
        let cwd = sarg(a, "cwd").unwrap_or("");
        if cwd.is_empty() || !Path::new(cwd).is_absolute() || !Path::new(cwd).is_dir() {
            return Err(BErr(format!("--cwd must be an absolute path of an existing folder: {cwd}")));
        }
        let brief = self.brief(sarg(a, "brief").unwrap_or(""))?;
        let plan = self.plan_start(ctx, a, cwd)?;
        match plan.agent.as_str() {
            "claude" if sarg(a, "permissions").is_some_and(|p| !p.is_empty()) => return Err(BErr::new("permissions is for a Codex worker (agent=codex)")),
            "claude" => {}
            "codex" if flag(a, "cloud") => return Err(BErr::new("a Codex worker does not run in the cloud: leave cloud off")),
            "codex" => {}
            other => return Err(BErr(format!("agent: `{other}` is not one of claude, codex"))),
        }
        if !plan.args.is_empty() && (plan.agent == "codex" || flag(a, "cloud")) {
            return Err(BErr::new("args is for a Claude worker in this window: not with agent=codex or cloud"));
        }
        let claim = list(a, "claim");
        if !claim.is_empty() {
            self.claim_for_start(ctx, o, name, &claim)?;
        }
        let r = self.start_locked(ctx, a, o, name, &d, &old, &brief, &focus, cwd, &plan);
        if r.is_err() && !claim.is_empty() {
            let _ = self.notes.release(ctx, name); // start failed: the claim is over
        }
        r
    }

    fn brief(&self, raw: &str) -> R<String> {
        let brief = clean_text(raw);
        if py_strip(&brief).is_empty() {
            return Err(BErr::new("empty brief"));
        }
        guard_text(&brief, false, true).map_err(BErr)
    }

    /// worker_start's `claim`: the paths the worker will edit; one that overlaps another worker's claim refuses the start.
    fn claim_for_start(&self, ctx: &CallCtx, o: &mut Out, name: &str, paths: &[String]) -> R<()> {
        let lines = self.notes.claim(ctx, name, paths).map_err(BErr)?;
        let overlaps: Vec<&String> = lines.iter().filter(|l| l.starts_with("OVERLAP\t")).collect();
        if overlaps.is_empty() {
            return Ok(());
        }
        o.lines.extend(overlaps.iter().map(|l| l.to_string()));
        let f: Vec<&str> = overlaps[0].split('\t').collect();
        let _ = self.notes.release(ctx, name);
        Err(BErr(format!(
            "claim overlap: worker {} (focus {}) holds {}, which overlaps {}: start it in its own worktree and name {} in the brief, or claim with `focus` (a warning, never a refusal)",
            f.get(2).unwrap_or(&"?"),
            f.get(1).unwrap_or(&"?"),
            f.get(3).unwrap_or(&"?"),
            f.get(4).unwrap_or(&"?"),
            f.get(2).unwrap_or(&"?")
        )))
    }

    #[allow(clippy::too_many_arguments)]
    fn start_locked(self: &Arc<Self>, ctx: &CallCtx, a: &Value, o: &mut Out, name: &str, d: &Path, old: &Value, brief: &str, focus: &str, cwd: &str, plan: &StartPlan) -> R<()> {
        // refused or set up before anything of an earlier worker of this name is removed
        let own = match &plan.account {
            None => None,
            Some(p) => Some(self.pick_own(ctx, a, &p.name, &plan.agent, flag(a, "cloud"), cwd, p.need_words)?),
        };
        let codex = if plan.agent == "codex" {
            let mode = self.codex_mode(ctx, a, None)?;
            self.codex_ready(ctx, o)?;
            Some(mode)
        } else {
            None
        };
        if d.is_dir() {
            let (state, _) = if in_window(old) { self.state_and_busy(old) } else { ("gone", false) };
            if state == "alive" || state == "dialog" {
                return Err(BErr(format!(
                    "worker {name} is running (pane {}): send to it, or stop it first",
                    old.get("pane").map_or("None".to_string(), |p| p.to_string())
                )));
            }
            if state == "dead" {
                self.kill_pane(old);
            }
            std::fs::remove_dir_all(d).map_err(|e| BErr(format!("cannot remove {}: {e}", d.display())))?;
        }
        if flag(a, "cloud") {
            return self.start_cloud(ctx, a, o, name, d, brief, focus, cwd, plan);
        }
        let sid = uuid4();
        // (a Codex worker has no Claude account)
        let account = match &own {
            _ if codex.is_some() => String::new(),
            Some(own) => own.dir.clone(),
            None => self.account(ctx),
        };
        let mut meta = json!({
            "name": name, "backend": "tui", "cwd": cwd, "session_id": sid, "model": plan.model,
            "permission_mode": codex.map_or("bypassPermissions", Mode::name), "session": format!("bridge-{focus}"), "focus": focus, "started": now_iso(),
            "read_off": 0, "wait_off": 0, "sock": self.m.cfg.sock.as_ref().map(|s| s.display().to_string()).unwrap_or_default(),
            "account": account,
        });
        if codex.is_some() {
            meta["agent"] = json!("codex");
        } else if let Some(own) = &own {
            meta["own_account"] = json!(own.name);
            meta["who"] = own.who.json();
        } else if let Some(who) = self.m.master_who() {
            meta["who"] = who.json();
        }
        if let Some(r) = &plan.rule {
            meta["rule"] = json!(r.label);
            meta["rule_text"] = json!(r.summary);
        }
        if !plan.args.is_empty() {
            meta["args"] = json!(plan.args);
        }
        if flag(a, "job") {
            meta["job"] = json!(true);
            if flag(a, "keep") {
                meta["job_keep"] = json!(true);
            }
        }
        if mkdir_private(d).is_err() {
            return Err(BErr(format!("worker {name} exists (another start of it is running): `worker.py status --name {name}`")));
        }
        let pane = self.spawn(ctx, &meta, false, &account)?;
        meta["pane"] = json!(pane);
        write_meta(d, &meta)?;
        self.forget_ended(ctx, &meta, name);
        o.out(&["STARTED", name, &sid, "tui", &pane.to_string()]);
        if let Some(mode) = codex {
            o.out(&["AGENT", name, "codex", mode.name()]);
        }
        if let Some(own) = &own {
            o.out(&["WORKER_ACCOUNT", name, &own.name]);
        }
        if let Some(r) = &plan.rule {
            o.out(&["WORKER_RULE", name, &r.label, &r.summary]);
        }
        self.register(ctx, o, &sid, name)?; // before the brief: the worker's first Stop is then `stop`, never `unowned`
        self.first_message(o, name, d, &meta, brief)
    }

    /// The brief (or a resume's message) once the input box shows; a dialog keeps it in the window's memory, never a file.
    fn first_message(&self, o: &mut Out, name: &str, d: &Path, meta: &Value, text: &str) -> R<()> {
        record_sent(d, text)?;
        let ready = self.wait_ready(meta);
        if ready != "ready" {
            if let Ok(p) = self.m.pane(meta["pane"].as_u64().unwrap_or(0) as u32) {
                p.hold(text.to_string()); // the window's memory only, never a file
            }
            update_meta(d, &[("buffered", json!(true))])?;
            if ready == "dialog" {
                let ui = self.pane_info(meta).and_then(|i| i["ui"].as_str().map(String::from));
                self.needs_dialog(o, name, ui.as_deref(), true); // never typed into
            } else {
                o.out(&["NEEDS_USER", name, "prompt-not-ready"]);
            }
            return Ok(());
        }
        self.send_to(o, meta, d, text, false, false, false)
    }

    /// The same session id in a pane again: a dead pane is restarted in place, a gone one gets a new pane.
    /// `restoring`: a window restart brings it back: the master's identity may be missing (home screen, session not reported yet), so a
    /// focus that cannot be told is a notice, not a refusal.
    pub(crate) fn resume(self: &Arc<Self>, ctx: &CallCtx, a: &Value, o: &mut Out, name: &str, d: &Path, focus: &str, restoring: bool) -> R<()> {
        let meta = load_meta(d)?;
        if !in_window(&meta) {
            return Err(BErr(format!("worker {name} is not a window worker (backend {})", meta["backend"].as_str().unwrap_or("headless"))));
        }
        let brief = match sarg(a, "brief") {
            Some(b) if !b.trim().is_empty() => self.brief(b)?,
            _ => String::new(),
        };
        // the one gate of every resume (a tool, a restart, the saved work): another account's session is not gone on with
        let codex = is_codex(&meta);
        if let Some(other) = sarg(a, "agent").filter(|x| !x.is_empty() && *x != agent_of(&meta).as_str()) {
            return Err(BErr(format!(
                "worker {name} is a {} worker: a resume keeps its agent. To move the work to {other}, start a new worker (worker_start without resume)",
                agent_of(&meta).as_str()
            )));
        }
        if !codex && self.m.master_who().is_some_and(|who| self.foreign(&meta, &who)) {
            let path = self.worker_ref(name, &meta, if cut_turn(self.transcript(&meta).as_deref()).is_some() { "cut" } else { "done" })?;
            return Err(BErr(format!(
                "worker {name} ran on another Claude account: it is not resumed. Start a new worker (worker_start without resume) whose brief says to read {} first",
                path.display()
            )));
        }
        if is_cloud(&meta) {
            self.check_account(ctx, a, name, &meta)?;
            return self.resume_cloud(ctx, o, name, d, &meta, focus, &brief, restoring);
        }
        let (state, _) = self.state_and_busy(&meta);
        if state == "alive" || state == "dialog" {
            return Err(BErr(format!("worker {name} is running (pane {}): send to it", meta["pane"])));
        }
        self.check_account(ctx, a, name, &meta)?;
        let own = own_account(&meta).map(String::from);
        let acct = if codex { String::new() } else { self.resume_account(ctx, &meta) };
        let master = if codex { String::new() } else { self.account(ctx) };
        if acct != master && own.is_none() {
            let show = |s: &str| if s.is_empty() { "(unset)".to_string() } else { s.to_string() };
            o.out(&["NOTICE", &format!("worker {name} resumes under CLAUDE_CONFIG_DIR={} (where its session is), the master's is {}", show(&acct), show(&master))]);
        }
        if let Some(c) = sarg(a, "cwd") {
            if c != meta["cwd"].as_str().unwrap_or("") {
                o.out(&["NOTICE", &format!("worker {name} resumes in its own folder {} (its session lives there)", meta["cwd"].as_str().unwrap_or(""))]);
            }
        }
        if truthy(&meta["buffered"]) && brief.is_empty() {
            o.out(&["NOTICE", &format!("the brief that waited for the dialog answer was dropped: send it again with `worker.py send --name {name}`")]);
        }
        let meta = if codex {
            // a restart of the window goes on in the mode the worker was in; a call may name another one
            let mode = self.codex_mode(ctx, a, meta["permission_mode"].as_str().and_then(Mode::parse))?;
            self.codex_ready(ctx, o)?;
            if meta["agent_session"].as_str().is_none() {
                o.out(&["NOTICE", &format!("worker {name} never began a Codex session: it starts a fresh one, send it its brief")]);
            }
            update_meta(d, &[("permission_mode", json!(mode.name()))])?
        } else {
            meta
        };
        let pane = if state == "dead" {
            let pane = meta["pane"].as_u64().unwrap_or(0) as u32;
            self.m
                .respawn(pane, self.argv(ctx, &meta, true), Some(self.pane_env(ctx, own.as_deref(), &acct)), meta["cwd"].as_str().map(String::from))
                .map_err(|e| BErr(e.msg))?;
            self.watch(&meta, pane);
            pane
        } else {
            self.spawn(ctx, &meta, true, &acct)?
        };
        let sock = self.m.cfg.sock.as_ref().map(|s| s.display().to_string()).unwrap_or_default();
        let meta = update_meta(
            d,
            &[("pane", json!(pane)), ("sock", json!(sock)), ("focus", json!(focus)), ("stopped", json!(false)), ("buffered", json!(false)), ("account", json!(acct))],
        )?;
        self.forget_ended(ctx, &meta, name);
        o.out(&["STARTED", name, meta["session_id"].as_str().unwrap_or(""), "tui", &pane.to_string()]);
        if codex {
            o.out(&["AGENT", name, "codex", meta["permission_mode"].as_str().unwrap_or("-")]);
        }
        if let Some(own) = &own {
            o.out(&["WORKER_ACCOUNT", name, own]);
        }
        // `stop` took the worker out of its focus: a resumed one is owned again
        match self.register(ctx, o, meta["session_id"].as_str().unwrap_or(""), name) {
            Err(e) if restoring => o.out(&["NOTICE", &e.0]),
            r => r?,
        }
        if !brief.is_empty() {
            self.first_message(o, name, d, &meta, &brief)?;
        }
        Ok(())
    }

    // -- worker_stop ---------------------------------------------------------------------------------------------------------
    pub(crate) fn stop(&self, ctx: &CallCtx, a: &Value, o: &mut Out) -> R<()> {
        let name = req(a, "name")?;
        let _lock = self.worker_lock(name)?;
        let d = self.dir(name)?;
        let meta = load_meta(&d)?;
        self.check_owner(ctx, a, name, &meta)?;
        let sid = meta["session_id"].as_str().unwrap_or("-");
        if flag(a, "keep") {
            // only drop ownership: the pane keeps running, for the user to watch or steer
            self.disown(ctx, o, &meta);
            o.out(&["NOTICE", &format!("worker {name} left its focus; its pane keeps running (`focus` own takes it back)")]);
            return Ok(());
        }
        // a stop closes the pane for good: the board's Done column keeps the worker by what the master says it did
        let summary = clean_summary(&redact(&clean_summary(sarg(a, "summary").unwrap_or(""))));
        if summary.is_empty() {
            return Err(BErr(format!(
                "worker_stop needs summary: 1-3 sentences on what worker {name} did and the result (the Done column shows it); to only drop ownership of a running pane pass keep=true instead"
            )));
        }
        let info = self.pane_info(&meta);
        let (how, status) = match &info {
            Some(i) if i["proc"] == "dead" => ("ended", i["exit_status"].as_i64()),
            _ => ("stopped", None),
        };
        if let Err(e) = self.record_ended(ctx, &meta, name, &summary, how, status) {
            o.out(&["NOTICE", &format!("worker {name}: its summary is not kept for the board: {}", e.0)]);
        }
        if is_cloud(&meta) && !truthy(&meta["stopped"]) {
            self.leave_cloud(ctx, o, name, &d, &meta);
        }
        self.kill_pane(&meta);
        update_meta(&d, &[("stopped", json!(true))])?;
        o.out(&["WORKER_STOPPED", name, sid]);
        if let Ok(fid) = self.my_focus(ctx) {
            for (id, kind, text) in self.linked_items(&fid, name, sid) {
                o.out(&["ITEM_LINKED", &id, &kind, &text]);
            }
        }
        self.disown(ctx, o, &meta);
        Ok(())
    }

    /// The open items of focus `fid` about a stopped worker, as (id, kind, text): the `ITEM_LINKED` lines, for the master to close or keep.
    fn linked_items(&self, fid: &str, name: &str, sid: &str) -> Vec<(String, String, String)> {
        let Ok(notes) = ma_notes::Notes::open(&self.root().display().to_string()) else { return vec![] };
        notes.items_view(fid).items.into_iter().filter(|i| i.is_linked(name, sid)).map(|i| (i.id, i.kind, i.text)).collect()
    }

    /// The focus a worker's ended record is kept in: the one it was started in, else the caller's.
    fn done_focus(&self, ctx: &CallCtx, meta: &Value) -> R<String> {
        match meta["focus"].as_str().filter(|s| !s.is_empty()) {
            Some(f) => Ok(f.to_string()),
            None => self.my_focus(ctx),
        }
    }

    /// Keep a stopped worker for the board (focus/<id>/done.json) and tell the board's watch.
    fn record_ended(&self, ctx: &CallCtx, meta: &Value, name: &str, summary: &str, how: &str, status: Option<i64>) -> R<()> {
        let fid = self.done_focus(ctx, meta)?;
        let ended_ms = (unix_now() * 1000.0) as u64;
        crate::done::record(&self.root(), &fid, ma_proto::EndedWorker { name: name.to_string(), summary: summary.to_string(), ended_ms, how: how.to_string(), status })?;
        self.nudge();
        Ok(())
    }

    /// A worker that runs again is no ended one any more.
    pub(crate) fn forget_ended(&self, ctx: &CallCtx, meta: &Value, name: &str) {
        if let Ok(fid) = self.done_focus(ctx, meta) {
            if crate::done::forget(&self.root(), &fid, name).unwrap_or(false) {
                self.nudge();
            }
        }
    }

    pub(crate) fn nudge(&self) {
        if let Some(n) = &self.nudge {
            n();
        }
    }

    // -- worker_read ---------------------------------------------------------------------------------------------------------
    pub(crate) fn read(&self, ctx: &CallCtx, a: &Value, o: &mut Out) -> R<()> {
        let name = req(a, "name")?;
        let d = self.dir(name)?;
        let meta = load_meta(&d)?;
        self.check_owner(ctx, a, name, &meta)?;
        let (state, _) = self.state_and_busy(&meta);
        let lines = a.get("lines").and_then(|v| v.as_u64()).map(|n| n as usize);
        let shown;
        match sarg(a, "mode").unwrap_or("screen") {
            "history" => {
                let path = self.transcript(&meta);
                if path.is_none() {
                    return Err(BErr(format!("no transcript for session {} yet", meta["session_id"].as_str().unwrap_or(""))));
                }
                let (records, offset) = match lines {
                    // the last N records of the whole transcript; the read mark stays
                    Some(n) => {
                        let (all, off) = new_records(path.as_deref(), 0);
                        let skip = all.len().saturating_sub(n);
                        (all.into_iter().skip(skip).collect::<Vec<_>>(), off)
                    }
                    // what is new since the last read
                    None => new_records(path.as_deref(), meta["read_off"].as_u64().unwrap_or(0)),
                };
                let rendered = render(name, &records);
                shown = records.len();
                o.lines.extend(rendered);
                if lines.is_none() {
                    update_meta(&d, &[("read_off", json!(offset))])?;
                }
            }
            "turn" => {
                match last_finished_turn(self.transcript(&meta).as_deref()) {
                    Some((text, interrupted)) => {
                        o.lines.extend(report_lines(name, false, &text));
                        if interrupted {
                            o.out(&["NOTICE", name, "interrupted: the turn was cut short with Esc; the text above is what it said so far"]);
                        }
                    }
                    None => o.out(&["NOTICE", &format!("worker {name} has no finished turn yet")]),
                }
                shown = 0;
            }
            _ => {
                if self.pane_info(&meta).is_none() {
                    return Err(BErr(format!("worker {name} is {state}: no screen; `worker.py read --name {name} --history` shows its transcript")));
                }
                let pane = meta["pane"].as_u64().and_then(|p| self.m.pane(p as u32).ok());
                let asks = || pane.as_ref().and_then(|p| p.ask());
                let before = asks();
                // a question is shown whole: the whole screen at least, however few lines were asked for
                let want = lines.unwrap_or(60);
                let want = match (&before, &pane) {
                    (Some(_), Some(p)) => want.max(p.state()["size"][0].as_u64().unwrap_or(0) as usize),
                    _ => want,
                };
                let text = redact(&self.screen_text(&meta, want, true));
                let mut n = 0;
                for line in text.trim_end().lines() {
                    o.out(&["SCREEN", name, &one_line(line.trim_end())]);
                    n += 1;
                }
                shown = n;
                // the id only when the same question stood before and after the lines above were taken
                if let (Some(a), Some(b)) = (before, asks()) {
                    if a.id == b.id {
                        o.out(&["ASK", name, &a.id]);
                    }
                }
            }
        }
        o.out(&["READ", name, state, &format!("lines={shown}")]);
        Ok(())
    }

    // -- status, results (for master_status and the events lane) -----------------------------------------------------------
    /// The window workers a restart takes along (what the skill's `resume --all` took): started by this window (a pane of that name exists)
    /// and not stopped, whether the claude in it is running, waits on a dialog or has ended. Not the stopped ones, not the gone ones.
    pub fn taken_along(&self) -> Vec<(String, String)> {
        let mut v: Vec<_> = self.snapshot_workers().into_iter().map(|w| (w.name, w.cwd)).collect();
        v.sort();
        v
    }

    /// `CLI_WORKER` lines (and `PANE_GONE` / `NEEDS_USER` after one that needs it) of every window worker of the notes folder.
    pub fn status_text(&self, only: Option<&str>) -> String {
        self.status_text_for(only, None)
    }

    /// As `status_text`, with the focus `mine` that asks: a dead worker of another focus gets `PANE_GONE_OTHER`, not a `PANE_GONE` hint
    /// that suggests `worker_start` / `worker_stop` (both refused by [`Self::check_owner`]). `None`: do not tell focuses apart.
    pub fn status_text_for(&self, only: Option<&str>, mine: Option<&str>) -> String {
        let mut o = Out::new(self.cfg.words);
        o.lines = self.status_lines_for(only, mine);
        o.finish(None).text
    }

    /// Without `only`, the stopped workers (nothing to do about them) are one `STOPPED_WORKERS` line with the latest names.
    pub fn status_lines(&self, only: Option<&str>) -> Vec<String> {
        self.status_lines_for(only, None)
    }

    pub fn status_lines_for(&self, only: Option<&str>, mine: Option<&str>) -> Vec<String> {
        let root = self.root().join("workers");
        let mut names: Vec<String> = match only {
            Some(n) => vec![n.to_string()],
            None => std::fs::read_dir(&root).map(|rd| rd.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default(),
        };
        names.sort();
        let mut out = Out::new(self.cfg.words);
        let mut stopped = vec![];
        for n in names {
            let Ok(d) = self.dir(&n) else { continue };
            let Ok(Some(meta)) = load_json(&meta_path(&d)) else { continue };
            if !in_window(&meta) {
                continue;
            }
            let (state, busy) = self.state_and_busy(&meta);
            if state == "stopped" && only.is_none() {
                // meta.json was last written when the worker stopped
                stopped.push((std::fs::metadata(meta_path(&d)).and_then(|m| m.modified()).ok(), n));
                continue;
            }
            let age = file_age(self.transcript(&meta).as_deref());
            let last = if age < 1e8 { age as i64 } else { age_seconds(meta["started"].as_str()).min(1e9) as i64 };
            let acct = match meta.get("account") {
                _ if own_account(&meta).is_some() => one_line(own_account(&meta).unwrap_or("")),
                None => "?".to_string(),
                Some(v) => match v.as_str().unwrap_or("") {
                    "" => "default".into(),
                    s => Path::new(s.trim_end_matches('/')).file_name().map_or("default".into(), |f| f.to_string_lossy().into_owned()),
                },
            };
            let sid = meta["session_id"].as_str().filter(|s| !s.is_empty()).unwrap_or("-");
            out.out(&[
                "CLI_WORKER", &n, state, meta["backend"].as_str().unwrap_or("tui"), &meta["pane"].as_u64().map_or("-".to_string(), |p| p.to_string()),
                meta["cwd"].as_str().unwrap_or("-"), sid, &format!("busy={}", if busy { "yes" } else { "no" }), &format!("last={last}s"), &format!("acct={acct}"),
            ]);
            if let Some(r) = meta["rule"].as_str().filter(|r| !r.is_empty()) {
                out.out(&["WORKER_RULE", &n, r, meta["rule_text"].as_str().unwrap_or("")]);
            }
            if is_codex(&meta) {
                out.out(&["AGENT", &n, "codex", meta["permission_mode"].as_str().unwrap_or("-")]);
            }
            if is_cloud(&meta) {
                let problem = self.dir(&n).map(|d| crate::cloud::State::load(&d).problem).unwrap_or_default();
                out.out(&["CLOUD", &n, meta["url"].as_str().unwrap_or("-"), &problem]);
            }
            if state == "dead" || state == "gone" {
                match (mine, self.owner_focus(&meta)) {
                    (Some(m), Some(o)) if o != m => out.out(&["PANE_GONE_OTHER", &n, state, &o]),
                    _ => out.out(&["PANE_GONE", &n, state]),
                }
            } else if state == "dialog" {
                let ui = self.pane_info(&meta).and_then(|i| i["ui"].as_str().map(String::from));
                self.needs_dialog(&mut out, &n, ui.as_deref(), truthy(&meta["buffered"]));
            }
        }
        if !stopped.is_empty() {
            stopped.sort_by(|a, b| b.cmp(a));
            let recent: Vec<&str> = stopped.iter().take(5).map(|s| s.1.as_str()).collect();
            out.out(&["STOPPED_WORKERS", &stopped.len().to_string(), &format!("recent: {}", recent.join(", "))]);
        }
        out.lines
    }

    /// The turn that ended since the last call (the skill's `wait`, without waiting): (text, interrupted), the read mark moved.
    pub fn take_result(&self, name: &str) -> R<Option<(String, bool)>> {
        let d = self.dir(name)?;
        let meta = load_meta(&d)?;
        let (_, busy) = self.state_and_busy(&meta);
        if busy {
            return Ok(None);
        }
        match turn_end(self.transcript(&meta).as_deref(), meta["wait_off"].as_u64().unwrap_or(0)) {
            Some((end, text, interrupted)) => {
                update_meta(&d, &[("wait_off", json!(end))])?;
                Ok(Some((text, interrupted)))
            }
            None => Ok(None),
        }
    }

    // -- jobs ---------------------------------------------------------------------------------------------------------------------
    /// A `job` worker's Stop: report, then stop the pane (unless keep). Off the hook's thread: stopping waits for the process.
    pub(crate) fn job_stop(self: &Arc<Self>, pane: u32) {
        let Ok(rd) = std::fs::read_dir(self.root().join("workers")) else { return };
        for e in rd.filter_map(|e| e.ok()) {
            let Ok(Some(meta)) = load_json(&meta_path(&e.path())) else { continue };
            if in_window(&meta) && meta["pane"].as_u64() == Some(pane as u64) && truthy(&meta["job"]) && !truthy(&meta["stopped"]) && !truthy(&meta["job_done"]) {
                let (me, name) = (self.clone(), e.file_name().to_string_lossy().into_owned());
                std::thread::spawn(move || me.finish_job(&name));
                return;
            }
        }
    }

    fn finish_job(&self, name: &str) {
        let end = Instant::now() + Duration::from_secs(15);
        let result = loop {
            match self.take_result(name) {
                Ok(Some(r)) => break r,
                Ok(None) if Instant::now() < end => std::thread::sleep(ms(200)),
                _ => return,
            }
        };
        let Ok(d) = self.dir(name) else { return };
        let Ok(_lock) = self.worker_lock(name) else { return };
        let Ok(meta) = update_meta(&d, &[("job_done", json!(true))]) else { return };
        self.events.job_report(name, &redact(&result.0), result.1, ends_on_report(self.transcript(&meta).as_deref()));
        if !truthy(&meta["job_keep"]) {
            let sid = meta["session_id"].as_str().unwrap_or("-");
            let ctx = CallCtx { role: ma_proto::tool::Role::Master, pane: self.m.master.load(std::sync::atomic::Ordering::SeqCst) };
            // nobody calls worker_stop for a job, so this is where the master hears which items were about it
            let linked = self.done_focus(&ctx, &meta).map(|fid| self.linked_items(&fid, name, sid)).unwrap_or_default();
            self.events.job_closed(name, sid, &linked);
        }
        if !truthy(&meta["job_keep"]) {
            let ctx = CallCtx { role: ma_proto::tool::Role::Master, pane: self.m.master.load(std::sync::atomic::Ordering::SeqCst) };
            // nobody calls worker_stop for a job: its report is what the board's Done column shows for it
            let report = clean_summary(&redact(&clean_summary(&result.0)));
            let summary = if report.is_empty() { "(the job's report was empty)" } else { report.as_str() };
            let _ = self.record_ended(&ctx, &meta, name, summary, "stopped", None);
            let _ = update_meta(&d, &[("stopped", json!(true))]);
            self.kill_pane(&meta);
            self.disown(&ctx, &mut Out::new(self.cfg.words), &meta);
        }
    }

    // -- worker_view -------------------------------------------------------------------------------------------------------------
    fn layout(&self, action: &str, pane: Option<u32>) -> R<Value> {
        let local = self.m.layout.lock().unwrap().as_ref().map(|f| f(action, pane));
        match local {
            Some(r) => r,
            None => self.m.remote_layout(action, pane),
        }
        .map_err(BErr)
    }

    pub(crate) fn view(&self, ctx: &CallCtx, a: &Value, o: &mut Out) -> R<()> {
        let action = req(a, "action")?;
        match action {
            "show" | "hide" => {
                let r = self.layout(if action == "hide" { "column_hide" } else { "column_show" }, None)?;
                let was = r["was_visible"].as_bool().unwrap_or(false);
                let tag = if action == "hide" { "VIEWER_DETACHED" } else if was { "VIEWER_ATTACHED" } else { "VIEWER_OPENED" };
                o.out(&[tag, "master-agent window"]);
            }
            "focused" => {
                let r = self.layout("info", None)?;
                let id = r["focus"].as_u64().ok_or_else(|| BErr::new("the window did not say which pane has the focus"))? as u32;
                let who = if id == ctx.pane { "master".to_string() } else { self.m.pane(id).map(|p| p.name.clone()).unwrap_or_else(|_| "?".into()) };
                o.out(&["FOCUSED", &who, &id.to_string()]);
            }
            "zoom" | "focus" => {
                let name = req(a, "name").map_err(|_| BErr(format!("{action} needs name: the worker to {action}")))?;
                let meta = load_meta(&self.dir(name)?)?;
                self.check_owner(ctx, a, name, &meta)?;
                let Some(pane) = self.pane_info(&meta).map(|i| i["pane"].as_u64().unwrap_or(0) as u32) else {
                    return Err(BErr(format!("worker {name} has no pane (it is {}): `worker.py resume --name {name}` continues it", self.state_and_busy(&meta).0)));
                };
                self.layout(action, Some(pane))?;
                o.out(&["LAYOUT", action, name]);
            }
            // changes the window now; the user's own saved choice (key or click) is never written from here
            // `rail` (the old second arrangement, no longer in the schema) is the dashboard: a master's saved prompt may still send it
            "grid" | "dashboard" | "rail" => {
                let (ctl, shown) = if action == "grid" { ("arrange_grid", "grid") } else { ("arrange_dashboard", "dashboard") };
                self.layout(ctl, None)?;
                o.out(&["LAYOUT", shown, "-"]);
            }
            "rebalance" => {
                self.layout("rebalance", None)?;
                o.out(&["LAYOUT", "rebalance", "-"]);
            }
            other => return Err(BErr(format!("unknown action: {other}"))),
        }
        Ok(())
    }

    // -- focus -------------------------------------------------------------------------------------------------------------------
    pub(crate) fn focus(&self, ctx: &CallCtx, a: &Value, o: &mut Out) -> R<()> {
        let action = req(a, "action")?;
        let notes = |r: Result<Vec<String>, String>, o: &mut Out| -> R<()> {
            o.lines.extend(r.map_err(BErr)?);
            Ok(())
        };
        match action {
            "claim" => {
                let (name, paths) = (req(a, "name")?, list(a, "claim"));
                if paths.is_empty() {
                    return Err(BErr::new("claim needs claim: the paths or areas the worker will edit"));
                }
                notes(self.notes.claim(ctx, name, &paths), o)
            }
            "release" => notes(self.notes.release(ctx, req(a, "name")?), o),
            "own" | "move" => {
                let name = req(a, "name")?;
                let meta = load_meta(&self.dir(name)?)?;
                let sid = meta["session_id"].as_str().unwrap_or("");
                if sid.is_empty() {
                    return Err(BErr(format!("worker {name} has no session")));
                }
                let worker = [format!("cli_{sid}"), sid.to_string()].into_iter().find(|w| self.notes.owner_of(w).is_some()).unwrap_or(format!("cli_{sid}"));
                if action == "own" {
                    // by hand, when the hooks missed a PR (worker_prs.rs records the ones a worker's own gh / glab command opened)
                    let (prs, docs) = (numbers(a, "pr")?, numbers(a, "docs_pr")?);
                    return notes(self.notes.own_prs(ctx, &worker, Some(name), &prs, &docs), o);
                }
                let to = req(a, "to").map_err(|_| BErr::new("move needs to: the focus to hand the worker to"))?;
                if let Some(src) = self.notes.owner_of(&worker) {
                    if src != self.my_focus(ctx)? {
                        self.need_quote(ctx, a, "moving another focus's worker")?;
                    }
                }
                notes(self.notes.move_worker(ctx, &worker, to), o)
            }
            "join" => notes(self.notes.join(ctx, sarg(a, "to")), o),
            "prune" => notes(self.notes.prune(ctx), o),
            other => Err(BErr(format!("unknown action: {other}"))),
        }
    }
}

fn busy_err(name: &str) -> BErr {
    BErr(format!(
        "busy: worker {name} is working; wait for its result (`worker.py wait --name {name}`), or --queue to type it anyway (it joins the running turn: one combined answer); --force when the pane is idle and this is a misdetection"
    ))
}

fn draft_err(name: &str) -> BErr {
    BErr(format!("draft: worker {name}'s input box holds text typed by the user; sending now would mix the two. Wait, or --force appends the message to it"))
}
