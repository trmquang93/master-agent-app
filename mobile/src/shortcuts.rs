//! The shortcuts of a hardware keyboard: which keys do what on the screen as it stands. The host registers exactly what
//! [`Phone::shortcuts`] lists (on an iPad a held ⌘ shows their titles) and sends the chord back as an event of [`NS`], so a
//! key that is not listed is the text field's, or nobody's.
use std::cell::RefCell;

use crate::model::{Ask, Opt};
use crate::{stt, ui, Action, Key, Phone, Screen, Tab};

/// The host sends a pressed key as the event `press` of this namespace, its chord in `chord`.
pub const NS: &str = "keyboard";

/// One key: `chord` is modifiers and key joined with "+" (`cmd+return`, `alt+cmd+up`, `ctrl+1`, `esc`).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Shortcut {
    pub chord: String,
    pub title: String,
}

struct Entry {
    chord: String,
    title: String,
    /// A key that types something: the text field's while one is typed in.
    types: bool,
    then: Then,
}

enum Then {
    Act(Action),
    /// The card of the question: the highlight goes to this choice. Nothing is answered.
    Choose(Key, String, usize),
    CloseList,
    Nothing,
}

thread_local! {
    static SHOWN: RefCell<Vec<(Shortcut, bool)>> = const { RefCell::new(Vec::new()) };
}

/// What the host registers now. `typing`: a text field has the keyboard.
#[uniffi::export]
pub fn shortcut_list(typing: bool) -> Vec<Shortcut> {
    SHOWN.with_borrow(|all| all.iter().filter(|(_, types)| !(typing && *types)).map(|(s, _)| s.clone()).collect())
}

impl Phone {
    /// The keys that do something now.
    pub fn shortcuts(&self, typing: bool) -> Vec<Shortcut> {
        self.keymap().into_iter().filter(|e| !(typing && e.types)).map(|e| Shortcut { chord: e.chord, title: e.title }).collect()
    }

    pub(crate) fn publish_shortcuts(&self) {
        let list = self.keymap().into_iter().map(|e| (Shortcut { chord: e.chord, title: e.title }, e.types)).collect();
        SHOWN.set(list);
    }

    /// The choice the keyboard has picked on the card of `key`'s question.
    pub(crate) fn picked_choice(&self, key: &Key, ask: &str) -> Option<usize> {
        self.picked.as_ref().filter(|(k, a, _)| k == key && a == ask).map(|p| p.2)
    }

    pub(crate) fn press(&mut self, chord: &str, cx: &mut rustcanvas::Cx) {
        let Some(entry) = self.keymap().into_iter().find(|e| e.chord == chord) else { return };
        match entry.then {
            Then::Act(a) => {
                // one Return, one answer: what was chosen is spent
                if matches!(a, Action::Answer(..) | Action::Other(_)) {
                    self.picked = None;
                }
                self.act(a, cx);
            }
            Then::Choose(key, ask, n) => self.picked = Some((key, ask, n)),
            Then::CloseList => self.close_list(cx),
            Then::Nothing => self.say("Nothing needs you.", cx),
        }
    }

    /// Escape on the "/" list: a bare "/" goes, and what was there before it comes back; a name typed so far stays.
    fn close_list(&mut self, cx: &mut rustcanvas::Cx) {
        let Some(list) = self.slash.as_mut() else { return };
        list.dismissed = true;
        if self.drafts.get(&list.key).is_some_and(|d| d == "/") {
            self.drafts.remove(&list.key);
            self.sync_slash(cx);
        }
    }

    /// The question whose card is on screen and takes an answer, with nothing over it.
    fn card(&self) -> Option<(Key, &Ask)> {
        if self.sheet.is_some() || self.viewer.is_some() || self.reader.is_some() || self.sidebar || self.locked() {
            return None;
        }
        let key = ui::read_pane(self, self.screen_size.get().0)?;
        let (mac, _, pane) = self.pane(&key)?;
        let ask = pane.ask.as_ref()?;
        let open = mac.can_control() && mac.net == crate::Net::Online && ask.blind.is_empty() && !self.answering(&key, &ask.id);
        open.then_some((key, ask))
    }

    /// Escape and ⌘[: closes what is over the screen, else goes back. It never answers a question.
    fn way_back(&self) -> Option<Then> {
        let act = |a| Some(Then::Act(a));
        if self.stt.phase != stt::Phase::Idle {
            return act(Action::Mic);
        }
        if self.reader.is_some() || self.viewer.is_some() || self.sheet.is_some() || self.sidebar {
            return self.plain_back().map(Then::Act);
        }
        if self.slash.as_ref().is_some_and(|s| !s.dismissed) {
            return Some(Then::CloseList);
        }
        // "Type something else" goes back to the choices
        if self.reply.as_ref().is_some_and(|r| self.composer_key().as_ref() == Some(&r.key)) {
            return act(Action::Other(String::new()));
        }
        if let Some(a) = self.plain_back() {
            return Some(Then::Act(a));
        }
        if matches!(self.nav.top(), Screen::Home) {
            return (self.tab != Tab::Masters).then(|| Then::Act(Action::Tab(Tab::Masters)));
        }
        if !ui::wide(self, self.screen_size.get().0) {
            return None;
        }
        // columns: nothing to pop, but a worker's chat returns to its master, and the Workers column closes
        match self.nav.top() {
            Screen::Done(..) => act(Action::Back),
            Screen::Item(..) | Screen::Mac(_) => act(Action::Tab(Tab::Masters)),
            Screen::Chat(k) => {
                let master = self.mac(&k.mac)?.master(&k.master)?;
                if k.pane != master.master_pane {
                    act(Action::OpenChat(Key::new(&k.mac, &k.master, master.master_pane)))
                } else {
                    self.workers_open.then(|| Then::Act(Action::Workers(k.mac.clone(), k.master.clone())))
                }
            }
            _ => None,
        }
    }

    fn keymap(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        // in the background, or behind the check that covers the app
        if self.covered() {
            return out;
        }
        let mut add = |chord: &str, title: &str, types: bool, then: Then| out.push(Entry { chord: chord.into(), title: title.into(), types, then });

        if let Some(then) = self.way_back() {
            add("esc", "Close or go back", false, then);
            if let Some(then) = self.way_back() {
                add("cmd+[", "Back", false, then);
            }
        }
        // pairing and what comes with it is one page with its own buttons
        if matches!(self.nav.top(), Screen::Pairing | Screen::Paired(_) | Screen::PairFail(_) | Screen::Consent | Screen::Update(_)) {
            return out;
        }

        let composer = self.composer_key().filter(|k| !self.locked() && self.sheet.is_none() && self.viewer.is_none() && self.reader.is_none() && !self.sidebar && self.pane(k).is_some());
        if let Some(key) = &composer {
            if let Some((mac, _, pane)) = self.pane(key) {
                if pane.busy() && mac.can_control() && mac.net == crate::Net::Online && !self.stopping(key) {
                    add("cmd+.", "Stop the turn", false, Then::Act(Action::Stop(key.clone())));
                }
            }
            if ui::blocked(self, key).is_none() {
                add("cmd+return", "Send", false, Then::Act(Action::Send));
                add("cmd+o", "Attach", false, Then::Act(Action::Attach));
                add("cmd+/", "Commands and skills", false, Then::Act(Action::Commands));
                if stt::available() {
                    add("cmd+d", "Dictate", false, Then::Act(Action::Mic));
                }
            }
        }

        if let Some((key, ask)) = self.card() {
            self.card_keys(&key, ask, &mut add);
        }

        let masters: Vec<(&str, &str, &str)> =
            self.macs.iter().flat_map(|m| m.saved.masters.iter().map(|w| (m.saved.id.as_str(), w.id.as_str(), w.name.as_str()))).collect();
        for (i, (mac, master, name)) in masters.iter().take(9).enumerate() {
            add(&format!("cmd+{}", i + 1), &format!("Master {name}"), false, Then::Act(Action::OpenMaster(mac.to_string(), master.to_string())));
        }
        let window = self.shown_window();
        if let Some((mac, master)) = &window {
            let at = masters.iter().position(|m| m.0 == mac && m.1 == master);
            let open = |to: &(&str, &str, &str)| Then::Act(Action::OpenMaster(to.0.to_string(), to.1.to_string()));
            if let Some(to) = at.and_then(|i| i.checked_sub(1)).and_then(|i| masters.get(i)) {
                add("alt+cmd+up", "Previous master", false, open(to));
            }
            if let Some(to) = at.and_then(|i| masters.get(i + 1)) {
                add("alt+cmd+down", "Next master", false, open(to));
            }
            if let Some(w) = self.mac(mac).and_then(|m| m.master(master)) {
                for (i, pane) in ui::lanes(w).into_iter().flat_map(|(_, panes)| panes).take(9).enumerate() {
                    add(&format!("ctrl+{}", i + 1), &format!("Worker {}", pane.name), false, Then::Act(Action::OpenChat(Key::new(mac, master, pane.pane))));
                }
                add("cmd+\\", "Workers", false, Then::Act(Action::Workers(mac.clone(), master.clone())));
            }
        }
        match ui::class(self.screen_size.get().0) {
            3 => add("shift+cmd+\\", "Masters list", false, Then::Act(Action::MastersColumn)),
            2 => add("shift+cmd+\\", "Masters list", false, Then::Act(Action::Sidebar)),
            _ => {}
        }

        let asks = self.asks();
        let here = ui::read_pane(self, self.screen_size.get().0);
        let at = asks.iter().position(|a| Some(&a.0) == here.as_ref());
        let next = match at {
            Some(i) => (asks.len() > 1).then(|| &asks[(i + 1) % asks.len()]),
            None => asks.first(),
        };
        add("cmd+j", "Next that needs you", false, next.map_or(Then::Nothing, |a| Then::Act(Action::OpenChat(a.0.clone()))));
        add("cmd+,", "Settings", false, Then::Act(Action::Tab(Tab::Settings)));
        out
    }

    /// Numbers and arrows move the highlight; Return answers with what they chose, and does nothing before that: the choice the
    /// card highlights by itself is the Mac's, and one key must never approve it.
    fn card_keys(&self, key: &Key, ask: &Ask, add: &mut impl FnMut(&str, &str, bool, Then)) {
        let n = ask.options.len();
        if n == 0 {
            return;
        }
        let label = |o: &Opt| o.text.chars().take(60).collect::<String>();
        let choose = |i: usize| Then::Choose(key.clone(), ask.id.clone(), i);
        for (i, o) in ask.options.iter().enumerate() {
            if let Some(d) = o.n.filter(|d| (1..=9).contains(d)) {
                add(&d.to_string(), &format!("Choose {}", label(o)), true, choose(i));
            }
        }
        let picked = self.picked_choice(key, &ask.id).filter(|i| *i < n);
        let from = picked.unwrap_or_else(|| ask.options.iter().position(|o| o.cursor).unwrap_or(0));
        add("up", "Previous choice", true, choose(from.saturating_sub(1)));
        add("down", "Next choice", true, choose((from + 1).min(n - 1)));
        if let Some(i) = picked {
            let form = ask.form.as_ref().filter(|f| f.rows.len() == n);
            let then = if form.is_some_and(|f| !f.review && f.rows[i].kind == "other") { Action::Other(ask.id.clone()) } else { Action::Answer(i, ask.id.clone()) };
            add("return", "Confirm the choice", true, Then::Act(then));
        }
    }
}
