//! The window's side of "one account per piece of work" (see ma-master's account.rs): who a saved command is signed in to, the gate on
//! everything that would `--resume` after a restart or a crash, and the account box's switch (the master is opened again with another
//! saved command; nothing of the old account is resumed).
use crate::commands::{config_path, Store};
use crate::restart::{Manifest, ENV_RESUME_LINE, TOOLS};
use ma_core::account::{self, Seen, Status, Who};
use ma_core::Manager;
use ma_master::account_resume::{Fork, Move, Plan};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

fn shell() -> String {
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into())
}

/// The words of a command line up to its first flag: `auth status` is put after them (a flag that takes several values would swallow it).
pub fn probe_line(line: &str) -> String {
    let (mut quote, mut before, mut escaped) = (None, ' ', false);
    for (i, c) in line.char_indices() {
        if !escaped && quote.is_none() && c == '-' && before.is_whitespace() {
            return line[..i].trim_end().to_string();
        }
        match (escaped, quote, c) {
            (true, ..) => escaped = false,
            (_, None | Some('"'), '\\') => escaped = true,
            (_, None, '\'' | '"') => quote = Some(c),
            (_, Some(q), c) if c == q => quote = None,
            _ => {}
        }
        before = c;
    }
    line.trim().to_string()
}

/// Another harness: it has no `auth status` of this kind, and is not asked.
fn another_harness(line: &str) -> bool {
    let word = probe_line(line).split_whitespace().find(|w| !w.contains('=')).map(|w| w.rsplit('/').next().unwrap_or(w).to_string());
    word.is_some_and(|w| ["codex", "gemini", "opencode", "aider", "cursor-agent", "amp", "grok", "droid"].contains(&w.as_str()))
}

fn line_status(line: &str) -> Option<Status> {
    if another_harness(line) {
        return None;
    }
    account::line_status(&shell(), &probe_line(line))
}

/// `worker_start account=<name>`: who the saved command `name` is signed in to.
pub fn saved_account(name: &str) -> Result<Status, String> {
    let entries = store().entries;
    let Some(e) = entries.iter().find(|e| e.name.eq_ignore_ascii_case(name)) else {
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        return Err(format!("account: no saved command `{name}` (the saved ones: {})", names.join(", ")));
    };
    line_status(&e.line).ok_or_else(|| format!("account: `{name}` did not say which account it is signed in to"))
}

/// Before saved work is brought back (restart, "Resume the last work"): when the command it will run with is signed in to another
/// account, the master's session is taken out of `mf` (no `--resume`), and so are the old account's workers (closed, with a reference
/// file and one ACCOUNT message). Same account, or no way to tell: `mf` is left as it is. `claude`: the `-- <cmd>` of this window.
/// When something can be resumed on the new account, the user is asked first: [`Gate::ask`], to be run once the master's pane is there.
pub fn gate(m: &Arc<Manager>, claude: &[String], mf: &mut Manifest) -> Gate {
    let none = Gate { switched: false, ask: None };
    let Some(tools) = TOOLS.get() else { return none };
    let w = &tools.workers;
    let names: Vec<String> = mf.workers.iter().map(|w| w.name.clone()).collect();
    let master_org = mf.sid.as_ref().and_then(|sid| w.master_org(sid, mf.transcript.as_deref()));
    // nothing here names an account: nothing to compare, nothing is asked
    if mf.who.is_none() && master_org.is_none() && !w.names_an_account(&names) {
        return none;
    }
    let status = if claude.is_empty() {
        mf.line.as_deref().and_then(line_status)
    } else {
        claude.first().filter(|c| std::path::Path::new(c).file_name().is_some_and(|n| n == "claude")).and_then(|_| account::argv_status(&claude[..1]))
    };
    let Some(status) = status else { return none };
    let Some(now) = status.who.clone() else { return none };
    *m.master_seen.lock().unwrap() = Some(Seen { who: now.clone(), ..Default::default() });
    let master_changed = mf.sid.is_some()
        && match &mf.who {
            Some(old) => old.id != now.id,
            None => master_org.as_ref().is_some_and(|org| *org != now.org),
        };
    let (old, same): (Vec<_>, Vec<_>) = std::mem::take(&mut mf.workers).into_iter().partition(|s| w.any_foreign(std::slice::from_ref(&s.name), &now));
    mf.workers = same;
    if !master_changed && old.is_empty() {
        return none;
    }
    let left = master_changed.then(|| Seen {
        who: mf.who.take().unwrap_or_default(),
        sid: mf.sid.take().unwrap_or_default(),
        transcript: mf.transcript.take().unwrap_or_default(),
    });
    mf.master_cut &= !master_changed;
    let name = mf.line.as_deref().and_then(command_name);
    let mv = Move { who: now, account: config_dir(&status), label: name.clone().unwrap_or_default(), email: status.email, left, saved: old };
    if let Some(plan) = askable(w, &status.config_dir, &mv) {
        // nothing starts claude on the new account before the answer
        let line = if claude.is_empty() { mf.line.take() } else { None };
        let ask = Ask { mv, plan, name, line, claude: claude.to_vec() };
        return Gate { switched: master_changed, ask: Some(ask) };
    }
    match w.account_switch(&mv.who, mv.left.as_ref(), &mv.saved) {
        Ok(lines) => tools.events.account_switched(name.as_deref(), lines),
        Err(e) => m.notify(None, format!("another account: the old work is not resumed, but {e}"), "error".into()),
    }
    Gate { switched: master_changed, ask: None }
}

pub struct Gate {
    /// the master's session is another account's
    pub switched: bool,
    pub ask: Option<Ask>,
}

/// A question that waits for the master pane to exist.
pub struct Ask {
    mv: Move,
    plan: Plan,
    name: Option<String>,
    /// the home screen's command (taken out of the manifest so nothing runs before the answer)
    line: Option<String>,
    claude: Vec<String>,
}

impl Ask {
    pub fn run(self, m: &Arc<Manager>) {
        let Some(tools) = TOOLS.get() else { return };
        let id = m.master.load(Ordering::SeqCst);
        let Ok(master) = m.pane(id) else { return };
        let mut spec = master.st.lock().unwrap().spec.clone();
        // `-- <cmd>`: the pane was started with the plain command
        if self.line.is_none() && !self.claude.is_empty() {
            spec.argv = self.claude.clone();
        }
        let open = open_master(m, spec.argv, spec.env, self.line, self.name.clone(), self.claude.is_empty());
        let (events, name) = (tools.events.clone(), self.name);
        tools.workers.ask_and_move(self.mv, self.plan, Some(id), Some(open), said(events, name));
    }
}

/// Where the lines of the ACCOUNT message go: held for the new claude while the master is being opened again, else told at once.
fn said(events: ma_master::EventsLayer, to: Option<String>) -> ma_master::account_resume::Said {
    Box::new(move |lines, reopening| match reopening {
        true => events.account_switched(to.as_deref(), lines),
        false => events.account_told(to.as_deref(), lines),
    })
}

/// Its CLAUDE_CONFIG_DIR as a pane's environment says it: "" for the default folder, which must not be named (claude keeps more there).
fn config_dir(status: &Status) -> String {
    let default = std::env::var("HOME").map(|h| format!("{h}/.claude")).unwrap_or_default();
    if status.config_dir == default { String::new() } else { status.config_dir.clone() }
}

/// A claude that does not say where its sessions live is not resumed on: there is nowhere to copy to.
fn askable(w: &ma_master::WorkerLayer, config_dir: &str, mv: &Move) -> Option<Plan> {
    (!config_dir.is_empty()).then(|| w.resume_plan(mv)).flatten()
}

/// The master opened again: `argv` / `env` as it was started, with the home screen's command `line` (`home`) or the `-- <cmd>` in `argv`.
fn open_master(m: &Arc<Manager>, argv: Vec<String>, env: BTreeMap<String, String>, line: Option<String>, name: Option<String>, home: bool) -> ma_master::account_resume::OpenMaster {
    let weak = Arc::downgrade(m);
    Box::new(move |fork: Option<&Fork>| {
        let m = weak.upgrade().ok_or("the window is ending")?;
        let id = m.master.load(Ordering::SeqCst);
        let master = m.pane(id).map_err(|e| e.msg)?;
        let (mut argv, mut env) = (argv.clone(), env.clone());
        let plain = env.clone();
        if let (true, Some(line)) = (home, &line) {
            let args = fork.map(|f| format!(" {}", f.args().join(" "))).unwrap_or_default();
            env.insert(ENV_RESUME_LINE.into(), format!("{line}{args}"));
        } else if let (false, Some(f)) = (home, fork) {
            argv = crate::restart::with_resume(&argv, None);
            argv.extend(f.args());
        }
        if fork.is_none() {
            crate::resume::forget_master();
        }
        m.respawn(id, argv, Some(env), None).map_err(|e| e.msg)?;
        master.st.lock().unwrap().spec.env = plain;
        if let (None, Some(name)) = (fork, &name) {
            let mut store = store();
            if let Some(i) = store.entries.iter().position(|e| e.name == *name) {
                store.used(i);
            }
        }
        Ok(())
    })
}

fn store() -> Store {
    Store::load(config_path(&|k| std::env::var(k).ok()))
}

fn command_name(line: &str) -> Option<String> {
    store().entries.into_iter().find(|e| e.line == line).map(|e| e.name)
}

/// The account box of this window (`Manager::account_action`), for the window's own box and for a device. `shim`: the home screen's
/// folder, when the master pane runs its script (which can be given another command).
pub fn install(m: &Arc<Manager>, shim: Option<&std::path::Path>) {
    let weak = Arc::downgrade(m);
    let choice = shim.map(|s| s.join("home-choice"));
    let one = Arc::new(Mutex::new(()));
    let wait = Arc::new(Mutex::new(Waiting::default()));
    *m.account_hook.lock().unwrap() = Some(Arc::new(move |args: &Value| {
        let m = weak.upgrade().ok_or("the window is ending")?;
        let Some(choice) = &choice else {
            return Err("switching needs the home screen: this window was started with -- <cmd>".into());
        };
        let name = || args["name"].as_str().unwrap_or("");
        match args["action"].as_str() {
            // looked at twice a second: it must not wait for a switch in progress
            Some("state") => Ok(state(&m, choice, &wait.lock().unwrap())),
            Some("cancel") => {
                wait.lock().unwrap().end(&m);
                Ok(json!({}))
            }
            Some("list") => {
                let _one = one.lock().unwrap();
                Ok(list(&m))
            }
            Some("switch") => {
                let _one = one.lock().unwrap();
                switch(&m, name())
            }
            Some("ask") => ask(&m, &one, &wait, name(), args["running"].as_str().unwrap_or("")),
            _ => Err("account: list, switch, ask, cancel or state".into()),
        }
    }));
}

/// A switch a device asked for that waits for the busy panes.
#[derive(Default)]
struct Waiting {
    name: Option<String>,
    /// why the last waited-for switch did nothing
    note: String,
    /// one wait's own number: a given-up wait's thread sees it changed and ends
    turn: u64,
    was_draining: bool,
}

impl Waiting {
    /// The wait is over (or given up): sends go through again.
    fn end(&mut self, m: &Manager) {
        self.turn += 1;
        if self.name.take().is_some() {
            m.draining.store(self.was_draining, Ordering::SeqCst);
        }
    }
}

/// The panes a switch would cut mid-turn (a cloud worker's turn goes on at claude.ai).
fn busy(m: &Manager) -> Vec<String> {
    let master = m.master.load(Ordering::SeqCst);
    let mut panes = m.panes();
    panes.sort_by_key(|p| p.id);
    panes
        .iter()
        .filter(|p| {
            let s = p.state();
            // (a worker with an account of its own is not cut by a switch)
            s["ui"] == "busy" && s["cloud"] != true && s["account"].is_null()
        })
        .map(|p| if p.id == master { "master".to_string() } else { p.name.clone() })
        .collect()
}

fn state(m: &Manager, choice: &std::path::Path, w: &Waiting) -> Value {
    let line = std::fs::read_to_string(choice).ok().and_then(|t| t.lines().next().map(|l| l.trim().to_string()));
    let mut v = json!({"name": line.and_then(|l| command_name(&l)).unwrap_or_default()});
    if let Some(to) = &w.name {
        v["waiting"] = to.as_str().into();
        v["busy"] = busy(m).into();
    }
    if !w.note.is_empty() {
        v["note"] = w.note.as_str().into();
    }
    v
}

/// A device's switch. With panes busy, `running` says what the user chose: "cut" them, "wait" for them, or "" (not asked yet).
fn ask(m: &Arc<Manager>, one: &Arc<Mutex<()>>, wait: &Arc<Mutex<Waiting>>, name: &str, running: &str) -> Result<Value, String> {
    let lock = one.lock().unwrap();
    if let Some(to) = &wait.lock().unwrap().name {
        return Err(format!("already waiting to switch to {to}: cancel that first"));
    }
    wait.lock().unwrap().note.clear();
    // what would refuse the switch refuses it now, not after the wait
    let target = target(m, name)?;
    let busy_now = busy(m);
    if busy_now.is_empty() || running == "cut" {
        return go(m, target);
    }
    if running != "wait" {
        return Ok(json!({"busy": busy_now}));
    }
    let turn = {
        let mut w = wait.lock().unwrap();
        w.turn += 1;
        w.name = Some(name.to_string());
        // nothing new is sent meanwhile, as the window's own box does
        w.was_draining = m.draining.swap(true, Ordering::SeqCst);
        w.turn
    };
    drop(lock);
    let (weak, one, wait, name) = (Arc::downgrade(m), one.clone(), wait.clone(), name.to_string());
    let cap = std::env::var("MASTER_AGENT_RESTART_WAIT_S").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(600.0);
    std::thread::spawn(move || {
        let since = std::time::Instant::now();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(200));
            let Some(m) = weak.upgrade().filter(|m| !m.shutdown.load(Ordering::SeqCst)) else { return };
            let _one = one.lock().unwrap();
            let late = since.elapsed().as_secs_f64() >= cap;
            {
                let mut w = wait.lock().unwrap();
                if w.turn != turn {
                    return;
                }
                if !late && !busy(&m).is_empty() {
                    continue;
                }
                w.end(&m);
            }
            let done = match late {
                true => Err("gave up waiting for the busy panes".to_string()),
                false => switch(&m, &name),
            };
            if let Err(e) = done {
                m.notify(None, format!("not switched to {name}: {e}"), "error".into());
                wait.lock().unwrap().note = format!("Not switched to {name}: {e}");
            }
            return;
        }
    });
    Ok(json!({"waiting": true}))
}

/// The saved commands and who each is signed in to (asked at once, side by side).
fn list(m: &Manager) -> Value {
    let store = store();
    let current = m.master_who();
    let asked: Vec<_> = store.entries.iter().map(|e| e.line.clone()).map(|l| std::thread::spawn(move || (another_harness(&l), line_status(&l)))).collect();
    let rows: Vec<Value> = store
        .entries
        .iter()
        .zip(asked)
        .map(|(e, t)| {
            let (other, st) = t.join().unwrap_or((false, None));
            let state = match st.as_ref().map(|s| &s.who) {
                Some(Some(who)) if current.as_ref().is_some_and(|c| c.id == who.id) => "current",
                Some(Some(_)) => "other",
                Some(None) => "signed_out",
                None if other => "unsupported",
                None => "no_answer",
            };
            let st = st.unwrap_or_default();
            json!({"name": e.name, "line": e.line, "email": st.email, "plan": st.plan, "state": state})
        })
        .collect();
    json!({"rows": rows})
}

/// Where a switch goes: the saved command and the account it is signed in to.
struct Target {
    name: String,
    line: String,
    status: Status,
    who: Who,
}

/// Everything that can refuse a switch, before anything changes.
fn target(m: &Manager, name: &str) -> Result<Target, String> {
    let line = store().entries.into_iter().find(|e| e.name == name).map(|e| e.line).ok_or_else(|| format!("no saved command {name}"))?;
    if m.asking_account.load(Ordering::SeqCst) {
        return Err("answer the account question first; nothing changed".into());
    }
    let status = line_status(&line).ok_or_else(|| format!("{name} did not say which account it is signed in to; nothing changed"))?;
    let who: Who = status.who.clone().ok_or_else(|| format!("{name} is not logged in: run /login with that command first; nothing changed"))?;
    if m.master_who().is_some_and(|c| c.id == who.id) {
        return Err(format!("{name} is the account the master already uses; nothing changed"));
    }
    Ok(Target { name: name.to_string(), line, status, who })
}

/// Open the master again with the saved command `name`.
fn switch(m: &Arc<Manager>, name: &str) -> Result<Value, String> {
    let t = target(m, name)?;
    go(m, t)
}

fn go(m: &Arc<Manager>, Target { name, line, status, who }: Target) -> Result<Value, String> {
    let name = name.as_str();
    let mut store = store();
    let i = store.entries.iter().position(|e| e.name == name).ok_or_else(|| format!("no saved command {name}"))?;
    let tools = TOOLS.get().ok_or("this window has no tools")?;
    let master = m.pane(m.master.load(Ordering::SeqCst)).map_err(|e| e.msg)?;
    let left = m.master_seen.lock().unwrap().clone().filter(|s| !s.sid.is_empty());
    let spec = master.st.lock().unwrap().spec.clone();
    let mv = Move { who: who.clone(), account: config_dir(&status), label: name.to_string(), email: status.email.clone(), left: left.clone(), saved: vec![] };
    if let Some(plan) = askable(&tools.workers, &status.config_dir, &mv) {
        store.used(i);
        let open = open_master(m, spec.argv, spec.env, Some(line), Some(name.to_string()), true);
        let (events, to) = (tools.events.clone(), name.to_string());
        tools.workers.ask_and_move(mv, plan, Some(master.id), Some(open), said(events, Some(to)));
        return Ok(json!({"name": name, "asked": true}));
    }
    // (a reference file that cannot be written ends it here, with every worker still running)
    let lines = tools.workers.account_switch(&who, left.as_ref(), &[])?;
    // before the new claude starts: its first hook then finds the account it expects
    *m.master_seen.lock().unwrap() = Some(Seen { who, ..Default::default() });
    crate::resume::forget_master();
    tools.events.account_switched(Some(name), lines);
    let mut env = spec.env.clone();
    env.insert(ENV_RESUME_LINE.into(), line);
    m.respawn(master.id, spec.argv, Some(env), None).map_err(|e| format!("the master did not start again: {}", e.msg))?;
    master.st.lock().unwrap().spec.env = spec.env;
    store.used(i);
    Ok(json!({"name": name}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_status_goes_in_front_of_the_first_flag() {
        for (line, want) in [
            ("claude", "claude"),
            ("claude --dangerously-skip-permissions --add-dir /x", "claude"),
            ("CLAUDE_CONFIG_DIR=~/.claude-b claude -c", "CLAUDE_CONFIG_DIR=~/.claude-b claude"),
            ("CLAUDE_CONFIG_DIR=\"/a -b\" claude", "CLAUDE_CONFIG_DIR=\"/a -b\" claude"),
            ("my-claude", "my-claude"),
        ] {
            assert_eq!(probe_line(line), want, "{line}");
        }
        assert!(another_harness("codex --yolo") && another_harness("X=1 /opt/bin/gemini"));
        assert!(!another_harness("claude") && !another_harness("cl-tr"));
    }
}
