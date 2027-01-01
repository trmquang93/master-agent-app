//! Wire types of the master-agent control socket: JSON lines, one request per line, one reply per request.
//! Request: {"id":N,"op":"...",...}  Reply: {"id":N,"ok":true,...} | {"id":N,"ok":false,"error":"text","code":"..."}
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub mod tool;

pub const PROTO: u32 = 1;

/// The path of this program's file, to start it again. Linux reads it from /proc/self/exe, which gets " (deleted)" appended once the file
/// was replaced (an update installed over it); macOS keeps the plain path. The plain path is the new file, which is what to run.
pub fn exe_path() -> std::io::Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    #[cfg(target_os = "linux")]
    if !exe.exists() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        if let Some(plain) = exe.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
            return Ok(std::ffi::OsString::from_vec(plain.to_vec()).into());
        }
    }
    Ok(exe)
}

/// Error codes (the "code" field of a failed reply). Python maps them to its ERROR texts.
pub mod code {
    pub const BAD_REQUEST: &str = "bad_request";
    pub const UNAUTHORIZED: &str = "unauthorized";
    /// The request was NOT looked at: the window is handing its panes to a daemon; the client sends it again (it reaches the daemon).
    pub const HANDOFF: &str = "handoff";
    pub const PROTO_MISMATCH: &str = "proto_mismatch";
    pub const NO_PANE: &str = "no_pane";
    pub const DEAD: &str = "dead";
    pub const DIALOG: &str = "dialog";
    pub const BUSY: &str = "busy";
    pub const DRAFT: &str = "draft";
    pub const NOT_SUBMITTED: &str = "not_submitted";
    pub const NO_HOLD: &str = "no_hold";
    pub const SPAWN_FAILED: &str = "spawn_failed";
    pub const INTERNAL: &str = "internal";
    /// the caller's role may not call this tool (a worker calling a master tool)
    pub const FORBIDDEN: &str = "forbidden";
    pub const UNKNOWN_TOOL: &str = "unknown_tool";
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Envelope {
    #[serde(default)]
    pub id: Value,
    #[serde(flatten)]
    pub req: Request,
}

/// Which coding agent runs in a pane. Absent (saved state, older peers) is Claude Code.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    #[default]
    Claude,
    Codex,
}

impl AgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
        }
    }
    pub fn is_claude(&self) -> bool {
        *self == AgentKind::Claude
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct SpawnReq {
    pub name: String,
    pub argv: Vec<String>,
    pub cwd: String,
    /// The complete environment of the child (Python scrubs it); the server only adds TERM and its own variables.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub rows: Option<u16>,
    pub cols: Option<u16>,
    /// Run when the child exits; "{status}" in an argument is replaced by the exit status.
    pub on_exit: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "AgentKind::is_claude")]
    pub agent: AgentKind,
    /// The session id the window knows this pane by, for an agent that chooses its own (Codex): its hooks are told under this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// `version`: the client's binary version (0.5.0 daemons ignore it: no deny_unknown_fields); None from a client that does not send it
    Hello {
        proto: u32,
        token: Option<String>,
        #[serde(default)]
        version: Option<String>,
    },
    Spawn(SpawnReq),
    Respawn { pane: u32, argv: Vec<String>, env: Option<BTreeMap<String, String>>, cwd: Option<String> },
    State { pane: u32 },
    List {},
    Send {
        pane: u32,
        msg_id: Option<String>,
        #[serde(default)]
        text: String,
        #[serde(default)]
        queue: bool,
        #[serde(default)]
        force: bool,
        /// Type the text held by `hold` instead of `text`.
        #[serde(default)]
        buffered: bool,
    },
    Hold { pane: u32, text: String },
    Screen {
        pane: u32,
        #[serde(default = "default_lines")]
        lines: usize,
        #[serde(default)]
        scrollback: bool,
    },
    Kill {
        pane: u32,
        #[serde(default = "yes")]
        remove: bool,
        #[serde(default)]
        drop_hold: bool,
    },
    /// UI: show/hide the worker column, focus, zoom (answered by the UI process; the headless server says unsupported).
    Layout { action: String, pane: Option<u32> },
    Notify { pane: Option<u32>, text: String, #[serde(default)] level: String },
    /// A UI client takes over the screens: the reply carries every pane's snapshot, then this connection streams
    /// {"ev":"out"|"added"|"removed"|"exit"|"reset"|"state"|"notify"|"alert"|"layout"|"bye",...} lines until it closes.
    /// `terminal`: the client's terminal by name, when notifications can go through it ({"ev":"alert","rid","title","body","until"}, answered by a
    /// layout_reply); a client that does not say gets no such event.
    Attach { #[serde(default)] terminal: Option<String> },
    /// Raw bytes (base64) from the attached UI's keyboard to a pane.
    Input { pane: u32, data: String },
    Resize { pane: u32, rows: u16, cols: u16 },
    /// The attached UI's answer to a streamed {"ev":"layout","rid":N}.
    LayoutReply { rid: u64, #[serde(default)] result: Value, error: Option<String> },
    /// The attached terminal's own colours (a serialised ma_core TermColors), for the child's OSC 10/11/12/4 queries.
    Colors { colors: Value },
    /// End the daemon and every pane in it. `restart`: the window will start master-agent again (the daemon writes what it needs to
    /// the restart manifest first, see master-agent's restart.rs).
    Shutdown {
        #[serde(default)]
        restart: bool,
    },
    /// UI: a restart waits for the busy panes (`on`), or no longer does. While on, nothing new is sent to a pane (tools and events).
    Drain { on: bool },
    /// UI: ask the window's updater for something: "check" (now), "auto_on", "auto_off", "dismiss" (the version on offer). The answer is the
    /// {"ev":"update",...} event (also in the attach reply as "update"): {"state": idle|checking|downloading|installed|notice|failed|disabled,
    /// "version", "cmd", "note", "error", "auto", "running", "last_check", "dismissed"}.
    Update { action: String },
    /// Home screen: resume the last saved work of this window's folder (master session, workers, cut turns). The answer says what: {"sid","line","workers"}.
    ResumeLast {},
    /// The account box: `{"action":"list"}` (the saved commands and who each is signed in to), `{"action":"switch","name":..}` (the master is
    /// opened again with that command).
    Account { args: Value },
    /// Who am I: the role by process ancestry of the caller (no token needed): {"role","pane"}, or unauthorized when the caller
    /// descends from no pane (a connection that said hello with the token is then the master).
    Whoami {},
    /// Call a tool of the surface (ma_proto::tool::defs) as the caller's role. Reply {"text","is_error"}; "forbidden" when the
    /// role may not call it. No token: the role comes from the caller's process ancestry.
    Tool { name: String, #[serde(default)] args: Value },
    /// One window to another on this Mac (the tool `masters`, docs/masters.md). No token: the caller's process is the credential, and one that
    /// runs in a pane of any window is refused. Reply {..} (what ToolLayer::peer answered).
    Peer { #[serde(default)] args: Value },
    /// From `master-agent hook <event>` (run by claude): no token needed, the pane id says which pane. Reply {} or {"reply": HookReply}.
    Hook { pane: u32, event: String, #[serde(default)] payload: Value },
}

fn default_lines() -> usize {
    60
}
fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Proc {
    Alive,
    Dead,
    Gone,
}

/// What the pane's UI shows (see the detector for the precedence).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Ui {
    /// no input box yet (starting up, or the screen is not recognised)
    Starting,
    Idle,
    Busy,
    /// the folder-trust question: the tool never answers it
    Trust,
    /// any other dialog the tool never answers (bypass notice, ...)
    Dialog,
    /// a tool-permission question
    Permission,
    /// "Another Claude session sent a message" style hold
    Held,
}

/// One open item of the master's focus, as the board shows it. `kind`: ask (waits on the user), wait (waits on something else), later (parked).
/// `session` is the worker id of the focus ("cli_<sid>", or empty); `worker` is that worker's name in focus.json (empty when it has none).
/// `since` is ISO local time; `due` is "YYYY-MM-DD" or "YYYY-MM-DD HH:MM", or empty.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenItem {
    pub id: String,
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub worker: String,
    #[serde(default)]
    pub since: String,
    #[serde(default)]
    pub due: String,
}

/// A worker that was stopped with `worker_stop` (and a summary): what the Done column shows for it after its pane is gone. `ended_ms` is the
/// unix time in milliseconds; `how` is "stopped" (the pane ran until the tool stopped it) or "ended" (it had ended by itself, `status` says how).
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct EndedWorker {
    pub name: String,
    pub summary: String,
    #[serde(default)]
    pub ended_ms: u64,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub status: Option<i64>,
}

/// The open items of the focus the master is attached to: the `{"ev":"items",...}` event and the `"items"` field of the attach reply.
/// `focus` is None while the master holds no focus (or there is no notes folder yet): no items, nothing to read.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardItems {
    #[serde(default)]
    pub focus: Option<String>,
    #[serde(default)]
    pub items: Vec<OpenItem>,
    /// rows of the hand-written open-items.legacy.md (counted, not listed)
    #[serde(default)]
    pub legacy: u32,
    /// items.json exists but cannot be read
    #[serde(default)]
    pub unreadable: bool,
    /// the workers of this focus that were stopped with a summary, newest first (focus/<id>/done.json): the Done column's cards without a pane
    #[serde(default)]
    pub done: Vec<EndedWorker>,
}

pub fn ok(id: &Value, mut fields: Value) -> Value {
    if let Value::Object(m) = &mut fields {
        m.insert("id".into(), id.clone());
        m.insert("ok".into(), Value::Bool(true));
        return fields;
    }
    json!({"id": id, "ok": true})
}

pub fn err(id: &Value, code: &str, msg: impl std::fmt::Display) -> Value {
    json!({"id": id, "ok": false, "error": msg.to_string(), "code": code})
}
