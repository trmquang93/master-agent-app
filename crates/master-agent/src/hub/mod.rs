//! The hub of the phone app: one per Mac, one port, one pairing, every master-agent window and daemon behind it. Protocol:
//! docs/hub/protocol.md; how it runs: docs/hub/README.md. The browser page of one window (../remote) is a separate thing.
mod demo;
mod form;
mod frames;
mod install;
pub mod link;
mod models;
mod net;
mod ops;
pub mod panel;
mod push;
mod relay;
mod secret;
mod server;
mod status;
mod store;
mod summary;
mod unlock;
mod usage;
mod wire;

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Where the hub's files and socket are.
#[derive(Clone, Debug)]
pub struct Paths {
    /// the settings and the paired devices: MASTER_AGENT_HUB_DIR, else `hub/` next to the commands file
    pub dir: PathBuf,
    /// in the same folder as the windows' sockets (MASTER_AGENT_DIR moves it)
    pub sock: PathBuf,
}

impl Paths {
    pub fn from_env() -> Paths {
        let dir = std::env::var_os("MASTER_AGENT_HUB_DIR")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::commands::config_path(&|k| std::env::var(k).ok()).with_file_name("hub"));
        Paths { dir, sock: ma_core::server::socket_dir().join("hub.sock") }
    }

    /// Whether a window joins a hub at all. A debug build (a test's window) only joins one whose folder is named for it: it must never
    /// show up on the person's own phone.
    fn may_link(&self) -> bool {
        !cfg!(debug_assertions) || std::env::var_os("MASTER_AGENT_HUB_DIR").is_some_and(|v| !v.is_empty())
    }

    /// Whether a window may start a hub by itself. A test or a debug build never does with the person's own devices: only with a folder
    /// named for it.
    fn may_autostart(&self) -> bool {
        let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
        set("MASTER_AGENT_HUB_DIR") || (!cfg!(debug_assertions) && !set("MASTER_AGENT_DIR"))
    }
}

/// What a hub started for a command waits for a first pairing code (`hub run --wait`), with no paired device.
const WAIT_S: u64 = 10;

/// `master-agent hub run`, detached: its own session, so it outlives the window.
fn spawn_hub(wait_s: u64) {
    let Ok(exe) = std::env::current_exe() else { return };
    let dir = ma_core::server::socket_dir();
    let _ = std::fs::create_dir_all(&dir);
    let log = || std::fs::OpenOptions::new().create(true).append(true).open(dir.join("hub.log")).map_or_else(|_| std::process::Stdio::null(), std::process::Stdio::from);
    let mut c = std::process::Command::new(exe);
    c.args(["hub", "run", "--wait", &wait_s.to_string()]).stdin(std::process::Stdio::null()).stdout(log()).stderr(log());
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut c, || {
            libc::setsid();
            Ok(())
        });
    }
    match c.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => eprintln!("hub: cannot start: {e}"),
    }
}

/// The hub's socket, starting a hub when none answers.
fn connect(paths: &Paths) -> Option<UnixStream> {
    if let Ok(s) = UnixStream::connect(&paths.sock) {
        return Some(s);
    }
    spawn_hub(WAIT_S);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
        if let Ok(s) = UnixStream::connect(&paths.sock) {
            return Some(s);
        }
    }
    None
}

/// A command that needs a hub but is no pairing: with nothing paired and no code on offer, the hub does not stay for it.
fn settle(paths: &Paths, msg: Value) -> Result<Value> {
    let v = admin(connect(paths).context("the hub did not start")?, msg)?;
    if v["devices"].as_array().is_some_and(Vec::is_empty) && v["pairing"].is_null() {
        if let Ok(s) = UnixStream::connect(&paths.sock) {
            let _ = admin(s, json!({"t": "admin", "cmd": "quit"}));
        }
    }
    Ok(v)
}

/// One admin command and the status after it.
fn admin(s: UnixStream, msg: Value) -> Result<Value> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut w = s.try_clone()?;
    writeln!(w, "{msg}")?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line)?;
    let v: Value = serde_json::from_str(&line).context("the hub did not answer")?;
    if v["t"] == "error" {
        bail!("{}", v["error"].as_str().unwrap_or("the hub refused"));
    }
    Ok(v)
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Run the hub in this process while a device is paired (what `install` starts at login)
    Run {
        /// listen on this IP[:port] only, instead of this Mac's addresses
        #[arg(long, env = "MASTER_AGENT_HUB_LISTEN")]
        listen: Option<String>,
        /// with --listen: also serve the web page's requests on this address, as the HTTPS front would send them (tests)
        #[arg(long, env = "MASTER_AGENT_HUB_WEB_LISTEN", hide = true)]
        web_listen: Option<String>,
        /// seconds a pairing code lives
        #[arg(long, default_value_t = 120, hide = true)]
        pair_ttl: u64,
        /// seconds to wait for a first pairing code with no paired device; 0: do not start
        #[arg(long, env = "MASTER_AGENT_HUB_WAIT", default_value_t = 0, hide = true)]
        wait: u64,
    },
    /// Start the hub at every login (a LaunchAgent) and now
    Install,
    /// Stop starting it at login, and stop it (paired devices are kept)
    Uninstall,
    /// Whether it runs, where it listens, the paired devices
    Status,
    /// Show a pairing code for the phone app or a browser (one use, 2 minutes)
    Pair {
        /// the device may only watch
        #[arg(long)]
        view: bool,
        /// the code for a web browser: a link to open (it is the secret), and its QR
        #[arg(long)]
        web: bool,
        /// also print the code as text (it is the secret)
        #[arg(long)]
        show_url: bool,
    },
    /// The web page over HTTPS to your tailnet (`tailscale serve`, port 8443): on or off
    Https { state: String },
    /// The network served: lan, tailscale or both
    Net { net: String },
    /// Reach this Mac from any network through the relay: on or off, for every device and the codes to come (or one device)
    Remote { state: String, #[arg(long)] device: Option<String> },
    /// Let the phone app lock and unlock this Mac's screen, and see whether it is locked (macOS; off until turned on here)
    Unlock {
        #[arg(value_parser = ["on", "off"])]
        set: String,
    },
    /// Sign a paired device out: its id from `status`, or `all`
    Revoke { device: String },
    /// A hub with made-up masters and workers, for developing an app against (its own folder and socket: nothing of yours)
    Demo {
        #[arg(long, default_value = "127.0.0.1:7788")]
        listen: String,
    },
}

fn address(s: &str) -> Result<SocketAddr> {
    s.parse().or_else(|_| s.parse().map(|ip| SocketAddr::new(ip, 0))).with_context(|| format!("not an address: {s:?} (an IP, or IP:port)"))
}

fn print_status(v: &Value) {
    let list = |k: &str| v[k].as_array().into_iter().flatten().filter_map(|a| a.as_str()).collect::<Vec<_>>().join(" ");
    println!("hub: running, network {}, {} window(s)", v["net"].as_str().unwrap_or("?"), v["masters"]);
    match list("listening") {
        l if l.is_empty() => println!("not listening (no paired device and no code on offer)"),
        l => println!("listening on {l}"),
    }
    if v["notifications"] == false {
        println!("notifications: off, no relay address (write it to {})", Paths::from_env().dir.join(push::FILE).display());
    }
    match (v["remote"]["relay"] == true, v["remote"]["on"] == true) {
        (false, _) => println!("remote access: no relay set up"),
        (true, false) => println!("remote access: off"),
        (true, true) => println!("remote access: on, relay {}", v["remote"]["state"].as_str().unwrap_or("?")),
    }
    if let Some(e) = v["error"].as_str() {
        println!("error: {e}");
    }
    match (v["unlock"] == true, v["can_type"] == true) {
        (false, _) => println!("unlock from the phone: off"),
        (true, true) => println!("unlock from the phone: on"),
        (true, false) => println!("unlock from the phone: on, but this hub lacks Accessibility: allow master-agent in System Settings > Privacy & Security > Accessibility (it asks macOS once per run; restart the hub to ask again)"),
    }
    for d in v["devices"].as_array().into_iter().flatten() {
        let seen = if d["connected"].as_u64().unwrap_or(0) > 0 {
            "connected".to_string()
        } else {
            format!("seen {} min ago", crate::remote::unix_ms().saturating_sub(d["last_seen_ms"].as_u64().unwrap_or(0)) / 60_000)
        };
        let tail = match d["tailscale"].as_str() {
            _ if d["relay_needed"].is_string() => "  cannot use this relay",
            _ if d["remote"] == true && v["remote"]["relay"] == true => "  anywhere",
            Some("needs") => "  needs Tailscale on the phone",
            Some(_) => "  last came over Tailscale",
            None => "",
        };
        println!("device {}  {}  {}  {seen}{tail}", d["id"].as_str().unwrap_or("?"), d["label"].as_str().unwrap_or("?"), d["mode"].as_str().unwrap_or("?"));
        if let Some(url) = d["relay_needed"].as_str() {
            println!("  its app was not built for this Mac's relay: build the app from source with MA_RELAY_URL={url} to use it");
        }
    }
}

pub fn run(cmd: Cmd) -> Result<()> {
    let paths = Paths::from_env();
    let running = || UnixStream::connect(&paths.sock).ok();
    match cmd {
        Cmd::Run { listen, web_listen, pair_ttl, wait } => {
            unsafe {
                libc::signal(libc::SIGHUP, libc::SIG_IGN);
                libc::signal(libc::SIGTERM, crate::on_term as *const () as usize);
                libc::signal(libc::SIGINT, crate::on_term as *const () as usize);
            }
            let listen = listen.filter(|l| !l.is_empty()).map(|l| address(&l)).transpose()?;
            let web_listen = web_listen.filter(|l| !l.is_empty()).map(|l| address(&l)).transpose()?;
            let opts = server::Options { dir: paths.dir, sock: paths.sock, listen, web_listen, pair_ttl: Duration::from_secs(pair_ttl), wait: Some(Duration::from_secs(wait)), reusable_code: false, name: None, screen: unlock::screen() };
            let push = push::configured(&opts.dir);
            server::run(opts, push, &|| crate::STOP.load(Ordering::SeqCst))?;
        }
        Cmd::Install => install::install(&paths)?,
        Cmd::Uninstall => install::uninstall(&paths)?,
        Cmd::Status => match running() {
            Some(s) => print_status(&admin(s, json!({"t": "admin", "cmd": "status"}))?),
            None if store::paired(&paths.dir) => println!("hub: not running (`master-agent hub install` starts it at every login)"),
            None => println!("hub: not running: no paired device (`master-agent hub pair` starts it)"),
        },
        Cmd::Pair { view, web, show_url } => {
            let s = connect(&paths).context("the hub did not start (see hub.log next to the sockets)")?;
            let v = admin(s, json!({"t": "admin", "cmd": "pair", "mode": if view { "view" } else { "control" }}))?;
            let Some(url) = v["pairing"]["url"].as_str() else { bail!("no code: {}", v["error"].as_str().unwrap_or("the hub is not listening")) };
            let links: Vec<&str> = v["pairing"]["web"].as_array().into_iter().flatten().filter_map(|u| u.as_str()).collect();
            let shown = if web {
                let why = v["web_error"].as_str().unwrap_or("the hub gave no browser link (an older hub runs: restart it)");
                links.first().copied().with_context(|| why.to_string())?
            } else {
                url
            };
            println!("{}", crate::remote::qr_ansi(&crate::remote::qr_modules(shown)));
            let what = if web { "Open in a web browser" } else { "Scan in the Master Agent app" };
            println!("{what}: one use, {} s, {}.", v["pairing"]["left_s"], v["pairing"]["mode"].as_str().unwrap_or("?"));
            if web {
                println!("{}\nThe page comes over HTTPS through Tailscale: the browser must be on your tailnet.", links.join("\n"));
            } else if show_url {
                println!("{url}");
            }
        }
        Cmd::Https { state } => match state.as_str() {
            "on" => {
                let host = crate::remote::serve_on(server::WEB_TARGET).map_err(anyhow::Error::msg)?;
                println!("The web page is served at https://{host}/ to your tailnet (kept by Tailscale, certificate included).");
                println!("Pair a browser: `master-agent hub pair --web`. Off again: `master-agent hub https off`.");
            }
            "off" => {
                let was = crate::remote::serve_off(server::WEB_TARGET).map_err(anyhow::Error::msg)?;
                println!("{}", if was { "The web page is no longer served over HTTPS." } else { "The web page was not served: nothing was changed." });
            }
            s => bail!("unknown state {s:?}: on or off"),
        },
        Cmd::Net { net: n } => {
            if net::parse(Some(&n)).is_none() {
                bail!("unknown network {n:?}: lan, tailscale or both");
            }
            print_status(&settle(&paths, json!({"t": "admin", "cmd": "net", "net": n}))?);
        }
        Cmd::Remote { state, device } => {
            let on = match state.as_str() {
                "on" => true,
                "off" => false,
                s => bail!("unknown state {s:?}: on or off"),
            };
            print_status(&settle(&paths, json!({"t": "admin", "cmd": "remote", "on": on, "device": device}))?);
        }
        Cmd::Unlock { set } => {
            print_status(&settle(&paths, json!({"t": "admin", "cmd": "unlock", "on": set == "on"}))?);
        }
        Cmd::Revoke { device } => {
            let msg = if device == "all" { json!({"t": "admin", "cmd": "revoke_all"}) } else { json!({"t": "admin", "cmd": "revoke", "device": device}) };
            print_status(&settle(&paths, msg)?);
        }
        Cmd::Demo { listen } => demo::run(address(&listen)?)?,
    }
    Ok(())
}
