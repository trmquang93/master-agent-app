//! The attach stream loses and doubles nothing: a mirror that starts from a snapshot taken in the middle of heavy output and then
//! follows the stream ends with exactly the daemon's screen and scrollback.
use ma_core::screen::{text_with_scrollback, Screen, Vt100Screen};
use ma_core::tap::{Frame, Tap};
use ma_core::{Config, Manager};
use ma_proto::SpawnReq;
use std::time::{Duration, Instant};

#[test]
fn snapshot_plus_stream_equals_the_daemons_screen() {
    let m = Manager::new(Config { scrollback: 5000, default_size: (20, 60), ..Config::default() });
    let pane = m
        .spawn(SpawnReq {
            name: "flood".into(),
            argv: vec!["sh".into(), "-c".into(), "i=0; while [ $i -lt 12000 ]; do echo \"line-$i \\033[31mred\\033[0m 日本語 ế\"; i=$((i+1)); done; echo DONE; sleep 60".into()],
            cwd: "/tmp".into(),
            env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(),
            rows: Some(20),
            cols: Some(60),
            on_exit: None,
            ..Default::default()
        })
        .unwrap();
    std::thread::sleep(Duration::from_millis(150)); // mid-stream
    let (tap, rx) = Tap::new(1 << 20);
    let snaps = m.attach(tap.clone());
    assert_eq!(snaps.len(), 1);
    let mut mirror = Vt100Screen::new(20, 60, 5000);
    mirror.process(&snaps[0].0.ansi);
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        while let Ok(f) = rx.try_recv() {
            if let Frame::Out(_, b) = f {
                mirror.process(&b);
            }
        }
        if pane.screen_text(30, false).iter().any(|l| l.contains("DONE")) {
            std::thread::sleep(Duration::from_millis(200));
            while let Ok(f) = rx.try_recv() {
                if let Frame::Out(_, b) = f {
                    mirror.process(&b);
                }
            }
            break;
        }
        assert!(Instant::now() < end, "the flood did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut theirs = pane.st.lock().unwrap();
    let want = text_with_scrollback(&mut *theirs.screen, 100_000);
    let got = text_with_scrollback(&mut mirror, 100_000);
    assert_eq!(got.len(), want.len(), "same number of lines (scrollback + screen)");
    assert_eq!(got, want, "same text, line for line");
    assert_eq!(mirror.cursor(), theirs.screen.cursor());
    drop(theirs);
    m.detach(&tap);
    pane.kill(true);
}

#[test]
fn snapshot_replays_attributes_and_modes() {
    let mut a = Vt100Screen::new(10, 40, 1000);
    a.process(b"\x1b[?2004h\x1b[1;31mbold red\x1b[0m\r\n");
    for i in 0..30 {
        a.process(format!("row {i}\r\n").as_bytes());
    }
    a.process(b"\x1b[7mreverse\x1b[0m \xe6\x97\xa5\xe6\x9c\xac");
    let mut b = Vt100Screen::new(10, 40, 1000);
    let mut snap = a.scrollback_ansi();
    snap.extend(a.state_ansi());
    b.process(&snap);
    assert_eq!(text_with_scrollback(&mut a, 1000), text_with_scrollback(&mut b, 1000));
    assert_eq!(a.modes(), b.modes());
    assert_eq!(a.cursor(), b.cursor());
    let last = a.rows().iter().position(|r| r.contains("reverse")).unwrap() as u16;
    assert_eq!(a.cell(last, 0), b.cell(last, 0), "attributes survive");
    // the first scrollback line kept its colour
    a.set_scrollback(a.scrollback_len());
    b.set_scrollback(b.scrollback_len());
    assert_eq!(a.cell(0, 0), b.cell(0, 0));
    assert!(a.cell(0, 0).unwrap().bold);
}
