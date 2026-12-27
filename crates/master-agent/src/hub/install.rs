//! `hub install`: a LaunchAgent in the user's own `~/Library/LaunchAgents` that runs `master-agent hub run` at login and again after a crash.
use super::Paths;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const LABEL: &str = "io.github.trmquang93.master-agent.hub";

fn plist_path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).context("no HOME")?;
    Ok(PathBuf::from(home).join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
}

fn launchctl() -> Result<PathBuf> {
    match std::env::var_os("MASTER_AGENT_LAUNCHCTL").filter(|p| !p.is_empty()) {
        Some(p) => Ok(p.into()),
        // a test run must not register anything with the real launchd
        None if cfg!(debug_assertions) => bail!("a debug build; MASTER_AGENT_LAUNCHCTL names the launchctl to use"),
        None if cfg!(target_os = "macos") => Ok("/bin/launchctl".into()),
        None => bail!("starting at login is built for macOS: run `master-agent hub run` from your own service manager"),
    }
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn plist(exe: &Path, env: &[(&str, String)], log: &Path) -> String {
    let env: String = env.iter().map(|(k, v)| format!("    <key>{k}</key><string>{}</string>\n", xml(v))).collect();
    let (exe, log) = (xml(&exe.display().to_string()), xml(&log.display().to_string()));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array><string>{exe}</string><string>hub</string><string>run</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key>
  <dict><key>SuccessfulExit</key><false/></dict>
  <key>EnvironmentVariables</key>
  <dict>
{env}  </dict>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#
    )
}

fn domain() -> String {
    format!("gui/{}", unsafe { libc::geteuid() })
}

/// A hub that runs now (a window started it) makes room for the one launchd starts.
fn quit(paths: &Paths) {
    if let Ok(s) = std::os::unix::net::UnixStream::connect(&paths.sock) {
        let _ = super::admin(s, serde_json::json!({"t": "admin", "cmd": "quit"}));
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

pub fn install(paths: &Paths) -> Result<()> {
    let ctl = launchctl()?;
    let (at, exe) = (plist_path()?, std::env::current_exe()?);
    std::fs::create_dir_all(at.parent().context("no folder")?)?;
    std::fs::create_dir_all(&paths.dir)?;
    // the hub finds `tailscale` on PATH, and launchd's is short
    let mut env = vec![("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".to_string())];
    env.extend(["MASTER_AGENT_HUB_DIR", "MASTER_AGENT_DIR", "XDG_CONFIG_HOME", "MASTER_AGENT_CONFIG", "MASTER_AGENT_RELAY"].iter().filter_map(|k| Some((*k, std::env::var(k).ok().filter(|v| !v.is_empty() || *k == "MASTER_AGENT_RELAY")?))));
    std::fs::write(&at, plist(&exe, &env, &paths.dir.join("hub.log")))?;
    quit(paths);
    let _ = Command::new(&ctl).args(["bootout", &format!("{}/{LABEL}", domain())]).output();
    let done = Command::new(&ctl).args(["bootstrap", &domain()]).arg(&at).status().with_context(|| format!("cannot run {}", ctl.display()))?;
    if !done.success() {
        bail!("launchctl did not load {} ({done})", at.display());
    }
    println!("The hub starts at every login while a device is paired ({}).", at.display());
    println!("Pair the phone: master-agent hub pair, or Ctrl-] m then a in a window.");
    Ok(())
}

pub fn uninstall(paths: &Paths) -> Result<()> {
    let ctl = launchctl()?;
    let at = plist_path()?;
    let _ = Command::new(&ctl).args(["bootout", &format!("{}/{LABEL}", domain())]).output();
    quit(paths);
    match std::fs::remove_file(&at) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    println!("The hub no longer starts at login. Paired devices are kept: `master-agent hub revoke all` forgets them.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_runs_the_hub_at_login_and_quotes_what_it_is_given() {
        let p = plist(Path::new("/a&b/master-agent"), &[("PATH", "/x<y".into())], Path::new("/l"));
        assert!(p.contains("<string>/a&amp;b/master-agent</string><string>hub</string><string>run</string>"), "{p}");
        assert!(p.contains("<key>PATH</key><string>/x&lt;y</string>") && p.contains("<key>RunAtLoad</key><true/>"), "{p}");
    }
}
