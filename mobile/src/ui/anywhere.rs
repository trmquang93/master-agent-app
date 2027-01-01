//! Remote access on screen: the offer under a Mac that is out of reach, the settings section and the subscription sheet.
use super::*;
use crate::native::native;
use crate::remote::Plan;
use crate::{Mac, Net};

/// "24 Jan", in the phone's time zone.
pub(crate) fn day(ms: u64) -> String {
    let days = ((ms / 1000) as i64 + i64::from(native().utc_offset())).div_euclid(86_400);
    // civil date from days since 1970-01-01 (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let name = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(m - 1) as usize];
    format!("{d} {name}")
}

/// A price the store has not given yet reads as `…`.
fn shown(price: &str) -> String {
    if price.is_empty() { "…".into() } else { price.into() }
}

/// " · $0.99 a month" or " · $9.99 a year" for the plan that is running, " · from $0.99 a month" while none is,
/// or nothing while the store has not said.
fn price_line(app: &Phone) -> String {
    let sub = &app.sub;
    if sub.active {
        let (price, unit) = if sub.plan == Plan::Yearly { (&sub.yearly, "a year") } else { (&sub.price, "a month") };
        if price.is_empty() {
            return String::new();
        }
        format!(" · {price} {unit}")
    } else if sub.price.is_empty() {
        String::new()
    } else if sub.yearly.is_empty() {
        format!(" · {} a month", sub.price)
    } else {
        format!(" · from {} a month", sub.price)
    }
}

/// Whether this Mac is out of reach for want of the subscription.
pub(crate) fn offered(mac: &Mac) -> bool {
    mac.pass_needed && mac.net != Net::Online
}

/// The offer under the name of a Mac that is out of reach; its height.
pub(crate) fn card(app: &Phone, p: &mut P, x: f32, y: f32, w: f32) -> f32 {
    let c = p.c;
    p.boxed(x, y, w, 62.0, 14.0, c.surface, c.line);
    p.t("Reach this Mac from anywhere", x + 14.0, y + 11.0, w - 80.0, 15.0, true, c.fg, L);
    p.t(&format!("Remote Access{}", price_line(app)), x + 14.0, y + 34.0, w - 80.0, 13.0, false, c.dim, L);
    p.t("Get ›", x + w - 66.0, y + 21.0, 52.0, 15.0, true, c.cyan, R);
    p.hit(x, y, w, 62.0, "Get remote access", Action::Subscribe);
    62.0
}

/// The "Remote access" section of the settings; returns where it ends.
pub(crate) fn settings(app: &Phone, p: &mut P, x: f32, mut y: f32, w: f32) -> f32 {
    let c = p.c;
    p.lane("Remote access", "", x, y, w, false);
    y += 23.0;
    if app.relay.is_none() {
        y += p.para("This build has no relay: use the same Wi-Fi or Tailscale.", x + 4.0, y, w - 8.0, 13.0, false, c.faint, 3, L);
        return y + 18.0;
    }
    if app.android {
        // the subscription is the App Store's: nothing is sold here
        y += p.para("On this phone: the same Wi-Fi or Tailscale. Your own relay needs an app built from source with its address. The subscription for reaching a Mac from any network is not sold in the Android app.", x + 4.0, y, w - 8.0, 13.0, false, c.faint, 5, L);
        return y + 18.0;
    }
    let sub = &app.sub;
    let mut rows: Vec<(&str, Action)> = Vec::new();
    if sub.active {
        rows.push(("Manage subscription", Action::ManageSubscription));
    }
    rows.push(("Restore purchases", Action::Restore));
    rows.push(("Redeem code", Action::Redeem));
    p.boxed(x, y, w, 60.0 + rows.len() as f32 * 48.0, 14.0, c.surface, c.line);
    let (title, line) = if sub.active {
        let end = if sub.until == 0 { String::new() } else { format!("{} {}", if sub.renews { "Renews" } else { "Ends" }, day(sub.until)) };
        ("Subscribed", format!("{end}{}", price_line(app)))
    } else {
        ("Not subscribed", format!("{}{}", if sub.trial { "7 days free" } else { "Remote Access" }, price_line(app)))
    };
    p.t(title, x + 14.0, y + 10.0, w - 110.0, 15.0, false, c.fg, L);
    p.t(line.trim_start_matches(" · "), x + 14.0, y + 33.0, w - 110.0, 13.0, false, c.dim, L);
    if sub.active {
        p.dot(x + w - 76.0, y + 25.0, 9.0, c.idle);
        p.t("Active", x + w - 62.0, y + 21.0, 48.0, 15.0, false, c.idle, L);
    } else {
        p.t("Get ›", x + w - 66.0, y + 21.0, 52.0, 15.0, true, c.cyan, R);
        p.hit(x, y, w, 60.0, "Get remote access", Action::Subscribe);
    }
    y += 60.0;
    for (label, act) in rows {
        p.fill(x + 14.0, y, w - 28.0, 1.0, 0.0, c.line);
        p.t(label, x + 14.0, y + 14.0, w - 60.0, 15.0, false, c.fg, L);
        p.ic("right", x + w - 28.0, y + 16.0, 16.0, c.faint);
        p.hit(x, y, w, 48.0, label, act);
        y += 48.0;
    }
    y += 8.0;
    y += p.para("Same Wi-Fi and Tailscale work without a subscription.", x + 4.0, y, w - 8.0, 13.0, false, c.faint, 2, L);
    let old: Vec<&str> = app.macs.iter().filter(|m| !m.sample && m.saved.outdated).map(|m| m.saved.name.as_str()).collect();
    if !old.is_empty() {
        y += 6.0;
        y += p.para(&format!("Update master-agent on {} to reach it from anywhere.", old.join(", ")), x + 4.0, y, w - 8.0, 13.0, false, c.busy_t, 3, L);
    }
    y + 18.0
}

/// The subscription sheet: what it is, both plans with their price and period, how to stop, the two documents
/// (App Store guideline 3.1.2).
pub(crate) fn sheet(app: &Phone, p: &mut P, left: f32, width: f32) {
    let c = p.c;
    let sub = &app.sub;
    let plan = app.plan;
    let bottom = p.ui.insets.bottom;
    let inner = width - 48.0;
    let pitch = "Cellular or any Wi-Fi. Nothing to set up. End to end encrypted: our relay cannot read it.";
    let price = shown(&sub.price);
    let yearly = shown(&sub.yearly);
    let renews = match plan {
        Plan::Monthly if sub.trial => format!("7 days free, then {price} a month. Renews every month until cancelled. Cancel any time in the App Store."),
        Plan::Monthly => format!("Renews every month at {price} until cancelled. Cancel any time in the App Store."),
        Plan::Yearly if sub.trial => format!("7 days free, then {yearly} a year. Renews every year until cancelled. Cancel any time in the App Store."),
        Plan::Yearly => format!("Renews every year at {yearly} until cancelled. Cancel any time in the App Store."),
    };
    let free = "Free without it: same Wi-Fi and Tailscale.";
    let lines = |s: &str, size: f32| wrap(s, inner, size, false).len() as f32;
    let pitch_h = lines(pitch, 15.0) * 21.0;
    let terms_h = (lines(&renews, 12.5) + lines(free, 12.5)) * 17.5;
    let plans_h = 150.0;
    let h = 24.0 + 38.0 + pitch_h + 16.0 + plans_h + 16.0 + 52.0 + 4.0 + 44.0 + 4.0 + terms_h + 6.0 + 40.0 + bottom;
    let mut y = super::sheet(p, left, width, h);
    y += 24.0;
    p.t("Your Mac, from anywhere", left + 24.0, y, inner, 22.0, true, c.fg, L);
    y += 38.0;
    y += p.para(pitch, left + 24.0, y, inner, 15.0, false, c.dim, 5, L) + 16.0;
    let note = if sub.trial { "All your Macs · 7 days free" } else { "All your Macs · iPhone and iPad" };
    let cards = [
        (Plan::Monthly, "Monthly", "/month", price.as_str(), note),
        (Plan::Yearly, "Yearly", "/year", yearly.as_str(), note),
    ];
    for (i, (which, name, unit, price, note)) in cards.into_iter().enumerate() {
        let top = y + i as f32 * 80.0;
        let on = plan == which;
        p.boxed(left + 24.0, top, inner, 70.0, 14.0, c.bg, if on { c.cyan } else { c.line });
        if on {
            p.ic("check", left + 36.0, top + 15.0, 18.0, c.cyan);
        } else {
            p.dot(left + 36.0, top + 15.0, 18.0, c.line2);
            p.dot(left + 38.0, top + 17.0, 14.0, c.bg);
        }
        p.t(name, left + 64.0, top + 13.0, inner - 170.0, 16.0, true, c.fg, L);
        p.t(&format!("{price} {unit}"), left + 24.0 + inner - 134.0, top + 13.0, 120.0, 16.0, true, c.fg, R);
        p.t(note, left + 64.0, top + 41.0, inner - 78.0, 13.0, false, c.dim, L);
        p.hit(left + 24.0, top, inner, 70.0, &format!("Choose {name}"), Action::PickPlan(which));
    }
    y += plans_h + 16.0;
    let cta = if sub.trial { "Try 7 days free" } else { "Subscribe" };
    p.button(cta, left + 24.0, y, inner, 52.0, true, Action::Buy);
    y += 52.0 + 4.0;
    p.t("Restore purchases", left + 24.0, y + 12.0, inner, 15.0, true, c.cyan, C);
    p.hit(left + 24.0, y, inner, 44.0, "Restore purchases", Action::Restore);
    y += 44.0 + 4.0;
    y += p.para(&renews, left + 24.0, y, inner, 12.5, false, c.faint, 4, C);
    y += p.para(free, left + 24.0, y, inner, 12.5, false, c.faint, 3, C) + 6.0;
    for (i, (label, act)) in [("Terms of Use", Action::Terms), ("Privacy Policy", Action::Privacy)].into_iter().enumerate() {
        let x = left + 24.0 + inner / 2.0 * i as f32;
        p.t(label, x, y, inner / 2.0, 13.0, false, c.cyan, C);
        p.hit(x, y - 12.0, inner / 2.0, 40.0, label, act);
    }
}
