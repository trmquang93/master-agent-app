mod account;
mod ask_resume;
mod cloud_view;
mod commands;
mod handoff;
mod home;
mod hub;
mod reap;
mod restart;
mod restore;
mod resume;
mod update;
mod remote;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use ma_core::{server, Config, Manager};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Parser)]
#[command(name = "master-agent", version, about = "Terminal host for the master-agent skill: the master and its workers in one window, any terminal")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// prefix key: ctrl-] (default), ctrl-space, ctrl-\\, ctrl-<letter>
    #[arg(long, env = "MASTER_AGENT_PREFIX", default_value = "ctrl-]")]
    prefix: String,
    /// write {"sock","token","pid"} here (mode 0600) while running
    #[arg(long)]
    state_file: Option<PathBuf>,
    /// the master's width in percent
    #[arg(long, default_value_t = 55)]
    master_pct: u16,
    /// opt-in master guard: the master may not edit files (Edit/Write/NotebookEdit denied, Bash writes outside /tmp and git writes blocked)
    #[arg(long, global = true, env = "MASTER_AGENT_GUARD_MASTER")]
    guard_master: bool,
    /// start from a restart manifest the last restart left behind (after a failed exec); no path: the newest one. Its age does not matter.
    #[arg(long, value_name = "MANIFEST", num_args = 0..=1, default_missing_value = "")]
    restore: Option<String>,
    /// no update check, download or install in this run (the same as MASTER_AGENT_NO_UPDATE=1)
    #[arg(long, global = true)]
    no_auto_update: bool,
    /// Gone: a window no longer serves a page of its own (phones and browsers pair with the hub, prefix m). The flags are still read and do
    /// nothing, so that a window which was started with them restarts into this version (it runs its command line again).
    #[arg(long, global = true, hide = true, num_args = 0..=1, default_missing_value = "", env = "MASTER_AGENT_REMOTE_WEB")]
    remote_web: Option<String>,
    #[arg(long, global = true, hide = true)]
    remote_web_addr: Option<String>,
    #[arg(long, global = true, hide = true)]
    remote_web_mode: Option<String>,
    #[arg(long, global = true, hide = true)]
    remote_web_net: Option<String>,
    #[arg(long, global = true, hide = true)]
    remote_web_ttl: Option<String>,
    /// the master pane's command (default: the home screen, where you pick a saved start command); everything after --
    #[arg(last = true)]
    claude: Vec<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the core and the control socket without a UI (tests, CI)
    Serve {
        /// no master pane, no daemon files: for tests and CI
        #[arg(long)]
        headless: bool,
        #[arg(long)]
        sock: Option<PathBuf>,
        /// write {"sock","token","pid"} here (mode 0600)
        #[arg(long)]
        state_file: Option<PathBuf>,
        /// the master pane's command (default: the home screen); everything after --
        #[arg(last = true)]
        claude: Vec<String>,
    },
    /// Started by a standalone window's restart (never by hand): takes over its panes, whose master fds come over the descriptor FD
    #[command(hide = true)]
    Adopt {
        #[arg(long)]
        fd: i32,
    },
    /// Open the window on the daemon (started if it is not running): detach with prefix d, the panes keep running
    Attach {
        #[arg(long, env = "MASTER_AGENT_PREFIX", default_value = "ctrl-]")]
        prefix: String,
        #[arg(long, default_value_t = 55)]
        master_pct: u16,
        /// only used when this call starts the daemon: the master pane's command
        #[arg(last = true)]
        claude: Vec<String>,
    },
    /// The phone app's hub: one per Mac, for every window and daemon (pair, install at login)
    Hub {
        #[command(subcommand)]
        cmd: hub::Cmd,
    },
    /// Check for a newer release and install it (the running window is not touched: restart it, Ctrl-] R, to use it). `auto on|off` sets the automatic check.
    Update {
        /// only look: say whether a newer release exists
        #[arg(long)]
        check: bool,
        /// put the binary the last update replaced back
        #[arg(long)]
        rollback: bool,
        /// `auto on` / `auto off`
        args: Vec<String>,
    },
    /// PreToolUse hook of --guard-master: reads the tool call on stdin, exit 2 denies a Bash command that writes files or git
    GuardBash,
    /// The home screen the master pane starts with (saved start commands); writes the command line to run to --out, nothing when the user quits
    #[command(hide = true)]
    Home {
        #[arg(long)]
        out: PathBuf,
    },
    /// The pane that asks whether to resume sessions on another account (the question is in MASTER_AGENT_QUESTION); exit 10 = yes
    #[command(hide = true)]
    AskResume,
    /// Run by claude's hooks: forward the event (stdin JSON) to the pane's master-agent; never fails
    Hook { event: String },
    /// The pane of a cloud worker: shows its claude.ai session from what the reader mod writes
    #[command(hide = true)]
    CloudView { dir: PathBuf },
    /// Run by the master's claude as a background hook (asyncRewake): waits for the window's events, then prints them and exits 2, which wakes claude
    #[command(hide = true)]
    WaitEvents,
    /// The MCP server (stdio) a claude of this window is configured with: the master or worker tools, by the pane it runs in
    Mcp,
    /// Why the master tools are (not) there: claude, window, shim and MCP checks, one line each
    Doctor,
    /// Print what this terminal was detected to support (from the environment only) and exit
    Caps,
    /// Send one raw JSON request to the control socket and print the reply (debugging)
    Ctl {
        json: String,
        #[arg(long)]
        sock: Option<PathBuf>,
    },
}

/// What a window that was asked for `--remote-web` says instead.
const REMOTE_WEB_GONE: &str = "--remote-web is gone: pair a phone or a browser with prefix m (every window at once)";

pub(crate) static STOP: AtomicBool = AtomicBool::new(false);
pub(crate) extern "C" fn on_term(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn random_token() -> Result<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Core + control socket (+ the discovery file): shared by the UI and the headless server.
fn boot(sock: Option<PathBuf>, state_file: &Option<PathBuf>, truecolor: bool) -> Result<(std::sync::Arc<Manager>, PathBuf, String)> {
    boot_with(sock, state_file, Config { truecolor, ..Config::default() })
}

/// Notifications outside the window (ma_core::desktop): on unless `notify = false` in ui.toml (prefix b) or MASTER_AGENT_NO_NOTIFY says no. A debug
/// build, which is what `cargo test` runs, sends none unless MASTER_AGENT_OSASCRIPT names the sender: no test can notify the person at the Mac.
/// The window and the daemon each make one; the file they ask is the same.
fn notifier(m: std::sync::Arc<Manager>) -> std::sync::Arc<ma_core::desktop::Notifier> {
    use ma_core::desktop::{MacOs, Notifier, Outside};
    std::sync::Arc::new(Notifier::new(Outside { m, mac: MacOs::from_env() }, || {
        if ma_update::settings::env_says_no(std::env::var("MASTER_AGENT_NO_NOTIFY").ok().as_deref()) {
            return Some("MASTER_AGENT_NO_NOTIFY is set".into());
        }
        if cfg!(debug_assertions) && std::env::var_os("MASTER_AGENT_OSASCRIPT").map_or(true, |v| v.is_empty()) {
            return Some("a debug build; MASTER_AGENT_OSASCRIPT names a sender".into());
        }
        (!ma_update::settings::on(&ui_prefs_file(), "notify")).then(|| "turned off by the user".into())
    }))
}

/// The tools the control socket answers: the master tools (ma-notes), the worker tools, ask_master / report, behind ma-guard's redaction
/// and user_quote gate (`ma_master::assemble`), with the events lane (lane D) in its slots: events, notify_user, the bus, delivery to the master pane,
/// the PR lane and the timers. What nobody routed is answered by the stub.
pub(crate) fn tool_layer(m: &std::sync::Arc<Manager>) -> std::sync::Arc<dyn ma_proto::tool::ToolLayer> {
    let project = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let stub = std::sync::Arc::new(ma_mcp::stub::StubTools::new(m.clone()));
    let events = ma_master::EventsLayer::for_daemon(m.clone(), project.clone());
    let mut opts = ma_master::MasterOpts::new(project, Some(m.cfg.exe.clone()));
    opts.worker_cfg = Some(ma_master::WorkerCfg { prefs: Some(ui_prefs_file()), accounts: Some(std::sync::Arc::new(account::saved_account)), ..Default::default() });
    let assembled = ma_master::assemble(m.clone(), opts, events.slots(), stub);
    events.attach(&assembled);
    events.set_notifier(notifier(m.clone()));
    events.start();
    // the open items of the master's focus, for the board: one thread that only reads (standalone window, daemon and `serve` all come through here)
    assembled.items.start();
    let workers = assembled.workers.clone();
    let pictures = std::sync::Arc::new(remote::pics::ShowPicture(m.clone()));
    let router: std::sync::Arc<dyn ma_proto::tool::ToolLayer> = std::sync::Arc::new(assembled.router.route(&["show_picture"], pictures));
    let _ = restart::TOOLS.set(restart::Tools { workers, events });
    router
}

fn boot_with(sock: Option<PathBuf>, state_file: &Option<PathBuf>, base: Config) -> Result<(std::sync::Arc<Manager>, PathBuf, String)> {
    let sock = sock.unwrap_or_else(|| server::socket_dir().join(format!("{}.sock", std::process::id())));
    let token = random_token()?;
    let m = Manager::new(Config { sock: Some(sock.clone()), token: Some(token.clone()), wake_events: wake_events(), ..base });
    let listener = server::bind(&sock).with_context(|| format!("bind {}", sock.display()))?;
    server::serve_with(m.clone(), listener, tool_layer(&m));
    if let Some(f) = state_file {
        let tmp = f.with_extension("tmp");
        std::fs::write(&tmp, json!({"sock": sock, "token": token, "pid": std::process::id()}).to_string())?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&tmp, f)?;
    }
    Ok((m, sock, token))
}

fn parse_prefix(s: &str) -> Result<u8> {
    let s = s.to_lowercase();
    let k = s.strip_prefix("ctrl-").unwrap_or(&s);
    Ok(match k {
        "space" | "@" => 0,
        "]" => 0x1d,
        "\\" => 0x1c,
        "^" => 0x1e,
        "_" => 0x1f,
        c if c.len() == 1 && c.as_bytes()[0].is_ascii_lowercase() => c.as_bytes()[0] - b'a' + 1,
        _ => bail!("unknown prefix {s:?}: use ctrl-], ctrl-space, ctrl-\\ or ctrl-<letter>"),
    })
}

fn serve(sock: Option<PathBuf>, state_file: Option<PathBuf>) -> Result<()> {
    unsafe {
        libc::signal(libc::SIGTERM, on_term as *const () as usize);
        libc::signal(libc::SIGINT, on_term as *const () as usize);
    }
    let (_m, sock, _token) = boot(sock, &state_file, true)?;
    while !STOP.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(&sock);
    if let Some(f) = &state_file {
        let _ = std::fs::remove_file(f);
    }
    Ok(())
}

/// Forwards the event to the pane's window. Never fails and prints nothing, unless the window's tool layer answers with a reply
/// (ma_proto::tool::HookReply): then its stdout / stderr are printed and its exit code is ours (2 = claude blocks the action).
fn hook(event: String) -> i32 {
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).ok();
    send_hook(&event, serde_json::from_str(&raw).unwrap_or(Value::Null))
}

/// One hook of this pane to its window; also what the pane of a cloud worker tells the window with.
pub(crate) fn send_hook(event: &str, payload: Value) -> i32 {
    (|| -> Result<i32> {
        let sock = std::env::var("MASTER_AGENT_SOCK")?;
        let pane: u32 = std::env::var("MASTER_AGENT_PANE")?.parse()?;
        // the socket may be absent for a moment (its daemon between two lives of it): wait for it, inside the 2 s the hook has in all
        let began = std::time::Instant::now();
        let mut line = String::new();
        loop {
            let mut s = ma_mcp::client::connect_retry(std::path::Path::new(&sock), ma_mcp::client::CONNECT_BUDGET)?;
            s.set_read_timeout(Some(Duration::from_secs(2).saturating_sub(began.elapsed()).max(Duration::from_millis(800))))?;
            s.set_write_timeout(Some(Duration::from_millis(500)))?;
            writeln!(s, "{}", json!({"id": 0, "op": "hook", "pane": pane, "event": event, "payload": payload}))?;
            line.clear();
            BufReader::new(s).read_line(&mut line).ok();
            // "send it again": the window was handing its panes to a daemon and did not look at it (code handoff); the daemon takes it
            let again = serde_json::from_str::<Value>(&line).map_or(false, |v| v["code"] == "handoff");
            if !again || began.elapsed() > Duration::from_millis(1800) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let answer = serde_json::from_str::<Value>(&line).unwrap_or(Value::Null);
        // the master's own hook, at a session start or a prompt: the window also wants to know which account this claude is signed in to
        let account = answer["account"] == true;
        let reply = serde_json::from_value::<ma_proto::tool::HookReply>(answer["reply"].clone()).ok();
        let exit = match reply {
            Some(r) => {
                if let Some(o) = r.stdout {
                    print!("{o}");
                    std::io::stdout().flush().ok();
                }
                if let Some(e) = r.stderr {
                    eprint!("{e}");
                }
                r.exit
            }
            None => 0,
        };
        // after the event itself: the window never waits for `auth status` to see that a turn began
        if account && exit == 0 && !payload["agent_id"].is_string() {
            account_check(&sock, pane, &event, &payload);
        }
        Ok(exit)
    })()
    .unwrap_or(0)
}

/// The claude this window started, set on the master's claude for its hooks: claude itself does not tell them which executable runs them.
const ENV_CLAUDE: &str = "MASTER_AGENT_CLAUDE";

/// Tell the window which account this claude is signed in to (the hook runs in claude's own environment). Silent when it cannot be told.
fn account_check(sock: &str, pane: u32, event: &str, payload: &Value) {
    // the executable claude names (not every claude does), else the one the window started; with neither nothing is asked
    let Some(claude) = ["CLAUDE_CODE_EXECPATH", ENV_CLAUDE].iter().find_map(|k| std::env::var_os(k).filter(|c| !c.is_empty())) else { return };
    let mut c = std::process::Command::new(claude);
    c.args(["auth", "status"]);
    let Some(who) = ma_core::account::run_status(c, Duration::from_secs(5)).and_then(|s| s.who) else { return };
    let said = json!({"account": who.json(), "of": event, "session_id": payload["session_id"], "transcript_path": payload["transcript_path"]});
    let _ = (|| -> Result<()> {
        let mut s = ma_mcp::client::connect_retry(std::path::Path::new(sock), ma_mcp::client::CONNECT_BUDGET)?;
        // (the window may close workers before it answers)
        s.set_read_timeout(Some(Duration::from_secs(20)))?;
        s.set_write_timeout(Some(Duration::from_millis(500)))?;
        writeln!(s, "{}", json!({"id": 0, "op": "hook", "pane": pane, "event": ma_proto::tool::ACCOUNT_CHECK, "payload": said}))?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line)?;
        let v: Value = serde_json::from_str(&line)?;
        if let Some(o) = v["reply"]["stdout"].as_str() {
            print!("{o}");
            std::io::stdout().flush().ok();
        }
        Ok(())
    })();
}

/// The background hook of the master's claude. Every way out but a message is silent (exit 0): the window then types its events.
fn wait_events() -> i32 {
    let claude = std::os::unix::process::parent_id();
    let env = |k: &str| std::env::var(k).ok();
    let (Some(sock), Some(pane)) = (env("MASTER_AGENT_SOCK"), env("MASTER_AGENT_PANE").and_then(|p| p.parse::<u32>().ok())) else { return 0 };
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).ok();
    if claude <= 1 {
        return 0; // it ended already
    }
    if serde_json::from_str::<Value>(&raw).is_ok_and(|p| p["agent_id"].is_string()) {
        return 0; // a subagent's hook would wake the subagent
    }
    let ask = |first: bool| -> Result<Value> {
        let mut s = ma_mcp::client::connect_retry(std::path::Path::new(&sock), ma_mcp::client::CONNECT_BUDGET)?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        s.set_write_timeout(Some(Duration::from_millis(500)))?;
        let payload = json!({"pid": std::process::id(), "claude": claude, "first": first});
        writeln!(s, "{}", json!({"id": 0, "op": "hook", "pane": pane, "event": ma_proto::tool::WAIT_EVENTS, "payload": payload}))?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    };
    let (mut first, mut heard) = (true, std::time::Instant::now());
    // claude is gone, or the window is (a restart takes seconds): leave
    while std::os::unix::process::parent_id() == claude && heard.elapsed() < Duration::from_secs(60) {
        match ask(first) {
            Ok(v) => {
                if let Ok(r) = serde_json::from_value::<ma_proto::tool::HookReply>(v["reply"].clone()) {
                    eprint!("{}", r.stderr.unwrap_or_default());
                    return r.exit;
                }
                if v["ok"] == true {
                    (first, heard) = (false, std::time::Instant::now());
                }
                std::thread::sleep(Duration::from_millis(100)); // not ok: the panes are being handed to a daemon, or the pane is gone
            }
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
    0
}

/// Events wake the master's claude (see `Manager::master_hook_settings`) unless `wake_events = false` in ui.toml: then they are typed.
pub(crate) fn wake_events() -> bool {
    ma_update::settings::on(&ui_prefs_file(), "wake_events")
}

/// ui.toml next to commands.toml: the window's one saved choice (grid / dashboard).
pub(crate) fn ui_prefs_file() -> PathBuf {
    commands::config_path(&|k| std::env::var(k).ok()).with_file_name("ui.toml")
}

/// Is this the first window ever on this Mac: no ui.toml, no commands file and no saved work (so whoever already uses it keeps their layout)?
/// Said once: the answer leaves a mark in ui.toml, which is not a choice of layout. `MASTER_AGENT_NO_ONBOARD`: never (the tests).
fn take_first_run(get: &dyn Fn(&str) -> Option<String>) -> bool {
    let ui = ui_prefs_file();
    if get("MASTER_AGENT_NO_ONBOARD").is_some_and(|v| !v.is_empty()) || ui.exists() || commands::config_path(get).exists() || resume::state_dir(get).exists() {
        return false;
    }
    // (a folder that cannot be written would make every start the first one: then there is none)
    ma_update::settings::set(&ui, "seen", "true").is_ok()
}

/// The home screen's Quit: end the window (and every pane) through the control socket the pane was started with.
fn home_cmd(out: PathBuf) -> Result<()> {
    let store = commands::Store::load(commands::config_path(&|k| std::env::var(k).ok()));
    // saved work of this folder that no window has any more: offered as the first choice, never started by itself
    let offer = resume::offer(&resume::state_dir(&resume::env_get), &resume::current_folder(), restart::now(), &store);
    match home::run(store, offer, &mut resume_last_work)? {
        home::Choice::Run(line) => home::write_choice(&out, &line, None)?,
        home::Choice::Resume { line, sid } => home::write_choice(&out, &line, Some(&sid))?,
        home::Choice::Quit => {
            let _ = std::fs::remove_file(&out);
            if std::env::var_os("MASTER_AGENT_SOCK").is_some() {
                let _ = ctl_call(r#"{"op":"shutdown"}"#, None);
            }
        }
    }
    Ok(())
}

/// The home screen's "Resume the last work": the window (it owns the workers and the saved state) brings the workers back and says what it did.
fn resume_last_work() -> Result<home::Resumed, String> {
    let reply = ctl_call(r#"{"op":"resume_last"}"#, None).map_err(|e| format!("the window did not answer: {e}"))?;
    let v: Value = serde_json::from_str(&reply).map_err(|e| e.to_string())?;
    if v["ok"] != true {
        return Err(v["error"].as_str().unwrap_or("the window refused").to_string());
    }
    let s = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
    Ok(home::Resumed { sid: s("sid"), line: s("line"), switched: v["switched"] == true, asked: v["asked"] == true, workers: v["workers"].as_array().map(|w| w.iter().filter_map(|n| n.as_str().map(String::from)).collect()).unwrap_or_default() })
}

fn ctl(raw: String, sock: Option<PathBuf>) -> Result<()> {
    println!("{}", ctl_call(&raw, sock)?);
    Ok(())
}

fn ctl_call(raw: &str, sock: Option<PathBuf>) -> Result<String> {
    let sock = sock.map(|p| p.display().to_string()).or_else(|| std::env::var("MASTER_AGENT_SOCK").ok()).context("no --sock and no MASTER_AGENT_SOCK")?;
    let mut s = UnixStream::connect(&sock)?;
    let mut r = BufReader::new(s.try_clone()?);
    writeln!(s, "{}", json!({"id": 0, "op": "hello", "proto": ma_proto::PROTO, "token": std::env::var("MASTER_AGENT_TOKEN").ok(), "version": env!("CARGO_PKG_VERSION")}))?;
    let mut line = String::new();
    r.read_line(&mut line)?;
    if !serde_json::from_str::<Value>(&line)?["ok"].as_bool().unwrap_or(false) {
        bail!("hello refused: {}", line.trim());
    }
    writeln!(s, "{raw}")?;
    line.clear();
    r.read_line(&mut line)?;
    Ok(line.trim().to_string())
}

fn main() -> Result<()> {
    // the claude shim's helper takes claude's own arguments verbatim (flags included): no clap
    let raw: Vec<String> = std::env::args().collect();
    if raw.get(1).map(String::as_str) == Some("claude-shim") && raw.len() > 2 {
        claude_shim(&raw[2], &raw[3..]);
    }
    let cli = Cli::parse();
    if cli.remote_web.is_some() {
        eprintln!("{REMOTE_WEB_GONE}");
    }
    take_daemon_slot(); // before anything that asks a daemon
    reap::start_from_env();
    if cli.guard_master {
        // the shim and spawn_master read the variable, and the daemon and the master pane inherit it
        std::env::set_var(ma_guard::master_guard::ENV_VAR, "1");
    }
    if let Some(p) = &cli.restore {
        match restart::restore_flag_path(p) {
            Some(path) => {
                std::env::set_var(restart::ENV_MANIFEST, path);
                std::env::set_var(restart::ENV_NO_TTL, "1");
            }
            None => {
                eprintln!("--restore: no restart manifest found in {}", ma_core::server::socket_dir().display());
                std::process::exit(2);
            }
        }
    }
    match cli.cmd {
        Some(Cmd::Serve { headless, sock, state_file, claude }) => {
            if headless {
                serve(sock, state_file)
            } else {
                daemon(claude, cli.no_auto_update)
            }
        }
        Some(Cmd::Adopt { fd }) => handoff::adopt_cmd(fd),
        Some(Cmd::Attach { prefix, master_pct, claude }) => attach_cmd(prefix, master_pct, claude, cli.no_auto_update),
        Some(Cmd::Hook { event }) => std::process::exit(hook(event)),
        Some(Cmd::CloudView { dir }) => std::process::exit(cloud_view::run(&dir)),
        Some(Cmd::WaitEvents) => std::process::exit(wait_events()),
        Some(Cmd::AskResume) => std::process::exit(ask_resume::run()),
        Some(Cmd::Update { check, rollback, args }) => std::process::exit(update::run(cli.no_auto_update, check, rollback, &args)),
        Some(Cmd::Home { out }) => home_cmd(out),
        Some(Cmd::Hub { cmd }) => hub::run(cmd),
        Some(Cmd::Ctl { json, sock }) => ctl(json, sock),
        Some(Cmd::Mcp) => std::process::exit(ma_mcp::stdio::run()),
        Some(Cmd::GuardBash) => std::process::exit(ma_guard::master_guard::hook_main()),
        Some(Cmd::Doctor) => std::process::exit(ma_mcp::doctor::run(&std::env::current_exe()?)),
        Some(Cmd::Caps) => match ma_ui::caps::from_env() {
            Ok(c) => {
                println!("CAPS depth={:?} mouse={} paste={} osc52={} ssh={} tmux={} profile={}", c.depth, c.mouse, c.paste, c.osc52, c.ssh, c.tmux, c.profile);
                Ok(())
            }
            Err(e) => {
                println!("ERROR {e}");
                std::process::exit(2)
            }
        },
        None => ui(cli),
    }
}

/// The master pane without `-- <cmd>`: the home screen (`master-agent home`, see home.rs) asks what to start, the choice runs in this folder
/// through the user's interactive shell (so aliases, accounts and flags work), and the home screen comes back when it ends. Never runs
/// claude unasked. $0 = name, $1 = the shell, $2 = this executable (the home screen; reports SessionEnd after each run, so a killed claude
/// does not leave a stale "busy"), $3 = the file the home screen writes the chosen command line to (no line = the user quit).
/// $4 = a PATH prefix (path_prefix) put in front of the command: the shell's rc runs before the command and may put its own `claude` first.
/// If the home screen cannot start, a plain prompt takes its place.
const PROMPT_SCRIPT: &str = r#"trap : INT
while :; do
  # a killed program may leave the tty raw and its terminal modes on
  stty sane 2>/dev/null; printf '\033[0m\033[?25h\033[?1049l\033[?2004l\033[?1000l\033[?1002l\033[?1003l\033[?1006l'
  # push what the last command left into the scrollback: an old screen must not look like a live one
  n=$(stty size 2>/dev/null | cut -d' ' -f1); i=0; n=$(( ${n:-50} * 2 ))
  while [ "$i" -lt "$n" ]; do printf '\n'; i=$((i+1)); done; printf '\033[H'
  rm -f "$3"
  # the window reads this title to know the home screen is up (ma_core::HOME_TITLE); a restart's saved line skips the home screen
  [ -n "$MASTER_AGENT_RESUME_LINE" ] || printf '\033]2;master-agent: home\007'
  if [ -n "$MASTER_AGENT_RESUME_LINE" ]; then
    # a restart: the command the old window ran (with --resume), once, without asking
    cmd=$MASTER_AGENT_RESUME_LINE; unset MASTER_AGENT_RESUME_LINE
    # the choice file holds the plain command again: the next restart, and the saved state, read it from there
    printf '%s\n' "${cmd% --resume *}" > "$3"
  elif "$2" home --out "$3"; then
    [ -s "$3" ] || exit 0
    # first line: the command; a second line (Resume the last work) is what is added to it: --resume <session>
    cmd=$(sed 1q "$3"); more=$(sed -n 2p "$3")
    [ -z "$more" ] || cmd="$cmd $more"
  else
    printf '\n  master-agent: the home screen did not start. Type the command to run, then Enter\n\n> '
    IFS= read -r cmd || { r=$?; [ "$r" -gt 128 ] && continue; exit 0; }
    [ -n "$cmd" ] || continue
  fi
  printf '\033]2;master-agent\007'
  "$1" -ic "$4$cmd"
  # said at once: until it is, the window takes what is left on the screen for the program that ran
  printf '\033]2;master-agent: home\007'
  "$2" hook SessionEnd </dev/null
done"#;

fn user_shell() -> String {
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into())
}

fn default_master_argv(exe: &std::path::Path, choice: &std::path::Path, path_prefix: &str) -> Vec<String> {
    let shell = user_shell();
    vec!["/bin/sh".into(), "-c".into(), PROMPT_SCRIPT.into(), "master-agent".into(), shell, exe.display().to_string(), choice.display().to_string(), path_prefix.into()]
}

/// The shell text that puts the window's shim dir first on PATH again, to run right before the user's command: an interactive shell reads its rc
/// (`export PATH="$HOME/.local/bin:$PATH"`) after the PATH the window set, so a `claude` there would otherwise win over the shim. Empty for a
/// shell whose syntax is not known (the command then runs as the user wrote it; `master-agent doctor` shows the shim is not first).
fn path_prefix(shell: &str, shim: &std::path::Path) -> String {
    let dir = shim.display().to_string();
    match shell.rsplit('/').next().unwrap_or("") {
        "zsh" | "bash" | "sh" | "dash" | "ksh" => format!("export PATH='{}':\"$PATH\"; ", dir.replace('\'', r"'\''")),
        "fish" => format!("set -gx PATH '{}' $PATH; ", dir.replace('\\', r"\\").replace('\'', r"\'")),
        _ => String::new(),
    }
}

/// A `claude` first on the pane's PATH that gives the claude the typed command starts (an alias, a function, another folder's flags)
/// what a spawned one has: the window's hooks, the `master` MCP server and its allow rule (`claude-shim` below merges them into the
/// user's own `--settings` and keeps their own `--mcp-config`). Without this executable it is a plain pass-through.
fn make_shim(dir: &std::path::Path, exe: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let f = dir.join("claude");
    let q = format!("'{}'", exe.display().to_string().replace('\'', r"'\''"));
    std::fs::write(
        &f,
        format!(
            r#"#!/bin/sh
self=${{0%/*}}
real=
oldifs=$IFS; IFS=:
for d in $PATH; do
  [ "$d" = "$self" ] && continue
  [ -x "$d/claude" ] && [ ! -d "$d/claude" ] && {{ real="$d/claude"; break; }}
done
IFS=$oldifs
[ -n "$real" ] || {{ echo "claude: command not found" >&2; exit 127; }}
[ -x {q} ] && exec {q} claude-shim "$real" "$@"
exec "$real" "$@"
"#
        ),
    )?;
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// `master-agent claude-shim <real claude> <claude's arguments>`: exec the real claude with the window's flags added
/// (ma_mcp::inject). Never fails to start claude: on any error it runs it with the arguments as given.
fn claude_shim(real: &str, args: &[String]) -> ! {
    let hooks = std::env::var("MASTER_AGENT_SETTINGS").ok().filter(|s| !s.is_empty());
    let args = match std::env::current_exe() {
        Ok(exe) => {
            let args = ma_guard::finish_args(ma_mcp::inject::inject_args(args, hooks.as_deref(), &exe));
            // the master only: it is what reads the logs of cloud workers
            if hooks.is_some() { ma_mcp::inject::add_cloud_reader(args, &cloud_reader_dir()) } else { args }
        }
        Err(_) => args.to_vec(),
    };
    let mut claude = std::process::Command::new(real);
    // a claude that this one starts in its Bash is not the master: it must not get the master's hooks (it would take its events)
    claude.args(&args).env_remove("MASTER_AGENT_SETTINGS");
    if hooks.is_some() {
        claude.env(ENV_CLAUDE, real);
    }
    let e = std::os::unix::process::CommandExt::exec(&mut claude);
    eprintln!("claude: cannot start {real}: {e}");
    std::process::exit(127)
}

fn cloud_reader_dir() -> PathBuf {
    server::socket_dir().join("cloud-reader")
}

/// `codex` as the master: the window's profile (`-p master-agent`) and `--no-daemon`, unless the command already names them.
fn codex_master_argv(argv: &[String]) -> Vec<String> {
    let has = |flag: &str| argv.iter().skip(1).any(|a| a == flag || a.starts_with(&format!("{flag}=")));
    let mut extra: Vec<String> = vec![];
    if !has("-p") && !has("--profile") {
        extra.extend(["-p".to_string(), ma_agent::codex::profile::PROFILE.to_string()]);
    }
    if !has("--no-daemon") {
        extra.push("--no-daemon".into());
    }
    let mut out = vec![argv[0].clone()];
    out.extend(extra);
    out.extend(argv.iter().skip(1).cloned());
    out
}

/// Spawn the master pane: `-- <cmd>` as given, or the prompt that asks for the claude command. Returns the pane id and the shim dir (to remove at the end).
fn spawn_master(m: &std::sync::Arc<Manager>, claude: &[String], size: (u16, u16)) -> Result<(u32, Option<PathBuf>, bool)> {
    let ask = claude.is_empty();
    let shim = server::socket_dir().join(format!("shim-{}", std::process::id()));
    let mut argv = if ask {
        default_master_argv(&m.cfg.exe, &shim.join("home-choice"), &path_prefix(&user_shell(), &shim))
    } else {
        claude.to_vec()
    };
    // without it cloud workers still run; their panes say that the result cannot be read here
    if let Err(e) = ma_mcp::inject::write_cloud_reader(&cloud_reader_dir()) {
        eprintln!("cloud reader mod not written: {e}");
    }
    let prog = claude.first().and_then(|p| std::path::Path::new(p).file_name().and_then(|n| n.to_str())).unwrap_or("");
    let is_claude = prog == "claude";
    let is_codex = prog == "codex";
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    // hooks tell the window exactly when the master works / waits (and give the transcript overlay its file)
    if is_claude {
        // the window's hooks, the master MCP server and its allow rule, merged into the user's own --settings / --mcp-config
        let rest = ma_guard::finish_args(ma_mcp::inject::inject_args(&argv[1..], Some(&m.master_hook_settings()), &m.cfg.exe));
        let rest = ma_mcp::inject::add_cloud_reader(rest, &cloud_reader_dir());
        argv.truncate(1);
        argv.extend(rest);
        env.insert(ENV_CLAUDE.into(), argv[0].clone());
    }
    let session = if is_codex {
        // Codex reads its hooks and the master MCP server from the window's own profile file; the user's config.toml is not written
        let codex = vec![argv[0].clone()];
        ma_agent::codex::profile::ensure(&codex, &m.cfg.exe, &env).map_err(|e| anyhow::anyhow!("cannot set up Codex as the master: {e}"))?;
        argv = codex_master_argv(&argv);
        Some(random_token()?)
    } else {
        None
    };
    if ask {
        make_shim(&shim, &m.cfg.exe)?;
        env.insert("PATH".into(), format!("{}:{}", shim.display(), env.get("PATH").cloned().unwrap_or_else(|| "/usr/bin:/bin".into())));
        env.insert("MASTER_AGENT_SETTINGS".into(), m.master_hook_settings());
    }
    // a project folder with no git gets its notes folder and config when the master opens here (Claude and Codex alike);
    // the home folder and "/" refuse, and the window shows the user why and what to do
    let cwd_path = std::env::current_dir()?;
    *m.notes_refusal.lock().unwrap() = ma_master::master_notes::ensure_for_master(&cwd_path).err();
    let cwd = cwd_path.display().to_string();
    let agent = if is_codex { ma_proto::AgentKind::Codex } else { ma_proto::AgentKind::Claude };
    let pane = m
        .spawn(ma_proto::SpawnReq { name: "master".into(), argv, cwd, env, rows: Some(size.0), cols: Some(size.1), on_exit: None, agent, session, ..Default::default() })
        .map_err(|e| anyhow::anyhow!("cannot start the master: {}", e.msg))?;
    Ok((pane.id, ask.then_some(shim), ask))
}

pub(crate) fn shared_colors(c: ma_core::palette::TermColors) -> std::sync::Arc<std::sync::RwLock<ma_core::palette::TermColors>> {
    std::sync::Arc::new(std::sync::RwLock::new(c))
}

/// What the master-pane child is told about the terminal: the colour support of the real one (TERM only differs from
/// xterm-256color when the real terminal has no 256 colours, so the child does not print more than it can show).
fn child_term_config(caps: &ma_ui::caps::Caps, get: &dyn Fn(&str) -> Option<String>) -> Config {
    use ma_ui::caps::Depth;
    let outer = get("TERM").unwrap_or_default();
    let colorterm = get("COLORTERM").map(|v| v.to_lowercase()).filter(|v| v == "truecolor" || v == "24bit");
    let term = (caps.depth == Depth::C16).then(|| if outer.contains("256color") { "xterm".to_string() } else { outer });
    Config { truecolor: caps.depth == Depth::True, hyperlinks: caps.osc8, colorterm, term, ..Config::default() }
}

fn ui(cli: Cli) -> Result<()> {
    let caps = match ma_ui::caps::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR {e}");
            std::process::exit(2);
        }
    };
    let prefix = parse_prefix(&cli.prefix)?;
    let first_run = take_first_run(&|k| std::env::var(k).ok());
    let base = child_term_config(&caps, &|k| std::env::var(k).ok());
    let (m, sock, token) = boot_with(None, &cli.state_file, Config { colors: shared_colors(ma_ui::termprobe::probe()), ..base })?;
    let size = ratatui::crossterm::terminal::size().map(|(c, r)| (r.saturating_sub(2).max(5), c)).unwrap_or((24, 80));
    let mut restarted = restart::take_from_env();
    let ask_account = restarted.as_mut().and_then(|mf| account::gate(&m, &cli.claude, mf).ask);
    let mut restore_ui = restart::take_ui_from_env();
    let mut notice = restart::take_note().or_else(|| cli.remote_web.is_some().then(|| REMOTE_WEB_GONE.to_string()));
    if let Some(n) = &notice {
        let _ = restore::NOTE.set(n.clone());
    }
    let claude = restart::master_argv(&cli.claude, restarted.as_ref());
    let (master, shim, ask) = spawn_master(&m, &claude, size)?;
    restart::spawn_done();
    m.master.store(master, Ordering::SeqCst);
    // (before the saved state starts: it is not written while the question is open)
    if let Some(a) = ask_account {
        a.run(&m);
    }
    account::install(&m, shim.as_deref());
    update::start(&m, cli.no_auto_update);
    hub::link::start(m.clone());
    if let Some(shim) = shim.clone() {
        resume::start(&m, shim, restarted.as_ref(), None);
    }
    if let Some(mf) = restarted {
        restore::after_boot(m.clone(), mf, restore::Mode::Restart);
    }
    let notifier = notifier(m.clone());
    let panel = hub::panel::Panel::new();
    let (r, ui_file) = loop {
        let r = ma_ui::run(m.clone(), ma_ui::UiOpts { prefix, master, caps: caps.clone(), col_pct: cli.master_pct.clamp(20, 80), ask_master: ask, can_restart: Some(std::sync::Arc::new(restart::preflight)), arrange_file: Some(ui_prefs_file()), restore_ui: restore_ui.take(), notice: notice.take(), refusal: m.notes_refusal.lock().unwrap().clone(), hub: Some(panel.clone()), notifier: Some(notifier.clone()), first_run });
        let window = matches!(r, Ok(ma_ui::Exit::RestartWindow));
        let layout = if window { m.ui_state.lock().unwrap().clone() } else { None };
        let ui_file = if window || matches!(r, Ok(ma_ui::Exit::Restart)) { save_ui_state(&m) } else { None };
        // a terminal that is gone has no window to hand the panes to
        if !window || ma_ui::outertty::gone() {
            break (r, ui_file);
        }
        // prefix R, y: the panes are not ended. They go to a daemon (own process), this process becomes its window
        let w = handoff::Window { sock: sock.clone(), token: token.clone(), shim: shim.clone(), state_file: cli.state_file.clone(), no_update: cli.no_auto_update };
        match handoff::hand_over(&m, &w) {
            Err(handoff::Refused::Kept(why)) => {
                // the panes could not be frozen (one stays too slow): nothing was touched, so nothing is ended. The window goes on as it was, says
                // why, and R asks again. (Restarting every pane here would cut the turns that run in them, for a restart that was meant to keep them.)
                eprintln!("handoff: {why}");
                if let Some(f) = &ui_file {
                    let _ = std::fs::remove_file(f);
                }
                m.draining.store(false, Ordering::SeqCst);
                ma_ui::app::forget_input_and_signals();
                restore_ui = layout;
                notice = Some(format!("restart not done: {why}; every pane keeps running here, R tries again"));
                if ma_ui::outertty::gone() {
                    break (r, None);
                }
                continue;
            }
            Ok((daemon_pid, children, slot)) => {
                let mut args: Vec<std::ffi::OsString> = vec!["attach".into(), "--prefix".into(), cli.prefix.clone().into(), "--master-pct".into(), cli.master_pct.to_string().into()];
                if cli.no_auto_update {
                    args.push("--no-auto-update".into());
                }
                if !cli.claude.is_empty() {
                    args.push("--".into());
                    args.extend(cli.claude.iter().map(Into::into));
                }
                if ma_ui::outertty::gone() {
                    return Ok(()); // the daemon has the panes; there is no terminal left to start its window in
                }
                let note = format!("restarted: panes handed to a daemon (pid {daemon_pid}), still running; closing this terminal keeps them");
                // another daemon holds daemon.json: say how these panes are reached again
                let note = slot.as_ref().map_or(note, |s| format!("restarted: panes keep running (daemon pid {daemon_pid}); reattach: {ENV_DAEMON_SLOT}={s} master-agent attach"));
                let reap = children.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(",");
                return Err(restart::exec_attach(ui_file.as_deref(), args, &note, &reap, slot.as_deref()));
            }
            Err(why) => {
                eprintln!("handoff: {why}");
                // never silently: the panes are restarted the way they always were, and the new window says why
                std::env::set_var(restart::ENV_NOTE, format!("panes not kept: {}", why.to_string().chars().take(70).collect::<String>()));
            }
        }
        break (r, ui_file);
    };
    let window = matches!(r, Ok(ma_ui::Exit::RestartWindow));
    // a restart leaves the panes to us: end them (and write what the next start needs) before the same binary runs again. A terminal that is gone
    // meanwhile has nothing to start again in: the panes are only ended
    let asked = window || matches!(r, Ok(ma_ui::Exit::Restart));
    let restart = asked && !ma_ui::outertty::gone();
    let manifest = if restart { Some(wind_down(&m, true, shim.as_deref())) } else { None };
    if asked && !restart {
        wind_down(&m, false, shim.as_deref());
    }
    let _ = std::fs::remove_file(&sock);
    if let Some(s) = shim {
        let _ = std::fs::remove_dir_all(s);
    }
    if let Some(f) = &cli.state_file {
        let _ = std::fs::remove_file(f);
    }
    if let Some(path) = manifest {
        return Err(restart::exec_again(path.as_deref(), ui_file.as_deref()));
    }
    r.map(|_| ())
}

/// The layout the UI left in the manager when it ended for a restart, in a file of its own (0600) for the next start of this process.
fn save_ui_state(m: &std::sync::Arc<Manager>) -> Option<PathBuf> {
    let st = m.ui_state.lock().unwrap().take()?;
    let path = restart::ui_path(std::process::id());
    restart::write_ui(&path, &st).ok().map(|_| path)
}

/// End every pane at once (SIGTERM, claude exits cleanly): quit and restart of the daemon, and the standalone restart. The shutdown flag goes up first,
/// so the worker watchers stay quiet (no "pane ended" events for what we end). With `restart`, the manifest the next start needs is written
/// before the panes end (their state is read from them); its path is returned.
fn wind_down(m: &std::sync::Arc<Manager>, restart: bool, shim: Option<&std::path::Path>) -> Option<PathBuf> {
    m.quitting(); // the saved state ("Resume the last work") is written while the panes still run
    m.shutdown.store(true, Ordering::SeqCst);
    let manifest = restart.then(|| {
        let workers = restart::TOOLS.get().map(|t| t.workers.snapshot_workers()).unwrap_or_default();
        let path = restart::manifest_path(std::process::id());
        match restart::write_manifest(&path, &restart::snapshot(m, workers, shim)) {
            Ok(()) => Some(path),
            Err(e) => {
                eprintln!("restart: cannot write {}: {e}; the master starts fresh", path.display());
                None
            }
        }
    });
    let handles: Vec<_> = m.panes().into_iter().map(|p| std::thread::spawn(move || p.kill(true))).collect();
    for h in handles {
        let _ = h.join();
    }
    manifest.flatten()
}

// ---- the daemon: panes live here, the window is a client ---------------------------------------------------------

/// Which daemon this process belongs to: unset for the first one of this user. A window that hands its panes over while that one runs gives
/// its daemon files of its own (daemon-<slot>.json and .sock), and everything started for those panes is told the slot.
pub(crate) const ENV_DAEMON_SLOT: &str = "MASTER_AGENT_DAEMON_SLOT";
static DAEMON_SLOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Read once and removed: a pane must not inherit it.
fn take_daemon_slot() {
    if let Some(s) = std::env::var(ENV_DAEMON_SLOT).ok().filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
        let _ = DAEMON_SLOT.set(s);
    }
    std::env::remove_var(ENV_DAEMON_SLOT);
}

pub(crate) fn daemon_slot() -> Option<&'static str> {
    DAEMON_SLOT.get().map(String::as_str)
}

/// (socket, state file) of a daemon slot.
pub(crate) fn slot_files(slot: Option<&str>) -> (PathBuf, PathBuf) {
    let d = server::socket_dir();
    let name = slot.map_or_else(|| "daemon".to_string(), |s| format!("daemon-{s}"));
    (d.join(format!("{name}.sock")), d.join(format!("{name}.json")))
}

pub(crate) fn daemon_files() -> (PathBuf, PathBuf) {
    slot_files(daemon_slot())
}

fn daemon(claude: Vec<String>, no_update: bool) -> Result<()> {
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN); // a closed window or a dropped ssh must not end the panes
        libc::signal(libc::SIGTERM, on_term as *const () as usize);
        libc::signal(libc::SIGINT, on_term as *const () as usize);
    }
    let (sock, state) = daemon_files();
    // the daemon was started from the window's terminal and has its environment (and its probed colours in MASTER_AGENT_COLORS)
    let mut base = match ma_ui::caps::from_env() {
        Ok(caps) => child_term_config(&caps, &|k| std::env::var(k).ok()),
        Err(_) => Config::default(),
    };
    if let Ok(v) = std::env::var("MASTER_AGENT_TRUECOLOR") {
        base.truecolor = v != "0";
    }
    if let Some(c) = std::env::var("MASTER_AGENT_COLORS").ok().and_then(|v| serde_json::from_str(&v).ok()) {
        base.colors = shared_colors(c);
    }
    let (m, sock, _) = boot_with(Some(sock), &Some(state.clone()), base)?;
    let mut restarted = restart::take_from_env();
    let ask_account = restarted.as_mut().and_then(|mf| account::gate(&m, &claude, mf).ask);
    let claude = restart::master_argv(&claude, restarted.as_ref());
    let (master, shim, ask) = spawn_master(&m, &claude, (40, 120))?;
    restart::spawn_done();
    m.master.store(master, Ordering::SeqCst);
    m.ask_master.store(ask, Ordering::SeqCst);
    if let Some(a) = ask_account {
        a.run(&m);
    }
    daemon_loop(&m, &sock, &state, None, shim, no_update, restarted, None, true);
    Ok(())
}

/// What a daemon does once its panes exist (started by `daemon`, or taken over from a window by `handoff::adopt_cmd`): the updater, the saved state,
/// the restore of a restart (`restore`), then wait for the end, end every pane, remove its files. `seed`: the manifest of the restart this daemon
/// came from, or what the window that handed its panes over still owed; `takeover`: that window's pid.
pub(crate) fn daemon_loop(m: &std::sync::Arc<Manager>, sock: &std::path::Path, state: &std::path::Path, extra_state: Option<&std::path::Path>, shim: Option<PathBuf>, no_update: bool, seed: Option<restart::Manifest>, takeover: Option<u32>, restore: bool) {
    m.is_daemon.store(true, Ordering::SeqCst);
    account::install(m, shim.as_deref());
    m.spawn_state_ticker();
    update::start(m, no_update);
    hub::link::start(m.clone());
    if let Some(shim) = shim.clone() {
        resume::start(m, shim, seed.as_ref(), takeover);
    }
    if let (true, Some(mf)) = (restore, seed) {
        restore::after_boot(m.clone(), mf, restore::Mode::Restart);
    }
    while !STOP.load(Ordering::SeqCst) && !m.shutdown.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    // every pane gets SIGTERM at once (claude exits cleanly), then the daemon ends (a restart: the window starts everything again)
    wind_down(m, m.restart.load(Ordering::SeqCst), shim.as_deref());
    let _ = std::fs::remove_file(sock);
    let _ = std::fs::remove_file(state);
    if let Some(f) = extra_state {
        let _ = std::fs::remove_file(f);
    }
    if let Some(s) = shim {
        let _ = std::fs::remove_dir_all(s);
    }
    // The window's "quit" frame may still sit in its queue behind pane output a slow window has not read yet; ending the process now would drop it,
    // and the window would report a lost connection for a deliberate Quit. The attach thread detaches itself once the frame is written.
    // A loaded machine can take long over all of that queue: wait while the window keeps taking frames, give up on one that took none for 5 s.
    let mut taken = (m.attach_written(), std::time::Instant::now());
    while let Some(n) = m.attach_written() {
        if taken.0 != Some(n) {
            taken = (Some(n), std::time::Instant::now());
        } else if taken.1.elapsed() >= Duration::from_secs(5) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The daemon's socket and token if one answers; otherwise start one (detached, its own session) and wait for it.
fn ensure_daemon(claude: &[String], truecolor: bool, colors: &ma_core::palette::TermColors) -> Result<(PathBuf, String)> {
    let (_, state) = daemon_files();
    let alive = |state: &std::path::Path| -> Option<(PathBuf, String)> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(state).ok()?).ok()?;
        let (sock, token) = (PathBuf::from(v["sock"].as_str()?), v["token"].as_str()?.to_string());
        let mut s = UnixStream::connect(&sock).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        writeln!(s, "{}", json!({"id": 0, "op": "hello", "proto": ma_proto::PROTO, "token": token, "version": env!("CARGO_PKG_VERSION")})).ok()?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).ok()?;
        (serde_json::from_str::<Value>(&line).ok()?["ok"] == true).then_some((sock, token))
    };
    if let Some(d) = alive(&state) {
        return Ok(d);
    }
    let dir = server::socket_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("daemon.log"))?;
    let mut c = std::process::Command::new(std::env::current_exe()?);
    c.arg("serve");
    if let Some(s) = daemon_slot() {
        c.env(ENV_DAEMON_SLOT, s);
    }
    if !claude.is_empty() {
        c.arg("--").args(claude);
    }
    c.env("MASTER_AGENT_TRUECOLOR", if truecolor { "1" } else { "0" });
    if !colors.is_empty() {
        c.env("MASTER_AGENT_COLORS", serde_json::to_string(colors)?);
    }
    c.stdin(std::process::Stdio::null()).stdout(log.try_clone()?).stderr(log);
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut c, || {
            libc::setsid();
            Ok(())
        });
    }
    c.spawn().context("cannot start the daemon")?;
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < end {
        if let Some(d) = alive(&state) {
            return Ok(d);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("the daemon did not come up (see {})", dir.join("daemon.log").display())
}

fn attach_cmd(prefix: String, master_pct: u16, claude: Vec<String>, no_update: bool) -> Result<()> {
    if no_update {
        // the daemon this call may start inherits it (the flag is for this run, and so is the daemon it starts)
        std::env::set_var("MASTER_AGENT_NO_UPDATE", "1");
    }
    let caps = match ma_ui::caps::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR {e}");
            std::process::exit(2);
        }
    };
    let prefix = parse_prefix(&prefix)?;
    let restore_ui = restart::take_ui_from_env(); // before the daemon starts: it inherits the environment
    let window_restarted = restart::take_window_restart();
    let truecolor = caps.depth == ma_ui::caps::Depth::True;
    let colors = ma_ui::termprobe::probe();
    let (sock, token) = ensure_daemon(&claude, truecolor, &colors)?;
    let daemon_pid = std::fs::read_to_string(daemon_files().1).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v["pid"].as_u64()).unwrap_or(0) as u32;
    let a = ma_core::mirror::attach(&sock, &token, Config { truecolor, colors: shared_colors(colors), ..Config::default() }).map_err(|e| anyhow::anyhow!("{e}"))?;
    // what the window says first: a daemon of another version matters more than a window restart that went as it should
    let handed = restart::take_note();
    let notice = ma_core::mirror::version_skew(a.daemon_version.as_deref(), ma_core::mirror::VERSION)
        .or(handed)
        .or_else(|| window_restarted.then(|| format!("window restarted; the daemon and every pane kept running (daemon {})", a.daemon_version.as_deref().unwrap_or("?"))));
    let opts = ma_ui::UiOpts { prefix, master: a.master, caps, col_pct: master_pct.clamp(20, 80), ask_master: a.ask_master, can_restart: Some(std::sync::Arc::new(restart::preflight)), arrange_file: Some(ui_prefs_file()), restore_ui, notice, refusal: a.notes_refusal, hub: Some(hub::panel::Panel::new()), notifier: Some(notifier(a.manager.clone())), first_run: false };
    let mgr = a.manager.clone();
    let exit = ma_ui::run(a.manager, opts)?;
    if ma_ui::outertty::gone() {
        return Ok(()); // the window only detaches: the daemon and its panes run on
    }
    if let (Some(s), ma_ui::Exit::Detach) = (daemon_slot(), exit) {
        println!("the panes keep running: {ENV_DAEMON_SLOT}={s} master-agent attach");
    }
    if exit == ma_ui::Exit::RestartWindow {
        // prefix R: the daemon keeps every pane; this process becomes the new binary (same pid, same terminal) and attaches to it again
        let ui_file = save_ui_state(&mgr);
        return Err(restart::exec_window(ui_file.as_deref()));
    }
    if exit == ma_ui::Exit::Restart {
        let ui_file = save_ui_state(&mgr);
        // the daemon ends the panes and writes the manifest (named by its pid); when its files are gone, the same binary starts again here
        let end = std::time::Instant::now() + Duration::from_secs(15);
        while daemon_files().1.exists() {
            if std::time::Instant::now() > end {
                bail!("restart failed: the daemon did not end in 15 s (nothing was started again)");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // the old daemon was started by this process: reap it (else it stays a zombie of the process that is about to become the new window)
        let reap = std::time::Instant::now() + Duration::from_secs(3);
        while daemon_pid != 0 && unsafe { libc::waitpid(daemon_pid as i32, std::ptr::null_mut(), libc::WNOHANG) } == 0 && std::time::Instant::now() < reap {
            std::thread::sleep(Duration::from_millis(20));
        }
        return Err(restart::exec_again(Some(&restart::manifest_path(daemon_pid)), ui_file.as_deref()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_window_started_with_the_removed_remote_web_flags_still_starts() {
        use clap::Parser;
        let all = ["master-agent", "--remote-web", "--remote-web-addr", "127.0.0.1:0", "--remote-web-mode", "view", "--remote-web-net", "lan", "--remote-web-ttl", "60"];
        assert!(super::Cli::try_parse_from(all).is_ok());
        assert!(super::Cli::try_parse_from(["master-agent", "--remote-web=192.168.1.10:7788"]).is_ok());
    }

    use super::*;

    #[test]
    fn the_panes_are_told_about_links_when_the_outer_terminal_gets_them() {
        let env = |extra: &'static [(&'static str, &'static str)]| {
            move |k: &str| match k {
                "TERM" => Some("xterm-256color".to_string()),
                "LANG" => Some("en_US.UTF-8".to_string()),
                _ => extra.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()),
            }
        };
        let cfg = |extra: &'static [(&'static str, &'static str)]| child_term_config(&ma_ui::caps::detect(&env(extra)).unwrap(), &env(extra));
        assert!(cfg(&[("TERM_PROGRAM", "iTerm.app")]).hyperlinks);
        assert!(!cfg(&[("TERM_PROGRAM", "Apple_Terminal")]).hyperlinks, "Terminal.app has no OSC 8");
        assert!(!cfg(&[("MASTER_AGENT_PROFILE", "no-osc8")]).hyperlinks);
    }

    #[test]
    fn default_master_shows_the_home_screen_first_and_never_starts_claude_itself() {
        std::env::set_var("SHELL", "/bin/fish");
        let a = default_master_argv(std::path::Path::new("/x/master-agent"), std::path::Path::new("/s/home-choice"), "PRE; ");
        assert_eq!(&a[..2], ["/bin/sh", "-c"]);
        assert!(a[2].contains("\"$2\" home --out \"$3\"") && a[2].contains("-ic \"$4$cmd\""), "{}", a[2]);
        assert_eq!(&a[4..], ["/bin/fish", "/x/master-agent", "/s/home-choice", "PRE; "]);
        std::env::set_var("SHELL", "");
        assert_eq!(default_master_argv(std::path::Path::new("/x"), std::path::Path::new("/y"), "")[4], "/bin/zsh");
        // what runs is only ever what the user chose (home screen or the fallback prompt): the script itself never names claude,
        // and the fallback prompt does not run an empty line
        let s = PROMPT_SCRIPT;
        assert!(!s.contains("claude"), "{s}");
        assert!(s.find("home --out").unwrap() < s.find("-ic").unwrap() && s.contains("[ -n \"$cmd\" ] || continue"), "{s}");
        // a restart's saved line runs first, once, without the home screen; it is the only other way to a command
        assert!(s.find("MASTER_AGENT_RESUME_LINE").unwrap() < s.find("home --out").unwrap() && s.contains("unset MASTER_AGENT_RESUME_LINE"), "{s}");
        // the window knows the home screen by its title: set before the home screen (not for a restart's saved line), and something else before the command
        let (home, run) = (s.find(&format!("2;{}", ma_core::HOME_TITLE)).expect("the home title is set"), s.find("\\033]2;master-agent\\007'\n  \"$1\" -ic").expect("and replaced right before the command runs"));
        assert!(s[..home].ends_with("[ -n \"$MASTER_AGENT_RESUME_LINE\" ] || printf '\\033]") && home < s.find("home --out").unwrap() && s.find("home --out").unwrap() < run, "{s}");
    }

    /// A master command whose program is `codex` gets the window's profile and `--no-daemon`, once, whatever flags the user gave.
    #[test]
    fn a_codex_master_command_gets_the_profile_and_no_daemon() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(super::codex_master_argv(&v(&["/opt/codex"])), v(&["/opt/codex", "-p", "master-agent", "--no-daemon"]));
        assert_eq!(super::codex_master_argv(&v(&["codex", "-p", "master-agent", "--no-daemon", "-s", "read-only"])), v(&["codex", "-p", "master-agent", "--no-daemon", "-s", "read-only"]));
        assert_eq!(super::codex_master_argv(&v(&["codex", "-m", "m"])), v(&["codex", "-p", "master-agent", "--no-daemon", "-m", "m"]));
        assert_eq!(super::codex_master_argv(&v(&["codex", "--profile=x", "resume", "t1"])), v(&["codex", "--no-daemon", "--profile=x", "resume", "t1"]));
    }

    /// The shutdown flag is up (the worker watchers stay quiet) and the restart manifest is on disk BEFORE the first pane has ended:
    /// the pane here ignores SIGTERM until the grace period ends, so "before" is observable.
    #[test]
    fn wind_down_raises_the_shutdown_flag_and_writes_the_manifest_before_the_panes_end() {
        let dir = std::env::temp_dir().join(format!("ma-winddown-{}", std::process::id()));
        std::env::set_var("MASTER_AGENT_DIR", &dir);
        let m = Manager::new(Config { kill_grace_ms: 1500, ..Config::default() });
        let pane = m
            .spawn(ma_proto::SpawnReq { name: "w".into(), argv: vec!["sh".into(), "-c".into(), "trap '' TERM; while :; do sleep 1; done".into()], cwd: "/tmp".into(), env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(), ..Default::default() })
            .unwrap();
        std::thread::sleep(Duration::from_millis(400)); // the shell has set its trap
        let m2 = m.clone();
        let t = std::thread::spawn(move || wind_down(&m2, true, None));
        std::thread::sleep(Duration::from_millis(500));
        assert!(m.shutdown.load(Ordering::SeqCst), "the flag is up while the panes are being ended");
        assert_eq!(pane.state()["proc"], "alive", "the pane is still running (the test would prove nothing otherwise): {}", pane.state());
        let path = restart::manifest_path(std::process::id());
        assert!(path.exists(), "the manifest was written before the pane ended");
        let path2 = t.join().unwrap().expect("wind_down names the manifest");
        assert_eq!(path2, path);
        assert_ne!(pane.state()["proc"], "alive", "and the pane was ended");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_prefix_per_shell_and_quoting() {
        let shim = std::path::Path::new("/tmp/s/shim-1");
        for sh in ["/bin/zsh", "/usr/bin/bash", "sh", "/bin/dash", "/bin/ksh"] {
            assert_eq!(path_prefix(sh, shim), "export PATH='/tmp/s/shim-1':\"$PATH\"; ", "{sh}");
        }
        assert_eq!(path_prefix("/opt/homebrew/bin/fish", shim), "set -gx PATH '/tmp/s/shim-1' $PATH; ");
        for sh in ["/bin/tcsh", "/usr/bin/nu", "xonsh", ""] {
            assert_eq!(path_prefix(sh, shim), "", "an unknown shell gets no prefix: {sh}");
        }
        let odd = std::path::Path::new("/tmp/a'b c");
        assert_eq!(path_prefix("/bin/zsh", odd), r#"export PATH='/tmp/a'\''b c':"$PATH"; "#);
        assert_eq!(path_prefix("fish", odd), r"set -gx PATH '/tmp/a\'b c' $PATH; ");
        assert_eq!(path_prefix("fish", std::path::Path::new(r"/tmp/a\b")), r"set -gx PATH '/tmp/a\\b' $PATH; ");
    }
}
