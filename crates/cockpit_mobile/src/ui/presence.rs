//! Keeps a closed screen or menu in the page while its exit animation plays. Dioxus removes an
//! element at once, so the element stays, marked `leaving`, for `EXIT`. The state closes at once: a
//! leaving element is inert.

use std::time::Duration;

use dioxus::prelude::*;

/// At least the stylesheet's `--motion-out`, which every exit animation lasts.
pub(super) const EXIT: Duration = Duration::from_millis(160);

/// What to draw while a value is open or leaving.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown<T> {
    pub value: T,
    /// Closed: the element plays its exit animation and takes no input.
    pub leaving: bool,
    /// Counts the openings. As a key, it makes a reopened element mount afresh.
    pub opening: u32,
}

#[derive(Debug, Clone, PartialEq)]
enum Phase<T> {
    Hidden,
    Open(T),
    /// `timer` names the wait that ends it.
    Leaving {
        value: T,
        timer: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct PresenceState<T> {
    phase: Phase<T>,
    openings: u32,
    timers: u32,
}

impl<T> Default for PresenceState<T> {
    fn default() -> Self {
        Self {
            phase: Phase::Hidden,
            openings: 0,
            timers: 0,
        }
    }
}

impl<T: Clone> PresenceState<T> {
    /// Follows `current`, the value the state holds now, given the last wait that ended. Returns
    /// the wait to start when the value starts leaving.
    fn update(&mut self, current: Option<T>, ended: u32) -> Option<u32> {
        let phase = std::mem::replace(&mut self.phase, Phase::Hidden);
        let (next, timer) = match (current, phase) {
            (Some(value), Phase::Open(_)) => (Phase::Open(value), None),
            (Some(value), Phase::Hidden | Phase::Leaving { .. }) => {
                self.openings = self.openings.wrapping_add(1);
                (Phase::Open(value), None)
            }
            (None, Phase::Open(value)) => {
                self.timers = self.timers.wrapping_add(1);
                let timer = self.timers;
                (Phase::Leaving { value, timer }, Some(timer))
            }
            (None, Phase::Leaving { timer, .. }) if timer == ended => (Phase::Hidden, None),
            (None, leaving @ Phase::Leaving { .. }) => (leaving, None),
            (None, Phase::Hidden) => (Phase::Hidden, None),
        };
        self.phase = next;
        timer
    }

    fn shown(&self) -> Option<Shown<T>> {
        let (value, leaving) = match &self.phase {
            Phase::Hidden => return None,
            Phase::Open(value) => (value.clone(), false),
            Phase::Leaving { value, .. } => (value.clone(), true),
        };
        Some(Shown {
            value,
            leaving,
            opening: self.openings,
        })
    }
}

/// `current` while it is `Some`, then its last value, leaving, for `EXIT`.
pub fn use_presence<T: Clone + 'static>(current: Option<T>) -> Option<Shown<T>> {
    let mut presence = use_hook(|| CopyValue::new(PresenceState::<T>::default()));
    let mut ended = use_signal(|| 0_u32);
    // Read on every render, so that the end of a wait renders the component again.
    let last_ended = ended();
    let timer = presence.with_mut(|presence| presence.update(current, last_ended));
    if let Some(timer) = timer {
        spawn(async move {
            tokio::time::sleep(EXIT).await;
            ended.set(timer);
        });
    }
    presence.read().shown()
}

/// The last `Some` that `current` was: what an element that leaves goes on showing once the state
/// no longer holds it.
pub fn use_last<T: Clone + 'static>(current: Option<T>) -> Option<T> {
    let mut last = use_hook(|| CopyValue::new(None));
    if current.is_some() {
        last.set(current);
    }
    last.cloned()
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::CARD_EXIT;

    use super::*;

    #[test]
    fn the_exits_last_at_least_the_stylesheet_exit_animation() {
        use crate::app::STYLESHEET;
        const TOKEN: &str = "--motion-out:";

        let declared = STYLESHEET
            .lines()
            .find_map(|line| line.trim().strip_prefix(TOKEN))
            .and_then(|value| value.trim().strip_suffix("ms;"))
            .and_then(|millis| millis.parse::<u64>().ok());

        for exit in [EXIT, CARD_EXIT] {
            assert!(
                declared.is_some_and(|millis| Duration::from_millis(millis) <= exit),
                "`{TOKEN}` is {declared:?} ms, over the {exit:?} the element stays"
            );
        }
    }

    #[test]
    fn a_closed_value_leaves_until_its_wait_ends() {
        let mut presence = PresenceState::default();

        assert_eq!(presence.update(Some("open"), 0), None);
        let timer = presence.update(None, 0);
        let leaving = presence.shown().unwrap();
        assert_eq!((leaving.value, leaving.leaving), ("open", true));
        assert_eq!(presence.update(None, 0), None);
        assert!(presence.shown().is_some());
        presence.update(None, timer.unwrap());

        assert_eq!(presence.shown(), None);
    }

    #[test]
    fn a_value_reopened_meanwhile_is_another_opening() {
        let mut presence = PresenceState::default();
        presence.update(Some("first"), 0);
        let first = presence.shown().unwrap().opening;
        let timer = presence.update(None, 0).unwrap();

        presence.update(Some("second"), 0);
        presence.update(Some("second"), timer);

        let shown = presence.shown().unwrap();
        assert_eq!((shown.value, shown.leaving), ("second", false));
        assert_ne!(shown.opening, first);
    }
}
