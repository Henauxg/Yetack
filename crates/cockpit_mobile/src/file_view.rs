//! The file an agent's file screen shows: its bar, its text or its diff as blocks of lines, and its
//! foot.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cockpit_app::format;
use cockpit_app::path_style::PathStyle;
use cockpit_app::render::{self, Block, DiffRow, Language, MAX_RENDERED_LINES};
use cockpit_app::state::docks::Dock;
use cockpit_app::state::file_content::{
    self, AFTER_TOO_LARGE_NOTE, AgentDiff, BACK_TO_BEFORE_NOTE,
};
use cockpit_app::state::file_lookup::{self, ShownPath};
use cockpit_app::state::file_names::{ShortPath, full_path};
use cockpit_app::state::file_quotes::{self, FileLine, FileMark, LinePick};
use cockpit_app::state::file_tree::LineCounts;
use cockpit_app::state::{AgentEntry, AppState, FileRead, Loadable, NotFound, ViewMode, git};
use cockpit_protocol::{AgentId, FoundFile, Image, ImageMediaType, PathOrigin, is_pdf_name};

use crate::tabs_view;

/// How many lines one block draws.
pub const BLOCK_LINES: usize = 100;
/// The most characters of a line: a file made by a program can be one line of a megabyte, which would
/// take the phone's memory.
const LINE_CHARS: usize = 5_000;
/// How wide a tab shows, in characters.
const TAB_COLUMNS: usize = 4;

/// A file as its screen draws it, apart from its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHead {
    pub path: PathBuf,
    pub line: Option<u32>,
    pub name: String,
    pub full: String,
    /// "src", or "not changed" when neither the agent nor anything uncommitted changed it.
    pub words: Vec<String>,
    pub counts: Option<LineCounts>,
    pub modes: Vec<(ViewMode, &'static str)>,
    pub mode: ViewMode,
    pub kind: FileKind,
    /// Its place among the files the agent changed, while its diff shows.
    pub change: Option<ChangePlace>,
}

/// What a file's name says it shows as, known before the file is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// Its modes are for it alone.
    Text,
    Image,
    /// The phone does not show it, and does not read it.
    Pdf,
}

impl FileKind {
    pub fn of(path: &Path) -> Self {
        let name = path.to_string_lossy();
        if is_pdf_name(&name) {
            Self::Pdf
        } else if ImageMediaType::from_file_name(&name).is_some() {
            Self::Image
        } else {
            Self::Text
        }
    }
}

/// Where a file is among those its agent changed, in the order of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangePlace {
    /// From 1.
    pub number: usize,
    pub count: usize,
    pub previous: Option<PathBuf>,
    pub next: Option<PathBuf>,
}

impl ChangePlace {
    pub fn words(&self) -> String {
        format!("{}. To change it, ask the agent.", self.place())
    }

    /// The words that fit beside the button to the chat.
    pub fn place(&self) -> String {
        format!("{} of {}", self.number, self.count)
    }
}

/// The bar and the foot of the file `agent`'s side dock shows, `None` when it shows none.
pub fn head(state: &AppState, agent: AgentId) -> Option<FileHead> {
    let entry = state.agents.get(&agent)?;
    let view = state.ui.file_view_in(agent, Dock::Side)?;
    let folder = &entry.summary.folder;
    let mode = file_content::shown_mode(&view.path, view.mode);
    let (name, folders) = {
        let short = ShortPath::new(folder, &view.path);
        let (name, folders) = short.name_and_folders();
        (name.to_owned(), folders)
    };
    // A file found in place of one the agent changed holds that file's changes, under its path.
    let changed_at = view.moved_from().unwrap_or(&view.path);
    let counts = tabs_view::counts(entry, changed_at);
    let kind = FileKind::of(&view.path);
    let mut words = Vec::new();
    if !folders.is_empty() {
        words.push(folders);
    }
    if entry.ignored_files.contains(&view.path) {
        words.push("Git-ignored".to_owned());
    }
    if mode == ViewMode::WholeFile {
        if let Some(Loadable::Loaded(FileRead::Text { .. })) = entry.files.get(&view.path) {
            let language = Language::from_path(&view.path);
            words.extend(language.map(|language| language.name().to_owned()));
        }
    } else if counts.is_none() && is_unchanged(entry, &view.path, kind) {
        words.push("not changed".to_owned());
    }
    Some(FileHead {
        path: view.path.clone(),
        line: view.line,
        name,
        full: full_path(folder, &view.path),
        words,
        counts,
        modes: file_content::modes(&view.path),
        mode,
        kind,
        change: change_place(entry, changed_at).filter(|_| mode == ViewMode::Diff),
    })
}

/// Whether the file at `path`, which the agent's details do not list, surely has no change: they are
/// loaded, the file came without an edit of the agent's, and git does not list it as uncommitted.
fn is_unchanged(entry: &AgentEntry, path: &Path, kind: FileKind) -> bool {
    let without_edits = match entry.files.get(path).and_then(Loadable::loaded) {
        Some(FileRead::Text { edits, .. }) => edits.is_empty(),
        Some(FileRead::Image(_)) => true,
        _ => kind == FileKind::Pdf,
    };
    without_edits && entry.details.loaded().is_some() && !is_uncommitted(entry, path)
}

/// Whether git's last answer lists the file at `path` as uncommitted.
fn is_uncommitted(entry: &AgentEntry, path: &Path) -> bool {
    let path = git::absolute(entry, path);
    let Some(checkout) = entry.git.checkout_of(&path) else {
        return false;
    };
    let style = PathStyle::of(&checkout.root);
    let key = style.key(&path.to_string_lossy());
    let mut files = checkout.files.iter();
    files.any(|file| style.key(&file.path.to_string_lossy()) == key)
}

fn change_place(entry: &AgentEntry, path: &Path) -> Option<ChangePlace> {
    let style = PathStyle::of(&entry.summary.folder);
    let mut changed = entry.changed_paths();
    changed.sort_by_cached_key(|path| tree_order(style, path));
    let text = path.to_string_lossy();
    let at = changed
        .iter()
        .position(|other| style.same_path(&other.to_string_lossy(), &text))?;
    Some(ChangePlace {
        number: at + 1,
        count: changed.len(),
        previous: at
            .checked_sub(1)
            .and_then(|before| changed.get(before))
            .cloned(),
        next: changed.get(at + 1).cloned(),
    })
}

/// Sorts a path as the tree lists it: the agent's folder first, and in each folder its folders,
/// then its files, by name whatever the case.
fn tree_order(style: PathStyle, path: &Path) -> (bool, Vec<(bool, String)>) {
    let text = path.to_string_lossy();
    let names: Vec<&str> = style.names(&text).collect();
    let last = names.len().saturating_sub(1);
    let order = names
        .iter()
        .enumerate()
        .map(|(at, name)| (at == last, name.to_lowercase()))
        .collect();
    (style.is_absolute(&text), order)
}

/// What the text of a file is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// The agent's folder.
    folder: PathBuf,
    pub path: PathBuf,
    pub mode: ViewMode,
    changed: bool,
    moved_from: Option<PathBuf>,
    /// How the last read named the file.
    origin: PathOrigin,
    read: Loadable<FileRead>,
}

/// Follows what the text of the shown file is made from, which is slow to make: it is made again
/// only when this changes, and not at each event of the agent.
#[derive(Debug, Default)]
pub struct FileWatch {
    seen: Option<Arc<Source>>,
    /// Counts the changes.
    version: u64,
}

impl FileWatch {
    /// Takes what `state` holds of the file `agent`'s side dock shows. The number returned changes
    /// when its text must be made again.
    pub fn follow(&mut self, state: &AppState, agent: AgentId) -> u64 {
        let shown = state
            .agents
            .get(&agent)
            .zip(state.ui.file_view_in(agent, Dock::Side));
        let Some((entry, view)) = shown else {
            if self.seen.take().is_some() {
                self.version += 1;
            }
            return self.version;
        };
        let folder = &entry.summary.folder;
        let mode = file_content::shown_mode(&view.path, view.mode);
        let moved_from = view.moved_from();
        let changed = entry.has_changed(&view.path) || moved_from.is_some();
        let origin = entry
            .file_freshness
            .get(&view.path)
            .map(|freshness| freshness.origin)
            .unwrap_or_default();
        let read = entry
            .files
            .get(&view.path)
            .unwrap_or(&Loadable::NotRequested);
        // Compared before anything is copied: a file can be large.
        let same = self.seen.as_ref().is_some_and(|seen| {
            seen.path == view.path
                && seen.mode == mode
                && seen.changed == changed
                && seen.origin == origin
                && seen.moved_from.as_deref() == moved_from
                && seen.folder == *folder
                && seen.read == *read
        });
        if !same {
            self.seen = Some(Arc::new(Source {
                folder: folder.clone(),
                path: view.path.clone(),
                mode,
                changed,
                moved_from: moved_from.map(Path::to_owned),
                origin,
                read: read.clone(),
            }));
            self.version += 1;
        }
        self.version
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn source(&self) -> Option<Arc<Source>> {
        self.seen.clone()
    }
}

/// What stands under the bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    /// "61 lines", of a whole file.
    pub length: Option<String>,
    /// Above the content.
    pub notes: Vec<String>,
    pub content: Content,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Loading,
    /// The notes say all.
    Nothing,
    /// Several files have the name asked for.
    Choices(Vec<Choice>),
    /// Several files git ignores have it. `cut_short`: there may be others.
    IgnoredChoices {
        files: Vec<FoundFile>,
        cut_short: bool,
    },
    NotFound(NotFound),
    Image(Arc<Image>),
    Pdf,
    /// Rendered Markdown, whose lines after the cap are `more`.
    Preview {
        blocks: Arc<Vec<Block>>,
        more: usize,
    },
    Lines(Lines),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub path: PathBuf,
    pub name: String,
    pub folder: String,
}

/// Lines of code, in groups: the whole text or diff, or one edit each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lines {
    pub groups: Vec<Group>,
    /// How many characters the longest line takes.
    pub columns: usize,
    /// How many digits the highest line number has.
    pub digits: usize,
    /// A diff, whose lines show their sign.
    pub signs: bool,
    /// The lines of the file as it is now, to quote. None for edits without line numbers.
    pub numbered: Arc<Vec<FileLine>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// "Edit 1 of 2", for the edits that show on their own, without line numbers.
    pub title: Option<String>,
    /// `BLOCK_LINES` rows each, but the last.
    pub blocks: Vec<Arc<Vec<DiffRow>>>,
    /// The lines left out after them.
    pub more: usize,
}

impl Group {
    fn new(title: Option<String>, mut rows: Vec<DiffRow>, more: usize) -> Self {
        for row in &mut rows {
            cut(row);
        }
        let mut blocks = Vec::with_capacity(rows.len().div_ceil(BLOCK_LINES));
        while rows.len() > BLOCK_LINES {
            let rest = rows.split_off(BLOCK_LINES);
            blocks.push(Arc::new(std::mem::replace(&mut rows, rest)));
        }
        if !rows.is_empty() {
            blocks.push(Arc::new(rows));
        }
        Self {
            title,
            blocks,
            more,
        }
    }

    /// The block that holds the line `number` of the file as it is now.
    pub fn block_of(&self, number: u32) -> Option<usize> {
        let holds = |rows: &Arc<Vec<DiffRow>>| rows.iter().any(|row| is_line(row, number));
        self.blocks.iter().position(holds)
    }
}

/// `text` with each line cut after its first `LINE_CHARS` characters.
fn cut_lines(text: &str) -> Cow<'_, str> {
    // No line has more characters than bytes: a text of short lines is left as it is.
    if text.lines().all(|line| line.len() <= LINE_CHARS) {
        return Cow::Borrowed(text);
    }
    let lines: Vec<Cow<'_, str>> = text
        .lines()
        .map(|line| match line.char_indices().nth(LINE_CHARS) {
            Some((end, _)) => Cow::Owned(format!("{}…", line.get(..end).unwrap_or_default())),
            None => Cow::Borrowed(line),
        })
        .collect();
    Cow::Owned(lines.join("\n"))
}

/// Cuts a line after its first `LINE_CHARS` characters.
fn cut(row: &mut DiffRow) {
    let DiffRow::Line(line) = row else {
        return;
    };
    let mut left = LINE_CHARS;
    let mut kept = 0;
    for piece in &mut line.segments {
        kept += 1;
        match piece.text.char_indices().nth(left) {
            Some((end, _)) => {
                piece.text.truncate(end);
                piece.text.push('…');
                break;
            }
            None => left -= piece.text.chars().count(),
        }
    }
    line.segments.truncate(kept);
}

/// Whether `row` is the line `number` of the file as it is now: a removed line is not.
pub fn is_line(row: &DiffRow, number: u32) -> bool {
    match row {
        DiffRow::Line(line) => line.new_number == Some(number),
        DiffRow::Folded { .. } => false,
    }
}

impl Lines {
    fn new(groups: Vec<Group>, signs: bool) -> Self {
        let rows = groups
            .iter()
            .flat_map(|group| &group.blocks)
            .flat_map(|rows| rows.iter());
        let columns = rows
            .map(|row| match row {
                DiffRow::Line(line) => {
                    let characters = line.segments.iter().flat_map(|piece| piece.text.chars());
                    characters.map(columns_of).sum()
                }
                DiffRow::Folded { .. } => 0,
            })
            .max()
            .unwrap_or(0);
        let highest = groups
            .iter()
            .flat_map(|group| group.blocks.last()?.iter().rev().find_map(number));
        let digits = highest.max().map_or(1, |number| number.to_string().len());
        let numbered = groups
            .iter()
            .filter(|group| group.title.is_none())
            .flat_map(|group| &group.blocks)
            .flat_map(|rows| rows.iter());
        let numbered = Arc::new(file_quotes::file_lines(numbered));
        Self {
            groups,
            columns,
            digits,
            signs,
            numbered,
        }
    }
}

/// The number `row` shows.
pub fn number(row: &DiffRow) -> Option<u32> {
    match row {
        DiffRow::Line(line) => line.new_number.or(line.old_number),
        DiffRow::Folded { .. } => None,
    }
}

/// What is picked and quoted among some lines.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LineLooks {
    pub picked: Option<LinePick>,
    pub marks: Vec<FileMark>,
}

impl LineLooks {
    /// The part of it on `rows`, so that a tap draws again only the blocks it changes.
    pub fn on(&self, rows: &[DiffRow]) -> Self {
        let mut numbers = rows.iter().filter_map(new_number);
        let Some(first) = numbers.next() else {
            return Self::default();
        };
        let last = numbers.next_back().unwrap_or(first);
        let touches = |lines: LinePick| lines.first() <= last && first <= lines.last();
        Self {
            picked: self.picked.filter(|picked| touches(*picked)),
            marks: self
                .marks
                .iter()
                .filter(|mark| touches(mark.lines))
                .cloned()
                .collect(),
        }
    }

    /// The class of `line`, with a space before it.
    pub fn class(&self, line: u32) -> &'static str {
        if self.picked.is_some_and(|picked| picked.contains(line)) {
            " picked"
        } else if self.marks.iter().any(|mark| mark.lines.contains(line)) {
            " quoted"
        } else {
            ""
        }
    }

    /// The quotes whose last line is `line`.
    pub fn ending(&self, line: u32) -> Vec<FileMark> {
        let ending = self.marks.iter().filter(|mark| mark.lines.last() == line);
        ending.cloned().collect()
    }
}

/// The number of `row` in the file as it is now, which a removed line has not.
pub fn new_number(row: &DiffRow) -> Option<u32> {
    match row {
        DiffRow::Line(line) => line.new_number,
        DiffRow::Folded { .. } => None,
    }
}

/// How many columns a character may take: a font of one width draws other scripts and pictures
/// wider.
fn columns_of(character: char) -> usize {
    match character {
        '\t' => TAB_COLUMNS,
        character if character.is_ascii() => 1,
        _ => 2,
    }
}

/// The text of a file, as its mode shows it. Slow for a long file: it colors the code.
pub fn body(source: &Source) -> Body {
    let Source {
        folder,
        path,
        mode,
        changed,
        moved_from,
        origin,
        read,
    } = source;
    let alone = |content: Content| Body {
        length: None,
        notes: Vec::new(),
        content,
    };
    let note = |note: String| Body {
        length: None,
        notes: vec![note],
        content: Content::Nothing,
    };
    let style = PathStyle::of(folder);
    // The daemon looked for a file the agent changed only where the agent may have moved it.
    let looked_where_moved = *origin == PathOrigin::Changed;
    if FileKind::of(path) == FileKind::Pdf {
        return alone(Content::Pdf);
    }
    let read = match read {
        Loadable::NotRequested | Loadable::Loading => return alone(Content::Loading),
        Loadable::Failed(error) => return note(file_content::unread_note(error)),
        Loadable::Loaded(read) => read,
    };
    let mut body = match read {
        FileRead::Missing(sentence) => {
            return note(file_content::missing_note(sentence, looked_where_moved));
        }
        FileRead::Choices(matches) => {
            let name = style.shown(&path.to_string_lossy()).into_owned();
            let heading = file_content::choices_heading(&name, matches.len(), looked_where_moved);
            let files = matches.iter().map(|path| choice(folder, path)).collect();
            return Body {
                length: None,
                notes: vec![heading],
                content: Content::Choices(files),
            };
        }
        FileRead::IgnoredChoices { matches, cut_short } => {
            return Body {
                length: None,
                notes: vec![file_lookup::choices_lead(matches.len())],
                content: Content::IgnoredChoices {
                    files: matches.clone(),
                    cut_short: *cut_short,
                },
            };
        }
        FileRead::NotFound(not_found) => return alone(Content::NotFound(not_found.clone())),
        FileRead::Image(image) => alone(Content::Image(Arc::new(image.clone()))),
        FileRead::Pdf(_) => alone(Content::Pdf),
        FileRead::Text { text, .. } if *mode == ViewMode::Preview => {
            let (shown, more) = render::split_lines(text, MAX_RENDERED_LINES);
            let shown = &cut_lines(shown);
            let full = style.resolve(&folder.to_string_lossy(), &path.to_string_lossy());
            let blocks = match style.parent(&full) {
                Some(parent) => render::parse_markdown_file(shown, folder, Path::new(parent)),
                None => render::parse_markdown(shown, folder),
            };
            alone(Content::Preview {
                blocks: Arc::new(blocks),
                more,
            })
        }
        FileRead::Text { text, .. } if *mode == ViewMode::WholeFile => whole(text, path, None),
        FileRead::Text { text, edits } => {
            match file_content::agent_diff(text, edits, *changed, Language::from_path(path)) {
                AgentDiff::WholeText { note } => whole(text, path, Some(note)),
                AgentDiff::BackToBefore { after_too_large } => Body {
                    length: None,
                    notes: after_note(after_too_large)
                        .chain([BACK_TO_BEFORE_NOTE.to_owned()])
                        .collect(),
                    content: Content::Nothing,
                },
                AgentDiff::Lines {
                    diff,
                    after_too_large,
                } => Body {
                    length: None,
                    notes: after_note(after_too_large).collect(),
                    content: Content::Lines(Lines::new(
                        vec![Group::new(None, diff.rows, diff.more)],
                        true,
                    )),
                },
                AgentDiff::Apart {
                    diffs,
                    after_too_large,
                } => {
                    let count = diffs.len();
                    let groups = diffs.into_iter().enumerate().map(|(at, diff)| {
                        let title = file_content::edit_title(at, count);
                        Group::new(Some(title), diff.rows, diff.more)
                    });
                    Body {
                        length: None,
                        notes: after_note(after_too_large)
                            .chain([file_content::APART_HINT.to_owned()])
                            .collect(),
                        content: Content::Lines(Lines::new(groups.collect(), true)),
                    }
                }
            }
        }
    };
    if let Some(from) = moved_from {
        let from = style.shown(&from.to_string_lossy()).into_owned();
        body.notes.insert(0, file_content::moved_note(&from));
    }
    body
}

fn after_note(after_too_large: bool) -> impl Iterator<Item = String> {
    after_too_large
        .then(|| AFTER_TOO_LARGE_NOTE.to_owned())
        .into_iter()
}

fn whole(text: &str, path: &Path, note: Option<&str>) -> Body {
    let lines = render::plain_lines(text, Language::from_path(path), 1, MAX_RENDERED_LINES);
    let rows = lines.rows.into_iter().map(DiffRow::Line).collect();
    Body {
        length: note
            .is_none()
            .then(|| format::count(text.lines().count(), "line", "lines")),
        notes: note.into_iter().map(str::to_owned).collect(),
        content: Content::Lines(Lines::new(vec![Group::new(None, rows, lines.more)], false)),
    }
}

/// A file as a row that names it, then the folder that holds it.
pub fn choice(folder: &Path, path: &Path) -> Choice {
    let ShownPath { name, place } = ShownPath::of(folder, path);
    Choice {
        path: path.to_owned(),
        name,
        folder: place,
    }
}

#[cfg(test)]
mod tests {
    use std::ops::RangeInclusive;

    use cockpit_app::render::{DiffLine, LineKind};
    use cockpit_app::sample::{ERROR_FILE, LEXER_FILE, TEST_FILE};
    use cockpit_app::state::actions;
    use cockpit_protocol::{
        BranchState, CheckoutKind, CheckoutState, Completeness, EditTexts, FileChange, FileEdit,
        FileStatus, GitStatus,
    };

    use super::*;
    use crate::demo;
    use crate::phone_state::PhoneState;

    /// The demo's first agent, on the file at `path`.
    fn on(path: &str, line: Option<u32>) -> (AppState, PhoneState, AgentId) {
        let (mut state, mut phone, agent) = demo::opened();
        phone.open_file(&mut state, agent, path.into(), line);
        demo::settle(&mut state);
        (state, phone, agent)
    }

    fn shown(state: &AppState, agent: AgentId) -> Body {
        let mut watch = FileWatch::default();
        watch.follow(state, agent);
        body(&watch.source().unwrap())
    }

    fn lines(body: Body) -> Lines {
        match body.content {
            Content::Lines(lines) => lines,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_link_opens_the_whole_file_on_its_line() {
        let (state, _, agent) = on(LEXER_FILE, Some(17));

        let head = head(&state, agent).unwrap();
        let body = shown(&state, agent);
        assert_eq!(body.length.as_deref(), Some("21 lines"));
        let lines = lines(body);

        assert_eq!((head.name.as_str(), head.line), ("lexer.rs", Some(17)));
        assert_eq!(head.mode, ViewMode::WholeFile);
        assert_eq!(head.words, ["src", "Rust"]);
        assert_eq!(
            head.counts,
            Some(LineCounts {
                added: 1,
                removed: 1
            })
        );
        assert_eq!(head.change, None);
        assert!(!lines.signs);
        assert_eq!(lines.groups[0].block_of(17), Some(0));
        assert_eq!(lines.groups[0].block_of(99), None);
        assert!(lines.columns > 100);
    }

    #[test]
    fn a_changed_file_shows_its_diff_and_its_place_among_the_changes() {
        let (mut state, mut phone, agent) = on(ERROR_FILE, None);
        let first = head(&state, agent).unwrap();
        let diff = lines(shown(&state, agent));
        let next = first.change.clone().unwrap().next.unwrap();
        phone.open_change(&mut state, agent, next);
        let second = head(&state, agent).unwrap();

        assert_eq!(first.mode, ViewMode::Diff);
        assert!(diff.signs);
        let change = first.change.unwrap();
        assert_eq!((change.number, change.count), (1, 6));
        assert_eq!(change.words(), "1 of 6. To change it, ask the agent.");
        assert_eq!(change.place(), "1 of 6");
        assert_eq!(change.previous, None);
        assert_eq!(second.path, Path::new(LEXER_FILE));
        let change = second.change.unwrap();
        assert_eq!(change.previous.as_deref(), Some(Path::new(ERROR_FILE)));
        assert_eq!(change.next.as_deref(), Some(Path::new(TEST_FILE)));
    }

    #[test]
    fn a_file_the_agent_did_not_change_says_so() {
        let (mut state, _, agent) = on("README.md", None);
        let preview = head(&state, agent).unwrap();
        let rendered = shown(&state, agent);
        actions::set_view_mode(&mut state, agent, ViewMode::Diff);
        let diff = shown(&state, agent);

        assert_eq!(preview.mode, ViewMode::Preview);
        assert_eq!(preview.words, ["not changed"]);
        assert_eq!(preview.modes.len(), 3);
        assert!(matches!(rendered.content, Content::Preview { more: 0, .. }));
        assert_eq!(
            diff.notes,
            ["This agent did not change the file. Here is its text."]
        );
        assert_eq!(head(&state, agent).unwrap().change, None);
    }

    #[test]
    fn a_name_of_several_files_lists_them_and_one_of_none_says_where_it_looked() {
        let (state, _, agent) = on("lib.rs", None);
        let several = shown(&state, agent);
        let (state, _, agent) = on("cache.rs", Some(10));
        let none = shown(&state, agent);
        let (state, _, agent) = on("/elsewhere/cache.rs", None);
        let missing = shown(&state, agent);

        assert_eq!(several.notes, ["2 files end with lib.rs. Pick one:"]);
        let Content::Choices(files) = several.content else {
            panic!("{several:?}");
        };
        assert_eq!(
            (files[0].name.as_str(), files[0].folder.as_str()),
            ("lib.rs", "src/")
        );
        assert!(matches!(none.content, Content::NotFound(_)));
        assert_eq!(missing.notes, ["/elsewhere/cache.rs does not exist."]);
    }

    #[test]
    fn an_images_or_a_pdfs_name_tells_it_from_a_text() {
        let (mut state, mut phone, agent) = demo::opened();
        phone.open_file(&mut state, agent, "docs/logo.png".into(), None);
        let coming = head(&state, agent).unwrap();
        demo::settle(&mut state);
        let image = shown(&state, agent);
        phone.open_file(&mut state, agent, "docs/grammar.pdf".into(), None);
        let pdf = shown(&state, agent);

        assert_eq!(coming.kind, FileKind::Image, "before it is read");
        assert!(matches!(image.content, Content::Image(_)));
        assert_eq!(pdf.content, Content::Pdf, "it is not read");
        assert_eq!(head(&state, agent).unwrap().kind, FileKind::Pdf);
        assert_eq!(FileKind::of(Path::new("src/pdf.rs")), FileKind::Text);
    }

    #[test]
    fn a_file_is_said_unchanged_only_once_that_is_known() {
        use cockpit_app::state::Loadable;

        let (mut state, _, agent) = on("README.md", None);
        let words = |state: &AppState| head(state, agent).unwrap().words;
        let known = words(&state);
        let entry = state.agents.get_mut(&agent).unwrap();
        let details = std::mem::take(&mut entry.details);
        let without_details = words(&state);
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.details = details;
        let Some(Loadable::Loaded(FileRead::Text { edits, .. })) =
            entry.files.get_mut(Path::new("README.md"))
        else {
            panic!("the file is read");
        };
        // The details come a moment after the edit.
        edits.push(FileEdit {
            path: "README.md".into(),
            old_text: "one".to_owned(),
            new_text: "two".to_owned(),
            texts: EditTexts::Kept,
        });
        let just_edited = words(&state);

        assert_eq!(known, ["not changed"]);
        assert_eq!(without_details, [""; 0]);
        assert_eq!(just_edited, [""; 0]);
    }

    #[test]
    fn a_file_with_uncommitted_changes_is_not_said_unchanged() {
        let (mut state, _, agent) = on("README.md", None);
        let clean = head(&state, agent).unwrap().words;
        let entry = state.agents.get_mut(&agent).unwrap();
        let root = entry.summary.folder.clone();
        let file = FileStatus {
            path: git::absolute(entry, Path::new("README.md")),
            change: FileChange::Modified,
            counts: None,
        };
        entry.git.status.value = Loadable::Loaded(GitStatus {
            checkouts: vec![CheckoutState {
                root,
                remote: None,
                kind: CheckoutKind::MainWorktree,
                branch: BranchState {
                    name: Some("main".to_owned()),
                    head: None,
                    upstream: None,
                },
                files: vec![file],
                completeness: Completeness::Complete,
            }],
        });
        let uncommitted = head(&state, agent).unwrap().words;

        assert_eq!(clean, ["not changed"]);
        assert_eq!(uncommitted, [""; 0]);
    }

    #[test]
    fn a_preview_cuts_a_line_as_long_as_a_file() {
        let (mut state, _, agent) = on("README.md", None);
        let entry = state.agents.get_mut(&agent).unwrap();
        let long = format!("short\n\n{}\n", "é".repeat(LINE_CHARS * 3));
        let read = FileRead::Text {
            text: long,
            edits: Vec::new(),
        };
        entry
            .files
            .insert("README.md".into(), Loadable::Loaded(read));

        let Content::Preview { blocks, .. } = shown(&state, agent).content else {
            panic!("a Markdown file opens rendered");
        };

        let text = render::blocks_plain_text(&blocks);
        assert_eq!(text.chars().count(), "short\n".len() + LINE_CHARS + 1);
    }

    #[test]
    fn a_long_file_draws_in_blocks() {
        let text = "line\n".repeat(BLOCK_LINES * 2 + 5);

        let lines = lines(whole(&text, Path::new("long.txt"), None));

        let sizes: Vec<usize> = lines.groups[0]
            .blocks
            .iter()
            .map(|rows| rows.len())
            .collect();
        assert_eq!(sizes, [BLOCK_LINES, BLOCK_LINES, 5]);
        assert_eq!(lines.groups[0].block_of(101), Some(1));
        assert_eq!((lines.columns, lines.digits), (4, 3));
    }

    #[test]
    fn a_pick_changes_only_the_blocks_it_touches() {
        let row = |number: u32| {
            DiffRow::Line(DiffLine {
                kind: LineKind::Context,
                old_number: Some(number),
                new_number: Some(number),
                segments: Vec::new(),
            })
        };
        let looks = LineLooks {
            picked: Some(LinePick::between(99, 101)),
            marks: vec![FileMark {
                quote: None,
                number: 1,
                lines: LinePick::between(3, 4),
                editing: true,
            }],
        };
        let block = |numbers: RangeInclusive<u32>| looks.on(&numbers.map(row).collect::<Vec<_>>());

        assert_eq!(block(1..=100), looks);
        assert_eq!(block(101..=200).marks, []);
        assert_eq!(block(201..=300), LineLooks::default());
        assert_eq!(
            [4, 5, 99].map(|line| looks.class(line)),
            [" quoted", "", " picked"]
        );
        assert_eq!(looks.ending(3), []);
        assert_eq!(looks.ending(4), looks.marks);
    }

    #[test]
    fn a_line_as_long_as_a_file_is_cut() {
        let text = format!(
            "let a = \"{}\"; // end\nshort\n",
            "é".repeat(LINE_CHARS * 3)
        );

        let lines = lines(whole(&text, Path::new("built.rs"), None));

        let length = |row: &DiffRow| match row {
            DiffRow::Line(line) => {
                let pieces = line.segments.iter();
                pieces
                    .map(|piece| piece.text.chars().count())
                    .sum::<usize>()
            }
            DiffRow::Folded { .. } => 0,
        };
        let rows = &lines.groups[0].blocks[0];
        assert_eq!(length(&rows[0]), LINE_CHARS + 1);
        assert_eq!(length(&rows[1]), 5);
    }

    #[test]
    fn the_text_is_made_again_only_when_it_changes() {
        let (mut state, _, agent) = on(ERROR_FILE, None);
        let mut watch = FileWatch::default();
        let first = watch.follow(&state, agent);
        state.agents.get_mut(&agent).unwrap().summary.turns += 1;
        let same = watch.follow(&state, agent);
        actions::set_view_mode(&mut state, agent, ViewMode::WholeFile);
        let whole = watch.follow(&state, agent);
        actions::close_file_view(&mut state, agent, Dock::Side);
        let closed = watch.follow(&state, agent);

        assert_eq!(first, same);
        assert_ne!(same, whole);
        assert_ne!(whole, closed);
        assert!(watch.source().is_none());
        assert_eq!(head(&state, agent), None);
    }

    #[test]
    fn the_changes_go_as_the_tree_lists_them() {
        let mut paths = [
            "b.rs",
            "/work/other/a.rs",
            "src/z.rs",
            "src/ui/a.rs",
            "A.rs",
        ]
        .map(Path::new);

        paths.sort_by_cached_key(|path| tree_order(PathStyle::Unix, path));

        assert_eq!(
            paths.map(|path| path.to_str().unwrap()),
            [
                "src/ui/a.rs",
                "src/z.rs",
                "A.rs",
                "b.rs",
                "/work/other/a.rs"
            ]
        );
    }
}
