//! `remote`: what remote access needs from the phone. The App Store's subscription (StoreKit 2) or Google Play's (Play Billing) and the news
//! that the phone changed networks. The app's own plugin: Swift half in ios/App/RemotePlugin.swift, Kotlin half in
//! android/app/src/main/kotlin/com/quangtran/masteragent/RemotePlugin.kt.
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Plugin, PluginCall, PluginEvent};
use serde_json::{json, Value};
use std::any::Any;

pub const NS: &str = "remote";

/// The two plans of the subscription, sold in one App Store subscription group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Plan {
    #[default]
    Monthly,
    Yearly,
}

impl Plan {
    /// As the store plugin names it.
    pub fn id(self) -> &'static str {
        match self {
            Plan::Monthly => "monthly",
            Plan::Yearly => "yearly",
        }
    }
}

/// The subscription, as the App Store says it. Empty until it has answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subscription {
    /// the monthly plan's price in the store's currency and words, e.g. `$0.99`; empty: the store did not say
    pub price: String,
    /// the yearly plan's price, e.g. `$9.99`; empty: the store did not say
    pub yearly: String,
    /// this Apple ID or Google account may still have the free week (both plans offer it)
    pub trial: bool,
    pub active: bool,
    /// when the period ends, unix ms
    pub until: u64,
    pub renews: bool,
    /// the plan that is running (monthly while none is)
    pub plan: Plan,
    /// the signed transaction of the running period, what the relay is shown for a pass (App Store); empty on Android
    pub jws: String,
    /// the purchase token of the running period, what the relay is shown for a pass (Google Play); empty on iPhone
    pub token: String,
    /// the product id of the running period on Google Play, e.g. `remote.monthly`; empty on iPhone
    pub product: String,
}

impl Subscription {
    /// Whether the store gave the relay something to check a pass with.
    pub fn has_proof(&self) -> bool {
        !self.jws.is_empty() || !self.token.is_empty()
    }
}

pub enum Event {
    State(Subscription),
    /// in words
    Failed(String),
    /// the store's sheet ended without a subscription: `pending` (waiting for approval) or `cancelled`
    Outcome(String),
    /// the phone changed networks
    Path,
}

/// Asks what is for sale and what this Apple ID has; answered by `state`.
pub fn status(cx: &mut Cx) {
    cx.plugin(NS).notify("status", json!({}));
}
pub fn buy(cx: &mut Cx, plan: Plan) {
    cx.plugin(NS).notify("buy", json!({ "plan": plan.id() }));
}
/// The store's own "restore purchases": it may ask for the Apple ID.
pub fn restore(cx: &mut Cx) {
    cx.plugin(NS).notify("restore", json!({}));
}
/// The App Store's sheet for an offer code; a redeemed subscription comes back as `state`.
pub fn redeem(cx: &mut Cx) {
    cx.plugin(NS).notify("redeem", json!({}));
}
/// The App Store's sheet of subscriptions.
pub fn manage(cx: &mut Cx) {
    cx.plugin(NS).notify("manage", json!({}));
}

pub fn parse(ev: &PluginEvent) -> Option<Event> {
    if ev.ns != NS {
        return None;
    }
    let v: Value = ev.value();
    let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let flag = |k: &str| v[k].as_bool().unwrap_or(false);
    Some(match ev.name.as_str() {
        "state" => Event::State(Subscription {
            price: text("price"),
            yearly: text("yearly"),
            trial: flag("trial"),
            active: flag("active"),
            until: v["until"].as_u64().unwrap_or(0),
            renews: flag("renews"),
            plan: if text("plan") == "yearly" { Plan::Yearly } else { Plan::Monthly },
            jws: text("jws"),
            token: text("token"),
            product: text("product"),
        }),
        "failed" => Event::Failed(text("why")),
        "outcome" => Event::Outcome(text("result")),
        "path" => Event::Path,
        _ => return None,
    })
}

/// Headless, the calls are kept (`plugin remote calls` hands them out, once) and a test says what the store answers:
/// `plugin remote state {…}`.
#[derive(Default)]
pub struct Remote {
    calls: Vec<String>,
}

impl Plugin for Remote {
    fn ns(&self) -> &'static str {
        NS
    }
    fn fake(&mut self, call: &PluginCall, _: &mut Fake) {
        // the plan chosen is what a yearly buy sends; the monthly one stays plain "buy"
        let yearly = call.op == "buy" && call.value()["plan"] == "yearly";
        self.calls.push(if yearly { "buy:yearly".into() } else { call.op.clone() });
    }
    fn agent(&mut self, op: &str, args: &Value, fx: &mut Fake) -> Value {
        if op == "calls" {
            return json!({ "ok": true, "calls": std::mem::take(&mut self.calls) });
        }
        fx.emit(op, args.clone());
        json!({ "ok": true })
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
