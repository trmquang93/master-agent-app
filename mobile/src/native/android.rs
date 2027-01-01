//! Android: the ciphers are the Rust ones (as off the phone), the TLS, the WebSocket and the phone's settings come from the host
//! (android/app, PhoneHost.kt). The password sheet seals here too, so the value goes from the field to the cipher and nowhere else.
use super::{Fetched, Native, WsOpened, WsRead, NATIVE};
use crate::wire::B64;
use base64::Engine as _;
use std::collections::HashMap;
use std::sync::Arc;

#[uniffi::export(callback_interface)]
pub trait Host: Send + Sync {
    /// See `Native`: these are the calls of it that need the phone.
    fn post(&self, url: String, body: String) -> u16;
    fn fetch(&self, url: String, body: String) -> Fetched;
    fn ws_open(&self, url: String, headers: HashMap<String, String>) -> WsOpened;
    fn ws_send(&self, id: u64, text: String) -> bool;
    fn ws_read(&self, id: u64, ms: u32) -> WsRead;
    fn ws_close(&self, id: u64);
    fn system_dark(&self) -> bool;
    fn utc_offset(&self) -> i32;
}

struct Android {
    ciphers: super::soft::Soft,
    host: Box<dyn Host>,
}

/// Before the app is made; the first one wins.
#[uniffi::export]
pub fn set_host(host: Box<dyn Host>) {
    let _ = NATIVE.set(Arc::new(Android { ciphers: Default::default(), host }));
}

#[derive(uniffi::Record)]
pub struct Sealed {
    pub epk: String,
    pub sealed: String,
}

/// What was typed in the password sheet, sealed to the Mac's one-time key (`secret::seal`). The keys are base64, as the sheet got them.
#[uniffi::export]
pub fn seal_secret(hub_key: String, device_key: String, id: String, value: String) -> Option<Sealed> {
    let (hub, device) = (B64.decode(hub_key).ok()?, B64.decode(device_key).ok()?);
    if device.len() != 32 {
        return None;
    }
    let (epk, sealed) = crate::secret::seal(&hub, &device, &id, &value)?;
    Some(Sealed { epk, sealed })
}

/// The same for the answers of a form (`secret::seal_form`).
#[uniffi::export]
pub fn seal_form(hub_key: String, device_key: String, id: String, answers: String) -> Option<Sealed> {
    let (hub, device) = (B64.decode(hub_key).ok()?, B64.decode(device_key).ok()?);
    if device.len() != 32 {
        return None;
    }
    let (epk, sealed) = crate::secret::seal_form(&hub, &device, &id, &answers)?;
    Some(Sealed { epk, sealed })
}

impl Native for Android {
    fn random(&self, n: u32) -> Vec<u8> {
        self.ciphers.random(n)
    }
    fn hkdf(&self, ikm: Vec<u8>, salt: Vec<u8>, info: String) -> Vec<u8> {
        self.ciphers.hkdf(ikm, salt, info)
    }
    fn seal(&self, key: Vec<u8>, nonce: Vec<u8>, plain: Vec<u8>) -> Vec<u8> {
        self.ciphers.seal(key, nonce, plain)
    }
    fn unseal(&self, key: Vec<u8>, nonce: Vec<u8>, sealed: Vec<u8>) -> Option<Vec<u8>> {
        self.ciphers.unseal(key, nonce, sealed)
    }
    fn x25519_public(&self, secret: Vec<u8>) -> Vec<u8> {
        self.ciphers.x25519_public(secret)
    }
    fn x25519(&self, secret: Vec<u8>, peer: Vec<u8>) -> Option<Vec<u8>> {
        self.ciphers.x25519(secret, peer)
    }
    fn post(&self, url: String, body: String) -> u16 {
        self.host.post(url, body)
    }
    fn fetch(&self, url: String, body: String) -> Fetched {
        self.host.fetch(url, body)
    }
    fn ws_open(&self, url: String, headers: HashMap<String, String>) -> WsOpened {
        self.host.ws_open(url, headers)
    }
    fn ws_send(&self, id: u64, text: String) -> bool {
        self.host.ws_send(id, text)
    }
    fn ws_read(&self, id: u64, ms: u32) -> WsRead {
        self.host.ws_read(id, ms)
    }
    fn ws_close(&self, id: u64) {
        self.host.ws_close(id)
    }
    fn system_dark(&self) -> bool {
        self.host.system_dark()
    }
    fn utc_offset(&self) -> i32 {
        self.host.utc_offset()
    }
}
