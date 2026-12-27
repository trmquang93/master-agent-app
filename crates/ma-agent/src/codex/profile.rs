//! Master Agent's own Codex profile: `$CODEX_HOME/master-agent.config.toml`, loaded only by `codex -p master-agent`. It holds the
//! window's hooks, the `master` MCP server and the trust of exactly those hooks. The user's `config.toml` is never written, and their
//! own Codex sessions never load this file. Codex writes into it too (folder trust, its own settings): everything else is kept.
use super::hook::EVENTS;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use toml_edit::{value, Array, ArrayOfTables, DocumentMut, Item, Table};

pub const PROFILE: &str = "master-agent";
const FILE: &str = "master-agent.config.toml";
/// What the trust in the file was computed with: another Codex or other hooks mean computing it again.
const STAMP: &str = "master-agent.trust";
const ANSWER: Duration = Duration::from_secs(20);

/// What was done to the file.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Written {
    pub path: PathBuf,
    /// the lines that were not there before
    pub added: Vec<String>,
    /// where the file as it was is kept
    pub backup: Option<PathBuf>,
}

fn quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

/// The hook tables, as Codex reads them.
fn hooks(exe: &Path) -> Table {
    let mut hooks = Table::new();
    hooks.set_implicit(true);
    for ev in EVENTS {
        let mut h = Table::new();
        h["type"] = value("command");
        h["command"] = value(format!("{} hook {ev}", quote(exe)));
        h["timeout"] = value(10);
        let mut inner = ArrayOfTables::new();
        inner.push(h);
        let mut group = Table::new();
        group.set_implicit(true);
        group["hooks"] = Item::ArrayOfTables(inner);
        let mut outer = ArrayOfTables::new();
        outer.push(group);
        hooks[ev] = Item::ArrayOfTables(outer);
    }
    hooks
}

/// `hooks.state` of a document, made if it is not there.
fn state_of(doc: &mut DocumentMut) -> Option<&mut Table> {
    let hooks = doc.entry("hooks").or_insert(toml_edit::table()).as_table_mut()?;
    let state = hooks.entry("state").or_insert(toml_edit::table()).as_table_mut()?;
    state.set_implicit(true);
    Some(state)
}

fn event_key(ev: &str) -> String {
    ev.chars().enumerate().flat_map(|(i, c)| if c.is_uppercase() && i > 0 { vec!['_', c.to_ascii_lowercase()] } else { vec![c.to_ascii_lowercase()] }).collect()
}

/// The profile with the window's parts set, all else as it was.
fn with_ours(old: &str, path: &Path, exe: &Path, sock_env: bool, hashes: &BTreeMap<String, String>) -> Result<String, String> {
    let mut doc: DocumentMut = old.parse().map_err(|e| format!("{} is not valid TOML: {e}", path.display()))?;
    doc["check_for_update_on_startup"] = value(false);
    let state = doc.get("hooks").and_then(|h| h.get("state")).cloned();
    let mut table = hooks(exe);
    if let Some(state) = state {
        table["state"] = state;
    }
    doc["hooks"] = Item::Table(table);
    let servers = doc.entry("mcp_servers").or_insert(toml_edit::table()).as_table_mut().ok_or("mcp_servers is not a table")?;
    servers.set_implicit(true);
    let mut srv = Table::new();
    srv["command"] = value(exe.display().to_string());
    srv["args"] = value(Array::from_iter(["mcp"]));
    if sock_env {
        srv["env_vars"] = value(Array::from_iter(["MASTER_AGENT_SOCK", "MASTER_AGENT_PANE"]));
    }
    srv["default_tools_approval_mode"] = value("approve");
    servers["master"] = Item::Table(srv);
    let state = state_of(&mut doc).ok_or("hooks.state is not a table")?;
    for (ev, hash) in hashes {
        let mut t = Table::new();
        t["trusted_hash"] = value(hash.as_str());
        state[&format!("{}:{}:0:0", path.display(), event_key(ev))] = Item::Table(t);
    }
    Ok(doc.to_string())
}

/// The hashes Codex itself names for these hooks, asked of it with a throwaway home that holds nothing but them.
fn hashes(codex: &[String], exe: &Path, env: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String> {
    // (two starts may run at once: each its own)
    static ASKED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let home = std::env::temp_dir().join(format!("ma-codex-trust-{}-{}", std::process::id(), ASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
    let mut doc = DocumentMut::new();
    doc["hooks"] = Item::Table(hooks(exe));
    let asked = std::fs::write(home.join("config.toml"), doc.to_string()).map_err(|e| e.to_string()).and_then(|()| ask(codex, &home, env));
    let _ = std::fs::remove_dir_all(&home);
    let list = asked?;
    let mut out = BTreeMap::new();
    for h in list["data"][0]["hooks"].as_array().into_iter().flatten() {
        let (Some(name), Some(hash)) = (h["eventName"].as_str(), h["currentHash"].as_str()) else { continue };
        if let Some(ev) = EVENTS.iter().find(|e| e.eq_ignore_ascii_case(name)) {
            out.insert(ev.to_string(), hash.to_string());
        }
    }
    if out.len() != EVENTS.len() {
        return Err(format!("codex listed {} of the {} hooks", out.len(), EVENTS.len()));
    }
    Ok(out)
}

/// `hooks/list` of `codex app-server`.
fn command(codex: &[String]) -> Result<Command, String> {
    let (bin, args) = codex.split_first().ok_or("no codex command")?;
    let mut c = Command::new(bin);
    c.args(args);
    Ok(c)
}

fn ask(codex: &[String], home: &Path, env: &BTreeMap<String, String>) -> Result<Value, String> {
    let mut child = command(codex)?
        .arg("app-server")
        .env_clear()
        .envs(env)
        .env("CODEX_HOME", home)
        .current_dir(home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run {} app-server: {e}", codex.join(" ")))?;
    let (tx, rx) = mpsc::channel();
    let out = BufReader::new(child.stdout.take().ok_or("no stdout")?);
    std::thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let r = (|| {
        let stdin = child.stdin.as_mut().ok_or("no stdin")?;
        let requests = [
            json!({"id": 0, "method": "initialize", "params": {"clientInfo": {"name": "master-agent", "version": env!("CARGO_PKG_VERSION")}}}),
            json!({"method": "initialized"}),
            json!({"id": 1, "method": "hooks/list", "params": {"cwds": [home]}}),
        ];
        for r in requests {
            writeln!(stdin, "{r}").map_err(|e| e.to_string())?;
        }
        let end = Instant::now() + ANSWER;
        loop {
            let line = rx.recv_timeout(end.saturating_duration_since(Instant::now())).map_err(|_| "codex app-server did not answer hooks/list".to_string())?;
            let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            if v["id"] == 1 {
                return if v["result"].is_object() { Ok(v["result"].clone()) } else { Err(format!("codex refused hooks/list: {}", v["error"])) };
            }
        }
    })();
    let _ = child.kill();
    let _ = child.wait();
    r
}

fn version(codex: &[String], env: &BTreeMap<String, String>) -> Result<String, String> {
    let o = command(codex)?.arg("--version").env_clear().envs(env).stdin(Stdio::null()).output().map_err(|e| format!("cannot run {}: {e}", codex.join(" ")))?;
    if !o.status.success() {
        return Err(format!("{} --version failed", codex.join(" ")));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Make the profile say what this window needs. None: it already did, nothing was written. `env`: the worker's (`PATH`, `HOME`,
/// `CODEX_HOME`).
pub fn ensure(codex: &[String], exe: &Path, env: &BTreeMap<String, String>) -> Result<Option<Written>, String> {
    let home = env.get("CODEX_HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(|| env.get("HOME").map(|h| Path::new(h).join(".codex"))).ok_or("no CODEX_HOME and no HOME")?;
    std::fs::create_dir_all(&home).map_err(|e| format!("cannot make {}: {e}", home.display()))?;
    // Codex keys the trust by the file's real path
    let path = std::fs::canonicalize(&home).unwrap_or(home.clone()).join(FILE);
    let old = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let stamp = format!("{}\n{}\n", version(codex, env)?, exe.display());
    let stamped = std::fs::read_to_string(home.join(STAMP)).is_ok_and(|s| s == stamp);
    if stamped && with_ours(&old, &path, exe, true, &BTreeMap::new())? == old && trusted(&old, &path) {
        return Ok(None);
    }
    let new = with_ours(&old, &path, exe, true, &hashes(codex, exe, env)?)?;
    let mut written = Written { path: path.clone(), ..Written::default() };
    if new != old {
        if !old.is_empty() {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let backup = path.with_extension(format!("toml.bak-{now}"));
            std::fs::write(&backup, &old).map_err(|e| format!("cannot back up {}: {e}", path.display()))?;
            written.backup = Some(backup);
        }
        let had: std::collections::HashSet<&str> = old.lines().collect();
        written.added = new.lines().filter(|l| !l.trim().is_empty() && !had.contains(l)).map(String::from).collect();
        let tmp = path.with_extension(format!("toml.new-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::write(&tmp, &new).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    std::fs::write(home.join(STAMP), stamp).map_err(|e| e.to_string())?;
    Ok((new != old).then_some(written))
}

/// Every one of the hooks has a trust entry.
fn trusted(text: &str, path: &Path) -> bool {
    let Ok(doc) = text.parse::<DocumentMut>() else { return false };
    let state = doc.get("hooks").and_then(|h| h.get("state"));
    EVENTS.iter().all(|ev| state.and_then(|s| s.get(&format!("{}:{}:0:0", path.display(), event_key(ev)))).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> BTreeMap<String, String> {
        EVENTS.iter().map(|e| (e.to_string(), format!("sha256:{e}"))).collect()
    }

    #[test]
    fn what_codex_and_the_user_put_in_the_file_is_kept() {
        let (path, exe) = (Path::new("/h/.codex/master-agent.config.toml"), Path::new("/opt/it's/master-agent"));
        let old = "model = \"m\"\n\n[tui]\nscreen_reader_detection_done = true\n\n[projects.\"/p\"]\ntrust_level = \"trusted\"\n";
        let new = with_ours(old, path, exe, true, &all()).unwrap();
        for kept in old.lines().filter(|l| !l.is_empty()) {
            assert!(new.contains(kept), "{kept}: {new}");
        }
        assert!(new.contains("[[hooks.PermissionRequest.hooks]]"), "{new}");
        assert!(new.contains("[hooks.state.\"/h/.codex/master-agent.config.toml:permission_request:0:0\"]"), "{new}");
        assert!(new.contains(r#"hook Stop"#) && new.contains("[mcp_servers.master]"), "{new}");
        assert!(trusted(&new, path));
        // said again it changes nothing, and the trust stays
        assert_eq!(with_ours(&new, path, exe, true, &BTreeMap::new()).unwrap(), new);
        assert_eq!(with_ours(&new, path, exe, true, &all()).unwrap(), new);
    }

    #[test]
    fn a_broken_file_is_not_overwritten() {
        assert!(with_ours("[[[", Path::new("/p"), Path::new("/e"), true, &BTreeMap::new()).unwrap_err().contains("not valid TOML"));
    }
}
