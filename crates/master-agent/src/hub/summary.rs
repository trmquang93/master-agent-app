//! The body of the notification of a master whose turn ended: what its last reply reported and, when the reply has such a part, what it
//! needs from the person, as plain text for a lock screen.
use ma_guard::redact;
use serde_json::Value;

/// The whole text, in characters.
const TEXT: usize = 300;
/// With a part for the person: a lock screen shows some 170 characters, so the lead makes room for it, but keeps this much.
const SEEN: usize = 170;
const LEAD: usize = 100;

/// How a reply names what it needs from the person (lower case).
const NEEDS: [&str; 17] = [
    "need from you", "needs from you", "needed from you", "what i need", "need your", "needs your", "waiting on you", "your call",
    "for you to decide", "questions for you", "cần bạn", "cần từ bạn", "bạn cần", "bạn quyết", "câu hỏi cho bạn", "cần anh", "cần chị",
];

/// The last reply of the turn among the newest items of a chat (remote/feed.rs), as (where it stands, its text). None when the turn
/// said nothing: an older turn's words are never taken for it.
pub fn reply(items: &[Value]) -> Option<(u64, String)> {
    for item in items.iter().rev() {
        let own = item["from"].is_null();
        let error = item["k"] == "note" && item["err"] == true;
        if (item["k"] == "assistant" && own) || error {
            let text = item["text"].as_str().filter(|t| !t.trim().is_empty())?;
            // a reply longer than the chat carries: its end, where what it needs from the person is
            let tail = item["tail"].as_str().map(|t| format!("\n\n{t}")).unwrap_or_default();
            return Some((item["o"].as_u64().unwrap_or(0), format!("{text}{tail}")));
        }
        if item["k"] == "user" || (item["k"] == "note" && item["text"] == "Interrupted") {
            return None;
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Blank,
    Heading,
    Item,
    Prose,
}

struct Line {
    kind: Kind,
    /// a whole line in bold: the label of a part, as a heading is
    bold: bool,
    text: String,
}

/// [text](url) and ![alt](url) become their words.
fn unlink(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|mid| after[mid + 2..].find(')').map(|end| (mid, mid + 2 + end)));
        match link {
            Some((mid, end)) if !after[..mid].contains('[') => {
                out.push_str(rest[..open].strip_suffix('!').unwrap_or(&rest[..open]));
                out.push_str(&after[..mid]);
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out + rest
}

/// Emphasis and code marks. A lone * or _ stays: it is part of a name or a sum.
fn unmark(s: &str) -> String {
    let s = unlink(s).replace("**", "").replace("__", "").replace("~~", "").replace('`', "");
    let c: Vec<char> = s.chars().collect();
    let mut gone = vec![false; c.len()];
    let opens = |i: usize| (i == 0 || !c[i - 1].is_alphanumeric()) && c.get(i + 1).is_some_and(|n| !n.is_whitespace());
    let closes = |i: usize| i > 0 && !c[i - 1].is_whitespace() && c.get(i + 1).is_none_or(|n| !n.is_alphanumeric());
    let mut open = None;
    for i in (0..c.len()).filter(|&i| c[i] == '*') {
        match open {
            Some(o) if closes(i) => (gone[o], gone[i], open) = (true, true, None),
            _ if opens(i) => open = Some(i),
            _ => {}
        }
    }
    c.iter().zip(gone).filter(|(_, g)| !g).map(|(c, _)| *c).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The number of a list item ("2." or "2)") and what follows it.
fn numbered(s: &str) -> Option<(&str, &str)> {
    let digits = s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let rest = s[digits..].strip_prefix(['.', ')'])?;
    (digits > 0 && digits < 3 && rest.starts_with(' ')).then(|| (&s[..=digits], rest.trim_start()))
}

/// The reply's lines without what cannot be read as plain text: code blocks, tables, rules and drawings.
fn lines(markdown: &str) -> Vec<Line> {
    let mut out = vec![];
    let mut fence: Option<&str> = None;
    for raw in markdown.lines() {
        let mut s = raw.trim();
        while let Some(quoted) = s.strip_prefix('>') {
            s = quoted.trim_start();
        }
        if let Some(mark) = fence {
            if s.starts_with(mark) {
                fence = None;
            }
            continue;
        }
        let mut kind = Kind::Prose;
        if let Some(mark) = ["```", "~~~"].into_iter().find(|m| s.starts_with(m)) {
            fence = Some(mark);
            s = "";
        }
        let drawing = s.chars().all(|c| !c.is_alphanumeric()) || s.chars().any(|c| ('\u{2500}'..='\u{257f}').contains(&c));
        if s.starts_with('|') || s.starts_with("<!--") || drawing {
            s = "";
        }
        if s.starts_with('#') {
            (kind, s) = (Kind::Heading, s.trim_start_matches('#').trim_start());
        }
        let mut text = s.to_string();
        if let Some(item) = ["- ", "* ", "+ ", "• "].into_iter().find_map(|m| s.strip_prefix(m)) {
            let item = item.trim_start_matches("[ ] ").trim_start_matches("[x] ");
            (kind, text) = (Kind::Item, format!("• {item}"));
        } else if kind == Kind::Prose && numbered(s).is_some() {
            kind = Kind::Item;
        }
        let bold = kind == Kind::Prose && s.starts_with("**") && s.trim_end_matches(':').ends_with("**");
        let text = unmark(&text);
        out.push(Line { kind: if text.is_empty() { Kind::Blank } else { kind }, bold, text });
    }
    out
}

/// A line that opens the part for the person, as (its label, what follows on the same line).
fn need_label(line: &Line) -> Option<(String, String)> {
    let text = numbered(&line.text).map_or(line.text.as_str(), |n| n.1);
    let text = text.strip_prefix("• ").unwrap_or(text);
    let (label, rest) = text.split_once(':').map_or((text, ""), |(l, r)| (l, r.trim()));
    let low = label.to_lowercase();
    let at = NEEDS.iter().filter_map(|n| low.find(n)).min()?;
    // "nothing needed from you", "không cần bạn làm gì": no such part
    let none = ["nothing", "không", "no "].iter().any(|n| low.starts_with(n)) || low[..at].contains("không");
    // a sentence that only mentions it is not a label
    let labelled = line.kind == Kind::Heading || line.bold || at == 0 || (text.contains(':') && label.chars().count() <= 60);
    (!none && labelled).then(|| (label.trim().to_string(), rest.to_string()))
}

/// The last part for the person, as (the line it opens at, "label: what it says").
fn need(lines: &[Line]) -> Option<(usize, String)> {
    let (at, (label, rest)) = lines.iter().enumerate().rev().find_map(|(i, l)| Some((i, need_label(l)?)))?;
    let mut said: Vec<&str> = (!rest.is_empty()).then_some(rest.as_str()).into_iter().collect();
    let mut list = false;
    let mut blank = false;
    for l in &lines[at + 1..] {
        match l.kind {
            Kind::Blank => blank = !said.is_empty(),
            Kind::Heading => break,
            // after a gap only the list goes on
            _ if blank && !(list && l.kind == Kind::Item) => break,
            _ => {
                list |= l.kind == Kind::Item;
                blank = false;
                said.push(&l.text);
            }
        }
    }
    (!said.is_empty()).then(|| (at, format!("{label}: {}", said.join(" "))))
}

/// The first thing the reply says: its first paragraph or list that is not a heading, with what a closing colon announces.
fn lead(lines: &[Line]) -> String {
    let mut said: Vec<&str> = vec![];
    for l in lines {
        match l.kind {
            Kind::Heading => {
                if !said.is_empty() {
                    break;
                }
            }
            Kind::Blank => {
                if said.last().is_some_and(|s| !s.ends_with(':')) {
                    break;
                }
            }
            _ => said.push(&l.text),
        }
    }
    said.join(" ")
}

/// At most `max` characters, cut between words; a word longer than that is cut where no accent is left without its letter.
pub fn cut(s: &str, max: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    if c.len() <= max {
        return s.to_string();
    }
    let mut end = max.saturating_sub(1);
    match c[..=end].iter().rposition(|c| c.is_whitespace()) {
        Some(space) if space >= end / 2 => end = space,
        _ => {
            while end > 0 && ('\u{300}'..='\u{36f}').contains(&c[end]) {
                end -= 1;
            }
        }
    }
    let kept: String = c[..end].iter().collect();
    let kept = kept.trim_end_matches(|c: char| c.is_whitespace() || ",;:·•".contains(c));
    if kept.is_empty() { String::new() } else { format!("{kept}…") }
}

/// What the notification says of this reply; empty when nothing of it reads as plain text. Secrets are taken out before anything
/// is cut.
pub fn summary(reply: &str) -> String {
    let lines = lines(&redact(reply));
    let text = match need(&lines) {
        Some((at, need)) => {
            let lead = cut(&lead(&lines[..at]), SEEN.saturating_sub(need.chars().count()).max(LEAD));
            let need = cut(&need, TEXT - lead.chars().count() - usize::from(!lead.is_empty()));
            if lead.is_empty() { need } else { format!("{lead}\n{need}") }
        }
        None => cut(&lead(&lines), TEXT),
    };
    redact(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_lead_and_the_need_are_read_as_plain_text() {
        let reply = "## Result\n\n**Fixed** the [login](https://x.example/a) bug in `auth.rs`; all *42* tests pass.\n\n| file | change |\n|---|---|\n| a | b |\n\n```rust\nfn hidden() {}\n```\n\nMore detail nobody needs on a lock screen.\n\n## What I need from you\n\n1. Upload build 14 to TestFlight?\n\n2. Name the **release**.\n\nThanks.";
        assert_eq!(summary(reply), "Fixed the login bug in auth.rs; all 42 tests pass.\nWhat I need from you: 1. Upload build 14 to TestFlight? 2. Name the release.");
    }

    #[test]
    fn a_vietnamese_reply_with_a_label_line() {
        let reply = "Đã sửa xong lỗi đăng nhập.\n\n- chi tiết một\n\n**Cần bạn:** chọn một trong hai:\n- giữ bản cũ\n- phát hành bản mới";
        assert_eq!(summary(reply), "Đã sửa xong lỗi đăng nhập.\nCần bạn: chọn một trong hai: • giữ bản cũ • phát hành bản mới");
    }

    #[test]
    fn no_part_for_the_person_is_made_of_a_sentence_that_mentions_one() {
        assert_eq!(summary("Done. I did not need your password after all.\n\nMore."), "Done. I did not need your password after all.");
        assert_eq!(summary("Done.\n\n## Nothing needed from you\n\nRest."), "Done.");
        assert_eq!(summary("Done.\n\nKhông cần bạn: làm gì thêm."), "Done.");
    }

    #[test]
    fn a_colon_brings_what_it_announces_and_only_code_or_a_table_says_nothing() {
        assert_eq!(summary("Two things changed:\n\n- the hub\n- the app\n\nMore."), "Two things changed: • the hub • the app");
        assert_eq!(summary("```\nsecret\n```\n| a |\n|---|\n---\n```sh\nunclosed"), "");
        assert_eq!(summary("2 * 3 = 6 in snake_case_name"), "2 * 3 = 6 in snake_case_name");
    }

    #[test]
    fn secrets_are_gone_before_the_cut() {
        let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        let text = summary(&format!("{} token={secret}\n\nNeed from you: rotate password: hunter2", "word ".repeat(70)));
        assert!(!text.contains("ghp_") && !text.contains("hunter2") && text.contains("[redacted]"), "{text}");
        assert!(!summary(&format!("**Key** `{secret}`")).contains("abcdefgh"));
    }

    #[test]
    fn a_long_reply_is_cut_between_words_and_the_need_stays_in_sight() {
        let text = summary(&format!("{}\n\nCần bạn: {}", "Đã hoàn thành công việc được giao. ".repeat(20), "xác nhận việc phát hành. ".repeat(30)));
        let (lead, need) = text.split_once('\n').unwrap();
        assert!(lead.chars().count() <= LEAD && need.starts_with("Cần bạn: xác nhận"), "{text}");
        assert!(text.chars().count() <= TEXT && lead.ends_with('…') && need.ends_with('…'), "{text}");
        assert_eq!(cut("việc được giao", 9), "việc…");
        // decomposed Vietnamese with no space: the accent is not parted from its letter
        assert_eq!(cut("e\u{302}\u{301}e\u{302}\u{301}", 5), "e\u{302}\u{301}…");
    }

    #[test]
    fn only_this_turns_reply_is_taken() {
        let said = |o: u64, text: &str| json!({"k": "assistant", "text": text, "o": o});
        let asked = json!({"k": "user", "text": "go"});
        let tool = json!({"k": "tool", "name": "Bash"});
        assert_eq!(reply(&[said(1, "old"), asked.clone(), said(2, "new"), tool.clone(), json!({"k": "note", "text": "Worked for 2m"})]), Some((2, "new".into())));
        assert_eq!(reply(&[said(1, "old"), asked.clone(), tool]), None);
        assert_eq!(reply(&[said(1, "old"), json!({"k": "note", "text": "Interrupted"})]), None);
        assert_eq!(reply(&[asked, json!({"k": "note", "text": "API error: overloaded", "err": true, "o": 3})]), Some((3, "API error: overloaded".into())));
        assert_eq!(reply(&[json!({"k": "assistant", "text": "start", "tail": "Need from you: x", "o": 4})]), Some((4, "start\n\nNeed from you: x".into())));
    }
}
