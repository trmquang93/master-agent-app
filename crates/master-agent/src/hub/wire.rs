//! The hub's wire format, self-contained (the tests' scripted client compiles this very file): the version numbers, the key schedule and the
//! sealed frames of the protocol in docs/hub/protocol.md. ChaCha20-Poly1305, HKDF-SHA256 and X25519, which CryptoKit and Android have built in.
use base64::Engine as _;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::ChaCha20Poly1305;
use hkdf::Hkdf;
use sha2::{Digest as _, Sha256};
use std::io::Read as _;

/// The newest protocol this binary speaks with a device.
pub const PROTO: u32 = 1;
/// The oldest one: the hub speaks the last two versions.
pub const PROTO_MIN: u32 = if PROTO > 1 { PROTO - 1 } else { 1 };

pub const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
pub const B64URL: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// The version spoken with a device that speaks `theirs` (min, max), and who is too old when there is none in common: the connection then
/// reads only.
pub fn negotiate(ours: (u32, u32), theirs: (u32, u32)) -> (u32, Option<&'static str>) {
    let best = ours.1.min(theirs.1);
    if best >= ours.0.max(theirs.0) {
        (best, None)
    } else if theirs.0 > ours.1 {
        (ours.1, Some("mac"))
    } else {
        (ours.0, Some("app"))
    }
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
    b
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hkdf(ikm: &[u8], salt: &[u8], info: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(Some(salt), ikm).expand(info.as_bytes(), &mut out).expect("32 bytes");
    out
}

/// The two nonces of a connection, the hub's first: a recorded connection is useless on another one.
pub fn salt(hub: &[u8], device: &[u8]) -> Vec<u8> {
    [hub, device].concat()
}

/// The lasting key of a device that pairs: the X25519 secret of the two sides and the one-time secret of the QR. Someone who saw the QR and
/// recorded the traffic still does not have it.
pub fn device_key(shared: &[u8; 32], qr: &[u8; 32], salt: &[u8]) -> [u8; 32] {
    hkdf(&[shared.as_slice(), qr].concat(), salt, "ma-hub/1 device")
}

/// The keys of one connection with forward secrecy: the X25519 secret of the two sides' one-time keys, and the pairing's key, so that
/// neither a stolen device key alone nor a stranger in the middle gets them.
pub fn session_key(shared: &[u8; 32], device_key: &[u8; 32], salt: &[u8]) -> [u8; 32] {
    hkdf(&[shared.as_slice(), device_key].concat(), salt, "ma-hub/1 session")
}

/// What a paired phone shows the relay to be let into its Mac's room: derived, so there is nothing new to keep.
pub fn relay_token(device_key: &[u8; 32]) -> String {
    B64URL.encode(hkdf(device_key, &[], "ma-hub/1 relay"))
}

/// The same for a phone that pairs, from the QR's secret: it lives as long as the code.
pub fn pair_token(qr: &[u8; 32]) -> String {
    B64URL.encode(hkdf(qr, &[], "ma-hub/1 relay-pair"))
}

/// What the relay keeps of a token.
pub fn token_hash(token: &str) -> String {
    B64URL.encode(Sha256::digest(token.as_bytes()))
}

/// A Mac's room at the relay: named after its public key, so that only it can take it.
pub fn room_id(public_key: &[u8; 32]) -> String {
    B64URL.encode(Sha256::digest(public_key))[..22].to_string()
}

/// What the Mac signs to prove the room is its own.
pub fn signed_text(room: &str, path: &str, unix_s: u64) -> String {
    format!("ma-relay/1\n{room}\n{path}\n{unix_s}")
}

/// The key that seals a phone's notifications: of its pairing, and of nothing else.
fn push_key(device_key: &[u8; 32]) -> ChaCha20Poly1305 {
    ChaCha20Poly1305::new(&hkdf(device_key, &[], "ma-hub/1 push").into())
}

/// A notification's content: base64(nonce, ciphertext and tag), the nonce random (CryptoKit's `ChaChaPoly.SealedBox(combined:)`).
pub fn seal_push(device_key: &[u8; 32], plain: &str) -> String {
    let nonce = random::<12>();
    let ct = push_key(device_key).encrypt(&nonce.into(), plain.as_bytes()).expect("seal");
    B64.encode([&nonce[..], &ct].concat())
}

/// The phone's side of [seal_push] (the app's, and the tests').
#[cfg(test)]
pub fn open_push(device_key: &[u8; 32], sealed: &str) -> Option<String> {
    let bytes = B64.decode(sealed).ok()?;
    let (nonce, ct) = bytes.split_at_checked(12)?;
    let plain = push_key(device_key).decrypt(&<[u8; 12]>::try_from(nonce).ok()?.into(), ct).ok()?;
    String::from_utf8(plain).ok()
}

/// The key of one secret a phone sends: a key pair made for this one request on each side, and the pairing's key, so only that phone's
/// message opens and a device key stolen later opens no recorded one.
fn ask_key(info: &str, shared: &[u8; 32], device_key: &[u8; 32]) -> ChaCha20Poly1305 {
    ChaCha20Poly1305::new(&hkdf(shared, device_key, info).into())
}

/// The key of one form answer: its own label, so a sealed secret answer never opens as a form and the other way round.
fn form_key(shared: &[u8; 32], device_key: &[u8; 32], id: &str) -> ChaCha20Poly1305 {
    ask_key(&format!("ma-hub/1 form {id}"), shared, device_key)
}

fn secret_key(shared: &[u8; 32], device_key: &[u8; 32], id: &str) -> ChaCha20Poly1305 {
    ask_key(&format!("ma-hub/1 secret {id}"), shared, device_key)
}

/// Open what a phone sealed for the request `id`: `mine` is the request's one-time secret key, `theirs` the phone's one-time public key.
/// The nonce is zero: the key seals one message.
pub fn open_secret(mine: &[u8; 32], theirs: &[u8; 32], device_key: &[u8; 32], id: &str, sealed: &[u8]) -> Option<Vec<u8>> {
    let shared = x25519_dalek::StaticSecret::from(*mine).diffie_hellman(&x25519_dalek::PublicKey::from(*theirs));
    if !shared.was_contributory() {
        return None;
    }
    secret_key(shared.as_bytes(), device_key, id).decrypt(&[0u8; 12].into(), sealed).ok()
}

/// The same for a form answer, under its own key label.
pub fn open_form(mine: &[u8; 32], theirs: &[u8; 32], device_key: &[u8; 32], id: &str, sealed: &[u8]) -> Option<Vec<u8>> {
    let shared = x25519_dalek::StaticSecret::from(*mine).diffie_hellman(&x25519_dalek::PublicKey::from(*theirs));
    if !shared.was_contributory() {
        return None;
    }
    form_key(shared.as_bytes(), device_key, id).decrypt(&[0u8; 12].into(), sealed).ok()
}

/// The phone's side of [open_secret] (the tests'): its one-time public key and the sealed bytes.
#[cfg(test)]
#[allow(dead_code)]
pub fn seal_secret(hub_public: &[u8; 32], device_key: &[u8; 32], id: &str, value: &str) -> ([u8; 32], Vec<u8>) {
    let mine = x25519_dalek::StaticSecret::from(random::<32>());
    let shared = mine.diffie_hellman(&x25519_dalek::PublicKey::from(*hub_public));
    let mut plain = [&(value.len() as u16).to_be_bytes()[..], value.as_bytes()].concat();
    plain.resize(plain.len().div_ceil(256) * 256, 0);
    let ct = secret_key(shared.as_bytes(), device_key, id).encrypt(&[0u8; 12].into(), plain.as_slice()).expect("seal");
    (x25519_dalek::PublicKey::from(&mine).to_bytes(), ct)
}

/// The phone's side of [open_form] (the tests'): the length-prefixed, padded JSON as the app seals it.
#[cfg(test)]
#[allow(dead_code)]
pub fn seal_form(hub_public: &[u8; 32], device_key: &[u8; 32], id: &str, json: &str) -> ([u8; 32], Vec<u8>) {
    let mine = x25519_dalek::StaticSecret::from(random::<32>());
    let shared = mine.diffie_hellman(&x25519_dalek::PublicKey::from(*hub_public));
    let mut plain = [&(json.len() as u16).to_be_bytes()[..], json.as_bytes()].concat();
    plain.resize(plain.len().div_ceil(256) * 256, 0);
    let ct = form_key(shared.as_bytes(), device_key, id).encrypt(&[0u8; 12].into(), plain.as_slice()).expect("seal");
    (x25519_dalek::PublicKey::from(&mine).to_bytes(), ct)
}

/// One direction each way: base64(ciphertext and tag), the nonce is the message's number in its direction (four zero bytes, then 64 bits big
/// endian). Nothing is replayed, reordered or reflected.
pub struct Channel {
    send: ChaCha20Poly1305,
    recv: ChaCha20Poly1305,
    sent: u64,
    received: u64,
}

fn nonce(n: u64) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[4..].copy_from_slice(&n.to_be_bytes());
    b
}

impl Channel {
    /// `hub`: the hub's end (it sends on "s2c"), else the device's.
    pub fn new(psk: &[u8; 32], salt: &[u8], hub: bool) -> Channel {
        let key = |info| ChaCha20Poly1305::new(&hkdf(psk, salt, info).into());
        let (c2s, s2c) = (key("ma-hub/1 c2s"), key("ma-hub/1 s2c"));
        let (send, recv) = if hub { (s2c, c2s) } else { (c2s, s2c) };
        Channel { send, recv, sent: 0, received: 0 }
    }
    pub fn seal(&mut self, plain: &str) -> String {
        let ct = self.send.encrypt(&nonce(self.sent).into(), plain.as_bytes()).expect("seal");
        self.sent += 1;
        B64.encode(ct)
    }
    pub fn open(&mut self, msg: &str) -> Result<String, &'static str> {
        let ct = B64.decode(msg.trim()).map_err(|_| "not base64")?;
        let plain = self.recv.decrypt(&nonce(self.received).into(), ct.as_slice()).map_err(|_| "bad key, tampered or out of order")?;
        self.received += 1;
        String::from_utf8(plain).map_err(|_| "not utf-8")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_refuses_replay_reorder_tamper_reflection_and_another_key() {
        let (key, salt) = ([7u8; 32], vec![1u8; 64]);
        let (mut hub, mut dev) = (Channel::new(&key, &salt, true), Channel::new(&key, &salt, false));
        let (a, b) = (dev.seal("one"), dev.seal("two"));
        assert!(!a.contains("one"));
        assert!(hub.open(&b).is_err(), "out of order");
        assert_eq!(hub.open(&a).unwrap(), "one");
        assert!(hub.open(&a).is_err(), "replayed");
        assert_eq!(hub.open(&b).unwrap(), "two");
        let mut bytes = B64.decode(dev.seal("three")).unwrap();
        bytes[0] ^= 1;
        assert!(hub.open(&B64.encode(bytes)).is_err(), "tampered");
        let mine = hub.seal("x");
        assert!(hub.open(&mine).is_err(), "reflected");
        assert!(Channel::new(&[8u8; 32], &salt, false).open(&mine).is_err(), "another key");
        assert!(Channel::new(&key, &[2u8; 64], false).open(&mine).is_err(), "another connection");
    }

    #[test]
    fn the_versions_two_sides_share_are_spoken_and_without_one_the_older_side_is_named() {
        assert_eq!(negotiate((2, 3), (1, 2)), (2, None));
        assert_eq!(negotiate((2, 3), (3, 4)), (3, None));
        assert_eq!(negotiate((1, 1), (2, 3)), (1, Some("mac")), "the app is newer than anything this Mac speaks");
        assert_eq!(negotiate((3, 4), (1, 2)), (3, Some("app")), "the app is older than the two the hub keeps");
    }
}
