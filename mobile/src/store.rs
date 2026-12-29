//! What the app keeps between launches, in one JSON file of its data folder. No secret is in it: the device keys are in the Keychain.
use crate::model::Master;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedMac {
    /// The Mac's id from its `welcome`.
    pub id: String,
    pub name: String,
    pub addrs: Vec<String>,
    /// the relay of notifications
    pub relay: Option<String>,
    /// how to reach the Mac from anywhere; None: remote access is off there
    pub remote: Option<RemoteAt>,
    /// its master-agent is too old to say: there is no way to it from outside
    pub outdated: bool,
    pub mode: String,
    /// This phone's id at that Mac.
    pub device: String,
    /// The last time it was heard, unix ms.
    pub seen: u64,
    /// What it said then, to show while it does not answer.
    pub masters: Vec<Master>,
    /// A password for its screen is in the Keychain (the password itself is never here).
    pub password: bool,
}

/// A Mac's room at a relay.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteAt {
    /// `https://…`
    pub url: String,
    pub room: String,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Look {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub face_id: bool,
    /// how long nothing is done before the check is asked again (`idle::MINUTES`)
    pub idle_minutes: u32,
    pub notify: bool,
    /// off: the notification of this kind arrives without sound or banner
    pub notify_workers: bool,
    pub notify_master: bool,
    pub look: Look,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { face_id: true, idle_minutes: crate::idle::MINUTES[0], notify: false, notify_workers: true, notify_master: true, look: Look::System }
    }
}

/// The master the Open items tab is on. The id changes when its window restarts, the folder does not.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemsPick {
    pub mac: String,
    pub master: String,
    pub path: String,
}

/// A relay's ticket for this phone's device token.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Ticket {
    pub ticket: String,
    pub token: String,
    /// unix ms
    pub at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub macs: Vec<SavedMac>,
    pub settings: Settings,
    pub consent_asked: bool,
    /// `None`: all masters
    pub items_pick: Option<ItemsPick>,
    /// by relay address
    pub tickets: BTreeMap<String, Ticket>,
    /// when the store's rating prompt is due
    pub review: crate::review::Record,
    /// the last thing done in the app since the check was passed; none: it is asked
    pub last_action: Option<crate::idle::At>,
}

pub struct Store {
    path: Option<PathBuf>,
}

impl Store {
    pub fn new(data_dir: &str) -> Store {
        Store { path: (!data_dir.is_empty()).then(|| PathBuf::from(data_dir).join("state.json")) }
    }

    /// No state was ever written here: a new install.
    pub fn fresh(&self) -> bool {
        self.path.as_ref().is_some_and(|p| !p.exists())
    }

    pub fn load(&self) -> State {
        self.path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Written whole, then renamed over the old one.
    pub fn save(&self, state: &State) {
        let Some(path) = &self.path else { return };
        let tmp = path.with_extension("tmp");
        if let Ok(b) = serde_json::to_vec(state) {
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }
}
