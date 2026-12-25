//! The text boxes of the board's cards: word wrap, and the info box of a Done card that has no pane (a worker that was stopped with a summary). Pure: the
//! window draws the lines with `render::popup` and finds the buttons with `buttons`.
use crate::{board, table};
use ma_proto::EndedWorker;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

pub const FULL: &str = "[ full ]";
pub const CLOSE: &str = "[ x ]";
/// The button of an open item's box (the phone app's "Send to master").
pub const SEND: &str = "[ send to master ]";

/// `text` in lines of at most `width` cells, broken between words; a line break of the text stays (an empty line too). A markdown table in it is
/// drawn as columns (table.rs).
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = table::layout(text, width, wrap_words);
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let mut out = vec![];
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            if !line.is_empty() && line.width() + 1 + word.width() > width {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        out.push(line);
    }
    out
}

/// Keep `lines` to `max_rows` rows: the first `head` rows stay (buttons), the rest scrolls; "…" ends it while there is more below. Returns how
/// far it can scroll (0: everything shows).
pub fn scrolled(lines: &mut Vec<String>, head: usize, max_rows: usize, scroll: usize) -> usize {
    if lines.len() <= max_rows || max_rows <= head {
        return 0;
    }
    let (room, max) = (max_rows - head, lines.len() - max_rows);
    let at = scroll.min(max);
    lines.drain(head..head + at);
    lines.truncate(head + room);
    if at < max {
        lines[max_rows - 1] = "…".into();
    }
    max
}

/// What the box says: the title (the worker's name), its lines, the row of the buttons among them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndedBox {
    pub title: String,
    pub lines: Vec<String>,
    pub button_row: usize,
    pub has_full: bool,
    /// how many rows the text under the buttons can scroll
    pub max_scroll: usize,
}

/// The box of an ended worker: buttons first (they are never cut off), when and how it ended, then the whole summary wrapped to `width`. `has_full`: a pane
/// of that name still exists, so there is a `[ full ]` button. At most `max_rows` text rows: a longer summary ends in "…" and scrolls by `scroll`.
pub fn ended_box(rec: &EndedWorker, now_ms: u64, has_full: bool, width: usize, max_rows: usize, scroll: usize) -> EndedBox {
    let mut lines = vec![if has_full { format!("{FULL}  {CLOSE}   Esc closes") } else { format!("{CLOSE}   Esc closes") }, String::new()];
    let ago = board::age(now_ms.saturating_sub(rec.ended_ms));
    lines.push(format!("ended: {} ({ago} ago)", board::local_when(rec.ended_ms, now_ms)));
    lines.push(match (rec.how.as_str(), rec.status) {
        ("ended", Some(n)) => format!("how:   exited by itself (status {n})"),
        ("ended", None) => "how:   exited by itself".to_string(),
        _ => "how:   stopped by the master".to_string(),
    });
    lines.push(String::new());
    let summary = if rec.summary.trim().is_empty() { vec!["no summary".to_string()] } else { wrap(&rec.summary, width) };
    lines.extend(summary);
    let max_scroll = scrolled(&mut lines, 2, max_rows.max(6), scroll);
    EndedBox { title: rec.name.clone(), lines, button_row: 0, has_full, max_scroll }
}

/// Where [ send to master ] is inside an item box's rect `b`: the first text row, as far as the box is wide.
pub fn send_button(b: Rect) -> Rect {
    Rect { x: b.x + 2, y: b.y + 1, width: (SEND.width() as u16).min(b.width.saturating_sub(3)), height: 1 }
}

/// Where the buttons are inside the popup's rect `b` (the box `render::popup` returned; its text starts two cells in): ([ full ] if any, [ x ]).
pub fn buttons(b: Rect, button_row: usize, has_full: bool) -> (Option<Rect>, Rect) {
    let y = b.y + 1 + button_row as u16;
    let x = b.x + 2;
    let (fw, cw) = (FULL.width() as u16, CLOSE.width() as u16);
    if has_full {
        (Some(Rect { x, y, width: fw, height: 1 }), Rect { x: x + fw + 2, y, width: cw, height: 1 })
    } else {
        (None, Rect { x, y, width: cw, height: 1 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(summary: &str) -> EndedWorker {
        EndedWorker { name: "api".into(), summary: summary.into(), ended_ms: 1_000_000, how: "stopped".into(), status: None }
    }

    #[test]
    fn wrap_breaks_between_words_keeps_line_breaks_and_drops_trailing_blanks() {
        assert_eq!(wrap("one two three four", 9), ["one two", "three", "four"]);
        assert_eq!(wrap("a\n\nb c\n", 20), ["a", "", "b c"]);
        assert_eq!(wrap("averyveryverylongword x", 5), ["averyveryverylongword", "x"]);
        assert!(wrap("  \n ", 10).is_empty());
    }

    #[test]
    fn the_box_has_buttons_first_then_when_and_how_then_the_whole_summary() {
        let b = ended_box(&rec("Fixed the parser.\nAll 12 tests pass."), 1_000_000 + 180_000, false, 40, 20, 0);
        assert_eq!(b.title, "api");
        assert_eq!(b.lines[0], "[ x ]   Esc closes");
        assert!(b.lines[2].starts_with("ended: ") && b.lines[2].ends_with("(3m ago)"), "{:?}", b.lines);
        assert_eq!(b.lines[3], "how:   stopped by the master");
        assert_eq!(&b.lines[5..], ["Fixed the parser.", "All 12 tests pass."]);
        let b = ended_box(&rec("x"), 1_000_000, true, 40, 20, 0);
        assert_eq!(b.lines[0], "[ full ]  [ x ]   Esc closes");
        let died = EndedWorker { how: "ended".into(), status: Some(2), ..rec("gave up") };
        assert_eq!(ended_box(&died, 1_000_000, false, 40, 20, 0).lines[3], "how:   exited by itself (status 2)");
        assert_eq!(ended_box(&rec(" "), 1_000_000, false, 40, 20, 0).lines[5], "no summary");
    }

    #[test]
    fn a_summary_longer_than_the_rows_ends_in_an_ellipsis_and_never_loses_the_buttons() {
        let long = "word ".repeat(400);
        let b = ended_box(&rec(&long), 1_000_000, true, 30, 12, 0);
        assert_eq!((b.lines.len(), b.lines.last().map(String::as_str)), (12, Some("…")));
        assert!(b.lines[0].contains(FULL));
    }

    #[test]
    fn scrolling_a_long_box_keeps_the_buttons_and_reaches_the_last_line() {
        let long: String = (0..30).map(|i| format!("line {i}\n")).collect();
        let top = ended_box(&rec(&long), 1_000_000, false, 30, 12, 0);
        assert!(top.max_scroll > 0);
        let end = ended_box(&rec(&long), 1_000_000, false, 30, 12, 999);
        assert!(end.lines[0].contains(CLOSE));
        assert_eq!((end.lines.len(), end.lines.last().map(String::as_str)), (12, Some("line 29")));
        assert_eq!(ended_box(&rec("short"), 1_000_000, false, 30, 12, 5).max_scroll, 0);
    }

    #[test]
    fn the_buttons_sit_where_the_text_row_puts_them() {
        let popup = Rect { x: 10, y: 4, width: 40, height: 12 };
        let (full, close) = buttons(popup, 0, true);
        assert_eq!(full, Some(Rect { x: 12, y: 5, width: 8, height: 1 }));
        assert_eq!(close, Rect { x: 22, y: 5, width: 5, height: 1 });
        assert_eq!(buttons(popup, 0, false), (None, Rect { x: 12, y: 5, width: 5, height: 1 }));
        // the text of the row says the same: "[ full ]" at column 0, "[ x ]" after two spaces
        let row = ended_box(&rec("s"), 0, true, 30, 10, 0).lines[0].clone();
        assert_eq!((row.find(FULL), row.find(CLOSE)), (Some(0), Some(10)));
    }
}
