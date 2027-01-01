//! Product analytics: coarse Firebase Analytics events through the platform halves (`ios/App/AnalyticsPlugin.swift`,
//! `android/app/src/main/kotlin/com/quangtran/masteragent/AnalyticsPlugin.kt`).
//!
//! Only the fixed events, screens, features and results below leave the phone: every value is one of these enum variants,
//! so no chat, prompt, answer, code, path, project, worker or host name can reach it. No advertising id, no IDFV, no ad
//! personalisation and no tracking (no ATT). Debug builds stay out of the reports unless launched with `-analytics`.
//! Headless, the calls are kept and `plugin analytics calls` hands them out, once.
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Plugin, PluginCall};
use serde_json::{json, Value};
use std::any::Any;

pub const NS: &str = "analytics";
/// Wire version, equal on the native halves.
pub const API: u32 = 1;

/// A screen, as coarse as the app's own screens and tabs: never one of a Mac's masters or workers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Home,
    Items,
    Settings,
    Workers,
    Chat,
    Item,
    Done,
    Mac,
    Pairing,
    Paired,
    PairFail,
    Consent,
    Update,
}

impl View {
    pub fn as_str(self) -> &'static str {
        match self {
            View::Home => "home",
            View::Items => "items",
            View::Settings => "settings",
            View::Workers => "workers",
            View::Chat => "chat",
            View::Item => "item",
            View::Done => "done",
            View::Mac => "mac",
            View::Pairing => "pairing",
            View::Paired => "paired",
            View::PairFail => "pair_fail",
            View::Consent => "consent",
            View::Update => "update",
        }
    }

    /// What is on top, with the tab of the home screen.
    pub fn of(screen: &crate::Screen, tab: crate::Tab) -> View {
        match screen {
            crate::Screen::Home => match tab {
                crate::Tab::Masters => View::Home,
                crate::Tab::Items => View::Items,
                crate::Tab::Settings => View::Settings,
            },
            crate::Screen::Master(..) => View::Workers,
            crate::Screen::Chat(_) => View::Chat,
            crate::Screen::Item(..) => View::Item,
            crate::Screen::Done(..) => View::Done,
            crate::Screen::Mac(_) => View::Mac,
            crate::Screen::Pairing => View::Pairing,
            crate::Screen::Paired(_) => View::Paired,
            crate::Screen::PairFail(_) => View::PairFail,
            crate::Screen::Consent => View::Consent,
            crate::Screen::Update(_) => View::Update,
        }
    }

    pub const ALL: [View; 13] = [
        View::Home,
        View::Items,
        View::Settings,
        View::Workers,
        View::Chat,
        View::Item,
        View::Done,
        View::Mac,
        View::Pairing,
        View::Paired,
        View::PairFail,
        View::Consent,
        View::Update,
    ];
}

/// A feature that was used, by name only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    Dictation,
    UnlockMac,
    ModelPicker,
    AccountSwitch,
    Usage,
    Attach,
    Photo,
    File,
    StopTurn,
    OpenLink,
    SendMessage,
    AnswerQuestion,
    Notifications,
    ReviewStore,
    Diagnostics,
}

impl Feature {
    pub fn as_str(self) -> &'static str {
        match self {
            Feature::Dictation => "dictation",
            Feature::UnlockMac => "unlock_mac",
            Feature::ModelPicker => "model_picker",
            Feature::AccountSwitch => "account_switch",
            Feature::Usage => "usage",
            Feature::Attach => "attach",
            Feature::Photo => "photo",
            Feature::File => "file",
            Feature::StopTurn => "stop_turn",
            Feature::OpenLink => "open_link",
            Feature::SendMessage => "send_message",
            Feature::AnswerQuestion => "answer_question",
            Feature::Notifications => "notifications",
            Feature::ReviewStore => "review_store",
            Feature::Diagnostics => "diagnostics",
        }
    }

    pub const ALL: [Feature; 15] = [
        Feature::Dictation,
        Feature::UnlockMac,
        Feature::ModelPicker,
        Feature::AccountSwitch,
        Feature::Usage,
        Feature::Attach,
        Feature::Photo,
        Feature::File,
        Feature::StopTurn,
        Feature::OpenLink,
        Feature::SendMessage,
        Feature::AnswerQuestion,
        Feature::Notifications,
        Feature::ReviewStore,
        Feature::Diagnostics,
    ];
}

/// How the Remote Access paywall ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayResult {
    Purchased,
    Restored,
    Redeemed,
    Pending,
    Cancelled,
    Failed,
}

impl PayResult {
    pub fn as_str(self) -> &'static str {
        match self {
            PayResult::Purchased => "purchased",
            PayResult::Restored => "restored",
            PayResult::Redeemed => "redeemed",
            PayResult::Pending => "pending",
            PayResult::Cancelled => "cancelled",
            PayResult::Failed => "failed",
        }
    }

    pub const ALL: [PayResult; 6] = [
        PayResult::Purchased,
        PayResult::Restored,
        PayResult::Redeemed,
        PayResult::Pending,
        PayResult::Cancelled,
        PayResult::Failed,
    ];
}

/// The app was opened (once per launch; Firebase's own `first_open` and sessions are the SDK's).
pub fn app_open(cx: &mut Cx) {
    log(cx, "app_open", json!({}));
}

/// A pairing mode from the Mac, as one of the two words logged: anything else is view only.
pub fn pairing_mode(mode: &str) -> &'static str {
    if mode == "control" { "control" } else { "view" }
}

/// A Mac is now paired, in control or view only.
pub fn pairing_done(cx: &mut Cx, mode: &str) {
    log(cx, "pairing_done", json!({ "mode": pairing_mode(mode) }));
}

/// The screen on top changed.
pub fn screen(cx: &mut Cx, screen: View) {
    log(cx, "screen_view", json!({ "screen": screen.as_str() }));
}

/// One feature was used.
pub fn feature(cx: &mut Cx, feature: Feature) {
    log(cx, "feature_used", json!({ "feature": feature.as_str() }));
}

/// The Remote Access subscription sheet was opened.
pub fn paywall_view(cx: &mut Cx) {
    log(cx, "paywall_view", json!({}));
}

/// The purchase button was tapped.
pub fn paywall_start(cx: &mut Cx) {
    log(cx, "paywall_start", json!({}));
}

/// The purchase, restore or redemption ended.
pub fn paywall_result(cx: &mut Cx, result: PayResult) {
    log(cx, "paywall_result", json!({ "result": result.as_str() }));
}

fn log(cx: &mut Cx, name: &str, params: Value) {
    cx.plugin(NS).notify("log", json!({ "name": name, "params": params }));
}

/// The plugin itself: headless, it records each event it is sent.
#[derive(Default)]
pub struct Analytics {
    calls: Vec<Value>,
}

impl Analytics {
    pub fn new() -> Self {
        Self::default()
    }

    /// For tests: the events logged, oldest first (`{"name": ..., "params": {...}}`).
    pub fn calls(&self) -> &[Value] {
        &self.calls
    }
}

impl Plugin for Analytics {
    fn ns(&self) -> &'static str {
        NS
    }

    fn api(&self) -> u32 {
        API
    }

    /// The app works whole without it: a build with no Firebase config or a host without the native half.
    fn requires(&self) -> rustcanvas::Requires {
        rustcanvas::Requires { rustcanvas_api: 1, required: false }
    }

    fn fake(&mut self, call: &PluginCall, fx: &mut Fake) {
        if call.op == "log" {
            let v = call.value();
            self.calls.push(json!({ "name": v["name"], "params": v["params"] }));
        } else {
            fx.fail(call.token, &format!("unknown op '{}'", call.op));
        }
    }

    fn agent(&mut self, op: &str, _: &Value, _: &mut Fake) -> Value {
        if op == "calls" {
            return json!({ "ok": true, "calls": std::mem::take(&mut self.calls) });
        }
        json!({ "ok": false })
    }

    fn state(&self) -> Value {
        json!({ "calls": self.calls })
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

/// The call that a platform half receives: one event name and its parameters, only from the functions above.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_is_coarse_lowercase_and_unique() {
        let mut views: Vec<&str> = View::ALL.iter().map(|v| v.as_str()).collect();
        views.sort_unstable();
        views.dedup();
        assert_eq!(views.len(), View::ALL.len());
        assert!(views.iter().all(|w| w.chars().all(|c| c.is_ascii_lowercase() || c == '_')));
        let mut features: Vec<&str> = Feature::ALL.iter().map(|f| f.as_str()).collect();
        features.sort_unstable();
        features.dedup();
        assert_eq!(features.len(), Feature::ALL.len());
        assert!(features.iter().all(|w| w.chars().all(|c| c.is_ascii_lowercase() || c == '_')));
        let results: Vec<&str> = PayResult::ALL.iter().map(|r| r.as_str()).collect();
        assert_eq!(results, ["purchased", "restored", "redeemed", "pending", "cancelled", "failed"]);
    }

    #[test]
    fn a_pairing_mode_is_only_control_or_view() {
        assert_eq!(pairing_mode("control"), "control");
        assert_eq!(pairing_mode("view"), "view");
        assert_eq!(pairing_mode("someone's Mac name"), "view");
    }
}
