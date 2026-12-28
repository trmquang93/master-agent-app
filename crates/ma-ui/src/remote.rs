//! The phone and browser panel as the window shows it: what the window asks of the hub and what it draws. The hub is in the binary crate; this
//! crate only knows the trait. Pure where it can be: the panel's text is built here from a status, so tests need no hub.
use crate::board;

/// The network the hub is served on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Net {
    /// the Mac's LAN address: the device is on the same Wi-Fi
    #[default]
    Lan,
    /// the Mac's tailnet address: the device is on the same tailnet, wherever it is
    Tailscale,
    Both,
}
impl Net {
    pub fn parse(s: &str) -> Result<Net, String> {
        match s {
            "lan" | "wifi" => Ok(Net::Lan),
            "tailscale" => Ok(Net::Tailscale),
            "both" => Ok(Net::Both),
            _ => Err(format!("unknown network {s:?}: lan, tailscale or both")),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Net::Lan => "Wi-Fi",
            Net::Tailscale => "Tailscale",
            Net::Both => "Wi-Fi + Tailscale",
        }
    }
}

/// The hub of the phone app and the browser page as the window asks it: one per Mac, for every window (`master-agent hub`).
pub trait HubCtl: Send + Sync {
    /// The page is opening: start the hub if none runs, and follow it.
    fn open(&self);
    fn status(&self) -> HubStatus;
    /// A new pairing code (control: the phone may type; else view only).
    fn pair(&self, control: bool);
    /// Take the code off the offer.
    fn cancel(&self);
    fn choose(&self, net: Net);
    fn revoke(&self, device: &str);
    fn revoke_all(&self);
    fn set_control(&self, device: &str, control: bool);
    /// Remote access through the relay: for one device, or (`device` None) for every one and the codes to come.
    fn set_anywhere(&self, device: Option<&str>, on: bool);
}

/// Remote access through the relay, as the hub says it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Anywhere {
    /// a new code offers it (not switched off)
    pub on: bool,
    /// a relay is set up
    pub relay: bool,
    /// "off" (nobody to serve), "connecting", "connected", "unreachable"
    pub state: String,
}

#[derive(Clone, Debug, Default)]
pub struct HubStatus {
    /// the hub answered
    pub connected: bool,
    /// no hub runs: nothing is paired, and a code starts one
    pub idle: bool,
    pub net: Net,
    pub pairing: Option<HubPairing>,
    pub devices: Vec<HubDevice>,
    /// windows and daemons behind it
    pub masters: usize,
    pub error: Option<String>,
    pub anywhere: Anywhere,
}

impl HubStatus {
    /// Devices that may not come through the relay (paired before there was one, or switched off).
    fn local_only(&self) -> usize {
        self.devices.iter().filter(|d| !d.anywhere).count()
    }
}

#[derive(Clone, Debug)]
pub struct HubPairing {
    /// the app's code: dark modules, quiet zone included (its URL is the secret and is not drawn)
    pub modules: Vec<Vec<bool>>,
    /// the same code for a browser, one link for each address the hub serves (none: the running hub is from before it had a page)
    pub web: Vec<WebLink>,
    pub control: bool,
    pub left_s: u64,
}

/// A link to the browser page: shown, because a computer has no camera to scan with. It holds the code's secret.
#[derive(Clone, Debug)]
pub struct WebLink {
    pub url: String,
    pub modules: Vec<Vec<bool>>,
}

/// What a device has to do about Tailscale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tail {
    #[default]
    No,
    /// only Tailscale addresses are served
    Needs,
    /// it came over Tailscale last time
    Away,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HubDevice {
    pub id: String,
    pub label: String,
    pub control: bool,
    pub connected: usize,
    pub seen_ago_ms: u64,
    pub tail: Tail,
    /// it may come through the relay
    pub anywhere: bool,
    /// this Mac's relay, when the device's app was built for another and so will not use it
    pub relay_needed: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// the code to pair with
    Code,
    Devices,
}

#[derive(Clone, Debug)]
pub struct View {
    pub page: Page,
    pub sel: usize,
    /// the code is shown for a web browser (a link), else for the app
    pub web: bool,
    /// which of the browser links
    pub link: usize,
}
impl View {
    pub fn new() -> View {
        View { page: Page::Code, sel: 0, web: false, link: 0 }
    }
    /// The browser link on screen.
    pub fn web_link<'a>(&self, st: &'a HubStatus) -> Option<&'a WebLink> {
        let p = st.pairing.as_ref().filter(|_| self.web)?;
        p.web.get(self.link % p.web.len().max(1))
    }
}

pub fn clock(s: u64) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

/// How many text rows and columns the QR needs, as the window draws it (two modules per row).
pub fn qr_size(modules: &[Vec<bool>]) -> (u16, u16) {
    (modules.len().div_ceil(2) as u16, modules.first().map_or(0, |r| r.len() as u16))
}

/// What every screen that can show a code says.
pub const WARNING: &str = "A paired phone or browser reads every window's chats and questions, and (control) answers and sends for you.";
/// What the browser's link adds to it.
pub const WEB_WARNING: &str = "The page comes over HTTPS through Tailscale: the browser must be on your tailnet.";

/// What the switch says next to itself.
pub const ANYWHERE_WARNING: &str = "A paired phone with control can act on this Mac from any network.";

/// Why a paired phone will not use this Mac's relay, and what it takes; nothing when every app was built for it.
fn relay_lines(st: &HubStatus) -> Vec<String> {
    let mut l = Vec::new();
    let mut urls: Vec<&str> = st.devices.iter().filter_map(|d| d.relay_needed.as_deref()).collect();
    urls.sort_unstable();
    urls.dedup();
    for url in urls {
        let who: Vec<&str> = st.devices.iter().filter(|d| d.relay_needed.as_deref() == Some(url)).map(|d| d.label.as_str()).collect();
        l.push(format!("The app on {} will not use this Mac's relay: no remote access or notifications.", who.join(", ")));
        l.push("Build the app from source with this relay address (MA_RELAY_URL) to use it:".into());
        l.push(url.to_string());
    }
    l
}

fn anywhere_line(a: &Anywhere) -> String {
    let state = match (a.relay, a.state.as_str()) {
        (false, _) => "no relay set up",
        (true, _) if !a.on => "on the networks above only",
        (true, "connected") => "through the relay · connected",
        (true, "connecting") => "through the relay · connecting",
        (true, "unreachable") => "relay not reachable",
        _ => "through the relay",
    };
    format!("Anywhere: ▸{}  [a]   {state}", if a.on { "ON " } else { "OFF" })
}

/// The rows the code page needs besides the QR itself, in full and cut to what matters.
pub const ROWS_FULL: u16 = 19;
pub const ROWS_SHORT: u16 = 10;

/// The code page. `qr_fits`: how many blank rows and columns to leave for the QR (the window paints it there); None with a code on offer: the
/// window is too small for it. `short`: a low window leaves out the explanations to keep the code.
pub fn code_lines(st: &HubStatus, v: &View, qr_fits: Option<(u16, u16)>, short: bool) -> Vec<String> {
    let mut l = vec!["Pair once, every master-agent window on this Mac shows up.".to_string(), String::new()];
    if short {
        l.clear();
    }
    if st.idle {
        l.push("No device is paired, so no hub runs: asking for a code starts it.".into());
        l.push(String::new());
        l.push("[s] code (control)   [v] code (view only)   [d] paired devices (0)   Esc close".into());
        return l;
    }
    if !st.connected {
        l.push(match &st.error {
            Some(e) => format!("No hub: {e}"),
            None => "Starting the hub…".into(),
        });
        l.push(String::new());
        l.push("Esc close".into());
        return l;
    }
    let pick = |k: char, n: Net| format!("{}[{k}] {}", if st.net == n { "▸" } else { " " }, n.name());
    let anywhere = st.anywhere.on && st.anywhere.relay;
    l.push(format!("Network: {}  {}  {}", pick('1', Net::Lan), pick('2', Net::Tailscale), pick('3', Net::Both)));
    if !short {
        l.push(match st.net {
            Net::Lan if anywhere => "Direct on the same Wi-Fi.".into(),
            Net::Lan => "The phone or computer must be on the same Wi-Fi.".into(),
            Net::Tailscale => "It needs Tailscale on, in the same tailnet; it can be anywhere.".into(),
            Net::Both => "Same Wi-Fi, or anywhere with Tailscale on in the same tailnet.".into(),
        });
    }
    l.push(anywhere_line(&st.anywhere));
    if anywhere {
        l.push(ANYWHERE_WARNING.into());
        let n = st.local_only();
        if n > 0 {
            l.push(format!("{n} paired device{} stay{} on the network: [d] then [a] to change.", if n == 1 { "" } else { "s" }, if n == 1 { "s" } else { "" }));
        }
    }
    l.extend(relay_lines(st));
    if let Some(e) = &st.error {
        l.push(format!("Problem: {e}"));
    }
    if !short {
        l.push(WARNING.into());
        l.push(String::new());
    }
    match &st.pairing {
        Some(p) => {
            let link = v.web_link(st);
            let modules = if v.web { link.map(|w| &w.modules) } else { Some(&p.modules) };
            match (modules, qr_fits) {
                (Some(_), Some((rows, cols))) => {
                    l.extend((0..rows).map(|_| " ".repeat(cols as usize)));
                    l.push(String::new());
                }
                (Some(m), None) => {
                    let (rows, cols) = qr_size(m);
                    l.push(format!("The window is too small for the code (it needs about {}x{}): enlarge it.", cols + 6, rows + ROWS_SHORT));
                    l.push(String::new());
                }
                (None, _) => {}
            }
            let mode = if p.control { "control" } else { "view only" };
            let what = if v.web { "Open in a web browser" } else { "Scan in the Master Agent app" };
            l.push(format!("{what} · one use · {} left · {mode}", clock(p.left_s)));
            match link {
                Some(w) => {
                    l.push(w.url.clone());
                    l.push(WEB_WARNING.into());
                    let more = if p.web.len() > 1 { format!("   [h] next address ({} of {})", v.link % p.web.len() + 1, p.web.len()) } else { String::new() };
                    l.push(format!("[w] code for the app   [c] copy the link{more}"));
                }
                None if v.web => {
                    l.push("No browser link: the page is served over HTTPS only. Run `master-agent hub https on` in a shell (needs Tailscale).".into());
                    l.push("[w] code for the app".into());
                }
                None => l.push("[w] code for a web browser".into()),
            }
        }
        None => l.push("No code on offer.".into()),
    }
    l.push(String::new());
    l.push(format!("[s] code (control)   [v] code (view only)   [a] anywhere on/off   [d] paired devices ({})   Esc close", st.devices.len()));
    l
}

pub fn device_lines(st: &HubStatus, v: &View) -> Vec<String> {
    let mut l = vec![format!("Paired devices ({})", st.devices.len()), String::new()];
    if st.devices.is_empty() {
        l.push("none yet: [Esc] back, then [s] for a code".into());
    }
    for (i, d) in st.devices.iter().enumerate() {
        let seen = if d.connected > 0 { "connected".to_string() } else { format!("seen {} ago", board::age(d.seen_ago_ms)) };
        let tail = match d.tail {
            Tail::No => "",
            Tail::Needs => "  needs Tailscale on the device",
            Tail::Away => "  last over Tailscale",
        };
        let tail = match (st.anywhere.relay, d.anywhere) {
            _ if d.relay_needed.is_some() => "  cannot use this relay",
            (false, _) => tail,
            (true, true) => "  anywhere",
            (true, false) if tail.is_empty() => "  local network only",
            (true, false) => tail,
        };
        l.push(format!("{} {:<22} {:<9} {}{tail}", if i == v.sel { ">" } else { " " }, d.label, if d.control { "control" } else { "view only" }, seen));
    }
    l.push(String::new());
    l.extend(relay_lines(st));
    l.push("A device not seen for 7 days pairs again.".into());
    l.push("[↑↓] select   [m] view only ⇄ control   [a] anywhere on/off   [r] revoke   [R] revoke all   Esc back".into());
    l
}

/// What a key does on the panel. The window carries the action out against the hub and redraws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    None,
    Close,
    Choose(Net),
    Pair(bool),
    /// put the browser link on the clipboard
    Copy(String),
    Revoke(String),
    RevokeAll,
    SetControl(String, bool),
    /// remote access: one device, or all (None)
    Anywhere(Option<String>, bool),
}

pub fn key(v: &mut View, st: &HubStatus, k: char, arrow: i8) -> Act {
    if v.page == Page::Code {
        return match k {
            '1' => Act::Choose(Net::Lan),
            '2' => Act::Choose(Net::Tailscale),
            '3' => Act::Choose(Net::Both),
            's' => Act::Pair(true),
            'v' => Act::Pair(false),
            'w' => {
                v.web = !v.web;
                Act::None
            }
            'h' => {
                v.link = v.link.wrapping_add(1);
                Act::None
            }
            'c' => v.web_link(st).map_or(Act::None, |w| Act::Copy(w.url.clone())),
            'a' => Act::Anywhere(None, !st.anywhere.on),
            'd' => {
                (v.page, v.sel) = (Page::Devices, 0);
                Act::None
            }
            '\x1b' | 'q' => Act::Close,
            _ => Act::None,
        };
    }
    let n = st.devices.len();
    v.sel = v.sel.min(n.saturating_sub(1));
    if arrow != 0 && n > 0 {
        v.sel = (v.sel as i64 + arrow as i64).rem_euclid(n as i64) as usize;
        return Act::None;
    }
    match (k, st.devices.get(v.sel)) {
        ('\x1b' | 'q', _) => {
            v.page = Page::Code;
            Act::None
        }
        ('r', Some(d)) => Act::Revoke(d.id.clone()),
        ('R', _) => Act::RevokeAll,
        ('m', Some(d)) => Act::SetControl(d.id.clone(), !d.control),
        ('a', Some(d)) => Act::Anywhere(Some(d.id.clone()), !d.anywhere),
        _ => Act::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, control: bool, tail: Tail) -> HubDevice {
        HubDevice { id: id.into(), label: id.into(), control, connected: 0, seen_ago_ms: 3 * 3600 * 1000, tail, anywhere: false, relay_needed: None }
    }
    fn status() -> HubStatus {
        HubStatus { connected: true, net: Net::Both, devices: vec![dev("iPhone", true, Tail::Needs), dev("Pixel", false, Tail::No)], ..HubStatus::default() }
    }
    fn offered(web: &[&str]) -> HubStatus {
        let web = web.iter().map(|u| WebLink { url: u.to_string(), modules: vec![vec![true; 45]; 45] }).collect();
        HubStatus { pairing: Some(HubPairing { modules: vec![vec![true; 45]; 45], web, control: false, left_s: 61 }), ..status() }
    }

    #[test]
    fn the_panel_offers_one_code_for_the_app_or_a_browser() {
        let mut v = View::new();
        let t = code_lines(&status(), &v, None, false).join("\n");
        assert!(t.contains("▸[3] Wi-Fi + Tailscale") && t.contains("No code on offer") && t.contains("paired devices (2)"), "{t}");
        let st = offered(&["https://mac.t.ts.net:8443/#v=1&k=AA", "https://two.t.ts.net:8443/#v=1&k=AA"]);
        assert!(code_lines(&st, &v, None, false).join("\n").contains("too small for the code"));
        let t = code_lines(&st, &v, Some((23, 45)), false).join("\n");
        assert!(t.contains("Scan in the Master Agent app · one use · 1:01 left · view only") && t.contains("[w] code for a web browser"), "{t}");
        assert!(!t.contains("https://mac"), "the app's page shows no link: {t}");
        assert_eq!(key(&mut v, &st, 'c', 0), Act::None, "nothing to copy while the app's code shows");

        assert_eq!(key(&mut v, &st, 'w', 0), Act::None);
        let t = code_lines(&st, &v, Some((23, 45)), false).join("\n");
        assert!(t.contains("Open in a web browser") && t.contains("https://mac.t.ts.net:8443/#v=1&k=AA") && t.contains("over HTTPS") && t.contains("(1 of 2)"), "{t}");
        assert_eq!(key(&mut v, &st, 'c', 0), Act::Copy("https://mac.t.ts.net:8443/#v=1&k=AA".into()));
        key(&mut v, &st, 'h', 0);
        assert_eq!(key(&mut v, &st, 'c', 0), Act::Copy("https://two.t.ts.net:8443/#v=1&k=AA".into()));
        key(&mut v, &st, 'h', 0);
        assert!(code_lines(&st, &v, None, false).join("\n").contains("(1 of 2)"), "it goes around");
        let t = code_lines(&offered(&[]), &v, None, false).join("\n");
        assert!(t.contains("over HTTPS only") && t.contains("hub https on") && !t.contains("http://"), "no page: never a plain link: {t}");
        assert_eq!(key(&mut v, &offered(&[]), 'c', 0), Act::None);
    }

    /// The app and the web page tell the person which keys to press on this panel; a key that means something else by now would, for one,
    /// turn remote access off. Each written sequence is pressed here.
    #[test]
    fn the_keys_the_app_and_the_web_page_name_do_what_they_say() {
        let pages = [include_str!("../../../mobile/src/lib.rs"), include_str!("../../../mobile/src/ui/pair.rs"), include_str!("../../master-agent/web/app.js")];
        let mut found = 0;
        for text in pages {
            for told in text.split("Ctrl-] then m, ").skip(1) {
                let keys: Vec<char> = told
                    .split(", ")
                    .map_while(|w| {
                        let mut c = w.chars();
                        let k = c.next()?;
                        (k.is_ascii_alphabetic() && !c.next().is_some_and(char::is_alphanumeric)).then_some(k)
                    })
                    .collect();
                let (mut v, st) = (View::new(), status());
                for &k in &keys {
                    let act = key(&mut v, &st, k, 0);
                    let fine = match k {
                        's' => act == Act::Pair(true),
                        'w' => act == Act::None && v.web,
                        'd' => act == Act::None && v.page == Page::Devices,
                        _ => false,
                    };
                    assert!(fine, "m, {keys:?}: '{k}' gives {act:?}");
                }
                found += 1;
            }
        }
        assert_eq!(found, 6, "a sentence that names the keys was added or reworded: look at it");
    }

    #[test]
    fn the_anywhere_switch_says_where_things_stand_and_warns_when_it_is_on() {
        let v = View::new();
        let with = |on, relay, state: &str| HubStatus { anywhere: Anywhere { on, relay, state: state.into() }, ..status() };
        let text = |st: &HubStatus| code_lines(st, &v, None, false).join("\n");
        let t = text(&with(true, true, "connected"));
        assert!(t.contains("Anywhere: ▸ON   [a]   through the relay · connected") && t.contains(ANYWHERE_WARNING) && t.contains("2 paired devices stay on the network"), "{t}");
        assert!(text(&with(true, true, "unreachable")).contains("relay not reachable"));
        let t = text(&with(false, true, "off"));
        assert!(t.contains("▸OFF") && !t.contains(ANYWHERE_WARNING), "{t}");
        let t = text(&with(true, false, "off"));
        assert!(t.contains("no relay set up") && !t.contains(ANYWHERE_WARNING), "nothing is open to the world: {t}");
        let short = code_lines(&with(true, true, "connected"), &v, None, true).join("\n");
        assert!(short.contains(ANYWHERE_WARNING) && !short.contains("Pair once"), "a low window keeps the warning: {short}");

        let mut v = View::new();
        assert_eq!(key(&mut v, &with(true, true, "connected"), 'a', 0), Act::Anywhere(None, false));
        assert_eq!(key(&mut v, &with(false, true, "off"), 'a', 0), Act::Anywhere(None, true));
        key(&mut v, &status(), 'd', 0);
        assert_eq!(key(&mut v, &status(), 'a', 0), Act::Anywhere(Some("iPhone".into()), true), "one device, on the list");
    }

    #[test]
    fn a_phone_built_for_another_relay_is_told_of_with_the_address_to_build_with() {
        let mut st = HubStatus { anywhere: Anywhere { on: true, relay: true, state: "connected".into() }, ..status() };
        let mut v = View::new();
        let quiet = code_lines(&st, &v, None, false).join("\n") + &device_lines(&st, &v).join("\n");
        assert!(!quiet.contains("MA_RELAY_URL") && !quiet.contains("cannot use"), "{quiet}");

        st.devices[0].relay_needed = Some("https://mine.example".into());
        for short in [false, true] {
            let t = code_lines(&st, &v, None, short).join("\n");
            assert!(t.contains("The app on iPhone will not use") && t.contains("from source") && t.contains("\nhttps://mine.example"), "{t}");
        }
        key(&mut v, &st, 'd', 0);
        let t = device_lines(&st, &v).join("\n");
        assert!(t.lines().any(|l| l.contains("iPhone") && l.contains("cannot use this relay")) && !t.lines().any(|l| l.contains("Pixel") && l.contains("cannot")), "{t}");
        assert!(t.contains("https://mine.example"), "{t}");
    }

    #[test]
    fn keys_choose_pair_and_walk_the_device_list() {
        let mut v = View::new();
        let st = status();
        assert_eq!(key(&mut v, &st, 's', 0), Act::Pair(true));
        assert_eq!(key(&mut v, &st, 'v', 0), Act::Pair(false));
        for (k, n) in [('1', Net::Lan), ('2', Net::Tailscale), ('3', Net::Both)] {
            assert_eq!(key(&mut v, &st, k, 0), Act::Choose(n));
        }
        assert_eq!(key(&mut v, &st, 'd', 0), Act::None);
        let t = device_lines(&st, &v).join("\n");
        assert!(t.contains("> iPhone") && t.contains("needs Tailscale on the device") && t.contains("view only seen 3h ago"), "{t}");
        assert!(!t.lines().any(|l| l.contains("Pixel") && l.contains("Tailscale")), "{t}");
        assert_eq!(key(&mut v, &st, '\0', 1), Act::None);
        assert_eq!(key(&mut v, &st, 'm', 0), Act::SetControl("Pixel".into(), true), "a view-only device is given control");
        assert_eq!(key(&mut v, &st, 'r', 0), Act::Revoke("Pixel".into()));
        assert_eq!(key(&mut v, &st, 'R', 0), Act::RevokeAll);
        assert_eq!(key(&mut v, &st, '\x1b', 0), Act::None);
        assert_eq!(v.page, Page::Code, "Esc on the list goes back, not out");
        assert_eq!(key(&mut v, &st, '\x1b', 0), Act::Close);
    }
}
