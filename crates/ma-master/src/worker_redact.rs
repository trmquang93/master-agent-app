//! The one redaction of worker text (bridge-inbox.py `redact`, ported pattern by pattern). Best effort: blank out what looks
//! like a key, token or password. The `regex` crate only: it takes linear time and never gives up on an input, so there is no
//! failure here that could panic or leave a text half redacted. Python's look-around is rewritten for it as in ma-guard.
use regex::{Captures, Regex};
use std::sync::OnceLock;

enum Rep {
    Fixed(&'static str),
    /// keep the groups before the secret (the first one, two or three), then [redacted]
    Keep(usize),
    /// python's `$` (no MULTILINE) also stops before a final newline: an unterminated key block leaves that one
    Block,
    /// a maximal run of the base64-like alphabet goes if it holds a digit, a lower and an upper case letter
    Mixed,
}

fn patterns() -> &'static Vec<(Regex, Rep)> {
    static P: OnceLock<Vec<(Regex, Rep)>> = OnceLock::new();
    P.get_or_init(|| {
        let raw: Vec<(String, Rep)> = vec![
            (r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(?:-----END [A-Z ]*PRIVATE KEY-----|(\n?)\z)".into(), Rep::Block),
            (
                // python: (?<![a-z0-9]) before the name; here the char before is a captured prefix
                r"(?i)(^|[^a-z0-9])(\w*(?:pass(?:word|wd)?|pwd|token|secret|api[_-]?key|access[_-]?key|credentials?)\w*)(\s*[:=]\s*|\s+is\s+)\S+"
                    .into(),
                Rep::Keep(3),
            ),
            (r"(?i)\b(bearer|basic)(\s+)[A-Za-z0-9._~+/=-]{8,}".into(), Rep::Keep(2)),
            (r#"(?i)(\bauthorization\s*[:=]\s*)(?:(?:bearer|basic|token|digest)\s+)?[^\s"']+"#.into(), Rep::Keep(1)),
            (
                // python: (?!-)[^\s"']+  ->  the first char is not '-'
                r#"(?i)(--?[\w-]*(?:token|secret|pass(?:word|wd)?|api[_-]?key|auth)[\w-]*)(\s+)[^\s"'-][^\s"']*"#.into(),
                Rep::Keep(2),
            ),
            (r#"(?i)((?:\s|^)(?:-u|--user))(\s+)[^\s:]+:[^\s"']+"#.into(), Rep::Keep(2)),
            (r"(://[^:/@\s]+:)[^@\s]+@".into(), Rep::Keep(1)), // user:password@host in a URL (the @ is put back below)
            (r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})".into(), Rep::Fixed("[redacted]")),
            (r"\bsk-[A-Za-z0-9_-]{16,}".into(), Rep::Fixed("[redacted]")),
            (r"\bxox[abpr]-[A-Za-z0-9-]{10,}".into(), Rep::Fixed("[redacted]")),
            (r"\bAKIA[0-9A-Z]{16}\b".into(), Rep::Fixed("[redacted]")),
            (r"\b[0-9a-fA-F]{32,}\b".into(), Rep::Fixed("[redacted]")),
            (r"[A-Za-z0-9+=_-]{32,}".into(), Rep::Mixed),
        ];
        raw.into_iter().map(|(p, r)| (Regex::new(&p).unwrap_or_else(|e| panic!("redact pattern {p}: {e}")), r)).collect()
    })
}

pub fn redact(text: &str) -> String {
    let mut text = text.to_string();
    for (i, (re, rep)) in patterns().iter().enumerate() {
        text = re
            .replace_all(&text, |c: &Captures| match rep {
                Rep::Fixed(s) => s.to_string(),
                Rep::Block => format!("[redacted]{}", c.get(1).map_or("", |m| m.as_str())),
                Rep::Mixed => {
                    let run = &c[0];
                    let has = |kind: fn(&u8) -> bool| run.bytes().any(|b| kind(&b));
                    if has(u8::is_ascii_digit) && has(u8::is_ascii_lowercase) && has(u8::is_ascii_uppercase) {
                        "[redacted]".to_string()
                    } else {
                        run.to_string()
                    }
                }
                Rep::Keep(n) => {
                    let mut s = String::new();
                    for g in 1..=*n {
                        s.push_str(c.get(g).map_or("", |m| m.as_str()));
                    }
                    s.push_str("[redacted]");
                    if i == 6 {
                        s.push('@');
                    }
                    s
                }
            })
            .into_owned();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::redact;

    /// Inputs a backtracking matcher gave up on, and the library then panicked: a long run of word characters that are not ASCII
    /// letters or digits (CJK, accented letters, underscores), a long text, and a run long enough to fill the backtracking stack.
    fn long() -> Vec<String> {
        ["_", "中", "ờ", "a_", "-"].iter().map(|u| u.repeat(5_000)).chain(["ab cd. ".repeat(200_000), "aA1".repeat(400_000)]).collect()
    }

    #[test]
    fn a_long_input_comes_back_instead_of_a_panic() {
        for text in &long()[..6] {
            assert_eq!(&redact(text), text);
        }
        // one unbroken mixed run is itself a secret by the rules
        assert_eq!(redact(&long()[6]), "[redacted]");
    }

    #[test]
    fn a_secret_beside_a_long_input_is_still_blanked() {
        for noise in long() {
            for (secret, left) in [
                ("password = hunter2", "password = [redacted]"),
                ("-----BEGIN PRIVATE KEY-----\nMIIEvQhunter2", "[redacted]"), // gitleaks:allow
                ("Zx9aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "[redacted]"),
            ] {
                let out = redact(&format!("{noise}\n{secret}"));
                assert!(out.ends_with(&format!("\n{left}")), "{secret}: …{}", out.chars().rev().take(80).collect::<String>().chars().rev().collect::<String>());
            }
        }
    }

    /// The rules that were look-arounds say what they said.
    #[test]
    fn keys_assignments_and_mixed_runs() {
        let key = "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----";
        assert_eq!(redact(&format!("a\n{key}\nb")), "a\n[redacted]\nb");
        // a key cut off before its END line: all of it goes, the final newline stays
        assert_eq!(redact("a -----BEGIN PRIVATE KEY-----\nabc\n"), "a [redacted]\n");
        assert_eq!(redact("DB_PASSWORD=x _token: y, my secret is z"), "DB_PASSWORD=[redacted] _token: [redacted] my secret is [redacted]");
        let mixed = "abcdefghij0123456789ABCDEFGHIJ_-";
        assert_eq!(redact(&format!("v {mixed} w")), "v [redacted] w");
        assert_eq!(redact("--api-key abc123 --token -v --password 'q'"), "--api-key [redacted] --token -v --password 'q'");
        for plain in [mixed.to_lowercase(), mixed.to_uppercase(), mixed[..31].to_string(), format!("中{}", "a".repeat(40))] {
            assert_eq!(redact(&plain), plain);
        }
    }
}
