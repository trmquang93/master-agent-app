//! The worker tools for cloud workers (see cloud.rs): start from a clean clone, follow-ups over `claude -p --cloud`, and the pane
//! that shows the session. The claude.ai session itself cannot be ended from here: `worker_stop` stops watching it and says so.
use crate::cloud;
use crate::worker::{Inner, Out};
use crate::worker_files::*;
use crate::worker_redact::redact;
use crate::worker_text::one_line;
use crate::worker_tools::{flag, sarg, shlex_split, worker_env, StartPlan};
use ma_proto::tool::CallCtx;
use ma_proto::SpawnReq;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) fn is_cloud(meta: &Value) -> bool {
    meta["backend"] == "cloud"
}

/// A worker with a pane of this window: a local claude, or the view of a cloud session.
pub(crate) fn in_window(meta: &Value) -> bool {
    meta["backend"] == "tui" || is_cloud(meta)
}

impl Inner {
    /// The claude command for a call that makes no local session: never the window's shim, which adds flags of its own.
    fn cloud_claude(&self, ctx: &CallCtx) -> Vec<String> {
        let env = self.master_env(ctx);
        let mut claude = self.cfg.claude.clone().unwrap_or_else(|| {
            let c = shlex_split(env.get("BRIDGE_CLAUDE").map(String::as_str).unwrap_or(""));
            if c.is_empty() { vec!["claude".into()] } else { c }
        });
        if claude.len() == 1 && !claude[0].contains('/') {
            let found = env.get("PATH").map(String::as_str).unwrap_or("").split(':').filter(|d| !d.is_empty()).map(Path::new)
                .filter(|d| !d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("shim-")))
                .map(|d| d.join(&claude[0]))
                .find(|p| p.is_file());
            if let Some(p) = found {
                claude[0] = p.display().to_string();
            }
        }
        claude
    }

    fn own_dir(&self) -> PathBuf {
        self.m.cfg.sock.as_deref().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_else(ma_core::server::socket_dir)
    }

    fn view_argv(&self, d: &Path) -> Vec<String> {
        let mut argv = self.cfg.viewer.clone().unwrap_or_else(|| vec![self.m.cfg.exe.display().to_string(), "cloud-view".into()]);
        argv.push(d.display().to_string());
        argv
    }

    fn view_spec(&self, name: &str, d: &Path, cwd: &str, env: BTreeMap<String, String>) -> SpawnReq {
        SpawnReq { name: name.to_string(), argv: self.view_argv(d), cwd: cwd.to_string(), env, ..SpawnReq::default() }
    }

    /// The pane of a cloud worker started under a rule is tagged with it, like any other worker's.
    fn tag_rule(env: &mut BTreeMap<String, String>, meta: &Value) {
        if let Some(rule) = meta["rule"].as_str().filter(|r| !r.is_empty()) {
            env.insert(ma_core::account::RULE_ENV.into(), one_line(rule));
        }
    }

    /// `claude --cloud <brief>` in a pane, from a clean clone; returns the session id it printed. The pane stays.
    fn create(&self, ctx: &CallCtx, name: &str, model: &str, brief: &str, src: &cloud::Source, env: &BTreeMap<String, String>) -> R<(u32, String)> {
        let dest = self.own_dir().join("cloud-clones").join(&src.slug);
        // one creation at a time in the clone's folder
        let _one = FileLock::acquire(&dest.with_extension("lock"))?;
        cloud::clone(env, &src.url, &src.branch, &dest).map_err(BErr)?;
        let mut argv = self.cloud_claude(ctx);
        // the clone's own settings and hooks are not loaded on this machine
        argv.extend(["--setting-sources".to_string(), "user".into(), "--cloud".into(), brief.to_string(), "-n".into(), name.to_string()]);
        if !model.is_empty() {
            argv.extend(["--model".to_string(), model.to_string()]);
        }
        let spec = SpawnReq { name: name.to_string(), argv, cwd: dest.display().to_string(), env: env.clone(), ..SpawnReq::default() };
        let pane = self.m.spawn(spec).map_err(|e| BErr(e.msg))?;
        let made = self.created(name, pane.id);
        let _ = std::fs::remove_dir_all(&dest);
        match made {
            Ok(sid) => Ok((pane.id, sid)),
            Err(e) => {
                let _ = self.m.kill(pane.id, true, true);
                Err(e)
            }
        }
    }

    fn created(&self, name: &str, pane: u32) -> R<String> {
        let p = self.m.pane(pane).map_err(|e| BErr(e.msg))?;
        let end = Instant::now() + self.cfg.cloud_wait;
        let mut trust_answered = false;
        loop {
            // exited first, then the screen: the last words are all there once it has
            let alive = p.state()["proc"] == "alive";
            let rows = p.screen_text(200, true);
            if let Some(sid) = cloud::session_of(&rows.join("\n")) {
                return Ok(sid);
            }
            // it would upload the folder instead of cloning from GitHub: nobody allowed that here, so no key is pressed
            if rows.iter().any(|r| r.contains("Upload this repository to Anthropic?")) {
                return Err(BErr("claude --cloud cannot start this repository from GitHub and asks to upload it instead; nothing was uploaded. Give your claude.ai account access to the repository (/web-setup or the Claude GitHub App) and start again.".into()));
            }
            if !alive || Instant::now() >= end {
                let said = redact(&rows.iter().map(|r| r.trim()).filter(|r| !r.is_empty()).collect::<Vec<_>>().join(" | "));
                let said: String = said.chars().rev().take(500).collect::<Vec<_>>().into_iter().rev().collect();
                return Err(BErr(format!("claude --cloud made no session{}: {said}", if alive { " in time" } else { "" })));
            }
            // our own clone of a folder the user trusts (checked before): the cursor starts on "No, exit"
            if !trust_answered && ma_core::detect::trust_options(&rows) {
                self.events.dialog_answered_by_master(name);
                let _ = p.send_keys(&["Down".to_string()]);
                let moved = Instant::now() + Duration::from_secs(5);
                while Instant::now() < moved && !p.screen_text(200, true).iter().any(|r| r.trim_start().starts_with("❯ Yes")) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                if p.screen_text(200, true).iter().any(|r| r.trim_start().starts_with("❯ Yes")) {
                    let _ = p.send_keys(&["Enter".to_string()]);
                    trust_answered = true;
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_cloud(self: &Arc<Self>, ctx: &CallCtx, a: &Value, o: &mut Out, name: &str, d: &Path, brief: &str, focus: &str, cwd: &str, plan: &StartPlan) -> R<()> {
        let account = self.account(ctx);
        let mut env = worker_env(&self.master_env(ctx), &account);
        let src = cloud::source(&env, Path::new(cwd), sarg(a, "branch")).map_err(BErr)?;
        if !cloud::trusted(&env, &self.home(), Path::new(cwd)) {
            return Err(BErr(format!("{cwd} is not a folder claude was told to trust: a cloud worker starts from a clone of it, trusted only on that answer (run claude there once)")));
        }
        let full = format!("{brief}\n\n{}", cloud::FOOTER);
        let model = plan.model.as_str();
        let (pane, sid) = self.create(ctx, name, model, &full, &src, &env)?;
        let url = cloud::url_of(&sid);
        let claude = self.cloud_claude(ctx);
        let mut meta = json!({
            "name": name, "backend": "cloud", "cwd": cwd, "session_id": sid, "url": url, "branch": src.branch, "model": model,
            "permission_mode": "", "session": format!("bridge-{focus}"), "focus": focus, "started": now_iso(), "read_off": 0, "wait_off": 0,
            "sock": self.m.cfg.sock.as_ref().map(|s| s.display().to_string()).unwrap_or_default(), "account": account, "pane": pane,
            "transcript": d.join(cloud::TRANSCRIPT).display().to_string(),
        });
        if let Some(r) = &plan.rule {
            meta["rule"] = json!(r.label);
            meta["rule_text"] = json!(r.summary);
        }
        // the claude.ai session belongs to the account that made it
        if let Some(who) = self.m.master_who() {
            meta["who"] = who.json();
        }
        if flag(a, "job") {
            meta["job"] = json!(true);
            if flag(a, "keep") {
                meta["job_keep"] = json!(true);
            }
        }
        // the session exists from here on: whatever fails, its link is said
        let lost = |e: BErr| {
            let _ = self.m.kill(pane, true, true);
            BErr(format!("the cloud session runs at {url}, but the window cannot follow it: {}", e.0))
        };
        mkdir_private(d).map_err(|e| lost(BErr(e.to_string())))?;
        let view = json!({"name": name, "session_id": sid, "url": url, "brief": brief, "cwd": cwd, "branch": src.branch, "repo": src.slug, "claude": claude});
        std::fs::write(d.join(cloud::VIEW), view.to_string()).map_err(|e| lost(BErr(e.to_string())))?;
        cloud::record_send(d, &full, unix_now(), false).map_err(|e| lost(BErr(e.to_string())))?;
        record_sent(d, &full).map_err(lost)?;
        write_meta(d, &meta).map_err(lost)?;
        Self::tag_rule(&mut env, &meta);
        self.m.respawn(pane, self.view_argv(d), Some(env), Some(cwd.to_string())).map_err(|e| lost(BErr(e.msg)))?;
        self.watch(&meta, pane);
        self.forget_ended(ctx, &meta, name);
        o.out(&["STARTED", name, &sid, "cloud", &pane.to_string()]);
        o.out(&["CLOUD", name, &url, &format!("from origin's {}", src.branch)]);
        for n in &src.notices {
            o.out(&["NOTICE", &format!("worker {name}: {n}")]);
        }
        if let Some(r) = &plan.rule {
            o.out(&["WORKER_RULE", name, &r.label, &r.summary]);
            if !plan.not_applied.is_empty() {
                let left = plan.not_applied.join(" and ");
                let verb = if plan.not_applied == ["account"] { "is" } else { "are" };
                o.out(&["NOTICE", &format!("worker {name}: rule {}'s {left} {verb} not applied to a cloud worker (it runs on the master's account)", r.label)]);
            }
        }
        self.register(ctx, o, &sid, name)
    }

    /// A new pane for a session that goes on in the cloud whether it is watched or not.
    pub(crate) fn resume_cloud(self: &Arc<Self>, ctx: &CallCtx, o: &mut Out, name: &str, d: &Path, meta: &Value, focus: &str, brief: &str, restoring: bool) -> R<()> {
        let (state, _) = self.state_and_busy(meta);
        if state == "alive" {
            return Err(BErr(format!("worker {name} is running (pane {}): send to it", meta["pane"])));
        }
        let account = meta["account"].as_str().unwrap_or("").to_string();
        let mut env = worker_env(&self.master_env(ctx), &account);
        Self::tag_rule(&mut env, meta);
        let cwd = meta["cwd"].as_str().unwrap_or("").to_string();
        let pane = match meta["pane"].as_u64() {
            Some(p) if state == "dead" => {
                let p = p as u32;
                self.m.respawn(p, self.view_argv(d), Some(env), Some(cwd)).map_err(|e| BErr(e.msg))?;
                p
            }
            _ => self.m.spawn(self.view_spec(name, d, &cwd, env)).map_err(|e| BErr(e.msg))?.id,
        };
        let sock = self.m.cfg.sock.as_ref().map(|s| s.display().to_string()).unwrap_or_default();
        let meta = update_meta(d, &[("pane", json!(pane)), ("sock", json!(sock)), ("focus", json!(focus)), ("stopped", json!(false))])?;
        self.watch(&meta, pane);
        self.forget_ended(ctx, &meta, name);
        let sid = meta["session_id"].as_str().unwrap_or("").to_string();
        o.out(&["STARTED", name, &sid, "cloud", &pane.to_string()]);
        match self.register(ctx, o, &sid, name) {
            Err(e) if restoring => o.out(&["NOTICE", &e.0]),
            r => r?,
        }
        if !brief.is_empty() {
            self.tell_cloud(ctx, name, d, &meta, brief)?;
            o.out(&["SENT", name]);
        }
        Ok(())
    }

    fn tell_cloud(&self, ctx: &CallCtx, name: &str, d: &Path, meta: &Value, text: &str) -> R<()> {
        let env = worker_env(&self.master_env(ctx), meta["account"].as_str().unwrap_or(""));
        let sid = meta["session_id"].as_str().unwrap_or("");
        // noted before it leaves, so that the log never shows it first; taken back if it did not leave
        let log = d.join(cloud::SENDS);
        let before = std::fs::metadata(&log).map_or(0, |m| m.len());
        cloud::record_send(d, text, unix_now(), false).map_err(|e| BErr(e.to_string()))?;
        cloud::send(&self.cloud_claude(ctx), &env, &self.own_dir(), sid, text, Duration::from_secs(60)).map_err(|e| {
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&log) {
                let _ = f.set_len(before);
            }
            BErr(format!("worker {name}: the message was not sent: {e}"))
        })
    }

    pub(crate) fn send_cloud(&self, ctx: &CallCtx, a: &Value, o: &mut Out, name: &str, d: &Path, meta: &Value, text: &str) -> R<()> {
        if flag(a, "buffered") || flag(a, "force") {
            return Err(BErr(format!("worker {name} is a cloud worker: it has no dialog and no held brief, only messages")));
        }
        let text = crate::worker_text::guard_text(text, false, false).map_err(BErr)?;
        let (state, busy) = self.state_and_busy(meta);
        if state != "alive" {
            return Err(BErr(format!("worker {name} is {state}: `worker_start` with resume watches it again")));
        }
        if busy && !flag(a, "queue") {
            return Err(BErr(format!("busy: worker {name} is working in the cloud; wait for its result, or pass queue (it is read after the current turn)")));
        }
        self.tell_cloud(ctx, name, d, meta, &text)?;
        o.out(&["SENT", name]);
        Ok(())
    }

    /// Ask the session to stop (it cannot be ended from here), and say where it stays.
    pub(crate) fn leave_cloud(&self, ctx: &CallCtx, o: &mut Out, name: &str, d: &Path, meta: &Value) {
        if let Err(e) = self.tell_cloud(ctx, name, d, meta, cloud::STOP_TEXT) {
            o.out(&["NOTICE", &e.0]);
        }
        let url = meta["url"].as_str().unwrap_or("");
        o.out(&["NOTICE", &format!("worker {name} is no longer watched and was asked to stop; its session stays at {url} until archived there")]);
    }
}
