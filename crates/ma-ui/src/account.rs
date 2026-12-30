//! The account box (`prefix a`): the saved commands with who each is signed in to, and the switch to one of them. The window only asks
//! (`Manager::account_action`, on a thread of its own: each command is run to say who it is) and draws.
use crossbeam_channel::Receiver;
use ratatui::crossterm::event::KeyCode;
use serde_json::{json, Value};
use std::time::Instant;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub email: String,
    pub plan: String,
    /// "current" | "other" | "signed_out" | "unsupported" | "no_answer"
    pub state: String,
}

#[derive(Debug, PartialEq)]
pub enum Step {
    Choose,
    /// some panes were in a turn when the user pressed Enter: wait for them, or cut them.
    /// The names are kept so the box never shows an empty list when they finish meanwhile.
    Busy(Vec<String>),
    Wait(Instant),
    Switching,
}

/// What a key asks of the window.
#[derive(Debug, PartialEq, Eq)]
pub enum Act {
    Nothing,
    Close,
    /// stop new sends and switch at the first idle moment
    Wait,
    /// (the wait is given up)
    Unwait,
    Switch(String),
}

pub struct View {
    /// None: still asking
    pub rows: Option<Result<Vec<Row>, String>>,
    pub sel: usize,
    pub step: Step,
    /// why the last choice did nothing
    pub note: String,
    pub rx: Option<Receiver<Result<Value, String>>>,
}

pub fn rows(v: &Value) -> Vec<Row> {
    let s = |r: &Value, k: &str| r[k].as_str().unwrap_or("").to_string();
    v["rows"].as_array().map(|a| a.iter().map(|r| Row { name: s(r, "name"), email: s(r, "email"), plan: s(r, "plan"), state: s(r, "state") }).collect()).unwrap_or_default()
}

pub fn switch_args(name: &str) -> Value {
    json!({"action": "switch", "name": name})
}

fn why(state: &str) -> &'static str {
    match state {
        "current" => "in use",
        "signed_out" => "not logged in: /login with that command first",
        "unsupported" => "unsupported",
        "no_answer" => "did not say who it is signed in as",
        _ => "",
    }
}

impl View {
    pub fn new() -> View {
        View { rows: None, sel: 0, step: Step::Choose, note: String::new(), rx: None }
    }

    /// The list arrived: the choice starts on the first command that can be switched to.
    pub fn listed(&mut self, r: Result<Value, String>) {
        let r = r.map(|v| rows(&v));
        self.sel = r.as_ref().ok().and_then(|rows| rows.iter().position(|x| x.state == "other")).unwrap_or(0);
        self.rows = Some(r);
    }

    fn list(&self) -> &[Row] {
        self.rows.as_ref().and_then(|r| r.as_ref().ok()).map_or(&[], Vec::as_slice)
    }

    fn chosen(&self) -> String {
        self.list().get(self.sel).map(|r| r.name.clone()).unwrap_or_default()
    }

    pub fn key(&mut self, k: KeyCode, busy: &[String]) -> Act {
        match (&self.step, k) {
            (Step::Switching, _) => {}
            (Step::Wait(_), KeyCode::Esc) => return Act::Unwait,
            (Step::Wait(_), _) => {}
            (_, KeyCode::Esc | KeyCode::Char('q')) => return Act::Close,
            (Step::Choose, KeyCode::Up | KeyCode::Char('k')) => self.sel = self.sel.saturating_sub(1),
            (Step::Choose, KeyCode::Down | KeyCode::Char('j')) => self.sel = (self.sel + 1).min(self.list().len().saturating_sub(1)),
            (Step::Choose, KeyCode::Enter) => {
                let Some(r) = self.list().get(self.sel) else { return Act::Nothing };
                if r.state != "other" {
                    self.note = format!("{}: {}", r.name, why(&r.state));
                } else if !busy.is_empty() {
                    self.step = Step::Busy(busy.to_vec());
                } else {
                    self.step = Step::Switching;
                    return Act::Switch(self.chosen());
                }
            }
            (Step::Busy(_), KeyCode::Enter | KeyCode::Char('w')) => {
                self.step = Step::Wait(Instant::now());
                return Act::Wait;
            }
            (Step::Busy(_), KeyCode::Char('c')) => {
                self.step = Step::Switching;
                return Act::Switch(self.chosen());
            }
            _ => {}
        }
        Act::Nothing
    }

    /// The waited-for panes are idle (or the busy ones finished before the user chose): the switch.
    pub fn idle(&mut self) -> Act {
        match self.step {
            Step::Wait(_) | Step::Busy(_) => {
                self.step = Step::Switching;
                Act::Switch(self.chosen())
            }
            _ => Act::Nothing,
        }
    }

    pub fn lines(&self, busy: &[String]) -> Vec<String> {
        let mut l = vec![];
        match &self.rows {
            None => l.push("asking each saved command who it is signed in to…".to_string()),
            Some(Err(e)) => l.push(e.clone()),
            Some(Ok(rows)) => {
                let now = rows.iter().find(|r| r.state == "current").map(|r| [r.name.as_str(), r.plan.as_str(), r.email.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · "));
                l.push(format!("now: {}", now.unwrap_or_else(|| "not known".into())));
                l.push(String::new());
                let width = rows.iter().map(|r| r.name.chars().count()).max().unwrap_or(0);
                for (i, r) in rows.iter().enumerate() {
                    let who = if r.state == "other" { format!("{} {}", r.plan, r.email).trim().to_string() } else { why(&r.state).to_string() };
                    l.push(format!("{} {:width$}  {who}", if i == self.sel { "❯" } else { " " }, r.name));
                }
            }
        }
        l.push(String::new());
        match &self.step {
            Step::Choose => {
                if !self.note.is_empty() {
                    l.push(self.note.clone());
                }
                l.push("Enter  switch; you are asked before anything is resumed   Esc  close".into());
            }
            Step::Busy(names) => {
                l.push(format!("Busy: {}.", names.join(", ")));
                l.push("w  wait for them, then switch   c  cut them now   Esc  cancel".into());
            }
            Step::Wait(_) => l.push(format!("Waiting for {}; nothing new is sent meanwhile.   Esc  cancel", busy.join(", "))),
            Step::Switching => l.push(format!("Switching to {}…", self.chosen())),
        }
        l
    }
}

impl Default for View {
    fn default() -> View {
        View::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        let mut v = View::new();
        let row = |n: &str, s: &str| json!({"name": n, "email": format!("{n}@x.io"), "plan": "max", "state": s});
        v.listed(Ok(json!({"rows": [row("a", "current"), row("b", "other"), row("c", "signed_out")]})));
        v
    }

    #[test]
    fn only_another_signed_in_account_can_be_switched_to_and_busy_panes_are_asked_about() {
        let busy = ["ana".to_string()];
        let mut v = view();
        assert_eq!(v.sel, 1);
        v.key(KeyCode::Down, &[]);
        assert_eq!(v.key(KeyCode::Enter, &[]), Act::Nothing, "not logged in: nothing happens");
        assert!(v.lines(&[]).iter().any(|l| l.contains("/login with that command first")));
        v.key(KeyCode::Up, &[]);
        assert_eq!(v.key(KeyCode::Enter, &[]), Act::Switch("b".into()));
        let mut v = view();
        assert_eq!(v.key(KeyCode::Enter, &busy), Act::Nothing);
        assert!(v.lines(&[]).iter().any(|l| l == "Busy: ana."), "the names stay while they finish");
        assert_eq!(v.key(KeyCode::Enter, &[]), Act::Wait, "waiting is the default");
        assert_eq!(v.key(KeyCode::Char('c'), &[]), Act::Nothing);
        assert_eq!(v.idle(), Act::Switch("b".into()));
        let mut v = view();
        v.key(KeyCode::Enter, &busy);
        assert_eq!(v.idle(), Act::Switch("b".into()), "nothing left to cut: the switch goes on");
        let mut v = view();
        v.key(KeyCode::Enter, &busy);
        assert_eq!(v.key(KeyCode::Char('c'), &[]), Act::Switch("b".into()));
        let l = view().lines(&[]);
        assert_eq!(l[0], "now: a · max · a@x.io");
    }
}
