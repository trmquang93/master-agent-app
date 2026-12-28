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
    /// A daemon whose master pane is the home screen, with the saved commands `a` and `b` signed in to two accounts and `c` to none.
    /// Sessions are kept per account, as claude does. Workers named in `busy` take that many seconds a turn.
    pub fn home(name: &str, bin: &str, busy: &[(&str, u64)]) -> Mac {
        let (mut mac, fake) = Mac::folders(name);
        let dir = mac.dir.clone();
        let at = |p: &str| dir.join(p).display().to_string();
        script(&dir.join("claude"), &format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake.display()));
        script(&dir.join("myshell"), "#!/bin/sh\n[ \"$1\" = -ic ] && exec sh -c \"$2\"\nexec sh \"$@\"\n");
        for (n, who) in [("a", Some("ann")), ("b", Some("bob")), ("c", None)] {
            std::fs::create_dir_all(dir.join(format!("acct-{n}"))).unwrap();
            let said = match who {
                Some(who) => json!({"loggedIn": true, "orgId": format!("org-{who}"), "email": format!("{who}@example.com"), "subscriptionType": "max"}),
                None => json!({"loggedIn": false}),
            };
            std::fs::write(dir.join(format!("acct-{n}/fake-account.json")), said.to_string()).unwrap();
        }
        let line = |n: &str| format!("[[command]]\nname = \"claude-{n}\"\nline = \"CLAUDE_CONFIG_DIR={} claude\"\n", at(&format!("acct-{n}")));
        std::fs::write(dir.join("commands.toml"), line("a") + &line("b") + &line("c")).unwrap();
        std::fs::create_dir_all(dir.join("cfg")).unwrap();
        for (n, work) in busy {
            std::fs::write(dir.join(format!("cfg/{n}.json")), json!({"mode": "idle", "work_s": work}).to_string()).unwrap();
        }
        assert!(Command::new("git").args(["init", "-q"]).arg(dir.join("work")).status().unwrap().success());
        let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
        let env = [("PATH", path), ("SHELL", at("myshell")), ("FAKE_SESSIONS", at("sessions")), ("FAKE_PER_ACCOUNT", at("")), ("FAKE_CFG_DIR", at("cfg")),
            ("FAKE_BUSY_FOOTER", "1".into()), ("FAKE_ARGV", at("argv.log")), ("FAKE_LOG", at("fake.log")), ("MASTER_AGENT_STATE_DIR", at("saved")), ("MASTER_AGENT_RESUME_WAIT_S", "20".into())];
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
        mac.run(bin, &["hub", "run"], "hub.out", &[]);
        // (no `--`: the master pane is the home screen; the daemon's socket and token are in MASTER_AGENT_DIR/daemon.json)
        mac.run(bin, &["serve"], "daemon.out", &env);
        mac
    }

    /// One request on the daemon's control socket, as `master-agent ctl` sends it.
    pub fn ctl(&self, bin: &str, req: Value) -> Value {
        let Some(state) = std::fs::read_to_string(self.dir.join("s/daemon.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return Value::Null };
        let out = Command::new(bin).args(["ctl", &req.to_string(), "--sock", state["sock"].as_str().unwrap()]).env("MASTER_AGENT_TOKEN", state["token"].as_str().unwrap()).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
    }

    fn folders(name: &str) -> (Mac, PathBuf) {
        let dir = PathBuf::from(format!("/tmp/ma-slow-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["home", "s", "hub", "work"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let dir = std::fs::canonicalize(dir).unwrap();
        let fake = std::fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fake_claude.py")).unwrap();
        (Mac { dir, procs: Vec::new() }, fake)
    }

    /// Nothing of the person's: no HOME, socket or state of theirs can be reached from here.
    fn run(&mut self, bin: &str, args: &[&str], log: &str, env: &[(&str, &str)]) {
        let dir = &self.dir;
        let at = |p: &str| dir.join(p).display().to_string();
        let out = std::fs::File::create(dir.join(log)).unwrap();
        let child = Command::new(bin)
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", at("home"))
            .env("TERM", "xterm-256color")
            .env("LANG", "en_US.UTF-8")
            .env("MASTER_AGENT_DIR", at("s"))
            .env("MASTER_AGENT_HUB_DIR", at("hub"))
            .env("MASTER_AGENT_HUB_LISTEN", "127.0.0.1:0")
            // `hub run` of a test stays for its first code, with no device paired yet
            .env("MASTER_AGENT_HUB_WAIT", "600")
            .env("MASTER_AGENT_CONFIG", at("commands.toml"))
            .env("MASTER_AGENT_NO_NOTIFY", "1")
            .env("MASTER_AGENT_NO_UPDATE", "1")
            .env("MA_DEBUG_PUT", "1")
            .env("FAKE_HOOKS", "1")
            .env("FAKE_SOURCE", "resume")
            .envs(env.iter().copied())
            .current_dir(dir.join("work"))
            .stdin(Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .expect("cannot start master-agent");
        self.procs.push(child);
    }

    /// `env`: more for the daemon and its claude.
    pub fn start(name: &str, bin: &str, relay: Option<&str>, env: &[(&str, &str)]) -> Mac {
        let (mut mac, fake) = Mac::folders(name);
        let dir = mac.dir.clone();
        let claude = dir.join("claude");
        script(&claude, &format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake.display()));
        if let Some(url) = relay {
            std::fs::write(dir.join("hub/relay.url"), url).unwrap();
        }
        let first = json!({"type": "user", "cwd": dir.join("work"), "message": {"content": "Hello"}});
        std::fs::write(dir.join("t.jsonl"), format!("{first}\n")).unwrap();
        mac.run(bin, &["hub", "run"], "hub.out", &[]);
        let state = dir.join("work/state.json").display().to_string();
        let transcript = dir.join("t.jsonl").display().to_string();
        let env: Vec<(&str, &str)> = [("FAKE_TRANSCRIPT", transcript.as_str())].into_iter().chain(env.iter().copied()).collect();
        mac.run(bin, &["serve", "--state-file", &state, "--", &claude.display().to_string()], "daemon.out", &env);
        mac
    }

    /// The hub stops and starts again on the same address with another `relay.url`; `gone`: what waits for the old one to be missed.
    pub fn restart_hub(&mut self, bin: &str, listen: &str, relay: &str, gone: impl FnOnce()) {
        let _ = self.admin(json!({"t": "admin", "cmd": "quit"}));
        let mut hub = self.procs.remove(0);
        let _ = hub.kill();
        let _ = hub.wait();
        gone();
        std::fs::write(self.dir.join("hub/relay.url"), relay).unwrap();
        self.run(bin, &["hub", "run"], "hub.out", &[("MASTER_AGENT_HUB_LISTEN", listen)]);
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

fn script(path: &std::path::Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}
