//! Typed, unsent text in a box that has to take somebody else's message, where the agent cannot set it aside by itself (Codex), and
//! the removal of such text when its sender chose to lose it.
//!
//! Codex hands the whole draft, exactly, to $VISUAL on Ctrl+G and takes back what the editor leaves in the file. In a master-agent
//! pane $VISUAL is a small script: when the window asked for it, it swaps the text for the window's answer; else it runs the person's
//! own editor. So the draft is never read off the screen (where a wrapped line looks like two) and never typed key by key.
use super::*;
use ma_agent::codex::screen as codex;
use ma_proto::AgentKind;
use std::hash::{Hash, Hasher};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The pane's own folder for the exchange with the script.
const SWAP: &str = "MASTER_AGENT_SWAP";
/// The person's own editor, which the script runs for a Ctrl+G that is theirs.
const REAL_EDITOR: &str = "MASTER_AGENT_REAL_EDITOR";
/// Codex's footer while its editor runs.
const EDITING: &str = "Save and close external editor";
/// How long Codex gets to start the editor, and to show what came back.
const EDITOR_WAIT: Duration = Duration::from_secs(3);

const SCRIPT: &str = r#"#!/bin/sh
# Codex's $VISUAL in a master-agent pane. The window's own Ctrl+G (typed text set aside for a message, then put back) is answered
# here; any other one runs your editor.
d="$MASTER_AGENT_SWAP"
for f in "$@"; do :; done
if [ -n "$d" ] && [ -f "$d/ask" ] && [ "$(/bin/date +%s)" -le "$(/bin/cat "$d/ask")" ]; then
  /bin/cp "$f" "$d/seed.part" && /bin/mv "$d/seed.part" "$d/seed" || exit 1
  n=0
  while [ ! -f "$d/answer" ]; do
    [ -f "$d/abort" ] && exit 1
    n=$((n+1)); [ $n -gt 500 ] && exit 1
    /bin/sleep 0.01
  done
  /bin/cat "$d/answer" > "$f"
  exit
fi
if [ -n "$MASTER_AGENT_REAL_EDITOR" ]; then eval "exec $MASTER_AGENT_REAL_EDITOR \"\$@\""; fi
case "$f" in */editor/*.md) echo 'set $VISUAL or $EDITOR before starting Codex' >&2; exit 1;; esac
exec vi "$@"
"#;

fn state_dir(env: &std::collections::BTreeMap<String, String>) -> Option<PathBuf> {
    // (as `resume::state_dir` of the binary)
    let get = |k: &str| env.get(k).filter(|v| !v.is_empty()).cloned().or_else(|| std::env::var(k).ok().filter(|v| !v.is_empty()));
    if let Some(d) = get("MASTER_AGENT_STATE_DIR") {
        return Some(d.into());
    }
    if let Some(c) = get("MASTER_AGENT_CONFIG") {
        return Path::new(&c).parent().map(|p| p.join("state"));
    }
    env.get("HOME").map(|h| Path::new(h).join(".config/master-agent/state"))
}

fn private_dir(d: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d)
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let part = path.with_extension("part");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&part)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(part, path)
}

/// A Codex pane about to start gets the script as its $VISUAL. Where that cannot be set up the pane starts as it was, and a
/// message over typed text is refused there.
pub(super) fn editor_env(spec: &mut SpawnReq, id: u32) {
    if spec.agent != AgentKind::Codex {
        return;
    }
    spec.env.remove(SWAP);
    let Some(state) = state_dir(&spec.env) else { return };
    let script = state.join("codex-editor.sh");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let swap = state.join("swap").join(format!("{}-{id}-{nanos}", std::process::id()));
    let set_up = || -> std::io::Result<()> {
        private_dir(&swap)?;
        if std::fs::read_to_string(&script).ok().as_deref() != Some(SCRIPT) {
            write_private(&script, SCRIPT)?;
        }
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
    };
    if set_up().is_err() {
        return;
    }
    let ours = |v: &str| v.contains("codex-editor.sh");
    // (a pane started again carries ours already, and what was the person's beside it)
    if !spec.env.get("VISUAL").is_some_and(|v| ours(v)) {
        match ["VISUAL", "EDITOR"].iter().find_map(|k| spec.env.get(*k).filter(|v| !v.is_empty()).cloned()) {
            Some(e) => spec.env.insert(REAL_EDITOR.into(), e),
            None => spec.env.remove(REAL_EDITOR),
        };
    }
    // Codex splits it as a shell would
    let quoted = format!("'{}'", script.display().to_string().replace('\'', r"'\''"));
    spec.env.insert("VISUAL".into(), quoted);
    spec.env.insert(SWAP.into(), swap.display().to_string());
}

/// The input box as it is drawn.
#[derive(PartialEq, Eq, Clone)]
struct Drawn {
    rows: Vec<String>,
    /// the cursor, counted from the box's first row
    cursor: (u16, u16),
    /// part of the text is above or below what is shown
    scrolled: bool,
    /// something in it is drawn as more than typed text: a folded paste, an image, a mention
    element: bool,
}

fn codex_box(s: &dyn Screen) -> Option<Drawn> {
    let rows = s.rows();
    let span = codex::composer(&rows)?;
    let (_, cols) = s.size();
    let mut element = false;
    for r in span.clone() {
        let first = r == span.start;
        // a slash command is coloured as it is typed, and comes back so
        let mut command = first && rows[r].chars().skip(1).find(|c| !c.is_whitespace()) == Some('/');
        let mut started = false;
        for c in 2..cols {
            let Some(cell) = s.cell(r as u16, c) else { continue };
            let blank = cell.text.trim().is_empty();
            if command {
                started |= !blank;
                command = !(started && blank && !cell.cont);
                continue;
            }
            element |= !blank && !cell.dim && cell.fg != crate::screen::Color::Default;
        }
    }
    let shown = &rows[span.clone()];
    let scrolled = shown.first().is_some_and(|r| r.ends_with('↑')) || shown.last().is_some_and(|r| r.ends_with('↓'));
    let (row, col) = s.cursor();
    Some(Drawn { rows: shown.to_vec(), cursor: (row.saturating_sub(span.start as u16), col), scrolled, element })
}

const ELEMENT: &str = "it holds a folded paste, an image or a mention, which cannot be typed back as it is";

impl Pane {
    fn visual_dir(&self) -> Option<PathBuf> {
        self.st.lock().unwrap().spec.env.get(SWAP).map(PathBuf::from)
    }

    /// The text of the box as drawn, and whether it is empty: nothing typed, one row.
    pub(super) fn box_now(&self) -> Option<(String, bool)> {
        let st = self.st.lock().unwrap();
        let rows = st.screen.rows();
        let span = match st.s1.agent {
            AgentKind::Claude => detect::box_rows(&rows),
            AgentKind::Codex => codex::composer(&rows),
        }?;
        let empty = span.len() == 1
            && !detect::draft_of(st.s1.agent, &*st.screen)
            && !rows[span.start].starts_with('!')
            && detect::rules(st.s1.agent).input_box(&rows);
        Some((rows[span].join("\n"), empty))
    }

    /// One state of the box: any key of the person's, or any change of what it shows, is another one.
    fn state_token(&self) -> String {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.id, self.born_ms.load(Ordering::SeqCst), self.typed.lock().unwrap().0, self.box_now().map(|b| b.0)).hash(&mut h);
        format!("{:016x}", h.finish())
    }

    /// The refusal over typed text that would not survive: its sender may choose to lose it.
    pub(super) fn cannot_keep(&self, why: &str) -> ApiErr {
        ApiErr {
            code: code::DRAFT,
            msg: format!("The text typed on the Mac cannot be kept: {why}. Nothing was sent."),
            discard: Some(self.state_token()),
        }
    }

    fn await_screen(&self, f: impl Fn(&dyn Screen) -> bool) -> bool {
        let end = Instant::now() + EDITOR_WAIT;
        loop {
            {
                let st = self.st.lock().unwrap();
                if !st.screen.drawing() && f(&*st.screen) {
                    return true;
                }
            }
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A key written past the hold on the person's keys.
    pub(super) fn press(&self, bytes: &[u8]) -> Result<(), ApiErr> {
        self.write_raw(bytes).map_err(|e| ApiErr::new(code::DEAD, format!("write failed: {e}")))
    }

    fn press_named(&self, key: &str) -> Result<(), ApiErr> {
        let modes = self.st.lock().unwrap().screen.modes();
        self.press(&crate::keys::encode(&[key.to_string()], &modes).map_err(|e| ApiErr::new(code::BAD_REQUEST, e))?)
    }

    /// Ctrl+G, with the script answering: `swap` is shown the draft and says what the box holds next (`None`: left as it is, and
    /// Codex says that its editor failed). Returns false where Codex did not open its editor.
    fn through_editor(&self, dir: &Path, swap: impl FnOnce(&str) -> Option<String>) -> bool {
        let file = |n: &str| dir.join(n);
        for n in ["seed", "answer", "abort"] {
            let _ = std::fs::remove_file(file(n));
        }
        let expires = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) + 10;
        if write_private(&file("ask"), &format!("{expires}\n")).is_err() || self.press_named("C-g").is_err() {
            return false;
        }
        let end = Instant::now() + EDITOR_WAIT;
        let seed = loop {
            if let Ok(s) = std::fs::read_to_string(file("seed")) {
                break Some(s);
            }
            if Instant::now() >= end {
                break None;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let answered = match seed.as_deref().and_then(swap) {
            Some(a) => write_private(&file("answer"), &a).is_ok(),
            None => false,
        };
        if !answered {
            // (`ask` stays: a script that starts late finds the abort, not the person's editor)
            let _ = write_private(&file("abort"), "");
        } else {
            let _ = std::fs::remove_file(file("ask"));
        }
        let _ = std::fs::remove_file(file("seed"));
        seed.is_some()
    }

    /// Codex is back from its editor and its box satisfies `f`.
    fn await_codex(&self, f: impl Fn(&Drawn, bool) -> bool) -> bool {
        self.await_screen(|s| !s.rows().iter().any(|r| r.contains(EDITING)) && codex_box(s).is_some_and(|b| f(&b, !detect::draft_of(AgentKind::Codex, s))))
    }

    /// Walk the cursor to the end and then to the start of a draft taller than its box, looking at each view for something that is
    /// more than typed text. Left and Right only move: they never recall history and never submit. A batch is shorter than the view
    /// is tall, so no row goes unseen.
    fn element_out_of_view(&self) -> Result<bool, ApiErr> {
        let look = || codex_box(&*self.st.lock().unwrap().screen);
        let mut found = false;
        for key in ["Right", "Left"] {
            let mut done = false;
            for _ in 0..2000 {
                let Some(was) = look() else { return Ok(true) };
                let modes = self.st.lock().unwrap().screen.modes();
                let batch = vec![key.to_string(); was.rows.len().saturating_sub(1).max(1)];
                self.press(&crate::keys::encode(&batch, &modes).map_err(|e| ApiErr::new(code::BAD_REQUEST, e))?)?;
                // drawn: the cursor or the view moved, and then stood still; neither in a while is the end of the text
                let end = Instant::now() + Duration::from_millis(250);
                let mut now = look();
                while now.as_ref() == Some(&was) && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(10));
                    now = look();
                }
                loop {
                    std::thread::sleep(Duration::from_millis(20));
                    let next = look();
                    if next == now || Instant::now() >= end + Duration::from_millis(500) {
                        break;
                    }
                    now = next;
                }
                let Some(now) = now else { return Ok(true) };
                found |= now.element;
                if now == was {
                    done = true;
                    break;
                }
            }
            // too long to look through: not known to be only text
            found |= !done;
        }
        Ok(found)
    }

    /// `send` around a draft for an agent with no stash: remember the text, empty the box, send, type the text back. The person's
    /// keys are held back by the caller.
    pub(super) fn send_retyped(&self, text: &str, queue: bool) -> Result<&'static str, ApiErr> {
        let before = codex_box(&*self.st.lock().unwrap().screen);
        let Some(before) = before.filter(|_| self.input_box()) else {
            return Err(ApiErr::new(code::BUSY, "its input box is not on screen (a menu is open, or it is still starting)"));
        };
        if before.element {
            return Err(self.cannot_keep(ELEMENT));
        }
        let Some(dir) = self.visual_dir() else {
            return Err(self.cannot_keep("this Codex session was started before the window could keep it (restart it once)"));
        };
        // what is out of view is looked at too, before anything is done to it
        if before.scrolled && self.element_out_of_view()? {
            return Err(self.cannot_keep(ELEMENT));
        }
        let mut why = None;
        let mut kept = None;
        let opened = self.through_editor(&dir, |draft| {
            why = draft.contains("[Image #").then_some("it holds an image, which cannot be attached again");
            if why.is_none() {
                kept = self.keep(&dir, draft).ok().map(|p| (p, draft.to_string()));
                if kept.is_none() {
                    why = Some("it could not be saved to disk first");
                }
            }
            kept.as_ref().map(|_| String::new())
        });
        if !opened {
            return Err(self.cannot_keep("a menu or a popup is open over it in Codex, or its editor key is not Ctrl+G"));
        }
        let Some((saved, draft)) = kept else {
            self.await_codex(|_, _| true);
            return Err(self.cannot_keep(why.unwrap_or("it could not be read")));
        };
        let emptied = self.await_codex(|b, free| free && b.rows.len() == 1 && !b.rows[0].starts_with('!'));
        let sent = if emptied { self.send_checked(text, queue, false, false) } else { Err(ApiErr::new(code::DIALOG, "Codex's box did not clear: nothing was sent")) };
        // the message still standing in the box was not submitted: the draft takes its place
        let unsent = matches!(&sent, Err(e) if e.code == code::NOT_SUBMITTED) && self.input_box() && self.box_now().is_some_and(|b| !b.1);
        if self.put_back(&dir, &draft, &before, unsent) {
            let _ = std::fs::remove_file(&saved);
            return match sent {
                Err(_) if unsent => Err(ApiErr::new(code::BUSY, "The turn did not start, so nothing was sent. The text typed on the Mac is back in its box.")),
                other => other,
            };
        }
        let note = format!("The text typed on the Mac could not be put back. It is saved on the Mac in {}", saved.display());
        match sent {
            Ok(ack) => {
                *self.note.lock().unwrap() = Some(note);
                Ok(ack)
            }
            Err(e) => Err(ApiErr::new(e.code, format!("{}. {note}", e.msg))),
        }
    }

    /// A copy of the draft on disk until it is seen back in the box.
    fn keep(&self, dir: &Path, draft: &str) -> std::io::Result<PathBuf> {
        let drafts = dir.parent().and_then(Path::parent).unwrap_or(dir).join("drafts");
        private_dir(&drafts)?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let path = drafts.join(format!("pane-{}-{now}.txt", self.id));
        write_private(&path, draft)?;
        Ok(path)
    }

    /// Put `draft` into Codex's box and see it there. `replace`: the box holds a message that was not submitted.
    fn put_back(&self, dir: &Path, draft: &str, before: &Drawn, replace: bool) -> bool {
        if !self.await_codex(|_, free| replace || free) || !self.input_box() {
            return false;
        }
        // Codex trims the end of what an editor leaves: a mark after it keeps the draft's own, and is taken off with one Backspace
        let mark = draft.trim_end() != draft;
        let was = self.box_now().map(|b| b.0);
        let mut given = false;
        self.through_editor(dir, |held| {
            given = replace || held.is_empty();
            given.then(|| if mark { format!("{draft}x") } else { draft.to_string() })
        });
        if !given || !self.await_codex(|b, free| !free && Some(b.rows.join("\n")) != was) {
            return false;
        }
        if mark {
            let with_mark = codex_box(&*self.st.lock().unwrap().screen);
            if self.press(b"\x7f").is_err() || !self.await_codex(|b, _| Some(b) != with_mark.as_ref()) {
                return false;
            }
        }
        if before.scrolled {
            return true;
        }
        if !self.await_codex(|b, _| b.rows == before.rows) {
            return false;
        }
        // the cursor is at the end now: walk it back to where it was
        for _ in 0..draft.chars().count() {
            let at = codex_box(&*self.st.lock().unwrap().screen).map(|b| b.cursor);
            if at == Some(before.cursor) || self.press_named("Left").is_err() {
                break;
            }
            let end = Instant::now() + Duration::from_millis(200);
            while codex_box(&*self.st.lock().unwrap().screen).map(|b| b.cursor) == at && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        true
    }

    /// The message of a sender who was told that the typed text cannot be kept, and chose to lose it. `token` is the one of that
    /// refusal: a box that changed since is refused again. The box is emptied and seen empty before anything is typed into it.
    pub fn send_discarding(&self, text: &str, queue: bool, token: &str) -> Result<&'static str, ApiErr> {
        let _one = self.one_send.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.holding_keys(|| {
            // gone by now, or something else stands against the send: nothing is deleted
            if !self.draft_in_the_way(queue) {
                return self.send_checked(text, queue, false, false);
            }
            if self.state_token() != token {
                return Err(ApiErr {
                    msg: "The text typed on the Mac changed since you were warned. Nothing was sent.".into(),
                    ..self.cannot_keep("")
                });
            }
            if !self.clear_box() {
                return Err(ApiErr::new(code::DRAFT, "The Mac's input box could not be cleared for sure: nothing was sent. Look at it on the Mac."));
            }
            // a stashed prompt comes back by itself after the submit: no second Enter may land on it (looked for in the empty box: a
            // menu over the full one hides its note)
            let stashed = self.agent().is_claude() && self.screen_says(detect::stash_shown);
            self.send_checked(text, queue, false, stashed)
        })
    }

    /// Empty the box with the two keys that only ever delete, whatever the cursor is in: Backspace and Delete.
    fn clear_box(&self) -> bool {
        let keys = [[0x7f].repeat(64), b"\x1b[3~".repeat(64)].concat();
        let mut stuck = 0;
        for _ in 0..500 {
            let Some((was, was_empty)) = self.box_now() else { return false };
            if self.press(&keys).is_err() {
                return false;
            }
            // drawn: the same twice in a row
            let end = Instant::now() + Duration::from_secs(2);
            std::thread::sleep(Duration::from_millis(120));
            let mut seen = self.box_now();
            loop {
                std::thread::sleep(Duration::from_millis(80));
                let now = self.box_now();
                if now == seen || Instant::now() >= end {
                    break;
                }
                seen = now;
            }
            let Some((is, empty)) = seen else { return false };
            // one more round after it first looks empty: what is left may be blank
            if was_empty && empty {
                return true;
            }
            // (lines that are alike can leave the view as it was for a while: many rounds of it before this gives up)
            stuck = if is == was && !empty { stuck + 1 } else { 0 };
            if stuck >= 20 {
                return false;
            }
        }
        false
    }
}
