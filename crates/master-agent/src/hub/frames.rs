//! A field inside a cross-origin iframe or a shadow root, and split one-time-code boxes: page script cannot reach them, so the hub reads
//! Safari's accessibility tree through a small native helper (axfill.m, compiled once and cached) and fills the field it lists. The same
//! checks as a field of the page's own document: https, the same site unless the frame's origin is shown in the dialog and approved, the
//! page and frame looked at again after the value is typed, and the value only on the helper's stdin, never in a result or a log.
use super::secret::{clean, origin, page_allowed, program, safari, same_site, shown_path, Put, Ready, Session};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zeroize::Zeroizing;

/// WebKit leaves the web area of an <iframe role=…> (role=none on account.apple.com) out of the accessibility tree, so the frame's
/// address cannot be read. These take the role off the page's own frames (open shadow roots included) while the tree is read and used,
/// and put it back. A hidden frame further down, inside another origin, stays out of reach: its fields come with UNKNOWN_DOCUMENT.
/// Each is one expression: Safari's doJavaScript ignores a top-level `return` (it returns null without running anything), so the
/// script runs as a function body like the other scripts in secret.rs and returns its value.
const SHOW_FRAMES_JS: &str = "(function(){var l=window.__smcpRoles=window.__smcpRoles||[],n=0;(function walk(root){[].forEach.call(root.querySelectorAll('*'),function(e){if(e.shadowRoot)walk(e.shadowRoot);if(/^I?FRAME$/.test(e.tagName)&&e.hasAttribute('role')){l.push([e,e.getAttribute('role')]);e.removeAttribute('role');n++}})})(document);return n})()";
const HIDE_FRAMES_JS: &str = "(function(){(window.__smcpRoles||[]).forEach(function(p){p[0].setAttribute('role',p[1])});delete window.__smcpRoles;return true})()";
/// The last of a row's frames when the document that holds the element cannot be established (axfill.m): never filled.
const UNKNOWN_DOCUMENT: &str = "";
const AX_SOURCE: &str = include_str!("axfill.m");

#[derive(Clone, Debug)]
pub struct Row {
    pub i: i64,
    pub role: String,
    pub subrole: String,
    pub label: String,
    pub frames: Vec<String>,
}

impl Row {
    fn parse(v: &Value) -> Option<Row> {
        Some(Row {
            i: v["i"].as_i64()?,
            role: v["role"].as_str().unwrap_or("").to_string(),
            subrole: v["subrole"].as_str().unwrap_or("").to_string(),
            label: v["label"].as_str().unwrap_or("").to_string(),
            frames: v["frames"].as_array()?.iter().filter_map(|f| f.as_str().map(String::from)).collect(),
        })
    }
}

/// What the checks say about a document that holds a field: where it is, what the page is, and whether the frame is another site.
#[derive(Clone, Debug)]
pub struct Decision {
    pub host: String,
    pub page_host: String,
    pub origin: String,
    pub page_origin: String,
    pub third_party: bool,
}

#[derive(Clone, Debug)]
struct Pick {
    row: Row,
    rows: Vec<Row>,
    d: Decision,
}

fn is_field(e: &Row) -> bool {
    matches!(e.role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox")
}
fn is_secure(e: &Row) -> bool {
    e.subrole == "AXSecureTextField"
}
fn label_has(e: &Row, text: &str) -> bool {
    e.label.to_lowercase().contains(&text.to_lowercase())
}
fn frames_key(frames: &[String]) -> String {
    frames.join("\n")
}
fn path_of(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else { return "(unreadable)".into() };
    let after = &rest[rest.find('/').unwrap_or(rest.len())..];
    let p = after.split(['?', '#']).next().unwrap_or("");
    if p.is_empty() { "/".into() } else { p.to_string() }
}
fn frame_name(url: &str) -> String {
    if url.is_empty() { "(unknown document)".into() } else { format!("{}{}", shown_origin(url), path_of(url)) }
}
fn frames_seen(rows: &[Row]) -> String {
    let mut names: Vec<String> = Vec::new();
    for e in rows.iter().filter(|e| e.frames.len() > 1) {
        if let Some(u) = e.frames.last() {
            let n = frame_name(u);
            if !names.contains(&n) {
                names.push(n);
            }
        }
    }
    if names.is_empty() { "no frame content is readable on this page".into() } else { format!("frames on this page: {}", names.iter().take(5).cloned().collect::<Vec<_>>().join(", ")) }
}

/// origin of an address as the dialog shows it: scheme://host[:port], no user, path or query.
pub(super) fn shown_origin(url: &str) -> String {
    if url.is_empty() {
        return "(unknown document)".into();
    }
    let Some((scheme, rest)) = url.split_once("://") else { return "(unreadable)".into() };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if hostport.is_empty() { format!("{}:", scheme.to_ascii_lowercase()) } else { format!("{}://{}", scheme.to_ascii_lowercase(), hostport.to_ascii_lowercase()) }
}

/// A site as the caller names it: a host, host:port, or a URL. The host, lower case, no trailing dot; "" when it is not one.
fn host_of(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let url = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    origin(&url).map(|(_, h)| h).unwrap_or_default()
}

fn wanted_host(expected: &str, top_host: &str) -> String {
    if expected.is_empty() || expected == "any" { top_host.to_string() } else { host_of(expected) }
}

/// https, and the same host as the page.
fn destination(url: &str) -> Result<String, String> {
    let (scheme, host) = origin(url).ok_or("the page's address is not readable")?;
    if !page_allowed(&scheme, &host) {
        return Err(format!("the page is {scheme}://{host}, not https: nothing is filled on a non-https page"));
    }
    Ok(host)
}

/// Whether a secret may go into the document that holds an element, and what the owner must be told. Refused: a page or holder that is
/// not https, or an unverifiable one (about:, data:, …). third_party: the holder is another site than the page or than expected, so the
/// owner approves that origin first.
pub fn frame_decision(frames: &[String], expected: &str) -> Result<Decision, String> {
    let Some(last) = frames.last() else { return Err("the element's document is unknown".into()) };
    if last.is_empty() {
        return Err("the address of the document that holds the field cannot be established (a frame WebKit hides from accessibility): the user has to type it there themselves".into());
    }
    let top = destination(&frames[0])?;
    let holder = destination(last).map_err(|e| format!("the frame cannot be verified: {e}"))?;
    // a wrapper in between may be about:blank (it takes its parent's origin), never plain http
    if frames.len() > 2 {
        if let Some(w) = frames[1..frames.len() - 1].iter().find(|u| !u.starts_with("about:") && destination(u).is_err()) {
            return Err(format!("a frame around the field is not https: {}", shown_origin(w)));
        }
    }
    let want = wanted_host(expected, &top);
    if want.is_empty() {
        return Err("the expected site is not a host or URL".into());
    }
    if frames.len() == 1 && !same_site(&want, &top) {
        return Err(format!("site {want} is not the page's site {top}"));
    }
    let third_party = !same_site(&holder, &top) || !same_site(&holder, &want);
    Ok(Decision { host: holder, page_host: top, origin: shown_origin(last), page_origin: shown_origin(&frames[0]), third_party })
}

/// {e, d}: the fields that may take a secret, those of the expected site first choice. why: why others were refused.
fn candidates(rows: &[Row], expected: &str, keep: impl Fn(&Row) -> bool) -> (Vec<Pick>, bool, Option<String>) {
    let mut ok = Vec::new();
    let mut why = None;
    for e in rows.iter().filter(|e| is_field(e) && keep(e)) {
        match frame_decision(&e.frames, expected) {
            Ok(d) => ok.push(Pick { row: e.clone(), rows: Vec::new(), d }),
            Err(r) => {
                if why.is_none() {
                    why = Some(r);
                }
            }
        }
    }
    let of: Vec<Pick> = ok.iter().filter(|c| same_site(&c.d.host, &wanted_host(expected, &c.d.page_host))).cloned().collect();
    let expected_site = !of.is_empty();
    let list = if expected_site { of } else { ok };
    (list, expected_site, why)
}

fn other_origins(list: &[Pick]) -> Vec<String> {
    let mut origins: Vec<String> = Vec::new();
    for c in list {
        if !origins.contains(&c.d.origin) {
            origins.push(c.d.origin.clone());
        }
    }
    origins
}

/// The field whose label contains text; secure: only a password field will do.
fn pick_field_in(rows: &[Row], expected: &str, text: &str, nth: u64, secure: bool) -> Result<Pick, String> {
    let (list, expected_site, why) = candidates(rows, expected, |e| label_has(e, text) && (!secure || is_secure(e)));
    let origins = other_origins(&list);
    if !expected_site && origins.len() > 1 {
        return Err(format!("several frames of other sites match ({}); name one as the expected site", origins.join(", ")));
    }
    if let Some(hit) = list.get(nth as usize - 1) {
        return Ok(Pick { row: hit.row.clone(), rows: vec![hit.row.clone()], d: hit.d.clone() });
    }
    let fields: Vec<&Row> = rows.iter().filter(|e| is_field(e)).collect();
    let seen = if fields.is_empty() {
        frames_seen(rows)
    } else {
        format!("fields seen: {}", fields.iter().map(|e| format!("{:?}{}", e.label, if is_secure(e) { " (password)" } else { "" })).take(8).collect::<Vec<_>>().join(", "))
    };
    let what = if secure { "password " } else { "" };
    Err(why.unwrap_or_else(|| format!("no {what}field labelled {text:?}; {seen}")))
}

/// Split one-time-code boxes: `boxes` fields in a row of one document, from the one labelled text; without text, a document with exactly that many fields.
fn pick_boxes_in(rows: &[Row], expected: &str, text: Option<&str>, boxes: u64) -> Result<Pick, String> {
    let fields: Vec<&Row> = rows.iter().filter(|e| is_field(e)).collect();
    let same_document = |row: &Row| -> Vec<Row> { fields.iter().filter(|e| frames_key(&e.frames) == frames_key(&row.frames)).map(|e| (*e).clone()).collect() };
    if let Some(t) = text {
        let first = pick_field_in(rows, expected, t, 1, false)?;
        let all = same_document(&first.row);
        let start = all.iter().position(|r| r.i == first.row.i).unwrap_or(0);
        let run: Vec<Row> = all.iter().skip(start).take(boxes as usize).cloned().collect();
        if run.len() != boxes as usize {
            return Err(format!("only {} field(s) from the one labelled {t:?}, not {boxes}", run.len()));
        }
        return Ok(Pick { row: first.row, rows: run, d: first.d });
    }
    let want_count = boxes as usize;
    let (list, _, why) = candidates(rows, expected, |e| same_document(e).len() == want_count);
    let mut docs: Vec<String> = Vec::new();
    for c in &list {
        let key = frames_key(&c.row.frames);
        if !docs.contains(&key) {
            docs.push(key);
        }
    }
    if docs.len() != 1 {
        return Err(if docs.is_empty() {
            why.unwrap_or_else(|| format!("no document has exactly {boxes} fields; name the first box with text"))
        } else {
            format!("several documents have {boxes} fields; name the first box with text")
        });
    }
    let first = &list[0];
    Ok(Pick { row: first.row.clone(), rows: list.iter().map(|c| c.row.clone()).collect(), d: first.d.clone() })
}

fn pick_frame(rows: &[Row], expected: &str, text: Option<&str>, nth: u64, boxes: Option<u64>, secure: bool) -> Result<Pick, String> {
    match boxes {
        Some(n) => pick_boxes_in(rows, expected, text, n),
        None => {
            let t = text.ok_or("a field in a frame or shadow root needs text (its label)")?;
            pick_field_in(rows, expected, t, nth, secure)
        }
    }
}

/// The button of one document: by its text (exactly if one matches, else the one that contains it). None when none or more than one.
fn pick_button<'a>(rows: &'a [Row], frames: &[String], text: &str) -> Result<&'a Row, &'static str> {
    let key = frames_key(frames);
    let buttons: Vec<&Row> = rows.iter().filter(|e| e.role == "AXButton" && frames_key(&e.frames) == key).collect();
    let want = text.to_lowercase();
    let exact: Vec<&Row> = buttons.iter().filter(|e| e.label.to_lowercase() == want).cloned().collect();
    let list: Vec<&Row> = if !exact.is_empty() { exact } else { buttons.iter().filter(|e| label_has(e, text)).cloned().collect() };
    match list.len() {
        0 => Err("no button matches click"),
        1 => Ok(list[0]),
        _ => Err("several buttons match click: name one"),
    }
}

// ---- the native helper --------------------------------------------------------------------------------------------

/// The compiled axfill.m, built once with clang into the hub's folder. A debug build lets tests name a stand-in.
fn helper() -> Result<PathBuf, String> {
    if cfg!(debug_assertions) {
        if let Some(p) = std::env::var("MASTER_AGENT_AXFILL").ok().filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(p));
        }
    }
    let dir = ma_core::server::socket_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    let hash: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(AX_SOURCE.as_bytes()).iter().take(10).map(|b| format!("{b:02x}")).collect()
    };
    let bin = dir.join(format!("axfill-{hash}"));
    if bin.exists() {
        return Ok(bin);
    }
    let src = dir.join(format!("axfill-{}.m", std::process::id()));
    std::fs::write(&src, AX_SOURCE).map_err(|e| format!("cannot write the frame filler's source: {e}"))?;
    let tmp = dir.join(format!("axfill-{hash}.{}.tmp", std::process::id()));
    let out = Command::new("clang")
        .args(["-fobjc-arc", "-O2", "-framework", "AppKit", "-framework", "ApplicationServices", "-F/System/Library/PrivateFrameworks", "-framework", "SkyLight"])
        .arg(&src)
        .arg("-o")
        .arg(&tmp)
        .stdin(Stdio::null())
        .output();
    let _ = std::fs::remove_file(&src);
    let out = out.map_err(|e| format!("cannot run clang to build the frame filler (xcode-select --install): {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err("the frame filler did not compile (are the Command Line Tools installed? xcode-select --install)".into());
    }
    if std::fs::rename(&tmp, &bin).is_err() {
        let _ = std::fs::remove_file(&tmp);
        if !bin.exists() {
            return Err("cannot install the frame filler".into());
        }
    }
    Ok(bin)
}

fn safari_pid() -> Result<String, String> {
    let pg = program("MASTER_AGENT_PGREP", "/usr/bin/pgrep");
    let out = Command::new(&pg).args(["-x", "Safari"]).stdin(Stdio::null()).output().map_err(|e| format!("cannot run pgrep: {e}"))?;
    let pid = String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("").to_string();
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
        return Err("Safari is not running".into());
    }
    Ok(pid)
}

/// One running axfill.m process: the rows it listed, and requests about exactly those elements (values go on its stdin only).
pub(super) struct Ax {
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    err: Arc<Mutex<String>>,
    child: Child,
    threads: Vec<std::thread::JoinHandle<()>>,
    rows: Vec<Row>,
}

impl Ax {
    fn open(pid: &str, wid: u64) -> Result<Ax, String> {
        let bin = helper()?;
        let mut child = Command::new(&bin)
            .args(["ax", pid, &wid.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start the frame filler: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin to the frame filler")?;
        let stdout = child.stdout.take().ok_or("no stdout from the frame filler")?;
        let stderr = child.stderr.take().ok_or("no stderr from the frame filler")?;
        let (tx, rx) = mpsc::channel();
        let read_out = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(l) if !l.trim().is_empty() => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        });
        let err = Arc::new(Mutex::new(String::new()));
        let err2 = err.clone();
        let read_err = std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = BufReader::new(stderr).read_to_string(&mut buf);
            if let Ok(mut e) = err2.lock() {
                *e = buf;
            }
        });
        let mut ax = Ax { stdin: Some(stdin), lines: rx, err, child, threads: vec![read_out, read_err], rows: Vec::new() };
        let first = ax.next(Duration::from_secs(30))?;
        let v: Value = serde_json::from_str(&first).map_err(|_| "the frame filler gave no answer".to_string())?;
        if v["ok"] != true {
            return Err(v["error"].as_str().unwrap_or("the frame filler refused").to_string());
        }
        ax.rows = v["elements"].as_array().map(|a| a.iter().filter_map(Row::parse).collect()).unwrap_or_default();
        Ok(ax)
    }

    fn next(&self, wait: Duration) -> Result<String, String> {
        match self.lines.recv_timeout(wait) {
            Ok(l) => Ok(l),
            Err(mpsc::RecvTimeoutError::Timeout) => Err("the frame filler did not answer (Safari is busy, or a dialog is open in it)".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let e = self.err.lock().map(|s| s.trim().to_string()).unwrap_or_default();
                if e.contains("no Accessibility permission") {
                    Err("the Mac does not let master-agent read a page's frames (Accessibility): allow master-agent in System Settings > Privacy & Security > Accessibility".into())
                } else if !e.is_empty() {
                    Err(format!("the frame filler: {}", clean(e.lines().next().unwrap_or(""), 200)))
                } else {
                    Err("the frame filler ended without an answer".into())
                }
            }
        }
    }

    fn request(&mut self, q: &Value) -> Result<(), String> {
        let line = Zeroizing::new(format!("{q}\n"));
        let stdin = self.stdin.as_mut().ok_or("the frame filler is closed")?;
        stdin.write_all(line.as_bytes()).and_then(|_| stdin.flush()).map_err(|_| "the frame filler ended".to_string())?;
        let got = self.next(Duration::from_secs(30))?;
        let v: Value = serde_json::from_str(&got).map_err(|_| "the frame filler's answer is not readable".to_string())?;
        if v["ok"] == true { Ok(()) } else { Err(v["error"].as_str().unwrap_or("the frame filler refused").to_string()) }
    }

    pub(super) fn fill(&mut self, row: &Row, value: &str) -> Result<(), String> {
        self.request(&json!({"op": "fill", "i": row.i, "value": value, "frames": row.frames}))
    }

    fn press(&mut self, row: &Row) -> Result<(), String> {
        self.request(&json!({"op": "press", "i": row.i, "frames": row.frames}))
    }
}

impl Drop for Ax {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

// ---- the fields of a form that are in frames ------------------------------------------------------------------------

/// A text field inside a frame or shadow root whose document can be verified.
pub(super) struct Framed {
    pub origin: String,
    pub frames: Vec<String>,
    pub label: String,
    pub secure: bool,
    /// which of the fields of its document with this label it is
    pub nth: usize,
}

/// A captcha, by the frame that holds it or by its name.
fn is_captcha(e: &Row) -> bool {
    let text = format!("{} {}", e.label, e.frames.last().map_or("", String::as_str)).to_lowercase();
    ["captcha", "turnstile", "not a robot", "challenges.cloudflare", "arkoselabs"].iter().any(|w| text.contains(w))
}

/// The text fields of the page's frames, and how many other controls there are left to the person (what cannot be verified,
/// menus, boxes). Captchas are neither.
pub(super) fn fields_in_frames(rows: &[Row]) -> (Vec<Framed>, u64) {
    let mut found: Vec<Framed> = vec![];
    let mut left = 0;
    for e in rows.iter().filter(|e| e.frames.len() > 1 && !is_captcha(e)) {
        if matches!(e.role.as_str(), "AXPopUpButton" | "AXCheckBox" | "AXRadioButton" | "AXComboBox") {
            left += 1;
        } else if matches!(e.role.as_str(), "AXTextField" | "AXTextArea") {
            match frame_decision(&e.frames, "any") {
                Ok(d) => {
                    let nth = found.iter().filter(|f| f.frames == e.frames && f.label == e.label).count();
                    found.push(Framed { origin: d.origin, frames: e.frames.clone(), label: e.label.clone(), secure: is_secure(e), nth });
                }
                Err(_) => left += 1,
            }
        }
    }
    (found, left)
}

/// The same field again: the same chain of documents, the same origin, label and kind. Anything else is not typed into.
pub(super) fn field_again<'a>(rows: &'a [Row], frames: &[String], origin: &str, label: &str, nth: usize, secure: bool) -> Option<&'a Row> {
    let row = rows.iter().filter(|e| matches!(e.role.as_str(), "AXTextField" | "AXTextArea") && e.frames == frames && e.label == label).nth(nth)?;
    (is_secure(row) == secure && frame_decision(&row.frames, "any").is_ok_and(|d| d.origin == origin)).then_some(row)
}

// ---- opening the tree of the tab ----------------------------------------------------------------------------------

fn norm_url(s: &str) -> Option<String> {
    let (scheme, rest) = s.split_once("://")?;
    let i = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (auth, tail) = (&rest[..i], &rest[i..]);
    let tail = if tail.starts_with('/') { tail.to_string() } else { format!("/{tail}") };
    Some(format!("{}://{}{}", scheme.to_ascii_lowercase(), auth.to_ascii_lowercase(), tail))
}
fn same_url(a: &str, b: &str) -> bool {
    match (norm_url(a), norm_url(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// Selects the tab, shows its frames to accessibility while `f` runs, and puts the page's roles back afterwards.
pub(super) fn with_frames<T>(asker: &Session, window: u64, tab: u64, f: impl FnOnce(&mut Ax, &[Row], &str) -> Result<T, String>) -> Result<T, String> {
    // before anything is done to the window: its current tab is changed here
    asker.may_use(window)?;
    super::secret::safari_select(window, tab)?;
    let (_, shown) = safari(window, tab, SHOW_FRAMES_JS)?;
    let shown = !shown.trim().is_empty() && shown.trim() != "0";
    let res = (|| -> Result<T, String> {
        let pid = safari_pid()?;
        for i in 0..=5 {
            let (_, out) = safari(window, tab, r#"(function(){return JSON.stringify({href:location.href,iframes:document.querySelectorAll('iframe,frame').length})})()"#)?;
            let v: Value = serde_json::from_str(&out).map_err(|_| "the page gave no answer (is it loaded?)".to_string())?;
            let href = v["href"].as_str().unwrap_or("").to_string();
            let iframes = v["iframes"].as_u64().unwrap_or(0);
            let mut ax = Ax::open(&pid, window)?;
            let rows: Vec<Row> = ax.rows.iter().filter(|e| e.frames.first().is_some_and(|u| same_url(u, &href))).cloned().collect();
            // WebKit builds a frame's tree, and takes a removed role into account, only after a moment
            let settled = !(shown && rows.iter().any(|e| e.frames.last().map(String::as_str) == Some(UNKNOWN_DOCUMENT)));
            let has = if iframes > 0 { rows.iter().any(|e| e.frames.len() > 1) } else { !rows.is_empty() };
            if (has && settled) || i >= 5 {
                return f(&mut ax, &rows, &href);
            }
            drop(ax);
            std::thread::sleep(Duration::from_millis(700));
        }
        unreachable!()
    })();
    if shown {
        let _ = safari(window, tab, HIDE_FRAMES_JS);
    }
    res
}

// ---- what the dialog shows, and putting the value there ----------------------------------------------------------

/// A field in a frame (or split boxes), looked at when the person was asked; putting the value looks at it all again.
pub struct Frame {
    asker: Session,
    window: u64,
    tab: u64,
    expected: String,
    text: Option<String>,
    nth: u64,
    boxes: Option<u64>,
    secure: bool,
    click: Option<String>,
    href: String,
    origin: String,
}

pub fn frame_ready(asker: &Session, kind: &str, window: u64, tab: u64, expected: &str, text: Option<&str>, nth: u64, boxes: Option<u64>, click: Option<&str>) -> Result<Ready, String> {
    let secure = kind == "password";
    let (pick, button, href) = with_frames(asker, window, tab, |_ax, rows, href| {
        let pick = pick_frame(rows, expected, text, nth, boxes, secure)?;
        let button = match click {
            Some(c) => Some((pick_button(rows, &pick.row.frames, c).map_err(String::from)?.label.clone(), c)),
            None => None,
        };
        Ok((pick, button, href.to_string()))
    })?;
    let what = match kind {
        "otp" => "a one-time code",
        "token" => "a token",
        "text" => "a value",
        _ => "a password",
    };
    let title = format!("Type {what} to fill in on {}", pick.d.host);
    let mut rows: Vec<(&'static str, String)> = vec![
        ("Site", pick.d.host.clone()),
        ("Frame", pick.d.origin.clone()),
        ("Page", format!("{}{}", pick.d.page_origin, shown_path(&href))),
    ];
    let field = match boxes {
        Some(n) => format!("{n} code boxes{}", text.map(|t| format!(" from “{}”", clean(t, 60))).unwrap_or_default()),
        None => {
            let t = if secure {
                "password".to_string()
            } else {
                match pick.row.role.as_str() {
                    "AXTextArea" => "textarea".to_string(),
                    "AXComboBox" => "combo box".to_string(),
                    _ => "text".to_string(),
                }
            };
            clean(&format!("{t} “{}”", pick.row.label), 90)
        }
    };
    rows.push(("Field", field));
    let then = match &button {
        Some((label, _)) => format!("the button “{}” is pressed", clean(label, 60)),
        None => "nothing else: the field is only filled".to_string(),
    };
    rows.push(("Then", then));
    let mut warnings = Vec::new();
    if pick.d.third_party {
        warnings.push("That frame is another site than the page: what you type goes to the frame's site, not the page's.".to_string());
    }
    if !secure {
        warnings.push("Not a password field: what you type will be readable on the Mac's screen.".to_string());
    }
    Ok(Ready {
        title,
        rows,
        warnings,
        put: Put::Frame(Frame {
            asker: asker.clone(),
            window,
            tab,
            expected: expected.to_string(),
            text: text.map(String::from),
            nth,
            boxes,
            secure,
            click: click.map(String::from),
            href,
            origin: pick.d.origin,
        }),
    })
}

impl Frame {
    /// Put the value into the field the person approved. What comes back says what happened, and never holds the value.
    pub fn fill(&self, value: &str) -> Result<Value, String> {
        if let Some(n) = self.boxes {
            if value.chars().count() != n as usize {
                return Err(format!("nothing was filled: the code typed does not have {n} characters"));
            }
        }
        self.asker.may_use(self.window).map_err(|e| format!("nothing was filled: {e}"))?;
        with_frames(&self.asker, self.window, self.tab, |ax, rows, href| {
            let pick = pick_frame(rows, &self.expected, self.text.as_deref(), self.nth, self.boxes, self.secure).map_err(|e| format!("nothing was filled: {e}"))?;
            if href != self.href || pick.d.origin != self.origin {
                return Err("nothing was filled: the page or frame changed while the user was typing".to_string());
            }
            let (fields, values): (Vec<Row>, Vec<String>) = match self.boxes {
                Some(n) => {
                    if pick.rows.len() != n as usize {
                        return Err(format!("nothing was filled: the boxes changed ({} instead of {n})", pick.rows.len()));
                    }
                    (pick.rows.clone(), value.chars().map(|c| c.to_string()).collect())
                }
                None => (vec![pick.row.clone()], vec![value.to_string()]),
            };
            // reading the frames takes seconds: looked at once more, next to the typing
            self.asker.may_use(self.window).map_err(|e| format!("nothing was filled: {e}"))?;
            for (i, (row, v)) in fields.iter().zip(values.iter()).enumerate() {
                if let Err(e) = ax.fill(row, v) {
                    return Err(match self.boxes {
                        Some(n) => format!("box {} of {n}: {e}", i + 1),
                        None => e,
                    });
                }
            }
            let mut out = json!({"host": pick.d.host, "page": pick.d.page_host, "filled": true});
            if let Some(click) = &self.click {
                self.asker.may_use(self.window).map_err(|e| format!("filled, but the next step was not taken: {e}"))?;
                let pressed = match pick_button(rows, &pick.row.frames, click) {
                    Ok(button) => ax.press(button).map(|_| format!("pressed “{}”", clean(&button.label, 60))),
                    Err(_) => Err(String::new()),
                };
                match pressed {
                    Ok(action) => out["action"] = json!(action),
                    Err(_) => out["error"] = json!(format!("filled, but no single button next to the field matches {click:?} (or it could not be pressed)")),
                }
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(i: i64, role: &str, subrole: &str, label: &str, frames: &[&str]) -> Row {
        Row { i, role: role.into(), subrole: subrole.into(), label: label.into(), frames: frames.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn the_frame_scripts_are_one_expression_safari_runs_to_the_end() {
        // Safari's doJavaScript returns null and runs nothing for a top-level return
        for s in [SHOW_FRAMES_JS, HIDE_FRAMES_JS] {
            assert!(s.starts_with("(function(){") && s.ends_with("})()"), "{s}");
        }
    }

    #[test]
    fn a_frame_must_be_https_and_its_origin_is_part_of_the_decision() {
        // shadow root: one document, the page itself
        let d = frame_decision(&["https://example.com/login".into()], "any").unwrap();
        assert_eq!((d.host.as_str(), d.page_host.as_str(), d.third_party), ("example.com", "example.com", false));
        // a frame of the same site is not third-party; another site is, and says so
        let d = frame_decision(&["https://www.example.com/".into(), "https://login.example.com/in".into()], "any").unwrap();
        assert_eq!((d.host.as_str(), d.origin.as_str(), d.third_party), ("login.example.com", "https://login.example.com", false));
        let d = frame_decision(&["https://www.site.test/".into(), "https://login.other.test/in".into()], "any").unwrap();
        assert!(d.third_party && d.origin == "https://login.other.test", "{d:?}");
        // expected another site than the page's own: refused, and named when it matches the frame
        assert!(frame_decision(&["https://www.site.test/".into()], "login.other.test").unwrap_err().contains("not the page's site"));
        let d = frame_decision(&["https://www.site.test/".into(), "https://login.other.test/in".into()], "https://login.other.test/x").unwrap();
        assert_eq!(d.host, "login.other.test");
        // an about:blank wrapper in between takes its parent's origin
        let d = frame_decision(&["https://www.site.test/".into(), "about:blank".into(), "https://login.other.test/in".into()], "any").unwrap();
        assert_eq!(d.host, "login.other.test");
        // and what cannot be verified is never filled
        for (frames, why) in [
            (vec!["http://www.site.test/"], "not https"),
            (vec!["https://www.site.test/", "http://login.other.test/"], "not https"),
            (vec!["https://www.site.test/", "http://w.other.test/", "https://login.other.test/"], "a frame around the field is not https"),
            (vec!["https://www.site.test/", ""], "cannot be established"),
        ] {
            let frames: Vec<String> = frames.into_iter().map(String::from).collect();
            let e = frame_decision(&frames, "any").unwrap_err();
            assert!(e.contains(why), "{frames:?}: {e}");
        }
        let frames = vec!["https://www.site.test/".to_string(), "https://login.other.test/".to_string()];
        assert!(frame_decision(&frames, "/").unwrap_err().contains("not a host or URL"));
    }

    #[test]
    fn a_field_is_picked_by_label_and_a_password_only_where_it_is_a_password_field() {
        let rows = vec![
            row(0, "AXTextField", "", "Email", &["https://www.site.test/", "https://login.other.test/in"]),
            row(1, "AXTextField", "AXSecureTextField", "Password", &["https://www.site.test/", "https://login.other.test/in"]),
            row(2, "AXTextField", "", "Search", &["https://www.site.test/"]),
        ];
        let p = pick_field_in(&rows, "any", "pass", 1, true).unwrap();
        assert_eq!((p.row.i, p.d.host.as_str(), p.d.third_party), (1, "login.other.test", true));
        assert!(pick_field_in(&rows, "any", "email", 1, true).is_err(), "a text field is not a password field");
        // the expected site wins over the page's own
        let p = pick_field_in(&rows, "login.other.test", "email", 1, false).unwrap();
        assert_eq!(p.row.i, 0);
        assert!(pick_field_in(&rows, "any", "nope", 1, false).unwrap_err().contains("no field labelled"));
        // two fields of another site with the same label: refused until one site is named
        let two = vec![
            row(0, "AXTextField", "", "Code", &["https://www.site.test/", "https://a.other.test/"]),
            row(1, "AXTextField", "", "Code", &["https://www.site.test/", "https://b.third.test/"]),
        ];
        assert!(pick_field_in(&two, "any", "code", 1, false).unwrap_err().contains("several frames of other sites match"));
        let picked = pick_field_in(&two, "b.third.test", "code", 1, false).unwrap();
        assert_eq!((picked.row.i, picked.d.host.as_str()), (1, "b.third.test"), "{picked:?}");
    }

    #[test]
    fn split_boxes_are_the_fields_of_one_document_in_a_row() {
        let rows = vec![
            row(0, "AXTextField", "", "Digit 1", &["https://www.site.test/", "https://login.other.test/"]),
            row(1, "AXTextField", "", "Digit 2", &["https://www.site.test/", "https://login.other.test/"]),
            row(2, "AXTextField", "", "Digit 3", &["https://www.site.test/", "https://login.other.test/"]),
            row(3, "AXTextField", "", "Other", &["https://www.site.test/", "https://login.other.test/"]),
            row(4, "AXTextField", "", "Search", &["https://www.site.test/"]),
        ];
        let p = pick_boxes_in(&rows, "any", Some("digit 1"), 3).unwrap();
        assert_eq!(p.rows.iter().map(|r| r.i).collect::<Vec<_>>(), vec![0, 1, 2]);
        assert!(pick_boxes_in(&rows, "any", Some("digit 3"), 3).unwrap_err().contains("only 2 field(s) from the one labelled \"digit 3\", not 3"));
        assert!(pick_boxes_in(&rows, "any", Some("digit 1"), 5).unwrap_err().contains("not 5"));
        // without a label: one document with exactly that many fields
        let exact = vec![
            row(0, "AXTextField", "", "", &["https://www.site.test/", "https://login.other.test/"]),
            row(1, "AXTextField", "", "", &["https://www.site.test/", "https://login.other.test/"]),
            row(2, "AXTextField", "", "", &["https://www.site.test/"]),
        ];
        let p = pick_boxes_in(&exact, "any", None, 2).unwrap();
        assert_eq!((p.rows.len(), p.d.host.as_str()), (2, "login.other.test"));
    }

    /// A real Safari check against the local cross-origin fixture in tests/fixtures/frames (top.html on localhost frames
    /// signin.html on 127.0.0.1; serve the folder on both loopback addresses, e.g. `python3 -m http.server 18765 --bind ::
    /// --directory crates/master-agent/tests/fixtures/frames`, and open http://localhost:18765/top.html in Safari):
    /// MASTER_AGENT_SECRET_LOCAL=1 MA_FRAME_FIXTURE_WINDOW=<window id> MA_FRAME_FIXTURE_TAB=<1-based tab>
    /// [MA_FRAME_FIXTURE_ASKER_PID=<a pid of the asking session, when run from a job runner>]
    /// cargo test -p master-agent --bin master-agent real_frame_fixture -- --ignored --nocapture
    /// The code is the fake 123456; the fixture reports only its length and hash.
    #[test]
    #[ignore]
    fn real_frame_fixture() {
        let Some(window) = std::env::var("MA_FRAME_FIXTURE_WINDOW").ok().and_then(|s| s.trim().parse::<u64>().ok()) else { return };
        let tab: u64 = std::env::var("MA_FRAME_FIXTURE_TAB").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(1);
        let expected = std::env::var("MA_FRAME_FIXTURE_EXPECT").unwrap_or_else(|_| "127.0.0.1".into());
        let asker = std::env::var("MA_FRAME_FIXTURE_ASKER_PID").ok().and_then(|s| s.trim().parse().ok());
        let session = Session::of(Some(asker.unwrap_or_else(std::process::id)));
        let ready = frame_ready(&session, "otp", window, tab, &expected, None, 1, Some(6), None).unwrap_or_else(|e| panic!("frame_ready refused: {e}"));
        eprintln!("title: {}\nrows: {:?}\nwarnings: {:?}", ready.title, ready.rows, ready.warnings);
        let out = ready.put("123456").unwrap_or_else(|e| panic!("fill failed: {e}"));
        eprintln!("fill: {out}");
        assert_eq!(out["filled"], true);
        assert_eq!(out["host"], expected);
        let (_, state) = safari(window, tab, "JSON.stringify(window.__frame||null)").unwrap();
        eprintln!("page state: {state}");
        assert_eq!(state, r#"{"len":6,"hash":1450575459}"#);
    }

    #[test]
    fn a_button_is_pressed_only_when_one_matches_within_the_fields_document() {
        let frames = ["https://www.site.test/".to_string(), "https://login.other.test/".to_string()];
        let rows = vec![
            row(0, "AXButton", "", "Sign in", &frames.iter().map(String::as_str).collect::<Vec<_>>()),
            row(1, "AXButton", "", "Cancel", &frames.iter().map(String::as_str).collect::<Vec<_>>()),
            row(2, "AXButton", "", "Sign in", &["https://www.site.test/"]),
        ];
        assert_eq!(pick_button(&rows, &frames, "sign in").unwrap().i, 0, "the page's own button is not this document's");
        assert_eq!(pick_button(&rows, &frames, "cancel").unwrap().i, 1);
        assert_eq!(pick_button(&rows, &frames, "nope").unwrap_err(), "no button matches click");
        let two = vec![row(0, "AXButton", "", "Sign in now", &frames.iter().map(String::as_str).collect::<Vec<_>>()), row(1, "AXButton", "", "Sign in here", &frames.iter().map(String::as_str).collect::<Vec<_>>())];
        assert_eq!(pick_button(&two, &frames, "sign in").unwrap_err(), "several buttons match click: name one");
    }
}
