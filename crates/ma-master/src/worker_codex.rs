//! What a Codex worker needs that a Claude worker does not: its command, its permission mode and the window's own profile.
use crate::worker::{Inner, Out};
use crate::worker_files::*;
use crate::worker_tools::{sarg, shlex_split};
use ma_agent::codex::{launch, profile};
use ma_proto::tool::CallCtx;
use ma_proto::AgentKind;
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) use launch::Mode;

/// ui.toml: the mode a Codex worker starts in when the call names none.
const SETTING: &str = "codex_permissions";

pub(crate) fn agent_of(meta: &Value) -> AgentKind {
    serde_json::from_value(meta["agent"].clone()).unwrap_or_default()
}

pub(crate) fn is_codex(meta: &Value) -> bool {
    agent_of(meta) == AgentKind::Codex
}

impl Inner {
    /// BRIDGE_CODEX of the master's environment (split like a shell command), else `codex` on its PATH.
    fn codex_command(&self, env: &BTreeMap<String, String>) -> Vec<String> {
        let mut codex = shlex_split(env.get("BRIDGE_CODEX").map(String::as_str).unwrap_or(""));
        if codex.is_empty() {
            codex = vec!["codex".into()];
        }
        if codex.len() == 1 && !codex[0].contains('/') {
            let path = env.get("PATH").map(String::as_str).unwrap_or("");
            codex[0] = crate::worker_tools::which(&codex[0], path).unwrap_or_else(|| codex[0].clone());
        }
        codex
    }

    /// The user's own default mode.
    fn codex_default(&self) -> R<Mode> {
        let Some(set) = self.cfg.prefs.as_deref().and_then(|p| ma_update::settings::get(p, SETTING)).filter(|v| !v.is_empty()) else {
            return Ok(Mode::default());
        };
        // a mistyped setting must not quietly become a looser one
        Mode::parse(&set).ok_or_else(|| BErr(format!("{SETTING} in ui.toml is `{set}`: it must be one of {}", Mode::NAMES.join(", "))))
    }

    /// The mode a call asks for: the named one, else `else_`, else the user's default. More than the user's default needs their words.
    pub(crate) fn codex_mode(&self, ctx: &CallCtx, a: &Value, else_: Option<Mode>) -> R<Mode> {
        let Some(named) = sarg(a, "permissions").filter(|p| !p.is_empty()) else {
            return match else_ {
                Some(m) => Ok(m),
                None => self.codex_default(),
            };
        };
        let mode = Mode::parse(named).ok_or_else(|| BErr(format!("permissions: `{named}` is not one of {}", Mode::NAMES.join(", "))))?;
        let default = self.codex_default()?;
        if mode > default {
            self.need_quote(ctx, a, &format!("permissions={named} (more than the user's default, {})", default.name()))?;
        }
        Ok(mode)
    }

    /// The window's Codex profile says what this window needs, before a pane loads it. What was written into it is shown.
    pub(crate) fn codex_ready(&self, ctx: &CallCtx, o: &mut Out) -> R<()> {
        let Some(exe) = &self.cfg.mcp_exe else { return Err(BErr::new("Codex workers need the master-agent binary for their hooks, and this window has none")) };
        let env = self.master_env(ctx);
        let written = profile::ensure(&self.codex_command(&env), exe, &env).map_err(|e| BErr(format!("Codex could not be set up: {e}")))?;
        if let Some(w) = written {
            let backup = w.backup.map_or(String::new(), |b| format!(" (the file as it was: {})", b.display()));
            o.out(&["NOTICE", &format!("added to {}, Master Agent's own Codex profile; config.toml is not touched{backup}:", w.path.display())]);
            for line in w.added {
                o.out(&["ADDED", &line]);
            }
        }
        Ok(())
    }

    /// A Codex worker's command; `resume`: its own session id.
    pub(crate) fn codex_argv(&self, ctx: &CallCtx, meta: &Value, resume: Option<&str>) -> Vec<String> {
        let mode = meta["permission_mode"].as_str().and_then(Mode::parse).unwrap_or_default();
        launch::argv(self.codex_command(&self.master_env(ctx)), resume, mode, meta["model"].as_str())
    }
}
