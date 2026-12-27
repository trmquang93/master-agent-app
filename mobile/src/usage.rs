//! The plan limits of the account a master runs under, as its Mac read them from claude (`usage` in docs/hub/protocol.md), and the
//! words for them. Nothing here is guessed: a number that was not read, or whose window has reset since, is not shown.

use serde::Deserialize;

/// Looked at again while its master is on screen once it is this old.
pub const EVERY_MS: u64 = 120_000;
/// Read again when the sheet opens on something this old.
pub const ON_OPEN_MS: u64 = 60_000;
/// Older than this, a read says it may be out of date.
const STALE_MS: u64 = 600_000;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Account {
    pub email: Option<String>,
    pub plan: Option<String>,
    pub org: Option<String>,
    /// the CLAUDE_CONFIG_DIR, "" for the default
    pub folder: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Limit {
    pub kind: String,
    pub group: Option<String>,
    pub percent: f32,
    /// unix ms
    pub resets_at: Option<u64>,
    /// of a weekly limit that is one model's alone
    pub model: Option<String>,
    pub severity: Option<String>,
}

impl Limit {
    pub fn session(&self) -> bool {
        self.kind == "session"
    }
    /// The window it counts has ended since it was read: the number is of the one before.
    pub fn over(&self, now: u64) -> bool {
        self.resets_at.is_some_and(|t| t <= now)
    }
    pub fn name(&self) -> String {
        if let Some(m) = &self.model {
            return m.clone();
        }
        match self.kind.as_str() {
            "session" => "Current session".into(),
            "weekly_all" => "All models".into(),
            other => other.replace('_', " "),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    /// when claude was asked, in this phone's clock
    pub at: u64,
    pub limits: Vec<Limit>,
}

impl Report {
    pub fn session(&self) -> Option<&Limit> {
        self.limits.iter().find(|l| l.session())
    }
    /// What the ring and a master's card show: the 5-hour limit, or the week over all models for an account that has none (a
    /// verified Ultra one). Never one model's week: that is not the account's.
    pub fn headline(&self) -> Option<&Limit> {
        self.session().or_else(|| self.limits.iter().find(|l| l.kind == "weekly_all"))
    }
    pub fn stale(&self, now: u64) -> bool {
        now.saturating_sub(self.at) > STALE_MS || self.headline().is_some_and(|l| l.over(now))
    }
}

/// What a phone holds of one master's account.
#[derive(Default)]
pub struct Usage {
    pub account: Option<Account>,
    /// the last good read
    pub report: Option<Report>,
    /// why the last ask brought none
    pub error: Option<String>,
    pub loading: bool,
    /// when it was last asked for (0: never)
    pub asked: u64,
}

impl Usage {
    /// A reply of the Mac.
    pub fn take(&mut self, msg: &serde_json::Value, now: u64) {
        self.loading = false;
        let account = |v: &serde_json::Value| serde_json::from_value::<Account>(v.clone()).ok();
        if msg["ok"] == true {
            let limits: Vec<Limit> = serde_json::from_value(msg["usage"]["limits"].clone()).unwrap_or_default();
            if !limits.is_empty() {
                self.account = account(&msg["usage"]["account"]);
                self.report = Some(Report { at: now.saturating_sub(msg["age_ms"].as_u64().unwrap_or(0)), limits });
                self.error = None;
                return;
            }
        }
        let other = account(&msg["account"]);
        // another account, or none that could have limits: the numbers held are not its
        let changed = other.as_ref().is_some_and(|a| self.account.as_ref().is_some_and(|b| a.email != b.email));
        if changed || matches!(msg["code"].as_str(), Some("signed_out" | "no_limits" | "no_claude")) {
            self.report = None;
        }
        if other.is_some() || self.report.is_none() {
            self.account = other;
        }
        self.error = Some(match msg["code"].as_str() {
            // a hub that does not know the request (a window that does not says so itself)
            Some("unknown_op") => "Update master-agent on this Mac (and restart this window) to see usage.".into(),
            _ => msg["error"].as_str().unwrap_or("The Mac gave no usage.").to_string(),
        });
    }
}

const DAY: i64 = 86_400;

/// "19:40" of a unix time in ms, `offset` seconds east of UTC.
pub fn clock(ms: u64, offset: i32) -> String {
    let s = ((ms / 1000) as i64 + i64::from(offset)).rem_euclid(DAY);
    format!("{:02}:{:02}", s / 3600, s % 3600 / 60)
}

/// "Resets at 19:40", "Resets Monday at 15:00", "Resets Jan 5 at 15:00"; in the phone's own time.
pub fn resets(at: u64, now: u64, offset: i32) -> String {
    if at <= now {
        return "Has reset since this was read".into();
    }
    let day = |ms: u64| ((ms / 1000) as i64 + i64::from(offset)).div_euclid(DAY);
    let (then, today) = (day(at), day(now));
    let time = clock(at, offset);
    match then - today {
        0 => format!("Resets at {time}"),
        1..=6 => {
            // 1970-01-01 was a Thursday
            let name = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"][then.rem_euclid(7) as usize];
            format!("Resets {name} at {time}")
        }
        _ => {
            let (month, date) = month_day(then);
            let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][month - 1];
            format!("Resets {month} {date} at {time}")
        }
    }
}

/// The month and day of a day counted from 1970-01-01.
fn month_day(days: i64) -> (usize, i64) {
    let doe = (days + 719_468).rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    ((if mp < 10 { mp + 3 } else { mp - 9 }) as usize, doy - (153 * mp + 2) / 5 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 2026-12-26 11:20 UTC, a Saturday.
    const NOW: u64 = 1_798_284_000_000;
    const HOUR: u64 = 3_600_000;

    #[test]
    fn a_reset_is_told_in_the_phones_own_time() {
        // what claude said on that day, in Saigon (UTC+7): "resets Dec 26 at 7:40pm", "resets Dec 28 at 3pm"
        assert_eq!(resets(1_798_288_800_000, NOW, 7 * 3600), "Resets at 19:40");
        assert_eq!(resets(1_798_444_800_000, NOW, 7 * 3600), "Resets Monday at 15:00");
        assert_eq!(resets(NOW + 10 * 24 * HOUR, NOW, 0), "Resets Jan 5 at 11:20");
        assert_eq!(resets(NOW + 7 * HOUR, NOW, 7 * 3600), "Resets Sunday at 01:20", "past midnight there");
        assert_eq!(resets(NOW, NOW, 0), "Has reset since this was read");
    }

    fn read(percent: u64, resets_at: u64) -> serde_json::Value {
        json!({"ok": true, "age_ms": 5000, "usage": {"account": {"email": "a@x.com", "plan": "pro"}, "limits": [{"kind": "session", "percent": percent, "resets_at": resets_at}]}})
    }

    #[test]
    fn a_failed_refresh_keeps_the_last_read_and_says_why() {
        let mut u = Usage { loading: true, ..Usage::default() };
        u.take(&read(86, NOW + HOUR), NOW);
        assert_eq!((u.loading, u.report.as_ref().unwrap().at), (false, NOW - 5000));
        u.take(&json!({"ok": false, "code": "unavailable", "error": "claude did not answer in time."}), NOW);
        assert_eq!(u.report.as_ref().unwrap().session().unwrap().percent, 86.0);
        assert_eq!(u.error.as_deref(), Some("claude did not answer in time."));
    }

    #[test]
    fn another_accounts_numbers_are_never_kept() {
        for reply in [json!({"ok": false, "code": "unavailable", "error": "x", "account": {"email": "b@x.com"}}), json!({"ok": false, "code": "signed_out", "error": "x"}), json!({"ok": false, "code": "no_limits", "error": "x"})] {
            let mut u = Usage::default();
            u.take(&read(86, NOW + HOUR), NOW);
            u.take(&reply, NOW);
            assert!(u.report.is_none(), "{reply}");
        }
    }

    #[test]
    fn an_old_read_or_one_of_an_ended_window_is_stale() {
        let mut u = Usage::default();
        u.take(&read(86, NOW + HOUR), NOW);
        let r = u.report.unwrap();
        assert!(!r.stale(NOW) && r.stale(NOW + STALE_MS) && r.stale(NOW + HOUR) && r.session().unwrap().over(NOW + HOUR));
    }

    #[test]
    fn without_a_five_hour_limit_the_week_is_told_and_goes_stale_when_it_ends() {
        let mut u = Usage::default();
        let limits = json!([{"kind": "weekly_scoped", "percent": 1, "resets_at": NOW + HOUR, "model": "Fable"}, {"kind": "weekly_all", "percent": 37, "resets_at": NOW + HOUR}]);
        u.take(&json!({"ok": true, "age_ms": 0, "usage": {"limits": limits}}), NOW);
        let r = u.report.unwrap();
        assert_eq!(r.headline().map(|l| (l.kind.as_str(), l.percent)), Some(("weekly_all", 37.0)));
        assert!(!r.stale(NOW) && r.stale(NOW + HOUR));
    }

    #[test]
    fn an_older_hub_is_named_as_the_reason() {
        let mut u = Usage::default();
        u.take(&json!({"ok": false, "code": "unknown_op", "error": "this Mac does not know this request"}), NOW);
        assert!(u.error.unwrap().contains("Update master-agent"));
    }
}
