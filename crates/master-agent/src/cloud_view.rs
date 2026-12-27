//! `master-agent cloud-view <worker folder>`: the pane of a cloud worker. It takes the session's log from the files the reader mod
//! writes (ma_master::cloud has the rules), shows it, writes it as the worker's transcript, and tells the window with the same
//! hooks a local claude runs, so the card, the events to the master and `worker_read` work as they do for any worker. A line typed
//! here is sent to the session.
use ma_master::cloud::{self, State, Step};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// How often the log is asked for while a turn runs, and while none does.
const BUSY_EVERY_S: u64 = 10;
const IDLE_EVERY_S: u64 = 60;
/// A running turn with no log for this long: nobody here can read it.
const SILENT_S: f64 = 150.0;
/// Lines of one message put on screen.
const SHOWN: usize = 40;

struct View {
    dir: PathBuf,
    sid: String,
    url: String,
    cwd: String,
    brief: String,
    watch: Option<PathBuf>,
    /// lines of the footer on screen
    footer: usize,
    read_ts: f64,
    errors: u32,
    since: f64,
    seen_sends: usize,
    busy: bool,
}

fn now() -> f64 {
    ma_master::worker_files::unix_now()
}

/// What the screen detector must not mistake for claude's own prompt, spinner or dialog.
fn plain(line: &str) -> String {
    let s: String = line.chars().map(|c| if c.is_control() { ' ' } else if c == '❯' { '>' } else { c }).collect();
    s.replace("esc to interrupt", "esc-to-interrupt")
}

impl View {
    fn hook(&self, event: &str, mut payload: Value) {
        payload["session_id"] = json!(self.sid);
        payload["cwd"] = json!(self.cwd);
        payload["transcript_path"] = json!(self.dir.join(cloud::TRANSCRIPT).display().to_string());
        // [`cloud::apply`] hands on only what the user wrote, and the transcript made here cannot say it
        if event == "UserPromptSubmit" {
            payload["typed"] = json!(true);
        }
        crate::send_hook(event, payload);
    }

    fn erase_footer(&mut self) {
        if self.footer > 0 {
            if self.footer > 1 {
                print!("\x1b[{}A", self.footer - 1);
            }
            print!("\r\x1b[J");
            self.footer = 0;
        }
    }

    /// Lines above the footer, each marked, so that no title or choice starts a line.
    fn show(&mut self, text: &str) {
        self.erase_footer();
        let all: Vec<&str> = text.lines().collect();
        for (i, l) in all.iter().take(SHOWN).enumerate() {
            println!("{}{}", if i == 0 { "· " } else { "  " }, plain(l));
        }
        if all.len() > SHOWN {
            println!("  … {} more lines: worker_read mode=turn", all.len() - SHOWN);
        }
    }

    /// The prompt is there only between turns: that is how the window tells idle from busy.
    fn draw_footer(&mut self, problem: &str) {
        self.erase_footer();
        let lines: Vec<String> = if self.busy {
            vec!["☁ working in the cloud".into()]
        } else if problem.is_empty() {
            vec!["☁ idle: type a message and press Enter".into(), "❯ ".into()]
        } else {
            vec!["☁ cannot read this session here".into(), "❯ ".into()]
        };
        self.footer = lines.len();
        print!("{}", lines.join("\n"));
        let _ = std::io::stdout().flush();
    }

    fn want(&self, every: u64) {
        let Some(w) = &self.watch else { return };
        let _ = std::fs::create_dir_all(w);
        let tmp = w.join(format!("{}.tmp", self.sid));
        if std::fs::write(&tmp, json!({"ts": now() as u64, "every": every}).to_string()).is_ok() {
            let _ = std::fs::rename(tmp, w.join(format!("{}.want", self.sid)));
        }
    }

    /// What the reader mod wrote since the last look.
    fn log(&mut self) -> Option<Value> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(self.watch.as_ref()?.join(format!("{}.log", self.sid))).ok()?).ok()?;
        let ts = v["ts"].as_f64().unwrap_or(0.0);
        (ts > self.read_ts).then(|| {
            self.read_ts = ts;
            v
        })
    }

    /// The log cannot be read: say so once, to the window too, with the link that still works.
    fn lose(&mut self, st: &mut State, why: &str) {
        if !st.problem.is_empty() {
            return;
        }
        st.problem = why.to_string();
        let _ = st.save(&self.dir);
        let text = format!("[cloud] this session's result cannot be read here ({why}): open {}", self.url);
        self.show(&text);
        self.hook("Stop", json!({"last_assistant_message": text}));
    }

    fn take(&mut self, st: &mut State, steps: Vec<Step>) {
        let mut hooks = vec![];
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join(cloud::TRANSCRIPT)).ok();
        for s in steps {
            match s {
                Step::Record(r) => {
                    if let Some(f) = &mut file {
                        let _ = f.write_all(format!("{r}\n").as_bytes());
                    }
                }
                Step::Show(t) => self.show(&t),
                Step::Hook(e, p) => hooks.push((e, p)),
            }
        }
        // the state and the transcript are on disk before a hook makes anybody read them
        let _ = st.save(&self.dir);
        for (e, p) in hooks {
            self.hook(e, p);
        }
    }

    fn tick(&mut self) {
        let mut st = State::load(&self.dir);
        let sends = cloud::sends(&self.dir);
        if let Some(v) = self.log() {
            match v["summary"].as_str() {
                Some(s) if v["ok"] == json!(true) => {
                    self.errors = 0;
                    st.problem.clear();
                    let steps = cloud::apply(&mut st, &cloud::parse_log(s), &sends);
                    self.take(&mut st, steps);
                }
                _ => {
                    self.errors += 1;
                    if self.errors >= 2 {
                        self.lose(&mut st, v["error"].as_str().unwrap_or("the log could not be read"));
                    }
                }
            }
        }
        if st.busy(sends.len()) {
            let last = self.read_ts.max(self.since).max(sends.last().map_or(0.0, |s| s.at));
            if self.watch.is_none() {
                self.lose(&mut st, "no window to read it for");
            } else if now() - last > SILENT_S {
                self.lose(&mut st, "no reader answered: the master's claude may need a restart, or mods are off");
            }
        }
        let busy = st.busy(sends.len());
        let sent = sends.len() > self.seen_sends;
        self.seen_sends = sends.len();
        if busy != self.busy || sent || self.footer == 0 {
            self.busy = busy;
            self.hook("CloudState", json!({"task": self.brief, "busy": busy}));
            self.draw_footer(&st.problem);
        }
    }
}

pub fn run(dir: &Path) -> i32 {
    let Some(v) = std::fs::read_to_string(dir.join(cloud::VIEW)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
        eprintln!("cloud-view: {} holds no {}", dir.display(), cloud::VIEW);
        return 2;
    };
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let claude: Vec<String> = v["claude"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let mut view = View {
        dir: dir.to_path_buf(),
        sid: s("session_id"),
        url: s("url"),
        cwd: s("cwd"),
        brief: s("brief"),
        watch: std::env::var_os("MASTER_AGENT_SOCK").map(|p| cloud::watch_dir(Path::new(&p))),
        footer: 0,
        read_ts: 0.0,
        errors: 0,
        since: now(),
        seen_sends: cloud::sends(dir).len(),
        busy: false,
    };
    println!("☁ cloud session {}", view.url);
    println!("  {} @ {}", s("repo"), s("branch"));
    // what an earlier pane showed
    let (records, _) = ma_master::worker_transcript::new_records(Some(&dir.join(cloud::TRANSCRIPT)), 0);
    for (_, r) in &records {
        let t = ma_master::worker_transcript::assistant_text(r);
        if !t.is_empty() {
            view.show(&t);
        }
    }
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { return };
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    let mut wanted = 0.0;
    let mut every = 0;
    loop {
        view.tick();
        let next = if view.busy { BUSY_EVERY_S } else { IDLE_EVERY_S };
        if next != every || now() - wanted >= 10.0 {
            (every, wanted) = (next, now());
            view.want(every);
        }
        match rx.recv_timeout(Duration::from_millis(700)) {
            Ok(line) if !line.trim().is_empty() => {
                view.footer = 0;
                let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
                match cloud::send(&claude, &env, dir, &view.sid, line.trim(), Duration::from_secs(60)) {
                    Ok(()) => {
                        let _ = cloud::record_send(dir, line.trim(), now(), true);
                        view.show("sent");
                    }
                    Err(e) => view.show(&format!("not sent: {e}")),
                }
            }
            Ok(_) => view.footer = 0,
            // no terminal to type in (it is being closed): go on watching
            Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_millis(700)),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}
