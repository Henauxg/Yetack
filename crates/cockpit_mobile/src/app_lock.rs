//! The app's lock: a page that covers every other until Android has seen the user's fingerprint or
//! the phone's PIN. The connections continue under it.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use strum::VariantArray;

/// What Android's question says.
const UNLOCK_TITLE: &str = "Unlock Yetack";
const TURN_OFF_TITLE: &str = "Turn the app lock off";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LockSettings {
    pub on: bool,
    pub after: LockAfter,
}

impl Default for LockSettings {
    fn default() -> Self {
        Self {
            on: true,
            after: LockAfter::Minute,
        }
    }
}

/// How long the user may be away before the app locks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum LockAfter {
    Leaving,
    Minute,
    FiveMinutes,
    QuarterHour,
    Hour,
}

impl LockAfter {
    pub fn label(self) -> &'static str {
        match self {
            Self::Leaving => "As soon as you leave the app",
            Self::Minute => "After 1 minute away",
            Self::FiveMinutes => "After 5 minutes away",
            Self::QuarterHour => "After 15 minutes away",
            Self::Hour => "After 1 hour away",
        }
    }

    fn time(self) -> Duration {
        Duration::from_secs(match self {
            Self::Leaving => 0,
            Self::Minute => 60,
            Self::FiveMinutes => 5 * 60,
            Self::QuarterHour => 15 * 60,
            Self::Hour => 60 * 60,
        })
    }
}

/// What the page's script does. Field names are serde's names for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToLock {
    /// Has Android ask for the fingerprint or the PIN.
    Ask { title: &'static str },
    /// Whether Android covers the page as the user leaves, and keeps it out of the recent apps.
    Guard { on: bool },
    /// Removes Android's cover, now that the page has drawn the return of this number. The cover
    /// stays if the user left or came back again since.
    Uncover { number: u32 },
    /// Opens Android's settings for the PIN.
    Settings,
}

/// What the page's script says. `secure`: the phone has a PIN, a pattern or a password to ask for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromLock {
    /// The app is in front again. `number` counts the returns from 1. `away_ms` is missing when
    /// nothing covered the page meanwhile.
    Returned {
        number: u32,
        away_ms: Option<u64>,
        secure: bool,
    },
    /// Android's question closed. `passed`: it saw the fingerprint or the PIN.
    Answered { passed: bool, secure: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Tell(ToLock),
    /// The settings changed.
    Save,
}

/// Why Android asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Unlock,
    TurnOff,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppLock {
    settings: LockSettings,
    /// The phone has a PIN, a pattern or a password. Without one, nothing could unlock the app.
    is_secure: bool,
    is_locked: bool,
    asked: Option<Asked>,
    /// The number of the last return to the app. Android's cover goes once the page has drawn it.
    last_return: Option<u32>,
}

impl AppLock {
    /// An app that starts is locked if its lock is on.
    pub fn new(settings: LockSettings, is_secure: bool) -> Self {
        Self {
            settings,
            is_secure,
            is_locked: settings.on && is_secure,
            asked: None,
            last_return: None,
        }
    }

    /// The demo's lock, on a phone with a PIN.
    pub fn made_up(is_locked: bool) -> Self {
        Self {
            is_locked,
            ..Self::new(LockSettings::default(), /* is_secure */ true)
        }
    }

    pub fn is_on(&self) -> bool {
        self.settings.on && self.is_secure
    }

    pub fn is_secure(&self) -> bool {
        self.is_secure
    }

    pub fn is_locked(&self) -> bool {
        self.is_locked
    }

    pub fn settings(&self) -> LockSettings {
        self.settings
    }

    pub fn last_return(&self) -> Option<u32> {
        self.last_return
    }

    /// Has Android ask for the fingerprint, if the app is locked.
    pub fn unlock(&mut self) -> Vec<Effect> {
        if self.is_locked {
            self.ask(Asked::Unlock)
        } else {
            Vec::new()
        }
    }

    /// Turns the lock on, or has Android ask before it goes off, because another person may hold
    /// the unlocked phone.
    pub fn toggle(&mut self) -> Vec<Effect> {
        if self.is_on() {
            return self.ask(Asked::TurnOff);
        }
        self.settings.on = true;
        vec![Effect::Save]
    }

    pub fn lock_after(&mut self, after: LockAfter) -> Vec<Effect> {
        self.settings.after = after;
        vec![Effect::Save]
    }

    pub fn hear(&mut self, event: &FromLock) -> Vec<Effect> {
        let (FromLock::Returned { secure, .. } | FromLock::Answered { secure, .. }) = *event;
        self.follow_phone(secure);
        match *event {
            FromLock::Returned {
                number, away_ms, ..
            } => {
                self.last_return = Some(number);
                self.returned(away_ms.map(Duration::from_millis))
            }
            FromLock::Answered { passed, .. } => self.answered(passed),
        }
    }

    fn returned(&mut self, away: Option<Duration>) -> Vec<Effect> {
        let was_long = away.is_some_and(|away| away >= self.settings.after.time());
        if self.is_on() && was_long {
            self.is_locked = true;
        }
        // Android 9 and 10 ask on a page of their own, and the return from it comes before its
        // answer. To ask here would repeat each question that the user refuses.
        if self.asked.is_some() {
            return Vec::new();
        }
        self.unlock()
    }

    fn answered(&mut self, passed: bool) -> Vec<Effect> {
        let asked = self.asked.take();
        if !passed || asked.is_none() {
            return Vec::new();
        }
        self.is_locked = false;
        if asked != Some(Asked::TurnOff) {
            return Vec::new();
        }
        self.settings.on = false;
        vec![Effect::Save]
    }

    /// Android asks for the PIN before it lets the user remove it, so a phone without one stays
    /// open.
    fn follow_phone(&mut self, is_secure: bool) {
        self.is_secure = is_secure;
        self.is_locked &= is_secure;
    }

    fn ask(&mut self, why: Asked) -> Vec<Effect> {
        self.asked = Some(why);
        let title = match why {
            Asked::Unlock => UNLOCK_TITLE,
            Asked::TurnOff => TURN_OFF_TITLE,
        };
        vec![Effect::Tell(ToLock::Ask { title })]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASKS_TO_UNLOCK: [Effect; 1] = [Effect::Tell(ToLock::Ask {
        title: UNLOCK_TITLE,
    })];

    fn lock(after: LockAfter) -> AppLock {
        let settings = LockSettings { on: true, after };
        AppLock::new(settings, /* is_secure */ true)
    }

    /// A lock that the user opened.
    fn opened(after: LockAfter) -> AppLock {
        let mut lock = lock(after);
        lock.unlock();
        answer(&mut lock, /* passed */ true);
        assert!(!lock.is_locked());
        lock
    }

    fn answer(lock: &mut AppLock, passed: bool) -> Vec<Effect> {
        lock.hear(&FromLock::Answered {
            passed,
            secure: true,
        })
    }

    fn come_back(lock: &mut AppLock, away: Duration) -> Vec<Effect> {
        lock.hear(&FromLock::Returned {
            number: 1,
            away_ms: Some(away.as_millis().try_into().unwrap()),
            secure: true,
        })
    }

    #[test]
    fn the_app_starts_locked_unless_the_lock_is_off_or_the_phone_has_no_pin() {
        let starts_locked = |on, is_secure| {
            let settings = LockSettings {
                on,
                ..LockSettings::default()
            };
            AppLock::new(settings, is_secure).is_locked()
        };

        assert!(LockSettings::default().on);
        assert!(starts_locked(true, true));
        assert!(!starts_locked(false, true));
        assert!(!starts_locked(true, false));
    }

    #[test]
    fn only_the_fingerprint_or_the_pin_opens_it() {
        let mut lock = lock(LockAfter::Minute);

        assert_eq!(lock.unlock(), ASKS_TO_UNLOCK);
        assert_eq!(answer(&mut lock, /* passed */ false), []);
        assert!(lock.is_locked(), "a refused question leaves it locked");
        answer(&mut lock, /* passed */ true);
        assert!(lock.is_locked(), "an answer to no question opens nothing");

        lock.unlock();
        answer(&mut lock, /* passed */ true);
        assert!(!lock.is_locked());
        assert_eq!(lock.unlock(), [], "an open app asks nothing");
    }

    #[test]
    fn it_locks_again_once_the_user_was_away_for_the_time_chosen() {
        for &after in LockAfter::VARIANTS {
            let mut lock = opened(after);
            if let Some(short) = after.time().checked_sub(Duration::from_millis(1)) {
                assert_eq!(come_back(&mut lock, short), []);
                assert!(!lock.is_locked(), "{after:?}");
            }

            assert_eq!(come_back(&mut lock, after.time()), ASKS_TO_UNLOCK);
            assert!(lock.is_locked(), "{after:?}");
        }
    }

    #[test]
    fn a_question_on_a_page_of_its_own_neither_locks_again_nor_repeats() {
        let mut lock = lock(LockAfter::Leaving);
        lock.unlock();

        assert_eq!(come_back(&mut lock, Duration::from_secs(5)), []);
        answer(&mut lock, /* passed */ false);
        assert!(lock.is_locked());

        lock.unlock();
        come_back(&mut lock, Duration::from_secs(5));
        answer(&mut lock, /* passed */ true);
        assert!(!lock.is_locked());
    }

    #[test]
    fn it_goes_off_only_after_the_fingerprint_and_on_at_once() {
        let mut lock = opened(LockAfter::Minute);

        let asks = [Effect::Tell(ToLock::Ask {
            title: TURN_OFF_TITLE,
        })];
        assert_eq!(lock.toggle(), asks);
        assert_eq!(answer(&mut lock, /* passed */ false), []);
        assert!(lock.is_on());

        lock.toggle();
        assert_eq!(answer(&mut lock, /* passed */ true), [Effect::Save]);
        assert!(!lock.is_on());
        assert_eq!(come_back(&mut lock, Duration::from_hours(2)), []);
        assert!(!lock.is_locked());

        assert_eq!(lock.toggle(), [Effect::Save]);
        assert!(lock.is_on() && !lock.is_locked());
    }

    #[test]
    fn leaving_the_question_before_it_goes_off_still_locks() {
        let mut lock = opened(LockAfter::Minute);
        lock.toggle();
        answer(&mut lock, /* passed */ false);

        assert_eq!(
            come_back(&mut lock, Duration::from_secs(61)),
            ASKS_TO_UNLOCK
        );
        answer(&mut lock, /* passed */ true);
        assert!(lock.is_on(), "the fingerprint opened the app alone");
    }

    #[test]
    fn a_phone_that_lost_its_pin_is_open_until_it_has_one_again() {
        let mut lock = lock(LockAfter::Minute);
        let returned = |secure| FromLock::Returned {
            number: 1,
            away_ms: None,
            secure,
        };

        assert_eq!(lock.hear(&returned(false)), []);
        assert!(!lock.is_locked() && !lock.is_on());

        assert_eq!(lock.hear(&returned(true)), []);
        assert!(lock.is_on(), "the choice is kept");
        assert!(!lock.is_locked());
    }

    #[test]
    fn each_return_is_known_by_its_number_locked_or_not() {
        let mut lock = opened(LockAfter::Minute);
        assert_eq!(lock.last_return(), None);

        for (number, away_ms) in [(4, Some(1_000)), (5, Some(61_000)), (6, None)] {
            lock.hear(&FromLock::Returned {
                number,
                away_ms,
                secure: true,
            });
            assert_eq!(lock.last_return(), Some(number));
        }
    }

    #[test]
    fn what_the_script_says_and_gets_is_pinned() {
        let read = |text: &str| serde_json::from_str::<FromLock>(text).unwrap();
        let written = |command: ToLock| serde_json::to_value(command).unwrap();

        assert_eq!(
            read(r#"{"type":"returned","number":2,"away_ms":61000,"secure":true}"#),
            FromLock::Returned {
                number: 2,
                away_ms: Some(61_000),
                secure: true
            }
        );
        assert_eq!(
            read(r#"{"type":"returned","number":3,"secure":false}"#),
            FromLock::Returned {
                number: 3,
                away_ms: None,
                secure: false
            }
        );
        assert_eq!(
            read(r#"{"type":"answered","passed":true,"secure":true}"#),
            FromLock::Answered {
                passed: true,
                secure: true
            }
        );
        assert_eq!(
            written(ToLock::Ask { title: "A" }),
            serde_json::json!({ "type": "ask", "title": "A" })
        );
        assert_eq!(
            written(ToLock::Guard { on: true }),
            serde_json::json!({ "type": "guard", "on": true })
        );
        assert_eq!(
            written(ToLock::Uncover { number: 2 }),
            serde_json::json!({ "type": "uncover", "number": 2 })
        );
        assert_eq!(
            written(ToLock::Settings),
            serde_json::json!({ "type": "settings" })
        );
    }
}
