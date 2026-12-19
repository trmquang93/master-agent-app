//! The window's view of the server: ma-ui's trait over the real thing.
use super::{Mode, Remote};
use ma_ui::remote::{RemoteCtl, RemoteDevice, RemotePairing, RemoteStatus};

fn mode(control: bool) -> Mode {
    if control {
        Mode::Control
    } else {
        Mode::View
    }
}

impl RemoteCtl for Remote {
    fn status(&self) -> RemoteStatus {
        let s = Remote::status(self);
        let ifaces = self.interfaces();
        let hint = match super::resolve_addr(self.want_addr()) {
            Ok(a) => Ok(ifaces.iter().find(|i| std::net::IpAddr::V4(i.ip) == a.ip()).map_or(a.ip().to_string(), |i| format!("{} ({})", i.ip, i.name))),
            Err(e) => Err(e),
        };
        let now = super::unix_ms();
        RemoteStatus {
            on: s.on,
            addr: s.addr.map(|a| a.to_string()),
            hint,
            others: ifaces.iter().skip(1).map(|i| format!("{} ({})", i.ip, i.name)).collect(),
            devices: s.devices.iter().map(|d| RemoteDevice { id: d.id, label: d.label.clone(), control: d.mode == Mode::Control, connected: d.connected, seen_ago_ms: now.saturating_sub(d.last_seen_ms) }).collect(),
            qr: s.pairing.map(|(m, left)| (left, m == Mode::Control)),
            error: s.error,
        }
    }
    fn pairing(&self) -> Option<RemotePairing> {
        Remote::pairing(self).map(|p| RemotePairing { url: p.url, modules: p.modules, control: p.mode == Mode::Control, expires_in_s: p.expires_in_s })
    }
    fn start(&self, control: bool) -> Result<(), String> {
        Remote::start(self, mode(control))
    }
    fn stop(&self) {
        Remote::stop(self)
    }
    fn repair(&self, control: bool) {
        Remote::repair(self, mode(control));
    }
    fn revoke(&self, device: u32) {
        Remote::revoke(self, device);
    }
    fn revoke_all(&self) {
        Remote::revoke_all(self)
    }
    fn set_control(&self, device: u32, control: bool) {
        Remote::set_mode(self, device, mode(control));
    }
}
