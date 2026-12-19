//! Randomness, a constant-time compare and the end-to-end layer (NaCl secretbox, the key only in the QR's fragment).
use base64::Engine as _;
use crypto_secretbox::aead::{Aead, KeyInit};
use crypto_secretbox::XSalsa20Poly1305;
use std::io::Read;

pub const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
pub const B64URL: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub fn random(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
    b
}
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
/// no early exit on the first differing byte
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}
pub fn new_key() -> [u8; 32] {
    let mut k = [0u8; 32];
    k.copy_from_slice(&random(32));
    k
}

/// base64(nonce || secretbox). nonce = dir(1) || connection salt(15) || counter(8, big endian). The receiver pins the salt of the first message and wants
/// a rising counter: no replay, no reorder inside a connection (a replay into another connection has another salt; the hello also carries the server's challenge).
pub struct Cipher {
    sb: XSalsa20Poly1305,
    send_dir: u8,
    salt: [u8; 15],
    ctr: u64,
    peer_salt: Option<[u8; 15]>,
    peer_ctr: Option<u64>,
}
impl Cipher {
    /// dir: 1 for the server's messages, 2 for the browser's
    pub fn new(key: &[u8; 32], send_dir: u8) -> Cipher {
        let mut salt = [0u8; 15];
        salt.copy_from_slice(&random(15));
        Cipher { sb: XSalsa20Poly1305::new(key.into()), send_dir, salt, ctr: 0, peer_salt: None, peer_ctr: None }
    }
    pub fn seal(&mut self, plain: &str) -> String {
        let mut n = [0u8; 24];
        n[0] = self.send_dir;
        n[1..16].copy_from_slice(&self.salt);
        n[16..].copy_from_slice(&self.ctr.to_be_bytes());
        self.ctr += 1;
        let ct = self.sb.encrypt((&n).into(), plain.as_bytes()).expect("seal");
        let mut out = n.to_vec();
        out.extend(ct);
        B64.encode(out)
    }
    pub fn open(&mut self, msg: &str) -> Result<String, &'static str> {
        let b = B64.decode(msg.trim()).map_err(|_| "not base64")?;
        if b.len() < 24 + 16 {
            return Err("short");
        }
        let (n, ct) = b.split_at(24);
        let want_dir = if self.send_dir == 1 { 2 } else { 1 };
        if n[0] != want_dir {
            return Err("wrong direction");
        }
        let salt: [u8; 15] = n[1..16].try_into().unwrap();
        let ctr = u64::from_be_bytes(n[16..].try_into().unwrap());
        if self.peer_salt.map_or(false, |s| s != salt) || self.peer_ctr.map_or(false, |c| ctr <= c) {
            return Err("replayed or out of order");
        }
        let plain = self.sb.decrypt(n.into(), ct).map_err(|_| "bad key or tampered")?;
        self.peer_salt = Some(salt);
        self.peer_ctr = Some(ctr);
        String::from_utf8(plain).map_err(|_| "not utf-8")
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_e2e_layer_round_trips_and_refuses_replay_tamper_and_a_wrong_key() {
        let key = [7u8; 32];
        let (mut server, mut browser) = (Cipher::new(&key, 1), Cipher::new(&key, 2));
        let m1 = browser.seal("{\"t\":\"hello\"}");
        let m2 = browser.seal("{\"t\":\"input\"}");
        assert!(!m1.contains("hello"), "ciphertext, not the text");
        assert_eq!(server.open(&m1).unwrap(), "{\"t\":\"hello\"}");
        assert_eq!(server.open(&m2).unwrap(), "{\"t\":\"input\"}");
        assert!(server.open(&m1).is_err(), "a replayed message");
        let m3 = browser.seal("x");
        let mut bytes = B64.decode(&m3).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        assert!(server.open(&B64.encode(bytes)).is_err(), "a flipped bit");
        let mut other = Cipher::new(&[8u8; 32], 2);
        assert!(server.open(&other.seal("x")).is_err(), "another key");
        let mut reflected = Cipher::new(&key, 1);
        assert!(server.open(&reflected.seal("hi")).is_err(), "a server message reflected back at the server (wrong direction)");
    }

    #[test]
    fn same_compares_whole_strings() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd") && !same("abc", "ab") && !same("", "a"));
    }
}
