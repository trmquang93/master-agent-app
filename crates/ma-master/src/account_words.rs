//! The user's standing words about accounts ("when this account is out of quota use the other one"). The prompt ledger is the daemon's
//! memory: a restart forgets it and only the last prompts are in it, so words that must last are a rule of notes.md. A rule's words
//! count only when the gate accepted them as typed while the rule was written: `state/rule-words.jsonl` says which line holds them.
//! A line that anybody else wrote (a worker, a summary, an editor) is not in it. The rule is revoked when that line is gone or changed.
use ma_guard::quote::normalize;
use serde_json::{json, Value};
use std::path::Path;

const FILE: &str = "state/rule-words.jsonl";

/// A quote as the gate compares it.
pub(crate) fn words_of(quote: &str) -> String {
    normalize(quote).trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '\u{2026}' | '.')).to_string()
}

/// (words, rule line as `rules_in` gives it)
fn records(root: &Path) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(root.join(FILE)).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| Some((v["words"].as_str()?.to_string(), v["rule"].as_str()?.to_string())))
        .collect()
}

fn save(root: &Path, all: &[(String, String)]) {
    let text: String = all.iter().map(|(w, r)| format!("{}\n", json!({"words": w, "rule": r}))).collect();
    let (to, tmp) = (root.join(FILE), root.join(format!("{FILE}.{}.tmp", std::process::id())));
    // a record that cannot be written only means the user is asked again
    let _ = std::fs::create_dir_all(root.join("state"));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &to);
    }
}

/// The gate accepted `quote` and `rule` was written with it.
pub(crate) fn record(root: &Path, quote: &str, rule: &str) {
    let new = (words_of(quote), rule.to_string());
    let mut all = records(root);
    if !new.0.is_empty() && !all.contains(&new) {
        all.push(new);
        save(root, &all);
    }
}

/// The words whose rules are no longer written as they were: taken off the record and returned, for the gate to forget.
pub(crate) fn drop_revoked(root: &Path) -> Vec<String> {
    let all = records(root);
    if all.is_empty() {
        return vec![];
    }
    let notes = match std::fs::read(root.join("notes.md")) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return vec![],
    };
    let mut written: Vec<String> = ma_notes::memory::rules_in(&notes).into_iter().map(|r| r.text).collect();
    // a rule added while another master holds the notes waits in the queue
    let queued = std::fs::read_to_string(root.join("state/memory-queue.jsonl")).unwrap_or_default();
    written.extend(queued.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter_map(|v| v["entry"].as_str().map(|e| e.trim_start_matches("- ").to_string())));
    let (kept, gone): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, rule)| written.contains(rule));
    if gone.is_empty() {
        return vec![];
    }
    save(root, &kept);
    gone.into_iter().map(|g| g.0).filter(|w| !kept.iter().any(|k| &k.0 == w)).collect()
}

/// `quote` is the words, or part of them, of a rule among `held` (the rules this master holds).
pub(crate) fn in_a_rule(root: &Path, held: &[String], quote: &str) -> bool {
    let q = words_of(quote);
    !q.is_empty() && records(root).iter().any(|(words, rule)| held.contains(rule) && words.contains(&q) && (q.chars().count() >= ma_guard::quote::MIN_QUOTE_CHARS || q == *words))
}
