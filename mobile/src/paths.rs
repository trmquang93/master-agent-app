//! A file path in an answer, as inline code or written out from the root: it is made a link, and a tap asks the Mac for that file (`file` with
//! `path`, attach.rs). The Mac decides what may be read; here only what looks like a file is made to look tappable.
use crate::links;

/// Extensions a phone can be given (the Mac's `files::kind_of` and its pictures).
const EXT: &str = " mp4 mov m4v webm mp3 m4a wav aac ogg flac caf pdf zip tar gz tgz txt md markdown json jsonl csv tsv log yaml yml toml xml html css js ts tsx jsx py rs go swift kt java c h cpp hpp m sh zsh rb php sql diff patch ini cfg conf gradle svg doc docx xls xlsx ppt pptx png jpg jpeg gif webp ";
/// Those the Mac never sends: a tap on one says so. A bare `e.key` in code is no file, so these need a folder in front.
const KEPT: &str = " env pem key p8 p12 pfx keystore jks ";

/// Does `s`, a whole code span or link target, name a file?
pub fn is_file(s: &str) -> bool {
    let rooted = s.starts_with('/') || s.starts_with("~/") || s.starts_with("file://");
    if s.len() > 512 || s != s.trim() || (s.contains("://") && !s.starts_with("file://")) || s.starts_with('-') || s.contains(['*', '?', '{', '}', '<', '>', '|', '$', '`', '\n']) {
        return false;
    }
    // a space only in a path from the root, not in a command that ends in a file
    if s.contains(char::is_whitespace) && !(rooted && s.split_whitespace().next().is_some_and(|w| w.matches('/').count() > 1) && !s.contains(" -")) {
        return false;
    }
    // a line number after it: `src/lib.rs:12`, `a.md#L3`
    let mut s = s.split_once("#L").map_or(s, |(p, _)| p);
    while let Some((p, _)) = s.rsplit_once(':').filter(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit() || b == b'-')) {
        s = p;
    }
    let name = s.rsplit('/').next().unwrap_or("");
    let folder = s.contains('/');
    if name.starts_with(".env") {
        return folder;
    }
    let Some((stem, ext)) = name.rsplit_once('.') else { return false };
    let ext = format!(" {} ", ext.to_ascii_lowercase());
    // `p.h`, `self.m` and `console.log` are code
    let code = !folder && (matches!(ext.as_str(), " c " | " h " | " m ") || matches!(stem, "console" | "Math"));
    !stem.is_empty() && !code && (EXT.contains(&ext) || (folder && KEPT.contains(&ext)))
}

/// An answer's text with every file path made a link to itself. Code blocks and links stay as written.
pub fn linkify(text: &str) -> String {
    let mut fenced = false;
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                return line.to_string();
            }
            if fenced || !line.contains(['.', '/']) {
                return line.to_string();
            }
            linkify_line(line)
        })
        .collect();
    lines.join("\n")
}

/// Where a word written out in prose ends (as the Mac splits them).
fn edge(c: char) -> bool {
    c.is_whitespace() || "\"'()[]<>,;*|`".contains(c)
}

fn linkify_line(line: &str) -> String {
    let ch: Vec<char> = line.chars().collect();
    let (mut out, mut i) = (String::new(), 0);
    while i < ch.len() {
        if ch[i] == '[' || ch[i] == '!' {
            if let Some((_, _, end)) = links::at(&ch, i) {
                out.extend(&ch[i..end]);
                i = end;
                continue;
            }
        }
        if ch[i] == '`' {
            if let Some(n) = ch[i + 1..].iter().position(|&c| c == '`') {
                let span: String = ch[i + 1..i + 1 + n].iter().collect();
                if is_file(&span) {
                    out.push_str(&format!("[`{span}`](<{span}>)"));
                } else {
                    out.extend(&ch[i..i + n + 2]);
                }
                i += n + 2;
                continue;
            }
        }
        if edge(ch[i]) {
            out.push(ch[i]);
            i += 1;
            continue;
        }
        let end = ch[i..].iter().position(|&c| edge(c)).map_or(ch.len(), |n| i + n);
        let word: String = ch[i..end].iter().collect();
        let path = word.trim_end_matches(['.', ':']);
        // written out, only with a folder in it: a bare "README.md" is a word of the sentence
        if path.contains('/') && is_file(path) {
            out.push_str(&format!("[{path}](<{path}>){}", &word[path.len()..]));
        } else {
            out.push_str(&word);
        }
        i = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_path_is_told_from_code_and_commands() {
        for yes in [
            ".local/reports/games-analytics-plan-2026-12-30.md", "README.md", "src/lib.rs:12", "src/lib.rs:12:3", "a.md#L3", "/tmp/x/shot.png", "~/notes/a b.txt",
            "/Users/q/My Docs/plan.pdf", "file:///tmp/a%20b.md", "config/.env", "certs/server.pem",
        ] {
            assert!(is_file(yes), "{yes}");
        }
        for no in [
            "", "e.text", "self.m", "p.h", "console.log", "e.key", "process.env", ".md", ".env", "cargo test a.rs", "*.md", "src/{a,b}.rs", "https://x.test/a.md",
            "/loop 5m /foo.md", "src/", "origin/development", "a | b.md", " a.md",
        ] {
            assert!(!is_file(no), "{no}");
        }
    }

    #[test]
    fn paths_of_an_answer_become_links_and_the_rest_stays() {
        assert_eq!(linkify("Chi tiết: `.local/reports/a-2026-12-30.md`."), "Chi tiết: [`.local/reports/a-2026-12-30.md`](<.local/reports/a-2026-12-30.md>).");
        assert_eq!(linkify("Log at /tmp/a/build.log: see (docs/x.md)."), "Log at [/tmp/a/build.log](</tmp/a/build.log>): see ([docs/x.md](<docs/x.md>)).");
        assert_eq!(linkify("**src/a.rs** and `e.text`, README.md, and/or"), "**[src/a.rs](<src/a.rs>)** and `e.text`, README.md, and/or");
        let kept = "[`a.md`](a.md) ![i](/x/y.png) [s](https://x.test/a.md) <https://x.test/b.md> `unclosed a/b.md\n```\ncat /etc/a.conf\n```";
        assert_eq!(linkify(kept), kept.replace("`unclosed a/b.md", "`unclosed [a/b.md](<a/b.md>)"));
    }
}
