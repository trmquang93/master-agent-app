//! Remote control as the window shows it: what the window asks of the server and what it draws (the overlay, the status chip). The server is in the
//! binary crate; this crate only knows the trait. Pure where it can be: the overlay's text is built here from a status, so tests need no server.
use crate::board;

/// What the window can do with the phone server and ask it.
pub trait RemoteCtl: Send + Sync {
    fn status(&self) -> RemoteStatus;
    /// The pairing on offer: the URL is a secret, asked for only while the overlay shows it.
    fn pairing(&self) -> Option<RemotePairing>;
    /// Start listening and open a pairing (control: the phone may type; else view only).
    fn start(&self, control: bool) -> Result<(), String>;
    /// Close the listener, end every connection, forget every device.
    fn stop(&self);
    /// A new QR; the old one dies.
    fn repair(&self, control: bool);
    fn revoke(&self, device: u32);
    fn revoke_all(&self);
    fn set_control(&self, device: u32, control: bool);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteStatus {
    pub on: bool,
    /// ip:port it listens on
    pub addr: Option<String>,
    /// off: where it would listen ("192.168.1.10 (en1)"), or why it cannot (no LAN address)
    pub hint: Result<String, String>,
    /// the interfaces other than the first, for the hint
    pub others: Vec<String>,
    pub devices: Vec<RemoteDevice>,
    /// seconds the QR on offer has left, and whether it is for control
    pub qr: Option<(u64, bool)>,
    /// the last start failed with this
    pub error: Option<String>,
}

impl Default for RemoteStatus {
    fn default() -> Self {
        RemoteStatus { on: false, addr: None, hint: Err(String::new()), others: vec![], devices: vec![], qr: None, error: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteDevice {
    pub id: u32,
    pub label: String,
    pub control: bool,
    pub connected: usize,
    pub seen_ago_ms: u64,
}

#[derive(Clone, Debug)]
pub struct RemotePairing {
    pub url: String,
    /// dark modules, quiet zone included
    pub modules: Vec<Vec<bool>>,
    pub control: bool,
    pub expires_in_s: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Main,
    Devices,
}

#[derive(Clone, Debug)]
pub struct View {
    pub page: Page,
    pub sel: usize,
    /// what the next QR is for
    pub control: bool,
}
impl View {
    pub fn new() -> View {
        View { page: Page::Main, sel: 0, control: true }
    }
}

/// The warning every screen that can start or show a pairing carries: the pane bytes are what the phone gets.
pub const WARNING: &str = "The phone sees everything these panes show, secrets included, and (control) can type into them. view-only: it can watch, not type.";

pub fn clock(s: u64) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

/// The status chip's text: nothing while it is off; a dot while on, and how many phones are connected.
pub fn chip(st: &RemoteStatus, narrow: bool) -> Option<String> {
    if !st.on {
        return None;
    }
    let n: usize = st.devices.iter().filter(|d| d.connected > 0).count();
    Some(match (narrow, n) {
        (true, _) => " ◉ ".into(),
        (false, 0) => " ◉ phone ".into(),
        (false, n) => format!(" ◉ phone {n} "),
    })
}

/// How many text rows and columns the QR needs, as the window draws it (two modules per row).
pub fn qr_size(modules: &[Vec<bool>]) -> (u16, u16) {
    (modules.len().div_ceil(2) as u16, modules.first().map_or(0, |r| r.len() as u16))
}

/// The lines of the main page. `qr_rows`: how many blank rows to leave for the QR (the window paints it there; 0 = it does not fit, show the URL).
pub fn main_lines(st: &RemoteStatus, pairing: Option<&RemotePairing>, v: &View, qr_fits: Option<(u16, u16)>) -> Vec<String> {
    let mut l = vec![];
    if !st.on {
        l.push("Remote control is OFF: nothing listens on the network.".into());
        l.push("Watch and steer these panes from a phone on the same Wi-Fi: scan a QR, nothing to install.".into());
        l.push(String::new());
        match &st.hint {
            Ok(a) => l.push(format!("It will listen on {a} only (not on every interface).")),
            Err(e) => l.push(format!("Cannot start: {e}")),
        }
        if let (Ok(_), false) = (&st.hint, st.others.is_empty()) {
            l.push(format!("Other addresses: {}. Start with --remote-web <ip> to use one.", st.others.join(", ")));
        }
        if let Some(e) = &st.error {
            l.push(format!("Last start failed: {e}"));
        }
        l.push(String::new());
        l.push(WARNING.into());
        l.push(String::new());
        l.push("[s] start (control)   [v] start (view only)   Esc close".into());
        return l;
    }
    l.push(format!("Remote control is ON: listening on {} (this network only)", st.addr.as_deref().unwrap_or("?")));
    l.push(WARNING.into());
    l.push(String::new());
    match (pairing, st.qr) {
        (Some(p), _) => {
            match qr_fits {
                Some((rows, cols)) => {
                    // the window paints the QR over these rows, centred
                    l.extend((0..rows).map(|_| " ".repeat(cols as usize)));
                    l.push(String::new());
                }
                None => {
                    l.push("The window is too small for the QR (needs about 50x38): enlarge it, or type the address into the phone's browser.".into());
                    l.push(String::new());
                }
            }
            l.push(format!("Scan with the phone's camera · one use · {} left · {}", clock(p.expires_in_s), if p.control { "control" } else { "view only" }));
            l.push(p.url.clone());
        }
        (None, _) => {
            l.push("No QR on offer (it was used or it ran out).".into());
        }
    }
    l.push(String::new());
    let n = st.devices.len();
    l.push(format!(
        "[r] new QR   [m] next QR: {}   [d] phones ({n})   [x] stop remote   Esc hide",
        if v.control { "control → view" } else { "view → control" }
    ));
    l
}

pub fn device_lines(st: &RemoteStatus, v: &View) -> Vec<String> {
    let mut l = vec![format!("Paired phones ({})", st.devices.len()), String::new()];
    if st.devices.is_empty() {
        l.push("none yet: [Esc] back, then [r] for a QR".into());
    }
    for (i, d) in st.devices.iter().enumerate() {
        let seen = if d.connected > 0 { "connected".to_string() } else { format!("seen {} ago", board::age(d.seen_ago_ms)) };
        l.push(format!("{} {:<22} {:<9} {}", if i == v.sel { ">" } else { " " }, d.label, if d.control { "control" } else { "view only" }, seen));
    }
    l.push(String::new());
    l.push("[↑↓] select   [m] view only ⇄ control   [r] revoke   [R] revoke all   Esc back".into());
    l
}

/// What a key does in the overlay. The window carries the action out against the server and redraws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    None,
    Close,
    Start(bool),
    Stop,
    Repair(bool),
    Revoke(u32),
    RevokeAll,
    SetControl(u32, bool),
}

pub fn key(v: &mut View, st: &RemoteStatus, k: char, arrow: i8) -> Act {
    match v.page {
        Page::Main if !st.on => match k {
            's' => Act::Start(true),
            'v' => Act::Start(false),
            '\x1b' | 'q' => Act::Close,
            _ => Act::None,
        },
        Page::Main => match k {
            'r' => Act::Repair(v.control),
            'm' => {
                v.control = !v.control;
                Act::Repair(v.control)
            }
            'd' => {
                v.page = Page::Devices;
                v.sel = 0;
                Act::None
            }
            'x' => Act::Stop,
            '\x1b' | 'q' => Act::Close,
            _ => Act::None,
        },
        Page::Devices => {
            let n = st.devices.len();
            if arrow != 0 && n > 0 {
                v.sel = (v.sel as i64 + arrow as i64).rem_euclid(n as i64) as usize;
                return Act::None;
            }
            let sel = st.devices.get(v.sel);
            match (k, sel) {
                ('\x1b' | 'q', _) => {
                    v.page = Page::Main;
                    Act::None
                }
                ('r', Some(d)) => Act::Revoke(d.id),
                ('R', _) => Act::RevokeAll,
                ('m', Some(d)) => Act::SetControl(d.id, !d.control),
                _ => Act::None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: u32, label: &str, control: bool, connected: usize) -> RemoteDevice {
        RemoteDevice { id, label: label.into(), control, connected, seen_ago_ms: 3 * 3600 * 1000 }
    }
    fn on(devices: Vec<RemoteDevice>) -> RemoteStatus {
        RemoteStatus { on: true, addr: Some("192.168.1.10:50436".into()), hint: Ok("x".into()), devices, qr: Some((100, true)), ..Default::default() }
    }
    fn off() -> RemoteStatus {
        RemoteStatus { hint: Ok("192.168.1.10 (en1)".into()), ..Default::default() }
    }

    #[test]
    fn off_says_nothing_listens_names_the_address_and_warns() {
        let t = main_lines(&off(), None, &View::new(), None).join("\n");
        assert!(t.contains("OFF: nothing listens"), "{t}");
        assert!(t.contains("192.168.1.10 (en1) only"), "{t}");
        assert!(t.contains("secrets included"), "{t}");
        assert!(t.contains("[s] start (control)") && t.contains("[v] start (view only)"));
        let none = RemoteStatus { hint: Err("no LAN address: connect to Wi-Fi".into()), ..Default::default() };
        assert!(main_lines(&none, None, &View::new(), None).join("\n").contains("Cannot start: no LAN address"));
    }

    #[test]
    fn on_shows_the_qr_rows_the_url_and_the_clock() {
        let p = RemotePairing { url: "http://192.168.1.10:50436/#t=ab&k=cd".into(), modules: vec![vec![true; 45]; 45], control: false, expires_in_s: 102 };
        let l = main_lines(&on(vec![]), Some(&p), &View::new(), Some(qr_size(&p.modules)));
        assert_eq!(qr_size(&p.modules), (23, 45));
        assert_eq!(l.iter().filter(|x| x.trim().is_empty() && x.len() == 45).count(), 23, "rows kept for the QR");
        let t = l.join("\n");
        assert!(t.contains("1:42 left · view only") && t.contains("http://192.168.1.10:50436/#t=ab&k=cd"), "{t}");
        let small = main_lines(&on(vec![]), Some(&p), &View::new(), None).join("\n");
        assert!(small.contains("too small for the QR") && small.contains("#t=ab"), "the URL is still there: {small}");
        let spent = main_lines(&on(vec![]), None, &View::new(), None).join("\n");
        assert!(spent.contains("No QR on offer") && spent.contains("[r] new QR"));
    }

    #[test]
    fn the_chip_is_there_only_while_on_and_counts_connected_phones() {
        assert_eq!(chip(&off(), false), None);
        assert_eq!(chip(&on(vec![]), false).as_deref(), Some(" ◉ phone "));
        assert_eq!(chip(&on(vec![dev(1, "a", true, 1), dev(2, "b", true, 0), dev(3, "c", false, 2)]), false).as_deref(), Some(" ◉ phone 2 "));
        assert_eq!(chip(&on(vec![]), true).as_deref(), Some(" ◉ "));
    }

    #[test]
    fn keys_start_stop_repair_and_walk_the_device_list() {
        let mut v = View::new();
        assert_eq!(key(&mut v, &off(), 's', 0), Act::Start(true));
        assert_eq!(key(&mut v, &off(), 'v', 0), Act::Start(false));
        let st = on(vec![dev(7, "iPhone", true, 1), dev(9, "Pixel", false, 0)]);
        assert_eq!(key(&mut v, &st, 'r', 0), Act::Repair(true));
        assert_eq!(key(&mut v, &st, 'm', 0), Act::Repair(false), "m flips what the next QR is for and shows it at once");
        assert!(!v.control);
        assert_eq!(key(&mut v, &st, 'x', 0), Act::Stop);
        assert_eq!(key(&mut v, &st, 'd', 0), Act::None);
        assert_eq!(v.page, Page::Devices);
        assert_eq!(key(&mut v, &st, '\0', 1), Act::None);
        assert_eq!(v.sel, 1);
        assert_eq!(key(&mut v, &st, 'r', 0), Act::Revoke(9));
        assert_eq!(key(&mut v, &st, 'm', 0), Act::SetControl(9, true), "a view-only phone is given control");
        assert_eq!(key(&mut v, &st, 'R', 0), Act::RevokeAll);
        assert_eq!(key(&mut v, &st, '\x1b', 0), Act::None);
        assert_eq!(v.page, Page::Main, "Esc on the list goes back, not out");
        assert_eq!(key(&mut v, &st, '\x1b', 0), Act::Close);
    }

    #[test]
    fn the_device_list_shows_mode_and_whether_it_is_connected() {
        let st = on(vec![dev(1, "iPhone 15", true, 1), dev(2, "Pixel", false, 0)]);
        let t = device_lines(&st, &View { page: Page::Devices, sel: 1, control: true }).join("\n");
        assert!(t.contains("  iPhone 15") && t.contains("control   connected"), "{t}");
        assert!(t.contains("> Pixel") && t.contains("view only seen 3h ago"), "{t}");
    }
}
