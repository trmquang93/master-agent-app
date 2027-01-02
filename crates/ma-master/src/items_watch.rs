//! The open items of the master's focus, for the window's board: read from `<notes>/focus/<id>/items.json` by a thread that only reads, and handed
//! to the manager (`Manager::set_items`), which keeps them for an in-process window and streams them to an attached one.
//!
//! No side effects on a timer: the notes folder is opened without creating it (`NotesAdapter::notes_existing`), the items are read with
//! `Notes::items_view` (no render of open-items.md, no file made), and while there is no folder, no session id or no focus nothing is read at all.
use crate::master_notes::NotesAdapter;
use ma_core::Manager;
use ma_notes::{Me, Notes};
use ma_proto::{BoardItems, OpenItem};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

/// (modified, size) of a file, None when it is not there.
type Sig = Option<(SystemTime, u64)>;

#[derive(Default)]
struct St {
    focus: Option<String>,
    resolved: Option<Instant>,
    last_poll: Option<Instant>,
    sigs: Option<[Sig; 5]>,
}

pub struct ItemsWatch {
    m: Weak<Manager>,
    notes: Arc<NotesAdapter>,
    nudged: AtomicBool,
    st: Mutex<St>,
    started: AtomicBool,
    /// how often (ms) the files are looked at, and the master's focus is looked up again
    poll_ms: AtomicU64,
    resolve_ms: AtomicU64,
}

impl ItemsWatch {
    pub fn new(m: &Arc<Manager>, notes: Arc<NotesAdapter>) -> Arc<ItemsWatch> {
        Arc::new(ItemsWatch {
            m: Arc::downgrade(m),
            notes,
            nudged: AtomicBool::new(false),
            st: Mutex::new(St::default()),
            started: AtomicBool::new(false),
            poll_ms: AtomicU64::new(1000),
            resolve_ms: AtomicU64::new(2000),
        })
    }

    /// How often the files are looked at and the focus is looked up again (default 1 s and 2 s; a test slows them to prove a nudge).
    pub fn set_every(&self, poll: Duration, resolve: Duration) {
        self.poll_ms.store(poll.as_millis() as u64, Ordering::SeqCst);
        self.resolve_ms.store(resolve.as_millis() as u64, Ordering::SeqCst);
    }

    /// Something that changes the items just happened (the `items` and `master_start` tools): look at once, not at the next poll.
    pub fn nudge(&self) {
        self.nudged.store(true, Ordering::SeqCst);
    }

    /// Start the thread (once). It ends with the window (`Manager::shutdown`) or when the manager is gone.
    pub fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let w = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(50));
            let Some(m) = w.m.upgrade() else { return };
            if m.shutdown.load(Ordering::SeqCst) {
                return;
            }
            w.step(&m);
        });
    }

    /// One 50 ms step of the thread: a nudge is answered at once, otherwise the files are looked at every `poll`.
    fn step(&self, m: &Arc<Manager>) {
        let forced = self.nudged.swap(false, Ordering::SeqCst);
        let due = {
            let mut st = self.st.lock().unwrap();
            let due = st.last_poll.map_or(true, |t| t.elapsed() >= Duration::from_millis(self.poll_ms.load(Ordering::SeqCst)));
            if forced || due {
                st.last_poll = Some(Instant::now());
            }
            due
        };
        if forced || due {
            self.refresh(m, forced);
        }
    }

    /// Look now (what the thread does on its schedule; a test calls it directly). `force`: read the files even when they look unchanged.
    pub fn refresh(&self, m: &Arc<Manager>, force: bool) {
        let master = m.master.load(Ordering::SeqCst);
        if master == 0 {
            return;
        }
        let Some(notes) = self.notes.notes_existing() else {
            m.set_items(BoardItems::default());
            return;
        };
        let mut st = self.st.lock().unwrap();
        if force || st.resolved.map_or(true, |t| t.elapsed() >= Duration::from_millis(self.resolve_ms.load(Ordering::SeqCst))) {
            st.resolved = Some(Instant::now());
            let focus = self.focus_of(&notes, master);
            if focus != st.focus {
                st.focus = focus;
                st.sigs = None;
            }
        }
        let Some(fid) = st.focus.clone() else {
            m.set_items(BoardItems::default());
            return;
        };
        let sigs = signature(&notes, &fid);
        if !force && st.sigs.as_ref() == Some(&sigs) {
            return;
        }
        st.sigs = Some(sigs);
        drop(st);
        m.set_items(board(&notes, &fid));
    }

    /// The focus the master's session holds (read only), None while its session id is not known or it holds none.
    fn focus_of(&self, notes: &Notes, master: u32) -> Option<String> {
        let sid = self.notes.session_of(master)?;
        let me = Me::new(&format!("cli_{sid}"), &sid, "unknown");
        let rec = notes.my_record(&me).ok()?;
        rec.get("id").and_then(|v| v.as_str()).map(String::from)
    }
}

fn signature(notes: &Notes, fid: &str) -> [Sig; 5] {
    let dir = notes.root.join("focus").join(fid);
    let sig = |name: &str| std::fs::metadata(dir.join(name)).ok().and_then(|md| Some((md.modified().ok()?, md.len())));
    [sig("items.json"), sig("focus.json"), sig("open-items.legacy.md"), sig("open-items.md"), sig("done.json")]
}

/// The items of `fid`, as the window gets them: the worker's name looked up in focus.json by the item's session; and the workers stopped with a summary
/// (done.json).
pub fn board(notes: &Notes, fid: &str) -> BoardItems {
    let v = notes.items_view(fid);
    let items = v
        .items
        .into_iter()
        .map(|i| {
            let worker = v.workers.iter().find(|(id, _)| !i.session.is_empty() && *id == i.session).map(|(_, n)| n.clone()).unwrap_or(i.worker);
            OpenItem { id: i.id, kind: i.kind, text: i.text, session: i.session, worker, since: i.since, due: i.due }
        })
        .collect();
    BoardItems { focus: Some(fid.to_string()), items, legacy: v.legacy as u32, unreadable: v.unreadable, done: crate::done::read(&notes.root, fid) }
}
