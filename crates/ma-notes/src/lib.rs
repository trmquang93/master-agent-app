//! Notes folder of the master agent: focus, items, memory and claims, over the same files as the
//! `master-agent` skill (focus.py, items.py, memory.py): same paths, JSON keys, flock lock files,
//! tmp + rename writes. Unknown keys and unknown files are preserved byte for byte.
//!
//! Every command returns the skill's `TAG\t...` lines (without the `do <TAG>:` hints, which belong to
//! the tool layer). A refusal is a [`NotesError`]; the skill prints it as `ERROR <message>`.

pub mod claims;
pub mod clock;
pub mod focus;
pub mod items;
pub mod json;
pub mod lock;
pub mod memory;
pub mod pyjson;
pub mod pyutil;
pub mod sessions;
pub mod start;

use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use clock::Clock;
pub use focus::{OwnArgs, SessionsArg};

pub const HEARTBEAT_STALE_S: f64 = 25.0 * 60.0;
pub const WATCH_STALE_S: f64 = 90.0;
pub const LEASE_S: i64 = 5 * 60;
pub const NOTES_TAIL: &str = ".claude/session-bridge-notes";

/// A refusal; the skill prints it as one `ERROR <message>` line and exits 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotesError {
    pub message: String,
    /// Lines the skill had already printed when it refused (`prune`'s NOTICE).
    pub before: Lines,
}

impl std::fmt::Display for NotesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for NotesError {}

impl NotesError {
    pub fn new(message: impl Into<String>) -> NotesError {
        NotesError {
            message: message.into(),
            before: vec![],
        }
    }

    pub(crate) fn after(mut self, before: Lines) -> NotesError {
        self.before = before;
        self
    }

    /// The line the skill prints for this refusal.
    pub fn line(&self) -> String {
        format!("ERROR\t{}", self.message)
    }

    /// Everything the skill printed for the failed command: the lines before the refusal, then `ERROR`.
    pub fn lines(&self) -> Lines {
        let mut all = self.before.clone();
        all.push(self.line());
        all
    }
}

pub type Result<T> = std::result::Result<T, NotesError>;
/// The output lines of a command (tab separated, no trailing newline).
pub type Lines = Vec<String>;

pub fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(NotesError::new(msg))
}

pub(crate) fn io_err(what: &str, path: &Path, e: std::io::Error) -> NotesError {
    NotesError::new(format!("{what} {}: {e}", path.display()))
}

/// `TAG\tfield\t...`: the skill's `out(*fields)`.
#[macro_export]
macro_rules! tl {
    ($($x:expr),+ $(,)?) => { [$(($x).to_string()),+].join("\t") };
}

/// Who runs the commands: the session's bridge id (the skill's `identity()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    pub host: String,
    pub cli: String,
    pub app: String,
}

impl Me {
    pub fn new(host: &str, cli: &str, app: &str) -> Me {
        Me {
            host: host.into(),
            cli: cli.into(),
            app: app.into(),
        }
    }

    /// The skill's `identity()`: CLAUDE_CODE_HOST_SESSION_ID, else `cli_<CLAUDE_CODE_SESSION_ID>`.
    pub fn from_env() -> Result<Me> {
        Me::from_lookup(|k| std::env::var(k).unwrap_or_default())
    }

    /// `from_env` over any variable lookup (empty = unset).
    pub fn from_lookup(get: impl Fn(&str) -> String) -> Result<Me> {
        let host_env = get("CLAUDE_CODE_HOST_SESSION_ID");
        let cli = get("CLAUDE_CODE_SESSION_ID");
        let host = if !host_env.is_empty() {
            host_env
        } else if !cli.is_empty() {
            format!("cli_{cli}")
        } else {
            String::new()
        };
        if host.is_empty() {
            return err("neither CLAUDE_CODE_HOST_SESSION_ID nor CLAUDE_CODE_SESSION_ID is set: run this from a Claude Code session");
        }
        let exec = get("CLAUDE_CODE_EXECPATH");
        let app = regex::Regex::new(r"Application Support/([^/]+)/claude-code/")
            .unwrap()
            .captures(&exec)
            .map(|c| c[1].to_string())
            .unwrap_or_else(|| "unknown".into());
        Ok(Me { host, cli, app })
    }
}

/// Decides when a CLI worker (a pane the notes folder cannot see into) is surely gone.
pub trait WorkerProbe: Send + Sync {
    /// `meta` is the worker's workers/<name>/meta.json. A probe that cannot tell answers false.
    fn ended(&self, meta: &crate::json::Value) -> bool;
}

/// Only `meta.stopped` proves a worker is gone; the tool layer plugs in a probe that asks the panes.
pub struct StoppedOnly;
impl WorkerProbe for StoppedOnly {
    fn ended(&self, meta: &crate::json::Value) -> bool {
        pyutil::truthy(meta.get("stopped").unwrap_or(&crate::json::Value::Null))
    }
}

/// One notes folder: `<project>/.claude/session-bridge-notes`.
#[derive(Clone)]
pub struct Notes {
    pub root: PathBuf,
    pub clock: Clock,
    /// `claude` argv used for `agents --json --all` (BRIDGE_CLAUDE, else `claude`).
    pub claude_cmd: Vec<String>,
    pub home: PathBuf,
    /// CLAUDE_CONFIG_DIR: where transcripts live besides `~/.claude*`.
    pub claude_config_dir: Option<PathBuf>,
    pub probe: Arc<dyn WorkerProbe>,
    /// The folder the caller works in (a master's cwd, real path). Set: new focuses record it and `join`
    /// lists only the focuses of this folder. Unset (the skill's own CLI): every focus of the store.
    pub folder: Option<PathBuf>,
}

impl Notes {
    fn make(root: PathBuf) -> Notes {
        let claude_cmd = match std::env::var("BRIDGE_CLAUDE") {
            Ok(v) if !v.is_empty() => pyutil::shlex_split(&v),
            _ => vec!["claude".to_string()],
        };
        Notes {
            root,
            clock: Clock::System,
            claude_cmd,
            home: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default(),
            claude_config_dir: std::env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            probe: Arc::new(StoppedOnly),
            folder: None,
        }
    }

    /// An existing notes folder (the skill's `notes_dir(arg)`): absolute path with config.json or focus/.
    pub fn open(arg: &str) -> Result<Notes> {
        Ok(Notes::make(start::notes_dir(
            Some(arg),
            Path::new("."),
            false,
        )?))
    }

    /// Like `open`, but a missing folder is accepted at `<project>/.claude/session-bridge-notes` (join, start).
    pub fn open_or_create(arg: &str) -> Result<Notes> {
        Ok(Notes::make(start::notes_dir(
            Some(arg),
            Path::new("."),
            true,
        )?))
    }

    /// The folder of the project that holds `cwd` (main repo root of a worktree).
    pub fn for_project(cwd: &Path, create: bool) -> Result<Notes> {
        Ok(Notes::make(start::notes_dir(None, cwd, create)?))
    }

    /// What the window does when it opens a master in `project`: a project folder that is not a git repository gets its notes
    /// folder and `config.json` made here (Claude and Codex masters alike). A git repo or worktree is left as it was (nothing
    /// made until a master starts), and the home folder or "/" refuses with the text to show the user. Returns the notes folder.
    pub fn ensure_for_master(project: &Path) -> Result<PathBuf> {
        let notes = Notes::for_project(project, true)?;
        if start::repo_root(project).is_none() && !notes.root.join("config.json").is_file() {
            notes.ensure_config()?;
        }
        Ok(notes.root)
    }

    pub fn with_clock(mut self, clock: Clock) -> Notes {
        self.clock = clock;
        self
    }
    /// Scope `join` (listing, ASK) to the focuses of `folder`, and record it in the focuses created from here.
    pub fn with_folder(mut self, folder: &Path) -> Notes {
        self.folder = Some(pyutil::realpath(&folder.to_string_lossy()));
        self
    }
    pub fn with_probe(mut self, probe: Arc<dyn WorkerProbe>) -> Notes {
        self.probe = probe;
        self
    }

    pub(crate) fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }
    pub(crate) fn focus_lock(&self) -> Result<lock::Guard> {
        lock::locked(&self.path("state/focus.lock"), None)
    }
}
