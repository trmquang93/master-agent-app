//! Pairing and sessions: one-time token (short TTL), one session per paired device (sliding expiry), a lockout after wrong tokens, and the
//! live connections of each device so a revoke ends them at once.
use super::secret::{hex, random, same};
use crossbeam_channel::Sender;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// sees the panes, types nothing (enforced by the server, not by the page)
    View,
    Control,
}
impl Mode {
    pub fn parse(s: &str) -> Result<Mode, String> {
        match s {
            "view" => Ok(Mode::View),
            "control" => Ok(Mode::Control),
            _ => Err(format!("mode: view or control, not {s:?}")),
        }
    }
    pub fn name(self) -> &'static str {
        if self == Mode::View {
            "view"
        } else {
            "control"
        }
    }
}

/// What the window tells a live connection of a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ctl {
    Bye(&'static str),
    Mode(Mode),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: u32,
    pub label: String,
    pub mode: Mode,
    pub created_ms: u64,
    pub last_seen_ms: u64,
    /// live connections right now
    pub connected: usize,
    pub expires_in_s: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub session: String,
    pub device: u32,
    pub mode: Mode,
}

struct Pairing {
    token: String,
    expires: Instant,
    mode: Mode,
}
struct Device {
    id: u32,
    label: String,
    secret: String,
    mode: Mode,
    created_ms: u64,
    last_seen_ms: u64,
    expires: Instant,
    live: Vec<(u64, Sender<Ctl>)>,
}
#[derive(Default)]
struct State {
    pairing: Option<Pairing>,
    devices: Vec<Device>,
    next_device: u32,
    next_conn: u64,
    fails: VecDeque<Instant>,
    locked_until: Option<Instant>,
}
pub struct Auth {
    st: Mutex<State>,
    session_ttl: Duration,
}

pub const MAX_FAILS: usize = 5;
const FAIL_WINDOW: Duration = Duration::from_secs(60);
pub const LOCKOUT: Duration = Duration::from_secs(60);
pub const LOCKED: &str = "locked: too many wrong tokens, wait a minute";

fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A device name from the phone: printable, short; "phone" when there is none.
fn clean_label(s: &str) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
    let t = t.trim();
    if t.is_empty() { "phone".into() } else { t.into() }
}

impl Auth {
    pub fn new(session_ttl: Duration) -> Auth {
        Auth { st: Mutex::new(State::default()), session_ttl }
    }

    /// A new pairing token replaces the old one (one at a time).
    pub fn new_pairing(&self, ttl: Duration, mode: Mode) -> String {
        let token = hex(&random(16));
        self.st.lock().unwrap().pairing = Some(Pairing { token: token.clone(), expires: Instant::now() + ttl, mode });
        token
    }

    /// (mode, seconds left) of the pairing token that can still be used.
    pub fn pairing_info(&self) -> Option<(Mode, u64)> {
        let now = Instant::now();
        let s = self.st.lock().unwrap();
        s.pairing.as_ref().filter(|p| now < p.expires).map(|p| (p.mode, p.expires.duration_since(now).as_secs()))
    }

    /// The token of the pairing that can still be used (it goes into the QR, nowhere else).
    pub fn pairing_token(&self) -> Option<String> {
        let now = Instant::now();
        self.st.lock().unwrap().pairing.as_ref().filter(|p| now < p.expires).map(|p| p.token.clone())
    }

    fn fail(s: &mut State, now: Instant) {
        s.fails.push_back(now);
        while s.fails.front().is_some_and(|t| now.duration_since(*t) > FAIL_WINDOW) {
            s.fails.pop_front();
        }
        if s.fails.len() >= MAX_FAILS {
            s.locked_until = Some(now + LOCKOUT);
            s.fails.clear();
        }
    }
    fn locked(s: &State, now: Instant) -> bool {
        s.locked_until.is_some_and(|t| now < t)
    }

    /// The token is consumed by the first right use (under the lock: two at once cannot both win) and becomes a device. Wrong ones count toward a lockout.
    pub fn redeem(&self, token: &str, label: &str) -> Result<Grant, &'static str> {
        let now = Instant::now();
        let mut s = self.st.lock().unwrap();
        if Self::locked(&s, now) {
            return Err(LOCKED);
        }
        let ok = s.pairing.as_ref().is_some_and(|p| now < p.expires && same(&p.token, token));
        if !ok {
            Self::fail(&mut s, now);
            return Err("refused");
        }
        let p = s.pairing.take().unwrap();
        s.next_device += 1;
        let id = s.next_device;
        let secret = hex(&random(32));
        s.devices.push(Device { id, label: clean_label(label), secret: secret.clone(), mode: p.mode, created_ms: unix_ms(), last_seen_ms: unix_ms(), expires: now + self.session_ttl, live: vec![] });
        Ok(Grant { session: secret, device: id, mode: p.mode })
    }

    /// A paired phone comes back. The expiry slides: seven days (or whatever the TTL is) from the last time it was seen.
    pub fn resume(&self, session: &str) -> Result<Grant, &'static str> {
        let now = Instant::now();
        let mut s = self.st.lock().unwrap();
        if Self::locked(&s, now) {
            return Err(LOCKED);
        }
        s.devices.retain(|d| now < d.expires || !d.live.is_empty());
        let ttl = self.session_ttl;
        match s.devices.iter_mut().find(|d| same(&d.secret, session)) {
            Some(d) => {
                d.expires = now + ttl;
                d.last_seen_ms = unix_ms();
                Ok(Grant { session: d.secret.clone(), device: d.id, mode: d.mode })
            }
            None => {
                Self::fail(&mut s, now);
                Err("refused")
            }
        }
    }

    /// Activity on a live connection keeps the device signed in.
    pub fn touch(&self, device: u32) {
        let now = Instant::now();
        let mut s = self.st.lock().unwrap();
        let ttl = self.session_ttl;
        if let Some(d) = s.devices.iter_mut().find(|d| d.id == device) {
            d.expires = now + ttl;
            d.last_seen_ms = unix_ms();
        }
    }

    /// A connection of a device is up: it hears revokes and mode changes on `tx`. The id goes to `detach`.
    pub fn attach(&self, device: u32, tx: Sender<Ctl>) -> u64 {
        let mut s = self.st.lock().unwrap();
        s.next_conn += 1;
        let id = s.next_conn;
        if let Some(d) = s.devices.iter_mut().find(|d| d.id == device) {
            d.live.push((id, tx));
        }
        id
    }
    pub fn detach(&self, device: u32, conn: u64) {
        let mut s = self.st.lock().unwrap();
        if let Some(d) = s.devices.iter_mut().find(|d| d.id == device) {
            d.live.retain(|(c, _)| *c != conn);
            d.last_seen_ms = unix_ms();
        }
    }
    /// A connection that is still allowed to run (its device was not revoked).
    pub fn alive(&self, device: u32) -> bool {
        self.st.lock().unwrap().devices.iter().any(|d| d.id == device)
    }

    pub fn devices(&self) -> Vec<DeviceInfo> {
        let now = Instant::now();
        let s = self.st.lock().unwrap();
        s.devices
            .iter()
            .map(|d| DeviceInfo { id: d.id, label: d.label.clone(), mode: d.mode, created_ms: d.created_ms, last_seen_ms: d.last_seen_ms, connected: d.live.len(), expires_in_s: d.expires.saturating_duration_since(now).as_secs() })
            .collect()
    }

    /// The phone names itself after pairing.
    pub fn rename(&self, device: u32, label: &str) {
        if let Some(d) = self.st.lock().unwrap().devices.iter_mut().find(|d| d.id == device) {
            d.label = clean_label(label);
        }
    }

    /// Forget one device: its live connections end now.
    pub fn revoke(&self, device: u32) -> bool {
        let mut s = self.st.lock().unwrap();
        let Some(i) = s.devices.iter().position(|d| d.id == device) else { return false };
        let d = s.devices.remove(i);
        for (_, tx) in d.live {
            let _ = tx.send(Ctl::Bye("revoked"));
        }
        true
    }
    pub fn revoke_all(&self) {
        let mut s = self.st.lock().unwrap();
        s.pairing = None;
        for d in s.devices.drain(..) {
            for (_, tx) in d.live {
                let _ = tx.send(Ctl::Bye("revoked"));
            }
        }
    }
    /// View-only or control, per device; a live connection hears it at once.
    pub fn set_mode(&self, device: u32, mode: Mode) -> bool {
        let mut s = self.st.lock().unwrap();
        let Some(d) = s.devices.iter_mut().find(|d| d.id == device) else { return false };
        d.mode = mode;
        for (_, tx) in &d.live {
            let _ = tx.send(Ctl::Mode(mode));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::unbounded;

    fn auth() -> Auth {
        Auth::new(Duration::from_secs(60))
    }

    #[test]
    fn a_pairing_token_works_once() {
        let a = auth();
        let t = a.new_pairing(Duration::from_secs(60), Mode::Control);
        assert!(a.redeem(&t, "iPhone").is_ok());
        assert!(a.redeem(&t, "iPhone").is_err(), "the second use of the same token is refused");
    }

    #[test]
    fn a_wrong_or_expired_token_is_refused_and_does_not_burn_the_good_one() {
        let a = auth();
        let t = a.new_pairing(Duration::from_secs(60), Mode::Control);
        assert!(a.redeem("00", "x").is_err());
        assert!(a.redeem(&t, "x").is_ok(), "one wrong guess does not spend the token");
        let e = a.new_pairing(Duration::from_millis(0), Mode::Control);
        std::thread::sleep(Duration::from_millis(5));
        assert!(a.redeem(&e, "x").is_err(), "past its TTL");
        assert!(a.pairing_info().is_none(), "an expired token is not on offer any more");
    }

    #[test]
    fn five_wrong_tokens_lock_pairing_for_a_while() {
        let a = auth();
        let t = a.new_pairing(Duration::from_secs(60), Mode::Control);
        for _ in 0..MAX_FAILS {
            assert_eq!(a.redeem("bad", "x"), Err("refused"));
        }
        assert_eq!(a.redeem(&t, "x"), Err(LOCKED), "even the right token waits out the lockout");
        assert_eq!(a.resume("whatever"), Err(LOCKED), "and a session cannot be guessed meanwhile");
    }

    #[test]
    fn a_session_slides_while_it_is_used_and_ends_when_it_is_not() {
        let a = Auth::new(Duration::from_millis(300));
        let t = a.new_pairing(Duration::from_secs(60), Mode::Control);
        let g = a.redeem(&t, "p").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(a.resume(&g.session).is_ok(), "used before the end: the clock restarts");
        std::thread::sleep(Duration::from_millis(200));
        assert!(a.resume(&g.session).is_ok(), "400 ms after pairing, but only 200 after the last use");
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(a.resume(&g.session), Err("refused"), "unused past its TTL");
        assert!(a.devices().is_empty(), "the expired device is gone from the list");
    }

    #[test]
    fn a_device_with_a_live_connection_does_not_expire_under_it() {
        let a = Auth::new(Duration::from_millis(50));
        let t = a.new_pairing(Duration::from_secs(60), Mode::Control);
        let g = a.redeem(&t, "p").unwrap();
        let (tx, _rx) = unbounded();
        let c = a.attach(g.device, tx);
        std::thread::sleep(Duration::from_millis(120));
        assert!(a.resume(&g.session).is_ok(), "still connected");
        a.detach(g.device, c);
    }

    #[test]
    fn devices_are_listed_and_one_can_be_revoked_alone() {
        let a = auth();
        let mut grants = vec![];
        for (label, mode) in [("iPhone 15", Mode::Control), ("Pixel", Mode::View)] {
            let t = a.new_pairing(Duration::from_secs(60), mode);
            grants.push(a.redeem(&t, label).unwrap());
        }
        let list = a.devices();
        assert_eq!(list.iter().map(|d| (d.label.as_str(), d.mode)).collect::<Vec<_>>(), [("iPhone 15", Mode::Control), ("Pixel", Mode::View)]);
        let (tx, rx) = unbounded();
        a.attach(grants[0].device, tx);
        assert_eq!(a.devices()[0].connected, 1);
        assert!(a.revoke(grants[0].device));
        assert_eq!(rx.try_recv(), Ok(Ctl::Bye("revoked")), "its live connection is told at once");
        assert!(a.resume(&grants[0].session).is_err());
        assert!(a.resume(&grants[1].session).is_ok(), "the other phone stays signed in");
        assert!(!a.revoke(grants[0].device), "already gone");
    }

    #[test]
    fn the_mode_of_a_device_changes_for_its_live_connections_too() {
        let a = auth();
        let t = a.new_pairing(Duration::from_secs(60), Mode::Control);
        let g = a.redeem(&t, "p").unwrap();
        let (tx, rx) = unbounded();
        a.attach(g.device, tx);
        assert!(a.set_mode(g.device, Mode::View));
        assert_eq!(rx.try_recv(), Ok(Ctl::Mode(Mode::View)));
        assert_eq!(a.resume(&g.session).unwrap().mode, Mode::View, "and it is kept for the next connection");
    }

    #[test]
    fn revoke_all_ends_every_connection_and_the_open_pairing() {
        let a = auth();
        let t = a.new_pairing(Duration::from_secs(60), Mode::Control);
        let g = a.redeem(&t, "p").unwrap();
        let open = a.new_pairing(Duration::from_secs(60), Mode::View);
        let (tx, rx) = unbounded();
        a.attach(g.device, tx);
        a.revoke_all();
        assert_eq!(rx.try_recv(), Ok(Ctl::Bye("revoked")));
        assert!(a.resume(&g.session).is_err());
        assert!(a.redeem(&open, "q").is_err(), "the QR that was on screen is dead too");
        assert!(a.devices().is_empty());
    }

    #[test]
    fn a_label_is_short_printable_and_never_empty() {
        assert_eq!(clean_label(""), "phone");
        assert_eq!(clean_label("\u{1b}[31m\n"), "[31m");
        assert_eq!(clean_label(&"x".repeat(100)).len(), 40);
    }
}
