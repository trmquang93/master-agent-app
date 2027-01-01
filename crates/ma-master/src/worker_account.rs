//! A worker on another Claude account than its master: `worker_start account=<saved command of the home screen>`. Only the config
//! folder that command signs in from is carried over (CLAUDE_CONFIG_DIR): no credential is read, copied or stored. The worker's
//! record names the account and the worker stays there: a resume runs under it, and the master moving to another account does not
//! touch it. Before every start and resume claude itself is asked, with the environment the pane will get, that this is the account.
//! A call that names an account needs the user's own words (`user_quote`): the brief and the answers cross to that account. They may be
//! typed in this run of the window, or stand in a rule (`account_words`). A resume without the name needs none: the account was agreed
//! at the start and cannot change.
use crate::cloud_tools::is_cloud;
use crate::worker::Inner;
use crate::worker_files::*;
use crate::worker_text::one_line;
use crate::worker_tools::{sarg, worker_env};
use ma_core::account::{Status, Who};
use ma_proto::tool::CallCtx;
use serde_json::Value;
use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

/// What would sign a claude in, or send it elsewhere, whatever its config folder says: the master's, never another account's.
const SIGN_IN_ENV: [&str; 9] = [
    "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY", "CLAUDE_CODE_SKIP_BEDROCK_AUTH", "CLAUDE_CODE_SKIP_VERTEX_AUTH",
];

/// The account of a worker that was started with one.
pub(crate) struct Own {
    /// the saved command's name
    pub name: String,
    /// its CLAUDE_CONFIG_DIR ("" the default, ~/.claude)
    pub dir: String,
    pub who: Who,
}

/// The saved command a worker was started with; None: it runs on its master's account.
pub(crate) fn own_account(meta: &Value) -> Option<&str> {
    meta["own_account"].as_str().filter(|s| !s.is_empty())
}

impl Inner {
    /// The environment of a worker's claude under the config folder `dir`. `own`: the name of the account it was started with.
    pub(crate) fn pane_env(&self, ctx: &CallCtx, own: Option<&str>, dir: &str) -> BTreeMap<String, String> {
        let mut env = worker_env(&self.master_env(ctx), dir);
        if let Some(name) = own {
            env.retain(|k, _| !SIGN_IN_ENV.contains(&k.as_str()));
            env.insert(ma_core::account::PANE_ENV.into(), one_line(name));
        }
        env
    }

    /// Who that claude says it is, asked the way the pane runs it.
    fn signed_in(&self, ctx: &CallCtx, env: &BTreeMap<String, String>, cwd: &str) -> Option<Status> {
        let claude = self.claude_program(&self.master_env(ctx));
        let mut c = Command::new(&claude[0]);
        c.args(&claude[1..]).args(["auth", "status"]).env_clear().envs(env).current_dir(cwd);
        ma_core::account::run_status(c, Duration::from_secs(10))
    }

    /// The user's consent (their own words for `what`): words the gate accepts from this run, or the words of a rule of theirs that
    /// still stands.
    pub(crate) fn need_words(&self, ctx: &CallCtx, a: &Value, what: &str) -> R<()> {
        let root = self.notes.root();
        for words in crate::account_words::drop_revoked(&root) {
            self.gate.forget(&words);
        }
        let quote = sarg(a, "user_quote").map(str::trim).unwrap_or("");
        if !quote.is_empty() && crate::account_words::in_a_rule(&root, &self.notes.rules(ctx), quote) {
            return Ok(());
        }
        self.need_quote(ctx, a, what).map_err(|e| BErr(format!("{} Their words saved as a rule count too: copy them from its RULE line.", e.0)))
    }

    /// The user's consent to another account: words the gate accepts from this run, or the words of a rule of theirs that still stands.
    fn need_account_words(&self, ctx: &CallCtx, a: &Value) -> R<()> {
        self.need_words(ctx, a, "account")
    }

    /// A worker on the saved command `name`: `need_words` false when the user's consent is already proved (a worker rule, or the
    /// quote that let the master override one).
    pub(crate) fn pick_own(&self, ctx: &CallCtx, a: &Value, name: &str, agent: &str, cloud: bool, cwd: &str, need_words: bool) -> R<Own> {
        if agent == "codex" || cloud {
            return Err(BErr::new("account is for a Claude worker in this window: not with agent=codex or cloud"));
        }
        if need_words {
            self.need_account_words(ctx, a)?;
        }
        let saved = self.cfg.accounts.as_ref().ok_or_else(|| BErr::new("account: this window has no saved commands"))?;
        let status = saved(name).map_err(BErr)?;
        let Some(who) = status.who else {
            return Err(BErr(format!("account: `{name}` is not logged in: the user runs /login with that command first")));
        };
        if status.config_dir.is_empty() {
            return Err(BErr(format!("account: `{name}` did not say where its config folder is (claude auth status): no worker can be run under it")));
        }
        // the default folder must not be named: claude keeps more there
        let default = std::path::Path::new(&status.config_dir) == self.home().join(".claude");
        let dir = if default { String::new() } else { status.config_dir };
        let env = self.pane_env(ctx, Some(name), &dir);
        if self.signed_in(ctx, &env, cwd).and_then(|s| s.who).as_ref() != Some(&who) {
            return Err(BErr(format!(
                "account: the config folder of `{name}` alone does not sign in to its account (the command also sets a token, an API key or a provider): a worker cannot run under it"
            )));
        }
        // the folder the user's own account trusts is trusted for the worker's account too (never fails the start)
        let _ = crate::trust::carry_folder_trust(&self.home(), &self.account(ctx), &dir, std::path::Path::new(cwd));
        Ok(Own { name: name.to_string(), dir, who })
    }

    /// Before a worker with an account of its own is resumed: its folder still signs in to the account the session ran on.
    pub(crate) fn check_account(&self, ctx: &CallCtx, a: &Value, name: &str, meta: &Value) -> R<()> {
        let own = own_account(meta);
        if let Some(asked) = sarg(a, "account").map(str::trim).filter(|n| !n.is_empty()) {
            if !own.is_some_and(|o| o.eq_ignore_ascii_case(asked)) {
                return Err(BErr(format!("worker {name}: a resume keeps its account. To move the work to `{asked}`, start a new worker (worker_start without resume)")));
            }
            self.need_account_words(ctx, a)?;
        }
        let Some(own) = own else { return Ok(()) };
        if is_cloud(meta) {
            return Ok(());
        }
        let env = self.pane_env(ctx, Some(own), meta["account"].as_str().unwrap_or(""));
        let now = self.signed_in(ctx, &env, meta["cwd"].as_str().unwrap_or("")).ok_or_else(|| {
            BErr(format!("worker {name} is not resumed yet: claude did not say which account `{own}` is signed in to; try again"))
        })?;
        if now.who.is_none() || now.who != Who::from_json(&meta["who"]) {
            return Err(BErr(format!(
                "worker {name} ran on account `{own}`, whose config folder is now signed in to another account or to none: it is not resumed. The user signs it in again (/login with that command), or start a new worker"
            )));
        }
        Ok(())
    }
}
