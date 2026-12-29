pub mod account;
pub mod config;
pub mod desktop;
pub mod detect;
pub mod handoff;
pub mod keys;
pub mod manager;
pub mod model_use;
pub mod palette;
pub mod picker;
pub mod pane;
pub mod procenv;
pub mod pty;
pub mod question;
pub mod responder;
pub mod screen;
pub mod server;
pub mod tap;
pub mod mirror;

/// The title (OSC 2) the master pane's prompt script sets while the home screen is up (and sets back to something else before it runs a command):
/// the window reads it to know that the master pane is the home screen, with no claude in it yet or any more.
pub const HOME_TITLE: &str = "master-agent: home";

pub use config::Config;
pub use manager::{Manager, UiEvent};
