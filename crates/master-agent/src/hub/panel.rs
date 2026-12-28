//! A window's view of the hub for its panel (Ctrl-] m): the code, the paired devices, the network. An admin client of `hub.sock`
//! that the window opens only when the panel is asked for; the hub then says every change.
use super::{store, Paths};
use crate::remote;
use ma_ui::remote::{Anywhere, HubCtl, HubDevice, HubPairing, HubStatus, Net, Tail, WebLink};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Instant;

const ENDED: &str = "the hub ended";

#[derive(Default)]
struct State {
    /// a thread is connecting or connected
    running: bool,
    tx: Option<crossbeam_channel::Sender<Value>>,
    /// commands given before the connection was up
    queued: Vec<Value>,
    status: Option<(Value, Instant)>,
    error: Option<String>,
    /// the QRs of the last code (the app's and each browser link's), made once
    qr: (String, Vec<Vec<bool>>, Vec<WebLink>),
}

pub struct Panel {
    paths: Paths,
    st: Arc<Mutex<State>>,
}

impl Panel {
    pub fn new() -> Arc<Panel> {
        Arc::new(Panel { paths: Paths::from_env(), st: Arc::default() })
    }

    fn follow(&self) {
        // a test's window must never reach, or start, the hub the person's own devices are paired with
        if !self.paths.may_link() {
            self.st.lock().unwrap().error = Some("a debug build joins no hub unless MASTER_AGENT_HUB_DIR names one".into());
            return;
        }
        {
            let mut st = self.st.lock().unwrap();
            if std::mem::replace(&mut st.running, true) {
                return;
            }
            st.error = None;
        }
        let (paths, state) = (self.paths.clone(), self.st.clone());
        std::thread::spawn(move || {
            let end = |why: &str| {
                // a hub that ended because nothing is paired is no error: the panel says that none runs
                let why = (why != ENDED || store::paired(&paths.dir)).then(|| why.to_string());
                let mut st = state.lock().unwrap();
                (st.running, st.tx, st.status, st.error) = (false, None, None, why);
                st.queued.clear();
            };
            let Some(s) = super::connect(&paths) else { return end("the hub did not start (see hub.log next to the sockets)") };
            let (Ok(mut w), Ok(r)) = (s.try_clone(), s.try_clone()) else { return end("cannot reach the hub") };
            let (tx, rx) = crossbeam_channel::unbounded::<Value>();
            {
                let mut st = state.lock().unwrap();
                let _ = tx.send(json!({"t": "admin", "cmd": "watch"}));
                for q in st.queued.drain(..) {
                    let _ = tx.send(q);
                }
                st.tx = Some(tx);
            }
            std::thread::spawn(move || {
                while let Ok(v) = rx.recv() {
                    if writeln!(w, "{v}").is_err() {
                        break;
                    }
                }
            });
            for line in BufReader::new(r).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                let mut st = state.lock().unwrap();
                match v["t"].as_str() {
                    Some("status") => st.status = Some((v, Instant::now())),
                    Some("error") => st.error = v["error"].as_str().map(String::from),
                    _ => {}
                }
            }
            end(ENDED)
        });
    }

    /// No hub, and none wanted until somebody asks for a code.
    fn idle(&self) -> bool {
        let st = self.st.lock().unwrap();
        !st.running && st.error.is_none() && self.paths.may_link()
    }

    fn send(&self, mut msg: Value) {
        // only a code starts a hub where none is: Esc (cancel) or a setting must not
        if msg["cmd"] != "pair" && !self.st.lock().unwrap().running && !store::paired(&self.paths.dir) {
            return;
        }
        msg["t"] = "admin".into();
        self.follow();
        let mut st = self.st.lock().unwrap();
        st.error = None;
        match &st.tx {
            Some(tx) => {
                let _ = tx.send(msg);
            }
            None => st.queued.push(msg),
        }
    }
}

impl HubCtl for Panel {
    fn open(&self) {
        // nothing paired and no hub up: the panel says so, and asking for a code starts one
        if !self.paths.may_link() || store::paired(&self.paths.dir) || UnixStream::connect(&self.paths.sock).is_ok() {
            self.follow()
        } else {
            self.st.lock().unwrap().error = None;
        }
    }

    fn status(&self) -> HubStatus {
        if self.idle() {
            return HubStatus { idle: true, ..HubStatus::default() };
        }
        let mut st = self.st.lock().unwrap();
        let error = st.error.clone();
        let Some((v, at)) = st.status.clone() else { return HubStatus { error, ..HubStatus::default() } };
        let pairing = v["pairing"]["url"].as_str().map(|url| {
            if st.qr.0 != url {
                let web = v["pairing"]["web"].as_array().into_iter().flatten().filter_map(|u| u.as_str());
                st.qr = (url.to_string(), remote::qr_modules(url), web.map(|u| WebLink { url: u.to_string(), modules: remote::qr_modules(u) }).collect());
            }
            let left = v["pairing"]["left_s"].as_u64().unwrap_or(0).saturating_sub(at.elapsed().as_secs());
            HubPairing { modules: st.qr.1.clone(), web: st.qr.2.clone(), control: v["pairing"]["mode"] == "control", left_s: left }
        });
        let now = remote::unix_ms();
        let devices = v["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| HubDevice {
                id: d["id"].as_str().unwrap_or("").to_string(),
                label: d["label"].as_str().unwrap_or("phone").to_string(),
                control: d["mode"] == "control",
                connected: d["connected"].as_u64().unwrap_or(0) as usize,
                seen_ago_ms: now.saturating_sub(d["last_seen_ms"].as_u64().unwrap_or(0)),
                tail: match d["tailscale"].as_str() {
                    Some("needs") => Tail::Needs,
                    Some(_) => Tail::Away,
                    None => Tail::No,
                },
                anywhere: d["remote"] == true,
                relay_needed: d["relay_needed"].as_str().map(String::from),
            })
            .collect();
        HubStatus {
            idle: false,
            connected: true,
            anywhere: Anywhere { on: v["remote"]["on"] == true, relay: v["remote"]["relay"] == true, state: v["remote"]["state"].as_str().unwrap_or("off").to_string() },
            net: super::net::parse(v["net"].as_str()).unwrap_or(Net::Lan),
            pairing,
            devices,
            masters: v["masters"].as_u64().unwrap_or(0) as usize,
            error: error.or_else(|| v["error"].as_str().map(String::from)),
        }
    }

    fn pair(&self, control: bool) {
        self.send(json!({"cmd": "pair", "mode": if control { "control" } else { "view" }}))
    }
    fn cancel(&self) {
        self.send(json!({"cmd": "cancel"}))
    }
    fn choose(&self, net: Net) {
        self.send(json!({"cmd": "net", "net": super::net::name(net)}))
    }
    fn revoke(&self, device: &str) {
        self.send(json!({"cmd": "revoke", "device": device}))
    }
    fn revoke_all(&self) {
        self.send(json!({"cmd": "revoke_all"}))
    }
    fn set_anywhere(&self, device: Option<&str>, on: bool) {
        self.send(json!({"cmd": "remote", "device": device, "on": on}))
    }
    fn set_control(&self, device: &str, control: bool) {
        self.send(json!({"cmd": "mode", "device": device, "mode": if control { "control" } else { "view" }}))
    }
}
