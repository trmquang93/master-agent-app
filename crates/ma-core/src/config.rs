use crate::detect::Timing;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    /// this executable: what the hooks run (`master-agent hook <event>`)
    pub exe: PathBuf,
    pub sock: Option<PathBuf>,
    pub token: Option<String>,
    /// the outer terminal has 24-bit colour: then (only then) the child gets COLORTERM=truecolor
    pub truecolor: bool,
    /// COLORTERM as the outer terminal has it ("truecolor" / "24bit"); the child gets it when truecolor is on
    pub colorterm: Option<String>,
    /// the window passes the links a pane prints (OSC 8) on to its terminal: then (only then) the child gets FORCE_HYPERLINK=1, because the
    /// variables that would tell claude the terminal has links are dropped from its environment
    pub hyperlinks: bool,
    /// TERM for the child; None = xterm-256color (the emulator, not the outer terminal, is what the child talks to)
    pub term: Option<String>,
    /// the outer terminal's own colours, asked once at start: the answers to the child's OSC 10/11/12/4 queries
    pub colors: std::sync::Arc<std::sync::RwLock<crate::palette::TermColors>>,
    pub scrollback: usize,
    pub default_size: (u16, u16),
    /// between the paste and Enter (worker_tmux PAUSE_S)
    pub paste_pause_ms: u64,
    /// how long a question must have stood unchanged on a pane's screen before somebody away from it is shown it or can answer it (ms)
    pub question_settle_ms: u64,
    /// how long a send waits for proof that the turn started (worker_tmux SUBMIT_WAIT_S)
    pub ack_wait_ms: u64,
    /// SIGTERM -> SIGKILL grace on kill
    pub kill_grace_ms: u64,
    /// the master's claude also runs `master-agent wait-events` in the background: the window's events wake it instead of being typed
    pub wake_events: bool,
    pub timing: Timing,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            exe: ma_proto::exe_path().unwrap_or_else(|_| PathBuf::from("master-agent")),
            sock: None,
            token: None,
            truecolor: true,
            hyperlinks: false,
            colorterm: None,
            term: None,
            colors: Default::default(),
            scrollback: 10_000,
            default_size: (40, 120),
            paste_pause_ms: 400,
            question_settle_ms: 250,
            ack_wait_ms: 3000,
            kill_grace_ms: 3000,
            wake_events: false,
            timing: Timing::default(),
        }
    }
}

/// Variables that name the outer terminal: the child must not assume iTerm/Ghostty/tmux features.
pub fn is_terminal_identity(k: &str) -> bool {
    const PREFIX: [&str; 11] = ["TERM_", "ITERM", "LC_TERMINAL", "TMUX", "KITTY_", "WEZTERM_", "GHOSTTY_", "ALACRITTY_", "VTE_", "WT_", "TERMINFO"];
    k == "TERM" || k == "COLORTERM" || PREFIX.iter().any(|p| k.starts_with(p))
}
