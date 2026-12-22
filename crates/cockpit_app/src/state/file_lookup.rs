//! What the file view says of a name it found no file for, and of several files git ignores that
//! end with it: where the lookup looked, and the next step.

use std::path::Path;
use std::time::{Duration, SystemTime};

use cockpit_protocol::{FoundFile, IgnoredSearch, IgnoredSearched};

use super::{IgnoredSearchRun, NotFound, file_edits};
use crate::format;
use crate::path_style::PathStyle;

/// Where the lookup looked, and what it says about it. The card keeps its four checks in every
/// state, so that it does not jump: only the last one changes.
#[derive(Debug)]
pub struct Card {
    pub lead: String,
    pub checks: [Check; 4],
    /// The tile shows a file instead of the search icon: the search of all the ignored files is
    /// done.
    pub nowhere: bool,
    pub next: Next,
}

#[derive(Debug)]
pub struct Check {
    pub mark: Mark,
    pub text: String,
}

impl Check {
    fn done(text: &str) -> Self {
        Self {
            mark: Mark::Done,
            text: text.to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Done,
    NotYet,
    Running,
    /// Done in part: the search ran out of time.
    Partly,
}

/// The card's main button. After a search cut short, "Ask the agent" comes beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    SearchAll,
    Stop,
    Ask,
    SearchLonger,
}

const AGENT_FILES: &str = "The agent's folder and files";
const TRACKED: &str = "Files git tracks";
const NEAR_IGNORED: &str = "Top two levels of each git-ignored folder";
const ALL_IGNORED: &str = "All git-ignored files";

impl Card {
    pub fn of(not_found: &NotFound, now: SystemTime) -> Self {
        let (lead, last, nowhere, next) = match (not_found.search, not_found.searched) {
            (Some(IgnoredSearchRun { level, since, .. }), _) => {
                let ran = format::duration(format::since(since, now));
                let limit = level
                    .full_search_time()
                    .map(|limit| format!(" of {}", format::duration(limit)))
                    .unwrap_or_default();
                let last = Check {
                    mark: Mark::Running,
                    text: format!("{ALL_IGNORED} · {ran}{limit}"),
                };
                (
                    "Searching the ignored files…".to_owned(),
                    last,
                    false,
                    Next::Stop,
                )
            }
            (None, IgnoredSearched::Quick) => {
                let last = Check {
                    mark: Mark::NotYet,
                    text: ALL_IGNORED.to_owned(),
                };
                ("Not found yet".to_owned(), last, false, Next::SearchAll)
            }
            (None, IgnoredSearched::All { files }) => {
                let last = Check {
                    mark: Mark::Done,
                    text: all_ignored(files),
                };
                (
                    "No file has this name here".to_owned(),
                    last,
                    true,
                    Next::Ask,
                )
            }
            (None, IgnoredSearched::CutShort { files, seconds }) => {
                let lead = format!(
                    "Not found in the first {}",
                    format::duration(Duration::from_secs(seconds.into()))
                );
                let last = Check {
                    mark: Mark::Partly,
                    text: format!(
                        "{} git-ignored files, not all",
                        format::grouped(files.into())
                    ),
                };
                (lead, last, false, Next::SearchLonger)
            }
        };
        Self {
            lead,
            checks: [
                Check::done(AGENT_FILES),
                Check::done(TRACKED),
                Check::done(NEAR_IGNORED),
                last,
            ],
            nowhere,
            next,
        }
    }
}

/// "All 127,739 git-ignored files", as the search of all of them counted.
fn all_ignored(files: u32) -> String {
    match files {
        0 => "Git ignores no file here".to_owned(),
        1 => "The one git-ignored file".to_owned(),
        files => format!("All {} git-ignored files", format::grouped(files.into())),
    }
}

/// How long `level` may run, as the card says it.
fn search_time(level: IgnoredSearch) -> String {
    level
        .full_search_time()
        .map(format::duration)
        .unwrap_or_default()
}

impl Next {
    pub fn label(self) -> String {
        match self {
            Self::SearchAll => "Search all ignored files".to_owned(),
            Self::Stop => "Stop".to_owned(),
            Self::Ask => "Ask the agent where it is".to_owned(),
            Self::SearchLonger => format!("Search for {}", search_time(IgnoredSearch::Longer)),
        }
    }

    pub fn title(self) -> String {
        match self {
            Self::SearchAll => format!(
                "Search every file git ignores here, for up to {}",
                search_time(IgnoredSearch::All)
            ),
            Self::Stop => "Stop waiting for the search".to_owned(),
            Self::Ask => "Put the question in the message to the agent".to_owned(),
            Self::SearchLonger => "Search the git-ignored files again, for longer".to_owned(),
        }
    }
}

/// What the list of choices says under its count when the search stopped before its end.
pub const CUT_SHORT_NOTE: &str =
    "The search stopped before its end: other files may have this name.";

/// "2 git-ignored files have this name".
pub fn choices_lead(count: usize) -> String {
    let files = format::count(count, "git-ignored file has", "git-ignored files have");
    format!("{files} this name")
}

/// A path as the view shows it, relative to the agent's folder when inside it, cut into the
/// file's name and the folder that holds it.
#[derive(Debug, PartialEq, Eq)]
pub struct ShownPath {
    pub name: String,
    /// Ends with the separator, or is empty.
    pub place: String,
}

impl ShownPath {
    pub fn of(folder: &Path, path: &Path) -> Self {
        let text = file_edits::shown_path(folder, path);
        let name = PathStyle::of(folder)
            .file_name(&text)
            .unwrap_or(&text)
            .to_owned();
        let place = text
            .strip_suffix(name.as_str())
            .unwrap_or_default()
            .to_owned();
        Self { name, place }
    }
}

/// "Changed 12 min ago · 48 KB".
pub fn details(found: &FoundFile, now: SystemTime) -> String {
    let changed = found
        .modified
        .map(|modified| format!("Changed {}", format::ago_in_sentence(modified, now)));
    let size = found.bytes.map(format::bytes);
    match (changed, size) {
        (Some(changed), Some(size)) => format!("{changed} · {size}"),
        (Some(text), None) | (None, Some(text)) => text,
        (None, None) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::Timestamp;

    use super::*;

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
    }

    fn marks(card: &Card) -> Vec<(Mark, &str)> {
        card.checks
            .iter()
            .map(|check| (check.mark, check.text.as_str()))
            .collect()
    }

    #[test]
    fn the_card_says_where_the_lookup_looked_and_what_comes_next() {
        let quick = Card::of(&NotFound::new(IgnoredSearched::Quick), at(0));
        let all = Card::of(
            &NotFound::new(IgnoredSearched::All { files: 127_739 }),
            at(0),
        );
        let cut = Card::of(
            &NotFound::new(IgnoredSearched::CutShort {
                files: 2_100_000,
                seconds: 15,
            }),
            at(0),
        );

        assert_eq!(quick.lead, "Not found yet");
        assert_eq!(
            marks(&quick),
            [
                (Mark::Done, AGENT_FILES),
                (Mark::Done, TRACKED),
                (Mark::Done, NEAR_IGNORED),
                (Mark::NotYet, ALL_IGNORED),
            ]
        );
        assert_eq!(quick.next, Next::SearchAll);
        assert_eq!(all.lead, "No file has this name here");
        assert_eq!(
            marks(&all)[3],
            (Mark::Done, "All 127,739 git-ignored files")
        );
        assert!(all.nowhere);
        assert_eq!(all.next, Next::Ask);
        assert_eq!(cut.lead, "Not found in the first 15 s");
        assert_eq!(
            marks(&cut)[3],
            (Mark::Partly, "2,100,000 git-ignored files, not all")
        );
        assert_eq!(cut.next, Next::SearchLonger);
        assert_eq!(Next::SearchLonger.label(), "Search for 1 min");
    }

    #[test]
    fn a_running_search_shows_its_time_against_its_limit() {
        let not_found = NotFound {
            searched: IgnoredSearched::CutShort {
                files: 10,
                seconds: 15,
            },
            search: Some(IgnoredSearchRun {
                level: IgnoredSearch::Longer,
                since: Timestamp::from_system_time(at(0)).unwrap(),
                number: 2,
            }),
            look_again: false,
            searches: 2,
        };

        let card = Card::of(&not_found, at(12));

        assert_eq!(card.lead, "Searching the ignored files…");
        assert_eq!(
            marks(&card)[3],
            (Mark::Running, "All git-ignored files · 12 s of 1 min")
        );
        assert_eq!(card.next, Next::Stop);
    }

    #[test]
    fn a_choice_shows_its_name_its_folder_and_when_it_changed() {
        let folder = Path::new("/work/shop");
        let found = FoundFile {
            path: PathBuf::from("/work/shop/.atmp/exports/report.csv"),
            modified: Timestamp::from_system_time(at(0)),
            bytes: Some(48 * 1024),
        };

        assert_eq!(
            ShownPath::of(folder, &found.path),
            ShownPath {
                name: "report.csv".to_owned(),
                place: ".atmp/exports/".to_owned(),
            }
        );
        assert_eq!(details(&found, at(12 * 60)), "Changed 12 min ago · 48 KB");
        assert_eq!(all_ignored(0), "Git ignores no file here");
        assert_eq!(choices_lead(1), "1 git-ignored file has this name");
        assert_eq!(choices_lead(2), "2 git-ignored files have this name");
    }
}
