//! The dictation models' download: the section in Settings and the sheet the microphone opens. Both read the one
//! state in `app.stt.models` (`src/stt.rs`), so a download started in one shows the same progress in the other.

use super::kit::{L, P, R};
use crate::stt::{self, Models};
use crate::{Action, Phone};
use rustcanvas::text::wrap;

fn on_this_phone() -> String {
    crate::native::worded("On this iPhone")
}

/// The Settings section under "Dictation". Returns its height.
pub(super) fn settings(app: &Phone, p: &mut P, x: f32, y: f32, w: f32) -> f32 {
    let c = p.c;
    let total = stt::size_words(stt::total_bytes());
    match &app.stt.models {
        Models::Missing => {
            let h = 104.0;
            p.boxed(x, y, w, h, 14.0, c.surface, c.line);
            p.t("Dictation models", x + 14.0, y + 12.0, w - 138.0, 15.0, true, c.fg, L);
            p.t("Speech recognition, on device", x + 14.0, y + 36.0, w - 138.0, 13.0, false, c.dim, L);
            p.t(&format!("{total} · works offline once downloaded"), x + 14.0, y + 58.0, w - 138.0, 13.0, false, c.dim, L);
            p.button("Download", x + w - 114.0, y + 32.0, 100.0, 40.0, true, Action::DictationDownload);
            h
        }
        Models::Downloading { file, got } => {
            let h = 92.0;
            let everything = stt::total_bytes().max(1);
            let t = (*got as f32 / everything as f32).clamp(0.0, 1.0);
            let pct = ((*got * 100) / everything).min(99);
            p.boxed(x, y, w, h, 14.0, c.surface, c.line);
            p.t("Downloading dictation", x + 14.0, y + 12.0, w - 100.0, 15.0, true, c.fg, L);
            p.t(&format!("{pct}%"), x + w - 62.0, y + 13.0, 48.0, 13.0, true, c.cyan, R);
            p.progress(x + 14.0, y + 40.0, w - 28.0, 6.0, t, c.raised, c.primary);
            p.t(&format!("{} of {total} · {}", stt::size_words(*got), stt::MODELS[*file].gz), x + 14.0, y + 54.0, w - 124.0, 12.5, false, c.dim, L);
            p.button("Cancel", x + w - 96.0, y + 44.0, 82.0, 36.0, false, Action::DictationCancel);
            h
        }
        Models::Failed { error } => {
            let h = 120.0;
            p.boxed(x, y, w, h, 14.0, c.surface, c.line);
            p.t("Download failed", x + 14.0, y + 12.0, w - 28.0, 15.0, true, c.fg, L);
            p.t(error, x + 14.0, y + 38.0, w - 28.0, 13.0, false, c.busy_t, L);
            let bw = (w - 40.0) / 2.0;
            p.button("Try again", x + 14.0, y + 70.0, bw, 38.0, true, Action::DictationDownload);
            p.button("Dismiss", x + 26.0 + bw, y + 70.0, bw, 38.0, false, Action::DictationCancel);
            h
        }
        Models::Ready => {
            let h = 104.0;
            p.boxed(x, y, w, h, 14.0, c.surface, c.line);
            p.t("Dictation models", x + 14.0, y + 12.0, w - 120.0, 15.0, true, c.fg, L);
            p.t(&format!("{} · {total}", on_this_phone()), x + 14.0, y + 36.0, w - 120.0, 13.0, false, c.dim, L);
            p.t("Ready · works offline", x + 14.0, y + 58.0, w - 120.0, 13.0, false, c.idle_t, L);
            p.button("Delete", x + w - 96.0, y + 32.0, 82.0, 40.0, false, Action::DictationDelete);
            h
        }
    }
}

/// The sheet the microphone opens when the models are not on the phone yet (or their download is under way or failed).
pub(super) fn show(app: &Phone, p: &mut P, left: f32, width: f32) {
    let c = p.c;
    let bottom = p.ui.insets.bottom;
    let text_w = width - 48.0;
    let total = stt::size_words(stt::total_bytes());
    let intro = "Download the speech recognition models once. Dictation then works offline, and the audio never leaves this phone.";
    let lines = |s: &str| wrap(s, text_w, 15.0, false).len() as f32;
    match &app.stt.models {
        Models::Downloading { file, got } => {
            let h = 198.0 + bottom;
            let y = super::sheet(p, left, width, h);
            let everything = stt::total_bytes().max(1);
            let t = (*got as f32 / everything as f32).clamp(0.0, 1.0);
            let pct = ((*got * 100) / everything).min(99);
            p.t("Downloading dictation", left + 24.0, y + 22.0, text_w, 18.0, true, c.fg, L);
            p.t(&format!("{pct}% · {} of {total}", stt::size_words(*got)), left + 24.0, y + 54.0, text_w, 15.0, false, c.dim, L);
            p.progress(left + 24.0, y + 86.0, text_w, 8.0, t, c.raised, c.primary);
            p.t(&format!("Saving {} · closing keeps it downloading", stt::MODELS[*file].gz), left + 24.0, y + 104.0, text_w, 12.5, false, c.faint, L);
            p.button("Cancel download", left + 16.0, y + 130.0, width - 32.0, 52.0, false, Action::DictationCancel);
        }
        Models::Failed { error } => {
            let n = lines(error).max(1.0);
            let h = 254.0 + n * 21.0 + bottom;
            let y = super::sheet(p, left, width, h);
            p.t("Download failed", left + 24.0, y + 22.0, text_w, 18.0, true, c.fg, L);
            p.para(error, left + 24.0, y + 56.0, text_w, 15.0, false, c.busy_t, 4, L);
            let by = y + 56.0 + n * 21.0 + 16.0;
            p.button("Try again", left + 16.0, by, width - 32.0, 52.0, true, Action::DictationDownload);
            p.button("Not now", left + 16.0, by + 62.0, width - 32.0, 52.0, false, Action::CloseSheet);
        }
        Models::Ready => {
            let h = 254.0 + 21.0 + bottom;
            let y = super::sheet(p, left, width, h);
            p.t("Dictation is ready", left + 24.0, y + 22.0, text_w, 18.0, true, c.fg, L);
            p.para("Tap the microphone to dictate. It works offline.", left + 24.0, y + 56.0, text_w, 15.0, false, c.dim, 3, L);
            let by = y + 56.0 + 21.0 + 16.0;
            p.button("Done", left + 16.0, by, width - 32.0, 52.0, true, Action::CloseSheet);
        }
        Models::Missing => {
            let n = lines(intro);
            let h = 254.0 + n * 21.0 + bottom;
            let y = super::sheet(p, left, width, h);
            p.t("Download dictation", left + 24.0, y + 22.0, text_w, 18.0, true, c.fg, L);
            p.para(intro, left + 24.0, y + 56.0, text_w, 15.0, false, c.dim, 5, L);
            let by = y + 56.0 + n * 21.0 + 16.0;
            p.button(&format!("Download {total}"), left + 16.0, by, width - 32.0, 52.0, true, Action::DictationDownload);
            p.button("Not now", left + 16.0, by + 62.0, width - 32.0, 52.0, false, Action::CloseSheet);
        }
    }
}
