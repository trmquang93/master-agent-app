//! The home-screen widget, lock or unlock the Mac: what the app leaves for it, what it asks a Mac by itself, and what it may say. The
//! widgets are the hosts' (ios/Widget, android MacWidget); every rule is here.
//!
//! What the app leaves is in the phone's shared secure storage: [`MACS`] (who is paired, no key) and `widget.<mac id>` (the screen as last
//! heard, and when). The widget reads the Mac's device key where the app keeps it.
//!
//! Unlocking is never the widget's: it opens the app, which asks for Face ID and sends the password as its own "Unlock Mac" does.
use crate::link::{self, Spec, Start, Visit};
use crate::store::RemoteAt;
use crate::wire::B64;
use base64::Engine as _;
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Plugin, PluginCall};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::any::Any;
use std::time::Duration;

pub const NS: &str = "widget";
/// The shared item with the paired Macs.
pub const MACS: &str = "widget.macs";
/// A screen heard longer ago than this is not said to be anything.
pub const STALE_MS: u64 = 20 * 60 * 1000;

/// The shared item with the screen of one Mac.
pub fn state_key(mac: &str) -> String {
    format!("widget.{mac}")
}

/// A paired Mac, as the widget needs it. Never a key and never a password.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WidgetMac {
    pub id: String,
    pub name: String,
    /// this phone's id at that Mac
    pub device: String,
    pub addrs: Vec<String>,
    pub remote: Option<RemoteAt>,
    /// what the relay asked for, when the app has it
    pub pass: Option<String>,
}

/// The screen as last heard, and when (unix ms); `error`: a lock that did not happen.
pub fn record(state: &str, at: u64, error: Option<&str>) -> String {
    let mut v = json!({"state": state, "at": at});
    if let Some(e) = error {
        v["error"] = e.into();
    }
    v.to_string()
}

/// Have the home screen draw its widgets again.
pub fn reload(cx: &mut Cx, what: Value) {
    cx.plugin(NS).notify("reload", what);
}

/// What the widget's one button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum WidgetButton {
    /// opens the app: Face ID there
    Unlock,
    /// asks the Mac from the widget
    Lock,
    /// ask the Mac what its screen is
    Check,
    /// nothing to ask: the app has to be opened
    Open,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct WidgetView {
    pub headline: String,
    /// why, or what to do; may be empty
    pub hint: String,
    pub button: WidgetButton,
    /// the button's words
    pub label: String,
    /// when what is shown was heard, unix ms; 0: never
    pub at_ms: u64,
    /// when to draw it again as not known, unix ms; 0: it claims nothing that can age
    pub stale_at_ms: u64,
}

/// What the widget shows for the record of `widget.<mac>` (empty: there is none), `now` being the time it is shown.
#[uniffi::export]
pub fn widget_view(paired: bool, record: String, now_ms: u64) -> WidgetView {
    let v: Value = serde_json::from_str(&record).unwrap_or(Value::Null);
    let (state, at) = (v["state"].as_str().unwrap_or(""), v["at"].as_u64().unwrap_or(0));
    let error = v["error"].as_str();
    let view = |headline: &str, hint: &str, button: WidgetButton, label: &str, stale_at_ms: u64| WidgetView {
        headline: headline.into(),
        hint: error.unwrap_or(hint).into(),
        button,
        label: label.into(),
        at_ms: at,
        stale_at_ms,
    };
    use WidgetButton::*;
    if !paired {
        return view("No Mac", "Pair one in the app", Open, "Open app", 0);
    }
    // a clock that was set back counts as old too
    let old = at == 0 || now_ms.saturating_sub(at) >= STALE_MS || at > now_ms + 60_000;
    match state {
        "locked" if !old => view("Locked", "", Unlock, "Unlock Mac", at + STALE_MS),
        "unlocked" if !old => view("Unlocked", "", Lock, "Lock Mac", at + STALE_MS),
        "off" => view("Not allowed", "On the Mac: master-agent hub unlock on", Check, "Check again", 0),
        "view" => view("View only", "This phone may only watch that Mac", Check, "Check again", 0),
        "old" => view("Update the Mac", "Its master-agent is too old", Check, "Check again", 0),
        "unpaired" => view("Pair again", "The Mac does not know this phone", Open, "Open app", 0),
        "unreachable" => view("Can't reach Mac", "State unknown", Check, "Try again", 0),
        _ => view("State unknown", if old && at > 0 { "Not heard lately" } else { "" }, Check, "Check", 0),
    }
}

/// Ask the Mac, on a connection of the widget's own: what its screen is, or with `lock` to lock it. `mac` is one entry of [`MACS`], `key` the
/// device key as the app keeps it (base64). Returns the record to keep. Blocks for at most `wait_ms`: never on the main thread.
#[uniffi::export]
pub fn widget_ask(mac: String, key: String, lock: bool, wait_ms: u32) -> String {
    let answer = |state: &str, error: Option<&str>| record(state, crate::now_ms(), error);
    let (Ok(mac), Ok(key)) = (serde_json::from_str::<WidgetMac>(&mac), B64.decode(key)) else { return answer("unpaired", lock.then_some("Open the app once. Nothing was done.")) };
    // a look by itself is a probe: it keeps no pairing alive at the Mac. A tap on Lock is the person.
    let spec = Spec { conn: 0, addrs: mac.addrs, remote: mac.remote, relay: crate::built_relay(), pass: mac.pass, relay_only: false, start: Start::Paired { device: mac.device, key }, name: String::new(), probe: !lock };
    match link::visit(&spec, lock, Duration::from_millis(wait_ms.into())) {
        Visit::Unreachable => answer("unreachable", lock.then_some("Can't reach the Mac. Nothing was done.")),
        Visit::Refused(why) => match why.as_str() {
            "unpaired" => answer("unpaired", lock.then_some("The Mac does not know this phone.")),
            _ => answer("unreachable", lock.then_some("The Mac refused the connection.")),
        },
        Visit::Heard { welcome, screen, reply } => {
            let heard = if welcome["upgrade"].is_string() || welcome["screen_state"] != true {
                "old"
            } else if welcome["mode"] != "control" {
                "view"
            } else {
                // said before `ready`, or not at all
                screen.as_deref().unwrap_or("off")
            };
            if !lock {
                return answer(heard, None);
            }
            match reply {
                Some(r) if r["ok"] == true => answer("locked", None),
                Some(r) => answer(if r["code"] == "off" { "off" } else { heard }, r["error"].as_str().or(Some("The Mac did not lock."))),
                // the request may or may not have arrived: nothing is claimed
                None if heard == "locked" || heard == "unlocked" || heard == "unknown" => answer("unknown", Some("The Mac did not answer: check it.")),
                None => answer(heard, Some("Nothing was done.")),
            }
        }
    }
}

/// Headless: counts the redraws asked for and keeps what the last one was about.
#[derive(Default)]
pub struct Widget {
    reloads: u64,
    last: Value,
}

impl Plugin for Widget {
    fn ns(&self) -> &'static str {
        NS
    }
    fn fake(&mut self, call: &PluginCall, _: &mut Fake) {
        self.reloads += 1;
        self.last = call.value();
    }
    fn state(&self) -> Value {
        json!({ "reloads": self.reloads, "last": self.last })
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn view(state: &str, age: u64) -> WidgetView {
        widget_view(true, record(state, NOW - age, None), NOW)
    }

    #[test]
    fn a_state_is_claimed_only_while_it_was_heard_lately() {
        let v = view("locked", 0);
        assert_eq!((v.headline.as_str(), v.button, v.stale_at_ms), ("Locked", WidgetButton::Unlock, NOW + STALE_MS));
        let v = view("unlocked", STALE_MS - 1);
        assert_eq!((v.headline.as_str(), v.button, v.stale_at_ms), ("Unlocked", WidgetButton::Lock, NOW + 1));
        for state in ["locked", "unlocked"] {
            for record in [record(state, NOW - STALE_MS, None), record(state, NOW + 120_000, None), json!({"state": state}).to_string()] {
                let v = widget_view(true, record.clone(), NOW);
                assert_eq!((v.headline.as_str(), v.button), ("State unknown", WidgetButton::Check), "{record}");
            }
        }
    }

    #[test]
    fn what_is_not_a_screen_state_offers_neither_lock_nor_unlock() {
        for state in ["unknown", "off", "view", "old", "unreachable", "", "something new"] {
            let v = view(state, 0);
            assert_eq!((v.button, v.stale_at_ms), (WidgetButton::Check, 0), "{state}");
            assert!(!v.headline.to_lowercase().contains("locked"), "{state}: {}", v.headline);
        }
        assert_eq!(view("unpaired", 0).button, WidgetButton::Open);
        assert_eq!(widget_view(true, String::new(), NOW).button, WidgetButton::Check);
        assert_eq!(widget_view(false, record("locked", NOW, None), NOW).button, WidgetButton::Open, "a Mac that was removed");
        let failed = widget_view(true, record("unlocked", NOW, Some("The Mac did not lock.")), NOW);
        assert_eq!((failed.button, failed.hint.as_str()), (WidgetButton::Lock, "The Mac did not lock."));
    }
}
