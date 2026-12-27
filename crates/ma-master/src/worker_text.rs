//! What may be typed into a worker, and how it is hashed (worker_util.py clean_text / guard_text, bridge_common.echo_hash).
use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

fn re(cell: &'static OnceLock<Regex>, p: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(p).unwrap())
}

/// Python's str.isspace() set (str.split() splits on it): Unicode White_Space plus the ASCII separators 0x1c-0x1f.
pub fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Every message and brief goes through this before it is hashed and typed: colour codes and other escape sequences are
/// removed, any other control character is dropped, CR and CRLF become a newline; newline and tab stay.
/// (worker_util.py defines CONTROL twice; the later one, below, is the one clean_text uses at run time.)
pub fn clean_text(text: &str) -> String {
    static ANSI: OnceLock<Regex> = OnceLock::new();
    static CONTROL: OnceLock<Regex> = OnceLock::new();
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let a = re(&ANSI, r"(?s)\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?|\x1b.").replace_all(&text, "").into_owned();
    re(&CONTROL, "[\u{0}-\u{8}\u{b}-\u{1f}\u{7f}\u{85}\u{2028}\u{2029}]").replace_all(&a, "").into_owned()
}

/// The `report_out` control filter: all but \n and \t, so a line of a report stays one line.
pub fn strip_control(text: &str) -> String {
    static CONTROL: OnceLock<Regex> = OnceLock::new();
    re(&CONTROL, "[\u{0}-\u{8}\u{b}-\u{1f}\u{7f}\u{85}\u{2028}\u{2029}]").replace_all(text, "").into_owned()
}

pub fn one_line(text: &str) -> String {
    text.replace('\r', "").replace('\n', "\\n").replace('\t', " ")
}

/// Python str.strip() / lstrip() with its whitespace set.
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(py_space)
}

/// A text whose first non-blank character is `/` or `!` would run a slash command or a shell line when it is typed into a
/// pane. A message is refused unless `raw`; a brief gets a harmless first line, `Brief:`, so the text itself stays whole.
pub fn guard_text(text: &str, raw: bool, brief: bool) -> Result<String, String> {
    let first = text.trim_start_matches(py_space).chars().next();
    if raw || !matches!(first, Some('/') | Some('!')) {
        return Ok(text.to_string());
    }
    if brief {
        return Ok(format!("Brief:\n{text}"));
    }
    Err("a message starting with / or ! would run a slash command or a shell line in the pane; --raw sends it as it is".into())
}

/// What the ledger (sent.jsonl) records of a message: the transcript wraps pasted text in <pasted_content> tags and the TTY
/// moves whitespace, so both sides hash the same normalized form.
pub fn echo_hash(text: &str) -> String {
    static TAG: OnceLock<Regex> = OnceLock::new();
    let no_tag = re(&TAG, r"</?pasted_content[^>]*>").replace_all(text, "");
    let norm = no_tag.split(py_space).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    let d = Sha256::digest(norm.as_bytes());
    d.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_text_drops_escapes_and_controls_but_keeps_newline_and_tab() {
        assert_eq!(clean_text("a\x1b[31mred\x1b[0m\r\nb\rc\x07d\te\u{85}f"), "ared\nb\ncd\tef");
        assert_eq!(clean_text("x\x1b]0;title\x07y"), "xy");
    }

    #[test]
    fn guard_refuses_slash_and_bang_but_a_brief_gets_a_first_line() {
        assert!(guard_text("  /compact\nmore", false, false).is_err());
        assert!(guard_text("!ls", false, false).is_err());
        assert_eq!(guard_text("/x", true, false).unwrap(), "/x");
        assert_eq!(guard_text("see /etc/hosts", false, false).unwrap(), "see /etc/hosts");
        assert_eq!(guard_text("/path\nrest", false, true).unwrap(), "Brief:\n/path\nrest");
    }

    #[test]
    fn echo_hash_ignores_whitespace_and_pasted_tags() {
        assert_eq!(echo_hash("a  b\nc"), echo_hash("<pasted_content id=\"1\">a b c</pasted_content>"));
        assert_eq!(echo_hash("x").len(), 16);
    }
}
