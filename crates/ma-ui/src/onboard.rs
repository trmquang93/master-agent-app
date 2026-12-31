//! First run: what the dashboard's Workers column says while there is no worker yet (sample prompts and the "Try it" demo), and the words of
//! both. Pure: the window places the rows, draws them and acts on a key or a click.
use crate::theme::{Ink, Theme};
use crate::{infobox, render};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Modifier;

/// `[1]`-`[3]`: put into the master's input box, never sent.
pub const SAMPLES: [&str; 3] = [
    "Split into 2 workers: review code / write missing tests",
    "Find and fix the build error",
    "Read the repo and propose 3 tasks",
];

/// `[t]`, confirmed: sent to the master, which starts the two workers and sums up.
pub const DEMO_BRIEF: &str = "Demo (I chose \"Try it\" in the window and confirmed it). Start 2 workers in this folder with worker_start, each with job set so it stops after its report. \
READ ONLY, and say so in each brief: no worker writes, edits or deletes a file or runs a command that changes anything. \
Worker demo-readme: read the README and report in 3 lines what this project is. \
Worker demo-todos: list up to 5 TODO or FIXME comments in the code, then ask me one question with AskUserQuestion (which one to look at first; if there are none, which part of the code to look at first), report my answer and stop. \
When both have reported, sum up for me in a few lines. The whole demo should take about a minute.";

pub const CONFIRM_TITLE: &str = "Try it";
pub const CONFIRM: [&str; 5] = [
    "Starts 2 workers, uses your tokens. Run?",
    "One reads the README; one lists TODOs and asks you one question.",
    "Read only is asked in their brief, it is not enforced.",
    "",
    "y  run      any other key  cancel",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Sample(usize),
    Try,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub rect: Rect,
    pub text: String,
    pub ink: Ink,
    /// what a click on the row does
    pub pick: Option<Pick>,
}

/// The rows inside the Workers column's body; none when they do not fit. `focused`: the board has the keyboard.
pub fn rows(body: Rect, prefix: &str, focused: bool) -> Vec<Row> {
    let width = body.width.saturating_sub(2) as usize;
    if width < 24 {
        return vec![];
    }
    let hint = if focused { "Press 1-3 or t. Esc: back to the master.".to_string() } else { format!("{prefix} Tab then 1-3 or t, or click.") };
    let paragraph = |text: &str, ink: Ink| infobox::wrap(text, width).into_iter().map(|t| (t, ink, None)).collect::<Vec<_>>();
    let pick = |label: &str, text: &str, pick: Pick| {
        infobox::wrap(text, width - 4).into_iter().enumerate().map(|(i, t)| (format!("{}{t}", if i == 0 { label } else { "    " }), Ink::Bright, Some(pick))).collect::<Vec<_>>()
    };
    let mut blocks = vec![paragraph("No workers yet. Ask the master for work, or try a sample:", Ink::Text)];
    let mut samples = vec![];
    for (i, s) in SAMPLES.iter().enumerate() {
        samples.extend(pick(&format!("[{}] ", i + 1), s, Pick::Sample(i)));
    }
    blocks.push(samples);
    blocks.push(pick("[t] ", "Try it (1 minute, read only)", Pick::Try));
    blocks.push(paragraph(&hint, Ink::Dim));
    let lines: usize = blocks.iter().map(Vec::len).sum();
    // a low column loses the blank rows between the blocks before it loses the whole thing
    let gap = usize::from(lines + blocks.len() <= body.height as usize);
    if lines > body.height as usize {
        return vec![];
    }
    let mut y = body.y;
    let mut out = vec![];
    for block in blocks {
        y += gap as u16;
        for (text, ink, pick) in block {
            out.push(Row { rect: Rect::new(body.x + 1, y, width as u16, 1), text, ink, pick });
            y += 1;
        }
    }
    out
}

pub fn draw(buf: &mut Buffer, rows: &[Row], theme: &Theme) {
    for row in rows {
        let r = row.rect;
        let style = if row.pick.is_some() { theme.ink(row.ink).add_modifier(Modifier::BOLD) } else { theme.ink(row.ink) };
        render::put(buf, r.x, r.y, r.right(), &format!("{:w$}", row.text, w = r.width as usize), style);
    }
}

pub fn hit(rows: &[Row], x: u16, y: u16) -> Option<Pick> {
    rows.iter().find(|r| y == r.rect.y && x >= r.rect.x && x < r.rect.right()).and_then(|r| r.pick)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_choice_is_a_row_a_click_finds_and_a_low_or_narrow_column_shows_nothing() {
        let rows_ = rows(Rect::new(10, 2, 45, 30), "Ctrl-]", false);
        for p in [Pick::Sample(0), Pick::Sample(1), Pick::Sample(2), Pick::Try] {
            let r = rows_.iter().find(|r| r.pick == Some(p)).unwrap_or_else(|| panic!("{p:?}"));
            assert_eq!(hit(&rows_, r.rect.x, r.rect.y), Some(p));
        }
        assert!(rows(Rect::new(0, 0, 45, 5), "Ctrl-]", false).is_empty());
        assert!(rows(Rect::new(0, 0, 20, 30), "Ctrl-]", false).is_empty());
    }
}
