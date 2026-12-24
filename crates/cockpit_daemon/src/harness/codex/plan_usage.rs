//! A ChatGPT plan's usage, which Codex tells during its turns and when asked.

use cockpit_protocol::{PlanUsage, RateLimitStatus, Timestamp, UsageWindow};
use codex_protocol::{RateLimitWindow, RateLimits};

use crate::harness::window_reading::{self, Reading};

/// The plan's own limit. A model can have another beside it.
const PLAN_LIMIT: &str = "codex";
const FIVE_HOURS_IN_MINUTES: u32 = 5 * 60;
const WEEK_IN_MINUTES: u32 = 7 * 24 * 60;
const FULL_PERCENT: u32 = 100;

/// Applies what Codex told at `now` to the usage. True when the usage changed.
pub(crate) fn apply(usage: &mut PlanUsage, limits: &RateLimits, now: Timestamp) -> bool {
    let before = usage.clone();
    for (window, reading) in readings(limits) {
        window_reading::update(usage, window, reading, now);
    }
    *usage != before
}

/// Applies what Codex answered at `now`: each window it gives was updated then, whether its
/// numbers changed or not.
pub(crate) fn apply_read(usage: &mut PlanUsage, limits: &RateLimits, now: Timestamp) {
    for (window, reading) in readings(limits) {
        window_reading::update(usage, window, reading, now);
        if let Some(entry) = usage.windows.get_mut(&window) {
            entry.updated_at = Some(now);
        }
    }
}

fn readings(limits: &RateLimits) -> impl Iterator<Item = (UsageWindow, Reading)> {
    let is_plans = limits
        .limit_id
        .as_deref()
        .is_none_or(|limit| limit == PLAN_LIMIT);
    [&limits.primary, &limits.secondary]
        .into_iter()
        .flatten()
        .filter(move |_| is_plans)
        .filter_map(|limit| Some((window(limit)?, reading(limit))))
}

/// The window of that length. The cockpit shows no other one.
fn window(limit: &RateLimitWindow) -> Option<UsageWindow> {
    match limit.window_minutes? {
        FIVE_HOURS_IN_MINUTES => Some(UsageWindow::FiveHour),
        WEEK_IN_MINUTES => Some(UsageWindow::SevenDay),
        minutes => {
            tracing::debug!(
                minutes,
                "codex told of a plan window the cockpit does not know"
            );
            None
        }
    }
}

fn reading(limit: &RateLimitWindow) -> Reading {
    let status = if limit.used_percent >= FULL_PERCENT {
        RateLimitStatus::Rejected
    } else {
        RateLimitStatus::Allowed
    };
    Reading {
        utilization: Some(f64::from(limit.used_percent) / f64::from(FULL_PERCENT)),
        resets_at: limit.resets_at,
        status: Some(status),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;

    fn limit(used_percent: u32, minutes: u32) -> Option<RateLimitWindow> {
        Some(RateLimitWindow {
            used_percent,
            window_minutes: Some(minutes),
            resets_at: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)),
        })
    }

    fn now(seconds: u64) -> Timestamp {
        Timestamp::from_unix_millis(seconds * 1000)
    }

    #[test]
    fn a_windows_length_tells_which_one_it_is() {
        let mut usage = PlanUsage::default();
        let limits = RateLimits {
            limit_id: Some(PLAN_LIMIT.to_owned()),
            primary: limit(42, 300),
            secondary: limit(100, 10_080),
        };

        assert!(apply(&mut usage, &limits, now(10)));
        assert!(!apply(&mut usage, &limits, now(11)));

        let five_hours = usage.windows[&UsageWindow::FiveHour];
        let week = usage.windows[&UsageWindow::SevenDay];
        assert_eq!(five_hours.utilization, Some(0.42));
        assert_eq!(five_hours.status, RateLimitStatus::Allowed);
        assert_eq!(week.status, RateLimitStatus::Rejected);
        assert_eq!(
            week.resets_at,
            Some(Timestamp::from_unix_millis(1_800_000_000_000))
        );
    }

    /// A model's own limit, and a window the cockpit has no place for.
    #[test]
    fn other_limits_leave_the_plans_alone() {
        let mut usage = PlanUsage::default();
        let of_a_model = RateLimits {
            limit_id: Some("codex_other".to_owned()),
            primary: limit(90, 300),
            secondary: None,
        };
        let of_a_day = RateLimits {
            primary: limit(90, 1_440),
            ..RateLimits::default()
        };

        assert!(!apply(&mut usage, &of_a_model, now(10)));
        assert!(!apply(&mut usage, &of_a_day, now(10)));
        assert_eq!(usage, PlanUsage::default());
    }

    #[test]
    fn a_read_dates_its_windows_even_unchanged() {
        let mut usage = PlanUsage::default();
        let limits = RateLimits {
            primary: limit(42, 300),
            ..RateLimits::default()
        };
        apply(&mut usage, &limits, now(10));

        apply_read(&mut usage, &limits, now(12));

        assert_eq!(
            usage.windows[&UsageWindow::FiveHour].updated_at,
            Some(now(12))
        );
    }
}
