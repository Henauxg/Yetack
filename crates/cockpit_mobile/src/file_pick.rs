//! What the user picked in the file on the screen: whole lines, or words that Android's own
//! selection holds.

use std::path::Path;

use cockpit_app::state::file_quotes::{self, LinePick};

/// One file's, in one mode, while its screen shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilePick {
    /// A long press selects words. Otherwise it picks its line.
    words: bool,
    lines: Option<LinePick>,
    /// The lines whose text the page selects on the switch to words.
    selects: Option<LinePick>,
}

impl FilePick {
    pub fn new(path: &Path) -> Self {
        Self {
            words: file_quotes::starts_with_words(path),
            lines: None,
            selects: None,
        }
    }

    pub fn by_words(self) -> bool {
        self.words
    }

    pub fn lines(self) -> Option<LinePick> {
        self.lines
    }

    pub fn selects(self) -> Option<LinePick> {
        self.selects
    }

    /// Picks whole lines: a long press on one, or "Lines" over selected words.
    pub fn pick(&mut self, lines: LinePick) {
        *self = Self {
            words: false,
            lines: Some(lines),
            selects: None,
        };
    }

    /// A tap on `line`, which moves the end of the pick there. With nothing picked, it does nothing.
    pub fn tap(&mut self, line: u32) {
        self.lines = self.lines.map(|lines| lines.up_to(line));
    }

    pub fn clear(&mut self) {
        self.lines = None;
    }

    /// "Select text": the picked lines become a selection of words.
    pub fn select_text(&mut self) {
        *self = Self {
            words: true,
            lines: None,
            selects: self.lines,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tap_moves_the_end_of_a_pick_and_starts_none() {
        let mut pick = FilePick::new(Path::new("src/tz.rs"));

        pick.tap(4);
        assert_eq!(pick.lines(), None);
        pick.pick(LinePick::one(41));
        pick.tap(43);

        assert_eq!(pick.lines(), Some(LinePick::between(41, 43)));
        pick.clear();
        assert_eq!(pick.lines(), None);
        assert!(!pick.by_words());
    }

    #[test]
    fn picked_lines_turn_into_words_and_back() {
        let mut pick = FilePick::new(Path::new("src/tz.rs"));
        let lines = LinePick::between(41, 43);
        pick.pick(lines);

        pick.select_text();
        assert!(pick.by_words());
        assert_eq!((pick.lines(), pick.selects()), (None, Some(lines)));

        pick.pick(lines);
        assert!(!pick.by_words());
        assert_eq!((pick.lines(), pick.selects()), (Some(lines), None));
    }

    #[test]
    fn prose_starts_with_words() {
        assert!(FilePick::new(Path::new("docs/tides.md")).by_words());
    }
}
