//! The pane that asks whether to resume sessions on another account (see ma-master's account_resume.rs). Its exit status is the answer: only
//! a person at the window or a paired device can type into it, no tool of a model can. The highlight starts on No, and Esc does nothing.
use ma_master::account_resume::{QUESTION_ENV, YES_EXIT};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::crossterm::terminal;
use std::io::Write;

const NO_EXIT: i32 = 11;

/// The screen, in the shape of claude's own dialogs (a rule, the title, the choices, a footer) so a device gets the choices as buttons.
fn screen(question: &str, yes: bool, cols: u16) -> String {
    let rule = "─".repeat(usize::from(cols).clamp(12, 60));
    let mark = |on: bool| if on { "❯" } else { " " };
    format!(
        "\x1b[2J\x1b[H{rule}\n{question}\n\n {} 1. Yes, resume them all\n {} 2. No, start fresh from reference files\n\n enter to confirm\n",
        mark(yes),
        mark(!yes)
    )
    .replace('\n', "\r\n")
}

pub fn run() -> i32 {
    let Ok(question) = std::env::var(QUESTION_ENV) else { return NO_EXIT };
    if terminal::enable_raw_mode().is_err() {
        return NO_EXIT;
    }
    let mut yes = false;
    let code = loop {
        let cols = terminal::size().map_or(60, |s| s.0);
        let mut out = std::io::stdout();
        if out.write_all(screen(&question, yes, cols).as_bytes()).and_then(|_| out.flush()).is_err() {
            break NO_EXIT;
        }
        match event::read() {
            Ok(Event::Key(k)) if k.kind != KeyEventKind::Release => match k.code {
                KeyCode::Up | KeyCode::Char('1' | 'k') => yes = true,
                KeyCode::Down | KeyCode::Char('2' | 'j') => yes = false,
                KeyCode::Enter => break if yes { YES_EXIT } else { NO_EXIT },
                _ => {}
            },
            Ok(_) => {}
            Err(_) => break NO_EXIT,
        }
    };
    let _ = terminal::disable_raw_mode();
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use ma_core::detect;

    #[test]
    fn a_device_reads_the_question_with_two_choices_and_the_highlight_on_no() {
        let shown = screen(" Resume on another account?\n\n Account: b\n About 2k tokens are read again:\n   master 2k", false, 80);
        let rows: Vec<String> = shown.trim_start_matches("\x1b[2J\x1b[H").split("\r\n").map(String::from).collect();
        let ask = detect::ask(&rows, &detect::S1::default()).expect("a question");
        assert_eq!((ask.title.as_str(), ask.kind, ask.whole), (detect::RESUME_TITLE, ma_proto::Ui::Dialog, true));
        assert!(ask.blind().is_none() && ask.body.iter().any(|l| l.contains("master 2k")), "{:?}", ask.body);
        let options: Vec<(Option<u32>, bool)> = ask.options.iter().map(|o| (o.n, o.cursor)).collect();
        assert_eq!(options, [(Some(1), false), (Some(2), true)]);
    }
}
