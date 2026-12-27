//! What differs between the coding agents a pane runs. Claude Code's own rules stay where they were (ma-core's detector, ma-master's
//! transcript reader); this crate holds the seam ([`Screens`], [`Caps`]) and the Codex side of it: screen, hooks, transcript, launch.
pub use ma_proto::{AgentKind, Ui};

pub mod codex;

/// What an agent can do beyond running in a pane. A capability that is off is refused or hidden with a plain reason, never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// the session id is chosen at launch
    pub preassign_id: bool,
    /// `Ctrl+S` sets a typed draft aside and brings it back
    pub prompt_stash: bool,
    /// the window can change model and effort through the agent's own menu
    pub model_menu: bool,
    /// its transcript says who typed a prompt: without it nothing is ever called the user's
    pub proves_user_typed: bool,
    /// sessions belong to an account the window can tell and switch
    pub accounts: bool,
    pub cloud: bool,
}

pub fn caps(kind: AgentKind) -> Caps {
    match kind {
        AgentKind::Claude => Caps { preassign_id: true, prompt_stash: true, model_menu: true, proves_user_typed: true, accounts: true, cloud: true },
        AgentKind::Codex => Caps { preassign_id: false, prompt_stash: false, model_menu: false, proves_user_typed: false, accounts: false, cloud: false },
    }
}

/// One choice of a dialog: `n` is its number when the dialog numbers them, `cursor` whether the highlight is on it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogOption {
    pub n: Option<u32>,
    pub text: String,
    pub cursor: bool,
}

/// One cell of the screen, as far as a draft needs it: its text and whether it is dim.
pub type CellAt<'a> = dyn Fn(usize, usize) -> Option<(String, bool)> + 'a;

/// What an agent's screen says. `rows` are the visible lines, top first.
pub trait Screens: Sync {
    /// Which dialog only a person answers is on screen.
    fn dialog_kind(&self, rows: &[String]) -> Option<Ui>;
    /// Its question line, else "".
    fn title(&self, rows: &[String], ui: Ui) -> String;
    /// Its choices; empty (never a guess) when they cannot be read for certain.
    fn options(&self, rows: &[String], ui: Ui) -> Vec<DialogOption>;
    /// What it asks about, and whether all of it is on screen.
    fn body(&self, rows: &[String], ui: Ui) -> (Vec<String>, bool);
    /// The input box is on screen (a dialog or a menu takes its place).
    fn input_box(&self, rows: &[String]) -> bool;
    /// What the input box holds, without its marker.
    fn box_text(&self, rows: &[String]) -> String;
    /// Text typed and not sent, which is not the dim placeholder.
    fn draft(&self, rows: &[String], cell: &CellAt) -> bool;
    /// The screen shows a turn at work.
    fn busy(&self, rows: &[String]) -> bool;
}
