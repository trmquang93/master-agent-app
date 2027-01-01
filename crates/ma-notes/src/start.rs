//! Where the notes folder is, and `bridge.py start` without the skill's own hooks and watcher.

use crate::focus::SessionsArg;
use crate::pyutil::{expanduser, is_abs, realpath, relpath};
use crate::{err, io_err, Lines, Me, Notes, Result, NOTES_TAIL};
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

/// Main repo root of `cwd` (a worktree resolves to the repo it belongs to).
pub fn repo_root(cwd: &Path) -> Option<PathBuf> {
    let found = git(&[
        "-C",
        &cwd.to_string_lossy(),
        "rev-parse",
        "--path-format=absolute",
        "--git-common-dir",
    ])?;
    if found.is_empty() {
        return None;
    }
    Some(realpath(&Path::new(&found).parent()?.to_string_lossy()))
}

/// No git: `<cwd>/.claude/session-bridge-notes`, only with a config.json. Parent folders are not searched.
fn notes_in_cwd(cwd: &Path) -> Option<PathBuf> {
    let notes = realpath(&cwd.to_string_lossy()).join(NOTES_TAIL);
    notes.join("config.json").is_file().then_some(notes)
}

/// Why notes may not be kept in `cwd` when it is the home folder or the root of the disk: what is wrong and what to do.
/// `home` is the home folder to compare with (None: only "/" is refused). Resolution is by real path, so symlinks do not fool it.
pub fn refused_folder(cwd: &Path, home: Option<&Path>) -> Option<String> {
    let real = realpath(&cwd.to_string_lossy());
    let what = if real == Path::new("/") {
        "\"/\" (the root of the disk)".to_string()
    } else if home.is_some_and(|h| realpath(&h.to_string_lossy()) == real) {
        "the home folder".to_string()
    } else {
        return None;
    };
    Some(format!(
        "master-agent keeps a project's notes in a folder inside the project ({NOTES_TAIL}) and will not put them in {what}. Open master-agent in a project folder instead, for example: mkdir ~/my-project && cd ~/my-project && master-agent"
    ))
}

/// `refused_folder` against this process's HOME.
pub fn refused_here(cwd: &Path) -> Option<String> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    refused_folder(cwd, home.as_deref())
}

/// The skill's `notes_dir(arg, create)`: absolute, real. A folder that is not a notes folder yet is
/// accepted only with `create`, and only at `<repo>/.claude/session-bridge-notes` (a folder with no git:
/// `<cwd>/.claude/session-bridge-notes`, never the home folder or "/").
pub fn notes_dir(arg: Option<&str>, cwd: &Path, create: bool) -> Result<PathBuf> {
    let arg = match arg.filter(|a| !a.is_empty()) {
        Some(a) => a.to_string(),
        None => match repo_root(cwd) {
            Some(root) => format!("{}/{NOTES_TAIL}", root.to_string_lossy()),
            None => {
                if let Some(why) = refused_here(cwd) {
                    return err(why);
                }
                match notes_in_cwd(cwd) {
                    Some(notes) => notes.to_string_lossy().into_owned(),
                    None if create => {
                        let real = realpath(&cwd.to_string_lossy());
                        if !real.is_dir() {
                            return err(format!("no such folder: {}", cwd.display()));
                        }
                        real.join(NOTES_TAIL).to_string_lossy().into_owned()
                    }
                    None => {
                        return err(format!(
                            "not inside a git repository and no notes folder here: pass --notes <project>/{NOTES_TAIL} (absolute), or open master-agent in this project folder to make one"
                        ))
                    }
                }
            }
        },
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let arg = expanduser(&arg, &home);
    if !is_abs(&arg) {
        return err(format!("--notes must be an absolute path, got: {arg}"));
    }
    let notes = realpath(&arg);
    if notes.join("config.json").is_file() || notes.join("focus").is_dir() {
        return Ok(notes);
    }
    let shown = notes.to_string_lossy().into_owned();
    let form = format!("<project>/{NOTES_TAIL}");
    if create
        && shown.ends_with(&format!("/{NOTES_TAIL}"))
        && notes
            .parent()
            .and_then(Path::parent)
            .is_some_and(Path::is_dir)
    {
        return Ok(notes);
    }
    if create {
        return err(format!(
            "NOT_ATTACHED: not a notes folder (no config.json): {shown}. A new notes folder is only created at {form} (the project folder must exist): open master-agent in that project folder"
        ));
    }
    err(format!(
        "NOT_ATTACHED: not a notes folder yet (no config.json): {shown}. Open master-agent in the project folder (or pass --notes {form}) first"
    ))
}

impl Notes {
    /// `<notes>/config.json`; created with the repo the notes folder sits in (`<repo>/.claude/<notes>`).
    pub fn ensure_config(&self) -> Result<crate::json::Value> {
        let path = self.path("config.json");
        if let Some(c) = crate::pyjson::load_json(&path)? {
            return Ok(c);
        }
        let real = realpath(&self.root.to_string_lossy());
        let repo = real
            .parent()
            .and_then(Path::parent)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let config = crate::json!({ "repo": repo });
        crate::pyjson::write_json(&path, &config)?;
        Ok(config)
    }

    pub(crate) fn notes_repo(&self) -> Result<String> {
        let config = crate::pyjson::load_or(&self.path("config.json"), crate::json!({}))?;
        Ok(
            match config
                .get("repo")
                .and_then(|r| r.as_str())
                .filter(|r| !r.is_empty())
            {
                Some(r) => r.to_string(),
                None => self
                    .root
                    .parent()
                    .and_then(Path::parent)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            },
        )
    }

    fn notes_ignored(&self) -> Result<bool> {
        let repo = self.notes_repo()?;
        if !Path::new(&repo).join(".git").exists() {
            return Ok(true); // no git here: nothing tracks the notes
        }
        Ok(Command::new("git")
            .args(["-C", &repo, "check-ignore", "-q"])
            .arg(&self.root)
            .status()
            .map(|s| s.success())
            .unwrap_or(false))
    }

    /// Keep the notes out of git with the clone's own exclude file (untracked, nothing to commit).
    fn exclude(&self) -> Result<Option<String>> {
        let repo = self.ensure_config()?["repo"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let Some(common) =
            git(&["-C", &repo, "rev-parse", "--git-common-dir"]).filter(|c| !c.is_empty())
        else {
            return Ok(None);
        };
        let path = Path::new(&repo).join(common).join("info").join("exclude");
        let entry = format!(
            "/{}/",
            relpath(&realpath(&self.root.to_string_lossy()), &realpath(&repo))
        );
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| io_err("cannot create", dir, e))?;
        }
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)
            .map_err(|e| io_err("cannot open", &path, e))?;
        f.write_all(format!("\n# master-agent notes\n{entry}\n").as_bytes())
            .map_err(|e| io_err("cannot write", &path, e))?;
        Ok(Some(format!("{entry} added to {}", path.display())))
    }

    /// `bridge.py start`: become (or stay) the master of a focus (join, or attach with `attach`), render the
    /// open items, keep the notes out of git. The skill's watcher, hook check and NEXT lines are not part of it.
    /// `ASK` / `NEW_NEEDS_TITLE` come back as the only lines: answer, then start again.
    pub fn start(
        &self,
        me: &Me,
        title: Option<&str>,
        new: bool,
        attach: Option<(&str, bool)>,
        sessions: &SessionsArg,
    ) -> Result<Lines> {
        let mut lines = match attach {
            Some((id, force)) => self.attach(me, id, force, sessions)?,
            None => self.join(me, title, new, sessions)?,
        };
        if !lines
            .iter()
            .any(|l| matches!(l.split('\t').next(), Some("MINE" | "CREATED" | "ATTACHED")))
        {
            return Ok(lines);
        }
        self.items_render(me)?;
        if !self.notes_ignored()? {
            match self.exclude()? {
                Some(done) => lines.push(crate::tl!("EXCLUDED", done)),
                None => lines.push(crate::tl!(
                    "EXCLUDE_SKIPPED",
                    "not a git repository: nothing to exclude"
                )),
            }
        } else if !Path::new(&self.notes_repo()?).join(".git").exists() {
            lines.push(crate::tl!(
                "EXCLUDE_SKIPPED",
                "no .git in the project: nothing to exclude"
            ));
        }
        Ok(lines)
    }
}
