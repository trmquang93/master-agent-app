//! What the app needs from the platform as a plain function call: the ciphers of the hub's protocol (CryptoKit on the iPhone, so the app
//! carries none of its own), HTTPS requests (to the relay) and the WebSocket through the relay (the system's TLS). The host installs it with
//! `set_native` before the app starts; off the phone a Rust implementation stands in.
use std::collections::HashMap;
use std::cell::Cell;
use std::sync::{Arc, OnceLock};

thread_local! {
    // the thread that draws: the host sets both on it, and tests run side by side
    static PAD: Cell<bool> = const { Cell::new(false) };
    static LEAD: Cell<f32> = const { Cell::new(0.0) };
}

/// The device is an iPad.
#[uniffi::export]
pub fn set_pad(pad: bool) {
    PAD.set(pad);
}

/// The width the window's own buttons cover at the leading end of its top edge: 0 in full screen and on an iPhone.
#[uniffi::export]
pub fn set_window_lead(points: f32) {
    LEAD.set(points.max(0.0));
}

pub fn window_lead() -> f32 {
    LEAD.get()
}

/// What this device is called.
pub fn device() -> &'static str {
    if PAD.get() {
        "iPad"
    } else {
        "iPhone"
    }
}

/// A sentence about "this phone", said of the device it runs on.
pub fn worded(text: &str) -> String {
    if PAD.get() {
        text.replace("iPhone", "iPad").replace("phone", "iPad")
    } else {
        text.to_string()
    }
}

/// A WebSocket that opened (`id` > 0), or the HTTP status that refused it (0: nobody answered).
#[derive(uniffi::Record)]
pub struct WsOpened {
    pub id: u64,
    pub status: u16,
}

#[derive(uniffi::Enum, Debug)]
pub enum WsRead {
    Text { text: String },
    /// nothing came in time
    Idle,
    Closed,
}

/// The answer to a request; status 0: nobody answered.
#[derive(uniffi::Record)]
pub struct Fetched {
    pub status: u16,
    pub body: String,
}

/// Android implements this in Rust (`android`) and exports `Host` instead: the Kotlin bindings cannot carry a type of this name
/// (it collides with JNA's `com.sun.jna.Native`).
#[cfg_attr(not(feature = "android"), uniffi::export(callback_interface))]
pub trait Native: Send + Sync {
    /// `n` bytes from the system's random source.
    fn random(&self, n: u32) -> Vec<u8>;
    /// HKDF-SHA256, 32 bytes.
    fn hkdf(&self, ikm: Vec<u8>, salt: Vec<u8>, info: String) -> Vec<u8>;
    /// ChaCha20-Poly1305: ciphertext followed by the tag. Empty on a bad key or nonce.
    fn seal(&self, key: Vec<u8>, nonce: Vec<u8>, plain: Vec<u8>) -> Vec<u8>;
    /// The reverse of `seal`; `None` when it does not open. (Not `open`: a Swift keyword the generated C header cannot carry.)
    fn unseal(&self, key: Vec<u8>, nonce: Vec<u8>, sealed: Vec<u8>) -> Option<Vec<u8>>;
    /// The X25519 public key of a 32-byte secret.
    fn x25519_public(&self, secret: Vec<u8>) -> Vec<u8>;
    fn x25519(&self, secret: Vec<u8>, peer: Vec<u8>) -> Option<Vec<u8>>;
    /// POST a JSON body over HTTPS; the status, or 0 when nobody answered. Blocks: call it off the main thread.
    fn post(&self, url: String, body: String) -> u16;
    /// `post`, with the body of the answer.
    fn fetch(&self, url: String, body: String) -> Fetched;
    /// Opens a WebSocket (`wss`, or `ws` on this machine) with these headers. Blocks until it is open or refused.
    fn ws_open(&self, url: String, headers: HashMap<String, String>) -> WsOpened;
    fn ws_send(&self, id: u64, text: String) -> bool;
    /// The next message, waiting at most `ms`.
    fn ws_read(&self, id: u64, ms: u32) -> WsRead;
    fn ws_close(&self, id: u64);
    /// Whether the phone itself is set to dark.
    fn system_dark(&self) -> bool;
    /// What the phone's time zone adds to UTC, in seconds.
    fn utc_offset(&self) -> i32;
}

#[cfg(feature = "android")]
pub mod android;

static NATIVE: OnceLock<Arc<dyn Native>> = OnceLock::new();

/// The first one wins.
#[cfg_attr(not(feature = "android"), uniffi::export)]
pub fn set_native(native: Box<dyn Native>) {
    let _ = NATIVE.set(Arc::from(native));
}

pub fn native() -> Arc<dyn Native> {
    NATIVE.get_or_init(fallback).clone()
}

#[cfg(target_os = "ios")]
fn fallback() -> Arc<dyn Native> {
    panic!("set_native was not called before the app started")
}

#[cfg(not(target_os = "ios"))]
fn fallback() -> Arc<dyn Native> {
    Arc::new(soft::Soft::default())
}

#[cfg(not(target_os = "ios"))]
mod soft {
    use super::{Fetched, WsOpened, WsRead};
    use chacha20poly1305::aead::{Aead, KeyInit};
    use chacha20poly1305::ChaCha20Poly1305;
    use std::collections::HashMap;
    use std::io::{Read as _, Write as _};
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tungstenite::client::IntoClientRequest as _;
    use tungstenite::{Message, WebSocket};
    use x25519_dalek::{PublicKey, StaticSecret};

    /// Off the phone there is no TLS: only `ws://` and `http://` to this machine, which is what the tests run.
    #[derive(Default)]
    pub struct Soft {
        sockets: Mutex<HashMap<u64, Arc<Mutex<WebSocket<TcpStream>>>>>,
        next: AtomicU64,
    }

    /// The address and path of a plain url of this machine.
    fn local<'a>(url: &'a str, scheme: &str) -> Option<(&'a str, &'a str)> {
        let rest = url.strip_prefix(scheme)?.strip_prefix("://")?;
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        host.starts_with("127.0.0.1:").then_some((host, path))
    }

    impl Soft {
        fn socket(&self, id: u64) -> Option<Arc<Mutex<WebSocket<TcpStream>>>> {
            self.sockets.lock().unwrap().get(&id).cloned()
        }
    }

    fn arr<const N: usize>(v: &[u8]) -> Option<[u8; N]> {
        v.try_into().ok()
    }

    impl super::Native for Soft {
        fn random(&self, n: u32) -> Vec<u8> {
            let mut b = vec![0u8; n as usize];
            std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
            b
        }
        fn hkdf(&self, ikm: Vec<u8>, salt: Vec<u8>, info: String) -> Vec<u8> {
            let mut out = [0u8; 32];
            hkdf::Hkdf::<sha2::Sha256>::new(Some(&salt), &ikm).expand(info.as_bytes(), &mut out).expect("32 bytes");
            out.to_vec()
        }
        fn seal(&self, key: Vec<u8>, nonce: Vec<u8>, plain: Vec<u8>) -> Vec<u8> {
            let (Some(k), Some(n)) = (arr::<32>(&key), arr::<12>(&nonce)) else { return vec![] };
            ChaCha20Poly1305::new(&k.into()).encrypt(&n.into(), plain.as_slice()).unwrap_or_default()
        }
        fn unseal(&self, key: Vec<u8>, nonce: Vec<u8>, sealed: Vec<u8>) -> Option<Vec<u8>> {
            let (k, n) = (arr::<32>(&key)?, arr::<12>(&nonce)?);
            ChaCha20Poly1305::new(&k.into()).decrypt(&n.into(), sealed.as_slice()).ok()
        }
        fn x25519_public(&self, secret: Vec<u8>) -> Vec<u8> {
            arr::<32>(&secret).map(|s| PublicKey::from(&StaticSecret::from(s)).to_bytes().to_vec()).unwrap_or_default()
        }
        fn x25519(&self, secret: Vec<u8>, peer: Vec<u8>) -> Option<Vec<u8>> {
            let s = StaticSecret::from(arr::<32>(&secret)?);
            let shared = s.diffie_hellman(&PublicKey::from(arr::<32>(&peer)?));
            shared.was_contributory().then(|| shared.to_bytes().to_vec())
        }
        fn post(&self, _url: String, _body: String) -> u16 {
            0
        }
        fn fetch(&self, url: String, body: String) -> Fetched {
            let ask = || -> Option<Fetched> {
                let (host, path) = local(&url, "http")?;
                let mut s = TcpStream::connect(host).ok()?;
                s.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
                write!(s, "POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).ok()?;
                let mut got = String::new();
                s.read_to_string(&mut got).ok()?;
                let status = got.split(' ').nth(1)?.parse().ok()?;
                let (head, mut rest) = got.split_once("\r\n\r\n")?;
                if !head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
                    return Some(Fetched { status, body: rest.to_string() });
                }
                let mut body = String::new();
                while let Some((size, after)) = rest.split_once("\r\n") {
                    let n = usize::from_str_radix(size.trim(), 16).ok().filter(|n| *n > 0);
                    let Some(n) = n else { break };
                    body.push_str(after.get(..n)?);
                    rest = after.get(n + 2..)?;
                }
                Some(Fetched { status, body })
            };
            ask().unwrap_or(Fetched { status: 0, body: String::new() })
        }
        fn ws_open(&self, url: String, headers: HashMap<String, String>) -> WsOpened {
            let refused = |status| WsOpened { id: 0, status };
            let Some((host, _)) = local(&url, "ws") else { return refused(0) };
            let Ok(mut req) = url.as_str().into_client_request() else { return refused(0) };
            for (k, v) in &headers {
                let (Ok(k), Ok(v)) = (k.parse::<tungstenite::http::HeaderName>(), v.parse()) else { return refused(0) };
                req.headers_mut().insert(k, v);
            }
            let Ok(stream) = TcpStream::connect(host) else { return refused(0) };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            match tungstenite::client(req, stream) {
                Ok((ws, _)) => {
                    let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
                    self.sockets.lock().unwrap().insert(id, Arc::new(Mutex::new(ws)));
                    WsOpened { id, status: 101 }
                }
                Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))) => refused(r.status().as_u16()),
                Err(_) => refused(0),
            }
        }
        fn ws_send(&self, id: u64, text: String) -> bool {
            self.socket(id).is_some_and(|ws| ws.lock().unwrap().send(Message::text(text)).is_ok())
        }
        fn ws_read(&self, id: u64, ms: u32) -> WsRead {
            let Some(ws) = self.socket(id) else { return WsRead::Closed };
            let mut ws = ws.lock().unwrap();
            let _ = ws.get_mut().set_read_timeout(Some(Duration::from_millis(ms.max(1).into())));
            loop {
                match ws.read() {
                    Ok(Message::Text(t)) => return WsRead::Text { text: t.to_string() },
                    Ok(Message::Close(_)) => return WsRead::Closed,
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return WsRead::Idle,
                    Err(_) => return WsRead::Closed,
                }
            }
        }
        fn ws_close(&self, id: u64) {
            if let Some(ws) = self.sockets.lock().unwrap().remove(&id) {
                let mut ws = ws.lock().unwrap();
                let _ = ws.close(None);
                let _ = ws.flush();
            }
        }
        fn system_dark(&self) -> bool {
            true
        }
        fn utc_offset(&self) -> i32 {
            0
        }
    }
}
