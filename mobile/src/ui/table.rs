//! A GitHub table in the chat, drawn the way the phone page draws it (web/md.js and app.css): real columns, a header row,
//! striped rows, cells that wrap past 18em, and a sideways swipe inside the table when it is wider than the chat.
use super::kit::*;
use rustcanvas::*;
use std::hash::{Hash, Hasher};

const SIZE: f32 = 13.5;
const LH: f32 = 19.0;
const PX: f32 = 10.0;
const PY: f32 = 7.0;
/// The text of a cell is between 3em and 18em wide; the header never wraps.
const MIN: f32 = 3.0 * SIZE;
const MAX: f32 = 18.0 * SIZE;
/// Wider than any line: what a text takes unwrapped.
const FREE: f32 = 100_000.0;
const MAX_ROWS: usize = 100;

/// The cells of one row; `\|` is a pipe inside a cell.
fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let s = line.strip_prefix('|').unwrap_or(line);
    let (mut out, mut cur) = (Vec::new(), String::new());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' if it.peek() == Some(&'|') => cur.extend(it.next()),
            '|' => out.push(std::mem::take(&mut cur).trim().to_string()),
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() || !line.ends_with('|') {
        out.push(cur.trim().to_string());
    }
    out
}

/// Is `line` the header of a table, with `next` its alignment row? The alignments, one a column.
pub fn starts(line: &str, next: &str) -> Option<Vec<TextAlign>> {
    if !line.contains('|') || !next.contains('-') {
        return None;
    }
    let dashes = cells(next);
    let align: Vec<TextAlign> = dashes
        .iter()
        .map(|d| {
            let mid = d.strip_prefix(':').unwrap_or(d);
            let mid = mid.strip_suffix(':').unwrap_or(mid);
            (!mid.is_empty() && mid.bytes().all(|b| b == b'-')).then_some(match (d.starts_with(':'), d.ends_with(':')) {
                (true, true) => C,
                (_, true) => R,
                _ => L,
            })
        })
        .collect::<Option<_>>()?;
    (!align.is_empty() && align.len() == cells(line).len() && (next.contains('|') || align.len() > 1)).then_some(align)
}

/// A link reads as its words, struck text as its text. A file path keeps its link: it is tapped there too.
fn plain(cell: &str) -> String {
    let mut s = cell.replace("~~", "");
    let mut from = 0;
    while let Some((a, mid)) = s[from..].find("](").map(|n| from + n).and_then(|mid| s[..mid].rfind('[').map(|a| (a, mid))) {
        let Some(end) = s[mid..].find(')') else { break };
        let target = s[mid + 2..mid + end].trim_start_matches('<').trim_end_matches('>');
        if crate::paths::is_file(target) {
            from = mid + end;
            continue;
        }
        s = format!("{}{}{}", &s[..a], &s[a + 1..mid], &s[mid + end + 1..]);
    }
    s
}

fn natural(cell: &str, bold: bool) -> f32 {
    rich_lines(cell, FREE, SIZE, bold).iter().flatten().map(|r| r.x + r.w).fold(0.0, f32::max)
}

/// Draws the table whose header is `head` and whose other rows are `body`; returns its height.
pub fn draw(p: &mut P, head: &str, align: &[TextAlign], body: &[&str], x: f32, y: f32, w: f32) -> f32 {
    let c = p.c;
    let n = align.len();
    let row = |line: &str| {
        let mut v: Vec<String> = cells(line).iter().map(|c| plain(c)).collect();
        v.resize(n, String::new());
        v
    };
    let head_cells = row(head);
    let rows: Vec<Vec<String>> = body.iter().take(MAX_ROWS).map(|l| row(l)).collect();
    let mut cols: Vec<f32> = (0..n)
        .map(|k| {
            let body = rows.iter().map(|r| natural(&r[k], false)).fold(MIN, f32::max).min(MAX);
            body.max(natural(&head_cells[k], true)).ceil() + 2.0 * PX + 1.0
        })
        .collect();
    let inner = w - 2.0;
    let sum: f32 = cols.iter().sum();
    if sum < inner {
        cols.iter_mut().for_each(|col| *col *= inner / sum);
    }
    let total = sum.max(inner);

    // every row: the wrapped lines of its cells, and its height
    let laid: Vec<(Vec<std::rc::Rc<Vec<Vec<Run>>>>, f32)> = std::iter::once((&head_cells, true))
        .chain(rows.iter().map(|r| (r, false)))
        .map(|(r, bold)| {
            let lines: Vec<std::rc::Rc<Vec<Vec<Run>>>> = r.iter().zip(&cols).map(|(cell, col)| rich_lines(cell, col - 2.0 * PX, SIZE, bold)).collect();
            let tall = lines.iter().map(|l| l.len()).max().unwrap_or(1);
            (lines, tall as f32 * LH + 2.0 * PY + 1.0)
        })
        .collect();
    let more = body.len().saturating_sub(MAX_ROWS);
    let h = laid.iter().map(|r| r.1).sum::<f32>() + 1.0 + if more > 0 { LH + PY } else { 0.0 };
    if !p.draw {
        return h;
    }

    p.boxed(x, y, w, h, 12.0, c.surface, c.line);
    // the backgrounds and the row lines stay put; only the columns move sideways
    let mut at = y + 1.0;
    for (i, (_, tall)) in laid.iter().enumerate() {
        let fill = match i {
            0 => Some(c.raised),
            i if i % 2 == 0 => Some(mix(c.raised, c.surface, 0.45)),
            _ => None,
        };
        if let Some(fill) = fill {
            let first = i == 0;
            let last = i + 1 == laid.len() && more == 0;
            let round = if first || last { 11.0 } else { 0.0 };
            p.fill(x + 1.0, at, inner, *tall, round, fill);
            // square where it meets the next row
            if first && !last {
                p.fill(x + 1.0, at + *tall - 11.0, inner, 11.0, 0.0, fill);
            }
            if last && !first {
                p.fill(x + 1.0, at, inner, 11.0, 0.0, fill);
            }
        }
        at += tall;
        if i + 1 < laid.len() || more > 0 {
            p.fill(x + 1.0, at - 1.0, inner, 1.0, 0.0, c.line);
        }
    }
    if more > 0 {
        p.t(&format!("… {more} more rows"), x + PX, at + PY / 2.0, w - 2.0 * PX, 12.0, false, c.faint, L);
    }
    let cells_h = laid.iter().map(|r| r.1).sum::<f32>();

    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (head, body).hash(&mut hash);
    let id = format!("table:{:x}", hash.finish());
    p.ui.hscroll_area(&id, Rect::new(x + 1.0, y + 1.0, inner, h - 2.0), total, |ui, rect| {
        let mut p = P { ui, c, draw: true };
        let mut left = rect.x;
        for (k, col) in cols.iter().enumerate() {
            let mut top = rect.y;
            for (i, (lines, tall)) in laid.iter().enumerate() {
                let room = col - 2.0 * PX;
                for (l, line) in lines[k].iter().enumerate() {
                    let used = line.last().map_or(0.0, |r| r.x + r.w);
                    let shift = match align[k] {
                        a if a == C => (room - used) / 2.0,
                        a if a == R => room - used,
                        _ => 0.0,
                    };
                    let col_fg = if i == 0 { c.fg } else { mix(c.fg, c.surface, 0.94) };
                    p.runs(line, left + PX + shift.max(0.0), top + PY + l as f32 * LH, LH, SIZE, col_fg);
                }
                top += tall;
            }
            left += col;
            if k + 1 < n {
                p.fill(left - 1.0, rect.y, 1.0, cells_h, 0.0, c.line);
            }
        }
    });
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_is_a_header_with_an_alignment_row_under_it() {
        assert!(starts("| a | b | c |", "|:--|:-:|--:|").is_some_and(|al| al.len() == 3 && al[0] == L && al[1] == C && al[2] == R));
        assert!(starts("a | b", "--- | ---").is_some(), "the outer pipes are optional");
        assert!(starts("| a | b |", "| 1 | 2 |").is_none());
        assert!(starts("| a | b |", "|---|").is_none(), "one alignment a column");
        assert!(starts("a or b", "---").is_none(), "a rule under a line of text is no table");
    }

    #[test]
    fn cells_keep_an_escaped_pipe_and_drop_link_addresses() {
        assert_eq!(cells(r"| a \| b | c |"), vec!["a | b", "c"]);
        assert_eq!(cells("| 1 || 3"), vec!["1", "", "3"]);
        assert_eq!(plain("see [the run](https://example.com/1) and ~~not~~"), "see the run and not");
        assert_eq!(plain("a](b"), "a](b");
        assert_eq!(plain("[`a/b.md`](<a/b.md>) and [x](https://x.test)"), "[`a/b.md`](<a/b.md>) and x");
    }
}
