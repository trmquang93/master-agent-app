//! Copy to the system clipboard without terminal-specific APIs. clipboard=auto: local macOS -> pbcopy; local Linux ->
//! wl-copy / xclip / xsel; ssh (or nothing installed) -> OSC 52 write (never read: an OSC 52 read is a data-exfil
//! risk); the in-app register always holds the last copy (prefix p pastes it).
use crate::caps::Caps;
use base64::Engine;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

pub const OSC52_MAX: usize = 100_000;

fn pipe(cmd: &str, args: &[&str], text: &str) -> bool {
    // xclip/xsel/wl-copy stay behind to serve the selection: own process group, so closing the terminal does not kill them
    let Ok(mut c) = Command::new(cmd).args(args).process_group(0).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    if let Some(mut s) = c.stdin.take() {
        if s.write_all(text.as_bytes()).is_err() {
            return false;
        }
    }
    c.wait().map_or(false, |s| s.success())
}

/// Plain OSC 52, also inside tmux: tmux reads it itself (set-clipboard on|external). A DCS passthrough wrapper would
/// need allow-passthrough, which tmux >= 3.3 leaves off.
pub fn osc52(text: &str) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(text);
    format!("\x1b]52;c;{b64}\x07")
}

/// Returns the method used ("pbcopy", "xclip", "osc52", "register").
pub fn copy(text: &str, caps: &Caps, out: &mut dyn Write) -> &'static str {
    if !caps.ssh {
        if cfg!(target_os = "macos") && pipe("pbcopy", &[], text) {
            return "pbcopy";
        }
        if cfg!(target_os = "linux") {
            for (c, a) in [("wl-copy", vec!["--type", "text/plain;charset=utf-8"]), ("xclip", vec!["-selection", "clipboard"]), ("xsel", vec!["--clipboard", "--input"])] {
                if pipe(c, &a, text) {
                    return c;
                }
            }
        }
    }
    if caps.osc52 && text.len() <= OSC52_MAX {
        let _ = out.write_all(osc52(text).as_bytes());
        let _ = out.flush();
        return "osc52";
    }
    "register"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc52_is_base64_write_only() {
        let s = osc52("héllo");
        assert_eq!(s, "\x1b]52;c;aMOpbGxv\x07");
        assert!(!s.contains(";?"), "never a read request");
    }
}
