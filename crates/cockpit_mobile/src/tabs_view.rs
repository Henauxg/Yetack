//! An agent's open tabs as cards: its chat, its files and its terminals, each with a short preview.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cockpit_app::path_style::PathStyle;
use cockpit_app::render::{self, DiffRow, LineKind};
use cockpit_app::state::docks::{self, Dock, TabKey};
use cockpit_app::state::file_names::{ShortPath, full_path, tab_labels};
use cockpit_app::state::file_tree::{self, LineCounts};
use cockpit_app::state::{
    AgentEntry, AppState, FileRead, FileView, Loadable, Revision, file_edits,
};
use cockpit_protocol::{
    AgentId, AgentStatus, AgentSummary, ChangedFile, EditTexts, FileEdit, ItemBody, ItemId,
    TerminalId, ToolCallStatus, TranscriptItem,
};

/// The most lines of a card's preview.
pub const PREVIEW_LINES: usize = 5;
/// The most characters of a preview's line: a line can be a whole file.
const PREVIEW_CHARS: usize = 80;
/// The most characters of the chat's last words, about what its card shows.
const WORDS_CHARS: usize = 240;

/// What the cards of an agent's open files come from: those opened, and the counts of those the
/// agent changed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenFiles {
    side: Option<FileView>,
    changed: Vec<ChangedFile>,
}

impl OpenFiles {
    fn of(state: &AppState, entry: &AgentEntry) -> Self {
        Self {
            side: state.ui.file_view_in(entry.id(), Dock::Side).cloned(),
            changed: changed_files(entry).to_vec(),
        }
    }

    /// Whether `state` holds the same, found without a copy.
    fn is_now(&self, state: &AppState, entry: &AgentEntry) -> bool {
        self.side.as_ref() == state.ui.file_view_in(entry.id(), Dock::Side)
            && self.changed == changed_files(entry)
    }
}

fn changed_files(entry: &AgentEntry) -> &[ChangedFile] {
    entry
        .details
        .loaded()
        .map_or(&[], |details| details.changed_files.as_slice())
}

/// Counts an agent's open files and terminals, the files again only when they change: every screen
/// of the agent shows the count, and the state changes many times a second while the agent works.
#[derive(Debug, Default)]
pub struct CountWatch {
    seen: Option<OpenFiles>,
    files: usize,
}

impl CountWatch {
    pub fn follow(&mut self, state: &AppState, agent: AgentId) -> usize {
        let Some(entry) = state.agents.get(&agent) else {
            *self = Self::default();
            return 0;
        };
        let same = self
            .seen
            .as_ref()
            .is_some_and(|seen| seen.is_now(state, entry));
        if !same {
            self.seen = Some(OpenFiles::of(state, entry));
            self.files = docks::file_tabs_in(state, agent, Dock::Side).len();
        }
        self.files + entry.terminals.tabs.len()
    }
}

/// Follows what an agent's tabs show from, as `CountWatch` does for their count.
#[derive(Debug, Default)]
pub struct TabsWatch {
    seen: Option<Seen>,
    /// Counts the changes.
    version: u64,
}

#[derive(Debug)]
struct Seen {
    files: OpenFiles,
    terminals: Vec<TerminalCard>,
    /// The chat's last words and the last edits come from it.
    revision: Revision,
    summary: AgentSummary,
    /// The app holds the shown file's text.
    holds_text: bool,
}

impl TabsWatch {
    /// Takes what `state` holds of `agent`. The number returned changes when its tabs must be made
    /// again.
    pub fn follow(&mut self, state: &AppState, agent: AgentId) -> u64 {
        let entry = state.agents.get(&agent);
        let same = match (&self.seen, entry) {
            (Some(seen), Some(entry)) => {
                seen.revision == entry.transcript.revision()
                    && seen.summary == entry.summary
                    && seen.holds_text == holds_text(state, entry)
                    && seen.files.is_now(state, entry)
                    && seen.terminals == terminal_cards(state, entry)
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.seen = entry.map(|entry| Seen {
                files: OpenFiles::of(state, entry),
                terminals: terminal_cards(state, entry),
                revision: entry.transcript.revision(),
                summary: entry.summary.clone(),
                holds_text: holds_text(state, entry),
            });
            self.version += 1;
        }
        self.version
    }
}

fn holds_text(state: &AppState, entry: &AgentEntry) -> bool {
    let side = state.ui.file_view_in(entry.id(), Dock::Side);
    side.is_some_and(|view| text_of(entry, &view.path).is_some())
}

/// The text of the file at `path`, when the app holds it.
fn text_of<'entry>(entry: &'entry AgentEntry, path: &Path) -> Option<&'entry str> {
    match entry.files.get(path) {
        Some(Loadable::Loaded(FileRead::Text { text, .. })) => Some(text),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabsView {
    /// The agent's title.
    pub title: String,
    /// The agent's last words, empty before the first.
    pub words: String,
    /// What the agent does now, while it works or waits for you.
    pub activity: Option<String>,
    pub waits: bool,
    pub files: Vec<FileCard>,
    pub terminals: Vec<TerminalCard>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalCard {
    pub terminal: TerminalId,
    pub name: String,
    /// The agent may read it.
    pub shared: bool,
    pub pinned: bool,
    /// "exit 0", once the shell ended.
    pub exited: Option<String>,
}

/// The agent's terminals, the pinned ones first.
fn terminal_cards(state: &AppState, entry: &AgentEntry) -> Vec<TerminalCard> {
    let agent = entry.id();
    let mut cards: Vec<TerminalCard> = entry
        .terminals
        .tabs
        .iter()
        .map(|tab| TerminalCard {
            terminal: tab.terminal,
            name: tab.label().to_owned(),
            // The eye would promise a read that a daemon without terminal tools cannot do.
            shared: tab.shared && state.agent_reads_terminals(agent),
            pinned: docks::is_pinned(state, agent, &TabKey::Terminal(tab.terminal)),
            exited: tab.exit_label(),
        })
        .collect();
    cards.sort_by_key(|card| !card.pinned);
    cards
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCard {
    pub path: PathBuf,
    /// The file's name, with the folders that tell it apart from another tab's.
    pub name: String,
    pub full: String,
    /// The folder that holds it, which stands for a preview the phone has no text for.
    pub folder: String,
    pub counts: Option<LineCounts>,
    /// What the preview shows, which makes it again when it changes.
    pub source: PreviewSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewSource {
    /// The agent's last edit of the file, among the messages the phone holds.
    Edit(ItemId),
    /// The text the file view holds.
    Text,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewLine {
    pub kind: LineKind,
    pub text: String,
}

/// `agent`'s tabs, or `None` once it is gone.
pub fn view(state: &AppState, agent: AgentId) -> Option<TabsView> {
    let entry = state.agents.get(&agent)?;
    let summary = &entry.summary;
    let folder = &summary.folder;
    let style = PathStyle::of(folder);
    let (counts, edits) = (all_counts(entry), last_edits(entry));
    let paths = docks::file_tabs_in(state, agent, Dock::Side);
    let labels = tab_labels(style, &paths);
    let files = paths
        .into_iter()
        .zip(labels)
        .map(|(path, name)| {
            let key = style.key(&path.to_string_lossy());
            let source = match edits.get(&key) {
                Some(item) => PreviewSource::Edit(*item),
                None if text_of(entry, &path).is_some() => PreviewSource::Text,
                None => PreviewSource::None,
            };
            let (_, folder_text) = ShortPath::new(folder, &path).name_and_folders();
            FileCard {
                name,
                full: full_path(folder, &path),
                folder: if folder_text.is_empty() {
                    file_tree::root_label(folder)
                } else {
                    folder_text
                },
                counts: counts.get(&key).copied(),
                source,
                path,
            }
        })
        .collect();
    let busy = matches!(summary.status, AgentStatus::Working | AgentStatus::NeedsYou);
    Some(TabsView {
        title: summary.title.clone(),
        words: last_words(entry),
        activity: summary.activity.clone().filter(|_| busy),
        waits: summary.status == AgentStatus::NeedsYou,
        files,
        terminals: terminal_cards(state, entry),
    })
}

/// The lines the agent added to and removed from the file at `path`, as the file view names it.
pub fn counts(entry: &AgentEntry, path: &Path) -> Option<LineCounts> {
    let style = PathStyle::of(&entry.summary.folder);
    let key = style.key(&path.to_string_lossy());
    let mut files = changed_files(entry).iter();
    files.find_map(|file| (file_key(entry, &file.path) == key).then(|| counts_of(file)))
}

/// `counts` of every file the agent changed, by [`file_key`].
fn all_counts(entry: &AgentEntry) -> HashMap<String, LineCounts> {
    let files = changed_files(entry).iter();
    files
        .map(|file| (file_key(entry, &file.path), counts_of(file)))
        .collect()
}

fn counts_of(file: &ChangedFile) -> LineCounts {
    LineCounts {
        added: file.lines_added,
        removed: file.lines_removed,
    }
}

/// Names the file at `path`, however the agent wrote its path.
fn file_key(entry: &AgentEntry, path: &Path) -> String {
    let folder = &entry.summary.folder;
    let relative = file_edits::relative_path(folder, path);
    PathStyle::of(folder).key(&relative.to_string_lossy())
}

/// The agent's last words, as one line of plain text.
fn last_words(entry: &AgentEntry) -> String {
    let said = entry
        .transcript
        .items()
        .filter_map(|item| match &item.body {
            ItemBody::AssistantText { markdown, .. } if item.parent.is_none() => Some(markdown),
            _ => None,
        })
        .next_back();
    let Some(markdown) = said else {
        return String::new();
    };
    let start: String = markdown.chars().take(WORDS_CHARS).collect();
    let blocks = render::parse_markdown(&start, &entry.summary.folder);
    render::blocks_plain_text(&blocks).replace('\n', " ")
}

/// The call that last edited each file, by [`file_key`].
fn last_edits(entry: &AgentEntry) -> HashMap<String, ItemId> {
    let mut last = HashMap::new();
    for item in entry.transcript.items() {
        if let Some(edit) = edit_of(item) {
            last.insert(file_key(entry, &edit.path), item.id);
        }
    }
    last
}

/// The edit `item` made, when its texts are kept.
fn edit_of(item: &TranscriptItem) -> Option<&FileEdit> {
    let (ItemBody::ToolCall(call) | ItemBody::Subagent(call)) = &item.body else {
        return None;
    };
    let edit = call.edit.as_ref()?;
    (call.status == ToolCallStatus::Done && edit.texts == EditTexts::Kept).then_some(edit)
}

/// The first lines `card` shows: those its last edit changed, else those of its text.
pub fn preview(state: &AppState, agent: AgentId, card: &FileCard) -> Vec<PreviewLine> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    match card.source {
        PreviewSource::Edit(item) => entry
            .transcript
            .get(item)
            .and_then(edit_of)
            .map_or_else(Vec::new, changed_lines),
        PreviewSource::Text => text_of(entry, &card.path)
            .map_or_else(Vec::new, |text| first_lines(text, LineKind::Context)),
        PreviewSource::None => Vec::new(),
    }
}

fn changed_lines(edit: &FileEdit) -> Vec<PreviewLine> {
    // A file the agent wrote whole needs no diff, which is slow for a long one.
    if edit.old_text.is_empty() {
        return first_lines(&edit.new_text, LineKind::Added);
    }
    let diff = render::diff_lines(
        &edit.old_text,
        &edit.new_text,
        None,
        0,
        1,
        PREVIEW_LINES * 2,
    );
    let lines = diff.rows.into_iter().filter_map(|row| match row {
        DiffRow::Line(line) if line.kind != LineKind::Context => {
            let text: String = line.segments.into_iter().map(|piece| piece.text).collect();
            Some((line.kind, text))
        }
        _ => None,
    });
    cut(lines.take(PREVIEW_LINES).collect())
}

/// What a terminal's card shows of `lines`, the last ones the phone saw.
pub fn terminal_lines(lines: Vec<String>) -> Vec<PreviewLine> {
    let from = lines.len().saturating_sub(PREVIEW_LINES);
    let last = lines.into_iter().skip(from);
    cut(last.map(|line| (LineKind::Context, line)).collect())
}

fn first_lines(text: &str, kind: LineKind) -> Vec<PreviewLine> {
    let lines = text.lines().filter(|line| !line.trim().is_empty());
    let lines = lines.take(PREVIEW_LINES);
    cut(lines.map(|line| (kind, line.to_owned())).collect())
}

/// The lines without the indentation they share, and no longer than a card is wide.
fn cut(lines: Vec<(LineKind, String)>) -> Vec<PreviewLine> {
    let indentation = |text: &String| text.chars().take_while(|text| text.is_whitespace()).count();
    let shared = lines
        .iter()
        .map(|(_, text)| indentation(text))
        .min()
        .unwrap_or(0);
    lines
        .into_iter()
        .map(|(kind, text)| PreviewLine {
            kind,
            text: text.chars().skip(shared).take(PREVIEW_CHARS).collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use cockpit_app::sample;

    use super::*;
    use crate::demo;

    #[test]
    fn an_agent_with_no_file_open_has_its_chat_alone() {
        let (state, _, agent) = demo::opened();

        let view = view(&state, agent).unwrap();

        assert_eq!(view.files, []);
        assert_eq!(
            CountWatch::default().follow(&state, agent),
            view.terminals.len()
        );
        assert!(
            view.words
                .starts_with("In the columns worktree, the column math is in")
        );
        assert!(!view.words.contains('\n'));
    }

    #[test]
    fn the_open_files_come_with_their_counts_and_what_the_agent_changed() {
        let (mut state, mut phone, agent) = demo::opened();
        phone.open_file(&mut state, agent, "src/error.rs".into(), None);
        demo::settle(&mut state);
        phone.open_file(&mut state, agent, "AGENTS.md".into(), None);
        demo::settle(&mut state);

        let view = view(&state, agent).unwrap();
        let names: Vec<&str> = view.files.iter().map(|card| card.name.as_str()).collect();
        assert_eq!(names, ["error.rs", "AGENTS.md"], "no tab for the others");
        let card = |name: &str| view.files.iter().find(|card| card.name == name).unwrap();
        let lines = |card: &FileCard| -> Vec<(LineKind, String)> {
            preview(&state, agent, card)
                .into_iter()
                .map(|line| (line.kind, line.text))
                .collect()
        };

        assert_eq!(
            view.files.len() + view.terminals.len(),
            CountWatch::default().follow(&state, agent)
        );
        let error = card("error.rs");
        assert_eq!(
            error.counts,
            Some(LineCounts {
                added: 2,
                removed: 0
            })
        );
        assert_eq!(error.folder, "src");
        assert_eq!(
            lines(error),
            [
                (
                    LineKind::Added,
                    "/// Counted from 1, as editors show it.".to_owned()
                ),
                (LineKind::Added, "pub column: u32,".to_owned()),
            ]
        );
        let notes = card("AGENTS.md");
        assert_eq!((notes.counts, notes.source), (None, PreviewSource::Text));
        assert_eq!(
            lines(notes)[0],
            (LineKind::Context, "# calc-parser".to_owned())
        );
        assert_eq!(lines(notes).len(), PREVIEW_LINES);
    }

    #[test]
    fn a_file_whose_text_the_phone_does_not_hold_shows_its_folder() {
        let (mut state, mut phone, agent) = demo::opened();
        phone.open_file(&mut state, agent, "docs/grammar.md".into(), None);
        demo::settle(&mut state);
        phone.open_file(&mut state, agent, "README.md".into(), None);
        demo::settle(&mut state);

        let view = view(&state, agent).unwrap();
        let grammar = view
            .files
            .iter()
            .find(|card| card.name == "grammar.md")
            .unwrap();

        assert_eq!(grammar.source, PreviewSource::None);
        assert_eq!(grammar.folder, "docs");
        assert_eq!(preview(&state, agent, grammar), []);
    }

    /// An event that says nothing of the tabs leaves them as they are, however often it comes.
    #[test]
    fn the_tabs_are_made_again_only_when_they_change() {
        let (mut state, mut phone, agent) = demo::opened();
        phone.open_file(&mut state, agent, "src/lexer.rs".into(), None);
        demo::settle(&mut state);
        let other = *state.agents.keys().find(|other| **other != agent).unwrap();
        let (mut tabs, mut count) = (TabsWatch::default(), CountWatch::default());
        let first = (tabs.follow(&state, agent), count.follow(&state, agent));

        state.agents.get_mut(&other).unwrap().summary.turns += 1;
        state.ui.window_focused = !state.ui.window_focused;
        let same = (tabs.follow(&state, agent), count.follow(&state, agent));
        phone.close_tab(&mut state, agent, Path::new("src/lexer.rs"));
        let closed = (tabs.follow(&state, agent), count.follow(&state, agent));
        let says = sample::item(900, None, sample::text("Done."));
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.transcript.append(says);
        let said = (tabs.follow(&state, agent), count.follow(&state, agent));

        assert_eq!(first, same);
        assert_eq!((closed.0 > same.0, closed.1), (true, same.1 - 1));
        assert_eq!((said.0 > closed.0, said.1), (true, closed.1));
    }

    #[test]
    fn the_terminals_come_with_the_eye_and_the_pinned_ones_first() {
        let (mut state, _, agent) = demo::opened();
        let cards = |state: &AppState| view(state, agent).unwrap().terminals;
        let names = |cards: &[TerminalCard]| -> Vec<(String, bool, bool)> {
            let cards = cards.iter();
            cards
                .map(|card| (card.name.clone(), card.shared, card.pinned))
                .collect()
        };
        let mut watch = TabsWatch::default();
        let before = cards(&state);
        let first = watch.follow(&state, agent);

        let server = before[1].terminal;
        docks::toggle_pin(&mut state, agent, &TabKey::Terminal(server));
        let pinned = watch.follow(&state, agent);

        assert_eq!(
            names(&before),
            [
                ("cargo test".to_owned(), true, false),
                ("dev server".to_owned(), false, false),
            ]
        );
        assert_eq!(
            names(&cards(&state))[0],
            ("dev server".to_owned(), false, true)
        );
        assert!(pinned > first, "the cards are made again");
    }

    #[test]
    fn a_long_line_is_cut_and_the_shared_indentation_goes() {
        let long = format!("        {}", "x".repeat(500));

        let lines = first_lines(&format!("    one\n\n{long}\n"), LineKind::Context);

        assert_eq!(lines[0].text, "one");
        assert_eq!(lines[1].text.chars().count(), PREVIEW_CHARS);
        assert_eq!(lines.len(), 2);
    }
}
