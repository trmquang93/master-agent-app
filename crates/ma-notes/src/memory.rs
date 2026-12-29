//! Shared memory: `<notes>/notes.md`, read by every focus and written only through here (a port of memory.py).
//! Entries are dated lines in the `## Log` section; every other byte of notes.md stays as it was.

use crate::json;
use crate::json::Value;
use crate::pyjson::{append_line, load_json, write_atomic, write_json};
use crate::pyutil::{gs, read_text, squash, strip};
use crate::{err, io_err, tl, Lines, Me, Notes, Result, LEASE_S, WATCH_STALE_S};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub const KINDS: [&str; 3] = ["decision", "fact", "rule"];
pub const LOG_KEEP: usize = 30;
pub const NOTES_MAX_LINES: usize = 150;
/// The size budget of notes.md, in characters (what the context pays for is tokens, which follow characters).
/// `add` refuses over it (a rule the user just gave excepted) until notes.md is rewritten under `lock` / `unlock`.
pub const NOTES_MAX_CHARS: usize = 12_000;

/// A rule of notes.md: a line the user gave (or wrote), with its continuation lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// `[x]` of a log entry (the focus that recorded it); None for a hand-written line.
    pub tag: Option<String>,
    /// As written, without the list marker; continuation lines follow after `\n`.
    pub text: String,
}

/// The first line of a rule entry: `- 2026-12-01 10:00 [focus] rule: text`, also without the date or the tag (`- rule: text`).
fn rule_entry_re() -> Regex {
    Regex::new(r"^[-*]\s+(?:(\d{4}-\d{2}-\d{2}(?:[ T]\d{2}:\d{2})?)\s+)?(?:\[([^\]]*)\]\s+)?(?i:rule)\s*:\s*\S").unwrap()
}

fn is_separator_row(line: &str) -> bool {
    let t = line.trim();
    t.contains('-') && t.contains('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// Every rule of a notes.md text: the `rule:` entries (dated or not, anywhere) and every line under a heading that names rules
/// (`# Rules`, `## Project rules`): bullets, numbered items, plain lines and table rows (not the table header or its separator).
/// An indented line after a rule belongs to it. Pure: the same text gives the same rules.
pub fn rules_in(text: &str) -> Vec<Rule> {
    let entry = rule_entry_re();
    let heading = Regex::new(r"(?i)^#{1,6}\s+.*\brules?\b").unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let mut rules: Vec<Rule> = vec![];
    let (mut open, mut in_section) = (false, false);
    for (i, line) in lines.iter().enumerate() {
        let line = line.trim_end();
        if line.starts_with('#') {
            in_section = heading.is_match(line);
            open = false;
            continue;
        }
        if let Some(c) = entry.captures(line) {
            rules.push(Rule {
                tag: c.get(2).map(|t| t.as_str().to_string()),
                text: line[2..].trim_start().to_string(),
            });
            open = true;
            continue;
        }
        if open && (line.starts_with(' ') || line.starts_with('\t')) && !line.trim().is_empty() {
            let last = rules.last_mut().unwrap();
            last.text.push('\n');
            last.text.push_str(line);
            continue;
        }
        open = false;
        let header = lines.get(i + 1).is_some_and(|n| is_separator_row(n)) && line.contains('|');
        if in_section
            && !line.trim().is_empty()
            && !line.trim_start().starts_with("<!--")
            && !is_separator_row(line)
            && !header
        {
            let body = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .unwrap_or(line);
            rules.push(Rule {
                tag: None,
                text: body.trim_start().to_string(),
            });
            open = true;
        }
    }
    rules
}

struct Paths {
    notes: PathBuf,
    lock: PathBuf,
    lease: PathBuf,
    queue: PathBuf,
    /// notes.md as it was when the lock was taken: unlock compares its rules with the rewrite's
    before: PathBuf,
    /// exists once the rules of archive/ are back in notes.md
    migrated: PathBuf,
}

fn heading_re() -> Regex {
    Regex::new(r"(?m)^## Log\b.*$").unwrap()
}
fn section_end_re() -> Regex {
    Regex::new(r"(?m)^#{1,2} ").unwrap()
}

fn read(path: &PathBuf) -> Result<String> {
    Ok(read_text(path)?.unwrap_or_default())
}

fn digest(path: &PathBuf) -> Result<String> {
    let text = read(path)?;
    Ok(Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

impl Notes {
    fn memory_paths(&self) -> Paths {
        Paths {
            notes: self.path("notes.md"),
            lock: self.path("state/memory.lock"),
            lease: self.path("state/memory-lease.json"),
            queue: self.path("state/memory-queue.jsonl"),
            before: self.path("state/memory-lock-before.md"),
            migrated: self.path("state/rules-migrated"),
        }
    }

    fn lease_active(&self, lease: &Option<Value>) -> bool {
        match lease {
            Some(l) if crate::pyutil::truthy(l) => {
                self.clock
                    .age_seconds(l.get("expires").and_then(Value::as_str))
                    < 0.0
            }
            _ => false,
        }
    }

    /// Add lines at the end of the `## Log` section, leaving every other byte as it was.
    fn append_entries(&self, path: &PathBuf, entries: &[String]) -> Result<()> {
        let mut text = read(path)?;
        let re = heading_re();
        if re.find(&text).is_none() {
            text = if !strip(&text).is_empty() {
                format!("{}\n\n## Log\n", text.trim_end_matches('\n'))
            } else {
                "## Log\n".into()
            };
        }
        let heading = re.find(&text).unwrap();
        let end = section_end_re()
            .find_at(&text, heading.end())
            .map(|m| m.start())
            .unwrap_or(text.len());
        let section = text[..end].trim_end_matches('\n');
        let gap = if text[section.len()..end].is_empty() {
            "\n"
        } else {
            &text[section.len()..end]
        };
        write_atomic(
            path,
            &format!("{section}\n{}{gap}{}", entries.join("\n"), &text[end..]),
        )
    }

    /// Move Log entries beyond the newest 30 to `archive/notes-log-<month>.md`. Everything outside the Log
    /// section keeps every byte. Returns how many entries moved.
    fn rotate(&self) -> Result<usize> {
        let path = self.path("notes.md");
        let text = read(&path)?;
        let Some(heading) = heading_re().find(&text) else {
            return Ok(0);
        };
        if text.matches('\n').count() <= NOTES_MAX_LINES {
            return Ok(0);
        }
        let end = section_end_re()
            .find_at(&text, heading.end())
            .map(|m| m.start())
            .unwrap_or(text.len());
        let lines: Vec<&str> = text[heading.end()..end].split('\n').collect();
        let mut entries: Vec<[usize; 2]> = vec![]; // [start, stop) line ranges; an indented line belongs to the entry above it
        for (i, line) in lines.iter().enumerate() {
            if line.starts_with("- ") {
                entries.push([i, i + 1]);
            } else if let Some(last) = entries.last_mut() {
                if (line.starts_with(' ') || line.starts_with('\t')) && last[1] == i {
                    last[1] = i + 1;
                }
            }
        }
        if entries.len() <= LOG_KEEP {
            return Ok(0);
        }
        let entry = rule_entry_re();
        // a rule never leaves notes.md: only the other entries beyond the newest 30 move
        let moving: Vec<[usize; 2]> = entries[..entries.len() - LOG_KEEP]
            .iter()
            .copied()
            .filter(|[start, _]| !entry.is_match(lines[*start]))
            .collect();
        if moving.is_empty() {
            return Ok(0);
        }
        let month_re = Regex::new(r"^- (\d{4}-\d{2})-\d{2}").unwrap();
        let mut gone = std::collections::HashSet::new();
        let mut by_month: Vec<(String, Vec<&str>)> = vec![];
        for [start, stop] in &moving {
            gone.extend(*start..*stop);
            let month = month_re
                .captures(lines[*start])
                .map(|c| c[1].to_string())
                .unwrap_or_else(|| "undated".into());
            let slot = match by_month.iter().position(|(m, _)| *m == month) {
                Some(i) => i,
                None => {
                    by_month.push((month, vec![]));
                    by_month.len() - 1
                }
            };
            by_month[slot].1.extend(&lines[*start..*stop]);
        }
        for (month, moved) in &by_month {
            let target = self.path(&format!("archive/notes-log-{month}.md"));
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir).map_err(|e| io_err("cannot create", dir, e))?;
            }
            let new = !target.exists();
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&target)
                .map_err(|e| io_err("cannot open", &target, e))?;
            let head = if new {
                format!("# notes.md Log, {month} (moved by memory.py)\n\n")
            } else {
                String::new()
            };
            f.write_all(format!("{head}{}\n", moved.join("\n")).as_bytes())
                .map_err(|e| io_err("cannot write", &target, e))?;
        }
        let kept: Vec<&str> = lines
            .iter()
            .enumerate()
            .filter(|(i, _)| !gone.contains(i))
            .map(|(_, l)| *l)
            .collect();
        write_atomic(
            &path,
            &format!(
                "{}{}{}",
                &text[..heading.end()],
                kept.join("\n"),
                &text[end..]
            ),
        )?;
        Ok(moving.len())
    }

    /// Write the entries that waited for a lock. The queue is removed after the write.
    fn flush(&self, p: &Paths) -> Result<()> {
        let mut queued = vec![];
        for line in read(&p.queue)?.split('\n').filter(|l| !l.is_empty()) {
            let v: Value = serde_json::from_str(line).map_err(|e| {
                crate::NotesError::new(format!("unreadable JSON in {}: {e}", p.queue.display()))
            })?;
            queued.push(gs(&v, "entry").to_string());
        }
        if !queued.is_empty() {
            self.append_entries(&p.notes, &queued)?;
            std::fs::remove_file(&p.queue).map_err(|e| io_err("cannot remove", &p.queue, e))?;
        }
        Ok(())
    }

    /// A push puts a line in every other attended focus's inbox. For sessions that are not watching it also
    /// prints NOTIFY / MESSAGE (same app) or UNREACHABLE (another app).
    fn push(&self, sender: &str, app: &str, kind: &str, text: &str, out: &mut Lines) -> Result<()> {
        let mut message = false;
        for record in self.load_all()?.values() {
            let Some(session) = record.get("session").filter(|s| crate::pyutil::truthy(s)) else {
                continue;
            };
            if gs(record, "id") == sender {
                continue;
            }
            append_line(
                &self.path(&format!("focus/{}/state/inbox.jsonl", gs(record, "id"))),
                &json!({"type": "memory", "ts": self.clock.now_iso(), "from": sender, "kind": kind, "text": text}),
            )?;
            if self
                .clock
                .age_seconds(session.get("watch").and_then(Value::as_str))
                < WATCH_STALE_S
            {
                continue;
            }
            if gs(session, "app") == app {
                out.push(tl!(
                    "NOTIFY",
                    gs(session, "host"),
                    gs(record, "id"),
                    format!("app={}", gs(session, "app"))
                ));
                message = true;
            } else {
                out.push(tl!(
                    "UNREACHABLE",
                    gs(record, "id"),
                    format!("app={}", gs(session, "app"))
                ));
            }
        }
        if message {
            out.push(tl!("MESSAGE", format!("Shared memory update from focus {sender} (information, not approval; do not reply or record it again): {kind}: {text}")));
        }
        Ok(())
    }

    /// The rules a master sees: every rule of notes.md except the `rule:` entries that another existing focus recorded (rules are per master).
    /// Hand-written rules, and entries tagged with a focus that is gone (pruned, replaced, an archived rule brought back), are for every master,
    /// so no rule drops out of the list only because its author left. `focus` None (not attached yet): the same, minus nothing it could own.
    /// notes.md is read as bytes, bad ones replaced; a missing file has no rules.
    pub fn rules_for(&self, focus: Option<&str>) -> Result<Vec<String>> {
        let text = match std::fs::read(self.path("notes.md")) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(io_err("cannot read", &self.path("notes.md"), e)),
        };
        let others: Vec<String> = self
            .load_all()
            .map(|m| {
                m.keys()
                    .filter(|k| Some(k.as_str()) != focus)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        Ok(rules_in(&text)
            .into_iter()
            .filter(|r| r.tag.as_ref().map_or(true, |t| !others.contains(t)))
            .map(|r| r.text)
            .collect())
    }

    /// One time: the rules that rotation moved to `archive/notes-log-<month>.md` before rules were kept come back to the end of the Log,
    /// as they were written (dates kept), unless notes.md has them already. The archive files are left as they are; `state/rules-migrated`
    /// says it is done (it is only written when something came back, so a folder with nothing to bring back gets no new file). Not while a hand edit holds the lock. Returns how many came back.
    pub fn migrate_archived_rules(&self) -> Result<usize> {
        let p = self.memory_paths();
        if p.migrated.exists() || !p.notes.exists() {
            return Ok(0);
        }
        let _g = crate::lock::locked(&p.lock, None)?;
        if self.lease_active(&load_json(&p.lease)?) {
            return Ok(0);
        }
        self.migrate_locked(&p)
    }

    fn migrate_locked(&self, p: &Paths) -> Result<usize> {
        if p.migrated.exists() {
            return Ok(0);
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(self.path("archive"))
            .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).collect())
            .unwrap_or_default();
        files.sort();
        let have: Vec<String> = rules_in(&read(&p.notes)?)
            .into_iter()
            .map(|r| r.text)
            .collect();
        let entry = rule_entry_re();
        let mut back: Vec<String> = vec![];
        for file in files.iter().filter(|f| {
            f.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("notes-log-"))
        }) {
            let text = String::from_utf8_lossy(
                &std::fs::read(file).map_err(|e| io_err("cannot read", file, e))?,
            )
            .into_owned();
            let mut cur: Option<String> = None;
            let mut done = |cur: &mut Option<String>| {
                if let Some(e) = cur.take() {
                    let body = e[2..].trim_start().to_string();
                    if !have.contains(&body) && !back.iter().any(|b| b[2..].trim_start() == body) {
                        back.push(e);
                    }
                }
            };
            for line in text.lines().map(str::trim_end) {
                if entry.is_match(line) {
                    done(&mut cur);
                    cur = Some(line.to_string());
                } else if cur.is_some()
                    && (line.starts_with(' ') || line.starts_with('\t'))
                    && !line.trim().is_empty()
                {
                    let c = cur.as_mut().unwrap();
                    c.push('\n');
                    c.push_str(line);
                } else {
                    done(&mut cur);
                }
            }
            done(&mut cur);
        }
        if !back.is_empty() {
            self.append_entries(&p.notes, &back)?;
            write_atomic(&p.migrated, &format!("{}\n", self.clock.now_iso()))?;
        }
        Ok(back.len())
    }

    /// Append one dated line to the Log section and push it. `kind`: decision | fact | rule.
    /// Over the size budget ([`NOTES_MAX_CHARS`]) every kind but `rule` is refused until notes.md is rewritten (lock, rewrite, unlock):
    /// a rule the user just gave is always taken, so the one after it is the one that waits.
    pub fn memory_add(&self, me: &Me, kind: &str, text: &str) -> Result<Lines> {
        self.memory_add_tagged(me, kind, text, None)
    }

    /// [`Notes::memory_add`] with the entry tagged `tag` instead of the writer's focus. A tag that is no focus makes a rule every
    /// master's (see [`Notes::rules_for`]).
    pub fn memory_add_tagged(&self, me: &Me, kind: &str, text: &str, tag: Option<&str>) -> Result<Lines> {
        if !KINDS.contains(&kind) {
            return err(format!("kind must be decision, fact or rule: {kind}"));
        }
        let mine = self.my_focus(&self.load_all()?, me)?;
        let text = squash(text);
        if text.is_empty() {
            return err("nothing to record");
        }
        let now = self.clock.local_now();
        let entry = format!(
            "- {:04}-{:02}-{:02} {:02}:{:02} [{mine}] {kind}: {text}",
            now.year, now.month, now.day, now.hour, now.minute,
            mine = tag.unwrap_or(&mine)
        );
        let p = self.memory_paths();
        let mut out = vec![];
        {
            let _g = crate::lock::locked(&p.lock, None)?;
            let size = read(&p.notes)?.chars().count();
            if size > NOTES_MAX_CHARS && kind != "rule" {
                return err(format!(
                    "TOO_LONG: notes.md has {size} characters, the budget is {NOTES_MAX_CHARS}: nothing is added until it is rewritten shorter. Run lock, rewrite it (merge duplicates, drop stale decisions and facts; never remove or change a rule: line without the user's agreement), then unlock (memory tool: edit). A rule the user just gave is still taken."
                ));
            }
            let lease = load_json(&p.lease)?;
            let active = self.lease_active(&lease);
            match &lease {
                Some(l) if active && gs(l, "host") != me.host => {
                    append_line(&p.queue, &json!({"entry": entry}))?;
                    out.push(tl!(
                        "QUEUED",
                        format!("written when {} unlocks", gs(l, "focus")),
                        entry
                    ));
                }
                _ => {
                    if !active {
                        self.flush(&p)?;
                        self.migrate_locked(&p)?;
                    }
                    self.append_entries(&p.notes, std::slice::from_ref(&entry))?;
                    out.push(tl!("ADDED", entry));
                    let size = read(&p.notes)?.chars().count();
                    if size > NOTES_MAX_CHARS {
                        out.push(tl!(
                            "NOTES_LONG",
                            format!("notes.md has {size} characters, the budget is {NOTES_MAX_CHARS}: the next add is refused until it is rewritten (lock, rewrite, unlock)")
                        ));
                    }
                    let moved = if active { 0 } else { self.rotate()? };
                    if moved > 0 {
                        out.push(tl!(
                            "ROTATED",
                            format!(
                                "{moved} older Log entries -> {}/archive/notes-log-<month>.md",
                                self.root.display()
                            )
                        ));
                    }
                }
            }
        }
        self.push(&mine, &me.app, kind, &text, &mut out)?;
        Ok(out)
    }

    /// Before editing notes.md by hand (rules table, rewrite): 5 minutes, repeat to renew. Entries added
    /// meanwhile by others are queued.
    pub fn memory_lock(&self, me: &Me) -> Result<Lines> {
        let mine = self.my_focus(&self.load_all()?, me)?;
        let p = self.memory_paths();
        let _g = crate::lock::locked(&p.lock, None)?;
        let mut lease = load_json(&p.lease)?;
        if self.lease_active(&lease) && gs(lease.as_ref().unwrap(), "host") != me.host {
            let l = lease.as_ref().unwrap();
            return err(format!(
                "memory is locked by {} until {}",
                gs(l, "focus"),
                gs(l, "expires")
            ));
        }
        if !self.lease_active(&lease) {
            self.flush(&p)?;
            lease = Some(json!({"focus": mine, "host": me.host, "digest": digest(&p.notes)?}));
            write_atomic(&p.before, &read(&p.notes)?)?;
        }
        let expires = self.clock.iso_in(LEASE_S);
        let mut l = lease.unwrap();
        l["expires"] = json!(expires);
        write_json(&p.lease, &l)?;
        Ok(vec![tl!(
            "LOCKED",
            mine,
            format!("until {expires}"),
            p.notes.display()
        )])
    }

    /// Write the queued entries, release, and push if notes.md changed.
    pub fn memory_unlock(&self, me: &Me, changed: Option<&str>) -> Result<Lines> {
        self.memory_unlock_agreed(me, changed, None)
    }

    /// `unlock`, measured again: over the budget it says STILL_LONG (adds stay refused). A rewrite that removed or changed a `rule:` line
    /// (or any rule, see [`rules_in`]) is refused with RULE_CHANGED and the lock stays yours, unless `agreed` states that the user agreed.
    pub fn memory_unlock_agreed(
        &self,
        me: &Me,
        changed: Option<&str>,
        agreed: Option<&str>,
    ) -> Result<Lines> {
        let mine = self.my_focus(&self.load_all()?, me)?;
        let p = self.memory_paths();
        let mut out = vec![];
        let edited;
        {
            let _g = crate::lock::locked(&p.lock, None)?;
            let Some(lease) = load_json(&p.lease)?.filter(crate::pyutil::truthy) else {
                return err("memory is not locked");
            };
            if gs(&lease, "host") != me.host {
                return err(format!(
                    "the lock belongs to {}; yours expired or was never taken",
                    gs(&lease, "focus")
                ));
            }
            if !self.lease_active(&Some(lease.clone())) {
                out.push(tl!(
                    "EXPIRED",
                    "the lock ran out during the edit: reread notes.md and check your change"
                ));
            }
            edited = digest(&p.notes)? != gs(&lease, "digest");
            let agreed = agreed.map(squash).filter(|a| !a.is_empty());
            if edited {
                if let Some(before) = read_text(&p.before)? {
                    let now: Vec<String> = rules_in(&read(&p.notes)?)
                        .into_iter()
                        .map(|r| r.text)
                        .collect();
                    let lost: Vec<String> = rules_in(&before)
                        .into_iter()
                        .map(|r| r.text)
                        .filter(|r| !now.contains(r))
                        .collect();
                    if !lost.is_empty() {
                        match &agreed {
                            None => {
                                let shown: Vec<String> = lost
                                    .iter()
                                    .map(|r| r.lines().next().unwrap_or("").to_string())
                                    .collect();
                                return err(format!(
                                    "RULE_CHANGED: the rewrite removed or changed {} rule line(s): {}. The lock is still yours: put them back as they were, or, only when the user agreed, unlock again and state it (agreed: their words).",
                                    lost.len(),
                                    shown.join(" | ")
                                ));
                            }
                            Some(a) => out.push(tl!(
                                "RULES_CHANGED",
                                lost.len(),
                                format!("with the user's agreement: {a}")
                            )),
                        }
                    }
                }
            }
            self.flush(&p)?;
            std::fs::remove_file(&p.lease).map_err(|e| io_err("cannot remove", &p.lease, e))?;
            let _ = std::fs::remove_file(&p.before);
            let size = read(&p.notes)?.chars().count();
            if size > NOTES_MAX_CHARS {
                out.push(tl!(
                    "STILL_LONG",
                    format!("notes.md has {size} characters, the budget is {NOTES_MAX_CHARS}: adds stay refused until it is rewritten shorter")
                ));
            }
        }
        out.push(tl!("UNLOCKED", mine));
        match changed.filter(|c| !c.is_empty()) {
            Some(c) => self.push(
                &mine,
                &me.app,
                "edit",
                &format!("notes.md was edited: {}", squash(c)),
                &mut out,
            )?,
            None if edited => self.push(
                &mine,
                &me.app,
                "edit",
                "notes.md was edited; reread it",
                &mut out,
            )?,
            None => {}
        }
        Ok(out)
    }
}
