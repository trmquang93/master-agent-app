//! Unlocking this Mac's screen from the phone app: the lock state, the few keys that type the password at the lock screen, and the limits
//! on trying. The password comes in one sealed request, is typed and wiped: it is never stored, logged or passed to a window.
//!
//! The one rule: a key is posted only while the Mac says that its screen is locked, asked again before every key.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lock {
    Locked,
    Unlocked,
    /// no graphic session, not this user's screen, or no way to ask: nothing is typed
    #[default]
    Unknown,
}

impl Lock {
    /// As a device is told it.
    pub fn word(self) -> &'static str {
        match self {
            Lock::Locked => "locked",
            Lock::Unlocked => "unlocked",
            Lock::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// An arrow: it types nothing, and brings up the password field that macOS 26 and later hide until a first key.
    Reveal,
    Char(char),
    Enter,
}

/// The screen of this Mac, or a stand-in for it.
pub trait Screen: Send + Sync {
    fn lock(&self) -> Lock;
    /// Whether this process may post keys (Accessibility).
    fn permitted(&self) -> bool;
    /// Have macOS ask the person at the Mac for that permission; true: it was asked. A stand-in never does.
    fn ask_permission(&self) -> bool {
        false
    }
    /// Wake the display and count as the user being active: without that the lock screen refuses a right password.
    fn wake(&self) {}
    /// false: the key could not be posted
    fn press(&self, key: Press) -> bool;
    /// Lock it; false: there is no way to.
    fn lock_now(&self) -> bool {
        false
    }
    fn pause(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Unlocked,
    NotLocked,
    Permission,
    /// typed, and the screen is still locked
    Rejected,
    /// the screen stopped being locked while typing: nothing more was typed
    Interrupted,
    /// typed, and the Mac can no longer say
    Unconfirmed,
    Failed,
}

impl Outcome {
    /// The password was submitted and did not unlock: these count towards the lockout.
    fn refused(self) -> bool {
        matches!(self, Outcome::Rejected | Outcome::Unconfirmed)
    }

    /// For the reply: its code and words.
    pub fn error(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Outcome::Unlocked => return None,
            Outcome::NotLocked => ("not_locked", "The screen is not locked, or the Mac cannot tell. Nothing was typed."),
            Outcome::Permission => ("permission", "The Mac does not let master-agent type yet. On the Mac: allow master-agent in System Settings > Privacy & Security > Accessibility. The hub asked macOS for it; restart the hub to ask again if nothing showed."),
            Outcome::Rejected => ("rejected", "The Mac is still locked: it did not accept the password. If it changed, forget it in this app and enter it again."),
            Outcome::Interrupted => ("interrupted", "The screen changed while typing, so typing stopped."),
            Outcome::Unconfirmed => ("unconfirmed", "The password was typed, but the Mac cannot tell whether it unlocked."),
            Outcome::Failed => ("failed", "The Mac could not type."),
        })
    }
}

/// How long the display takes to wake, the password field to appear, and an unlock to show.
const WAKE_MS: u64 = 1500;
const REVEAL_MS: u64 = 800;
const KEY_MS: u64 = 20;
const CONFIRM_STEPS: u32 = 24;
const CONFIRM_MS: u64 = 250;

/// One attempt: it types the password once and never tries again by itself.
pub fn attempt(screen: &dyn Screen, password: &str) -> Outcome {
    if !screen.permitted() {
        return Outcome::Permission;
    }
    if screen.lock() != Lock::Locked {
        return Outcome::NotLocked;
    }
    screen.wake();
    screen.pause(WAKE_MS);
    if screen.lock() != Lock::Locked {
        return Outcome::NotLocked;
    }
    if !screen.press(Press::Reveal) {
        return Outcome::Failed;
    }
    screen.pause(REVEAL_MS);
    // one character a key, so that a first one the lock screen swallows cannot take the whole password with it
    for key in password.chars().map(Press::Char).chain([Press::Enter]) {
        if screen.lock() != Lock::Locked {
            return Outcome::Interrupted;
        }
        if !screen.press(key) {
            return Outcome::Failed;
        }
        screen.pause(KEY_MS);
    }
    for _ in 0..CONFIRM_STEPS {
        screen.pause(CONFIRM_MS);
        if screen.lock() == Lock::Unlocked {
            return Outcome::Unlocked;
        }
    }
    match screen.lock() {
        Lock::Locked => Outcome::Rejected,
        Lock::Unlocked => Outcome::Unlocked,
        Lock::Unknown => Outcome::Unconfirmed,
    }
}

/// How long a lock may take to show.
const LOCK_STEPS: u32 = 20;

/// Lock the screen: only one that is known to be unlocked is touched, and success is a screen seen locked.
pub fn lock_screen(screen: &dyn Screen) -> Result<(), (&'static str, &'static str)> {
    match screen.lock() {
        Lock::Locked => return Ok(()),
        // no one logged in, or another user at the screen
        Lock::Unknown => return Err(("unknown_screen", "The Mac cannot tell what is on its screen. Nothing was done.")),
        Lock::Unlocked => {}
    }
    if !screen.lock_now() {
        return Err(("failed", "The Mac could not lock its screen."));
    }
    for _ in 0..LOCK_STEPS {
        if screen.lock() == Lock::Locked {
            return Ok(());
        }
        screen.pause(CONFIRM_MS);
    }
    Err(("unconfirmed", "The Mac was asked to lock, but it does not say that it is locked."))
}

/// The longest password that is typed.
const MAX_CHARS: usize = 256;

pub fn usable(password: &str) -> bool {
    !password.is_empty() && password.chars().count() <= MAX_CHARS && !password.chars().any(char::is_control)
}

/// Overwrite a secret before its memory is given back.
pub fn wipe(s: &mut String) {
    // zeros are valid UTF-8
    for b in unsafe { s.as_bytes_mut() } {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    s.clear();
}

/// Between two attempts.
const GAP: Duration = Duration::from_secs(10);
/// Passwords refused in a row before no more are typed: macOS itself slows and then locks an account.
const MAX_REFUSED: u32 = 3;

/// The limits, for all devices together.
#[derive(Default)]
pub struct Limits {
    running: bool,
    last: Option<Instant>,
    refused: u32,
}

impl Limits {
    /// Take the one place; Err: why not, as the reply's code and words.
    pub fn begin(&mut self, now: Instant) -> Result<(), (&'static str, &'static str)> {
        if self.running {
            return Err(("busy", "An unlock is already running."));
        }
        if self.refused >= MAX_REFUSED {
            return Err(("locked_out", "Three passwords were refused. Unlock at the Mac, or turn unlock off and on there."));
        }
        if self.last.is_some_and(|t| now.duration_since(t) < GAP) {
            return Err(("limited", "Wait a few seconds before trying again."));
        }
        (self.running, self.last) = (true, Some(now));
        Ok(())
    }

    pub fn end(&mut self, outcome: Outcome) {
        self.running = false;
        if outcome == Outcome::Unlocked {
            self.refused = 0;
        } else if outcome.refused() {
            self.refused += 1;
        }
    }

    /// A password is being typed.
    pub fn typing(&self) -> bool {
        self.running
    }

    /// The screen was seen unlocked, or the owner switched the feature at the Mac.
    pub fn forgive(&mut self) {
        self.refused = 0;
    }
}

/// Whether this process may show macOS's own permission prompt: only the person's real hub does, never a test, a debug build or a stand-in
/// screen (`MASTER_AGENT_FAKE_SCREEN`, `hub demo`).
pub fn may_prompt() -> bool {
    !cfg!(test) && !cfg!(debug_assertions) && std::env::var_os("MASTER_AGENT_FAKE_SCREEN").is_none_or(|v| v.is_empty())
}

/// Asks macOS for the Accessibility permission at most once per hub run, and only while it is missing.
#[derive(Default)]
pub struct AskOnce(AtomicBool);

impl AskOnce {
    /// Ask if the permission is missing and this run has not asked: true when the system prompt was shown.
    pub fn request(&self, screen: &dyn Screen) -> bool {
        if screen.permitted() || self.0.swap(true, Ordering::SeqCst) {
            return false;
        }
        screen.ask_permission()
    }
}

/// The real screen, in a release build on macOS. A debug build (every test) never posts a key: it has the stand-in that
/// MASTER_AGENT_FAKE_SCREEN names, or none.
pub fn screen() -> Arc<dyn Screen> {
    if cfg!(debug_assertions) {
        return match std::env::var_os("MASTER_AGENT_FAKE_SCREEN").filter(|d| !d.is_empty()) {
            Some(dir) => Arc::new(Fake { dir: PathBuf::from(dir) }),
            None => Arc::new(NoScreen),
        };
    }
    #[cfg(target_os = "macos")]
    return Arc::new(mac::MacScreen);
    #[cfg(not(target_os = "macos"))]
    Arc::new(NoScreen)
}

struct NoScreen;
impl Screen for NoScreen {
    fn lock(&self) -> Lock {
        Lock::Unknown
    }
    fn permitted(&self) -> bool {
        false
    }
    fn press(&self, _: Press) -> bool {
        false
    }
}

/// A made-up lock screen kept in a folder, for tests and `hub demo`: `state` is locked, unlocked or denied (locked, and typing is not
/// permitted); `password` is the one that unlocks it; `keys` records what kind of key was pressed, never which character, and `lock`
/// when it was locked.
pub struct Fake {
    pub dir: PathBuf,
}

impl Fake {
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }
}

impl Screen for Fake {
    fn lock(&self) -> Lock {
        match self.read("state").trim() {
            "locked" | "denied" => Lock::Locked,
            "unlocked" => Lock::Unlocked,
            _ => Lock::Unknown,
        }
    }
    fn permitted(&self) -> bool {
        self.read("state").trim() != "denied"
    }
    fn ask_permission(&self) -> bool {
        use std::io::Write as _;
        std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("asked")).and_then(|mut f| f.write_all(b"asked\n")).is_ok()
    }
    fn press(&self, key: Press) -> bool {
        use std::io::Write as _;
        let mut keys = self.read("keys");
        match key {
            // the field starts empty
            Press::Reveal => keys.push_str("reveal\n"),
            Press::Char(_) => keys.push_str("char\n"),
            Press::Enter => keys.push_str("enter\n"),
        }
        let _ = std::fs::write(self.dir.join("keys"), keys);
        // what is typed is kept only as whether it still matches the password
        let want = self.read("password");
        let n: usize = self.read("matched").parse().unwrap_or(0);
        let next = match key {
            Press::Reveal => Some(0),
            Press::Char(c) => want.chars().nth(n).filter(|w| *w == c).map(|_| n + 1),
            Press::Enter => {
                if n == want.chars().count() {
                    let _ = std::fs::write(self.dir.join("state"), "unlocked");
                }
                Some(0)
            }
        };
        let matched = next.map_or_else(|| "x".to_string(), |n| n.to_string());
        std::fs::File::create(self.dir.join("matched")).and_then(|mut f| f.write_all(matched.as_bytes())).is_ok()
    }
    fn lock_now(&self) -> bool {
        let keys = self.read("keys") + "lock\n";
        let _ = std::fs::write(self.dir.join("keys"), keys);
        std::fs::write(self.dir.join("state"), "locked").is_ok()
    }
    fn pause(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms / 20));
    }
}

/// macOS. Keys are synthetic HID events from the user's own session, which needs Accessibility and nothing more; the lock screen is drawn by
/// `loginwindow` in that same session.
#[cfg(target_os = "macos")]
mod mac {
    use super::{Lock, Press, Screen};
    use std::ffi::{c_char, c_void, CStr};
    use std::ptr::null;

    type Ref = *const c_void;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFBooleanTrue: Ref;
        fn CFRelease(cf: Ref);
        fn CFDictionaryCreate(alloc: Ref, keys: *const Ref, values: *const Ref, n: isize, key_cb: *const c_void, value_cb: *const c_void) -> Ref;
        fn CFStringCreateWithCString(alloc: Ref, s: *const c_char, encoding: u32) -> Ref;
        fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
        fn CFGetTypeID(cf: Ref) -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFBooleanGetValue(b: Ref) -> u8;
        fn CFNumberGetTypeID() -> usize;
        fn CFNumberGetValue(n: Ref, kind: isize, out: *mut c_void) -> u8;
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGSessionCopyCurrentDictionary() -> Ref;
        fn CGEventSourceCreate(state: i32) -> Ref;
        fn CGEventCreateKeyboardEvent(source: Ref, code: u16, down: bool) -> Ref;
        fn CGEventKeyboardSetUnicodeString(event: Ref, len: usize, s: *const u16);
        fn CGEventSetFlags(event: Ref, flags: u64);
        fn CGEventPost(tap: u32, event: Ref);
        fn CGPreflightPostEventAccess() -> bool;
    }
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        static kAXTrustedCheckOptionPrompt: Ref;
        fn AXIsProcessTrusted() -> u8;
        fn AXIsProcessTrustedWithOptions(options: Ref) -> u8;
    }
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionDeclareUserActivity(name: Ref, user: u32, id: *mut u32) -> i32;
    }

    /// `SACLockScreenImmediate` of the login framework, what the Apple menu's "Lock Screen" does. It is private: looked up by name, so a
    /// macOS without it answers "failed" instead of not starting. Unlike a posted Control-Command-Q it needs no permission and no keyboard
    /// layout.
    pub(super) fn lock_call() -> Option<unsafe extern "C" fn() -> i32> {
        unsafe {
            let lib = libc::dlopen(c"/System/Library/PrivateFrameworks/login.framework/Versions/Current/login".as_ptr(), libc::RTLD_LAZY);
            if lib.is_null() {
                return None;
            }
            let f = libc::dlsym(lib, c"SACLockScreenImmediate".as_ptr());
            (!f.is_null()).then(|| std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(f))
        }
    }

    const UTF8: u32 = 0x0800_0100;
    const NUMBER_I64: isize = 4;
    const HID_SYSTEM_STATE: i32 = 1;
    const HID_TAP: u32 = 0;
    const USER_ACTIVE_REMOTE: u32 = 1;
    const RETURN: u16 = 36;
    const LEFT_ARROW: u16 = 123;

    fn string(s: &CStr) -> Ref {
        unsafe { CFStringCreateWithCString(null(), s.as_ptr(), UTF8) }
    }

    /// What the window server says of this process's session.
    struct Session {
        locked: bool,
        on_console: bool,
        logged_in: bool,
        uid: Option<i64>,
    }

    fn session() -> Option<Session> {
        unsafe {
            let dict = CGSessionCopyCurrentDictionary();
            if dict.is_null() {
                return None;
            }
            let value = |key: &CStr| {
                let k = string(key);
                let v = CFDictionaryGetValue(dict, k);
                CFRelease(k);
                v
            };
            let flag = |key: &CStr| {
                let v = value(key);
                !v.is_null() && CFGetTypeID(v) == CFBooleanGetTypeID() && CFBooleanGetValue(v) != 0
            };
            let v = value(c"kCGSSessionUserIDKey");
            let mut uid = 0i64;
            let uid = (!v.is_null() && CFGetTypeID(v) == CFNumberGetTypeID() && CFNumberGetValue(v, NUMBER_I64, (&mut uid as *mut i64).cast()) != 0).then_some(uid);
            let s = Session { locked: flag(c"CGSSessionScreenIsLocked"), on_console: flag(c"kCGSSessionOnConsoleKey"), logged_in: flag(c"kCGSessionLoginDoneKey"), uid };
            CFRelease(dict);
            Some(s)
        }
    }

    fn post(code: u16, text: &[u16]) -> bool {
        unsafe {
            let source = CGEventSourceCreate(HID_SYSTEM_STATE);
            if source.is_null() {
                return false;
            }
            let mut ok = true;
            for down in [true, false] {
                let e = CGEventCreateKeyboardEvent(source, code, down);
                if e.is_null() {
                    ok = false;
                    break;
                }
                // no modifier a person or another program holds down
                CGEventSetFlags(e, 0);
                if !text.is_empty() {
                    CGEventKeyboardSetUnicodeString(e, text.len(), text.as_ptr());
                }
                CGEventPost(HID_TAP, e);
                CFRelease(e);
            }
            CFRelease(source);
            ok
        }
    }

    pub struct MacScreen;

    impl Screen for MacScreen {
        fn lock(&self) -> Lock {
            match session() {
                // another user at the screen (fast user switching) is not ours to type into
                Some(s) if s.on_console && s.logged_in && s.uid == Some(i64::from(unsafe { libc::getuid() })) => {
                    if s.locked {
                        Lock::Locked
                    } else {
                        Lock::Unlocked
                    }
                }
                _ => Lock::Unknown,
            }
        }
        fn permitted(&self) -> bool {
            unsafe { AXIsProcessTrusted() != 0 || CGPreflightPostEventAccess() }
        }
        fn ask_permission(&self) -> bool {
            if !super::may_prompt() {
                return false;
            }
            // the system prompt for Accessibility also adds this program to the list in System Settings
            unsafe {
                let keys = [kAXTrustedCheckOptionPrompt];
                let values = [kCFBooleanTrue];
                let opts = CFDictionaryCreate(null(), keys.as_ptr(), values.as_ptr(), 1, null(), null());
                if opts.is_null() {
                    return false;
                }
                AXIsProcessTrustedWithOptions(opts);
                CFRelease(opts);
            }
            true
        }
        fn wake(&self) {
            let name = string(c"master-agent: unlock from the phone");
            let mut id = 0u32;
            unsafe {
                IOPMAssertionDeclareUserActivity(name, USER_ACTIVE_REMOTE, &mut id);
                CFRelease(name);
            }
        }
        fn lock_now(&self) -> bool {
            // what it returns is not documented: the screen is looked at afterwards
            lock_call().map(|lock| unsafe { lock() }).is_some()
        }
        fn press(&self, key: Press) -> bool {
            match key {
                Press::Reveal => post(LEFT_ARROW, &[]),
                Press::Enter => post(RETURN, &[]),
                Press::Char(c) => post(0, c.encode_utf16(&mut [0; 2])),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The call that locks is there on this macOS. It is looked up, never made.
        #[test]
        fn the_lock_call_is_there() {
            assert!(lock_call().is_some());
        }

        /// In a test it never prompts: the guard turns the request away before any system call.
        #[test]
        fn a_test_run_never_asks_macos() {
            assert!(!super::super::may_prompt());
            assert!(!MacScreen.ask_permission());
        }

        /// Reads only: run by hand, at an unlocked screen.
        #[test]
        #[ignore = "needs a person's graphic session, unlocked"]
        fn the_real_screen_reads_as_unlocked() {
            assert_eq!(MacScreen.lock(), Lock::Unlocked);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A screen that stops being locked after `until` questions about it.
    struct Script {
        until: usize,
        then: Lock,
        permitted: bool,
        asked: Mutex<usize>,
        keys: Mutex<Vec<Press>>,
    }

    impl Script {
        fn new(until: usize, then: Lock) -> Script {
            Script { until, then, permitted: true, asked: Mutex::new(0), keys: Mutex::default() }
        }
        fn keys(&self) -> Vec<Press> {
            self.keys.lock().unwrap().clone()
        }
    }

    impl Screen for Script {
        fn lock(&self) -> Lock {
            let mut n = self.asked.lock().unwrap();
            *n += 1;
            if *n > self.until {
                self.then
            } else {
                Lock::Locked
            }
        }
        fn permitted(&self) -> bool {
            self.permitted
        }
        fn press(&self, key: Press) -> bool {
            self.keys.lock().unwrap().push(key);
            true
        }
        fn pause(&self, _: u64) {}
    }

    /// A fake permission check: `granted` says whether this process may type; `asked` counts the prompts.
    struct Permit {
        granted: bool,
        asked: Mutex<u32>,
    }

    impl Screen for Permit {
        fn lock(&self) -> Lock {
            Lock::Unknown
        }
        fn permitted(&self) -> bool {
            self.granted
        }
        fn ask_permission(&self) -> bool {
            *self.asked.lock().unwrap() += 1;
            true
        }
        fn press(&self, _: Press) -> bool {
            false
        }
    }

    #[test]
    fn accessibility_is_asked_when_missing_and_once_a_run() {
        let missing = Permit { granted: false, asked: Mutex::new(0) };
        let ask = AskOnce::default();
        assert!(ask.request(&missing), "asked when missing");
        assert_eq!(*missing.asked.lock().unwrap(), 1);
        assert!(!ask.request(&missing), "not asked twice in a run");
        assert_eq!(*missing.asked.lock().unwrap(), 1);
        let granted = Permit { granted: true, asked: Mutex::new(0) };
        assert!(!AskOnce::default().request(&granted), "not asked when granted");
        assert_eq!(*granted.asked.lock().unwrap(), 0);
    }

    #[test]
    fn a_test_run_never_shows_the_system_prompt() {
        assert!(!may_prompt());
    }

    #[test]
    fn nothing_is_typed_unless_the_screen_is_known_to_be_locked() {
        for then in [Lock::Unlocked, Lock::Unknown] {
            let s = Script::new(0, then);
            assert_eq!(attempt(&s, "secret"), Outcome::NotLocked);
            assert_eq!(s.keys(), vec![], "{then:?}");
            // unlocked at the Mac while the display woke
            let s = Script::new(1, then);
            assert_eq!(attempt(&s, "secret"), Outcome::NotLocked);
            assert_eq!(s.keys(), vec![]);
        }
        let mut s = Script::new(99, Lock::Locked);
        s.permitted = false;
        assert_eq!((attempt(&s, "secret"), s.keys()), (Outcome::Permission, vec![]));
    }

    #[test]
    fn typing_stops_the_moment_the_screen_unlocks() {
        // two questions before the first key, one before each character
        let s = Script::new(4, Lock::Unlocked);
        assert_eq!(attempt(&s, "secret"), Outcome::Interrupted);
        assert_eq!(s.keys(), vec![Press::Reveal, Press::Char('s'), Press::Char('e')]);
    }

    #[test]
    fn one_attempt_types_once_and_says_what_it_saw() {
        let typed = vec![Press::Reveal, Press::Char('m'), Press::Char('ậ'), Press::Enter];
        // 2 before the field, 2 characters and Enter
        let s = Script::new(5, Lock::Unlocked);
        assert_eq!((attempt(&s, "mậ"), s.keys()), (Outcome::Unlocked, typed.clone()));
        let s = Script::new(usize::MAX, Lock::Locked);
        assert_eq!((attempt(&s, "mậ"), s.keys()), (Outcome::Rejected, typed.clone()), "no second try");
        let s = Script::new(5, Lock::Unknown);
        assert_eq!(attempt(&s, "mậ"), Outcome::Unconfirmed);
    }

    #[test]
    fn attempts_are_spaced_and_three_refusals_end_them_until_forgiven() {
        let mut l = Limits::default();
        let t = Instant::now();
        let at = |n: u32| t + GAP * n;
        assert!(l.begin(at(0)).is_ok());
        assert_eq!(l.begin(at(5)).unwrap_err().0, "busy");
        l.end(Outcome::Rejected);
        assert_eq!(l.begin(t + GAP / 2).unwrap_err().0, "limited");
        for n in 1..3 {
            assert!(l.begin(at(n)).is_ok());
            l.end(Outcome::Unconfirmed);
        }
        assert_eq!(l.begin(at(3)).unwrap_err().0, "locked_out");
        assert_eq!(l.begin(at(99)).unwrap_err().0, "locked_out", "waiting does not help");
        l.forgive();
        assert!(l.begin(at(100)).is_ok());
        l.end(Outcome::Unlocked);
        // what was not submitted does not count
        for n in 101..110 {
            assert!(l.begin(at(n)).is_ok());
            l.end(Outcome::NotLocked);
        }
    }

    #[test]
    fn the_stand_in_screen_unlocks_only_for_its_password_and_records_no_character() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state"), "locked").unwrap();
        std::fs::write(dir.path().join("password"), "pa ss").unwrap();
        let s = Fake { dir: dir.path().into() };
        assert_eq!(attempt(&s, "pa sz"), Outcome::Rejected);
        assert_eq!(attempt(&s, "pa s"), Outcome::Rejected);
        assert_eq!(attempt(&s, "pa ss"), Outcome::Unlocked);
        let keys = std::fs::read_to_string(dir.path().join("keys")).unwrap();
        assert!(keys.lines().all(|l| ["reveal", "char", "enter"].contains(&l)), "{keys}");
    }

    /// A screen that says what `says` holds, and takes the next of `after` when told to lock.
    struct Locking {
        says: Mutex<Lock>,
        after: Option<Lock>,
        told: Mutex<u32>,
    }

    impl Screen for Locking {
        fn lock(&self) -> Lock {
            *self.says.lock().unwrap()
        }
        fn permitted(&self) -> bool {
            false
        }
        fn press(&self, _: Press) -> bool {
            panic!("locking types nothing")
        }
        fn lock_now(&self) -> bool {
            *self.told.lock().unwrap() += 1;
            self.after.inspect(|l| *self.says.lock().unwrap() = *l).is_some()
        }
        fn pause(&self, _: u64) {}
    }

    #[test]
    fn only_a_screen_known_to_be_unlocked_is_locked_and_success_is_one_seen_locked() {
        let run = |was: Lock, after: Option<Lock>| {
            let s = Locking { says: Mutex::new(was), after, told: Mutex::new(0) };
            let code = lock_screen(&s).err().map(|e| e.0);
            let told = *s.told.lock().unwrap();
            (code, told)
        };
        // it needs no permission to type
        assert_eq!(run(Lock::Unlocked, Some(Lock::Locked)), (None, 1));
        assert_eq!(run(Lock::Locked, Some(Lock::Locked)), (None, 0), "already locked: nothing is called");
        assert_eq!(run(Lock::Unknown, Some(Lock::Locked)), (Some("unknown_screen"), 0));
        assert_eq!(run(Lock::Unlocked, Some(Lock::Unlocked)), (Some("unconfirmed"), 1), "asked once");
        assert_eq!(run(Lock::Unlocked, None), (Some("failed"), 1));
    }

    #[test]
    fn a_wiped_secret_is_zeros() {
        let mut s = String::from("secret");
        let (p, n) = (s.as_ptr(), s.len());
        wipe(&mut s);
        assert!(s.is_empty());
        assert_eq!(unsafe { std::slice::from_raw_parts(p, n) }, vec![0; n]);
        assert!(!usable("") && !usable("a\nb") && !usable(&"x".repeat(MAX_CHARS + 1)) && usable("x y ậ"));
    }
}
