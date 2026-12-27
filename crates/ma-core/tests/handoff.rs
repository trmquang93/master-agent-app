//! Handing the panes of one manager to another (what a standalone restart does): the child, its screen and its hook state carry over, the
//! reader that was parked reads nothing more, and a failed handoff (thaw) leaves everything as it was.
use ma_core::handoff::ManagerSnap;
use ma_core::{Config, Manager};
use ma_proto::SpawnReq;
use serde_json::json;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timeout: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn echoing(m: &Arc<Manager>, name: &str) -> Arc<ma_core::pane::Pane> {
    m.spawn(SpawnReq {
        name: name.into(),
        argv: vec!["/bin/sh".into(), "-c".into(), "echo ready-$$; while read l; do echo got:$l; done".into()],
        cwd: "/tmp".into(),
        env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(),
        rows: Some(24),
        cols: Some(80),
        on_exit: None,
        ..Default::default()
    })
    .unwrap()
}

fn text(p: &ma_core::pane::Pane) -> String {
    p.screen_text(50, true).join("\n")
}

/// a copy of each master fd, as the receiver of a SCM_RIGHTS message would have
fn copies(fds: &[RawFd]) -> Vec<OwnedFd> {
    fds.iter().map(|f| unsafe { OwnedFd::from_raw_fd(libc::fcntl(*f, libc::F_DUPFD_CLOEXEC, 3)) }).collect()
}

#[test]
fn a_frozen_manager_hands_its_pane_to_a_second_one_with_screen_hook_state_and_child() {
    let a = Manager::new(Config::default());
    let pa = echoing(&a, "w");
    until("the child printed", || text(&pa).contains("ready-"));
    pa.on_hook("UserPromptSubmit", &json!({"session_id": "S1", "transcript_path": "/t/x.jsonl"}));
    pa.hold("held words".into());
    assert_eq!(pa.state()["ui"], "busy");
    let pid = pa.state()["pid"].as_u64().unwrap();

    let fr = a.handoff_freeze(Duration::from_secs(3)).expect("freeze");
    assert!(a.frozen());
    let json = serde_json::to_string(&fr.snap).unwrap();
    let snap: ManagerSnap = serde_json::from_str(&json).unwrap();
    let b = Manager::new(Config::default());
    b.adopt(snap, copies(&fr.fds)).expect("adopt");

    let pb = b.pane(pa.id).unwrap();
    let s = pb.state();
    assert_eq!((s["pid"].as_u64(), s["proc"].as_str(), s["session_id"].as_str(), s["ui"].as_str()), (Some(pid), Some("alive"), Some("S1"), Some("busy")), "{s}");
    assert_eq!(s["signals"]["s1_busy"], true, "the busy flag is carried, not guessed");
    assert!(pb.st.lock().unwrap().hold.as_deref() == Some("held words"), "held text is carried");
    assert!(text(&pb).contains("ready-"), "the screen is the one it was:\n{}", text(&pb));
    assert!(s["signals"]["quiet_ms"].as_u64().unwrap() < 5000);
    // the new owner talks to the same child
    pb.user_input(b"abc\n");
    until("the child answers B", || text(&pb).contains("got:abc"));
    // and the old one reads nothing (its reader is parked) and writes nothing
    pa.user_input(b"zzz\n");
    std::thread::sleep(Duration::from_millis(400));
    assert!(!text(&pa).contains("got:abc") && !text(&pb).contains("got:zzz"), "A:\n{}\nB:\n{}", text(&pa), text(&pb));
    // the new manager carries on the ids
    let next = b.spawn(SpawnReq { name: "n".into(), argv: vec!["/usr/bin/true".into()], cwd: "/tmp".into(), env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(), rows: None, cols: None, on_exit: None, ..Default::default() }).unwrap();
    assert!(next.id > pa.id);
    pb.kill(true);
}

#[test]
fn a_handoff_that_does_not_happen_leaves_the_manager_as_it_was() {
    let a = Manager::new(Config::default());
    let p = echoing(&a, "w");
    until("the child printed", || text(&p).contains("ready-"));
    let was = a.draining.load(std::sync::atomic::Ordering::SeqCst);
    let fr = a.handoff_freeze(Duration::from_secs(3)).expect("freeze");
    p.user_input(b"while frozen\n"); // refused: nothing is typed
    std::thread::sleep(Duration::from_millis(300));
    assert!(!text(&p).contains("got:while"), "{}", text(&p));
    a.handoff_thaw(fr);
    assert!(!a.frozen() && a.draining.load(std::sync::atomic::Ordering::SeqCst) == was);
    p.user_input(b"back\n");
    until("the pane works again", || text(&p).contains("got:back"));
    p.kill(true);
}

#[test]
fn a_request_in_flight_holds_the_freeze_and_a_request_during_it_waits() {
    let a = Manager::new(Config::default());
    let g = a.enter();
    let err = a.handoff_freeze(Duration::from_millis(300)).err().expect("a call is running");
    assert!(err.contains("tool call"), "{err}");
    assert!(!a.frozen(), "a failed freeze lets the next request in");
    drop(g);
    let fr = a.handoff_freeze(Duration::from_secs(1)).unwrap();
    let a2 = a.clone();
    let t = std::thread::spawn(move || {
        let _g = a2.enter();
        Instant::now()
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!t.is_finished(), "the request waits while frozen");
    let at = Instant::now();
    a.handoff_thaw(fr);
    assert!(t.join().unwrap() >= at);
}


fn script(m: &Arc<Manager>, name: &str, sh: &str) -> Arc<ma_core::pane::Pane> {
    m.spawn(SpawnReq {
        name: name.into(),
        argv: vec!["/bin/sh".into(), "-c".into(), sh.into()],
        cwd: "/tmp".into(),
        env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(),
        rows: Some(24),
        cols: Some(80),
        on_exit: None,
        ..Default::default()
    })
    .unwrap()
}

/// Pass: a pane whose child has ended (its reader is gone, nobody will ever park it) does not keep the freeze from happening.
#[test]
fn an_ended_pane_does_not_stop_the_freeze() {
    let a = Manager::new(Config::default());
    let p = script(&a, "done", "echo bye; exit 3");
    until("the child ended", || p.state()["proc"] == "dead");
    let fr = a.handoff_freeze(Duration::from_secs(2)).expect("an ended pane is nothing to pause");
    assert!(fr.fds.is_empty(), "no master fd travels for an ended pane");
    a.handoff_thaw(fr);
}

/// A pane that stalls: its child reads nothing, a paste fills the pty's input queue, and the child then asks the terminal a question.
/// The answer cannot be written, so the pane's reader sits in that write and cannot be parked.
const STALL: &str = "stty raw -echo; echo raw; sleep 1; printf '\\033[6n'; sleep 5; cat > /dev/null";

fn stalled(m: &Arc<Manager>) -> Arc<ma_core::pane::Pane> {
    let p = script(m, "slow", STALL);
    let q = p.clone();
    until("the child put its terminal in raw mode", || text(&p).contains("raw"));
    std::thread::spawn(move || q.user_input(&vec![b'x'; 1 << 20]));
    p
}

/// Repro of the real refusal ("the output of master could not be paused"): a slow pane fails the freeze while it is slow, quickly (the freeze
/// itself never hangs: it used to wait for the stuck write to end), and a patient freeze works as soon as the child catches up.
#[test]
fn a_pane_that_is_stalled_cannot_be_paused_until_it_catches_up() {
    let a = Manager::new(Config::default());
    let p = stalled(&a);
    std::thread::sleep(Duration::from_millis(1500)); // (the child asks its question 1 s after "raw"; it reads again 5 s after that)
    let t = Instant::now();
    let err = a.handoff_freeze(Duration::from_millis(500)).err().expect("the reader is stuck in a write");
    assert!(err.contains("slow"), "{err}");
    assert!(t.elapsed() < Duration::from_millis(2000), "a refusal comes within its time, it does not wait for the stall: {:?}", t.elapsed());
    assert!(!a.frozen(), "a failed freeze leaves the manager as it was");
    let mut told = vec![];
    let fr = a
        .handoff_freeze_patiently(Duration::from_millis(500), Duration::from_secs(15), |why, _| told.push(why.to_string()))
        .expect("the child reads again after a few seconds: the patient freeze works");
    assert!(!told.is_empty() && told.iter().all(|w| w.contains("slow")), "each wait said why: {told:?}");
    assert!(a.frozen());
    a.handoff_thaw(fr);
    p.kill(true);
}

/// A failure that does not pass is not waited for.
#[test]
fn a_patient_freeze_gives_up_when_the_wait_is_over() {
    let a = Manager::new(Config::default());
    let g = a.enter();
    let t = Instant::now();
    let err = a.handoff_freeze_patiently(Duration::from_millis(200), Duration::from_millis(900), |_, _| {}).err().expect("a call keeps running");
    assert!(err.contains("tool call"), "{err}");
    assert!(t.elapsed() >= Duration::from_millis(900) && t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
    assert!(!a.frozen());
    drop(g);
}
