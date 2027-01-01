//! A secret the Mac asks for, against a real hub: the sheet comes up behind Face ID, and what is typed reaches the page the hub names.
//!
//! `MA_HUB_BIN=../target/debug/master-agent cargo test --test secret` (a debug build: it takes a stand-in for Safari); without it the
//! test says so and passes.
mod common;
use common::{start, App};
use ma_mobile::Net;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

struct Hub {
    child: Child,
    bin: PathBuf,
    dir: PathBuf,
}

impl Hub {
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.bin);
        c.args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.dir)
            .env("MASTER_AGENT_DIR", self.dir.join("s"))
            .env("MASTER_AGENT_HUB_DIR", self.dir.join("hub"))
            .env("MASTER_AGENT_HUB_LISTEN", "127.0.0.1:0")
            .env("MASTER_AGENT_RELAY", "")
            .env("MASTER_AGENT_NO_UPDATE", "1")
            .env("MASTER_AGENT_HUB_WAIT", "600")
            .env("MASTER_AGENT_OSASCRIPT", self.dir.join("osascript"));
        c
    }

    fn ask(&self) -> BufReader<UnixStream> {
        let s = UnixStream::connect(self.dir.join("s/hub.sock")).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(20))).unwrap();
        writeln!(&s, "{}", serde_json::json!({"t": "secret", "kind": "password", "note": "Password of the shop account", "belongs_to": "example.com, me@example.com", "after": "Signs in and reads the orders", "target": {"type": "page", "window": 1, "tab": 1, "selector": "#p"}})).unwrap();
        BufReader::new(s)
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg(self.child.id().to_string()).status();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn answer(mut r: BufReader<UnixStream>) -> serde_json::Value {
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn shown(app: &mut App) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(&app.cmd("plugin secretinput peek")).unwrap()["result"].take()
}

#[test]
fn a_secret_is_typed_behind_face_id_and_reaches_the_page() {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a debug master-agent binary");
        return;
    };
    let dir = PathBuf::from(format!("/tmp/ma-mobile-secret-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("s")).unwrap();
    let got = dir.join("got");
    let script = format!(
        "#!/usr/bin/env python3\nimport json, sys\ncode = sys.stdin.read()\nopen({got:?}, 'a').write(code)\nout = {{'e': 'done'}} if 'var V=' in code else {{'href': 'https://example.com/', 'host': 'example.com', 'action': None, 'type': 'password', 'name': 'Password'}}\nprint(json.dumps({{'url': 'https://example.com/', 'out': json.dumps(out)}}))\n"
    );
    std::fs::write(dir.join("osascript"), script).unwrap();
    std::fs::set_permissions(dir.join("osascript"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut hub = Hub { child: Command::new("true").spawn().unwrap(), bin: std::fs::canonicalize(bin).unwrap(), dir: dir.clone() };
    let _ = hub.child.wait();
    hub.child = hub.command(&["hub", "run"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    for _ in 0..100 {
        if UnixStream::connect(dir.join("s/hub.sock")).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let pair = hub.command(&["hub", "pair", "--show-url"]).output().unwrap();
    let url = String::from_utf8_lossy(&pair.stdout).lines().find(|l| l.starts_with("masteragent://")).expect("no pairing URL").to_string();

    let mut app = start("secret");
    app.cmd(&format!("plugin qr set {}", serde_json::json!({"text": url})));
    app.tap("pair");
    app.until("the Mac is paired", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online));

    // no Face ID, no sheet; and a check refused leaves nothing to type into
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    let asker = hub.ask();
    for _ in 0..20 {
        app.settle();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(shown(&mut app)["shown"].is_null(), "a sheet came up without Face ID");
    drop(asker);

    app.cmd("plugin biometric set {}");
    let asker = hub.ask();
    app.until("the sheet", |a| !shown(a)["shown"].is_null());
    let sheet = shown(&mut app)["shown"].clone();
    assert_eq!(sheet["rows"][0], serde_json::json!(["Site", "example.com"]), "{sheet}");
    // what is asked and why reaches the sheet: the Mac's title, and the asker's three answers
    assert_eq!(
        (&sheet["title"], &sheet["note"], &sheet["belongs_to"], &sheet["after"]),
        (&serde_json::json!("Type a password to fill in on example.com"), &serde_json::json!("Password of the shop account"), &serde_json::json!("example.com, me@example.com"), &serde_json::json!("Signs in and reads the orders")),
        "{sheet}"
    );
    // opening the app tidies delivered notifications: the one about a secret still waited for stays
    let calls: serde_json::Value = serde_json::from_str(&app.cmd("plugin notes calls")).unwrap();
    let last = calls.pointer("/calls").or_else(|| calls.pointer("/result/calls")).and_then(|c| c.as_array()?.last().cloned()).expect("a tidy call");
    let waiting = serde_json::json!(format!(":0:{}", sheet["id"].as_str().unwrap()));
    assert!(last["rules"][0]["keep"].as_array().unwrap().contains(&waiting), "{last}");
    // an answer the Mac cannot take: the sheet comes back, the request is still waiting
    std::thread::sleep(std::time::Duration::from_millis(1100));
    app.cmd("plugin secretinput garble");
    app.until("the sheet again", |a| !shown(a)["shown"].is_null());
    let again = shown(&mut app)["shown"]["left_ms"].as_u64().unwrap();
    assert!(again + 1000 <= sheet["left_ms"].as_u64().unwrap(), "the sheet promises the time it has already lost: {again}");
    app.cmd("plugin secretinput type {\"value\":\"correct horse 9\"}");
    let said = answer(asker);
    assert_eq!(said["status"], "done", "{said}");
    assert!(std::fs::read_to_string(&got).unwrap().contains("correct horse 9"));
    app.until("the phone says so", |a| a.rt.app.toast.as_ref().is_some_and(|t| t.0 == "Done on the Mac."));
}

#[test]
fn a_form_is_answered_on_the_phone_and_reaches_the_page() {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a debug master-agent binary");
        return;
    };
    let dir = PathBuf::from(format!("/tmp/ma-mobile-form-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("s")).unwrap();
    let got = dir.join("got");
    // the Mac's own dialog stays up; Safari reads a form of one field and takes what is filled
    let script = format!(
        "#!/usr/bin/env python3\nimport json, sys, time\ncode = sys.stdin.read()\nif code.startswith('var D='): time.sleep(60); sys.exit(1)\nform = {{'href': 'https://example.com/', 'host': 'example.com', 'iframes': 0, 'action': None, 'form': True, 'get': False, 'count': 0, 'button': None, 'left': {{}}, 'fields': [{{'k': 0, 'ks': [0], 'sigs': ['s'], 'type': 'text', 'label': 'Full name', 'name': 'name', 'options': [], 'value': '', 'required': True, 'secret': False, 'to': None}}]}}\nout = form\nif 'var W=' in code:\n    open({got:?}, 'a').write(code)\n    out = {{'r': ['ok']}}\nprint(json.dumps({{'url': 'https://example.com/', 'out': json.dumps(out)}}))\n"
    );
    std::fs::write(dir.join("osascript"), script).unwrap();
    std::fs::set_permissions(dir.join("osascript"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut hub = Hub { child: Command::new("true").spawn().unwrap(), bin: std::fs::canonicalize(bin).unwrap(), dir: dir.clone() };
    let _ = hub.child.wait();
    hub.child = hub.command(&["hub", "run"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    for _ in 0..100 {
        if UnixStream::connect(dir.join("s/hub.sock")).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let pair = hub.command(&["hub", "pair", "--show-url"]).output().unwrap();
    let url = String::from_utf8_lossy(&pair.stdout).lines().find(|l| l.starts_with("masteragent://")).expect("no pairing URL").to_string();
    let mut app = start("form");
    app.cmd(&format!("plugin qr set {}", serde_json::json!({"text": url})));
    app.tap("pair");
    app.until("the Mac is paired", |a| a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online));

    let s = UnixStream::connect(dir.join("s/hub.sock")).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(40))).unwrap();
    writeln!(&s, "{}", serde_json::json!({"t": "form", "note": "Sign-up form", "belongs_to": "example.com", "after": "Fills it", "window": 1, "tab": 1})).unwrap();
    app.until("the sheet", |a| !shown(a)["shown"].is_null());
    let sheet = shown(&mut app)["shown"].clone();
    assert_eq!((sheet["kind"].as_str(), sheet["fields"][0]["label"].as_str()), (Some("form"), Some("Full name")), "{sheet}");
    app.cmd("plugin secretinput type {\"values\":[\"Nguyen Van Thu\"]}");
    let said = answer(BufReader::new(s));
    assert_eq!((said["status"].as_str(), said["filled"].as_u64()), (Some("done"), Some(1)), "{said}");
    assert!(!said.to_string().contains("Nguyen Van Thu"), "{said}");
    assert!(std::fs::read_to_string(&got).unwrap().contains("Nguyen Van Thu"));
}

#[test]
fn the_pairing_key_given_to_the_sheet_is_not_in_the_hosts_log() {
    use rustcanvas::Plugin;
    let shown = ma_mobile::secret::SecretInput::default().redact("show", &serde_json::json!({"id": "1", "device_key": "c2VjcmV0", "rows": []}));
    assert!(!shown.to_string().contains("c2VjcmV0"), "{shown}");
    assert_eq!(shown["id"], "1");
}
