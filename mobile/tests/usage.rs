//! The ring in a master's bar and the sheet behind it: whose numbers they are, and what is said when there are none.
mod common;
use common::{start, start_sized, App};
use ma_mobile::{Action, Net, Sheet};

fn master(name: &str, w: &str) -> App {
    let mut app = start(name);
    app.tap("sample");
    app.act(Action::OpenMaster("sample-mbp".into(), w.into()));
    app.until("the ring has its number", |a| a.rt.app.usage.get(&("sample-mbp".into(), w.into())).is_some_and(|u| !u.loading));
    app
}

#[test]
fn the_ring_shows_the_current_session_and_opens_every_limit() {
    let mut app = master("usage-shop", "shop");
    let seen = app.see();
    assert!(seen.contains("Usage: 86% of the current session used"), "{seen}");
    app.tap("usage:sample-mbp/shop");
    let seen = app.see();
    for words in ["alex@example.com", "Pro plan", "Used by shop-app", "Current session", "86% used", "Weekly limits", "All models", "14% used", "Resets", "Read just now"] {
        assert!(seen.contains(words), "no {words:?} in {seen}");
    }
    app.tap("refresh-usage");
    app.tap("close");
    assert!(app.rt.app.sheet.is_none());
}

#[test]
fn each_master_shows_its_own_account_and_the_chat_has_the_ring_too() {
    let mut app = master("usage-docs", "docs");
    app.tap("usage:sample-mbp/docs");
    let seen = app.see();
    assert!(seen.contains("team@example.com") && seen.contains("23% used") && seen.contains("Opus") && !seen.contains("alex@"), "{seen}");
    app.tap("close");
    app.act(Action::OpenChat(ma_mobile::Key::new("sample-mbp", "docs", 2)));
    assert!(app.see().contains("Usage: 23% of the current session used"), "{}", app.see());
}

#[test]
fn an_account_without_limits_shows_no_number_and_says_why() {
    let mut app = master("usage-none", "levels");
    assert!(app.see().contains("Usage: not available"), "{}", app.see());
    app.tap("usage:sample-mbp/levels");
    let seen = app.see();
    assert!(seen.contains("no plan limits") && !seen.contains("% used"), "{seen}");
}

/// An account claude reports no 5-hour limit for (a verified Ultra one): the weekly limits are all there is.
fn without_session(app: &mut App, w: &str, keep: &[&str]) {
    let report = app.rt.app.usage.get_mut(&("sample-mbp".into(), w.into())).and_then(|u| u.report.as_mut()).expect("a report");
    report.limits.retain(|l| keep.contains(&l.kind.as_str()));
    app.settle();
}

#[test]
fn an_account_with_no_five_hour_limit_shows_the_week_and_says_it_is_the_week() {
    let mut app = master("usage-week", "docs");
    without_session(&mut app, "docs", &["weekly_all", "weekly_scoped"]);
    let seen = app.see();
    assert!(seen.contains("Usage: 41% of the weekly limit used, no 5-hour limit reported") && !seen.contains("current session"), "{seen}");
    assert!(seen.contains("wk"), "the ring itself says which limit its number is: {seen}");
    app.tap("usage:sample-mbp/docs");
    let seen = app.see();
    for words in ["5-hour limit", "None reported", "claude reports none for this account. The ring shows", "the week, all models.", "Weekly limits", "41% used"] {
        assert!(seen.contains(words), "no {words:?} in {seen}");
    }
    assert!(!seen.contains("Current session"), "{seen}");
}

#[test]
fn a_masters_card_names_the_week_when_its_number_is_the_weeks() {
    let mut app = master("usage-week-card", "shop");
    without_session(&mut app, "shop", &["weekly_all"]);
    app.tap("back");
    let seen = app.see();
    assert!(seen.contains("14% week") && !seen.contains("14% used"), "{seen}");
}

#[test]
fn one_models_week_is_never_shown_as_the_accounts() {
    let mut app = master("usage-scoped", "docs");
    without_session(&mut app, "docs", &["weekly_scoped"]);
    assert!(app.see().contains("Usage: not available"), "{}", app.see());
    app.tap("usage:sample-mbp/docs");
    let seen = app.see();
    assert!(seen.contains("None reported") && !seen.contains("The ring shows"), "{seen}");
}

#[test]
fn a_mac_that_stopped_answering_leaves_numbers_marked_as_old() {
    let mut app = master("usage-offline", "shop");
    app.rt.app.macs.iter_mut().for_each(|m| m.net = Net::Offline);
    app.settle();
    assert!(app.see().contains("may be out of date"), "{}", app.see());
    app.tap("usage:sample-mbp/shop");
    let seen = app.see();
    assert!(seen.contains("is not answering") && seen.contains("may be out of date") && !seen.contains("refresh-usage"), "{seen}");
    assert!(matches!(app.rt.app.sheet, Some(Sheet::Usage { .. })));
}

#[test]
fn the_tablet_asks_for_the_account_of_the_master_it_shows() {
    // three columns, and two
    for (name, w) in [("usage-tablet", 1180.0), ("usage-two", 900.0)] {
        let mut app = start_sized(name, w, 820.0);
        app.tap("sample");
        app.until("a ring with a number", |a| a.see().contains("% of the current session used"));
        assert_eq!(app.see().matches("% of the current session used").count(), 1, "{}", app.see());
    }
}

#[test]
fn a_window_closed_under_the_sheet_leaves_no_blank_where_its_name_was() {
    let mut app = master("usage-closed", "shop");
    app.tap("usage:sample-mbp/shop");
    app.rt.app.macs.iter_mut().for_each(|m| m.saved.masters.retain(|w| w.id != "shop"));
    app.settle();
    let seen = app.see();
    assert!(seen.contains("Used on MacBook Pro") && !seen.contains("Used by"), "{seen}");
}
