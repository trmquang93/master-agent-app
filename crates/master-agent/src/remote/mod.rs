//! What the hub (../hub) serves a paired phone or browser with: the browser page and its request head, the socket pipe, a send with images, a
//! worker's conversation from its transcript (redacted) and its pictures, the slash commands a pane can run, this Mac's addresses and the QR.
pub(crate) mod auth;
pub(crate) mod catalog;
pub(crate) mod conn;
pub(crate) mod feed;
pub(crate) mod files;
mod http;
pub(crate) mod images;
mod lan;
pub(crate) mod pics;
pub(crate) mod secret;
mod tailscale;

pub use auth::Mode;
pub(crate) use conn::Pipe;
pub(crate) use http::{asset, host_ok, read_head, respond, socket_ok};
pub(crate) use images::{MAX_FRAME, SMALL_FRAME};
pub use lan::{interfaces, Iface};
pub use ma_ui::remote::Net;
pub(crate) use tailscale::detect as tailnet;
pub(crate) use tailscale::{serve_off, serve_on, web_host, NO_HTTPS};
pub use tailscale::Tailnet;

/// The QR's dark modules, quiet zone (4 modules) included. Low error correction: the shortest QR for a URL, which fits a terminal.
pub fn qr_modules(url: &str) -> Vec<Vec<bool>> {
    use qrcode::{Color, EcLevel, QrCode};
    let Ok(q) = QrCode::with_error_correction_level(url.as_bytes(), EcLevel::L) else { return vec![] };
    let (w, q4) = (q.width(), 4);
    let cols = q.to_colors();
    (0..w + 2 * q4)
        .map(|y| (0..w + 2 * q4).map(|x| x >= q4 && y >= q4 && x < w + q4 && y < w + q4 && cols[(y - q4) * w + (x - q4)] == Color::Dark).collect())
        .collect()
}

/// The QR as text for a terminal that has no window to draw it in (a headless serve): black on white half blocks, whatever the theme.
pub fn qr_ansi(modules: &[Vec<bool>]) -> String {
    let at = |y: usize, x: usize| modules.get(y).is_some_and(|r| r[x]);
    let w = modules.first().map_or(0, |r| r.len());
    (0..modules.len().div_ceil(2))
        .map(|r| (0..w).map(|x| format!("\x1b[{};{}m▀", if at(2 * r, x) { 30 } else { 37 }, if at(2 * r + 1, x) { 40 } else { 47 })).collect::<String>() + "\x1b[0m")
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_qr_of_a_pairing_url_is_small_enough_for_a_terminal_and_square() {
        for url in [
            "masteragent://pair#v=1&p=47832&k=mGf3kQpWm0yq8s4oT7uG2bXcVZ1nR9hJdLaE5iK6wPA&a=192.168.100.200,a-rather-long-mac-name.local",
            "http://a-rather-long-mac-name.tail1234.ts.net:47832/#v=1&k=mGf3kQpWm0yq8s4oT7uG2bXcVZ1nR9hJdLaE5iK6wPA",
        ] {
            let m = qr_modules(url);
            assert!(!m.is_empty() && m.iter().all(|r| r.len() == m.len()), "square");
            assert!(m.len() <= 53, "{} modules for {url}", m.len());
            assert!(m[0].iter().all(|d| !d) && m[m.len() - 1].iter().all(|d| !d), "quiet zone");
            assert_eq!(qr_ansi(&m).lines().count(), m.len().div_ceil(2));
        }
    }
}
