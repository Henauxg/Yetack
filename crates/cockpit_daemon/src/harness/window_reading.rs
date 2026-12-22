//! What a harness says of one window of a plan, and how it changes the profile's usage.

use std::time::{Duration, SystemTime};

use cockpit_protocol::{PlanUsage, RateLimitStatus, Timestamp, UsageWindow, WindowUsage};

/// How far a window's reset may move and still be the same window. A new window resets 5 hours
/// or 7 days after the last.
const SAME_WINDOW: Duration = Duration::from_secs(60);

/// How often the same numbers move a window's update time. The app shows it to the minute, and
/// each change is a line in the daemon's log.
const SAME_NUMBERS_REFRESH: Duration = Duration::from_secs(60);

/// What an event or an answer says of one window.
pub(crate) struct Reading {
    pub(crate) utilization: Option<f64>,
    pub(crate) resets_at: Option<SystemTime>,
    pub(crate) status: Option<RateLimitStatus>,
}

/// Applies a reading of `window` made at `now`. A value it leaves out keeps the last one reported,
/// except from a window that has reset since. The window takes `now` as its update time at once
/// when its numbers change, else once its last update is [`SAME_NUMBERS_REFRESH`] old.
pub(crate) fn update(usage: &mut PlanUsage, window: UsageWindow, reading: Reading, now: Timestamp) {
    let entry = usage.windows.entry(window).or_insert(WindowUsage {
        utilization: None,
        resets_at: None,
        status: RateLimitStatus::Allowed,
        updated_at: None,
    });
    let before = *entry;
    if let Some(resets_at) = reading.resets_at.and_then(Timestamp::from_system_time) {
        if entry
            .resets_at
            .is_some_and(|last| is_later_window(last, resets_at))
        {
            entry.utilization = None;
            entry.status = RateLimitStatus::Allowed;
        }
        entry.resets_at = Some(resets_at);
    }
    if reading.utilization.is_some() {
        entry.utilization = reading.utilization;
    }
    if let Some(status) = reading.status {
        entry.status = status;
    }
    let changed = WindowUsage {
        updated_at: before.updated_at,
        ..*entry
    } != before;
    let stale = before
        .updated_at
        .is_none_or(|last| elapsed(last, now).is_some_and(|age| age >= SAME_NUMBERS_REFRESH));
    if changed || stale {
        entry.updated_at = Some(now);
    }
}

/// `None` when the clocks put `now` before `since`.
fn elapsed(since: Timestamp, now: Timestamp) -> Option<Duration> {
    now.to_system_time()?
        .duration_since(since.to_system_time()?)
        .ok()
}

fn is_later_window(last: Timestamp, next: Timestamp) -> bool {
    let (Some(last), Some(next)) = (last.to_system_time(), next.to_system_time()) else {
        return false;
    };
    next.duration_since(last)
        .is_ok_and(|moved| moved > SAME_WINDOW)
}
