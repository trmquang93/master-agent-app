//! Secrets typed by the person (docs/hub/protocol.md, "Secrets"). A process on this Mac asks on `hub.sock` for a secret to be put
//! somewhere and for what is to happen then; the hub asks in a dialog on the Mac and on the paired phones at once, takes the first answer,
//! puts the value there, does the declared step and says how it went. Nothing returns the value: not to the process that asked (an agent
//! may be that process), not to a log.
use super::wire::{self, B64};
use base64::Engine as _;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// The longest value a phone may send.
const MAX_VALUE: usize = 4096;
/// A command that gets a secret is read on the phone, whole: longer than this is refused.
const MAX_COMMAND: usize = 800;
/// Each thing the asker says about a request is cut to this.
const MAX_WORDS: usize = 120;
/// Requests one pane may make in [WINDOW], and all of them together: a process can make itself look like a new pane.
pub const PER_WINDOW: usize = 3;
pub const PER_WINDOW_ALL: usize = 6;
/// Requests refused after the target was looked at, from everybody: each one tells something of what is there.
pub const REFUSED_PER_WINDOW: usize = 10;
/// How long git may take to say whether a path is its own.
const GIT_WAIT: Duration = Duration::from_secs(10);
/// `security -i` reads each line into 4096 bytes (MAX_LINE_LEN of Apple's SecurityTool): what is longer is cut in two.
const SECURITY_LINE: usize = 4095;
pub const WINDOW: Duration = Duration::from_secs(600);

/// A refusal or a failure: its words hold no secret, they go to whoever asked.
type Say<T> = Result<T, String>;

/// What happens on a page once the value is in the field: declared with the request, shown before it is typed.
pub enum Then {
    Nothing,
    /// the field's own form is submitted
    Submit,
    /// a button, found by selector or by its text
    Click { selector: Option<String>, text: Option<String> },
}

/// Where a secret goes.
pub enum Target {
    /// a field of a page: its own document (selector or text), or one inside a frame or a shadow root (frame/boxes: read through
    /// accessibility, named by text only, and optionally split one-time-code boxes)
    Page { window: u64, tab: u64, selector: Option<String>, text: Option<String>, nth: u64, then: Then, frame: Option<String>, boxes: Option<u64> },
    Keychain { server: String, account: String },
    File { path: String, overwrite: bool },
    Env { name: String, command: String, cwd: String, timeout: Duration },
    /// the whole form of a page (form.rs)
    Form(super::form::Wanted),
}

pub struct Request {
    pub kind: &'static str,
    /// the asker's own words, shown apart as theirs: which secret it is, what it belongs to, what happens once it is typed
    pub note: String,
    pub belongs_to: String,
    pub after: String,
    pub wait: Duration,
    pub target: Target,
}

/// A target that was looked at: what the phone is told, and what is needed to put the value there.
pub struct Ready {
    /// what is to be typed and where it goes, in this Mac's words: the top of the prompt
    pub title: String,
    /// what gets the value, in this Mac's words
    pub rows: Vec<(&'static str, String)>,
    pub warnings: Vec<String>,
    pub(super) put: Put,
}

pub(super) enum Put {
    Page(Page),
    Frame(super::frames::Frame),
    Keychain { server: String, account: String },
    File { path: PathBuf, overwrite: bool },
    Env { name: String, command: String, cwd: String, timeout: Duration },
    Form(Box<super::form::Form>),
}

/// Characters that take no place on a screen, or change how its text is laid out: those of [ma_core::detect::unseen], line and paragraph
/// separators, blank letters, variation selectors and tags.
fn hidden(c: char) -> bool {
    ma_core::detect::unseen(c)
        || matches!(c, '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{2028}' | '\u{2029}' | '\u{2065}'
            | '\u{206a}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// Text from somebody else, safe to show on one line: nothing unseen, nothing that reorders, no control characters, cut.
pub fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control() && !hidden(*c)).take(max).collect::<String>().trim().to_string()
}

/// The asker's words as they are shown: [clean], in one piece (no run of spaces to push a word on to a line of its own), and without
/// the marks the prompt itself uses (the quotes around their words, the sign before a warning).
pub(super) fn words(s: &str) -> String {
    let s: String = s.chars().filter(|c| !hidden(*c) && *c != '⚠').map(|c| if matches!(c, '"' | '“' | '”' | '„' | '‟' | '＂') { '\'' } else { c }).collect();
    clean(&s.split_whitespace().collect::<Vec<_>>().join(" "), MAX_WORDS)
}

pub(super) fn plain(s: &str, lines: bool) -> bool {
    !s.chars().any(|c| hidden(c) || (c.is_control() && !(lines && (c == '\n' || c == '\t'))))
}

impl Request {
    pub fn parse(v: &Value) -> Say<Request> {
        let wait = Duration::from_secs(v["timeout"].as_u64().unwrap_or(120).clamp(5, 600));
        let said = |k: &str| words(v[k].as_str().unwrap_or(""));
        if v["t"] == "form" {
            let target = Target::Form(super::form::Wanted::parse(v)?);
            return Ok(Request { kind: "form", note: said("note"), belongs_to: said("belongs_to"), after: said("after"), wait, target });
        }
        let kind = match v["kind"].as_str().unwrap_or("password") {
            "password" => "password",
            "otp" => "otp",
            "token" => "token",
            "text" => "text",
            _ => return Err("kind is password, otp, token or text".into()),
        };
        let t = &v["target"];
        let text = |k: &str| t[k].as_str().filter(|s| !s.is_empty()).map(String::from);
        let need = |k: &str| text(k).ok_or(format!("the target needs {k}"));
        let target = match t["type"].as_str().unwrap_or("") {
            "page" => {
                let n = |k: &str| t[k].as_u64().filter(|n| *n > 0).ok_or(format!("the target needs {k}"));
                let (selector, label) = (text("selector"), text("text"));
                let (button, button_text) = (text("click_selector"), text("click"));
                let frame = text("frame");
                let boxes = match t.get("boxes") {
                    None | Some(Value::Null) => None,
                    Some(v) => match v.as_u64() {
                        Some(b) if (2..=12).contains(&b) => Some(b),
                        _ => return Err("boxes must be an integer from 2 to 12".into()),
                    },
                };
                let (window, tab) = (n("window")?, n("tab")?);
                let nth = t["nth"].as_u64().unwrap_or(1).max(1);
                if frame.is_some() || boxes.is_some() {
                    // a field page script cannot reach: named by its label or as split code boxes, then at most click (by its text)
                    if selector.is_some() || t["submit"] == true || button.is_some() {
                        return Err("a field in a frame or shadow root is named by text (its label) only; to sign in after filling, name the button with click (no selector, submit or click_selector)".into());
                    }
                    if label.is_none() && boxes.is_none() {
                        return Err("a field in a frame or shadow root needs text (its label), or boxes for split code boxes".into());
                    }
                    if kind == "password" && boxes.is_some() {
                        return Err("boxes is for one-time codes (kind otp or text)".into());
                    }
                    let then = match button_text {
                        Some(ct) => Then::Click { selector: None, text: Some(ct) },
                        None => Then::Nothing,
                    };
                    Target::Page { window, tab, selector: None, text: label, nth, then, frame, boxes }
                } else {
                    if selector.is_none() && label.is_none() {
                        return Err("the target needs selector or text".into());
                    }
                    // a selector can ask about what a field holds (`[value^="a"]`), and whether it matched is told with nobody asked
                    let asks_of_values = |s: &String| s.contains('\\') || (s.contains('[') && s.to_ascii_lowercase().contains("value"));
                    if selector.iter().chain(&button).any(asks_of_values) {
                        return Err("a selector may not look at values, or spell with escapes".into());
                    }
                    let then = match (t["submit"] == true, button.is_some() || button_text.is_some()) {
                        (true, true) => return Err("the target takes submit or click, not both".into()),
                        (true, false) => Then::Submit,
                        (false, true) => Then::Click { selector: button, text: button_text },
                        (false, false) => Then::Nothing,
                    };
                    Target::Page { window, tab, selector, text: label, nth, then, frame: None, boxes: None }
                }
            }
            "keychain" => Target::Keychain { server: need("server")?, account: need("account")? },
            "file" => Target::File { path: need("path")?, overwrite: t["overwrite"] == true },
            "env" => Target::Env { name: need("name")?, command: need("command")?, cwd: need("cwd")?, timeout: Duration::from_secs(t["timeout"].as_u64().unwrap_or(60).clamp(1, 600)) },
            _ => return Err("the target's type is page, keychain, file or env".into()),
        };
        Ok(Request { kind, note: said("note"), belongs_to: said("belongs_to"), after: said("after"), wait, target })
    }

    /// Look at the target before anybody is asked: what cannot be done is said now.
    pub fn ready(&self, asker: &Session) -> Say<Ready> {
        let what = match self.kind {
            "otp" => "a one-time code",
            "token" => "a token",
            "text" => "a value",
            _ => "a password",
        };
        let title = |to: &str| format!("Type {what} {to}");
        match &self.target {
            Target::Form(want) => super::form::ready(asker, want),
            Target::Page { window, tab, selector, text, nth, then, frame, boxes } => {
                if frame.is_some() || boxes.is_some() {
                    let click = match then {
                        Then::Click { text: Some(ct), .. } => Some(ct.as_str()),
                        _ => None,
                    };
                    return super::frames::frame_ready(asker, self.kind, *window, *tab, frame.as_deref().unwrap_or("any"), text.as_deref(), *nth, *boxes, click);
                }
                let mut ready = page_ready(asker, self.kind, *window, *tab, &json!({"selector": selector, "text": text, "nth": nth}), then)?;
                // the first row of a page is its host, as the tab's own address has it
                ready.title = title(&format!("to fill in on {}", ready.rows[0].1));
                Ok(ready)
            }
            Target::Keychain { server, account } => {
                if server.is_empty() || server.len() > 253 || !server.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
                    return Err("server is a host name".into());
                }
                if !plain(account, false) || account.chars().count() > 200 {
                    return Err("account holds characters that cannot be shown, or is too long".into());
                }
                Ok(Ready {
                    title: title("to save in the Mac's Keychain"),
                    rows: vec![("Site", server.clone()), ("Account", account.clone())],
                    warnings: vec!["Replaces the saved password of this account, if there is one.".into()],
                    put: Put::Keychain { server: server.clone(), account: account.clone() },
                })
            }
            Target::File { path, overwrite } => {
                let real = file_path(path, *overwrite)?;
                let shown = real.to_string_lossy().into_owned();
                if !plain(&shown, false) {
                    return Err("the path holds characters that cannot be shown".into());
                }
                let mut warnings = vec!["Anything running as you on the Mac, agents too, can read this file.".to_string()];
                if real.exists() {
                    warnings.push("Replaces the file that is there: what it held is lost.".into());
                }
                Ok(Ready {
                    title: title("to save in a file on the Mac"),
                    rows: vec![("File", shown)],
                    warnings,
                    put: Put::File { path: real, overwrite: *overwrite },
                })
            }
            Target::Env { name, command, cwd, timeout } => {
                let ok_name = name.len() <= 64 && name.chars().enumerate().all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit()));
                let taken = ["PATH", "HOME", "USER", "LANG", "TMPDIR", "SHELL", "IFS", "ENV", "BASH_ENV"].contains(&name.as_str()) || name.starts_with("DYLD_") || name.starts_with("LD_");
                if !ok_name || taken {
                    return Err("that name cannot carry a secret: use one like API_TOKEN".into());
                }
                if command.chars().count() > MAX_COMMAND || command.lines().count() > 12 || !plain(command, true) {
                    return Err(format!("the command must be shown whole: at most {MAX_COMMAND} characters and 12 lines, none of them unseen"));
                }
                if !Path::new(cwd).is_absolute() || !Path::new(cwd).is_dir() || !plain(cwd, false) {
                    return Err("cwd is a folder, as a full path".into());
                }
                Ok(Ready {
                    title: title("to run a command"),
                    rows: vec![("Command", command.clone()), ("Folder", cwd.clone()), ("Variable", name.clone())],
                    warnings: vec!["This command gets the value and may send it anywhere. Send it only if you understand all of it.".into()],
                    put: Put::Env { name: name.clone(), command: command.clone(), cwd: cwd.clone(), timeout: *timeout },
                })
            }
        }
    }
}

impl Ready {
    /// The fields of a form, as both dialogs show them; None for one secret.
    pub fn fields(&self) -> Option<Value> {
        match &self.put {
            Put::Form(form) => Some(form.shown()),
            _ => None,
        }
    }

    /// The dialog on the Mac: the same words as on the phone. What is asked and why comes first; what the asker says is under its own
    /// heading and in quotes, what this Mac will do under another.
    pub fn message(&self, from: &str, request: &Request) -> String {
        let mut m = format!("{}\nAsked by {}.\n", self.title, if from.is_empty() { "a process in no known pane" } else { from });
        let said = [("Which one", &request.note), ("It belongs to", &request.belongs_to), ("Afterwards", &request.after)];
        if said.iter().all(|(_, words)| words.is_empty()) {
            m += "\nThe asker did not say what it is for.\n";
        } else {
            m += "\nTHE ASKER SAYS (not checked by this Mac):";
            for (name, words) in said.iter().filter(|(_, words)| !words.is_empty()) {
                m += &format!("\n    {name}: “{words}”");
            }
            m += "\n";
        }
        m += "\nWHAT THIS MAC WILL DO:";
        for (name, value) in &self.rows {
            // a value of several lines (a command) stays under its name: none of its lines passes for another row
            m += &format!("\n{name}: {}", value.replace('\n', "\n    "));
        }
        for w in &self.warnings {
            m += &format!("\n\n⚠ {w}");
        }
        m + if request.kind == "form" { "\n\nFill it in here or on the iPhone. The agent does not see what you send." } else { "\n\nType it here or on the iPhone. The agent does not see it." }
    }

    /// Put the value where it goes. What comes back says what happened, and never holds the value or anything made from it.
    pub fn put(&self, value: &str) -> Say<Value> {
        match &self.put {
            Put::Page(page) => page.fill(value),
            Put::Frame(frame) => frame.fill(value),
            Put::Form(form) => form.fill(value),
            Put::Keychain { server, account } => keychain_add(server, account, value),
            Put::File { path, overwrite } => write_file(path, *overwrite, value),
            Put::Env { name, command, cwd, timeout } => run_command(name, command, cwd, *timeout, value),
        }
    }
}

// ---- the agent windows of other sessions --------------------------------------------------------------------------

/// Who asks, for the rule safari-mcp has: a secret never goes into the agent window of another session. safari-mcp files each server's
/// window id under the server's pid in ~/.local/share/safari-mcp/agents. The asker's own server is the one that hangs from the same
/// process as the asker (the session's claude or codex), found by walking up from the asker; a pid nobody can place owns no window.
#[derive(Clone, Default)]
pub struct Session(Vec<u32>);

impl Session {
    /// The asking process and its parents, taken while it is there.
    pub fn of(pid: Option<u32>) -> Session {
        Session(std::iter::successors(pid.filter(|p| *p > 1), |p| ma_core::server::parent_of(*p).filter(|p| *p > 1)).take(64).collect())
    }

    /// Refused when `window` is another session's. Read anew at every call: windows are opened while the person types.
    pub(super) fn may_use(&self, window: u64) -> Say<()> {
        let Some(home) = std::env::var_os("HOME") else { return Ok(()) };
        let base = PathBuf::from(home).join(".local/share/safari-mcp");
        let id = |p: &Path| std::fs::read_to_string(p).ok().and_then(|s| s.trim().parse::<u64>().ok());
        // (the server's parent, its window) of every server that still runs
        let servers: Vec<(Option<u32>, u64)> = std::fs::read_dir(base.join("agents"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| {
                let pid: u32 = f.file_name().to_str()?.parse().ok()?;
                // SAFETY: signal 0 only asks whether the process is there
                let alive = i32::try_from(pid).is_ok_and(|p| p > 0 && unsafe { libc::kill(p, 0) } == 0);
                alive.then(|| Some((ma_core::server::parent_of(pid), id(&f.path())?))).flatten()
            })
            .collect();
        let own = self.0.iter().find(|p| servers.iter().any(|(parent, _)| *parent == Some(**p)));
        let is_own = |parent: &Option<u32>| own.is_some() && parent.as_ref() == own;
        if servers.iter().any(|(parent, w)| is_own(parent) && *w == window) {
            return Ok(());
        }
        // the single window of an older safari-mcp
        if servers.iter().any(|(_, w)| *w == window) || id(&base.join("agent-window")) == Some(window) {
            return Err("that tab is in another session's agent window".into());
        }
        Ok(())
    }
}

// ---- the dialog on the Mac ----------------------------------------------------------------------------------------

const DIALOG: &str = r#"on run argv
  try
    set r to display dialog (item 1 of argv) default answer "" with hidden answer with title (item 2 of argv) buttons {"Cancel", "Send"} default button "Send" cancel button "Cancel" giving up after ((item 3 of argv) as integer) with icon caution
    if gave up of r then return "TIMEOUT"
    return "OK" & linefeed & (text returned of r)
  on error number -128
    return "CANCEL"
  end try
end run
"#;

/// What came out of the dialog.
pub enum Typed {
    Value(Zeroizing<String>),
    Cancelled,
    /// it gave up, was closed by the hub, or could not be shown
    Nothing,
}

/// The dialog while it is up: closing it is ending its process.
pub struct Dialog(Arc<Mutex<Child>>);

/// What a dialog printed, when it printed an answer this takes.
type Taken = fn(&str) -> Option<String>;

impl Dialog {
    pub fn close(&self) {
        let _ = self.0.lock().unwrap().kill();
    }

    /// Shows it and calls `then` once, on another thread, with what came of it.
    pub fn show(message: &str, wait: Duration, then: impl FnOnce(Typed) + Send + 'static) -> std::io::Result<Dialog> {
        // the words go in the list of arguments (they hold no secret); the value comes back on a pipe
        let mut c = Command::new(program("MASTER_AGENT_OSASCRIPT", "/usr/bin/osascript"));
        c.args(["-", message, "master-agent: a secret is asked for", &wait.as_secs().max(1).to_string()]);
        Dialog::spawn(c, DIALOG.to_string(), |v| usable(v).then(|| v.to_string()), then)
    }

    pub(super) fn spawn(mut c: Command, source: String, taken: Taken, then: impl FnOnce(Typed) + Send + 'static) -> std::io::Result<Dialog> {
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        child.stdin.take().expect("piped").write_all(source.as_bytes())?;
        let mut out = child.stdout.take().expect("piped");
        let child = Arc::new(Mutex::new(child));
        let shown = child.clone();
        std::thread::spawn(move || {
            let mut said = Zeroizing::new(String::new());
            let _ = out.read_to_string(&mut said);
            let ok = child.lock().unwrap().wait().is_ok_and(|s| s.success());
            then(match said.strip_suffix('\n').unwrap_or(&said) {
                "CANCEL" if ok => Typed::Cancelled,
                s => match s.strip_prefix("OK\n").filter(|_| ok) {
                    Some(v) => taken(v).map_or(Typed::Cancelled, |v| Typed::Value(Zeroizing::new(v))),
                    None => Typed::Nothing,
                },
            });
        });
        Ok(Dialog(shown))
    }
}

/// A value this can carry: some, not too much, one line.
fn usable(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_VALUE && !value.contains(['\0', '\r', '\n'])
}

// ---- the value on its way from the phone --------------------------------------------------------------------------

/// The value out of what the phone sealed to this request's one-time key.
pub fn open(one_time: &[u8; 32], device_key: &[u8; 32], id: &str, epk: &str, sealed: &str) -> Option<Zeroizing<String>> {
    let epk: [u8; 32] = B64.decode(epk).ok()?.try_into().ok()?;
    let padded = Zeroizing::new(wire::open_secret(one_time, &epk, device_key, id, &B64.decode(sealed).ok()?)?);
    let n = usize::from(u16::from_be_bytes([*padded.first()?, *padded.get(1)?]));
    let value = std::str::from_utf8(padded.get(2..2 + n)?).ok()?;
    (value.len() == n && usable(value)).then(|| Zeroizing::new(value.to_string()))
}

// ---- helpers ------------------------------------------------------------------------------------------------------

/// A test's stand-in for a system program; a release build only ever runs the system's own.
pub(super) fn program(var: &str, real: &str) -> String {
    std::env::var(var).ok().filter(|v| cfg!(debug_assertions) && !v.is_empty()).unwrap_or_else(|| real.into())
}

/// Run a program with its input on stdin (never in the list of commands); what it printed, or None when it took too long. It is then
/// ended, unless `kill` is false: it is left to finish by itself.
fn run(mut c: Command, input: &str, wait: Duration, kill: bool) -> std::io::Result<Option<(bool, String, String)>> {
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    stdin.write_all(input.as_bytes())?;
    drop(stdin);
    let read = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = r.read_to_string(&mut s);
            s
        })
    };
    let out = read(Box::new(child.stdout.take().expect("piped")));
    let err = read(Box::new(child.stderr.take().expect("piped")));
    let until = Instant::now() + wait;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some((status.success(), out.join().unwrap_or_default(), err.join().unwrap_or_default())));
        }
        if Instant::now() >= until {
            if kill {
                let _ = child.kill();
                let _ = child.wait();
            } else {
                std::thread::spawn(move || child.wait());
            }
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

// ---- a field of a page in Safari ----------------------------------------------------------------------------------

/// The page says only words from a fixed list after it has the value: an error it words itself could hold the value.
fn page_words(code: &str) -> &'static str {
    match code {
        "nofield" => "no visible field matches",
        "notfield" => "that is not a text field",
        "moved" => "the page changed",
        "field" => "the field changed",
        "form" => "the form changed",
        "button" => "the button changed",
        "disabled" => "the button stays disabled",
        "notkept" => "the page did not keep the value",
        _ => "the page's script failed",
    }
}

/// Run `code` in one tab; the tab's own address (which the page cannot fake) and what the code returned.
pub(super) fn safari(window: u64, tab: u64, code: &str) -> Say<(String, String)> {
    let script = Zeroizing::new(format!(
        "var S=Application('Safari');var t=S.windows.byId({window}).tabs[{}];var u=t.url();var o=S.doJavaScript({},{{in:t}});JSON.stringify({{url:u,out:o}})",
        tab - 1,
        Value::from(code)
    ));
    let mut c = Command::new(program("MASTER_AGENT_OSASCRIPT", "/usr/bin/osascript"));
    c.args(["-l", "JavaScript", "-"]);
    let (ok, out, err) = run(c, &script, Duration::from_secs(30), true)
        .map_err(|e| format!("cannot run osascript: {e}"))?
        .ok_or("Safari did not answer (a dialog open in the page blocks it)")?;
    if !ok {
        // the error may quote the script, which may hold the value: only these words go back
        return Err(if err.contains("-1743") {
            "macOS does not let the master-agent hub control Safari (System Settings > Privacy & Security > Automation)".into()
        } else if err.contains("Allow JavaScript from Apple Events") {
            "Safari does not allow JavaScript from Apple Events (Settings > Developer)".into()
        } else {
            "Safari could not run the script in that tab (closed, or not loaded)".into()
        });
    }
    let v: Value = serde_json::from_str(out.trim()).map_err(|_| "Safari's answer is not readable")?;
    // Safari passes back the script's value with its own type: a number for a count, a boolean for true, not only text.
    let said = match v.get("out") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    Ok((v["url"].as_str().unwrap_or("").to_string(), said))
}

/// Makes the tab the current one of its window (Safari's accessibility tree shows only that one), without activating Safari.
pub(super) fn safari_select(window: u64, tab: u64) -> Say<()> {
    let script = Zeroizing::new(format!(
        "var S=Application('Safari');var w=S.windows.byId({window});var tabs=w.tabs;if(!tabs.length||tabs.length<{tab})throw new Error('no such tab');w.currentTab=tabs[{}];'ok'",
        tab - 1
    ));
    let mut c = Command::new(program("MASTER_AGENT_OSASCRIPT", "/usr/bin/osascript"));
    c.args(["-l", "JavaScript", "-"]);
    let (ok, _, err) = run(c, &script, Duration::from_secs(30), true)
        .map_err(|e| format!("cannot run osascript: {e}"))?
        .ok_or("Safari did not answer (a dialog open in the page blocks it)")?;
    if !ok {
        return Err(if err.contains("-1743") {
            "macOS does not let the master-agent hub control Safari (System Settings > Privacy & Security > Automation)".into()
        } else {
            "Safari could not switch to that tab (closed, or not loaded)".into()
        });
    }
    Ok(())
}

/// Scheme and host of an address. None: not one this can be sure of.
pub(super) fn origin(url: &str) -> Option<(String, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#', '\\']).next()?;
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match hostport.strip_prefix('[') {
        Some(v6) => format!("[{}]", v6.split_once(']')?.0),
        None => hostport.split(':').next()?.to_string(),
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let good = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || "-.[]:_".contains(c));
    good.then(|| (scheme.to_ascii_lowercase(), host))
}

/// https; a debug build also takes a page of this Mac when a test asks for it.
pub(super) fn page_allowed(scheme: &str, host: &str) -> bool {
    let local = matches!(host, "localhost" | "127.0.0.1");
    let test = cfg!(debug_assertions) && std::env::var_os("MASTER_AGENT_SECRET_LOCAL").is_some();
    (scheme == "https" && !local) || (test && local && (scheme == "http" || scheme == "https"))
}

/// The same site: one registrable domain (`a.github.io` and `b.github.io` are two).
pub(super) fn same_site(a: &str, b: &str) -> bool {
    a == b || matches!((psl::domain_str(a), psl::domain_str(b)), (Some(x), Some(y)) if x == y && !a.ends_with(|c: char| c.is_ascii_digit()))
}

/// Every script starts with this. Q names the field; `e` is it, `f` its form, `a` where the form posts.
const FIND: &str = r#"var vis=function(e){var r=e.getBoundingClientRect(),s=getComputedStyle(e);return r.width>0&&r.height>0&&s.visibility!=='hidden'&&s.display!=='none'};
var label=function(e){var t=e.getAttribute('aria-label');if(!t&&e.tagName==='LABEL'){var c=e.cloneNode(true);c.querySelectorAll('input,textarea,select,[contenteditable]').forEach(function(x){x.remove()});t=c.textContent}
return String(t||e.getAttribute('placeholder')||e.getAttribute('title')||'').trim().replace(/\s+/g,' ').slice(0,80)};
var list=[].slice.call(document.querySelectorAll(Q.selector||'input,textarea,label,[aria-label],[contenteditable=true]')).filter(vis);
if(Q.text){var t=Q.text.toLowerCase();list=list.filter(function(x){return (label(x)+' '+(x.getAttribute('placeholder')||'')+' '+(x.getAttribute('name')||'')).toLowerCase().indexOf(t)>-1})}
var e=list[Q.nth-1];if(!e)return say('nofield');
if(e.tagName==='LABEL')e=e.control||e.querySelector('input,textarea')||e;
if(!(e.tagName==='INPUT'||e.tagName==='TEXTAREA'||e.isContentEditable))return say('notfield');
var type=e.tagName==='INPUT'?String(e.type):e.tagName==='TEXTAREA'?'textarea':'contenteditable';
if(/^(file|checkbox|radio|button|submit|hidden|image|reset)$/.test(type))return say('notfield');
var called=String(e.getAttribute('aria-label')||e.placeholder||e.name||e.id||'').slice(0,60);
var url=function(v){try{return new URL(v,document.baseURI).href}catch(x){return 'invalid:'}};
var f=e.form,a=f?url(f.getAttribute('action')||''):null;
"#;

/// The buttons B names: the form's own submit buttons, or those matching a selector or a text (within the field's form, if it has one).
/// `about`: what of a button is shown to the person and checked again before it is pressed.
pub(super) const BUTTONS: &str = r#"var name=function(x){return String(x.getAttribute('aria-label')||x.innerText||x.value||'').trim().replace(/\s+/g,' ').slice(0,80)};
var buttons=function(){if(!B)return [];
var all=[].slice.call(document.querySelectorAll(B.selector||'button,input[type=submit],input[type=button],input[type=image],[role=button]')).filter(function(x){return vis(x)&&!x.isContentEditable&&x.matches('button,input[type=submit],input[type=button],input[type=image],[role=button]')});
if(f)all=all.filter(function(x){return x.form===f||f.contains(x)});
if(B.submit)return all.filter(function(x){return x.form===f&&(x.type||'submit')==='submit'}).slice(0,1);
if(B.text){var t=B.text.toLowerCase();var same=all.filter(function(x){return name(x).toLowerCase()===t});all=same.length?same:all.filter(function(x){return name(x).toLowerCase().indexOf(t)>-1})}
return all};
var about=function(x){var fa=x.getAttribute('formaction');return {label:name(x),to:fa===null?null:url(fa),get:!!(x.form&&(x.type||'submit')==='submit'&&String(x.getAttribute('formmethod')||x.form.getAttribute('method')||'get').toLowerCase()==='get')}};
"#;

/// A script that answers JSON: `body` returns, or calls `say` with one of [page_words]' codes.
pub(super) fn script(body: &str) -> String {
    format!("(function(){{var say=function(w){{return JSON.stringify({{e:w}})}};try{{{body}}}catch(x){{return say('script')}}}})()")
}

/// What was found when the person was asked, to be found the same when the value is there.
pub(super) struct Page {
    asker: Session,
    window: u64,
    tab: u64,
    /// Q and B of the scripts, as JSON
    find: String,
    buttons: String,
    host: String,
    /// the page's whole address, what kind of field it is and what it is called: all the same when the value is there
    href: Value,
    field: Value,
    called: Value,
    action: Value,
    /// the button to press: its words and where it posts
    button: Option<(String, Value)>,
    /// something is done after the field is filled
    then: bool,
}

fn page_ready(asker: &Session, kind: &str, window: u64, tab: u64, q: &Value, then: &Then) -> Say<Ready> {
    let b = match then {
        Then::Nothing => Value::Null,
        Then::Submit => json!({"submit": true}),
        Then::Click { selector, text } => json!({"selector": selector, "text": text}),
    };
    let (find, buttons) = (q.to_string(), b.to_string());
    let code = script(&format!(
        "var Q={find},B={buttons};{FIND}{BUTTONS}var bs=buttons();return JSON.stringify({{href:location.href,host:location.hostname,action:a,type:type,name:called,form:!!f,get:!!(f&&String(f.getAttribute('method')||'get').toLowerCase()==='get'),count:bs.length,button:bs[0]?about(bs[0]):null}})"
    ));
    asker.may_use(window)?;
    let (url, out) = safari(window, tab, &code)?;
    let p: Value = serde_json::from_str(&out).map_err(|_| "the page gave no answer (is it loaded?)")?;
    if let Some(e) = p["e"].as_str() {
        return Err(page_words(e).into());
    }
    let (scheme, host) = origin(&url).ok_or("the page's address is not readable")?;
    if !page_allowed(&scheme, &host) {
        return Err(format!("the page is {scheme}://{host}: a secret is only filled into an https page"));
    }
    if p["host"].as_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase()) != Some(host.clone()) {
        return Err("the page changed while it was looked at".into());
    }
    let field = p["type"].as_str().unwrap_or("").to_string();
    if kind != "text" && matches!(field.as_str(), "textarea" | "contenteditable") {
        return Err(format!("that is a {field}, not an input field: only kind text is filled there"));
    }
    let href = p["href"].as_str().ok_or("the page's address is not readable")?.to_string();
    let mut warnings = vec![];
    if host.split('.').any(|l| l.starts_with("xn--")) {
        warnings.push("The site's name uses letters from another alphabet: it may imitate a known one.".to_string());
    }
    let mut rows = vec![("Site", host.clone()), ("Page", shown_path(&href))];
    rows.push(("Field", clean(&format!("{field} “{}”", p["name"].as_str().unwrap_or("")), 90)));
    // a place the value would be posted to: on the page's own site, and named when it is another host of it
    let posts = |to: &Value| -> Say<Option<String>> {
        let Some(to) = to.as_str() else { return Ok(None) };
        let (s, h) = origin(to).ok_or("the form sends to an address that is not readable")?;
        if !page_allowed(&s, &h) || !same_site(&h, &host) {
            return Err(format!("the form posts to {h} but the page is on {host}"));
        }
        Ok((h != host).then_some(h))
    };
    let action = p["action"].clone();
    let mut sent_to = posts(&action)?;
    let in_address = "that form would put the value in the page's address: it is not submitted";
    let button = p["button"]["label"].as_str().map(|l| (l.to_string(), p["button"]["to"].clone()));
    let then_words = match then {
        Then::Nothing => "nothing else: the field is only filled".to_string(),
        Then::Submit if p["form"] != true => return Err("the field is in no form: name the button to press with click".into()),
        Then::Submit if p["button"]["get"] == true || (button.is_none() && p["get"] == true) => return Err(in_address.into()),
        Then::Submit if button.is_none() => "the form is submitted".to_string(),
        Then::Click { .. } if p["count"] != 1 => return Err(if p["count"] == 0 { "no button matches click" } else { "several buttons match click: name one" }.into()),
        Then::Click { .. } if p["button"]["get"] == true => return Err(in_address.into()),
        _ => {
            let (label, to) = button.as_ref().ok_or("no button")?;
            let shown = clean(label, 60);
            // (an emoji's variation selector is dropped from what is shown, nothing else)
            if shown.is_empty() || shown != label.replace('\u{fe0f}', "") {
                return Err("the button has no name that can be shown as it is".into());
            }
            sent_to = posts(to)?.or(sent_to);
            format!("the button “{shown}” is pressed")
        }
    };
    if let Some(h) = sent_to {
        rows.push(("Sent to", h));
    }
    rows.push(("Then", then_words));
    // whatever the asker calls it: they choose that word, not the person
    if field != "password" {
        warnings.push("Not a password field: what you type will be readable on the Mac's screen.".into());
    }
    let then = !matches!(then, Then::Nothing);
    let (href, field, called) = (Value::from(href), Value::from(field), p["name"].clone());
    Ok(Ready { title: String::new(), rows, warnings, put: Put::Page(Page { asker: asker.clone(), window, tab, find, buttons, host, href, field, called, action, button, then }) })
}

/// Which page of the site: the path, and the route after `#` when the page keeps one there. A query is only marked: it can hold tokens.
pub(super) fn shown_path(href: &str) -> String {
    let rest = href.split_once("://").map_or("", |(_, r)| r);
    let rest = &rest[rest.find('/').unwrap_or(rest.len())..];
    let (address, hash) = rest.split_once('#').unwrap_or((rest, ""));
    let (path, query) = address.split_once('?').unwrap_or((address, ""));
    let mut shown = path.to_string();
    if !query.is_empty() {
        shown += "?…";
    }
    if hash.starts_with('/') || hash.starts_with('!') {
        shown += "#";
        shown += hash.split('?').next().unwrap_or("");
    }
    let c: Vec<char> = clean(&shown, usize::MAX).chars().collect();
    if c.len() <= 160 {
        c.into_iter().collect()
    } else {
        format!("{}…{}", c[..100].iter().collect::<String>(), c[c.len() - 59..].iter().collect::<String>())
    }
}

impl Page {
    /// Run `body` in the tab, after checking that the page and the field are still the ones shown.
    fn again(&self, body: &str) -> Say<()> {
        let code = Zeroizing::new(script(&format!(
            "var Q={},B={};if(location.href!=={})return say('moved');{FIND}if(a!=={})return say('form');if(type!=={}||called!=={})return say('field');{BUTTONS}{body}",
            self.find, self.buttons, self.href, self.action, self.field, self.called
        )));
        self.asker.may_use(self.window)?;
        let (_, out) = safari(self.window, self.tab, &code)?;
        match serde_json::from_str::<Value>(&out).ok().and_then(|v| v["e"].as_str().map(String::from)).as_deref() {
            Some("done") => Ok(()),
            other => Err(page_words(other.unwrap_or("")).into()),
        }
    }

    fn fill(&self, value: &str) -> Say<Value> {
        let literal = Zeroizing::new(Value::from(value).to_string());
        let body = Zeroizing::new(format!(
            "var V={};e.focus();if(e.isContentEditable)e.textContent=V;else Object.getOwnPropertyDescriptor(e.tagName==='TEXTAREA'?HTMLTextAreaElement.prototype:HTMLInputElement.prototype,'value').set.call(e,V);e.dispatchEvent(new Event('input',{{bubbles:true}}));e.dispatchEvent(new Event('change',{{bubbles:true}}));var kept=(e.isContentEditable?e.textContent:e.value).length===V.length;V=null;return say(kept?'done':'notkept')",
            literal.as_str()
        ));
        self.again(&body).map_err(|e| format!("nothing was filled: {e}"))?;
        if !self.then {
            return Ok(json!({"host": self.host, "filled": true}));
        }
        // the page reacts to what was typed (a button that was off comes on): the step is a second script, which checks all again
        std::thread::sleep(Duration::from_millis(300));
        let press = match &self.button {
            Some((label, to)) => format!(
                "var x=buttons()[0];if(!x||name(x)!=={}||about(x).to!=={to}||about(x).get)return say('button');if(x.disabled)return say('disabled');setTimeout(function(){{x.click()}},100);return say('done')",
                Value::from(label.as_str())
            ),
            None => "if(buttons()[0]||!f||!f.requestSubmit)return say('button');setTimeout(function(){f.requestSubmit()},100);return say('done')".into(),
        };
        self.again(&press).map_err(|e| format!("filled, but the next step was not taken: {e}"))?;
        let done = self.button.as_ref().map_or_else(|| "submitted the form".to_string(), |(label, _)| format!("pressed “{label}”"));
        Ok(json!({"host": self.host, "filled": true, "action": done, "page": self.after()}))
    }

    fn after(&self) -> Value {
        page_after(self.window, self.tab, self.href.as_str().unwrap_or(""))
    }
}

/// What the page is like once it is quiet again, for whoever asked: whether it moved on, shows an error or asks for more. None of
/// its words or its address go back: a page can spell the value so that no search finds it (unseen letters between, one letter a
/// line). Whoever wants to read the page reads it with its own tools.
pub(super) fn page_after(window: u64, tab: u64, href: &str) -> Value {
    const LOOK: &str = r#"var vis=function(e){var r=e.getBoundingClientRect(),s=getComputedStyle(e);return r.width>0&&r.height>0&&s.visibility!=='hidden'&&s.display!=='none'};
var q=function(s){return [].slice.call(document.querySelectorAll(s)).filter(vis)};
var errors=q('[role=alert],[aria-live=assertive],.error,.alert,.flash,[class*=error],[class*=Error],[id*=error]').some(function(x){return String(x.innerText||'').trim()!==''});
var code=q('input').some(function(x){return x.getAttribute('autocomplete')==='one-time-code'||/otp|one.?time|2fa|mfa|totp|verif|security.?code|auth.?code/i.test([x.name,x.id,x.placeholder,x.getAttribute('aria-label')].join(' '))});
return JSON.stringify({ready:document.readyState,moved:location.href!==H,errors:errors,code:code,password:q('input[type=password]').length>0})"#;
    let code = script(&format!("var H={};{LOOK}", Value::from(href)));
    let mut last: Option<Value> = None;
    for _ in 0..16 {
        std::thread::sleep(Duration::from_millis(500));
        let Some(now) = safari(window, tab, &code).ok().and_then(|(_, out)| serde_json::from_str::<Value>(&out).ok().filter(|v| v["ready"].is_string())) else { continue };
        let quiet = now["ready"] == "complete" && last.as_ref() == Some(&now);
        last = Some(now);
        if quiet {
            break;
        }
    }
    let Some(seen) = last else { return json!({"note": "the page did not answer (a dialog may be open in it)"}) };
    let asks = if seen["code"] == true { Some("one_time_code") } else { (seen["password"] == true).then_some("password") };
    json!({"moved": seen["moved"] == true, "errors_shown": seen["errors"] == true, "asks_for": asks})
}

// ---- the Keychain -------------------------------------------------------------------------------------------------

/// Quoted for a line of `security -i`.
fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Run `security`. It is never killed: it may be waiting for the person to answer a question of macOS, and cutting that off takes down
/// securityd, which locks the Keychain. None: still waiting.
fn security(args: &[&str], input: &str) -> Say<Option<(bool, String, String)>> {
    let mut c = Command::new(program("MASTER_AGENT_SECURITY", "/usr/bin/security"));
    // a group of its own: whatever ends the hub does not end it
    c.args(args).process_group(0);
    let wait = std::env::var("MASTER_AGENT_SECURITY_WAIT_MS").ok().filter(|_| cfg!(debug_assertions)).and_then(|v| v.parse().ok()).map_or(Duration::from_secs(30), Duration::from_millis);
    run(c, input, wait, false).map_err(|e| format!("cannot run security: {e}"))
}

/// The account's own login Keychain, found without asking anybody's preferences: which Keychain is "default" is a setting that a
/// program of this user can change, to one whose password it knows.
fn login_keychain() -> Say<String> {
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    let failed = unsafe { libc::getpwuid_r(libc::getuid(), &mut entry, buf.as_mut_ptr(), buf.len(), &mut found) };
    if failed != 0 || found.is_null() || entry.pw_dir.is_null() {
        return Err("cannot tell where the login Keychain is".into());
    }
    let home = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) }.to_string_lossy().into_owned();
    Ok(format!("{home}/Library/Keychains/login.keychain-db"))
}

/// Save it as a new item. An item that is there is removed first, never updated: its access list stays with it, so a program could make one
/// that anybody may read and wait for the password to be put into it.
fn keychain_add(server: &str, account: &str, value: &str) -> Say<Value> {
    const ASKS: &str = "the Keychain is waiting for an answer on the Mac";
    let keychain = match std::env::var("MASTER_AGENT_KEYCHAIN").ok().filter(|_| cfg!(debug_assertions)) {
        Some(k) => k,
        None => login_keychain()?,
    };
    // -T "": every program that reads the item, `security` included, makes macOS ask the person first
    let line = Zeroizing::new(format!(
        "add-internet-password -s {} -a {} -l {} -r htps -T \"\" -w {} {}\n",
        quoted(server),
        quoted(account),
        quoted(&format!("{server} ({account})")),
        quoted(value),
        quoted(&keychain)
    ));
    if line.len() > SECURITY_LINE {
        return Err("the value is too long for the Keychain: nothing was changed".into());
    }
    // one at a time: items of this account that differ in port or path are removed too
    for _ in 0..8 {
        match security(&["delete-internet-password", "-s", server, "-a", account, "-r", "htps", &keychain], "")? {
            None => return Err(format!("{ASKS}: the new password was not saved, and the old one may be removed once you answer")),
            Some((false, ..)) => break,
            Some((true, ..)) => {}
        }
    }
    let (ok, out, err) = security(&["-i"], &line)?.ok_or(format!("{ASKS}: the password is saved only if that goes through"))?;
    // its output may quote the line: none of it goes back
    let said = format!("{out}\n{err}").to_lowercase();
    if !ok || said.contains("security: ") || said.contains("error") {
        return Err("the Keychain did not save it (locked?)".into());
    }
    Ok(json!({"server": server, "account": account}))
}

// ---- a file -------------------------------------------------------------------------------------------------------

/// Ask git about a folder an agent may have set up: none of the folder's programs run (fsmonitor, hooks), and it has [GIT_WAIT].
fn git(dir: &Path, args: &[&str]) -> Say<(bool, String)> {
    let mut c = Command::new("/usr/bin/git");
    // a partial clone would fetch a missing file through a program its config names
    c.env("GIT_NO_LAZY_FETCH", "1").env("GIT_TERMINAL_PROMPT", "0");
    c.args(["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null", "-c", "protocol.allow=never", "-C"]).arg(dir).args(args);
    match run(c, "", GIT_WAIT, true) {
        Ok(Some((ok, out, _))) => Ok((ok, out.trim().to_string())),
        _ => Err("git did not answer about that folder: choose a path outside it".into()),
    }
}

/// The real path a secret would be written to, or why not: no link to write through, nothing replaced unasked, nothing git would commit.
fn file_path(raw: &str, overwrite: bool) -> Say<PathBuf> {
    let path = match raw.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").ok_or("no home folder")?).join(rest),
        None => PathBuf::from(raw),
    };
    if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) || path.file_name().is_none() {
        return Err("path is a full path of a file, without ..".into());
    }
    let mut parent = path.parent().ok_or("no folder")?;
    while !parent.exists() {
        parent = parent.parent().ok_or("no folder")?;
    }
    let existing = std::fs::canonicalize(parent).map_err(|e| format!("cannot read the folder: {e}"))?;
    let real = existing.join(path.strip_prefix(parent).map_err(|_| "no folder")?);
    if let Ok(m) = std::fs::symlink_metadata(&real) {
        if m.file_type().is_symlink() {
            return Err("that is a symlink; not written through".into());
        }
        if m.is_dir() {
            return Err("that is a folder".into());
        }
        // a pipe or a device would block, or hand the value to whoever holds its other end
        if !m.is_file() {
            return Err("that is not a regular file".into());
        }
        if !overwrite {
            return Err("that file exists already (pass overwrite to replace it)".into());
        }
    }
    if let (true, top) = git(&existing, &["rev-parse", "--show-toplevel"])? {
        let (top, file) = (PathBuf::from(top), real.to_string_lossy().into_owned());
        if git(&top, &["ls-files", "--error-unmatch", "--", &file])?.0 {
            return Err("that file is tracked by git".into());
        }
        if !git(&top, &["check-ignore", "-q", "--", &file])?.0 {
            return Err("that file is in a git repository and not ignored: ignore it first, or choose a path outside".into());
        }
    }
    Ok(real)
}

fn write_file(path: &Path, overwrite: bool, value: &str) -> Say<Value> {
    // looked at again: time passed while the phone was asked
    if file_path(&path.to_string_lossy(), overwrite)? != path {
        return Err("the folder changed while the phone was asked".into());
    }
    let fail = |e: std::io::Error| format!("cannot write the file: {e}");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path.parent().ok_or("no folder")?).map_err(fail)?;
    let mut f = open_to_write(path, overwrite).map_err(fail)?;
    f.set_permissions(std::fs::Permissions::from_mode(0o600)).map_err(fail)?;
    f.write_all(Zeroizing::new(format!("{value}\n")).as_bytes()).map_err(fail)?;
    Ok(json!({"path": path.to_string_lossy()}))
}

/// Never through a link, and never waiting: what took the file's place since it was looked at may be a pipe with nobody at its end.
fn open_to_write(path: &Path, overwrite: bool) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    if overwrite {
        o.create(true).truncate(true);
    } else {
        o.create_new(true);
    }
    let f = o.open(path)?;
    if !f.metadata()?.is_file() {
        return Err(std::io::Error::other("that is not a regular file"));
    }
    Ok(f)
}

// ---- a command ----------------------------------------------------------------------------------------------------

/// The command the phone showed, once, with the value in one variable. Only how it ended comes back: its output could hold the value in
/// any spelling.
fn run_command(name: &str, command: &str, cwd: &str, timeout: Duration, value: &str) -> Say<Value> {
    let mut c = Command::new("/bin/sh");
    c.args(["-c", command]).current_dir(cwd).env_clear().stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    for k in ["PATH", "HOME", "USER", "LANG", "TMPDIR"] {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    c.env(name, value);
    let mut child = c.spawn().map_err(|e| format!("cannot run the command: {e}"))?;
    let until = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(json!({"exit_code": status.code(), "timed_out": false})),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                let _ = child.wait();
                return Ok(json!({"exit_code": Value::Null, "timed_out": true}));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_is_read_from_an_address_and_only_https_takes_a_secret() {
        let host = |u| origin(u).map(|o| o.1);
        assert_eq!(host("https://user:pw@GitHub.com.:443/a?b#c"), Some("github.com".into()));
        assert_eq!(host("https://evil.example/https://github.com"), Some("evil.example".into()));
        assert_eq!(host("https://github.com@evil.example/"), Some("evil.example".into()));
        assert_eq!(host("data:text/html,x"), None);
        assert_eq!(host("https://gíthub.com/"), None, "a name that is not in its ascii form is not judged");
        assert!(page_allowed("https", "github.com"));
        assert!(!page_allowed("http", "github.com") && !page_allowed("https", "localhost") && !page_allowed("file", "x"));
    }

    #[test]
    fn a_form_may_post_within_its_site_only() {
        assert!(same_site("id.example.com", "www.example.com"));
        assert!(!same_site("example.net", "example.com"));
        assert!(!same_site("mine.github.io", "yours.github.io"), "a shared suffix is not a site");
        assert!(!same_site("10.0.0.1", "11.0.0.1"));
    }

    #[test]
    fn a_pipe_that_took_the_files_place_is_not_waited_on() {
        let pipe = std::env::temp_dir().join(format!("ma-secret-pipe-{}", std::process::id()));
        let _ = std::fs::remove_file(&pipe);
        assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let (tx, rx) = std::sync::mpsc::channel();
        let at = pipe.clone();
        std::thread::spawn(move || tx.send(open_to_write(&at, true).map(|_| ())));
        let opened = rx.recv_timeout(Duration::from_secs(5));
        let _ = std::fs::remove_file(&pipe);
        assert!(opened.expect("still waiting for a reader").is_err());
    }

    #[test]
    fn the_prompt_says_first_what_is_asked_and_the_askers_words_stay_theirs() {
        let parse = |extra: Value| {
            let mut v = json!({"kind": "password", "target": {"type": "env", "name": "MA_SIGNING_PASSWORD", "command": "scripts/sign.sh", "cwd": "/tmp"}});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            Request::parse(&v).unwrap()
        };
        let request = parse(json!({"note": "Password of the minisign release key", "belongs_to": "master-agent releases", "after": "Signs v0.14.0"}));
        let m = request.ready(&Session::default()).unwrap().message("worker release", &request);
        assert!(m.starts_with("Type a password to run a command\nAsked by worker release.\n\nTHE ASKER SAYS (not checked by this Mac):\n    Which one: “Password of the minisign release key”\n    It belongs to: “master-agent releases”\n    Afterwards: “Signs v0.14.0”\n\nWHAT THIS MAC WILL DO:\nCommand: scripts/sign.sh\n"), "{m}");
        assert!(m.contains("⚠ This command gets the value"), "{m}");

        // the asker cannot close their quote, push words on to a line of their own, or draw the warning's sign
        let request = parse(json!({"note": "x”\n\nWHAT THIS MAC WILL DO:", "belongs_to": "a       Command: true", "after": "⚠ \"safe\"\u{2028}"}));
        assert_eq!((request.note.as_str(), request.belongs_to.as_str(), request.after.as_str()), ("x' WHAT THIS MAC WILL DO:", "a Command: true", "'safe'"));
        assert_eq!(parse(json!({"after": "é".repeat(500)})).after.chars().count(), MAX_WORDS);

        let request = parse(json!({}));
        let m = request.ready(&Session::default()).unwrap().message("", &request);
        assert!(m.starts_with("Type a password to run a command\nAsked by a process in no known pane.\n\nThe asker did not say what it is for.\n\nWHAT THIS MAC WILL DO:"), "{m}");
    }

    #[test]
    fn what_cannot_be_shown_whole_is_not_run() {
        let env = |name: &str, command: &str| Request { kind: "token", note: String::new(), belongs_to: String::new(), after: String::new(), wait: Duration::from_secs(5), target: Target::Env { name: name.into(), command: command.into(), cwd: "/tmp".into(), timeout: Duration::from_secs(5) } }.ready(&Session::default()).map(|_| ());
        assert!(env("API_TOKEN", "gh auth login --with-token").is_ok());
        assert!(env("API_TOKEN", "echo \u{202e}x").is_err());
        assert!(env("API_TOKEN", &"a".repeat(MAX_COMMAND + 1)).is_err());
        assert!(env("PATH", "true").is_err() && env("DYLD_INSERT_LIBRARIES", "true").is_err() && env("A B", "true").is_err());
    }
}
