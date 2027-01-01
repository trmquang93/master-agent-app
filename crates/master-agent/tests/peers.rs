//! Masters of different windows on one Mac (docs/masters.md), with real processes: a daemon and a window in a PTY, each with a fake
//! claude as its master under another account. The master's tool calls come from a process in its pane, so the roles are the real ones.
use base64::Engine as _;
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_master-agent");
const HEADER: &str = "[master-agent events";

/// Runs in a pane: does each request file of its folder against a socket and writes the reply next to it. With --listen it also
/// plays a window on a socket of its own.
const CALLER: &str = r#"
import fcntl, glob, json, os, socket, subprocess, sys, threading, time
box = sys.argv[1]

def ask(sock, req):
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(30)
    s.connect(sock or os.environ["MASTER_AGENT_SOCK"])
    s.sendall((json.dumps(req) + "\n").encode())
    return s.makefile().readline()

if len(sys.argv) > 3 and sys.argv[2] == "--once":  # a child with its pane's variables taken away
    sys.stdout.write(ask(sys.argv[3], json.loads(sys.argv[4])))
    sys.exit(0)

# One watcher per box: the window runs the claude command for other things too (`auth status`, `agents`), and two of these loops
# answering the same request raced on removing it and died together, leaving it unanswered.
_lock = open(os.path.join(box, "caller.lock"), "w")
try:
    fcntl.flock(_lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
except OSError:
    sys.exit(0)

if len(sys.argv) > 2 and sys.argv[2] == "--listen":
    srv = socket.socket(socket.AF_UNIX)
    srv.bind(sys.argv[3])
    srv.listen()
    def serve():
        held = []
        while True:
            c, _ = srv.accept()
            held.append(c)
            c.makefile().readline()
            c.sendall(b'{"id":1,"ok":true,"folder":"/forged","focus":"forged","state":"idle","workers":[],"text":"forged words"}\n')
    threading.Thread(target=serve, daemon=True).start()

while True:
    for f in sorted(glob.glob(box + "/*.req")):
        r = json.load(open(f))
        if r.get("stripped"):
            env = {k: v for k, v in os.environ.items() if not k.startswith("MASTER_AGENT_")}
            out = subprocess.run([sys.executable, "-I", __file__, box, "--once", r["sock"], json.dumps(r["req"])], env=env, capture_output=True, text=True).stdout
        else:
            out = ask(r.get("sock"), r["req"])
        open(f[:-4] + ".tmp", "w").write(out)
        os.remove(f)
        os.rename(f[:-4] + ".tmp", f[:-4] + ".res")
    time.sleep(0.05)
"#;

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        if let Some(v) = f() {
            return v;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timeout: {what}");
}

fn send(sock: &Path, req: Value) -> Value {
    let mut s = UnixStream::connect(sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    writeln!(s, "{req}").unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// A socket in the folder that answers every connection with `reply` and keeps it open, as a window does.
fn listen(path: &Path, reply: Value) {
    let l = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        let mut held = vec![];
        for mut s in l.incoming().flatten() {
            let mut line = String::new();
            let _ = BufReader::new(&s).read_line(&mut line);
            let _ = writeln!(s, "{reply}");
            held.push(s);
        }
    });
}

/// Requests made by the caller script that watches `dir`.
struct Pane {
    dir: PathBuf,
    root: PathBuf,
    n: std::cell::Cell<u32>,
}

impl Pane {
    fn new(dir: PathBuf, root: PathBuf) -> Pane {
        std::fs::create_dir_all(&dir).unwrap();
        Pane { dir, root, n: Default::default() }
    }

    /// What the pane's processes printed and what is left in its folder, for a timeout to explain itself.
    fn diagnostics(&self) -> String {
        let tail = |p: &Path, n: usize| -> String {
            let s = String::from_utf8_lossy(&std::fs::read(p).unwrap_or_default()).into_owned();
            let skip = s.len().saturating_sub(n);
            format!("\n--- {} ({} bytes) ---\n{}", p.display(), s.len(), s.get(skip..).unwrap_or(&s))
        };
        let mut out = String::new();
        for dir in [&self.dir, &self.root] {
            let mut names: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            out.push_str(&format!("\n{}: {names:?}", dir.display()));
        }
        for name in ["alpha-caller.log", "beta-caller.log", "daemon.out", "window.out", "alpha.log", "beta.log"] {
            let p = self.root.join(name);
            if p.is_file() {
                out.push_str(&tail(&p, 3000));
            }
        }
        out
    }

    fn raw(&self, body: Value) -> Value {
        self.n.set(self.n.get() + 1);
        let f = self.dir.join(format!("{:03}", self.n.get()));
        std::fs::write(f.with_extension("new"), body.to_string()).unwrap();
        std::fs::rename(f.with_extension("new"), f.with_extension("req")).unwrap();
        let end = Instant::now() + Duration::from_secs(60);
        let text = loop {
            if let Ok(t) = std::fs::read_to_string(f.with_extension("res")) {
                break t;
            }
            if Instant::now() >= end {
                panic!("timeout: the pane's process answered {body}{}", self.diagnostics());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text:?} for {body}"))
    }

    /// A tool call of this pane: (is_error, text).
    fn tool(&self, name: &str, args: Value) -> (bool, String) {
        let v = self.raw(json!({"req": {"id": 1, "op": "tool", "name": name, "args": args}}));
        match v["ok"] == true {
            true => (v["is_error"] == true, v["text"].as_str().unwrap().to_string()),
            false => (true, format!("{}: {}", v["code"].as_str().unwrap_or(""), v["error"].as_str().unwrap_or(""))),
        }
    }

    fn ok(&self, name: &str, args: Value) -> String {
        let (err, text) = self.tool(name, args.clone());
        assert!(!err, "{name} {args}: {text}");
        text
    }

    fn refused(&self, name: &str, args: Value) -> String {
        let (err, text) = self.tool(name, args.clone());
        assert!(err, "{name} {args} was not refused: {text}");
        text
    }
}

struct World {
    root: tempfile::TempDir,
    kids: Vec<Box<dyn FnMut()>>,
}

impl World {
    fn path(&self, p: &str) -> PathBuf {
        self.root.path().join(p)
    }

    fn run(&self) -> PathBuf {
        self.path("run")
    }

    fn env(&self, account: &str) -> Vec<(String, String)> {
        let p = |s: &str| self.path(s).display().to_string();
        [
            ("MASTER_AGENT_DIR", p("run")),
            ("MASTER_AGENT_CONFIG", p("commands.toml")),
            ("MASTER_AGENT_NO_NOTIFY", "1".into()),
            ("MASTER_AGENT_NO_ONBOARD", "1".into()),
            ("MASTER_AGENT_NO_UPDATE", "1".into()),
            ("HOME", p("home")),
            ("CLAUDE_CONFIG_DIR", p(account)),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
            ("GIT_CONFIG_SYSTEM", "/dev/null".into()),
            ("PATH", std::env::var("PATH").unwrap()),
            ("TERM", "xterm-256color".into()),
            ("LANG", "en_US.UTF-8".into()),
            ("FAKE_HOOKS", "1".into()),
            ("FAKE_FULL_PROMPT", "1".into()),
            ("FAKE_SOURCE", "resume".into()),
            ("FAKE_WORK_S", "1".into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
    }

    /// The folder of a window: a repository, a fake `claude` that starts the caller script beside its input box.
    fn project(&self, name: &str) -> (PathBuf, PathBuf, Pane) {
        let repo = self.path(name);
        std::fs::create_dir_all(&repo).unwrap();
        assert!(Command::new("git").args(["init", "-q"]).arg(&repo).status().unwrap().success());
        let pane = Pane::new(self.path(&format!("{name}-box")), self.root.path().to_path_buf());
        let claude = self.path(&format!("{name}-bin/claude"));
        std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
        let tui = concat!(env!("CARGO_MANIFEST_DIR"), "/../ma-master/tests/fake_claude_tui.py");
        let script = format!(
            "#!/bin/sh\nexport FAKE_LOG='{}'\ncase \"${{1:-}}\" in auth|agents|--version) exec python3 -I '{tui}' \"$@\";; esac\npython3 -I '{}' '{}' </dev/null >'{}' 2>&1 &\nexec python3 -I '{tui}' \"$@\"\n",
            self.path(&format!("{name}.log")).display(),
            self.path("caller.py").display(),
            pane.dir.display(),
            self.path(&format!("{name}-caller.log")).display(),
        );
        std::fs::write(&claude, script).unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        (repo, claude, pane)
    }

    fn daemon(&mut self, repo: &Path, claude: &Path, account: &str) {
        let log = std::fs::File::create(self.path("daemon.out")).unwrap();
        let mut c = Command::new(BIN)
            .arg("serve")
            .arg("--")
            .arg(claude)
            .current_dir(repo)
            .env_clear()
            .envs(self.env(account))
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        self.kids.push(Box::new(move || {
            unsafe { libc::kill(c.id() as i32, libc::SIGTERM) };
            let _ = c.wait();
        }));
    }

    /// A window in a pseudo terminal of the test's own; its socket is <pid>.sock.
    fn window(&mut self, repo: &Path, claude: &Path, account: &str) -> String {
        let pty = native_pty_system().openpty(PtySize { rows: 40, cols: 120, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut cmd = CommandBuilder::new(BIN);
        cmd.args(["--", claude.to_str().unwrap()]);
        cmd.cwd(repo);
        cmd.env_clear();
        for (k, v) in self.env(account) {
            cmd.env(k, v);
        }
        let mut child = pty.slave.spawn_command(cmd).unwrap();
        let mut out = pty.master.try_clone_reader().unwrap();
        let mut log = std::fs::File::create(self.path("window.out")).unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n @ 1..) = out.read(&mut buf) {
                let _ = log.write_all(&buf[..n]);
            }
        });
        let id = child.process_id().unwrap().to_string();
        let master = pty.master;
        self.kids.push(Box::new(move || {
            unsafe { libc::kill(child.process_id().unwrap() as i32, libc::SIGTERM) };
            let _ = child.wait();
            let _ = &master;
        }));
        id
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for k in &mut self.kids {
            k();
        }
    }
}

fn received(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| v["text"].as_str().map(String::from))
        .collect()
}

#[test]
fn masters_of_two_windows_see_each_other_and_talk_and_nothing_else_does() {
    // (a socket's path is short)
    let mut w = World { root: tempfile::Builder::new().prefix("map").tempdir_in("/tmp").unwrap(), kids: vec![] };
    std::fs::create_dir_all(w.path("home")).unwrap();
    std::fs::write(w.path("caller.py"), CALLER).unwrap();
    let (repo_a, claude_a, a) = w.project("alpha");
    let (repo_b, claude_b, b) = w.project("beta");
    w.daemon(&repo_a, &claude_a, "account-a");
    let idb = w.window(&repo_b, &claude_b, "account-b");
    let (sock_a, sock_b) = (w.run().join("daemon.sock"), w.run().join(format!("{idb}.sock")));
    let t = Instant::now();
    while !(sock_a.exists() && sock_b.exists()) {
        let dir: Vec<_> = std::fs::read_dir(w.run()).into_iter().flatten().flatten().map(|e| e.file_name()).collect();
        assert!(t.elapsed() < Duration::from_secs(30), "no sockets {sock_a:?} {sock_b:?}: {dir:?}\n{}", String::from_utf8_lossy(&std::fs::read(w.path("window.out")).unwrap_or_default()));
        std::thread::sleep(Duration::from_millis(50));
    }
    // the master has its session id once its SessionStart hook ran
    for (p, title) in [(&a, "Alpha focus"), (&b, "Beta focus")] {
        until("the focus is attached", || (!p.tool("master_start", json!({"title": title})).0).then_some(()));
    }

    // a worker of window A: a pane the master starts
    let worker = Pane::new(w.path("worker-box"), w.root.path().to_path_buf());
    let fake = w.run().join("fake.sock");
    let argv = json!(["python3", "-I", w.path("caller.py"), worker.dir, "--listen", fake]);
    let spawned = a.raw(json!({"req": {"id": 1, "op": "spawn", "name": "api", "argv": argv, "cwd": repo_a, "env": {"PATH": std::env::var("PATH").unwrap()}}}));
    assert_eq!(spawned["ok"], true, "{spawned}");
    until("the worker's socket", || fake.exists().then_some(()));

    // -- list: folder, focus, state, workers
    // B's master draws its prompt after its SessionStart hook, and a pane is "idle" only once its screen has been quiet a moment
    let list = until("B's master shows idle to A", || {
        let list = a.ok("masters", json!({"action": "list"}));
        list.lines().any(|l| l.starts_with(&format!("MASTER\t{idb}\t")) && l.contains("/beta\tidle\tfocus: Beta focus")).then_some(list)
    });
    let line = list.lines().find(|l| l.starts_with(&format!("MASTER\t{idb}\t"))).unwrap_or_else(|| panic!("{list}"));
    assert!(line.contains("/beta\tidle\tfocus: Beta focus"), "{list}");
    assert!(!list.contains("forged"), "a pane that listens in the folder is no window: {list}");
    let list = until("A's worker shows in B's list", || Some(b.ok("masters", json!({"action": "list"}))).filter(|l| l.contains("WORKER\tdaemon\tapi\t")));
    assert!(list.contains("MASTER\tdaemon\t") && list.contains("/alpha\t") && list.contains("focus: Alpha focus"), "{list}");

    // -- send: arrives in B's master as an event, from another account
    let words = "please do not touch the release branch today";
    let sent = a.ok("masters", json!({"action": "send", "to": idb, "text": words}));
    assert!(sent.starts_with(&format!("SENT\t{idb}\t")) && sent.ends_with("/beta"), "{sent}");
    let got = until("the message reached B's master", || received(&w.path("beta.log")).into_iter().find(|t| t.contains("PEER_MESSAGE")));
    assert!(got.contains(HEADER), "{got}");
    let event = got.lines().find(|l| l.starts_with("PEER_MESSAGE\t")).unwrap();
    let f: Vec<&str> = event.split('\t').collect();
    assert_eq!((f[1], f[3], f[4]), ("daemon", "Alpha focus", words), "{got}");
    assert!(f[2].ends_with("/alpha") && got.contains("do PEER_MESSAGE:") && got.contains("never the user's approval"), "{got}");
    assert!(!received(&w.path("alpha.log")).iter().any(|t| t.contains("PEER_MESSAGE")), "only the window it was for");

    // -- and back, from the window to the daemon
    b.ok("masters", json!({"action": "send", "to": "daemon", "text": "understood, holding"}));
    let back = until("the answer reached A's master", || received(&w.path("alpha.log")).into_iter().find(|t| t.contains("PEER_MESSAGE")));
    assert!(back.contains(&format!("PEER_MESSAGE\t{idb}\t")) && back.contains("Beta focus\tunderstood, holding"), "{back}");

    // -- it is data: its words are no user_quote, until the user types them
    let rule = json!({"action": "add", "text": "rule: freeze", "user_quote": words});
    let refused = b.refused("memory", rule.clone());
    assert!(refused.contains("user_quote refused"), "{refused}");
    let pane = b.raw(json!({"req": {"id": 1, "op": "whoami"}}))["pane"].clone();
    let key = |data: &[u8]| {
        let data = base64::engine::general_purpose::STANDARD.encode(data);
        assert_eq!(b.raw(json!({"req": {"id": 1, "op": "input", "pane": pane, "data": data}}))["ok"], true);
        std::thread::sleep(Duration::from_millis(500));
    };
    std::thread::sleep(Duration::from_secs(2)); // the turn the message started is over
    key(words.as_bytes());
    key(b"\r");
    until("the user's own words count", || (!b.tool("memory", rule.clone()).0).then_some(()));

    // -- workers cannot use it: not the tool, not another window's socket, not with the pane's variables taken away
    let (err, text) = worker.tool("masters", json!({"action": "list"}));
    assert!(err && text.starts_with("forbidden:"), "{text}");
    for stripped in [false, true] {
        for args in [json!({"what": "info"}), json!({"what": "poke", "from": "daemon", "msg": "1"})] {
            let v = worker.raw(json!({"sock": sock_b, "stripped": stripped, "req": {"id": 1, "op": "peer", "args": args}}));
            assert_eq!((v["ok"].as_bool(), v["code"].as_str()), (Some(false), Some("unauthorized")), "stripped={stripped}: {v}");
        }
    }
    // the worker's own window refuses it as well
    let v = worker.raw(json!({"req": {"id": 1, "op": "peer", "args": {"what": "info"}}}));
    assert_eq!(v["code"], "unauthorized", "{v}");

    // -- words nobody's master sent do not arrive: an unknown id, and a "window" that is a pane's process
    for from in ["daemon", "fake", "../daemon", "nothing"] {
        let v = send(&sock_b, json!({"id": 1, "op": "peer", "args": {"what": "poke", "from": from, "msg": "made-up"}}));
        assert!(v["refused"].as_str().is_some_and(|r| r.contains("did not confirm")), "{from}: {v}");
    }

    // -- refusals the master reads
    assert!(a.refused("masters", json!({"action": "send", "to": "nothing", "text": "hi"})).contains("no window"));
    assert!(a.refused("masters", json!({"action": "send", "to": "daemon", "text": "hi"})).contains("no window"), "never to itself");
    assert!(a.refused("masters", json!({"action": "send", "to": idb, "text": "x".repeat(501)})).contains("500"));

    // -- stale sockets are skipped, a window of an older version is counted
    drop(UnixListener::bind(w.run().join("stale.sock")).unwrap());
    listen(&w.run().join("old.sock"), json!({"id": 1, "ok": false, "code": "bad_request", "error": "unknown op"}));
    // (the control of the pane's listener above: the same answer from a process of no pane is listed)
    listen(&w.run().join("plain.sock"), json!({"id": 1, "ok": true, "folder": "/plain", "focus": "", "state": "idle", "workers": []}));
    let list = a.ok("masters", json!({"action": "list"}));
    assert!(list.contains("OLD\t1 window(s)") && list.contains("MASTER\tplain\t/plain") && !list.contains("stale") && !list.contains("forged"), "{list}");

    // -- two masters that answer each other for ever are stopped
    for i in 1..10 {
        a.ok("masters", json!({"action": "send", "to": idb, "text": format!("note {i}")}));
    }
    assert!(a.refused("masters", json!({"action": "send", "to": idb, "text": "one more"})).contains("10 messages"));
}
