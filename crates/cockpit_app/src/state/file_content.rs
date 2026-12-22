//! What the file view says and shows of the file it has: its modes, the agent's own diff of it, the
//! notes over it, and when it was read.

use std::path::Path;
use std::time::{Duration, SystemTime};

use cockpit_protocol::FileEdit;

use super::{FileFreshness, FileUpdate, Reread, ViewMode, file_edits, is_markdown};
use crate::format;
use crate::render::{Diff, Language, MAX_RENDERED_LINES, diff_lines};

/// Unchanged lines kept around each change of the file view's diff.
pub const FILE_DIFF_CONTEXT: usize = 3;

/// Above a diff of the edits after one too large to show.
pub const AFTER_TOO_LARGE_NOTE: &str =
    "An earlier edit of the file is too large to show, so this diff starts after it.";

/// On the first of the edits that another change of the file keeps apart.
pub const APART_HINT: &str =
    "The file changed since these edits, so they no longer line up with it: each shows on its own.";

/// In place of a diff whose edits leave the file as it was.
pub const BACK_TO_BEFORE_NOTE: &str = "The file is back to its text before the edits.";

const LAST_EDIT_TOO_LARGE_NOTE: &str =
    "This agent's last edit of the file is too large to show. Here is its text.";
const NO_EDITS_NOTE: &str =
    "This agent changed the file, but its edits are not available. Here is its text.";
const NOT_CHANGED_NOTE: &str = "This agent did not change the file. Here is its text.";

/// How long "Updated just now" and the changed lines' highlight last after a read again.
const UPDATE_SHOWN_FOR: Duration = Duration::from_secs(10);

/// The modes the file at `path` can show in, with their names.
pub fn modes(path: &Path) -> Vec<(ViewMode, &'static str)> {
    let mut modes = vec![
        (ViewMode::Diff, "Diff"),
        (ViewMode::WholeFile, "Whole file"),
    ];
    if is_markdown(path) {
        modes.push((ViewMode::Preview, "Preview"));
    }
    modes
}

/// The mode the file at `path` shows in. A view left in Preview on another kind of file shows the
/// whole file.
pub fn shown_mode(path: &Path, mode: ViewMode) -> ViewMode {
    if mode == ViewMode::Preview && !is_markdown(path) {
        ViewMode::WholeFile
    } else {
        mode
    }
}

/// What the diff mode shows of the edits an agent made to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentDiff {
    /// No edit can show: the file's text does, under `note`.
    WholeText { note: &'static str },
    /// The edits leave the file as it was ([`BACK_TO_BEFORE_NOTE`]). `after_too_large`: they start
    /// after an edit too large to show ([`AFTER_TOO_LARGE_NOTE`]).
    BackToBefore { after_too_large: bool },
    /// All the edits together, numbered as the file.
    Lines { diff: Diff, after_too_large: bool },
    /// Another change hides where the edits were: each shows on its own, without line numbers.
    Apart {
        diffs: Vec<Diff>,
        after_too_large: bool,
    },
}

/// The diff of `edits`, an agent's edits of a file whose text is now `text`. `changed` says whether
/// the agent changed the file, even with no edit to show.
pub fn agent_diff(
    text: &str,
    edits: &[FileEdit],
    changed: bool,
    language: Option<Language>,
) -> AgentDiff {
    let shown = file_edits::after_too_large(edits);
    let after_too_large = shown.len() < edits.len();
    if shown.is_empty() {
        let note = if after_too_large {
            LAST_EDIT_TOO_LARGE_NOTE
        } else if changed {
            NO_EDITS_NOTE
        } else {
            NOT_CHANGED_NOTE
        };
        return AgentDiff::WholeText { note };
    }
    let edits: Vec<&FileEdit> = shown.iter().collect();
    if let Some(original) = file_edits::original_text(text, &edits) {
        let diff = diff_lines(
            &original,
            text,
            language,
            FILE_DIFF_CONTEXT,
            1,
            MAX_RENDERED_LINES,
        );
        return if diff.rows.is_empty() {
            AgentDiff::BackToBefore { after_too_large }
        } else {
            AgentDiff::Lines {
                diff,
                after_too_large,
            }
        };
    }
    // The edits share the cap.
    let mut left = MAX_RENDERED_LINES;
    let diffs = shown
        .iter()
        .map(|edit| {
            let diff = diff_lines(
                &edit.old_text,
                &edit.new_text,
                language,
                FILE_DIFF_CONTEXT,
                1,
                left,
            );
            left = left.saturating_sub(diff.rows.len());
            diff
        })
        .collect();
    AgentDiff::Apart {
        diffs,
        after_too_large,
    }
}

/// Whether the agent changed the file, with how many edits when they are known.
pub fn agent_note(edits: usize, changed: bool) -> String {
    if edits > 0 {
        format!(
            "Changed by {} of this agent.",
            format::count(edits, "edit", "edits")
        )
    } else if changed {
        "Changed by this agent.".to_owned()
    } else {
        "This agent did not change the file.".to_owned()
    }
}

/// Above a file found in place of `from`, which the agent changed.
pub fn moved_note(from: &str) -> String {
    format!(
        "{from} is no longer where this agent changed it. Here is the file of that name in its checkout, where it may have moved."
    )
}

/// In place of a file that is not there. `sentence` is the daemon's. `changed`: the agent changed
/// the file, and the daemon looked where it may have moved it.
pub fn missing_note(sentence: &str, changed: bool) -> String {
    if changed {
        format!(
            "{sentence}. This agent changed it, then moved or deleted it, and no file of its name was found where it may have moved."
        )
    } else {
        format!("{sentence}.")
    }
}

/// In place of a file the daemon could not read.
pub fn unread_note(error: &str) -> String {
    format!("Cannot read the file: {error}")
}

/// Above the `count` files that `name` may stand for. `moved`: the agent changed a file of that
/// name, gone from its path, and they are the files of its name in its checkout.
pub fn choices_heading(name: &str, count: usize, moved: bool) -> String {
    if moved {
        format!(
            "{name} is no longer where this agent changed it. {count} files in its checkout have its name, and it may have moved to one. Pick one:"
        )
    } else {
        format!("{count} files end with {name}. Pick one:")
    }
}

/// The title of one of the edits that show on their own, `index` from 0.
pub fn edit_title(index: usize, count: usize) -> String {
    format!("Edit {} of {count}", index + 1)
}

/// How fresh the shown text is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadState {
    /// It is being read again.
    Reading,
    /// A read again just changed it.
    Updated,
    /// "Read at 15:04:05, 2 min ago".
    ReadAt(String),
}

impl ReadState {
    /// `None` before the first read ended.
    pub fn of(freshness: &FileFreshness, now: SystemTime) -> Option<Self> {
        if freshness.reread != Reread::Idle {
            return Some(Self::Reading);
        }
        let update = freshness.update.as_ref();
        if update.is_some_and(|update| is_recent(update, now)) {
            return Some(Self::Updated);
        }
        let read_at = freshness.read_at?;
        let time = format::time_of_day(read_at)?;
        let ago = format::ago(read_at, now);
        Some(Self::ReadAt(if ago == format::NOW {
            format!("Read at {time}")
        } else {
            format!("Read at {time}, {ago}")
        }))
    }

    pub fn words(&self) -> &str {
        match self {
            Self::Reading => "Reading…",
            Self::Updated => "Updated just now",
            Self::ReadAt(words) => words,
        }
    }
}

/// Whether `update` came less than `UPDATE_SHOWN_FOR` before `now`.
pub fn is_recent(update: &FileUpdate, now: SystemTime) -> bool {
    update
        .at
        .to_system_time()
        .and_then(|at| now.duration_since(at).ok())
        .is_some_and(|age| age < UPDATE_SHOWN_FOR)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use cockpit_protocol::{EditTexts, Timestamp};

    use super::*;

    fn edit(old_text: &str, new_text: &str) -> FileEdit {
        FileEdit {
            path: "/work/tides/src/tz.rs".into(),
            old_text: old_text.to_owned(),
            new_text: new_text.to_owned(),
            texts: EditTexts::Kept,
        }
    }

    fn too_large() -> FileEdit {
        FileEdit {
            texts: EditTexts::TooLarge,
            ..edit("", "")
        }
    }

    #[test]
    fn the_edits_show_as_one_diff_of_the_file() {
        let edits = [edit("one", "two"), edit("two", "three")];

        let AgentDiff::Lines {
            diff,
            after_too_large,
        } = agent_diff("a\nthree\nb\n", &edits, true, None)
        else {
            panic!("the edits line up with the file");
        };

        assert_eq!((diff.added, diff.removed), (1, 1));
        assert!(!after_too_large);
    }

    #[test]
    fn edits_that_no_longer_line_up_show_one_by_one() {
        let edits = [edit("one", "two"), edit("three", "four")];

        let diff = agent_diff("rewritten\n", &edits, true, None);

        let AgentDiff::Apart { diffs, .. } = diff else {
            panic!("the edits do not line up with the file");
        };
        assert_eq!(diffs.len(), 2);
    }

    #[test]
    fn edits_that_undo_each_other_leave_the_file_as_it_was() {
        let edits = [too_large(), edit("one", "two"), edit("two", "one")];

        assert_eq!(
            agent_diff("one\n", &edits, true, None),
            AgentDiff::BackToBefore {
                after_too_large: true
            }
        );
    }

    #[test]
    fn without_an_edit_to_show_the_text_does_and_a_note_says_why() {
        let note = |edits: &[FileEdit], changed| match agent_diff("one\n", edits, changed, None) {
            AgentDiff::WholeText { note } => note,
            other => panic!("{other:?}"),
        };

        assert_eq!(note(&[], false), NOT_CHANGED_NOTE);
        assert_eq!(note(&[], true), NO_EDITS_NOTE);
        assert_eq!(note(&[too_large()], true), LAST_EDIT_TOO_LARGE_NOTE);
    }

    #[test]
    fn only_markdown_has_a_preview() {
        let names = |path: &str| -> Vec<&str> {
            modes(Path::new(path))
                .into_iter()
                .map(|(_, name)| name)
                .collect()
        };

        assert_eq!(names("src/tz.rs"), ["Diff", "Whole file"]);
        assert_eq!(names("README.md"), ["Diff", "Whole file", "Preview"]);
        assert_eq!(
            shown_mode(Path::new("src/tz.rs"), ViewMode::Preview),
            ViewMode::WholeFile
        );
        assert_eq!(
            shown_mode(Path::new("README.md"), ViewMode::Preview),
            ViewMode::Preview
        );
    }

    #[test]
    fn the_notes_say_what_the_agent_did_to_the_file() {
        assert_eq!(agent_note(1, true), "Changed by 1 edit of this agent.");
        assert_eq!(agent_note(0, true), "Changed by this agent.");
        assert_eq!(agent_note(0, false), "This agent did not change the file.");
        assert_eq!(
            missing_note("/work/a.rs does not exist", false),
            "/work/a.rs does not exist."
        );
        assert_eq!(
            choices_heading("lib.rs", 2, false),
            "2 files end with lib.rs. Pick one:"
        );
        assert_eq!(edit_title(0, 3), "Edit 1 of 3");
    }

    #[test]
    fn the_text_is_being_read_just_updated_or_read_a_while_ago() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let ago = |seconds| Timestamp::from_system_time(now - Duration::from_secs(seconds));
        let read = |seconds| FileFreshness {
            read_at: ago(seconds),
            ..FileFreshness::default()
        };
        let updated = |seconds| FileFreshness {
            update: ago(seconds).map(|at| FileUpdate {
                at,
                serial: 0,
                lines: BTreeSet::new(),
            }),
            ..read(seconds)
        };
        let reading = FileFreshness {
            reread: Reread::Wanted,
            ..read(120)
        };

        assert_eq!(ReadState::of(&FileFreshness::default(), now), None);
        assert_eq!(ReadState::of(&reading, now), Some(ReadState::Reading));
        assert_eq!(ReadState::of(&updated(9), now), Some(ReadState::Updated));
        let read_words = |freshness| match ReadState::of(&freshness, now) {
            Some(ReadState::ReadAt(words)) => words,
            other => panic!("{other:?}"),
        };
        assert!(read_words(updated(120)).ends_with(", 2 min ago"));
        assert!(!read_words(read(1)).contains("ago"));
    }
}
