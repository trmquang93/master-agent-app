//! claude's folder trust (`.claude.json` of a config folder): when a worker runs under another account than its master, and the
//! user's own account already trusts the worker's folder, that exact folder is marked trusted in the other account's config before
//! claude starts, so the folder-trust question does not hold the worker while the user is away. Only trust is carried: no other
//! setting is copied, no parent or sibling folder is added, and a config that is missing, broken or a symlink is left untouched.
//! Config contents are never logged.
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static ASKED: AtomicU64 = AtomicU64::new(0);

/// claude's config file of a config folder (`dir` "" = the default, ~/.claude): `~/.claude.json`, else `<dir>/.claude.json`.
pub fn config_file(home: &Path, dir: &str) -> PathBuf {
    if dir.is_empty() {
        home.join(".claude.json")
    } else {
        Path::new(dir).join(".claude.json")
    }
}

/// The config file read as JSON; None when missing, a symlink, not a regular file or not valid JSON.
fn read_config(file: &Path) -> Option<Value> {
    let meta = std::fs::symlink_metadata(file).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(&text).ok()
}

/// The folders whose trust covers `cwd`: it, its real path, the main checkout of its worktree, and their parents.
fn candidates(cwd: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![cwd.to_path_buf()];
    if let Ok(real) = std::fs::canonicalize(cwd) {
        dirs.push(real);
    }
    if let Ok(out) = std::process::Command::new("git")
        .args(["-C", &cwd.display().to_string(), "rev-parse", "--path-format=absolute", "--git-common-dir"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
    {
        if out.status.success() {
            let common = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if let Some(main) = Path::new(&common).parent() {
                dirs.push(main.to_path_buf());
                if let Ok(real) = std::fs::canonicalize(main) {
                    dirs.push(real);
                }
            }
        }
    }
    dirs
}

/// Did the user accept claude's folder-trust question for `cwd` in the config file `file` (in `cwd`, a folder above it, or the
/// main checkout of its worktree)?
pub fn trusted_in(file: &Path, cwd: &Path) -> bool {
    let Some(v) = read_config(file) else { return false };
    let Some(projects) = v.get("projects").and_then(Value::as_object) else { return false };
    candidates(cwd).iter().any(|d| {
        d.ancestors().any(|a| projects.get(a.to_string_lossy().as_ref()).and_then(|p| p.get("hasTrustDialogAccepted")) == Some(&json!(true)))
    })
}

/// Mark exactly `cwd` as trusted in the config of the config folder `dir`. Keeps every other setting and project entry. A missing
/// config is not created (Ok(false)); a config that is not a regular file, not valid JSON or holds other shapes is refused and left
/// as it is (Err). The new file is written beside the old one under a fresh name and renamed over it.
pub fn mark_trusted(home: &Path, dir: &str, cwd: &Path) -> Result<bool, String> {
    let file = config_file(home, dir);
    let meta = match std::fs::symlink_metadata(&file) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("config: {e}")),
    };
    if !meta.file_type().is_file() {
        return Err("config is not a regular file".into());
    }
    let text = std::fs::read_to_string(&file).map_err(|e| format!("config: {e}"))?;
    let mut v: Value = serde_json::from_str(&text).map_err(|_| "config is not valid JSON".to_string())?;
    let Some(obj) = v.as_object_mut() else { return Err("config is not a JSON object".into()) };
    let projects = obj.entry("projects").or_insert_with(|| json!({}));
    let Some(projects) = projects.as_object_mut() else { return Err("projects is not an object".into()) };
    let key = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf()).to_string_lossy().into_owned();
    let entry = projects.entry(key).or_insert_with(|| json!({}));
    let Some(entry) = entry.as_object_mut() else { return Err("project entry is not an object".into()) };
    if entry.get("hasTrustDialogAccepted") == Some(&json!(true)) {
        return Ok(false);
    }
    entry.insert("hasTrustDialogAccepted".into(), json!(true));

    let mut bytes = serde_json::to_vec(&v).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    let parent = file.parent().ok_or("config has no folder")?;
    let n = ASKED.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".claude.json.tmp-{}-{n}", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::set_permissions(&tmp, meta.permissions())?;
        std::fs::rename(&tmp, &file)
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("config: {e}"));
    }
    Ok(true)
}

/// Carry the folder's trust from the master's config folder to the worker's, when they differ and the master trusts it.
pub fn carry_folder_trust(home: &Path, master_dir: &str, worker_dir: &str, cwd: &Path) -> Result<bool, String> {
    if config_file(home, master_dir) == config_file(home, worker_dir) {
        return Ok(false);
    }
    if !trusted_in(&config_file(home, master_dir), cwd) {
        return Ok(false);
    }
    mark_trusted(home, worker_dir, cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        (dir, root, repo)
    }

    #[test]
    fn a_folder_trusted_in_the_master_is_marked_in_the_other_account_only() {
        let (_d, root, repo) = setup();
        let (master, worker) = (root.join("acct-a"), root.join("acct-b"));
        std::fs::create_dir_all(&master).unwrap();
        std::fs::create_dir_all(&worker).unwrap();
        let key = repo.display().to_string();
        std::fs::write(master.join(".claude.json"), json!({"projects": {key.clone(): {"hasTrustDialogAccepted": true}}}).to_string()).unwrap();
        let settings = json!({"theme": "dark", "numStartups": 7, "projects": {"other": {"hasTrustDialogAccepted": true, "x": 1}}});
        std::fs::write(worker.join(".claude.json"), settings.to_string()).unwrap();

        assert!(carry_folder_trust(&root, &master.display().to_string(), &worker.display().to_string(), &repo).unwrap());
        let after: Value = serde_json::from_str(&std::fs::read_to_string(worker.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(after["projects"][&key]["hasTrustDialogAccepted"], true, "the exact folder is marked trusted");
        assert_eq!(after["theme"], "dark", "other settings are kept");
        assert_eq!(after["numStartups"], 7);
        assert_eq!(after["projects"]["other"], json!({"hasTrustDialogAccepted": true, "x": 1}), "other entries are kept as they were");
        assert_eq!(after["projects"].as_object().unwrap().len(), 2, "no parent or sibling folder is added");
        // said again: nothing changes
        assert!(!carry_folder_trust(&root, &master.display().to_string(), &worker.display().to_string(), &repo).unwrap());
    }

    #[test]
    fn a_folder_the_master_does_not_trust_is_not_marked() {
        let (_d, root, repo) = setup();
        let (master, worker) = (root.join("acct-a"), root.join("acct-b"));
        std::fs::create_dir_all(&master).unwrap();
        std::fs::create_dir_all(&worker).unwrap();
        let sibling = root.join("sibling");
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(
            master.join(".claude.json"),
            json!({"projects": {sibling.display().to_string(): {"hasTrustDialogAccepted": true}, repo.display().to_string(): {"hasTrustDialogAccepted": false}}}).to_string(),
        )
        .unwrap();
        let before = json!({"theme": "dark", "projects": {}}).to_string();
        std::fs::write(worker.join(".claude.json"), &before).unwrap();
        assert!(!carry_folder_trust(&root, &master.display().to_string(), &worker.display().to_string(), &repo).unwrap());
        assert_eq!(std::fs::read_to_string(worker.join(".claude.json")).unwrap(), before, "the target config is not touched");
    }

    #[test]
    fn a_broken_or_missing_config_is_never_damaged() {
        let (_d, root, repo) = setup();
        let (master, worker) = (root.join("acct-a"), root.join("acct-b"));
        std::fs::create_dir_all(&master).unwrap();
        std::fs::create_dir_all(&worker).unwrap();
        let key = repo.display().to_string();
        std::fs::write(master.join(".claude.json"), json!({"projects": {key.clone(): {"hasTrustDialogAccepted": true}}}).to_string()).unwrap();
        let (md, wd) = (master.display().to_string(), worker.display().to_string());

        // missing: not created
        assert!(!carry_folder_trust(&root, &md, &wd, &repo).unwrap());
        assert!(!worker.join(".claude.json").exists(), "a missing config stays missing");

        // broken: bytes stay as they were
        for broken in [&b"{not json"[..], &b"[]"[..], &br#"{"projects": []}"#[..], &br#"{"projects": {"<k>": 3}}"#[..]] {
            let text = String::from_utf8(broken.to_vec()).unwrap().replace("<k>", &key);
            std::fs::write(worker.join(".claude.json"), &text).unwrap();
            assert!(carry_folder_trust(&root, &md, &wd, &repo).is_err(), "{text}");
            assert_eq!(std::fs::read_to_string(worker.join(".claude.json")).unwrap(), text, "the broken config is left as it was");
        }
        assert!(std::fs::read_dir(&worker).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains(".tmp-")), "no temp file left");
    }

    #[test]
    fn a_symlink_config_is_not_followed() {
        let (_d, root, repo) = setup();
        let (master, worker, outside) = (root.join("acct-a"), root.join("acct-b"), root.join("outside.json"));
        std::fs::create_dir_all(&master).unwrap();
        std::fs::create_dir_all(&worker).unwrap();
        let key = repo.display().to_string();
        std::fs::write(master.join(".claude.json"), json!({"projects": {key.clone(): {"hasTrustDialogAccepted": true}}}).to_string()).unwrap();
        let text = json!({"theme": "dark", "projects": {}}).to_string();
        std::fs::write(&outside, &text).unwrap();
        std::os::unix::fs::symlink(&outside, worker.join(".claude.json")).unwrap();
        assert!(mark_trusted(&root, &worker.display().to_string(), &repo).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), text, "nothing outside the config folder is written");
        assert!(std::fs::symlink_metadata(worker.join(".claude.json")).unwrap().file_type().is_symlink(), "the link is left");
    }
}
