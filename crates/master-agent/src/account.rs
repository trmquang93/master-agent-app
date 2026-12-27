//! The window's side of "one account per piece of work" (see ma-master's account.rs): who a saved command is signed in to, the gate on
//! everything that would `--resume` after a restart or a crash, and the account box's switch (the master is opened again with another
//! saved command; nothing of the old account is resumed).
use crate::commands::{config_path, Store};
use crate::restart::{Manifest, ENV_RESUME_LINE, TOOLS};
use ma_core::account::{self, Seen, Status, Who};
use ma_core::Manager;
use serde_json::{json, Value};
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

/// Before saved work is brought back (restart, "Resume the last work"): when the command it will run with is signed in to another
/// account, the master's session is taken out of `mf` (no `--resume`), and so are the old account's workers (closed, with a reference
/// file and one ACCOUNT message). Same account, or no way to tell: `mf` is left as it is. `claude`: the `-- <cmd>` of this window.
pub fn gate(m: &Arc<Manager>, claude: &[String], mf: &mut Manifest) -> bool {
    let Some(tools) = TOOLS.get() else { return false };
    let w = &tools.workers;
    let names: Vec<String> = mf.workers.iter().map(|w| w.name.clone()).collect();
    let master_org = mf.sid.as_ref().and_then(|sid| w.master_org(sid, mf.transcript.as_deref()));
    // nothing here names an account: nothing to compare, nothing is asked
    if mf.who.is_none() && master_org.is_none() && !w.names_an_account(&names) {
        return false;
    }
    let status = if claude.is_empty() {
        mf.line.as_deref().and_then(line_status)
    } else {
        claude.first().filter(|c| std::path::Path::new(c).file_name().is_some_and(|n| n == "claude")).and_then(|_| account::argv_status(&claude[..1]))
    };
    let Some(now) = status.and_then(|s| s.who) else { return false };
    *m.master_seen.lock().unwrap() = Some(Seen { who: now.clone(), ..Default::default() });
    let master_changed = mf.sid.is_some()
        && match &mf.who {
            Some(old) => old.id != now.id,
            None => master_org.as_ref().is_some_and(|org| *org != now.org),
        };
    let (old, same): (Vec<_>, Vec<_>) = std::mem::take(&mut mf.workers).into_iter().partition(|s| w.any_foreign(std::slice::from_ref(&s.name), &now));
    mf.workers = same;
    if !master_changed && old.is_empty() {
        return false;
    }
    let left = master_changed.then(|| Seen {
        who: mf.who.take().unwrap_or_default(),
        sid: mf.sid.take().unwrap_or_default(),
        transcript: mf.transcript.take().unwrap_or_default(),
    });
    mf.master_cut &= !master_changed;
    let name = mf.line.as_deref().and_then(command_name);
    match w.account_switch(&now, left.as_ref(), &old) {
        Ok(lines) => tools.events.account_switched(name.as_deref(), lines),
        Err(e) => m.notify(None, format!("another account: the old work is not resumed, but {e}"), "error".into()),
    }
    master_changed
}

fn store() -> Store {
    Store::load(config_path(&|k| std::env::var(k).ok()))
}

fn command_name(line: &str) -> Option<String> {
    store().entries.into_iter().find(|e| e.line == line).map(|e| e.name)
}

/// The account box of this window (`Manager::account_action`). `home`: the master pane runs the home screen's script, which can be
/// given another command.
pub fn install(m: &Arc<Manager>, home: bool) {
    let weak = Arc::downgrade(m);
    let one = Mutex::new(());
    *m.account_hook.lock().unwrap() = Some(Arc::new(move |args: &Value| {
        let m = weak.upgrade().ok_or("the window is ending")?;
        if !home {
            return Err("switching needs the home screen: this window was started with -- <cmd>".into());
        }
        let _one = one.lock().unwrap();
        match args["action"].as_str() {
            Some("list") => Ok(list(&m)),
            Some("switch") => switch(&m, args["name"].as_str().unwrap_or("")),
            _ => Err("account: list or switch".into()),
        }
    }));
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

/// Open the master again with the saved command `name`. Everything that can refuse comes before anything changes.
fn switch(m: &Arc<Manager>, name: &str) -> Result<Value, String> {
    let mut store = store();
    let i = store.entries.iter().position(|e| e.name == name).ok_or_else(|| format!("no saved command {name}"))?;
    let line = store.entries[i].line.clone();
    let tools = TOOLS.get().ok_or("this window has no tools")?;
    let master = m.pane(m.master.load(Ordering::SeqCst)).map_err(|e| e.msg)?;
    let status = line_status(&line).ok_or_else(|| format!("{name} did not say which account it is signed in to; nothing changed"))?;
    let who: Who = status.who.ok_or_else(|| format!("{name} is not logged in: run /login with that command first; nothing changed"))?;
    if m.master_who().is_some_and(|c| c.id == who.id) {
        return Err(format!("{name} is the account the master already uses; nothing changed"));
    }
    let left = m.master_seen.lock().unwrap().clone().filter(|s| !s.sid.is_empty());
    // (a reference file that cannot be written ends it here, with every worker still running)
    let lines = tools.workers.account_switch(&who, left.as_ref(), &[])?;
    // before the new claude starts: its first hook then finds the account it expects
    *m.master_seen.lock().unwrap() = Some(Seen { who, ..Default::default() });
    crate::resume::forget_master();
    tools.events.account_switched(Some(name), lines);
    let spec = master.st.lock().unwrap().spec.clone();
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
