//! Pairing and what comes with it: waiting, paired, why not, the notification consent, a Mac too old, one Mac's page.
use super::*;
use crate::native::worded;
use crate::{Fail, Net};

fn bottom(p: &P) -> f32 {
    p.ui.viewport.h - p.ui.insets.bottom
}

fn headline(p: &mut P, y: f32, title: &str, text: &str) -> f32 {
    let w = p.ui.viewport.w;
    let c = p.c;
    let th = p.para(title, 24.0, y, w - 48.0, 22.0, true, c.fg, 3, C);
    let h = p.para(text, 36.0, y + th + 8.0, w - 72.0, 15.0, false, c.dim, 8, C);
    th + 8.0 + h
}

fn close(p: &mut P) {
    let c = p.c;
    let top = p.ui.insets.top;
    let x = lead(p, 14.0);
    p.ic("x", x, top + 14.0, 24.0, c.fg);
    p.hit(x - 10.0, top + 4.0, 44.0, 44.0, "Close", Action::Back);
}

pub fn pairing(p: &mut P, anywhere: bool) {
    let c = p.c;
    let top = p.ui.insets.top;
    close(p);
    hero(p, top + 130.0, "wifi", c.cyan, mix(c.accent, c.surface, 0.12), mix(c.accent, c.line, 0.5));
    headline(p, top + 236.0, "Pairing…", &if anywhere { "Reaching your Mac.".into() } else { worded("Reaching your Mac. The phone and the Mac need to be on the same network.") });
}

pub fn paired(app: &Phone, p: &mut P, mac_id: &str) {
    let c = p.c;
    let top = p.ui.insets.top;
    let w = p.ui.viewport.w;
    let Some(mac) = app.mac(mac_id) else { return };
    hero(p, top + 40.0, "check", c.idle, mix(c.idle, c.surface, 0.09), mix(c.idle, c.line, 0.5));
    let h = headline(p, top + 142.0, &format!("{} is paired", mac.saved.name), "New masters on this Mac show up by themselves.");
    let area_top = top + 160.0 + h;
    let button_y = bottom(p) - 68.0;
    let body = |p: &mut P, mut y: f32| -> f32 {
        let start = y;
        let n = mac.saved.masters.len();
        if n > 0 {
            p.lane("Masters", &n.to_string(), 16.0, y, w - 32.0, false);
            y += 23.0;
            y += home::master_rows(p, 16.0, y, w - 32.0, mac) + 14.0;
        }
        p.boxed(16.0, y, w - 32.0, 62.0, 14.0, c.surface, c.line);
        p.ic("shield", 32.0, y + 20.0, 22.0, c.idle);
        let can = mac.saved.mode == "control";
        p.t(&worded(if can { "This phone can control" } else { "This phone can only view" }), 66.0, y + 11.0, w - 100.0, 15.0, true, c.fg, L);
        p.t("Set on the Mac when it showed the code", 66.0, y + 33.0, w - 100.0, 13.0, false, c.dim, L);
        y += 62.0;
        y - start
    };
    let content = body(&mut P { ui: p.ui, c, draw: false }, 0.0);
    let area = Rect::new(0.0, area_top, w, button_y - area_top - 8.0);
    p.ui.scroll_area("paired", area, content, |ui, rect| {
        body(&mut P { ui, c, draw: true }, rect.y);
    });
    p.button("Open", 16.0, button_y, w - 32.0, 52.0, true, Action::OpenPaired(mac.saved.id.clone()));
}

pub fn fail(p: &mut P, why: Fail, android: bool) {
    let c = p.c;
    let top = p.ui.insets.top;
    let w = p.ui.viewport.w;
    close(p);
    let (title, text) = match why {
        Fail::Code => ("This code no longer works", "A code works once and for 2 minutes. This one was used or ran out. Nothing was paired."),
        Fail::NotOurs => ("Not a pairing code", "This QR code is not from master-agent. Nothing was paired."),
        Fail::Newer => ("Update this app", "The code is from a newer master-agent than this app knows. Nothing was paired."),
        Fail::Unreachable => ("Your Mac did not answer", "Check that the phone and the Mac are on the same network, and that the Mac is awake. Nothing was paired."),
        Fail::OtherRelay => ("This app can't use that Mac's relay", "Connect the phone to the same Wi-Fi as the Mac, then scan a new code. Nothing was paired."),
        Fail::NotLocal => ("Not on your network", "Connect the phone and the Mac to the same Wi-Fi, then scan a new code. Nothing was paired."),
        Fail::Camera if android => ("The camera is off", "Allow the camera for Master Agent in the phone's Settings, then scan again."),
        Fail::Camera => ("The camera is off", "Allow the camera for Master Agent in the iPhone's Settings, then scan again."),
    };
    hero(p, top + 130.0, "qr", c.bad_t, mix(c.bad, c.surface, 0.08), mix(c.bad, c.line, 0.4));
    let h = headline(p, top + 236.0, title, &worded(text));
    if why != Fail::Camera {
        let y = top + 256.0 + h;
        p.boxed(16.0, y, w - 32.0, 70.0, 14.0, c.surface, c.line);
        p.t("Get a new one on the Mac", 30.0, y + 11.0, w - 60.0, 14.0, true, c.fg, L);
        p.t("Press Ctrl-] then m, s", 30.0, y + 36.0, w - 60.0, 14.0, false, c.dim, L);
    }
    let by = bottom(p) - 68.0;
    p.button("Scan again", 16.0, by, w - 32.0, 52.0, true, Action::Pair);
}

pub fn consent(p: &mut P) {
    let c = p.c;
    let top = p.ui.insets.top;
    let w = p.ui.viewport.w;
    hero(p, top + 40.0, "bell", c.alert_t, mix(c.alert, c.surface, 0.09), mix(c.alert, c.line, 0.4));
    let h = headline(p, top + 142.0, "Know when you are needed", &worded("To reach a locked phone, your Mac sends a sealed note through our relay."));
    let y = top + 162.0 + h;
    p.boxed(16.0, y, w - 32.0, 212.0, 14.0, c.surface, c.line);
    for (i, (ic, a, b)) in [("lock", "The relay cannot read it", "Only this phone has the key"), ("layers", "The relay keeps nothing", "It passes the note on and forgets it"), ("bell", "Without it", "You only hear while the app is open")].iter().enumerate() {
        let ry = y + 6.0 + i as f32 * 67.0;
        if i > 0 {
            p.fill(64.0, ry, w - 94.0, 1.0, 0.0, c.line);
        }
        p.ic(ic, 32.0, ry + 21.0, 22.0, c.dim);
        p.t(a, 66.0, ry + 14.0, w - 100.0, 15.0, true, c.fg, L);
        p.t(&worded(b), 66.0, ry + 36.0, w - 100.0, 13.0, false, c.dim, L);
    }
    let by = bottom(p) - 130.0;
    p.button("Turn on notifications", 16.0, by, w - 32.0, 52.0, true, Action::Consent(true));
    p.button("Not now", 16.0, by + 62.0, w - 32.0, 52.0, false, Action::Consent(false));
}

pub fn update(app: &Phone, p: &mut P, mac_id: &str) {
    let c = p.c;
    let top = p.ui.insets.top;
    let w = p.ui.viewport.w;
    let name = app.mac(mac_id).map(|m| m.saved.name.clone()).unwrap_or_default();
    let x = lead(p, 8.0);
    p.ic("left", x, top + 14.0, 24.0, c.fg);
    p.hit(x - 8.0, top, 44.0, 52.0, "Back", Action::Back);
    hero(p, top + 130.0, "mac", c.busy_t, mix(c.busy, c.surface, 0.08), mix(c.busy, c.line, 0.4));
    let h = headline(p, top + 236.0, &format!("Update {name}"), "master-agent on this Mac is too old for this app. You can still read; answering is off until it is updated.");
    let y = top + 256.0 + h;
    p.boxed(16.0, y, w - 32.0, 70.0, 14.0, c.surface, c.line);
    p.t("On the Mac", 30.0, y + 11.0, w - 60.0, 14.0, true, c.fg, L);
    p.t("Press Ctrl-] then u, or run master-agent update", 30.0, y + 36.0, w - 60.0, 14.0, false, c.dim, L);
    let by = bottom(p) - 130.0;
    p.button("Check again", 16.0, by, w - 32.0, 52.0, true, Action::Retry(mac_id.to_string()));
    p.button("Open read-only", 16.0, by + 62.0, w - 32.0, 52.0, false, Action::ReadOnly(mac_id.to_string()));
}

/// One Mac: its state, what this phone may do there, and how to leave it.
pub fn mac(app: &Phone, p: &mut P, mac_id: &str, back: bool) {
    let c = p.c;
    let w = p.ui.viewport.w;
    let r = Rect::new(0.0, p.ui.insets.top, w, p.ui.viewport.h - p.ui.insets.top);
    let Some(mac) = app.mac(mac_id) else { return };
    let (net, _) = home::net_text(app, mac);
    nav(p, r, &mac.saved.name, &net, c.dim, back, 0.0);
    let mut y = r.y + 70.0;
    if mac.net != Net::Online {
        y += master::offline(p, 16.0, y, w - 32.0, mac) + 16.0;
    }
    if mac.can_unlock() {
        y += home::unlock_button(p, 16.0, y, w - 32.0, mac) + 6.0;
    }
    let can = mac.saved.mode == "control";
    let version = if mac.version.is_empty() { "—".to_string() } else { mac.version.clone() };
    let other = app.other_relay(mac);
    if other {
        y += p.para(crate::OTHER_RELAY, 20.0, y, w - 40.0, 13.0, false, c.busy_t, 2, L) + 10.0;
    }
    let anywhere = if mac.saved.outdated {
        "Update master-agent on your Mac"
    } else if mac.saved.remote.as_ref().is_some_and(|r| !app.ours(Some(&r.url))) {
        "Not with this app"
    } else if mac.saved.remote.is_none() {
        "Off on this Mac"
    } else if mac.pass_needed {
        "Needs Remote Access"
    } else {
        "On"
    };
    let mut rows = vec![("This device", if can { "Control" } else { "View only" }.to_string()), ("master-agent", version), ("Masters", mac.saved.masters.len().to_string()), ("Notifications", if app.ours(mac.saved.relay.as_deref()) || mac.sample { "Available" } else if mac.saved.relay.is_some() { "Not with this app" } else { "Not set up on this Mac" }.to_string())];
    if !mac.sample {
        rows.push(("From anywhere", anywhere.to_string()));
    }
    p.boxed(16.0, y, w - 32.0, rows.len() as f32 * 48.0, 14.0, c.surface, c.line);
    for (i, (a, b)) in rows.iter().enumerate() {
        if i > 0 {
            p.fill(30.0, y, w - 60.0, 1.0, 0.0, c.line);
        }
        p.t(&if *a == "This device" { worded("This phone") } else { a.to_string() }, 30.0, y + 14.0, w * 0.45, 15.0, false, c.fg, L);
        p.t(b, w * 0.45, y + 15.0, w * 0.55 - 30.0, 13.0, false, c.dim, R);
        y += 48.0;
    }
    y += 24.0;
    if can {
        p.button("Drop to view only", 16.0, y, w - 32.0, 52.0, false, Action::ViewOnly(mac_id.to_string()));
        y += 62.0;
    }
    if mac.saved.password {
        p.button("Forget the Mac password", 16.0, y, w - 32.0, 52.0, false, Action::ForgetPassword(mac_id.to_string()));
        y += 62.0;
    }
    p.button("Forget this Mac", 16.0, y, w - 32.0, 52.0, false, Action::Forget(mac_id.to_string()));
    y += 62.0;
    p.para(&worded("Lost this phone? Revoke it on the Mac: Ctrl-] then m, d."), 24.0, y + 6.0, w - 48.0, 13.0, false, c.faint, 3, C);
}
