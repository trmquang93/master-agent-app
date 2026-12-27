//! A real hub and daemon with the fake claude of the Mac's tests, in a short folder of /tmp (a unix socket's path is short).
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// The transcript starts with one line, "Hello". Everything is gone when it is dropped.
pub struct Mac {
    pub dir: PathBuf,
    procs: Vec<Child>,
}

impl Mac {
    /// `env`: more for the daemon and its claude.
    pub fn start(name: &str, bin: &str, relay: Option<&str>, env: &[(&str, &str)]) -> Mac {
        let dir = PathBuf::from(format!("/tmp/ma-slow-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["home", "s", "hub", "work"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let dir = std::fs::canonicalize(dir).unwrap();
        let fake = std::fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fake_claude.py")).unwrap();
        let claude = dir.join("claude");
        std::fs::write(&claude, format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake.display())).unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        if let Some(url) = relay {
            std::fs::write(dir.join("hub/relay.url"), url).unwrap();
        }
        let first = json!({"type": "user", "cwd": dir.join("work"), "message": {"content": "Hello"}});
        std::fs::write(dir.join("t.jsonl"), format!("{first}\n")).unwrap();
        let mut mac = Mac { dir: dir.clone(), procs: Vec::new() };
        // nothing of the person's: no HOME, socket or state of theirs can be reached from here
        let run = |args: &[&str], log: &str| {
            let at = |p: &str| dir.join(p).display().to_string();
            let out = std::fs::File::create(dir.join(log)).unwrap();
            Command::new(bin)
                .args(args)
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap())
                .env("HOME", at("home"))
                .env("TERM", "xterm-256color")
                .env("LANG", "en_US.UTF-8")
                .env("MASTER_AGENT_DIR", at("s"))
                .env("MASTER_AGENT_HUB_DIR", at("hub"))
                .env("MASTER_AGENT_HUB_LISTEN", "127.0.0.1:0")
                .env("MASTER_AGENT_CONFIG", at("commands.toml"))
                .env("MASTER_AGENT_NO_NOTIFY", "1")
                .env("MASTER_AGENT_NO_UPDATE", "1")
                .env("MA_DEBUG_PUT", "1")
                .env("FAKE_HOOKS", "1")
                .env("FAKE_SOURCE", "resume")
                .env("FAKE_TRANSCRIPT", at("t.jsonl"))
                .envs(env.iter().copied())
                .current_dir(dir.join("work"))
                .stdin(Stdio::null())
                .stdout(out.try_clone().unwrap())
                .stderr(out)
                .spawn()
                .expect("cannot start master-agent")
        };
        mac.procs.push(run(&["hub", "run"], "hub.out"));
        let state = dir.join("work/state.json").display().to_string();
        mac.procs.push(run(&["serve", "--state-file", &state, "--", &claude.display().to_string()], "daemon.out"));
        mac
    }

    pub fn admin(&self, msg: Value) -> Option<Value> {
        let s = UnixStream::connect(self.dir.join("s/hub.sock")).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut w = s.try_clone().unwrap();
        writeln!(w, "{msg}").unwrap();
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        serde_json::from_str(&line).ok()
    }
}

impl Drop for Mac {
    fn drop(&mut self) {
        let _ = self.admin(json!({"t": "admin", "cmd": "quit"}));
        for p in self.procs.iter_mut().rev() {
            let _ = p.kill();
            let _ = p.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
