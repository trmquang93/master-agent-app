//! `secretinput`: the sheet where a password or code is typed for the Mac. The app's own plugin: Swift half in
//! ios/App/SecretPlugin.swift, which holds the value and seals it to the Mac's one-time key; Rust never sees it.
use crate::native::native;
use crate::wire::B64;
use base64::Engine as _;
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Plugin, PluginCall, PluginEvent};
use serde_json::{json, Value};
use std::any::Any;

pub const NS: &str = "secretinput";

/// Shows the sheet for one request: the Mac's words about it, its one-time key and this pairing's key.
pub fn show(cx: &mut Cx, args: Value) {
    cx.plugin(NS).call("show", args);
}

pub fn close(cx: &mut Cx) {
    cx.plugin(NS).call("close", json!({}));
}

/// What the person did with the sheet: the request's id and what to tell the Mac.
pub fn parse(ev: &PluginEvent) -> Option<(String, Value)> {
    if ev.ns != NS || ev.name != "answer" {
        return None;
    }
    let v = ev.value();
    let id = v["id"].as_str()?.to_string();
    let said = if v["block"] == true {
        json!({ "block": true })
    } else if v["cancel"] == true {
        json!({ "cancel": true })
    } else {
        json!({ "epk": v["epk"].as_str()?, "sealed": v["sealed"].as_str()? })
    };
    Some((id, said))
}

/// What Swift does, for the headless app and the tests: (one-time public key, sealed value), both base64. The key is made of the
/// X25519 secret of two one-time keys and the pairing's key; the value is padded so that its length does not show.
pub fn seal(hub_key: &[u8], device_key: &[u8], id: &str, value: &str) -> Option<(String, String)> {
    seal_as("secret", hub_key, device_key, id, value)
}

/// The same for the answers of a whole form (`{"values":[...]}`), under the forms' own key label.
pub fn seal_form(hub_key: &[u8], device_key: &[u8], id: &str, answers: &str) -> Option<(String, String)> {
    seal_as("form", hub_key, device_key, id, answers)
}

fn seal_as(label: &str, hub_key: &[u8], device_key: &[u8], id: &str, value: &str) -> Option<(String, String)> {
    let mine = native().random(32);
    let shared = native().x25519(mine.clone(), hub_key.to_vec())?;
    let key = native().hkdf(shared, device_key.to_vec(), format!("ma-hub/1 {label} {id}"));
    let mut plain = [&u16::try_from(value.len()).ok()?.to_be_bytes()[..], value.as_bytes()].concat();
    plain.resize(plain.len().div_ceil(256) * 256, 0);
    let sealed = native().seal(key, vec![0; 12], plain);
    Some((B64.encode(native().x25519_public(mine)), B64.encode(sealed)))
}

/// Headless, the sheet waits for `plugin secretinput type {"value":"..."}` (a form: `{"values":[...]}`), `cancel` or `block`; `peek` tells what it shows.
#[derive(Default)]
pub struct SecretInput {
    shown: Option<Value>,
}

impl Plugin for SecretInput {
    fn ns(&self) -> &'static str {
        NS
    }
    /// The pairing's key goes to the sheet with each request: it is not for `describe()` or the host log.
    fn redact(&self, _name: &str, json: &Value) -> Value {
        let mut shown = json.clone();
        if let Some(o) = shown.as_object_mut() {
            o.remove("device_key");
        }
        shown
    }
    fn fake(&mut self, call: &PluginCall, _: &mut Fake) {
        match call.op.as_str() {
            "show" => self.shown = Some(call.value()),
            _ => self.shown = None,
        }
    }
    fn agent(&mut self, op: &str, args: &Value, fx: &mut Fake) -> Value {
        let Some(shown) = self.shown.clone() else { return json!({ "shown": null }) };
        let key = |k: &str| B64.decode(shown[k].as_str().unwrap_or("")).unwrap_or_default();
        let id = shown["id"].as_str().unwrap_or("").to_string();
        let said = match op {
            "type" => match match args["values"].is_array() {
                true => seal_form(&key("key"), &key("device_key"), &id, &json!({ "values": args["values"] }).to_string()),
                false => seal(&key("key"), &key("device_key"), &id, args["value"].as_str().unwrap_or("")),
            } {
                Some((epk, sealed)) => json!({ "id": id, "epk": epk, "sealed": sealed }),
                None => return json!({ "error": "cannot seal" }),
            },
            "cancel" => json!({ "id": id, "cancel": true }),
            "block" => json!({ "id": id, "block": true }),
            // an answer that does not open on the Mac
            "garble" => json!({ "id": id, "epk": B64.encode([0; 32]), "sealed": B64.encode([0; 272]) }),
            _ => {
                let mut seen = shown;
                if let Some(o) = seen.as_object_mut() {
                    o.remove("device_key");
                }
                return json!({ "shown": seen });
            }
        };
        self.shown = None;
        fx.emit("answer", said);
        json!({ "ok": true })
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
