//! How long a passed check stays good: until the person has done nothing in the app for longer than the minutes chosen.
//! Time in the background, or with the app killed, is time of doing nothing. A time that cannot be believed asks again.
use serde::{Deserialize, Serialize};

/// The minutes that can be chosen, the default first.
pub const MINUTES: [u32; 3] = [5, 10, 15];
/// How far the two clocks may drift apart before the time between is not believed.
const SKEW_MS: i64 = 30_000;

/// One moment on two clocks, in ms: the wall clock, which the person can set, and the time since the phone started (sleep
/// included), which they cannot, but which starts again at each start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct At {
    pub wall: i64,
    pub boot: i64,
}

pub fn now() -> At {
    // Apple's MONOTONIC_RAW counts the time asleep; on Linux and Android only BOOTTIME does
    #[cfg(target_vendor = "apple")]
    const SINCE_START: libc::clockid_t = libc::CLOCK_MONOTONIC_RAW;
    #[cfg(not(target_vendor = "apple"))]
    const SINCE_START: libc::clockid_t = libc::CLOCK_BOOTTIME;
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` is a timespec of ours to write to
    let ok = unsafe { libc::clock_gettime(SINCE_START, &mut t) } == 0;
    // a clock that cannot be read matches no stored moment
    let boot = if ok { t.tv_sec as i64 * 1000 + t.tv_nsec as i64 / 1_000_000 } else { -1 };
    At { wall: crate::now_ms() as i64, boot }
}

/// The stored number, if it is one that can be chosen.
pub fn minutes(stored: u32) -> u32 {
    if MINUTES.contains(&stored) {
        stored
    } else {
        MINUTES[0]
    }
}

/// The last action is known, both clocks agree on how long ago it was, and that is no longer than `chosen` minutes.
pub fn fresh(last: Option<At>, now: At, chosen: u32) -> bool {
    let Some(last) = last else { return false };
    let (wall, boot) = (now.wall.saturating_sub(last.wall), now.boot.saturating_sub(last.boot));
    now.boot >= 0 && boot >= 0 && wall.saturating_sub(boot).saturating_abs() <= SKEW_MS && wall.max(boot) <= i64::from(minutes(chosen)) * 60_000
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAST: At = At { wall: 1_000_000_000, boot: 5_000_000 };

    fn after(wall: i64, boot: i64) -> At {
        At { wall: LAST.wall + wall, boot: LAST.boot + boot }
    }

    #[test]
    fn up_to_the_chosen_minutes_is_fresh_and_longer_is_not() {
        for chosen in MINUTES {
            let ms = i64::from(chosen) * 60_000;
            assert!(fresh(Some(LAST), after(ms, ms), chosen), "{chosen}");
            assert!(!fresh(Some(LAST), after(ms + 1, ms + 1), chosen), "{chosen}");
        }
    }

    #[test]
    fn a_time_that_cannot_be_believed_is_not_fresh() {
        assert!(!fresh(None, LAST, 15), "nothing stored");
        assert!(!fresh(Some(LAST), after(-3_600_000, 60_000), 15), "the clock was set back");
        assert!(!fresh(Some(LAST), after(3_600_000, 60_000), 15), "the clock was set forward");
        assert!(!fresh(Some(LAST), At { wall: LAST.wall + 60_000, boot: 90_000 }, 15), "the phone started again");
        assert!(!fresh(Some(LAST), At { wall: LAST.wall, boot: -1 }, 15), "no clock");
    }

    #[test]
    fn a_number_that_cannot_be_chosen_counts_as_five() {
        assert!(!fresh(Some(LAST), after(6 * 60_000, 6 * 60_000), 600));
        assert_eq!((minutes(0), minutes(10)), (5, 10));
    }

    #[test]
    fn the_clock_of_the_time_since_start_runs() {
        let a = now();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let b = now();
        assert!(a.boot >= 0 && b.boot > a.boot, "{a:?} {b:?}");
    }
}
