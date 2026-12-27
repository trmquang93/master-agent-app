//! The hub's side of notifications: what a phone hears when a pane begins to wait and the app is not looking. The content is sealed with a
//! key of that phone's pairing and handed to the relay (relay/) with the phone's ticket, so the relay, Apple and Google see a ticket, a
//! time and a length. docs/hub/protocol.md, "Notifications".
use super::server::{Attention, Over, Push};
use super::summary;
use super::wire;
use serde_json::json;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The file in the hub's folder that names the relay: one line. The address is not in the source.
pub const FILE: &str = "relay.url";
/// What a release was built with, from the publisher's own value (scripts/sign-release.sh). Other builds have none.
const BUILT_IN: Option<&str> = option_env!("MA_RELAY_URL");
/// A name as long as this is cut: the whole note must fit a notification.
const NAME: usize = 60;
/// Notes waiting for a slow relay; more are dropped.
const QUEUE: usize = 64;
/// More waiting questions than this do not fit a note: it then names none, and nothing is removed on its word.
const OPEN: usize = 32;
/// The bytes of a note before it is sealed: what the relay takes of a sealed one (3000 characters) holds 2222.
const PLAIN: usize = 2200;

struct Job {
    /// the relay's path: a silent one has its own, which an older relay refuses instead of ringing the phone
    path: &'static str,
    ticket: String,
    sealed: String,
}

pub struct Relay {
    url: String,
    tx: SyncSender<Job>,
    gone: Arc<Mutex<Vec<String>>>,
    queued: Arc<AtomicUsize>,
}

/// MASTER_AGENT_RELAY, else the hub folder's relay.url, else what the release was built with. The first that is there counts, also
/// when it is empty: that turns notifications off.
fn address(env: Option<String>, file: Option<String>, built_in: Option<&str>) -> String {
    env.or(file).or_else(|| built_in.map(String::from)).unwrap_or_default().trim().trim_end_matches('/').to_string()
}

/// The relay of the hub whose folder is `dir`. A debug build (a test) never takes the built-in one.
pub fn configured(dir: &Path) -> Box<dyn Push> {
    let file = dir.join(FILE);
    let built_in = BUILT_IN.filter(|_| !cfg!(debug_assertions));
    match address(std::env::var("MASTER_AGENT_RELAY").ok(), std::fs::read_to_string(&file).ok(), built_in).as_str() {
        "" => eprintln!("hub: notifications are off: no relay address (MASTER_AGENT_RELAY or {})", file.display()),
        url if safe(url) => return Box::new(Relay::new(url.to_string())),
        url => eprintln!("hub: notifications are off: the relay must be https ({url})"),
    }
    Box::new(super::server::NoPush)
}

/// The file in the hub's folder that names another relay for remote access alone: a try-out of one, with notifications left where they are.
pub const REMOTE_FILE: &str = "remote.url";

/// The relay of remote access: the one `remote.url` in the hub's folder names, else the one of notifications. An empty or unsafe
/// `remote.url`: none.
pub fn remote_relay(dir: &Path, notifications: Option<&str>) -> Option<String> {
    let url = match std::fs::read_to_string(dir.join(REMOTE_FILE)) {
        Ok(s) => s.trim().trim_end_matches('/').to_string(),
        Err(_) => notifications?.to_string(),
    };
    safe(&url).then_some(url)
}

/// https, or a relay on this Mac.
fn safe(url: &str) -> bool {
    url.starts_with("https://") || url.strip_prefix("http://127.0.0.1:").is_some_and(|p| p.parse::<u16>().is_ok())
}

/// One request; the answer's status. Through curl like the updater: no TLS stack in the binary, the system's trust and proxy. The body
/// goes on stdin, so no other process reads the ticket in the list of commands.
fn post(url: &str, body: &str) -> std::io::Result<u16> {
    let mut curl = Command::new("curl")
        .args(["-sS", "--tlsv1.2", "--proto", "=https,http", "--max-time", "15", "--noproxy", "127.0.0.1", "-H", "content-type: application/json"])
        .args(["--data-binary", "@-", "-o", "/dev/null", "-w", "%{http_code}", url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    curl.stdin.take().expect("piped").write_all(body.as_bytes())?;
    let out = curl.wait_with_output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0))
}

impl Relay {
    fn new(url: String) -> Relay {
        let (tx, rx) = sync_channel::<Job>(QUEUE);
        let gone = Arc::new(Mutex::new(Vec::new()));
        let dead = gone.clone();
        let queued = Arc::new(AtomicUsize::new(0));
        let left = queued.clone();
        let base = url.clone();
        // the hub holds its lock while it tells of a question: the network is for another thread
        std::thread::spawn(move || {
            let mut old_relay = false;
            for job in rx {
                match post(&format!("{base}{}", job.path), &json!({"ticket": job.ticket, "sealed": job.sealed}).to_string()) {
                    Ok(200) => {}
                    Ok(404) if job.path == CLEAR => {
                        if !std::mem::replace(&mut old_relay, true) {
                            eprintln!("hub: the relay is too old to remove notifications: the phone removes them when its app is opened");
                        }
                    }
                    // the ticket is no good, or the phone's token is dead: the app sends a new one when it next connects
                    Ok(401 | 410) => dead.lock().unwrap().push(job.ticket),
                    Ok(0) => eprintln!("hub: a notification was not sent: the relay does not answer"),
                    Ok(code) => eprintln!("hub: a notification was not sent: the relay answered {code}"),
                    Err(e) => eprintln!("hub: a notification was not sent: {e}"),
                }
                left.fetch_sub(1, Ordering::SeqCst);
            }
        });
        Relay { url, tx, gone, queued }
    }

    fn queue(&self, job: Job) {
        self.queued.fetch_add(1, Ordering::SeqCst);
        if self.tx.try_send(job).is_err() {
            self.queued.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn cut(s: &str) -> String {
    s.chars().take(NAME).collect()
}

/// What the phone reads: enough to say who needs it and to open that pane. No command, path or text of the question. Of a finished
/// turn, also what the master reported.
fn note(what: &Attention, at_ms: u64) -> String {
    let mut note = json!({"v": 1, "at": at_ms, "mac": {"id": what.mac_id, "name": cut(what.mac)}, "master": {"id": what.master_id, "name": cut(what.master)},
                          "pane": what.pane, "worker": cut(what.worker), "role": what.role, "ask": what.ask});
    if what.open.len() <= OPEN {
        note["open"] = json!(what.open);
    }
    if what.stop {
        note["stop"] = true.into();
    }
    // `said`: what the master reported stands where the Mac's name does, so that an app from before this shows it too. It gets
    // what room is left.
    let mut text = what.text.to_string();
    while !text.is_empty() {
        let mut said = note.clone();
        said["said"] = true.into();
        said["mac"]["name"] = text.as_str().into();
        let said = said.to_string();
        if said.len() <= PLAIN {
            return said;
        }
        text = summary::cut(&text, text.chars().count().saturating_sub(20));
    }
    note.to_string()
}

/// What the phone's app reads out of a silent push; None: too many questions to name, so it says nothing.
fn over_note(what: &Over, at_ms: u64) -> Option<String> {
    let mut note = json!({"v": 1, "at": at_ms, "mac": {"id": what.mac_id}, "open": what.open});
    if let Some(id) = what.master_id {
        note["master"] = json!({"id": id});
    }
    (what.open.len() <= OPEN).then(|| note.to_string())
}

const PUSH: &str = "/v1/push";
const CLEAR: &str = "/v1/clear";

impl Push for Relay {
    fn url(&self) -> Option<&str> {
        Some(&self.url)
    }
    fn attention(&self, what: &Attention) {
        let (now, note) = (crate::remote::unix_ms(), note(what, crate::remote::unix_ms()));
        // connected devices too: a phone that just went to sleep still looks connected for a while, and the app in front shows none
        // a stop goes only to an app that words it: an older one would call it a question
        for d in what.devices.iter().filter(|d| !d.expired(now) && (d.stops || !what.stop)) {
            let Some(ticket) = d.push.clone() else { continue };
            self.queue(Job { path: PUSH, ticket, sealed: wire::seal_push(&d.key, &note) });
        }
    }
    fn over(&self, what: &Over) {
        let now = crate::remote::unix_ms();
        let Some(note) = over_note(what, now) else { return };
        for d in what.devices.iter().filter(|d| d.clears && !d.expired(now)) {
            let Some(ticket) = d.push.clone() else { continue };
            self.queue(Job { path: CLEAR, ticket, sealed: wire::seal_push(&d.key, &note) });
        }
    }
    fn flush(&self) {
        let t = Instant::now();
        while self.queued.load(Ordering::SeqCst) > 0 && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn gone(&self) -> Vec<String> {
        std::mem::take(&mut self.gone.lock().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_opens_with_its_phones_key_alone_and_fits_a_notification() {
        let long = "ệ".repeat(500);
        let open: Vec<String> = (0..OPEN).map(|n| format!("{}:{}", 1000 + n, "f".repeat(24))).collect();
        let what = Attention { devices: &[], mac_id: "m", mac: &long, master_id: "w", master: &long, pane: 2, worker: &long, role: "worker", ask: "a1", stop: true, text: &long, open: &open };
        let plain = note(&what, 7);
        let sealed = wire::seal_push(&[1; 32], &plain);
        assert!(sealed.len() <= 3000, "the relay refuses more: {}", sealed.len());
        assert_eq!(wire::open_push(&[1; 32], &sealed).as_deref(), Some(plain.as_str()));
        assert_eq!(wire::open_push(&[2; 32], &sealed), None);
        assert_ne!(sealed, wire::seal_push(&[1; 32], &plain), "a new nonce each time");
        assert_eq!(wire::open_push(&[1; 32], "AAAA"), None);
    }

    #[test]
    fn a_stop_says_what_was_reported_where_the_macs_name_stands() {
        let what = Attention { devices: &[], mac_id: "m", mac: "Mini", master_id: "w", master: "alpha", pane: 2, worker: "", role: "master", ask: "stop-1", stop: true, text: "Đã xong.\nCần bạn: duyệt", open: &[] };
        let read = |w: &Attention| serde_json::from_str::<serde_json::Value>(&note(w, 7)).unwrap();
        let said = read(&what);
        assert_eq!((said["mac"]["name"].as_str(), said["said"].as_bool()), (Some("Đã xong.\nCần bạn: duyệt"), Some(true)));
        let unknown = read(&Attention { text: "", ..what });
        assert_eq!((unknown["mac"]["name"].as_str(), unknown["said"].as_bool()), (Some("Mini"), None));
        // the longest the summary gets is kept whole when the note is otherwise short
        let long = "ệ".repeat(300);
        assert_eq!(read(&Attention { text: &long, ..what })["mac"]["name"], long.as_str());
    }

    #[test]
    fn the_environment_wins_over_the_file_and_the_file_over_the_release() {
        let some = |s: &str| Some(s.to_string());
        let built = Some("https://built.example");
        assert_eq!(address(some("https://env.example"), some("https://file.example"), built), "https://env.example");
        assert_eq!(address(None, some("https://file.example/\n"), built), "https://file.example");
        assert_eq!(address(None, None, built), "https://built.example");
        // there and empty is off, not "ask the next one"
        assert_eq!((address(some(""), some("https://file.example"), built), address(None, some("\n"), built)), (String::new(), String::new()));
        assert_eq!(address(None, None, None), "");
    }

    #[test]
    fn remote_url_names_another_relay_for_remote_access_alone() {
        let dir = tempfile::tempdir().unwrap();
        let at = |push: Option<&str>| remote_relay(dir.path(), push);
        assert_eq!(at(Some("https://push.example")).as_deref(), Some("https://push.example"), "without the file: the one of notifications");
        assert_eq!(at(None), None);
        std::fs::write(dir.path().join(REMOTE_FILE), "https://try.example/\n").unwrap();
        assert_eq!(at(Some("https://push.example")).as_deref(), Some("https://try.example"));
        assert_eq!(at(None).as_deref(), Some("https://try.example"));
        for no in ["", "http://far.example"] {
            std::fs::write(dir.path().join(REMOTE_FILE), no).unwrap();
            assert_eq!(at(Some("https://push.example")), None, "{no:?} never falls back");
        }
    }

    #[test]
    fn only_https_or_this_mac_is_a_relay() {
        assert!(safe("https://relay.example") && safe("http://127.0.0.1:8787"));
        for no in ["http://relay.example", "http://127.0.0.1:1@evil.example", "file:///etc/passwd", "-K/etc/passwd"] {
            assert!(!safe(no), "{no}");
        }
    }
}
