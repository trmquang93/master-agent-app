//! `notes`: the delivered notifications that are over are removed. The app says what still waits; the Swift half
//! (ios/App/NotesPlugin.swift, ios/Shared) finds them. It also says what is on screen, whose notifications show no banner.
//! The app's own plugin.
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Plugin, PluginCall};
use serde_json::{json, Value};
use std::any::Any;

pub const NS: &str = "notes";

/// Each rule is `{"mac", "keep": ["master:pane:ask"]}`: a notification of that Mac goes unless `keep` names it.
pub fn tidy(cx: &mut Cx, rules: &[Value]) {
    cx.plugin(NS).notify("tidy", json!({ "rules": rules }));
}

/// What is being read: `{"question": "mac:master:pane", "chat": "mac:master:pane", "secret": "id"}`, null where nothing is.
pub fn front(cx: &mut Cx, front: &Value) {
    cx.plugin(NS).notify("front", front.clone());
}

/// Headless, the calls are kept: `plugin notes calls` hands them out, once; `plugin notes front` says the last `front`.
#[derive(Default)]
pub struct Notes {
    calls: Vec<Value>,
    front: Value,
}

impl Plugin for Notes {
    fn ns(&self) -> &'static str {
        NS
    }
    fn fake(&mut self, call: &PluginCall, _: &mut Fake) {
        let args = serde_json::from_str(&call.json).unwrap_or_default();
        match call.op.as_str() {
            "tidy" => self.calls.push(args),
            "front" => self.front = args,
            _ => {}
        }
    }
    fn agent(&mut self, op: &str, _: &Value, _: &mut Fake) -> Value {
        if op == "front" {
            return json!({ "ok": true, "front": self.front });
        }
        json!({ "ok": true, "calls": std::mem::take(&mut self.calls) })
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
