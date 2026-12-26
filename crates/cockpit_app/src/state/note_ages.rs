//! How long a note stays that goes by itself.

use std::collections::BTreeMap;
use std::time::Duration;

/// How long a note stays that is no error.
pub const NOTE_LIFE: Duration = Duration::from_secs(8);

/// How long each note that goes by itself has been there.
#[derive(Debug, Default)]
pub struct NoteAges(BTreeMap<u32, Duration>);

impl NoteAges {
    /// Adds `elapsed` to the age of each note of `passing`, those that go by themselves, and
    /// returns the ones whose time is over.
    pub fn grow(&mut self, passing: impl IntoIterator<Item = u32>, elapsed: Duration) -> Vec<u32> {
        let mut ages = BTreeMap::new();
        let mut over = Vec::new();
        for id in passing {
            let age = self.of(id).saturating_add(elapsed);
            if age >= NOTE_LIFE {
                over.push(id);
            }
            ages.insert(id, age);
        }
        self.0 = ages;
        over
    }

    pub fn of(&self, id: u32) -> Duration {
        self.0.get(&id).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_goes_once_its_time_is_over_and_is_forgotten() {
        let step = Duration::from_millis(100);
        let mut ages = NoteAges::default();

        let early = ages.grow([2], NOTE_LIFE.checked_sub(step).unwrap());
        let paused = ages.grow([2], Duration::ZERO);
        let late = ages.grow([2, 3], step);
        ages.grow([3], step);

        assert!(early.is_empty());
        assert!(paused.is_empty());
        assert_eq!(late, [2]);
        assert_eq!(ages.of(2), Duration::ZERO, "a note that went is forgotten");
        assert_eq!(ages.of(3), step * 2);
    }
}
