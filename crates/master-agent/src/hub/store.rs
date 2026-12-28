//! What the hub keeps across restarts: its own settings (`hub.json`) and the paired devices with their keys (`devices.json`), both 0600 in
//! a 0700 folder. The hub is the only writer.
use serde_json::{json, Value};
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::wire::{B64, hex, random};
use crate::remote::Mode;
use base64::Engine as _;

/// A device that was not seen for this long pairs again.
pub const IDLE_MS: u64 = 7 * 24 * 3600 * 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// names this Mac to a device (two Macs may have the same name)
    pub id: String,
    /// the one port, on every address; 0 until the first listen chose one
    pub port: u16,
    /// "lan", "tailscale", "both"; None: not chosen (the LAN, or the tailnet when there is no LAN address)
    pub net: Option<String>,
    /// the seed of this Mac's Ed25519 key, which names its room at the relay
    pub identity: [u8; 32],
    /// remote access was switched on or off by hand; None: never, and a new code offers it
    pub remote: Option<bool>,
    /// the phone app may unlock the screen: off until the person turns it on at the Mac
    pub unlock: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub key: [u8; 32],
    pub label: String,
    pub mode: Mode,
    pub created_ms: u64,
    pub last_seen_ms: u64,
    /// its last connection came over the tailnet
    pub tailnet: bool,
    /// the relay's ticket for its notifications; None: it wants none
    pub push: Option<String>,
    /// its app takes the silent push that removes notifications of questions that are over
    pub clears: bool,
    /// its app words the notification of a master whose turn ended
    pub stops: bool,
    /// it may come through the relay. A device paired before there was one stays without until it is switched on.
    pub remote: bool,
    /// the one relay its app was built with, as it last said ("": none); None: it does not say (an older app, or a browser)
    pub app_relay: Option<String>,
}

impl Device {
    pub fn expired(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.last_seen_ms) > IDLE_MS
    }
}

pub struct Store {
    dir: PathBuf,
}

fn write_private(path: &Path, v: &Value) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(v.to_string().as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// A file that is there but cannot be read is set aside, never overwritten in silence.
fn read(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text)
        .map_err(|e| {
            eprintln!("hub: {} cannot be read ({e}): set aside as .bad", path.display());
            let _ = std::fs::rename(path, path.with_extension("bad"));
        })
        .ok()
}

impl Store {
    pub fn open(dir: &Path) -> std::io::Result<Store> {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        Ok(Store { dir: dir.to_path_buf() })
    }

    pub fn config(&self) -> std::io::Result<Config> {
        let v = read(&self.dir.join("hub.json")).unwrap_or(Value::Null);
        let identity = v["identity"].as_str().and_then(|k| B64.decode(k).ok()).and_then(|k| <[u8; 32]>::try_from(k).ok());
        let c = Config {
            id: v["id"].as_str().map_or_else(|| hex(&random::<8>()), String::from),
            port: v["port"].as_u64().and_then(|p| u16::try_from(p).ok()).unwrap_or(0),
            net: v["net"].as_str().map(String::from),
            identity: identity.unwrap_or_else(random::<32>),
            remote: v["remote"].as_bool(),
            unlock: v["unlock"].as_bool().unwrap_or(false),
        };
        if v.is_null() || identity.is_none() {
            self.save_config(&c)?;
        }
        Ok(c)
    }

    pub fn save_config(&self, c: &Config) -> std::io::Result<()> {
        write_private(&self.dir.join("hub.json"), &json!({"id": c.id, "port": c.port, "net": c.net, "identity": B64.encode(c.identity), "remote": c.remote, "unlock": c.unlock}))
    }

    pub fn devices(&self) -> Vec<Device> {
        devices_in(&self.dir)
    }

    pub fn save_devices(&self, devices: &[Device]) -> std::io::Result<()> {
        let list: Vec<Value> = devices
            .iter()
            .map(|d| json!({"id": d.id, "key": B64.encode(d.key), "label": d.label, "mode": d.mode.name(), "created_ms": d.created_ms, "last_seen_ms": d.last_seen_ms, "tailnet": d.tailnet, "push": d.push, "clears": d.clears, "stops": d.stops, "remote": d.remote, "app_relay": d.app_relay}))
            .collect();
        write_private(&self.dir.join("devices.json"), &json!({"devices": list}))
    }
}

/// Whether any device is paired: one in `devices.json` (app or browser, control or view, connected or not) seen in the last 7 days.
/// Without one, and without a pairing code on offer, no hub runs.
pub fn paired(dir: &Path) -> bool {
    let now = crate::remote::unix_ms();
    devices_in(dir).iter().any(|d| !d.expired(now))
}

/// The paired devices of a hub folder, read only.
pub fn devices_in(dir: &Path) -> Vec<Device> {
    let v = read(&dir.join("devices.json")).unwrap_or(Value::Null);
    v["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            Some(Device {
                id: d["id"].as_str()?.to_string(),
                key: B64.decode(d["key"].as_str()?).ok()?.try_into().ok()?,
                label: d["label"].as_str().unwrap_or("phone").to_string(),
                mode: Mode::parse(d["mode"].as_str()?).ok()?,
                created_ms: d["created_ms"].as_u64().unwrap_or(0),
                last_seen_ms: d["last_seen_ms"].as_u64()?,
                tailnet: d["tailnet"].as_bool().unwrap_or(false),
                push: d["push"].as_str().map(String::from),
                clears: d["clears"].as_bool().unwrap_or(false),
                stops: d["stops"].as_bool().unwrap_or(false),
                remote: d["remote"].as_bool().unwrap_or(false),
                app_relay: d["app_relay"].as_str().map(String::from),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(last_seen_ms: u64) -> Device {
        Device { id: "a1".into(), key: [9; 32], label: "iPhone".into(), mode: Mode::View, created_ms: 1, last_seen_ms, tailnet: true, push: Some("ticket".into()), clears: true, stops: true, remote: true, app_relay: Some(String::new()) }
    }

    #[test]
    fn devices_and_settings_survive_a_restart_in_files_only_the_user_reads() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("hub");
        let s = Store::open(&at).unwrap();
        let mut c = s.config().unwrap();
        assert_eq!(s.config().unwrap(), c, "the id and the key are chosen once");
        assert!(!c.unlock, "unlocking from the phone is off until someone turns it on");
        (c.port, c.net, c.remote, c.unlock) = (7788, Some("both".into()), Some(false), true);
        s.save_config(&c).unwrap();
        s.save_devices(&[device(5)]).unwrap();
        let again = Store::open(&at).unwrap();
        assert_eq!((again.config().unwrap(), again.devices()), (c, vec![device(5)]));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&at), mode(&at.join("devices.json")), mode(&at.join("hub.json"))), (0o700, 0o600, 0o600));
        std::fs::write(at.join("devices.json"), "{half").unwrap();
        assert!(again.devices().is_empty() && at.join("devices.bad").exists(), "a broken file is kept aside");
    }

    #[test]
    fn a_hub_from_before_remote_access_gets_a_key_and_its_devices_stay_off_the_relay() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        std::fs::write(dir.path().join("hub.json"), r#"{"id":"abc","port":7,"net":null}"#).unwrap();
        std::fs::write(dir.path().join("devices.json"), format!(r#"{{"devices":[{{"id":"d","key":"{}","mode":"control","last_seen_ms":1}}]}}"#, B64.encode([3u8; 32]))).unwrap();
        let c = s.config().unwrap();
        assert_eq!((c.id.as_str(), c.remote, s.devices()[0].remote), ("abc", None, false));
        assert_eq!(s.config().unwrap().identity, c.identity, "kept");
    }

    #[test]
    fn a_device_not_seen_for_seven_days_has_expired() {
        let d = device(1000);
        assert!(!d.expired(1000 + IDLE_MS), "to the millisecond");
        assert!(d.expired(1001 + IDLE_MS));
        assert!(!d.expired(0), "a clock set back does not sign anyone out");
    }
}
