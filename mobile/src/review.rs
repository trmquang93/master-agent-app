//! Rating the app. The stores' own prompt is the only one shown (no stars of the app's own): asked rarely, after it has been of use
//! for a while, and only at a quiet moment (`Phone::maybe_ask_review`). The app's own plugin: ios/App/ReviewPlugin.swift and android
//! ReviewPlugin.kt. The stores do not say whether the prompt was shown.
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Plugin, PluginCall};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::any::Any;

pub const NS: &str = "review";
/// Questions answered from the phone before it is asked at all.
pub const ANSWERS: u32 = 10;
/// And so long after the first of them.
pub const AFTER_MS: u64 = 3 * 24 * 3600 * 1000;
/// Between two asks (Apple shows at most three a year).
pub const AGAIN_MS: u64 = 122 * 24 * 3600 * 1000;

/// What the app keeps to decide (store::State).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Record {
    pub answered: u32,
    /// when the first of them was answered, unix ms
    pub since: u64,
    /// when the store was last asked, unix ms; 0: never
    pub asked: u64,
}

impl Record {
    pub fn answered(&mut self, now: u64) {
        if self.since == 0 {
            self.since = now;
        }
        self.answered = self.answered.saturating_add(1);
    }

    pub fn due(&self, now: u64) -> bool {
        self.answered >= ANSWERS && now.saturating_sub(self.since) >= AFTER_MS && (self.asked == 0 || now.saturating_sub(self.asked) >= AGAIN_MS)
    }
}

pub fn ask(cx: &mut Cx) {
    cx.plugin(NS).notify("ask", json!({}));
}

/// Headless, the calls are kept (`plugin review calls` hands them out, once).
#[derive(Default)]
pub struct Review {
    calls: Vec<String>,
}

impl Plugin for Review {
    fn ns(&self) -> &'static str {
        NS
    }
    fn fake(&mut self, call: &PluginCall, _: &mut Fake) {
        self.calls.push(call.op.clone());
    }
    fn agent(&mut self, op: &str, _: &Value, _: &mut Fake) -> Value {
        if op == "calls" {
            return json!({ "ok": true, "calls": std::mem::take(&mut self.calls) });
        }
        json!({ "ok": false })
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_asked_after_use_over_days_and_then_not_again_for_months() {
        let day = 24 * 3600 * 1000;
        let start = 1_000 * day;
        let mut r = Record::default();
        for _ in 0..ANSWERS - 1 {
            r.answered(start);
        }
        assert!(!r.due(start + 10 * day), "too few answers");
        r.answered(start + day);
        assert!(!r.due(start + 2 * day), "the first answer is too new");
        assert!(r.due(start + 3 * day));
        r.asked = start + 3 * day;
        assert!(!r.due(start + 100 * day), "asked not long ago");
        assert!(r.due(start + 3 * day + AGAIN_MS));
    }
}
