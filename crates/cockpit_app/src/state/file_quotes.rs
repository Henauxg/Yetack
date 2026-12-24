//! Quotes of a file's lines: the lines picked in a file view, the passage a reply to them quotes,
//! and where a file's quotes show in it.

use std::path::Path;

use cockpit_protocol::AgentId;
use serde::Deserialize;

use super::app_state::AppState;
use super::docks::{Dock, TabKey};
use super::drafts::Drafts;
use super::quotes::{self, FileLines, NumberedPassage, Passage, QuoteId, QuotePlace};
use super::ui_state::ViewMode;
use super::utf16_offset::Utf16Offset;
use super::{file_content, pages, terminals};
use crate::render::{DiffRow, Language};

/// What a selection of words quotes. Each app joins it in front of its file view's script.
pub const SELECTED_WORDS_SCRIPT: &str = include_str!("file_quotes/selected_words.js");

/// Stands for the lines a diff leaves out inside a quote.
const LEFT_OUT: &str = "…";

/// Whether a passage of the file at `path` starts as a selection of words, not as whole lines: a
/// line of prose can be a paragraph.
pub fn starts_with_words(path: &Path) -> bool {
    !is_code(path)
}

fn is_code(path: &Path) -> bool {
    let markdown = Language::from_tag("markdown");
    let language = Language::from_path(path);
    language.is_some() && language != markdown
}

/// Whole lines picked in a file: the first one chosen, and the one chosen last, on either side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinePick {
    from: u32,
    to: u32,
}

impl LinePick {
    pub fn one(line: u32) -> Self {
        Self {
            from: line,
            to: line,
        }
    }

    pub fn between(from: u32, to: u32) -> Self {
        Self { from, to }
    }

    /// The lines from the first one chosen up to `line`, which makes the pick longer or shorter.
    pub fn up_to(self, line: u32) -> Self {
        Self {
            from: self.from,
            to: line,
        }
    }

    pub fn first(self) -> u32 {
        self.from.min(self.to)
    }

    pub fn last(self) -> u32 {
        self.from.max(self.to)
    }

    pub fn contains(self, line: u32) -> bool {
        (self.first()..=self.last()).contains(&line)
    }

    /// "Line 41" or "Lines 41–43".
    pub fn words(self) -> String {
        if self.from == self.to {
            format!("Line {}", self.from)
        } else {
            format!("Lines {}–{}", self.first(), self.last())
        }
    }
}

/// A line of the file as it is now.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileLine {
    pub number: u32,
    pub text: String,
}

/// The lines of the file as it is now among `rows`. A diff's removed lines are not.
pub fn file_lines<'rows>(rows: impl IntoIterator<Item = &'rows DiffRow>) -> Vec<FileLine> {
    rows.into_iter()
        .filter_map(|row| match row {
            DiffRow::Line(line) => Some(FileLine {
                number: line.new_number?,
                text: line
                    .segments
                    .iter()
                    .map(|segment| segment.text.as_str())
                    .collect(),
            }),
            DiffRow::Folded { .. } => None,
        })
        .collect()
}

/// The lines of a whole file.
pub fn text_lines(text: &str) -> Vec<FileLine> {
    (1..)
        .zip(text.lines())
        .map(|(number, text)| FileLine {
            number,
            text: text.to_owned(),
        })
        .collect()
}

/// The passage a reply to the `pick`ed ones of `lines` quotes, or `None` when none of them shows.
pub fn lines_passage(path: &Path, lines: &[FileLine], pick: LinePick) -> Option<Passage> {
    let picked: Vec<&FileLine> = lines
        .iter()
        .filter(|line| pick.contains(line.number))
        .collect();
    let (first, last) = (picked.first()?.number, picked.last()?.number);
    let raw: Vec<&str> = picked.iter().map(|line| line.text.as_str()).collect();
    let indent = common_indent(&raw);
    let mut text = Vec::with_capacity(picked.len());
    let mut before = None;
    for line in &picked {
        if before.is_some_and(|before: u32| before + 1 != line.number) {
            text.push(LEFT_OUT);
        }
        before = Some(line.number);
        text.push(line.text.get(indent..).unwrap_or_default());
    }
    Some(Passage {
        anchor: QuotePlace::File(FileLines {
            path: path.to_owned(),
            first,
            last,
            words: None,
        }),
        raw: raw.join("\n"),
        text: text.join("\n"),
        code: is_code(path),
    })
}

/// How many bytes of white space every line that holds text starts with.
fn common_indent(lines: &[&str]) -> usize {
    let mut texts = lines.iter().filter(|line| !line.trim().is_empty());
    let Some(first) = texts.next() else {
        return 0;
    };
    let indent = first
        .get(..first.len() - first.trim_start().len())
        .unwrap_or_default();
    texts.fold(indent.len(), |shared, line| {
        let same = indent
            .char_indices()
            .zip(line.chars())
            .find(|((_, left), right)| left != right)
            .map_or(indent.len().min(line.len()), |((at, _), _)| at);
        shared.min(same)
    })
}

/// The passage a reply to words selected in the file at `path` quotes: from `start` in the line
/// `pick` starts with, to `end` in the one it ends with. `text` is what the page selected.
pub fn words_passage(
    path: &Path,
    pick: LinePick,
    (start, end): (Utf16Offset, Utf16Offset),
    text: String,
) -> Passage {
    Passage {
        anchor: QuotePlace::File(FileLines {
            path: path.to_owned(),
            first: pick.first(),
            last: pick.last(),
            words: Some((start, end)),
        }),
        raw: text.clone(),
        text,
        code: is_code(path),
    }
}

/// A quote of the shown file, or the passage of it being commented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMark {
    /// `None` for a passage whose comment is being written, which is no quote yet.
    pub quote: Option<QuoteId>,
    pub number: usize,
    /// Where it is among the lines as they are now.
    pub lines: LinePick,
    /// The comment field is on it.
    pub editing: bool,
}

/// `agent`'s quotes of the file at `path`, among its `lines` as they are now. A quote whose text is
/// gone from them has no mark.
pub fn marks(drafts: &Drafts, agent: AgentId, path: &Path, lines: &[FileLine]) -> Vec<FileMark> {
    quotes::numbered(drafts, agent)
        .into_iter()
        .filter_map(|numbered| {
            let NumberedPassage {
                quote,
                number,
                passage,
                editing,
            } = numbered;
            let place = passage.anchor.file().filter(|place| place.path == path)?;
            Some(FileMark {
                quote,
                number,
                lines: find(place, &passage.raw, lines)?,
                editing,
            })
        })
        .collect()
}

/// The dock that shows the comment field of a passage of `agent`'s file at `path`: a file can show
/// in two at once. The one the file actions act on comes first. `None` while no dock shows the
/// file's lines.
pub fn field_dock(state: &AppState, agent: AgentId, path: &Path) -> Option<Dock> {
    let shows = |dock: &Dock| shows_lines(state, agent, *dock, path);
    Some(state.ui.active_files_dock(agent))
        .filter(shows)
        .or_else(|| state.ui.docks_of(agent).into_iter().find(shows))
}

/// Whether `dock` has the lines of `agent`'s file at `path` on screen, as the file is now.
fn shows_lines(state: &AppState, agent: AgentId, dock: Dock, path: &Path) -> bool {
    let on_screen = match dock {
        Dock::Side | Dock::Bottom => state.ui.selected == Some(agent),
        // It shows any agent's file, and `shown_tab` tells which.
        Dock::Window(_) => true,
    };
    let shown = terminals::shown_tab(state, agent, dock);
    on_screen
        && pages::shown_page(state, dock).is_none()
        && shown == Some(TabKey::File(path.to_owned()))
        && state.ui.file_view_in(agent, dock).is_some_and(|view| {
            view.shown_commit().is_none()
                && file_content::shown_mode(path, view.mode) != ViewMode::Preview
        })
}

/// The agent whose comment field is on screen: in the chat, or in a file's view.
pub fn shown_field(state: &AppState, drafts: &Drafts) -> Option<AgentId> {
    let agent = drafts.quote_editor.as_ref()?.agent;
    let editing = quotes::numbered(drafts, agent)
        .into_iter()
        .find(|numbered| numbered.editing)?;
    let shows = match editing.passage.anchor.file() {
        Some(lines) => field_dock(state, agent, &lines.path).is_some(),
        None => state.ui.selected == Some(agent),
    };
    shows.then_some(agent)
}

/// Where the text quoted from `place` is in `lines`: the nearest place to where it was, as the
/// agent may have changed the file since.
fn find(place: &FileLines, raw: &str, lines: &[FileLine]) -> Option<LinePick> {
    let wanted: Vec<&str> = raw.split('\n').collect();
    let whole = place.words.is_none();
    let (at, _) = lines
        .windows(wanted.len())
        .enumerate()
        .filter(|(_, shown)| holds(shown, &wanted, whole))
        .min_by_key(|(_, shown)| {
            shown
                .first()
                .map_or(u32::MAX, |line| line.number.abs_diff(place.first))
        })?;
    let found = lines.get(at..at + wanted.len())?;
    Some(LinePick::between(
        found.first()?.number,
        found.last()?.number,
    ))
}

/// Whether `shown` holds the lines `wanted`: `whole` ones, or words from inside the first one to
/// inside the last one.
fn holds(shown: &[FileLine], wanted: &[&str], whole: bool) -> bool {
    let last = wanted.len() - 1;
    shown
        .iter()
        .zip(wanted)
        .enumerate()
        .all(|(at, (line, wanted))| {
            let text = line.text.as_str();
            match (at == 0, at == last) {
                _ if whole => text == *wanted,
                (true, true) => text.contains(wanted),
                (true, false) => text.ends_with(wanted),
                (false, true) => text.starts_with(wanted),
                (false, false) => text == *wanted,
            }
        })
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::AgentStatus;

    use super::*;
    use crate::prefs::CommentPlacement;
    use crate::render;
    use crate::state::actions;
    use crate::state::fixtures::{state_with, summary};

    const CODE: &str = "impl Station {\n    fn offset(&self) -> i32 {\n        let zone = self.zone;\n\n        zone.minutes()\n    }\n}\n";

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn path() -> &'static Path {
        Path::new("src/tz.rs")
    }

    fn lines(text: &str) -> Vec<FileLine> {
        let rows: Vec<DiffRow> = render::plain_lines(text, None, 1, 100)
            .rows
            .into_iter()
            .map(DiffRow::Line)
            .collect();
        file_lines(&rows)
    }

    fn shown(marks: &[FileMark]) -> Vec<(usize, u32, u32, bool)> {
        marks
            .iter()
            .map(|mark| {
                let FileMark { number, lines, .. } = mark;
                (*number, lines.first(), lines.last(), mark.editing)
            })
            .collect()
    }

    #[test]
    fn prose_starts_with_words_and_code_with_lines() {
        for prose in ["docs/tides.md", "notes.txt", "LICENSE"] {
            assert!(starts_with_words(Path::new(prose)), "{prose}");
        }
        for code in ["src/tz.rs", "Makefile", "data.json"] {
            assert!(!starts_with_words(Path::new(code)), "{code}");
        }
    }

    #[test]
    fn a_pick_grows_and_shrinks_on_both_sides_of_its_first_line() {
        let pick = LinePick::one(41);

        assert_eq!(pick.words(), "Line 41");
        assert_eq!(pick.up_to(43).words(), "Lines 41–43");
        assert_eq!(pick.up_to(43).up_to(42).words(), "Lines 41–42");
        assert_eq!(pick.up_to(43).up_to(39).words(), "Lines 39–41");
    }

    #[test]
    fn picked_lines_are_quoted_without_the_indent_they_share() {
        let passage = lines_passage(path(), &lines(CODE), LinePick::between(5, 3)).unwrap();

        assert_eq!(passage.label(), "src/tz.rs:3-5");
        assert_eq!(passage.text, "let zone = self.zone;\n\nzone.minutes()");
        assert!(passage.raw.starts_with("        let zone"));
        assert!(passage.code);
    }

    #[test]
    fn the_shared_indent_never_cuts_a_character() {
        assert_eq!(common_indent(&["\u{2003}\u{2003}a", "\u{2003} b"]), 3);
        assert_eq!(common_indent(&["\ta", "    b"]), 0);
        assert_eq!(common_indent(&["", "  "]), 0);
    }

    #[test]
    fn a_diffs_quote_leaves_out_removed_lines_and_says_where_others_are_missing() {
        let mut after = CODE.lines().collect::<Vec<_>>();
        after[0] = "impl Port {";
        after[6] = "} // end";
        let after = after.join("\n");
        let diff = render::diff_lines(CODE, &after, None, 0, 1, 100);

        let passage =
            lines_passage(path(), &file_lines(&diff.rows), LinePick::between(1, 7)).unwrap();

        assert_eq!(passage.text, "impl Port {\n…\n} // end");
    }

    #[test]
    fn a_files_text_has_the_lines_its_rows_show() {
        assert_eq!(text_lines(CODE), lines(CODE));
    }

    #[test]
    fn lines_that_do_not_show_make_no_passage() {
        assert_eq!(lines_passage(path(), &lines(CODE), LinePick::one(90)), None);
    }

    #[test]
    fn a_quotes_mark_follows_its_lines_when_the_file_changes() {
        let mut drafts = Drafts::default();
        let passage = lines_passage(path(), &lines(CODE), LinePick::between(2, 3)).unwrap();
        quotes::start(&mut drafts, agent(), passage);
        assert_eq!(
            shown(&marks(&drafts, agent(), path(), &lines(CODE))),
            [(1, 2, 3, true)]
        );
        quotes::commit(&mut drafts, CommentPlacement::Hidden);

        let moved = lines(&format!("use std::fmt;\n\n{CODE}"));

        assert_eq!(
            shown(&marks(&drafts, agent(), path(), &moved)),
            [(1, 4, 5, false)]
        );
        assert_eq!(marks(&drafts, agent(), path(), &lines("gone\n")), []);
        let other = Path::new("src/port.rs");
        assert_eq!(marks(&drafts, agent(), other, &lines(CODE)), []);
    }

    #[test]
    fn a_files_comment_field_shows_where_its_lines_do() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        state.ui.selected = Some(agent());
        let mut drafts = Drafts::default();
        let page = Path::new("docs/tides.md");
        let passage = lines_passage(page, &text_lines("the tide\n"), LinePick::one(1)).unwrap();
        quotes::start(&mut drafts, agent(), passage);
        assert_eq!(shown_field(&state, &drafts), None, "no file shows");

        actions::open_file(&mut state, agent(), page.to_owned(), None);
        let rendered = shown_field(&state, &drafts);
        actions::set_view_mode(&mut state, agent(), ViewMode::WholeFile);
        let whole = field_dock(&state, agent(), page);
        actions::open_file(&mut state, agent(), path().to_owned(), None);
        let other_file = shown_field(&state, &drafts);
        actions::open_file(&mut state, agent(), page.to_owned(), Some(1));
        let again = shown_field(&state, &drafts);
        state.ui.selected = Some(AgentId::new(2));
        let other_agent = shown_field(&state, &drafts);

        assert_eq!(rendered, None, "a rendered page has no lines");
        assert_eq!(whole, Some(Dock::Side));
        assert_eq!(other_file, None);
        assert_eq!(again, Some(agent()));
        assert_eq!(other_agent, None);
    }

    #[test]
    fn a_window_shows_the_comment_field_of_an_agent_that_is_not_selected() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        state.ui.selected = Some(agent());
        let mut drafts = Drafts::default();
        let passage = lines_passage(path(), &lines(CODE), LinePick::one(2)).unwrap();
        quotes::start(&mut drafts, agent(), passage);
        actions::open_file(&mut state, agent(), path().to_owned(), None);
        let window = actions::pop_out_file(&mut state, agent(), path()).unwrap();

        state.ui.selected = Some(AgentId::new(2));

        assert_eq!(
            field_dock(&state, agent(), path()),
            Some(Dock::Window(window))
        );
        assert_eq!(shown_field(&state, &drafts), Some(agent()));
    }

    #[test]
    fn words_are_found_inside_their_lines_the_nearest_first() {
        let mut drafts = Drafts::default();
        let text = "the tide\na tide of\nwords, the tide\n";
        let words = |line: u32, last: u32, text: &str| {
            words_passage(
                Path::new("notes.txt"),
                LinePick::between(line, last),
                (Utf16Offset::new(2), Utf16Offset::new(5)),
                text.to_owned(),
            )
        };
        quotes::start(&mut drafts, agent(), words(2, 3, "tide of\nwords"));
        quotes::commit(&mut drafts, CommentPlacement::Hidden);
        quotes::start(&mut drafts, agent(), words(3, 3, "tide"));
        quotes::commit(&mut drafts, CommentPlacement::Hidden);

        let marks = marks(&drafts, agent(), Path::new("notes.txt"), &lines(text));

        assert_eq!(shown(&marks), [(1, 2, 3, false), (2, 3, 3, false)]);
    }
}
