//! When a scheduled task runs. Its times are the user's, in the user's time zone, so 02:00 stays
//! 02:00 across a change of daylight saving time. The daemon computes the next run, and the app
//! shows the next few with the same code.

use std::collections::BTreeSet;

use jiff::Span;
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::{AmbiguousOffset, Offset, TimeZone, TimeZoneDatabase};
use serde::{Deserialize, Serialize};
use strum::VariantArray;
use thiserror::Error;

use crate::time::Timestamp;

/// The longest gap between two runs of an hourly schedule.
pub const MAX_EVERY_HOURS: u8 = 24;
/// How many days ahead the next run of a repeating schedule can be: a weekly one with a single
/// day, from the day before `after` in case the zone's offset moved it.
const DAYS_SEARCHED: i64 = 9;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    /// One run, at a date and a time.
    Once { date: TaskDate, time: TaskTime },
    /// Every day at a time.
    Daily { time: TaskTime },
    /// On some days of the week, at a time.
    Weekly { days: Vec<Weekday>, time: TaskTime },
    /// Every `every` hours each day, from `from` until midnight: every 5 hours from 09:00 runs at
    /// 09:00, 14:00 and 19:00.
    Hourly { every: u8, from: TaskTime },
}

/// A time of day, to the minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TaskTime {
    pub hour: u8,
    pub minute: u8,
}

/// A day of the calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TaskDate {
    pub year: i16,
    pub month: u8,
    pub day: u8,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

/// The user's time zone, in which a task's times are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskZone {
    /// The IANA name, such as `Europe/Paris`. `None` when the user's system gives none.
    pub name: Option<String>,
    /// The zone's offset from UTC when the user saved the task, in seconds east of UTC. It counts
    /// when the zone has no name or is unknown here, and then follows no daylight saving time.
    pub offset_seconds: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ScheduleError {
    #[error("{hour:02}:{minute:02} is not a time of day")]
    Time { hour: u8, minute: u8 },
    #[error("{year}-{month:02}-{day:02} is not a day of the calendar")]
    Date { year: i16, month: u8, day: u8 },
    #[error("pick at least one day of the week")]
    NoDay,
    /// Bounds the days to seven, since every change sends every task.
    #[error("a day of the week is picked twice")]
    RepeatedDay,
    #[error("a task runs every 1 to {MAX_EVERY_HOURS} hours, not every {0}")]
    Every(u8),
}

impl TaskTime {
    #[must_use]
    pub fn new(hour: u8, minute: u8) -> Self {
        Self { hour, minute }
    }

    fn civil(self) -> Result<Time, ScheduleError> {
        let wrong = ScheduleError::Time {
            hour: self.hour,
            minute: self.minute,
        };
        let hour = i8::try_from(self.hour).map_err(|_| wrong.clone())?;
        let minute = i8::try_from(self.minute).map_err(|_| wrong.clone())?;
        Time::new(hour, minute, 0, 0).map_err(|_| wrong)
    }
}

impl TaskDate {
    #[must_use]
    pub fn new(year: i16, month: u8, day: u8) -> Self {
        Self { year, month, day }
    }

    fn civil(self) -> Result<Date, ScheduleError> {
        let wrong = ScheduleError::Date {
            year: self.year,
            month: self.month,
            day: self.day,
        };
        let month = i8::try_from(self.month).map_err(|_| wrong.clone())?;
        let day = i8::try_from(self.day).map_err(|_| wrong.clone())?;
        Date::new(self.year, month, day).map_err(|_| wrong)
    }
}

impl From<jiff::civil::Weekday> for Weekday {
    fn from(day: jiff::civil::Weekday) -> Self {
        match day {
            jiff::civil::Weekday::Monday => Self::Monday,
            jiff::civil::Weekday::Tuesday => Self::Tuesday,
            jiff::civil::Weekday::Wednesday => Self::Wednesday,
            jiff::civil::Weekday::Thursday => Self::Thursday,
            jiff::civil::Weekday::Friday => Self::Friday,
            jiff::civil::Weekday::Saturday => Self::Saturday,
            jiff::civil::Weekday::Sunday => Self::Sunday,
        }
    }
}

impl TaskZone {
    /// The zone `name` names when it is known here, else the fixed offset.
    #[must_use]
    pub fn time_zone(&self) -> TimeZone {
        self.time_zone_in(jiff::tz::db())
    }

    /// The zone `name` names in `system`, else in the bundled database, else the fixed offset.
    fn time_zone_in(&self, system: &TimeZoneDatabase) -> TimeZone {
        let named = self.name.as_deref().and_then(|name| {
            system
                .get(name)
                .or_else(|_| TimeZoneDatabase::bundled().get(name))
                .ok()
        });
        named.unwrap_or_else(|| {
            Offset::from_seconds(self.offset_seconds).map_or(TimeZone::UTC, TimeZone::fixed)
        })
    }

    /// The zone of a time zone the user's system gives, with its offset at `now`.
    #[must_use]
    pub fn of(zone: &TimeZone, now: Timestamp) -> Self {
        let offset = to_jiff(now).map_or(0, |instant| zone.to_offset(instant).seconds());
        Self {
            name: zone.iana_name().map(str::to_owned),
            offset_seconds: offset,
        }
    }
}

impl Schedule {
    /// Refuses a time or a date that does not exist, an empty set of days or one with a day twice,
    /// and an hourly step out of 1 to [`MAX_EVERY_HOURS`].
    pub fn check(&self) -> Result<(), ScheduleError> {
        match self {
            Self::Once { date, time } => {
                date.civil()?;
                time.civil()?;
            }
            Self::Daily { time } => {
                time.civil()?;
            }
            Self::Weekly { days, time } => {
                if days.is_empty() {
                    return Err(ScheduleError::NoDay);
                }
                let mut seen = BTreeSet::new();
                if !days.iter().all(|day| seen.insert(*day)) {
                    return Err(ScheduleError::RepeatedDay);
                }
                time.civil()?;
            }
            Self::Hourly { every, from } => {
                if !(1..=MAX_EVERY_HOURS).contains(every) {
                    return Err(ScheduleError::Every(*every));
                }
                from.civil()?;
            }
        }
        Ok(())
    }

    /// The first run after `after`, in `zone`. `None` for a single run whose time has passed, and
    /// for a schedule that does not check.
    ///
    /// - A time that daylight saving time skips runs at the end of the gap: 02:30 on the night
    ///   Paris moves from 02:00 to 03:00 runs at 03:00.
    /// - A time that happens twice runs once, at its first occurrence.
    #[must_use]
    pub fn next_after(&self, zone: &TimeZone, after: Timestamp) -> Option<Timestamp> {
        self.check().ok()?;
        let after_instant = to_jiff(after)?;
        if let Self::Once { date, time } = self {
            let moment = resolve(zone, date.civil().ok()?.to_datetime(time.civil().ok()?))?;
            return (moment > after_instant)
                .then(|| from_jiff(moment))
                .flatten();
        }
        let first_day = zone.to_datetime(after_instant).date().yesterday().ok()?;
        let mut soonest: Option<jiff::Timestamp> = None;
        for offset in 0..DAYS_SEARCHED {
            let Ok(day) = first_day.checked_add(Span::new().days(offset)) else {
                break;
            };
            for time in self.times_on(day) {
                let Some(moment) = resolve(zone, day.to_datetime(time)) else {
                    continue;
                };
                if moment > after_instant && soonest.is_none_or(|best| moment < best) {
                    soonest = Some(moment);
                }
            }
        }
        soonest.and_then(from_jiff)
    }

    /// The next `count` runs after `after`, soonest first.
    #[must_use]
    pub fn runs_after(&self, zone: &TimeZone, after: Timestamp, count: usize) -> Vec<Timestamp> {
        let mut runs = Vec::with_capacity(count);
        let mut from = after;
        while runs.len() < count {
            let Some(next) = self.next_after(zone, from) else {
                break;
            };
            runs.push(next);
            from = next;
        }
        runs
    }

    /// The times of day the schedule runs on `day`, for a repeating schedule.
    fn times_on(&self, day: Date) -> Vec<Time> {
        match self {
            Self::Once { .. } => Vec::new(),
            Self::Daily { time } => time.civil().into_iter().collect(),
            Self::Weekly { days, time } => {
                if days.contains(&Weekday::from(day.weekday())) {
                    time.civil().into_iter().collect()
                } else {
                    Vec::new()
                }
            }
            Self::Hourly { every, from } => {
                let step = usize::from((*every).max(1));
                (from.hour..24)
                    .step_by(step)
                    .filter_map(|hour| TaskTime::new(hour, from.minute).civil().ok())
                    .collect()
            }
        }
    }
}

/// The moment `civil` names in `zone`: the end of the gap for a time the zone skips, and the
/// first occurrence of a time it repeats.
fn resolve(zone: &TimeZone, civil: DateTime) -> Option<jiff::Timestamp> {
    match zone.to_ambiguous_timestamp(civil).offset() {
        AmbiguousOffset::Unambiguous { offset } => offset.to_timestamp(civil).ok(),
        AmbiguousOffset::Fold { before, .. } => before.to_timestamp(civil).ok(),
        AmbiguousOffset::Gap { after, .. } => {
            // At the offset after the gap, the time falls before the change.
            let before_change = after.to_timestamp(civil).ok()?;
            zone.following(before_change)
                .next()
                .map(|change| change.timestamp())
        }
    }
}

fn to_jiff(moment: Timestamp) -> Option<jiff::Timestamp> {
    let millis = i64::try_from(moment.unix_millis()).ok()?;
    jiff::Timestamp::from_millisecond(millis).ok()
}

fn from_jiff(moment: jiff::Timestamp) -> Option<Timestamp> {
    u64::try_from(moment.as_millisecond())
        .ok()
        .map(Timestamp::from_unix_millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paris() -> TimeZone {
        TaskZone {
            name: Some("Europe/Paris".to_owned()),
            offset_seconds: 3600,
        }
        .time_zone()
    }

    /// A moment written as UTC, such as `2026-12-14T09:00Z`.
    fn utc(text: &str) -> Timestamp {
        let moment: jiff::Timestamp = text.parse().unwrap();
        from_jiff(moment).unwrap()
    }

    fn at(hour: u8, minute: u8) -> TaskTime {
        TaskTime::new(hour, minute)
    }

    #[test]
    fn a_daily_run_comes_today_or_tomorrow_in_the_users_zone() {
        let daily = Schedule::Daily { time: at(2, 0) };

        // 01:30 in Paris, winter time.
        let today = daily.next_after(&paris(), utc("2026-12-14T00:30Z"));
        let tomorrow = daily.next_after(&paris(), utc("2026-12-14T01:00Z"));

        assert_eq!(today, Some(utc("2026-12-14T01:00Z")));
        assert_eq!(tomorrow, Some(utc("2026-12-15T01:00Z")), "strictly after");
    }

    #[test]
    fn a_weekly_run_takes_its_next_day_of_the_week() {
        // Monday 14 December 2026, 10:00 in Paris.
        let monday = utc("2026-12-14T09:00Z");
        let weekdays = Schedule::Weekly {
            days: vec![
                Weekday::Monday,
                Weekday::Tuesday,
                Weekday::Wednesday,
                Weekday::Thursday,
                Weekday::Friday,
            ],
            time: at(2, 0),
        };
        let sundays = Schedule::Weekly {
            days: vec![Weekday::Sunday],
            time: at(9, 0),
        };

        assert_eq!(
            weekdays.runs_after(&paris(), monday, 2),
            [utc("2026-12-15T01:00Z"), utc("2026-12-16T01:00Z")]
        );
        assert_eq!(
            weekdays.next_after(&paris(), utc("2026-12-18T02:00Z")),
            Some(utc("2026-12-21T01:00Z")),
            "Friday's run past, the next is Monday"
        );
        assert_eq!(
            sundays.next_after(&paris(), monday),
            Some(utc("2026-12-20T08:00Z"))
        );
    }

    #[test]
    fn an_hourly_run_steps_from_its_start_and_starts_again_each_day() {
        let every_five = Schedule::Hourly {
            every: 5,
            from: at(9, 0),
        };

        let runs = every_five.runs_after(&paris(), utc("2026-12-14T07:00Z"), 4);

        // 09:00, 14:00, 19:00, then 09:00 the next day, in Paris.
        assert_eq!(
            runs,
            [
                utc("2026-12-14T08:00Z"),
                utc("2026-12-14T13:00Z"),
                utc("2026-12-14T18:00Z"),
                utc("2026-12-15T08:00Z"),
            ]
        );
    }

    #[test]
    fn a_single_run_is_none_once_its_time_passed() {
        let once = Schedule::Once {
            date: TaskDate::new(2026, 12, 15),
            time: at(2, 0),
        };

        assert_eq!(
            once.next_after(&paris(), utc("2026-12-14T09:00Z")),
            Some(utc("2026-12-15T01:00Z"))
        );
        assert_eq!(once.next_after(&paris(), utc("2026-12-15T01:00Z")), None);
    }

    /// Paris goes from 02:00 to 03:00 on 29 March 2026, at 01:00 UTC.
    #[test]
    fn a_time_the_spring_change_skips_runs_at_the_end_of_the_gap() {
        let half_past_two = Schedule::Daily { time: at(2, 30) };
        let two = Schedule::Daily { time: at(2, 0) };
        let saturday = utc("2026-03-28T12:00Z");

        assert_eq!(
            half_past_two.runs_after(&paris(), saturday, 2),
            [utc("2026-03-29T01:00Z"), utc("2026-03-30T00:30Z")]
        );
        assert_eq!(
            two.next_after(&paris(), saturday),
            Some(utc("2026-03-29T01:00Z"))
        );
    }

    /// Paris goes from 03:00 back to 02:00 on 25 October 2026, at 01:00 UTC: 02:30 happens at
    /// 00:30 and 01:30 UTC.
    #[test]
    fn a_time_the_autumn_change_repeats_runs_once_at_its_first_occurrence() {
        let half_past_two = Schedule::Daily { time: at(2, 30) };
        let hourly = Schedule::Hourly {
            every: 1,
            from: at(0, 30),
        };
        let saturday = utc("2026-10-24T12:00Z");

        assert_eq!(
            half_past_two.runs_after(&paris(), saturday, 2),
            [utc("2026-10-25T00:30Z"), utc("2026-10-26T01:30Z")]
        );
        // 00:30, 01:30, 02:30 (once), 03:30 in Paris.
        assert_eq!(
            hourly.runs_after(&paris(), utc("2026-10-24T22:00Z"), 4),
            [
                utc("2026-10-24T22:30Z"),
                utc("2026-10-24T23:30Z"),
                utc("2026-10-25T00:30Z"),
                utc("2026-10-25T02:30Z"),
            ]
        );
    }

    #[test]
    fn a_zone_unknown_here_runs_at_its_saved_offset() {
        let zone = TaskZone {
            name: Some("Nowhere/Atlantis".to_owned()),
            offset_seconds: -5 * 3600,
        };
        let daily = Schedule::Daily { time: at(8, 0) };

        assert_eq!(
            daily.next_after(&zone.time_zone(), utc("2026-12-14T00:00Z")),
            Some(utc("2026-12-14T13:00Z"))
        );
    }

    /// jiff reads the bundled database only on a system that has no database at all.
    #[test]
    fn a_zone_the_systems_database_lacks_comes_from_the_bundled_one() {
        let zone = TaskZone {
            name: Some("Europe/Paris".to_owned()),
            offset_seconds: 3600,
        };
        let daily = Schedule::Daily { time: at(8, 0) };

        let summer = daily.next_after(
            &zone.time_zone_in(&TimeZoneDatabase::none()),
            utc("2026-07-01T00:00Z"),
        );

        assert_eq!(summer, Some(utc("2026-07-01T06:00Z")));
    }

    #[test]
    fn a_schedule_that_does_not_exist_is_refused() {
        let late = Schedule::Daily { time: at(24, 0) };
        let no_day = Schedule::Weekly {
            days: Vec::new(),
            time: at(8, 0),
        };
        let too_slow = Schedule::Hourly {
            every: 25,
            from: at(0, 0),
        };
        let never = Schedule::Hourly {
            every: 0,
            from: at(0, 0),
        };
        let no_date = Schedule::Once {
            date: TaskDate::new(2026, 2, 30),
            time: at(8, 0),
        };
        let twice = Schedule::Weekly {
            days: vec![Weekday::Monday, Weekday::Friday, Weekday::Monday],
            time: at(8, 0),
        };

        assert_eq!(
            late.check(),
            Err(ScheduleError::Time {
                hour: 24,
                minute: 0
            })
        );
        assert_eq!(no_day.check(), Err(ScheduleError::NoDay));
        assert_eq!(too_slow.check(), Err(ScheduleError::Every(25)));
        assert_eq!(never.check(), Err(ScheduleError::Every(0)));
        assert!(matches!(no_date.check(), Err(ScheduleError::Date { .. })));
        assert_eq!(twice.check(), Err(ScheduleError::RepeatedDay));
        assert_eq!(late.next_after(&paris(), utc("2026-12-14T00:00Z")), None);
    }
}
