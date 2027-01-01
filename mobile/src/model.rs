//! What the hub says, as the app keeps it. Unknown fields are ignored; missing ones have their empty value.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Opt {
    /// null for a choice the Mac's screen does not number (a trust dialog's).
    pub n: Option<u64>,
    pub text: String,
    pub cursor: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Ask {
    pub id: String,
    /// `permission`, `trust`, `dialog`, `held`.
    pub kind: String,
    pub title: String,
    pub body: Vec<String>,
    pub options: Vec<Opt>,
    /// `cut`, `redacted` or `unseen`: the Mac cannot show this phone all that an answer would approve. It may only cancel.
    pub blind: String,
    /// claude's question tool: what to draw instead of the screen's lines; `options` are its rows. None from an older Mac, and for every
    /// other kind of question.
    pub form: Option<Form>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Form {
    /// one per question of a call with several; empty for one question
    pub tabs: Vec<FormTab>,
    /// which of them is shown (`tabs.len()`: the review page); None when the Mac cannot tell
    pub at: Option<usize>,
    pub question: String,
    pub header: String,
    pub multi: bool,
    pub review: bool,
    pub rows: Vec<FormRow>,
    /// what stands in the text field
    pub text: String,
    pub answers: Vec<FormAnswer>,
    /// the longest typed answer the pane on the Mac can take here (0: [`Form::LONGEST`])
    pub max: usize,
}

impl Form {
    /// The longest typed answer a Mac takes (docs/hub/protocol.md); `max` is a shorter one.
    pub const LONGEST: usize = 2000;

    pub fn longest(&self) -> usize {
        if self.max > 0 { self.max.min(Self::LONGEST) } else { Self::LONGEST }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FormTab {
    pub h: String,
    pub done: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FormRow {
    /// `choice`, `other` (type something), `next`, `submit`, `cancel`
    pub kind: String,
    pub label: String,
    pub desc: String,
    pub on: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FormAnswer {
    pub h: String,
    pub a: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Pane {
    pub pane: u64,
    pub name: String,
    pub role: String,
    pub proc: String,
    pub ui: String,
    /// How long `ui` has been so, at the master's `at`.
    pub since_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    pub exit_status: Value,
    pub line: String,
    pub title: String,
    pub draft: Value,
    pub held: Value,
    pub chat: bool,
    pub ask: Option<Ask>,
    /// The master's last finished turn, as the hub told it to the notification; None for a worker.
    pub stop: Option<String>,
    /// The last line of the master's latest answer; None for a worker, before any answer, and from an older Mac.
    pub said: Option<String>,
    /// What the session runs on, as claude's status line says it; None from an older Mac, or before claude has said.
    pub model: Option<ModelUse>,
    /// The prompt claude suggests next, while its box shows one; None from an older Mac. Never stored: chat text is not.
    #[serde(skip_serializing)]
    pub suggestion: Option<Suggestion>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Suggestion {
    pub text: String,
    /// the prompts submitted before it: the same words suggested after a later turn are a new suggestion
    pub turn: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelUse {
    pub id: String,
    pub name: String,
    pub effort: Option<String>,
}

/// One model the account offers, as the Mac lists it for a pane.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ModelChoice {
    pub value: String,
    pub id: String,
    pub name: String,
    pub desc: String,
    pub efforts: Vec<String>,
    /// listed under "More models"
    pub more: bool,
}

/// The biggest file a window takes, on the Mac's network and through the relay.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FileLimits {
    pub max: u64,
    pub relay_max: u64,
}

/// The command the master runs, and a switch that waits for working panes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    /// "" when the Mac does not know it
    pub name: String,
    pub waiting: Option<String>,
    pub busy: Vec<String>,
    /// why a waited-for switch did nothing
    pub note: String,
}

/// One saved command of the Mac with who it is signed in to.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AccountRow {
    pub name: String,
    pub plan: String,
    /// masked by the Mac
    pub email: String,
    /// `current`, `other`, `signed_out`, `unsupported` or `no_answer`
    pub state: String,
}

/// An effort level as claude writes it.
pub fn effort_name(e: &str) -> &str {
    match e {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "xHigh",
        "max" => "Max",
        other => other,
    }
}

impl Pane {
    pub fn alive(&self) -> bool {
        self.proc != "dead" && self.proc != "gone"
    }
    pub fn busy(&self) -> bool {
        self.alive() && self.ask.is_none() && matches!(self.ui.as_str(), "busy" | "starting")
    }
    /// Stopped on something that waits for the person.
    fn stopped(&self) -> bool {
        self.alive() && matches!(self.ui.as_str(), "trust" | "dialog" | "permission" | "held")
    }
}

impl Ask {
    /// Names what the question says, not its id. A Mac up to 0.12.0 gives one question a new id each time claude's dot blinks, and
    /// claude counts down inside a dialog of a session nobody sits at: neither makes it another question.
    pub fn content(&self) -> u64 {
        let mut h = DefaultHasher::new();
        (&self.kind, &self.title).hash(&mut h);
        for l in still(&self.body) {
            // which line the highlight stands on is drawn, not what the card says: a key that moves it keeps the card where it is
            let l = l.trim_start_matches(['⏺', '●', ' ']);
            let l = l.strip_prefix('❯').map_or(l.to_string(), |rest| format!(" {rest}"));
            l.hash(&mut h);
        }
        h.finish()
    }
}

/// The words the seconds of a countdown follow ("… block this request in 1:59, …", "auto-continue in 19s · …").
const COUNTDOWNS: [&[&str]; 2] = [&["automatically", "block", "this", "request", "in"], &["auto-continue", "in"]];

/// The lines with the time of a countdown left out. Its sentence may be wrapped, so the words before it are read across the lines.
fn still(lines: &[String]) -> Vec<String> {
    let mut said: Vec<&str> = Vec::new();
    lines
        .iter()
        .map(|line| {
            let words = line.split(' ').map(|word| {
                let time = word.starts_with(|c: char| c.is_ascii_digit()) && COUNTDOWNS.iter().any(|before| said.ends_with(before));
                if !word.is_empty() {
                    said.push(word);
                }
                if time { "" } else { word }
            });
            words.collect::<Vec<_>>().join(" ")
        })
        .collect()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    pub id: String,
    /// `ask`, `wait`, `later`, as items.json holds them.
    pub kind: String,
    pub text: String,
    pub session: Value,
    pub worker: Value,
    pub since: String,
    pub due: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Done {
    pub name: String,
    pub summary: String,
    pub ended_ms: u64,
    /// `stopped` by its master, or `ended` by itself before that, with `status`.
    pub how: String,
    pub status: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Master {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub path: String,
    /// The Mac's clock when it said this.
    pub at: u64,
    pub master_pane: u64,
    pub panes: Vec<Pane>,
    pub items: Vec<Item>,
    pub done: Vec<Done>,
    /// There when the window can be opened with another saved command; None from an older Mac: no switch is offered then.
    pub account: Option<Account>,
    /// What the window takes of files; None from an older Mac: only photos are sent then.
    pub files: Option<FileLimits>,
    /// The phone's clock when this arrived.
    pub received: u64,
}

impl Master {
    pub fn pane(&self, n: u64) -> Option<&Pane> {
        self.panes.iter().find(|p| p.pane == n)
    }
    /// A pane still stopped on its question keeps it when this state has none: a Mac up to 0.12.0 withholds a question it does not
    /// recognise for a moment after each blink, and the card came and went with it.
    pub fn keep_questions(&mut self, before: &Master) {
        for p in self.panes.iter_mut().filter(|p| p.ask.is_none() && p.stopped()) {
            p.ask = before.pane(p.pane).filter(|b| b.stopped()).and_then(|b| b.ask.clone());
        }
    }
    pub fn workers(&self) -> impl Iterator<Item = &Pane> {
        self.panes.iter().filter(|p| p.pane != self.master_pane)
    }
    /// How long ago the pane has been as it is, at `now` on the phone.
    pub fn age(&self, p: &Pane, now: u64) -> u64 {
        p.since_ms.or(p.ended_ms).unwrap_or(0) + now.saturating_sub(self.received)
    }
}

/// One line of a chat (`feed`), keyed by (`o`, `i`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub k: String,
    pub o: u64,
    pub i: u64,
    pub text: String,
    pub from: Value,
    pub id: String,
    pub name: String,
    pub cat: String,
    pub target: String,
    pub input: Value,
    pub diff: Value,
    pub todos: Value,
    pub ask: Value,
    /// a picture of a note, and those of a result: `{t, w, h, d}`
    pub pic: Value,
    pub pics: Value,
    /// the other files a message names: `{id, n, size, k, p}`
    pub files: Value,
    pub err: bool,
    /// the text is only its beginning
    pub cut: bool,
    /// an answer that closed its turn
    pub end: bool,
}
