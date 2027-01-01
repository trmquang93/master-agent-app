//! Which Claude account a command signs in to, from `claude auth status` (no token, no credential file). Only hashes are kept:
//! the org and the org + email. The email itself stays in memory, for the account box of the window that asked.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Set in the environment of a worker's pane that runs on an account of its own: the saved command's name, for the window to show.
pub const PANE_ENV: &str = "MASTER_AGENT_ACCOUNT";
/// Set in the environment of a worker's pane started by a worker rule: the rule's label ("#1"), for the window to show.
pub const RULE_ENV: &str = "MASTER_AGENT_RULE";

/// One account, as far as it must be told from another.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    /// hash of the organization id: all a transcript's `session-owner` record can be compared with
    pub org: String,
    /// hash of the organization id and the email
    pub id: String,
}

impl Who {
    pub fn new(org_id: &str, email: &str) -> Who {
        Who { org: hash(org_id), id: hash(&format!("{org_id}\n{}", email.to_lowercase())) }
    }

    /// A sign-in that names no account (a token or a key kept in the config folder, another endpoint): the folder is the account,
    /// told apart also by how it signs in.
    fn of_folder(dir: &str, method: &str, provider: &str) -> Who {
        Who::new(&format!("folder:{}\n{method}\n{provider}", dir.trim_end_matches('/')), "")
    }

    pub fn from_json(v: &Value) -> Option<Who> {
        let w: Who = serde_json::from_value(v.clone()).ok()?;
        (!w.id.is_empty()).then_some(w)
    }

    pub fn json(&self) -> Value {
        serde_json::json!({"org": self.org, "id": self.id})
    }
}

/// The master's session as its hooks last said it: who it runs as, its id and its transcript.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub who: Who,
    pub sid: String,
    pub transcript: String,
}

pub fn hash(s: &str) -> String {
    Sha256::digest(s.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// None: not signed in, or a sign-in that names neither an account nor its config folder
    pub who: Option<Who>,
    pub email: String,
    pub plan: String,
    /// claude's `configDirectory` for this sign-in ("" not said): where its sessions live
    pub config_dir: String,
}

/// The JSON of `claude auth status`, whatever a shell's start files printed around it.
pub fn parse_status(text: &str) -> Option<Status> {
    let (a, b) = (text.find('{')?, text.rfind('}')?);
    let v: Value = serde_json::from_str(text.get(a..=b)?).ok()?;
    let logged_in = v["loggedIn"].as_bool()?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let (org, email, config_dir) = (s("orgId"), s("email"), s("configDirectory"));
    let who = match logged_in {
        true if !(org.is_empty() && email.is_empty()) => Some(Who::new(&org, &email)),
        true if !config_dir.is_empty() => Some(Who::of_folder(&config_dir, &s("authMethod"), &s("apiProvider"))),
        _ => None,
    };
    Some(Status { who, email, plan: s("subscriptionType"), config_dir })
}

/// Run `cmd` (a command ending in `auth status`) in a session of its own (an interactive shell must not take the window's terminal).
/// None: it did not answer in time, or not with a status.
pub fn run_status(mut cmd: Command, timeout: Duration) -> Option<Status> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut s = vec![];
        let _ = out.read_to_end(&mut s);
        let _ = tx.send(s);
    });
    let end = Instant::now() + timeout;
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    // whatever is left of the group (a shell's background jobs keep the pipe open)
    unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
    let _ = child.wait();
    let text = rx.recv_timeout(Duration::from_secs(1)).ok()?;
    parse_status(&String::from_utf8_lossy(&text))
}

/// The status of a saved command of the home screen: run as the home screen runs it (aliases, functions, variables in front).
pub fn line_status(shell: &str, line: &str) -> Option<Status> {
    let mut c = Command::new(shell);
    c.args(["-ic", &format!("{line} auth status")]);
    run_status(c, Duration::from_secs(10))
}

/// The status of a command given word by word (`-- <cmd>`).
pub fn argv_status(argv: &[String]) -> Option<Status> {
    let mut c = Command::new(argv.first()?);
    c.args(&argv[1..]).args(["auth", "status"]);
    run_status(c, Duration::from_secs(10))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_is_read_through_noise_and_only_hashes_name_the_account() {
        let s = parse_status("motd\n{\"loggedIn\": true, \"orgId\": \"o1\", \"email\": \"A@x.io\", \"subscriptionType\": \"max\"}\n").unwrap();
        let who = s.who.unwrap();
        assert_eq!(who, Who::new("o1", "a@x.io"));
        assert!(!who.json().to_string().contains("o1") && !who.json().to_string().contains("x.io"), "{}", who.json());
        assert_ne!(who.id, Who::new("o1", "b@x.io").id, "two people of one org are two accounts");
        assert_eq!(who.org, Who::new("o1", "b@x.io").org);
        assert_eq!(parse_status("{\"loggedIn\": false}").unwrap().who, None);
        assert_eq!(parse_status("error: unknown command"), None);
    }

    #[test]
    fn a_token_sign_in_is_told_apart_by_its_config_folder() {
        let status = |logged_in: bool, dir: &str, method: &str| {
            let v = serde_json::json!({"loggedIn": logged_in, "authMethod": method, "apiProvider": "firstParty", "configDirectory": dir});
            parse_status(&v.to_string()).unwrap().who
        };
        let a = status(true, "/h/.claude-a", "oauth_token").expect("a token in the folder is a sign-in");
        assert_eq!(status(true, "/h/.claude-a/", "oauth_token"), Some(a.clone()));
        let b = status(true, "/h/.claude-b", "oauth_token").unwrap();
        assert!(a.id != b.id && a.org != b.org, "two folders are two accounts");
        assert_ne!(status(true, "/h/.claude-a", "api_key").unwrap().id, a.id);
        assert!(!a.json().to_string().contains("claude-a"));
        assert_eq!(status(false, "/h/.claude-a", "none"), None);
        assert_eq!(status(true, "", "oauth_token"), None, "nothing to tell it by");
    }

    #[test]
    fn a_command_that_hangs_is_given_up() {
        let mut c = Command::new("sh");
        c.args(["-c", "sleep 30"]);
        let t = Instant::now();
        assert_eq!(run_status(c, Duration::from_millis(100)), None);
        assert!(t.elapsed() < Duration::from_secs(10));
    }
}
