//! Focuses: one master session's share of a project (its workers, claims, open items and state).
//! Layout: `<notes>/focus/<id>/{focus.json, open-items.md, briefs/, state/}`. A port of focus.py: records are
//! kept as JSON values so keys this crate does not know survive every write.

use crate::json;
use crate::json::{Map, Value};
use crate::pyjson::{load_json, load_or, write_json};
use crate::pyutil::{gs, pystr, realpath, truthy};
use crate::{err, io_err, tl, Lines, Me, Notes, Result, HEARTBEAT_STALE_S};
use std::collections::HashMap;
use std::path::PathBuf;

/// Focus records by id, in the order of their paths (as the skill's `load_all`).
pub type Records = Map;
/// `{sessionId: archived}` from the session list; None when there is no list.
pub type Listed = Option<HashMap<String, bool>>;

pub const PAST_WORK_S: f64 = 14.0 * 24.0 * 3600.0;
pub const STALE_CLI_S: f64 = 7.0 * 24.0 * 3600.0;

/// Where `join`, `attach` and `prune` get the session list.
pub enum SessionsArg {
    /// The cache the List sessions hook keeps (the plain CLI: `claude agents` when it is older than a minute).
    Auto,
    /// A given list_sessions array; it also refreshes the cache.
    Rows(Vec<Value>),
}

impl SessionsArg {
    /// The JSON text of a list_sessions array.
    pub fn from_json(text: &str) -> Result<SessionsArg> {
        match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(rows)) => Ok(SessionsArg::Rows(rows)),
            Ok(_) => err("--sessions is not the list_sessions JSON array: not a list"),
            Err(e) => err(format!(
                "--sessions is not the list_sessions JSON array: {e}"
            )),
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct OwnArgs {
    pub worker: String,
    pub name: Option<String>,
    pub worktree: Option<String>,
    pub branch: Option<String>,
    pub repo: Option<String>,
    pub pr: Vec<i64>,
    pub docs_pr: Vec<i64>,
    pub remove: bool,
}

// -- small record helpers -----------------------------------------------------
pub fn valid_focus_id(id: &str) -> bool {
    !id.is_empty()
        && id.split('-').all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn session(rec: &Value) -> Option<&Value> {
    rec.get("session").filter(|s| truthy(s))
}
fn session_host(rec: &Value) -> Option<&str> {
    session(rec).map(|s| gs(s, "host"))
}
fn rid(rec: &Value) -> &str {
    gs(rec, "id")
}

/// The array under `key`, created when absent.
pub(crate) fn arr<'a>(rec: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    let obj = rec.as_object_mut().expect("a record is an object");
    let slot = obj.entry(key.to_string()).or_insert_with(|| json!([]));
    if !slot.is_array() {
        *slot = json!([]);
    }
    slot.as_array_mut().unwrap()
}

fn list<'a>(rec: &'a Value, key: &str) -> &'a [Value] {
    rec.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn set(obj: &mut Value, key: &str, val: Value) {
    obj.as_object_mut()
        .expect("an object")
        .insert(key.to_string(), val);
}

fn raw_id(worker: &str) -> &str {
    worker.strip_prefix("cli_").unwrap_or(worker)
}

fn held_by(records: &Records, host: &str) -> Option<String> {
    records
        .values()
        .find(|r| session_host(r) == Some(host))
        .map(|r| rid(r).to_string())
}

fn taken_from(records: &Records, host: &str) -> Vec<String> {
    records
        .values()
        .filter(|r| {
            list(r, "past_sessions")
                .iter()
                .any(|p| gs(p, "host") == host)
        })
        .map(|r| rid(r).to_string())
        .collect()
}

fn owner_of(records: &Records, worker: &str) -> Option<String> {
    records
        .values()
        .find(|r| list(r, "workers").iter().any(|w| gs(w, "id") == worker))
        .map(|r| rid(r).to_string())
}

fn release(rec: &mut Value) {
    let Some(s) = session(rec).cloned() else {
        return;
    };
    let host = gs(&s, "host").to_string();
    let past = arr(rec, "past_sessions");
    past.retain(|p| gs(p, "host") != host);
    past.push(s);
    set(rec, "session", Value::Null);
}

fn retire(rec: &mut Value, now: &str, mut worker: Value) {
    set(&mut worker, "removed", json!(now));
    let id = gs(&worker, "id").to_string();
    arr(rec, "past_work").push(worker);
    arr(rec, "workers").retain(|w| gs(w, "id") != id);
    arr(rec, "claims").retain(|c| gs(c, "worker") != id);
}

/// Table rows (without headers) and unticked tasks of a markdown file.
pub(crate) fn count_rows(text: Option<&str>) -> usize {
    let Some(text) = text else { return 0 };
    let (mut count, mut in_body) = (0, false);
    for line in crate::pyutil::universal_newlines(text)
        .split('\n')
        .map(crate::pyutil::strip)
    {
        if let Some(rest) = line.strip_prefix('|') {
            let separator = !rest.is_empty()
                && rest
                    .chars()
                    .all(|c| crate::pyutil::is_py_space(c) || c == ':' || c == '|' || c == '-')
                && line.contains('-');
            if separator {
                in_body = true;
            } else if in_body && !line.trim_matches(|c| c == '|' || c == ' ').is_empty() {
                count += 1;
            }
        } else {
            in_body = false;
            if line.starts_with("- [ ]") {
                count += 1;
            }
        }
    }
    count
}

fn read_opt(path: &PathBuf) -> Result<Option<String>> {
    crate::pyutil::read_text(path)
}

impl Notes {
    // -- records ------------------------------------------------------------
    pub fn record_path(&self, fid: &str) -> Result<PathBuf> {
        if !valid_focus_id(fid) {
            return err(format!("not a focus id: {fid}"));
        }
        Ok(self.path(&format!("focus/{fid}/focus.json")))
    }

    /// Every focus record, sorted by path (hidden folders skipped, as `glob` does).
    pub fn load_all(&self) -> Result<Records> {
        let mut dirs: Vec<PathBuf> = vec![];
        if let Ok(rd) = std::fs::read_dir(self.path("focus")) {
            for e in rd.flatten() {
                if !e.file_name().to_string_lossy().starts_with('.')
                    && e.path().join("focus.json").exists()
                {
                    dirs.push(e.path().join("focus.json"));
                }
            }
        }
        dirs.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
        let mut records = Records::new();
        for path in dirs {
            if let Some(rec) = load_json(&path)? {
                if rec.get("id").and_then(Value::as_str).is_none() {
                    return err(format!("unreadable JSON in {}: no \"id\"", path.display()));
                }
                records.insert(rid(&rec).to_string(), rec);
            }
        }
        Ok(records)
    }

    pub fn save_record(&self, rec: &Value) -> Result<()> {
        write_json(&self.record_path(rid(rec))?, rec)
    }

    fn make_folders(&self, fid: &str) -> Result<()> {
        for sub in ["briefs", "state"] {
            let d = self.path(&format!("focus/{fid}/{sub}"));
            std::fs::create_dir_all(&d).map_err(|e| io_err("cannot create", &d, e))?;
        }
        Ok(())
    }

    fn new_session(&self, me: &Me) -> Value {
        let stamp = self.clock.now_iso();
        json!({"host": me.host, "cli": me.cli, "app": me.app, "attached": stamp, "heartbeat": stamp})
    }

    pub(crate) fn touch_pub(&self, rec: &mut Value, me: &Me) {
        self.touch(rec, me)
    }

    fn touch(&self, rec: &mut Value, me: &Me) {
        let now = self.clock.now_iso();
        if let Some(s) = rec.get_mut("session").and_then(Value::as_object_mut) {
            s.insert("cli".into(), json!(me.cli));
            s.insert("app".into(), json!(me.app));
            s.insert("heartbeat".into(), json!(now));
        }
    }

    /// The id of the focus this session holds, or the TAKEN_OVER / NOT_ATTACHED refusal.
    pub(crate) fn my_focus(&self, records: &Records, me: &Me) -> Result<String> {
        if let Some(id) = held_by(records, &me.host) {
            return Ok(id);
        }
        if let Some(lost) = taken_from(records, &me.host).first() {
            return err(format!("TAKEN_OVER: {lost} belongs to another session now"));
        }
        err("NOT_ATTACHED: run join first")
    }

    // -- sessions -----------------------------------------------------------
    fn read_sessions(&self, me: &Me, src: &SessionsArg) -> Result<Listed> {
        let rows = match src {
            SessionsArg::Auto => {
                let rows = if me.host.starts_with("cli_") {
                    self.cli_sessions_cache()?
                } else {
                    self.cached_sessions(crate::sessions::SESSIONS_FRESH_S)
                };
                match rows {
                    None => return Ok(None),
                    Some(r) => r,
                }
            }
            SessionsArg::Rows(rows) => {
                for s in rows {
                    if s.get("sessionId").is_none() {
                        return err("--sessions is not the list_sessions JSON array: 'sessionId'");
                    }
                }
                self.save_sessions(rows)?;
                rows.clone()
            }
        };
        Ok(Some(
            rows.iter()
                .filter(|s| s.is_object())
                .filter_map(|s| {
                    let id = s.get("sessionId")?.as_str().filter(|i| !i.is_empty())?;
                    Some((id.to_string(), s.get("isArchived").is_some_and(truthy)))
                })
                .collect(),
        ))
    }

    // -- status -------------------------------------------------------------
    fn status_of(&self, rec: &Value, listed: &Listed, me: &Me) -> &'static str {
        let Some(s) = session(rec) else {
            return "released";
        };
        let host = gs(s, "host");
        if host == me.host {
            return "live"; // list_sessions leaves out the session that calls it
        }
        if let Some(l) = listed {
            if gs(s, "app") == me.app {
                if let Some(archived) = l.get(host) {
                    return if *archived { "closed" } else { "live" };
                }
            }
        }
        "unseen" // no list, another app, or not in the list
    }

    fn is_stale(&self, rec: &Value) -> bool {
        self.clock.age_seconds(
            session(rec)
                .and_then(|s| s.get("heartbeat"))
                .and_then(Value::as_str),
        ) > HEARTBEAT_STALE_S
    }

    fn unattended(&self, rec: &Value, status: &str) -> bool {
        status == "released" || status == "closed" || (status == "unseen" && self.is_stale(rec))
    }

    /// A CLI master's view of a focus another CLI session holds: that session is never provably dead.
    fn cli_rival(&self, rec: &Value, me: &Me) -> bool {
        session_host(rec)
            .is_some_and(|h| me.host.starts_with("cli_") && h.starts_with("cli_") && h != me.host)
    }

    /// Open entries of a focus: the items of items.py plus the rows of the hand-written legacy file;
    /// without items.json, the rows of a hand-written open-items.md.
    pub fn open_items(&self, fid: &str) -> Result<usize> {
        let base = self.path(&format!("focus/{fid}"));
        let items = load_json(&base.join("items.json"))?;
        let Some(items) = items else {
            let md = read_opt(&base.join("open-items.md"))?;
            return match md {
                None => Ok(0),
                Some(text) if !text.contains("<!-- generated by items.py") => {
                    Ok(count_rows(Some(&text)))
                }
                Some(_) => Ok(count_rows(
                    read_opt(&base.join("open-items.legacy.md"))?.as_deref(),
                )),
            };
        };
        let n = items
            .get("items")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        Ok(n + count_rows(read_opt(&base.join("open-items.legacy.md"))?.as_deref()))
    }

    fn describe(&self, rec: &Value, status: &str) -> Result<String> {
        let beat = session(rec)
            .and_then(|s| s.get("heartbeat"))
            .and_then(Value::as_str)
            .filter(|b| !b.is_empty());
        let ago = match beat {
            Some(b) => {
                let age = self.clock.age_seconds(Some(b));
                if age.is_finite() {
                    format!("{}m", (age / 60.0).floor() as i64)
                } else {
                    "-".into()
                }
            }
            None => "-".into(),
        };
        Ok(tl!(
            "FOCUS",
            rid(rec),
            status,
            pystr(&rec["title"]),
            format!("items={}", self.open_items(rid(rec))?),
            format!("workers={}", list(rec, "workers").len()),
            format!("heartbeat={ago}")
        ))
    }

    /// Who handles what nobody owns: the longest-attached session that is live and still watching.
    fn duty_focus(&self, records: &Records) -> Option<String> {
        records
            .values()
            .filter(|r| {
                session(r).is_some_and(|s| !truthy(s.get("off").unwrap_or(&Value::Null)))
                    && !self.is_stale(r)
            })
            .min_by(|a, b| {
                let key = |r: &Value| {
                    (
                        gs(session(r).unwrap(), "attached").to_string(),
                        rid(r).to_string(),
                    )
                };
                key(a).cmp(&key(b))
            })
            .map(|r| rid(r).to_string())
    }

    /// Retire the workers the session list shows archived; forget old past_work. Returns the retired.
    fn prune_record(&self, rec: &mut Value, listed: &HashMap<String, bool>) -> Vec<Value> {
        let now = self.clock.now_iso();
        let gone: Vec<Value> = list(rec, "workers")
            .iter()
            .filter(|w| listed.get(gs(w, "id")) == Some(&true))
            .cloned()
            .collect();
        for w in &gone {
            retire(rec, &now, w.clone());
        }
        if rec.get("past_work").is_some() {
            for w in arr(rec, "past_work") {
                if w.get("removed").is_none() {
                    set(w, "removed", json!(now)); // entries from before this field
                }
            }
            let clock = self.clock;
            arr(rec, "past_work").retain(|w| {
                clock.age_seconds(w.get("removed").and_then(Value::as_str)) < PAST_WORK_S
            });
        }
        gone
    }

    fn cli_idle_seconds(&self, meta: &Value) -> f64 {
        let d = self.path(&format!("workers/{}", gs(meta, "name")));
        let mut paths: Vec<PathBuf> = ["meta.json", "sent.jsonl", "out.jsonl"]
            .iter()
            .map(|n| d.join(n))
            .collect();
        if let Some(t) = self.find_transcript(gs(meta, "session_id")) {
            paths.push(t);
        }
        let stamps: Vec<f64> = paths
            .iter()
            .filter_map(|p| {
                p.metadata()
                    .ok()?
                    .modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_secs_f64())
            })
            .collect();
        match stamps.iter().cloned().reduce(f64::max) {
            Some(newest) => self.clock.unix() - newest,
            None => 0.0,
        }
    }

    /// Retire the `cli_` workers that ended and did nothing for 7 days: no session list ever shows them
    /// archived, so nothing else would, and a stale one keeps its focus in join's ASK list.
    fn retire_stale_cli(&self, rec: &mut Value) -> Vec<Value> {
        let mut gone = vec![];
        let now = self.clock.now_iso();
        for w in list(rec, "workers").to_vec() {
            let name = gs(&w, "name");
            let ok_name = name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                && name.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-')
                });
            if !gs(&w, "id").starts_with("cli_") || !ok_name {
                continue;
            }
            let Ok(Some(meta)) = load_json(&self.path(&format!("workers/{name}/meta.json"))) else {
                continue;
            };
            if truthy(&meta)
                && self.cli_idle_seconds(&meta) > STALE_CLI_S
                && self.probe.ended(&meta)
            {
                retire(rec, &now, w.clone());
                gone.push(w);
            }
        }
        gone
    }

    // -- commands -----------------------------------------------------------
    /// At start. `MINE` (already attached), or the focuses and `ASK <ids>` when unattended ones have open
    /// work (nothing is created: attach one, or join again with `new`), or `CREATED <id>`.
    pub fn join(
        &self,
        me: &Me,
        title: Option<&str>,
        new: bool,
        sessions: &SessionsArg,
    ) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let listed = self.read_sessions(me, sessions)?;
        self.ensure_config()?;
        let mut records = self.load_all()?;
        let mut out = vec![];
        if let Some(id) = held_by(&records, &me.host) {
            let rec = records.get_mut(&id).unwrap();
            self.touch(rec, me);
            self.save_record(rec)?;
            out.push(tl!("MINE", id, pystr(&rec["title"])));
            return Ok(out);
        }
        let lost = taken_from(&records, &me.host);
        for id in &lost {
            let holder = session_host(&records[id]).unwrap_or("-").to_string();
            out.push(tl!("TAKEN_OVER", id, format!("by={holder}")));
        }
        let mut waiting = vec![];
        for id in records.keys().cloned().collect::<Vec<_>>() {
            if !self.in_folder(&records[&id]) {
                continue; // another folder's focus: neither listed nor suggested (attach by id still works)
            }
            let rec = records.get_mut(&id).unwrap();
            if !self.retire_stale_cli(rec).is_empty() {
                self.save_record(rec)?;
            }
            let rec = &records[&id];
            let status = self.status_of(rec, &listed, me);
            out.push(self.describe(rec, status)?);
            if (self.unattended(rec, status) || self.cli_rival(rec, me))
                && (!list(rec, "workers").is_empty() || self.open_items(&id)? > 0)
            {
                waiting.push(id);
            }
        }
        if (!waiting.is_empty() || !lost.is_empty()) && !new {
            let ids = if waiting.is_empty() {
                "-".to_string()
            } else {
                waiting.join(",")
            };
            out.push(tl!(
                "ASK",
                ids,
                "attach one, or join again with --new --title"
            ));
            return Ok(out);
        }
        let Some(title) = title.filter(|t| !t.is_empty()) else {
            out.push("NEW_NEEDS_TITLE".to_string());
            return Ok(out);
        };
        out.push(self.create(&records, me, title)?);
        Ok(out)
    }

    fn create(&self, records: &Records, me: &Me, title: &str) -> Result<String> {
        use unicode_normalization::UnicodeNormalization;
        let ascii: String = title
            .replace('đ', "d")
            .replace('Đ', "D")
            .nfkd()
            .filter(char::is_ascii)
            .collect::<String>()
            .to_lowercase();
        let mut slug = String::new();
        for c in ascii.chars() {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                slug.push(c);
            } else if !slug.ends_with('-') {
                slug.push('-');
            }
        }
        let slug: String = slug
            .chars()
            .take(24)
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        let slug = if slug.is_empty() {
            "focus".to_string()
        } else {
            slug
        };
        let host = me.host.to_lowercase();
        let host = host
            .strip_prefix("local_")
            .or_else(|| host.strip_prefix("cli_"))
            .unwrap_or(&host);
        let tail: String = host
            .chars()
            .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            .collect();
        let tail = if tail.is_empty() {
            "0000".to_string()
        } else {
            tail
        };
        let take = |n: usize| tail.chars().take(n).collect::<String>();
        let mut size = 4;
        let mut fid = format!("{slug}-{}", take(size));
        while records.contains_key(&fid) {
            size += 1;
            fid = if size <= tail.chars().count() {
                format!("{slug}-{}", take(size))
            } else {
                format!("{slug}-{tail}-{size}")
            };
        }
        self.make_folders(&fid)?;
        let md = self.path(&format!("focus/{fid}/open-items.md"));
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&md)
                .map_err(|e| io_err("cannot open", &md, e))?;
            f.write_all(format!("# Open items: {title}\n").as_bytes())
                .map_err(|e| io_err("cannot write", &md, e))?;
        }
        let mut rec = json!({"id": fid, "title": title, "session": self.new_session(me), "past_sessions": json!([]), "workers": json!([]), "claims": json!([])});
        if let Some(folder) = &self.folder {
            set(&mut rec, "folder", json!(folder.to_string_lossy().into_owned()));
        }
        self.save_record(&rec)?;
        Ok(tl!("CREATED", fid, title))
    }

    /// Whether `rec` belongs to `self.folder` (always true without one). A focus records its folder when it is
    /// created. An older one has none: it belongs where its master sessions ran (the `cwd` in their transcripts;
    /// any one session in this folder is enough); with no transcript to read, it belongs to the folder that
    /// holds the notes (config.json `repo`).
    fn in_folder(&self, rec: &Value) -> bool {
        let Some(folder) = &self.folder else {
            return true;
        };        if let Some(f) = rec.get("folder").and_then(Value::as_str).filter(|f| !f.is_empty()) {
            return realpath(f) == *folder;
        }
        let mut known = false;
        for s in session(rec).into_iter().chain(list(rec, "past_sessions")) {
            let sid = match gs(s, "cli") {
                "" => gs(s, "host").strip_prefix("cli_").unwrap_or(""),
                cli => cli,
            };
            if let Some(cwd) = self.transcript_cwd(sid) {
                known = true;
                if realpath(&cwd) == *folder {
                    return true;
                }
            }
        }
        if known {
            return false;
        }
        self.notes_repo().is_ok_and(|r| realpath(&r) == *folder)
    }

    /// The `cwd` the first lines of a session's transcript name.
    fn transcript_cwd(&self, session_id: &str) -> Option<String> {
        use std::io::BufRead;
        let file = std::fs::File::open(self.find_transcript(session_id)?).ok()?;
        std::io::BufReader::new(file)
            .lines()
            .take(200)
            .map_while(|l| l.ok())
            .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
            .find_map(|v| v.get("cwd").and_then(Value::as_str).filter(|c| !c.is_empty()).map(String::from))
    }

    pub fn list(&self, me: &Me, sessions: &SessionsArg) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let listed = self.read_sessions(me, sessions)?;
        self.load_all()?
            .values()
            .map(|r| self.describe(r, self.status_of(r, &listed, me)))
            .collect()
    }

    /// Take over a focus: prunes archived workers (PRUNED), prints its WORKER lines. A focus held by a live
    /// session needs `force` (the user's word).
    pub fn attach(&self, me: &Me, id: &str, force: bool, sessions: &SessionsArg) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let listed = self.read_sessions(me, sessions)?;
        self.record_path(id)?; // validates the id
        let mut records = self.load_all()?;
        let Some(target) = records.get(id) else {
            return err(format!("no such focus: {id}"));
        };
        if session_host(target) != Some(me.host.as_str()) {
            let status = self.status_of(target, &listed, me);
            let holder = session_host(target).unwrap_or("").to_string();
            if !force && self.cli_rival(target, me) && !self.unattended(target, status) {
                return err(format!("{id} is held by another CLI session ({holder}), which may still be running; attaching it needs the user's go-ahead: --force"));
            }
            if !force && !self.unattended(target, status) {
                return err(format!("{id} is {status} (session {holder}); --force only if the user says to take it over"));
            }
            for other in records.keys().cloned().collect::<Vec<_>>() {
                let rec = records.get_mut(&other).unwrap();
                if other != id && session_host(rec) == Some(me.host.as_str()) {
                    release(rec); // one session holds one focus
                    self.save_record(rec)?;
                }
            }
            let new_session = self.new_session(me);
            let target = records.get_mut(id).unwrap();
            release(target);
            arr(target, "past_sessions").retain(|p| gs(p, "host") != me.host);
            set(target, "session", new_session);
        } else {
            self.touch(records.get_mut(id).unwrap(), me);
        }
        let target = records.get_mut(id).unwrap();
        let gone = match &listed {
            Some(l) => self.prune_record(target, l),
            None => vec![],
        };
        self.save_record(target)?;
        let mut out = vec![tl!("ATTACHED", id, pystr(&target["title"]))];
        for w in &gone {
            out.push(tl!("PRUNED", pystr(&w["id"]), pystr(&w["name"])));
        }
        let workers = list(target, "workers");
        if workers
            .iter()
            .any(|w| !matches!(w.get("app"), None | Some(Value::Null)) && w["app"] != json!(me.app))
        {
            out.push(tl!("OTHER_APP", "workers of another app cannot be read or messaged: start a new worker from the branch"));
        }
        for w in workers {
            let app = if truthy(&w["app"]) {
                pystr(&w["app"])
            } else {
                "unknown".into()
            };
            let prs = list(w, "prs")
                .iter()
                .map(pystr)
                .collect::<Vec<_>>()
                .join(",");
            out.push(tl!(
                "WORKER",
                pystr(&w["id"]),
                pystr(&w["name"]),
                pystr(&w["branch"]),
                format!("app={app}"),
                format!("prs={prs}"),
                pystr(&w["worktree"])
            ));
        }
        Ok(out)
    }

    /// A short worker can end its turn before its ownership is recorded. The hook then gave that stop to the
    /// duty focus; print the latest one, and queue it for the user unless the user is the duty focus.
    fn deliver_early_stop(
        &self,
        records: &Records,
        mine: &str,
        worker: &str,
        out: &mut Lines,
    ) -> Result<()> {
        let mut early: Option<Value> = None;
        let mut queued = false;
        for fid in records.keys() {
            let path = self.path(&format!("focus/{fid}/state/inbox.jsonl"));
            let Some(text) = read_opt(&path)? else {
                continue;
            };
            for line in crate::pyutil::splitlines(&text) {
                let Ok(event) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                if gs(&event, "type") == "unowned"
                    && raw_id(gs(&event, "host")) == raw_id(worker)
                    && early
                        .as_ref()
                        .map(|e| gs(&event, "ts") >= gs(e, "ts"))
                        .unwrap_or(true)
                {
                    early = Some(event);
                    queued = fid == mine;
                }
            }
        }
        if let Some(e) = early {
            if !queued {
                let mut copy = e.clone();
                set(&mut copy, "type", json!("stop"));
                crate::pyjson::append_line(
                    &self.path(&format!("focus/{mine}/state/inbox.jsonl")),
                    &copy,
                )?;
            }
            out.push(tl!("EARLIER_STOP", worker, gs(&e, "ts"), gs(&e, "text")));
        }
        Ok(())
    }

    /// Record (or with `remove` retire) a worker of this focus. The skill's plan gate (plan.py) is not part of it.
    pub fn own(&self, me: &Me, a: &OwnArgs) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let mut records = self.load_all()?;
        let mine_id = self.my_focus(&records, me)?;
        if let Some(other) = owner_of(&records, &a.worker) {
            if other != mine_id {
                return err(format!("{} is owned by focus {other}; use move", a.worker));
            }
        }
        let now = self.clock.now_iso();
        let mine = records.get_mut(&mine_id).unwrap();
        let existing = list(mine, "workers")
            .iter()
            .find(|w| gs(w, "id") == a.worker)
            .cloned();
        let new = existing.is_none() && !a.remove;
        if a.remove {
            if let Some(w) = existing {
                retire(mine, &now, w); // its PRs may merge or deploy after the session is archived
            }
            arr(mine, "claims").retain(|c| gs(c, "worker") != a.worker);
        } else {
            if existing.is_none() {
                arr(mine, "workers").push(json!({"id": a.worker, "name": "", "worktree": "", "branch": "", "prs": json!([]), "app": me.app}));
            }
            if a.repo.as_deref().is_some_and(|r| !crate::pyutil::is_abs(r)) {
                return err("--repo needs an absolute path");
            }
            let worker = arr(mine, "workers")
                .iter_mut()
                .find(|w| gs(w, "id") == a.worker)
                .unwrap();
            for (key, val) in [
                ("name", &a.name),
                ("worktree", &a.worktree),
                ("branch", &a.branch),
                ("repo", &a.repo),
            ] {
                if let Some(v) = val {
                    set(worker, key, json!(v));
                }
            }
            if a.repo.is_some() {
                worker.as_object_mut().unwrap().shift_remove("repo_auto"); // said by hand: no longer a guess the sweep may update
            }
            let merged = |old: &[Value], add: &[i64]| -> Value {
                let mut all: Vec<i64> = old
                    .iter()
                    .filter_map(Value::as_i64)
                    .chain(add.iter().cloned())
                    .collect();
                all.sort();
                all.dedup();
                json!(all)
            };
            let prs = merged(list(worker, "prs"), &a.pr);
            set(worker, "prs", prs);
            if !a.docs_pr.is_empty() {
                let d = merged(list(worker, "docs_prs"), &a.docs_pr);
                set(worker, "docs_prs", d);
            }
            let name = gs(worker, "name").to_string();
            for claim in arr(mine, "claims") {
                // claimed by name before the session existed
                if !name.is_empty()
                    && gs(claim, "name") == name
                    && !truthy(claim.get("worker").unwrap_or(&Value::Null))
                {
                    set(claim, "worker", json!(a.worker));
                }
            }
        }
        self.touch(mine, me);
        self.save_record(mine)?;
        let mut out = vec![tl!(
            if a.remove { "REMOVED" } else { "OWNED" },
            a.worker,
            mine_id
        )];
        if new {
            self.deliver_early_stop(&records, &mine_id, &a.worker, &mut out)?;
        }
        Ok(out)
    }

    /// A worker opened (or readied, merged) PRs by its own tool call: add them to the worker's `prs` in the focus that holds it, so the PR lane
    /// can tell whose they are. `ids` are the forms of its id (`cli_<session>`, `<session>`). `branch` and `worktree` fill only what is empty: one
    /// the master set by hand stays. The worker's focus is found by the worker, not by the master (a hook has no master): a worker no focus
    /// holds changes nothing. Idempotent; the focus id when the worker was found.
    pub fn record_worker_pr(&self, ids: &[&str], prs: &[i64], branch: Option<&str>, worktree: Option<&str>) -> Result<Option<String>> {
        let _g = self.focus_lock()?;
        let mut records = self.load_all()?;
        let Some(fid) = records
            .values()
            .find(|r| list(r, "workers").iter().any(|w| ids.contains(&gs(w, "id"))))
            .map(|r| rid(r).to_string())
        else {
            return Ok(None);
        };
        let rec = records.get_mut(&fid).unwrap();
        let worker = arr(rec, "workers").iter_mut().find(|w| ids.contains(&gs(w, "id"))).unwrap();
        let before = worker.clone();
        let mut all: Vec<i64> = list(worker, "prs")
            .iter()
            .filter_map(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .chain(prs.iter().cloned())
            .collect();
        all.sort();
        all.dedup();
        if list(worker, "prs").iter().map(|v| v.as_i64()).collect::<Vec<_>>() != all.iter().map(|n| Some(*n)).collect::<Vec<_>>() {
            set(worker, "prs", json!(all));
        }
        for (key, val) in [("branch", branch), ("worktree", worktree)] {
            if let Some(v) = val.filter(|v| !v.is_empty()) {
                if gs(worker, key).is_empty() {
                    set(worker, key, json!(v));
                }
            }
        }
        if *worker != before {
            self.save_record(rec)?;
        }
        Ok(Some(fid))
    }

    /// Hand a worker and its claims to another focus.
    pub fn move_worker(&self, _me: &Me, worker: &str, to: &str) -> Result<Lines> {
        let _g = self.focus_lock()?;
        self.record_path(to)?; // validates the id
        let mut records = self.load_all()?;
        let Some(source_id) = owner_of(&records, worker) else {
            return err(format!("no focus owns {worker}"));
        };
        if !records.contains_key(to) {
            return err(format!("no such focus: {to}"));
        }
        if source_id != to {
            for (key, field) in [("workers", "id"), ("claims", "worker")] {
                let moved: Vec<Value> = list(&records[&source_id], key)
                    .iter()
                    .filter(|x| gs(x, field) == worker)
                    .cloned()
                    .collect();
                arr(records.get_mut(to).unwrap(), key).extend(moved);
                arr(records.get_mut(&source_id).unwrap(), key).retain(|x| gs(x, field) != worker);
            }
            self.save_record(&records[to])?; // first, so an interrupted move never leaves the worker unowned
            self.save_record(&records[&source_id])?;
        }
        Ok(vec![tl!("MOVED", worker, source_id, to)])
    }

    /// Archived workers -> past_work (PRUNED sid name); past_work older than 14 days is forgotten. A stale
    /// ended `cli_` worker goes there too. In the plain CLI no session list is needed.
    pub fn prune(&self, me: &Me, sessions: &SessionsArg) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let listed = self.read_sessions(me, sessions)?;
        let mut out = vec![];
        if listed.is_none() {
            if !me.host.starts_with("cli_") {
                return err(
                    "NEED_SESSIONS: call List sessions (include_archived true, limit 200) first",
                );
            }
            out.push(tl!(
                "NOTICE",
                "no session list (`claude agents` gave none): only the CLI workers were checked"
            ));
        }
        let mut records = self.load_all()?;
        let id = self
            .my_focus(&records, me)
            .map_err(|e| e.after(out.clone()))?;
        let mine = records.get_mut(&id).unwrap();
        let mut gone = self.prune_record(mine, &listed.unwrap_or_default());
        gone.extend(self.retire_stale_cli(mine));
        self.touch(mine, me);
        self.save_record(mine)?;
        for w in gone {
            out.push(tl!("PRUNED", pystr(&w["id"]), pystr(&w["name"])));
        }
        Ok(out)
    }

    /// The window closed this worker because its account is not the master's any more: it leaves whatever focus holds it, with its claims.
    /// `ids`: the forms of its id. No master is needed (the new one has attached nothing yet).
    pub fn drop_worker(&self, ids: &[&str]) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let now = self.clock.now_iso();
        let mut out = vec![];
        for (fid, mut rec) in self.load_all()? {
            let held: Vec<Value> = list(&rec, "workers").iter().filter(|w| ids.contains(&gs(w, "id"))).cloned().collect();
            if held.is_empty() {
                continue;
            }
            for w in held {
                let id = gs(&w, "id").to_string();
                retire(&mut rec, &now, w);
                out.push(tl!("REMOVED", id, fid));
            }
            self.save_record(&rec)?;
        }
        Ok(out)
    }

    /// The CLI session `old` goes on as `new` (a fork on another account): as a focus's master, its workers and their claims.
    pub fn rename_session(&self, old: &str, new: &str) -> Result<()> {
        let _g = self.focus_lock()?;
        let (was, now) = (format!("cli_{old}"), format!("cli_{new}"));
        let moved = |v: &str| if v == was { Some(now.clone()) } else if v == old { Some(new.to_string()) } else { None };
        for (_, mut rec) in self.load_all()? {
            let mut changed = false;
            if let Some(s) = rec.get_mut("session").and_then(Value::as_object_mut) {
                for key in ["host", "cli"] {
                    if let Some(v) = s.get(key).and_then(Value::as_str).and_then(moved) {
                        s.insert(key.into(), json!(v));
                        changed = true;
                    }
                }
            }
            for (key, field) in [("workers", "id"), ("claims", "worker")] {
                if !list(&rec, key).iter().any(|x| moved(gs(x, field)).is_some()) {
                    continue;
                }
                for x in arr(&mut rec, key) {
                    if let Some(v) = moved(gs(x, field)) {
                        set(x, field, json!(v));
                        changed = true;
                    }
                }
            }
            if changed {
                self.save_record(&rec)?;
            }
        }
        Ok(())
    }

    /// The window left the conversation of the CLI session `host` for good (another account): its focus is free to attach.
    pub fn release_host(&self, host: &str) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let mut out = vec![];
        for (fid, mut rec) in self.load_all()? {
            if session_host(&rec) == Some(host) {
                release(&mut rec);
                self.save_record(&rec)?;
                out.push(tl!("RELEASED", host, fid));
            }
        }
        Ok(out)
    }

    /// Refresh; `TAKEN_OVER` when another session has the focus.
    pub fn heartbeat(&self, me: &Me) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let mut records = self.load_all()?;
        if let Some(id) = held_by(&records, &me.host) {
            let mine = records.get_mut(&id).unwrap();
            self.touch(mine, me);
            self.save_record(mine)?;
            return Ok(vec![tl!("HEARTBEAT", id)]);
        }
        if let Some(id) = taken_from(&records, &me.host).first() {
            let holder = session_host(&records[id]).unwrap_or("-");
            return Ok(vec![tl!("TAKEN_OVER", id, format!("by={holder}"))]);
        }
        Ok(vec!["NOT_ATTACHED".into()])
    }

    /// `DUTY <id> mine=yes|no` | `NO_DUTY`: the longest-attached live focus, which handles what no focus owns.
    pub fn duty(&self, me: &Me) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let records = self.load_all()?;
        Ok(match self.duty_focus(&records) {
            None => vec!["NO_DUTY".into()],
            Some(id) => {
                let mine = if session_host(&records[&id]) == Some(me.host.as_str()) {
                    "yes"
                } else {
                    "no"
                };
                vec![tl!("DUTY", id, format!("mine={mine}"))]
            }
        })
    }

    /// A read-only look at the focus of this session, for the tool layer: the record and its id.
    pub fn my_record(&self, me: &Me) -> Result<Value> {
        let records = self.load_all()?;
        let id = self.my_focus(&records, me)?;
        Ok(records[&id].clone())
    }

    /// `load_or` for callers that read other files of the notes folder.
    pub fn read_json(&self, rel: &str) -> Result<Value> {
        load_or(&self.path(rel), Value::Null)
    }

    pub fn realpath_of(&self, p: &str) -> PathBuf {
        realpath(p)
    }
}
