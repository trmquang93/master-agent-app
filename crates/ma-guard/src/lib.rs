//! Gates of the master-agent tool layer: pure logic, no server wiring.
//!
//! * [`quote`]: the `user_quote` gate. A quote is accepted only when it matches a prompt the USER typed in the master pane
//!   (fed from the UserPromptSubmit hook through [`quote::PromptLedger`]); text the TUI typed itself and event envelopes never count.
//! * [`redact`]: secret redaction of tool output and event text (the skill's rules, ported, plus a few more).
//! * [`master_guard`] + [`bash`]: the opt-in master guard (default OFF): `permissions.deny` for the edit tools and a PreToolUse
//!   Bash write guard, as a settings fragment to merge into the shim's `--settings`.

pub mod bash;
pub mod master_guard;
pub mod quote;
pub mod redact;

pub use master_guard::{apply_master_guard, bash_hook, enabled, finish, finish_args, guard_fragment, hook_command_for};
pub use quote::{MemLedger, PromptLedger, QuoteError, QuoteGate, TypedCheck};
pub use redact::{excerpt, one_line, redact, Redacting};
