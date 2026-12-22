//! A profile's plan usage, from the `rate_limit_event` lines of its agents and from `get_usage`.

use claude_protocol::{RateLimitInfo, UsageLimits};
use cockpit_protocol::{PlanUsage, Timestamp, UsageWindow};

use crate::harness::claude::words;
use crate::harness::window_reading::{self, Reading};

/// Applies an event, received at `now`, to the usage. Returns whether the usage changed: a
/// window the event names takes `now` as its update time, at once when its numbers change, else
/// once its last update is a minute old.
///
/// An event names one window, and may carry the state of others in `unified_windows`. A value
/// the event leaves out keeps the last one reported, except a utilization or a status from a
/// window that has reset since.
pub(crate) fn apply(usage: &mut PlanUsage, info: &RateLimitInfo, now: Timestamp) -> bool {
    let before = usage.clone();
    let event_status = words::rate_limit_status(&info.status);
    for (window_type, window) in &info.unified_windows {
        let Some(window_key) = words::usage_window(window_type) else {
            continue;
        };
        let status = window
            .status
            .as_ref()
            .and_then(words::rate_limit_status)
            .or(event_status);
        let reading = Reading {
            utilization: window.utilization,
            resets_at: window.resets_at,
            status,
        };
        window_reading::update(usage, window_key, reading, now);
    }
    if let Some(window_key) = info.rate_limit_type.as_ref().and_then(words::usage_window) {
        let reading = Reading {
            utilization: info.utilization,
            resets_at: info.resets_at,
            status: event_status,
        };
        window_reading::update(usage, window_key, reading, now);
    }
    *usage != before
}

/// Applies what `get_usage` answered at `now`. Each window it gives takes `now` as its update
/// time, whether its numbers changed or not: the user asked for them. A window it gives no state
/// of stays as it is.
pub(crate) fn apply_read(usage: &mut PlanUsage, limits: &UsageLimits, now: Timestamp) {
    let windows = [
        (UsageWindow::FiveHour, limits.five_hour),
        (UsageWindow::SevenDay, limits.seven_day),
        (UsageWindow::SevenDayOpus, limits.seven_day_opus),
        (UsageWindow::SevenDaySonnet, limits.seven_day_sonnet),
    ];
    for (window, limit) in windows {
        let Some(limit) = limit else {
            continue;
        };
        let reading = Reading {
            utilization: limit.fraction(),
            resets_at: limit.resets_at,
            status: None,
        };
        if reading.utilization.is_none() && reading.resets_at.is_none() {
            continue;
        }
        window_reading::update(usage, window, reading, now);
        if let Some(entry) = usage.windows.get_mut(&window) {
            entry.updated_at = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use claude_protocol::{OutputLine, UsageAnswer, UsageLimit};
    use cockpit_protocol::RateLimitStatus;
    use serde_json::{Value, json};

    use super::*;

    fn info(line: &str) -> RateLimitInfo {
        let OutputLine::RateLimitEvent(event) = line.parse().unwrap() else {
            panic!("not a rate limit event");
        };
        event.rate_limit_info
    }

    /// A moment `seconds` after 2026-11-29.
    fn at(seconds: u64) -> Timestamp {
        Timestamp::from_unix_millis((1_795_910_400 + seconds) * 1000)
    }

    #[test]
    fn the_utilization_comes_from_the_unified_windows_and_stays_when_left_out() {
        let mut usage = PlanUsage::default();
        let first = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","resetsAt":1800000000,"unifiedWindows":{"seven_day":{"utilization":0.25,"resetsAt":1800000000,"status":"allowed"}}}}"#,
        );
        let second = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"seven_day"}}"#,
        );

        assert!(apply(&mut usage, &first, at(0)));
        assert!(!apply(&mut usage, &first, at(0)));
        assert!(apply(&mut usage, &second, at(0)));

        let window = usage.windows[&UsageWindow::SevenDay];
        assert_eq!(window.utilization, Some(0.25));
        assert_eq!(window.status, RateLimitStatus::AllowedWarning);
        assert_eq!(
            window.resets_at,
            Some(Timestamp::from_unix_millis(1_800_000_000_000))
        );
    }

    #[test]
    fn an_unknown_window_is_ignored() {
        let mut usage = PlanUsage::default();
        let event = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"one_minute","utilization":0.5}}"#,
        );

        assert!(!apply(&mut usage, &event, at(0)));
        assert!(usage.windows.is_empty());
    }

    #[test]
    fn each_window_an_event_names_takes_the_events_time() {
        let mut usage = PlanUsage::default();
        let both = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour","unifiedWindows":{"five_hour":{"utilization":0.4,"resetsAt":1800000000},"seven_day":{"utilization":0.2,"resetsAt":1800500000}}}}"#,
        );
        let weekly = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","unifiedWindows":{"seven_day":{"utilization":0.2,"resetsAt":1800500000}}}}"#,
        );

        apply(&mut usage, &both, at(0));
        // The same numbers later still say when they were last read.
        let changed = apply(&mut usage, &weekly, at(120));

        assert!(changed);
        assert_eq!(
            usage.windows[&UsageWindow::FiveHour].updated_at,
            Some(at(0))
        );
        assert_eq!(
            usage.windows[&UsageWindow::SevenDay].updated_at,
            Some(at(120))
        );
    }

    #[test]
    fn a_window_that_reset_drops_the_last_windows_utilization() {
        let mut usage = PlanUsage::default();
        let old = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","utilization":0.63,"resetsAt":1800000000}}"#,
        );
        let moved = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","resetsAt":1800000030}}"#,
        );
        let next = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","resetsAt":1800604800}}"#,
        );

        apply(&mut usage, &old, at(0));
        apply(&mut usage, &moved, at(60));
        let kept = usage.windows[&UsageWindow::SevenDay].utilization;
        apply(&mut usage, &next, at(120));
        let window = usage.windows[&UsageWindow::SevenDay];

        assert_eq!(kept, Some(0.63));
        assert_eq!(window.utilization, None);
        assert_eq!(
            window.resets_at,
            Some(Timestamp::from_unix_millis(1_800_604_800_000))
        );
    }

    /// Claude Code names the window at the top, and gives its utilization in `unified_windows`.
    #[test]
    fn a_new_window_keeps_the_utilization_its_event_carries() {
        let mut usage = PlanUsage::default();
        let old = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","resetsAt":1800000000,"unifiedWindows":{"seven_day":{"utilization":0.63,"resetsAt":1800000000}}}}"#,
        );
        let next = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","resetsAt":1800604800,"unifiedWindows":{"seven_day":{"utilization":0.02,"resetsAt":1800604800}}}}"#,
        );

        apply(&mut usage, &old, at(0));
        apply(&mut usage, &next, at(60));

        assert_eq!(
            usage.windows[&UsageWindow::SevenDay].utilization,
            Some(0.02)
        );
    }

    #[test]
    fn the_same_numbers_move_the_update_time_once_a_minute() {
        let mut usage = PlanUsage::default();
        let reading = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour","utilization":0.4,"resetsAt":1800000000}}"#,
        );
        let higher = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour","utilization":0.41,"resetsAt":1800000000}}"#,
        );
        let updated = |usage: &PlanUsage| usage.windows[&UsageWindow::FiveHour].updated_at;

        apply(&mut usage, &reading, at(0));
        let soon = apply(&mut usage, &reading, at(30));
        let after_soon = updated(&usage);
        let moved = apply(&mut usage, &higher, at(40));
        let after_move = updated(&usage);
        let later = apply(&mut usage, &higher, at(100));

        assert!(!soon);
        assert_eq!(after_soon, Some(at(0)));
        assert!(moved);
        assert_eq!(after_move, Some(at(40)));
        assert!(later);
        assert_eq!(updated(&usage), Some(at(100)));
    }

    /// The windows `get_usage` gives take their numbers and the read's time, the same numbers
    /// included, and a window it leaves out keeps its own.
    #[test]
    fn a_read_moves_the_update_time_of_each_window_it_gives() {
        let mut usage = PlanUsage::default();
        let five_hour_event = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"five_hour","utilization":0.4,"resetsAt":1800000000}}"#,
        );
        apply(&mut usage, &five_hour_event, at(0));
        let answer = UsageAnswer::try_from(&json!({
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": null,
                "seven_day": {"utilization": 99, "utilization_precise": 99.5, "resets_at": "2027-01-15T08:00:00Z"},
                "seven_day_opus": {"utilization": 20},
            }
        }))
        .unwrap();
        let limits = answer.rate_limits.unwrap();

        apply_read(&mut usage, &limits, at(10));
        let first = usage.clone();
        apply_read(&mut usage, &limits, at(20));

        let five_hour = first.windows[&UsageWindow::FiveHour];
        assert_eq!(five_hour.utilization, Some(0.4));
        assert_eq!(five_hour.updated_at, Some(at(0)));
        let seven_day = first.windows[&UsageWindow::SevenDay];
        assert_eq!(seven_day.utilization, Some(0.995));
        assert_eq!(
            seven_day.resets_at,
            Some(Timestamp::from_unix_millis(1_800_000_000_000))
        );
        assert_eq!(seven_day.status, RateLimitStatus::Allowed);
        assert_eq!(seven_day.updated_at, Some(at(10)));
        assert_eq!(
            first.windows[&UsageWindow::SevenDayOpus].utilization,
            Some(0.2)
        );
        assert_eq!(
            usage.windows[&UsageWindow::SevenDay].updated_at,
            Some(at(20))
        );
        assert_eq!(
            usage.windows[&UsageWindow::FiveHour].updated_at,
            Some(at(0))
        );
        assert!(!usage.windows.contains_key(&UsageWindow::SevenDaySonnet));
        assert_eq!(
            limits.seven_day_sonnet, None::<UsageLimit>,
            "a window left out reads as none"
        );
    }

    /// The `get_usage` answer of the five-hour window alone.
    fn five_hour_read(window: &Value) -> UsageLimits {
        let answer = UsageAnswer::try_from(&json!({
            "rate_limits_available": true,
            "rate_limits": {"five_hour": window},
        }))
        .unwrap();
        answer.rate_limits.unwrap()
    }

    /// `get_usage` gives no status: a read of the window after the one at its limit is no longer
    /// at its limit, while a read of the same window still is.
    #[test]
    fn a_read_of_a_later_window_drops_the_last_windows_status() {
        let mut usage = PlanUsage::default();
        let at_limit = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","utilization":1.0,"resetsAt":1800000000}}"#,
        );
        apply(&mut usage, &at_limit, at(0));
        let same =
            five_hour_read(&json!({"utilization": 100, "resets_at": "2027-01-15T08:00:00Z"}));
        let next = five_hour_read(&json!({"utilization": 3, "resets_at": "2027-01-15T13:00:00Z"}));

        apply_read(&mut usage, &same, at(10));
        let same_window = usage.windows[&UsageWindow::FiveHour].status;
        apply_read(&mut usage, &next, at(20));
        let next_window = usage.windows[&UsageWindow::FiveHour];

        assert_eq!(same_window, RateLimitStatus::Rejected);
        assert_eq!(next_window.status, RateLimitStatus::Allowed);
        assert_eq!(next_window.utilization, Some(0.03));
    }

    /// A window whose utilization and reset do not read gives no state: it is not added, and one
    /// already there keeps its update time.
    #[test]
    fn a_read_window_without_numbers_changes_nothing() {
        let unreadable = five_hour_read(&json!({"utilization": "unknown", "resets_at": 12}));
        let mut empty = PlanUsage::default();
        let mut known = PlanUsage::default();
        let event = info(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour","utilization":0.4,"resetsAt":1800000000}}"#,
        );
        apply(&mut known, &event, at(0));
        let before = known.clone();

        apply_read(&mut empty, &unreadable, at(10));
        apply_read(&mut known, &unreadable, at(10));

        assert!(empty.windows.is_empty(), "{empty:?}");
        assert_eq!(known, before);
    }
}
