//! What the daemon streams to an attached UI, and what a mirrored pane (the UI side) calls back.
use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

pub enum Frame {
    /// raw bytes a pane's child wrote (the UI feeds its own emulator with them)
    Out(u32, Vec<u8>),
    /// anything else, already a {"ev": ...} object
    Json(Value),
}

/// One attached client's queue. A client that does not keep up is cut off (overflow) rather than slowing a pane or eating memory;
/// it re-attaches and gets a fresh snapshot.
pub struct Tap {
    tx: Sender<Frame>,
    pub overflow: AtomicBool,
    /// the terminal this client is in, when it can show notifications (said in its attach request)
    pub terminal: OnceLock<&'static str>,
    /// frames written to the client so far: a daemon that ends waits while this still grows
    pub written: AtomicU64,
}

impl Tap {
    pub fn new(cap: usize) -> (Arc<Tap>, Receiver<Frame>) {
        let (tx, rx) = bounded(cap);
        (Arc::new(Tap { tx, overflow: AtomicBool::new(false), terminal: OnceLock::new(), written: AtomicU64::new(0) }), rx)
    }

    /// false when the client is gone or too slow
    pub fn send(&self, f: Frame) -> bool {
        match self.tx.try_send(f) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                self.overflow.store(true, Ordering::SeqCst);
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    pub fn cut(&self) {
        self.overflow.store(true, Ordering::SeqCst);
    }
}

/// The UI side's way to reach the daemon (fire and forget: the UI thread never waits for a network round trip).
pub trait Remote: Send + Sync {
    fn input(&self, pane: u32, bytes: &[u8]);
    fn resize(&self, pane: u32, rows: u16, cols: u16);
    fn respawn(&self, pane: u32, argv: Vec<String>);
    /// end the daemon and every pane in it
    fn shutdown(&self);
    /// end the daemon and every pane in it, and tell it that this window starts master-agent again
    fn restart(&self);
    /// a restart waits for the busy panes: the daemon sends nothing new while it is on
    fn drain(&self, on: bool);
    /// ask the daemon's updater for something (check, auto_on, auto_off, dismiss)
    fn update(&self, action: &str);
    fn layout_reply(&self, rid: u64, r: Result<serde_json::Value, String>);
    /// the account box (`Manager::account_action`): waits for the daemon's answer, so not for the UI thread
    fn account(&self, args: &serde_json::Value) -> Result<serde_json::Value, String>;
}
