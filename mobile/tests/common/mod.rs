//! The app run headless: the real code, the plugins' stand-ins for camera, Keychain and Face ID, no window.
#![allow(dead_code)]
pub mod mac;

use ma_mobile::{Action, Key, Phone};
use rustcanvas::{Insets, Runtime};
use std::time::{Duration, Instant};

pub struct App {
    pub rt: Runtime<Phone>,
    pub dir: std::path::PathBuf,
}

pub fn start(name: &str) -> App {
    start_sized(name, 393.0, 852.0)
}

pub fn start_sized(name: &str, w: f32, h: f32) -> App {
    start_with(name, |_| {}, w, h)
}

/// Like `start`, with `prepare` run on the app's fresh data folder before the app opens it (e.g. models on disk).
pub fn start_with(name: &str, prepare: impl FnOnce(&std::path::Path), w: f32, h: f32) -> App {
    let dir = std::env::temp_dir().join(format!("ma-mobile-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    prepare(&dir);
    let mut rt = Runtime::<Phone>::new(dir.to_str().unwrap());
    rt.resize(w, h, Insets { top: 59.0, left: 0.0, bottom: 34.0, right: 0.0 });
    let mut app = App { rt, dir };
    app.settle();
    app
}

/// The usual phone size, with `prepare` run on the fresh data folder first.
pub fn started(name: &str, prepare: impl FnOnce(&std::path::Path)) -> App {
    start_with(name, prepare, 393.0, 852.0)
}

impl App {
    pub fn settle(&mut self) {
        self.rt.settle();
        self.rt.frame();
    }

    pub fn cmd(&mut self, line: &str) -> String {
        let out = self.rt.run_command(line);
        self.settle();
        out
    }

    pub fn act(&mut self, a: Action) {
        self.rt.dispatch(a);
        self.settle();
    }

    /// Taps what is on screen; fails when it is not there.
    pub fn tap(&mut self, id: &str) {
        let out = self.cmd(&format!("do {id}"));
        assert!(!out.contains("\"ok\":false"), "cannot do {id}: {out}");
    }

    /// Lets `secs` pass with nothing done, on both of the phone's clocks.
    pub fn wait(&mut self, secs: i64) {
        self.clocks(secs, secs);
    }

    /// Moves the two clocks on their own.
    pub fn clocks(&mut self, wall: i64, boot: i64) {
        let now = self.rt.app.clock.unwrap_or_else(ma_mobile::idle::now);
        self.rt.app.clock = Some(ma_mobile::idle::At { wall: now.wall + wall * 1000, boot: now.boot + boot * 1000 });
        self.settle();
    }

    /// The app is killed and started again on what it stored.
    pub fn restart(&mut self) {
        self.rt = Runtime::<Phone>::new(self.dir.to_str().unwrap());
        self.rt.resize(393.0, 852.0, Insets { top: 59.0, left: 0.0, bottom: 34.0, right: 0.0 });
        self.settle();
    }

    pub fn see(&mut self) -> String {
        self.cmd("ls")
    }

    pub fn chat(&mut self, key: &Key) {
        self.act(Action::OpenChat(key.clone()));
    }

    pub fn ask_of(&self, key: &Key) -> Option<String> {
        self.rt.app.pane(key).and_then(|(_, _, p)| p.ask.as_ref().map(|a| a.id.clone()))
    }

    /// Taps choice `n` of the question that `key`'s card shows.
    pub fn answer(&mut self, key: &Key, n: usize) {
        let ask = self.ask_of(key).expect("no question to answer");
        self.tap(&format!("answer:{n}:{ask}"));
    }

    /// Runs the app until `done`, for what another thread or process has to bring.
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&mut App) -> bool) {
        let t = Instant::now();
        loop {
            self.settle();
            if done(self) {
                return;
            }
            assert!(t.elapsed() < Duration::from_secs(30), "never happened: {what}\n{}", self.see());
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
