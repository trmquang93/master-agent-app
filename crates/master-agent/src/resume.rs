//! "Resume the last work": what survives a crash, a power loss, a SIGKILL or a clean quit. While a window runs, one state file per master folder is kept
//! up to date (same format as the restart manifest, see restart.rs); the home screen offers to resume from it (never automatically): the master with its
//! saved start command and --resume, then every worker that was alive, at a dialog or dead (not stopped), the cut turns continued once. See docs/restart.
//!
//! Nothing the user typed is in the file (the manifest only says that a draft existed), and a one-off command line is never written: the start command is
//! kept only when it is one of the saved commands of the home screen.
use crate::commands::{config_path, Store};
use crate::restart::{self, Manifest, Owner, TOOLS};
use ma_core::Manager;
use ma_master::WorkerSnap;
use serde_json::json;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// A saved state older than this is not offered any more.
pub const MAX_AGE_S: u64 = 14 * 24 * 3600;
/// How often the window looks for a change (a worker started, ended, stopped, resumed, a session id changed, a turn began or ended).
/// MASTER_AGENT_SAVE_EVERY_MS changes it (a test that wants only the final write of a quit).
fn tick() -> Duration {
    Duration::from_millis(std::env::var("MASTER_AGENT_SAVE_EVERY_MS").ok().and_then(|v| v.parse().ok()).filter(|n| *n > 0).unwrap_or(400))
}
/// An unchanged state is written again after this long, so its age says when the window was last alive.
const HEARTBEAT_S: u64 = 30;

/// Where the state files are: MASTER_AGENT_STATE_DIR, else next to the commands file (so a test or a second config keeps its own).
pub fn state_dir(get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    match get("MASTER_AGENT_STATE_DIR").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => config_path(get).with_file_name("state"),
    }
}

pub fn env_get(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

/// The master's folder as the state file knows it: the canonical path of the working directory.
pub fn current_folder() -> PathBuf {
    let d = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    std::fs::canonicalize(&d).unwrap_or(d)
}

/// "<folder name>-<16 hex of the path>": two folders never share a file, and a person can tell which is which.
pub fn key(folder: &Path) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in folder.to_string_lossy().bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    let name: String = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(40).collect();
    format!("{name}-{h:016x}")
}

pub fn state_path(dir: &Path, folder: &Path) -> PathBuf {
    dir.join(format!("resume-{}.json", key(folder)))
}

/// A window process is alive when its pid exists and its control socket answers.
pub fn owner_alive(o: &Owner) -> bool {
    o.pid != 0 && (unsafe { libc::kill(o.pid as i32, 0) } == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)) && UnixStream::connect(&o.sock).is_ok()
}

/// How long ago, for the home screen.
pub fn age_text(secs: u64) -> String {
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

/// The saved state of \`folder\`, if it may be resumed now. Err = why not (said to the user when they asked to resume).
pub fn load(dir: &Path, folder: &Path, now: u64) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(state_path(dir, folder)).map_err(|_| "nothing is saved for this folder".to_string())?;
    let mf = restart::parse_manifest(&text, now, None).ok_or_else(|| "the saved state cannot be read".to_string())?;
    if mf.folder.as_deref() != Some(&*folder.to_string_lossy()) {
        return Err("the saved state belongs to another folder".into());
    }
    if now.saturating_sub(mf.at) > MAX_AGE_S {
        return Err("the saved state is older than 14 days".into());
    }
    if mf.sid.is_none() && mf.workers.is_empty() {
        return Err("the saved state holds nothing to resume".into());
    }
    if mf.owner.as_ref().map_or(false, owner_alive) {
        return Err("a window is still running this work".into());
    }
    Ok(mf)
}

/// What the home screen shows: the saved work, as far as it can be resumed.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub age_s: u64,
    /// the master's session and the saved command that starts it again (None: it cannot be started from here)
    pub sid: Option<String>,
    pub line: Option<String>,
    pub workers: Vec<String>,
}

impl Offer {
    /// "master + 2 workers", "2 workers", "master (command not kept)"
    pub fn what(&self) -> String {
        let mut p = vec![];
        match (&self.sid, &self.line) {
            (Some(_), Some(_)) => p.push("master".to_string()),
            (Some(_), None) => p.push("master (one-off)".to_string()),
            _ => {}
        }
        if !self.workers.is_empty() {
            p.push(format!("{} worker{}", self.workers.len(), if self.workers.len() == 1 { "" } else { "s" }));
        }
        p.join(" + ")
    }
}

/// A saved command line is a command the user saved on the home screen: a one-off (typed, maybe with a secret in it) is never kept.
pub fn allowed_line(store: &Store, line: &str) -> bool {
    store.entries.iter().any(|e| e.line == line)
}

pub fn offer(dir: &Path, folder: &Path, now: u64, store: &Store) -> Option<Offer> {
    let mf = load(dir, folder, now).ok()?;
    let line = mf.line.clone().filter(|l| allowed_line(store, l));
    Some(Offer { age_s: now.saturating_sub(mf.at), sid: mf.sid.clone(), line, workers: mf.workers.iter().map(|w| w.name.clone()).collect() })
}

// ---- the window side: keep the file up to date, resume from it --------------------------------------------------------------------------------

struct St {
    /// what was written last (the manifest without its time), and when
    last_body: String,
    last_at: u64,
    /// the master's session and saved command while its claude is not running (back at the home screen): the work is still resumable
    sticky: Option<(String, Option<String>)>,
    /// workers a resume or restart has not brought back yet: they stay in the file until they have (a crash in between loses nothing)
    carry: Vec<WorkerSnap>,
    /// the last command line looked up in the saved commands
    allowed: Option<(String, bool)>,
    /// the window is ending: the final state was written, nothing is written after it
    done: bool,
}

pub struct Saver {
    m: Arc<Manager>,
    shim: PathBuf,
    folder: PathBuf,
    dir: PathBuf,
    path: PathBuf,
    owner: Owner,
    /// the pid of the window this process took its panes from (a standalone restart that handed them over): its state file is ours to write
    takeover: Option<u32>,
    st: Mutex<St>,
}

static SAVER: OnceLock<Arc<Saver>> = OnceLock::new();

/// Start keeping the state of this window's folder (home-screen mode only). \`seed\`: the manifest of the restart this process came from, whose
/// workers are not back yet.
pub fn start(m: &Arc<Manager>, shim: PathBuf, seed: Option<&Manifest>, takeover: Option<u32>) {
    let folder = current_folder();
    let dir = state_dir(&env_get);
    let owner = Owner { pid: std::process::id(), sock: m.cfg.sock.as_ref().map(|s| s.display().to_string()).unwrap_or_default() };
    let st = St {
        last_body: String::new(),
        last_at: 0,
        sticky: seed.and_then(|s| s.sid.clone().map(|sid| (sid, s.line.clone()))),
        carry: seed.map(|s| s.workers.clone()).unwrap_or_default(),
        allowed: None,
        done: false,
    };
    let s = Arc::new(Saver { m: m.clone(), shim, path: state_path(&dir, &folder), folder, dir, owner, takeover, st: Mutex::new(st) });
    if SAVER.set(s.clone()).is_err() {
        return;
    }
    let me = s.clone();
    *m.quit_hook.lock().unwrap() = Some(Box::new(move || me.write(true)));
    let me = s.clone();
    *m.resume_hook.lock().unwrap() = Some(Box::new(move || me.resume_last()));
    let every = tick();
    std::thread::spawn(move || loop {
        std::thread::sleep(every);
        if s.m.shutdown.load(Ordering::SeqCst) || s.st.lock().unwrap().done {
            return;
        }
        s.write(false);
    });
}

/// What this process knows that a process taking over its work needs (the master's session while its claude is not running, the workers
/// not back yet): the seed of `start` there.
pub fn export_seed() -> Option<Manifest> {
    let s = SAVER.get()?;
    let st = s.st.lock().unwrap();
    if st.sticky.is_none() && st.carry.is_empty() {
        return None;
    }
    Some(Manifest { at: restart::now(), sid: st.sticky.as_ref().map(|(sid, _)| sid.clone()), line: st.sticky.as_ref().and_then(|(_, l)| l.clone()), workers: st.carry.clone(), ..Default::default() })
}

/// The master's session is left for good (another account): the saved state does not offer it again.
pub fn forget_master() {
    if let Some(s) = SAVER.get() {
        s.st.lock().unwrap().sticky = None;
    }
}

/// The workers a resume or restart was bringing back are back (or will not come): the file follows what really runs.
pub fn restored() {
    if let Some(s) = SAVER.get() {
        s.st.lock().unwrap().carry.clear();
    }
}

/// A state is written when it changed, when its file is gone, or when the last write is old (so the age says when the window was last alive).
fn due(body: &str, last_body: &str, last_at: u64, now: u64, file_exists: bool) -> bool {
    body != last_body || now.saturating_sub(last_at) >= HEARTBEAT_S || !file_exists
}

impl Saver {
    /// The state as this window knows it now; None when there is nothing worth saving (the home screen, no workers).
    fn compose(&self, st: &mut St) -> Option<Manifest> {
        let workers = TOOLS.get().map(|t| t.workers.snapshot_workers()).unwrap_or_default();
        let mut mf = restart::snapshot(&self.m, workers, Some(&self.shim));
        match &mf.sid {
            Some(sid) => {
                let kept = st.sticky.as_ref().filter(|(s, _)| s == sid).and_then(|(_, l)| l.clone());
                st.sticky = Some((sid.clone(), mf.line.clone().or(kept)));
            }
            None => {
                if let Some((sid, line)) = &st.sticky {
                    mf.sid = Some(sid.clone());
                    mf.line = line.clone();
                }
            }
        }
        restart::stamp(&self.m, &mut mf);
        // the command line is written only when it is one of the saved commands (a one-off is typed text: it stays in memory)
        if let Some((s, l)) = st.sticky.clone().filter(|(s, _)| mf.sid.as_ref() == Some(s)) {
            let _ = s;
            mf.line = l.filter(|l| self.allowed(&mut st.allowed, l));
        }
        for c in &st.carry {
            if !mf.workers.iter().any(|w| w.name == c.name) {
                mf.workers.push(c.clone());
            }
        }
        mf.workers.sort_by_key(|w| (w.pane, w.name.clone()));
        if mf.sid.is_none() && mf.workers.is_empty() {
            return None;
        }
        mf.folder = Some(self.folder.display().to_string());
        mf.owner = Some(self.owner.clone());
        Some(mf)
    }

    fn allowed(&self, cache: &mut Option<(String, bool)>, line: &str) -> bool {
        if let Some((l, ok)) = cache {
            if l == line {
                return *ok;
            }
        }
        let ok = allowed_line(&Store::load(config_path(&env_get)), line);
        *cache = Some((line.to_string(), ok));
        ok
    }

    /// Another live window wrote this file last: it has the work, this one leaves it alone.
    fn foreign_owner(&self) -> bool {
        let Ok(text) = std::fs::read_to_string(&self.path) else { return false };
        restart::parse_manifest(&text, restart::now(), None).and_then(|mf| mf.owner).map_or(false, |o| o.pid != self.owner.pid && Some(o.pid) != self.takeover && owner_alive(&o))
    }

    /// One look: write when something changed (or the last write is old). \`last\`: the window is ending, this is the final state.
    fn write(&self, last: bool) {
        // while the account question is open the window is between the two accounts: the file keeps what there was before it
        if self.m.asking_account.load(Ordering::SeqCst) {
            return;
        }
        let mut st = self.st.lock().unwrap();
        if st.done || (!last && self.m.shutdown.load(Ordering::SeqCst)) {
            return;
        }
        st.done |= last;
        let Some(mut mf) = self.compose(&mut st) else { return };
        if self.foreign_owner() {
            return;
        }
        let now = restart::now();
        mf.at = 0;
        let body = format!("{mf:?}");
        if !last && !due(&body, &st.last_body, st.last_at, now, self.path.exists()) {
            return;
        }
        mf.at = now;
        match restart::write_manifest(&self.path, &mf) {
            Ok(()) => {
                st.last_body = body;
                st.last_at = now;
            }
            Err(e) => eprintln!("resume: cannot write {}: {e}", self.path.display()),
        }
    }

    /// The home screen chose "Resume the last work": bring the workers back (the master's command is run by the home screen itself).
    fn resume_last(&self) -> Result<serde_json::Value, String> {
        let st = self.st.lock().unwrap();
        if st.done || self.m.shutdown.load(Ordering::SeqCst) {
            return Err("the window is ending".into());
        }
        let now = restart::now();
        let mf = load(&self.dir, &self.folder, now)?;
        let store = Store::load(config_path(&env_get));
        let line = mf.line.clone().filter(|l| allowed_line(&store, l));
        let master = mf.sid.clone().filter(|_| line.is_some());
        let layer = TOOLS.get().map(|t| t.workers.clone());
        let workers: Vec<WorkerSnap> = mf.workers.iter().filter(|w| !layer.as_ref().map_or(false, |l| l.is_stopped(&w.name))).cloned().collect();
        if master.is_none() && workers.is_empty() {
            return Err("nothing to resume: the master's command was a one-off (not kept) and no worker is left".into());
        }
        let mut go = Manifest { at: mf.at, sid: master.clone(), line: line.clone(), who: mf.who.clone(), transcript: mf.transcript.clone(), master_cut: mf.master_cut && master.is_some(), master_draft: false, workers, folder: None, owner: None };
        drop(st);
        // another account than the work ran on: its sessions are not resumed (the home screen runs the line without --resume)
        let gate = crate::account::gate(&self.m, &[], &mut go);
        let (switched, asked) = (gate.switched, gate.ask.is_some());
        let line = line.filter(|_| !asked);
        if let Some(ask) = gate.ask {
            ask.run(&self.m);
        }
        let (master, workers) = (go.sid.clone(), go.workers.clone());
        let mut st = self.st.lock().unwrap();
        st.sticky = master.clone().map(|sid| (sid, line.clone()));
        st.carry = workers.clone();
        // this window has the work from now on: written before anything starts
        drop(st);
        self.write(false);
        crate::restore::after_boot(self.m.clone(), go, crate::restore::Mode::Resume);
        Ok(json!({"sid": master, "line": line, "switched": switched, "asked": asked, "workers": workers.iter().map(|w| w.name.clone()).collect::<Vec<_>>(), "saved": mf.at}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ma-resume-unit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn saved(folder: &str, at: u64, owner: Option<Owner>) -> Manifest {
        Manifest {
            at,
            sid: Some("S".into()),
            line: Some("claude".into()),
            workers: vec![WorkerSnap { name: "ana".into(), cwd: "/w/a".into(), sid: "A".into(), pane: 2, state: "alive".into(), backend: "tui".into(), ..Default::default() }],
            folder: Some(folder.into()),
            owner,
            ..Default::default()
        }
    }

    fn store_with(line: &str) -> Store {
        let dir = tmp("store");
        std::fs::write(dir.join("commands.toml"), format!("[[command]]\nname = \"c\"\nline = {line:?}\n")).unwrap();
        Store::load(dir.join("commands.toml"))
    }

    #[test]
    fn two_folders_get_two_files_and_the_same_folder_always_the_same() {
        let (a, b) = (Path::new("/p/one"), Path::new("/q/one"));
        assert_ne!(key(a), key(b), "same folder name, different folders");
        assert_eq!(key(a), key(Path::new("/p/one")));
        assert!(key(Path::new("/p/with space ünï")).starts_with("with_space__n_-"), "{}", key(Path::new("/p/with space ünï")));
        let d = tmp("keys");
        assert_ne!(state_path(&d, a), state_path(&d, b));
        assert!(state_path(&d, a).starts_with(&d));
    }

    #[test]
    fn the_state_dir_follows_the_override_else_the_commands_file() {
        let get = |m: &'static [(&'static str, &'static str)]| move |k: &str| m.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        assert_eq!(state_dir(&get(&[("MASTER_AGENT_STATE_DIR", "/s")])), PathBuf::from("/s"));
        assert_eq!(state_dir(&get(&[("MASTER_AGENT_CONFIG", "/c/commands.toml")])), PathBuf::from("/c/state"));
        assert_eq!(state_dir(&get(&[("HOME", "/h")])), PathBuf::from("/h/.config/master-agent/state"));
    }

    /// The file is written whole or not at all: a temp file torn by a crash never replaces (or hides) the good file, the file is 0600 in a 0700 folder,
    /// and a reader that looks all the time never sees half a file while the window rewrites it.
    #[test]
    fn the_state_file_is_atomic_0600_and_a_torn_temp_file_never_replaces_the_good_one() {
        let d = tmp("atomic");
        let folder = Path::new("/p/proj");
        let path = state_path(&d, folder);
        restart::write_manifest(&path, &saved("/p/proj", restart::now(), None)).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700);
        // a crash in the middle of a later write: a torn temp file next to the good one, of the kind write_private makes (and of the old kind)
        for torn in [format!(".{}.4242.tmp", path.file_name().unwrap().to_string_lossy()), "resume-x.tmp".to_string()] {
            std::fs::write(d.join(torn), "{\"v\": 1, \"at\": 1, \"workers\": [{\"name\": \"half").unwrap();
        }
        let mf = load(&d, folder, restart::now()).expect("the good file is still the state");
        assert_eq!(mf.workers.len(), 1);
        assert_eq!(mf.workers[0].name, "ana");
        // the next write replaces it whole, and leaves no temp file of its own behind
        let mut next = saved("/p/proj", restart::now(), None);
        next.workers[0].name = "bob".into();
        restart::write_manifest(&path, &next).unwrap();
        assert_eq!(load(&d, folder, restart::now()).unwrap().workers[0].name, "bob");
        let mine: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(&format!(".{}.", std::process::id()))).collect();
        assert!(mine.is_empty(), "{mine:?}");
        // a write that cannot rename (the target is a folder) fails and leaves nothing of its own either
        let blocked = d.join("blocked.json");
        std::fs::create_dir(&blocked).unwrap();
        assert!(restart::write_manifest(&blocked, &next).is_err());
        assert!(std::fs::read_dir(&d).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().ends_with(&format!("{}.tmp", std::process::id()))));
        // a reader never sees half a file
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (p2, s2) = (path.clone(), stop.clone());
        let reader = std::thread::spawn(move || {
            let mut seen = 0;
            while !s2.load(Ordering::SeqCst) {
                let text = std::fs::read_to_string(&p2).expect("the file is always there");
                assert!(restart::parse_manifest(&text, restart::now(), None).is_some(), "half a file: {text:?}");
                seen += 1;
            }
            seen
        });
        for i in 0..300 {
            let mut m = saved("/p/proj", restart::now(), None);
            m.workers[0].name = format!("w{i}-{}", "x".repeat(i * 20));
            restart::write_manifest(&path, &m).unwrap();
        }
        stop.store(true, Ordering::SeqCst);
        assert!(reader.join().unwrap() > 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_offer_needs_a_fresh_state_for_this_folder_with_something_in_it_and_no_live_window() {
        let d = tmp("offer");
        let folder = Path::new("/p/proj");
        let path = state_path(&d, folder);
        let store = store_with("claude");
        let now = 2_000_000_000;
        let write = |m: &Manifest| restart::write_manifest(&path, m).unwrap();
        assert_eq!(offer(&d, folder, now, &store), None, "no file");
        write(&saved("/p/proj", now - 5 * 60, None));
        let o = offer(&d, folder, now, &store).expect("fresh, nobody owns it");
        assert_eq!((o.age_s, o.sid.as_deref(), o.line.as_deref(), o.workers.clone()), (300, Some("S"), Some("claude"), vec!["ana".to_string()]));
        assert_eq!(o.what(), "master + 1 worker");
        // exactly 14 days is still fine, a second more is not
        write(&saved("/p/proj", now - MAX_AGE_S, None));
        assert!(offer(&d, folder, now, &store).is_some());
        write(&saved("/p/proj", now - MAX_AGE_S - 1, None));
        assert_eq!(offer(&d, folder, now, &store), None, "older than 14 days");
        // nothing in it
        let mut empty = saved("/p/proj", now, None);
        (empty.sid, empty.workers) = (None, vec![]);
        write(&empty);
        assert_eq!(offer(&d, folder, now, &store), None, "no master session and no worker");
        // one worker is enough
        empty.workers = saved("/p/proj", now, None).workers;
        write(&empty);
        assert_eq!(offer(&d, folder, now, &store).unwrap().what(), "1 worker");
        // another folder's content under this folder's name is not ours
        write(&saved("/p/other", now, None));
        assert_eq!(offer(&d, folder, now, &store), None, "foreign folder inside the file");
        // a live window owns it: its pid exists and its socket answers; a dead one does not count
        let sock = d.join("live.sock");
        let _l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let live = Owner { pid: std::process::id(), sock: sock.display().to_string() };
        write(&saved("/p/proj", now, Some(live.clone())));
        assert_eq!(offer(&d, folder, now, &store), None, "a live window has the work");
        write(&saved("/p/proj", now, Some(Owner { pid: std::process::id(), sock: d.join("gone.sock").display().to_string() })));
        assert!(offer(&d, folder, now, &store).is_some(), "its pid lives but its socket does not answer: another process with a reused pid");
        write(&saved("/p/proj", now, Some(Owner { pid: 4_000_000, ..live })));
        assert!(offer(&d, folder, now, &store).is_some(), "pid gone");
        // a one-off command is not kept: the master cannot be started from the home screen, the workers can
        let mut one_off = saved("/p/proj", now, None);
        one_off.line = Some("SECRET=x claude".into());
        write(&one_off);
        let o = offer(&d, folder, now, &store).unwrap();
        assert_eq!((o.line.clone(), o.what()), (None, "master (one-off) + 1 worker".to_string()));
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(offer(&d, folder, now, &store), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_state_is_written_on_change_on_a_missing_file_and_as_a_heartbeat_only() {
        assert!(due("a", "b", 100, 100, true), "changed");
        assert!(!due("a", "a", 100, 100 + HEARTBEAT_S - 1, true), "unchanged and recent: no write");
        assert!(due("a", "a", 100, 100 + HEARTBEAT_S, true), "unchanged, but the last write is old: the age follows");
        assert!(due("a", "a", 100, 101, false), "the file was deleted");
    }

    #[test]
    fn the_age_is_said_in_words() {
        for (s, want) in [(0, "just now"), (59, "just now"), (60, "1 min ago"), (3599, "59 min ago"), (3600, "1 h ago"), (86_399, "23 h ago"), (86_400, "1 days ago"), (13 * 86_400, "13 days ago")] {
            assert_eq!(age_text(s), want, "{s}");
        }
    }
}
