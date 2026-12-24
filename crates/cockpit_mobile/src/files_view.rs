//! The files of an agent as their screen draws them: its folder as a tree, with what the agent
//! changed and read.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use cockpit_app::path_style::{self, PathStyle};
use cockpit_app::state::file_names::ShortPath;
use cockpit_app::state::file_tree::{
    self, FileTree, Footprint, GoneFile, LineCounts, RowKind, TreeFilter, TreeRow,
};
use cockpit_app::state::{AppState, Revision};
use cockpit_protocol::{AgentId, ChangedFile};

/// Follows what an agent's tree shows from. The state changes many times a second while an agent
/// works, and a tree of thousands of rows is slow to make: it is made again only when this changes.
#[derive(Debug, Default)]
pub struct TreeWatch {
    seen: Option<Seen>,
    /// Counts the changes.
    version: u64,
}

#[derive(Debug)]
struct Seen {
    folder: PathBuf,
    /// What the footprint comes from.
    revision: Revision,
    changed: Vec<ChangedFile>,
    footprint: Footprint,
    tree: FileTree,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesView {
    /// The folder's own name.
    pub title: String,
    pub place: String,
    pub filter: TreeFilter,
    pub changed: usize,
    pub read: usize,
    pub can_collapse: bool,
    /// A folder is being listed.
    pub reading: bool,
    /// What the shown search looks for, empty without one.
    pub search: String,
    pub rows: Vec<Rc<FileRow>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    pub row: TreeRow,
    /// Names the row among the others, the same while its folder opens or closes.
    pub key: String,
    /// The name, without the folders of a file a search found.
    pub name: String,
    /// The folders of a file a search found.
    pub found_in: Option<String>,
}

impl TreeWatch {
    /// Takes what `state` holds of `agent`. The number returned changes when the tree must be made
    /// again.
    pub fn follow(&mut self, state: &AppState, agent: AgentId) -> u64 {
        let Some(entry) = state.agents.get(&agent) else {
            if self.seen.take().is_some() {
                self.version += 1;
            }
            return self.version;
        };
        let changed = entry
            .details
            .loaded()
            .map_or(&[][..], |details| details.changed_files.as_slice());
        let revision = entry.transcript.revision();
        let folder = &entry.summary.folder;
        let same_tree = self
            .seen
            .as_ref()
            .is_some_and(|seen| seen.tree == entry.tree && seen.folder == *folder);
        if same_tree
            && let Some(seen) = &mut self.seen
            && seen.changed == changed
        {
            if seen.revision == revision {
                return self.version;
            }
            // Most changes of the chat touch no file.
            let footprint = file_tree::footprint_of(state, entry);
            seen.revision = revision;
            if footprint == seen.footprint {
                return self.version;
            }
        }
        self.seen = Some(Seen {
            folder: folder.clone(),
            revision,
            changed: changed.to_vec(),
            footprint: file_tree::footprint_of(state, entry),
            tree: entry.tree.clone(),
        });
        self.version += 1;
        self.version
    }

    /// The files as last followed, or `None` once the agent is gone.
    pub fn view(&self) -> Option<FilesView> {
        let Seen {
            folder,
            footprint,
            tree,
            ..
        } = self.seen.as_ref()?;
        let place = path_style::shown(folder);
        let title = PathStyle::of(folder)
            .file_name(&folder.to_string_lossy())
            .map_or_else(|| place.clone(), str::to_owned);
        let mut keys: HashMap<String, usize> = HashMap::new();
        let rows = file_tree::rows(tree, folder, footprint)
            .into_iter()
            .map(|row| {
                let mut key = row_key(&row);
                // Two names that are not UTF-8 can read the same once they are text.
                let repeats = keys.entry(key.clone()).or_default();
                if *repeats > 0 {
                    key = format!("{key} {repeats}");
                }
                *repeats += 1;
                let found = tree.search.is_some() && row.kind == RowKind::File;
                let (name, found_in) = if found {
                    let short = ShortPath::new(folder, &row.path);
                    let (name, folders) = short.name_and_folders();
                    (name.to_owned(), Some(folders))
                } else {
                    (row.name.clone(), None)
                };
                Rc::new(FileRow {
                    row,
                    key,
                    name,
                    found_in: found_in.filter(|folders| !folders.is_empty()),
                })
            })
            .collect();
        Some(FilesView {
            title,
            place,
            filter: tree.shown_filter(),
            changed: file_tree::changed_count(tree, folder, footprint),
            read: footprint.read.len(),
            can_collapse: file_tree::can_collapse(tree, folder, footprint),
            reading: tree.listings.values().any(|listing| listing.reading),
            search: tree
                .search
                .as_ref()
                .map(|search| search.name.clone())
                .unwrap_or_default(),
            rows,
        })
    }
}

impl FileRow {
    /// The lines the agent changed in the file.
    pub fn counts(&self) -> Option<LineCounts> {
        self.row.marks.change
    }

    pub fn class(&self) -> String {
        let marks = &self.row.marks;
        let mut classes = vec!["tree-row"];
        if marks.ignored {
            classes.push("ignored");
        }
        if marks.change.is_some() {
            classes.push("changed");
        }
        match marks.gone {
            Some(GoneFile::Deleted) => classes.push("deleted"),
            Some(GoneFile::Unclear) => classes.push("gone"),
            None => {}
        }
        classes.join(" ")
    }

    /// The dot at the end of the row, with what it says: the agent read the file, or changed one in
    /// the closed folder.
    pub fn dot(&self) -> Option<(&'static str, &'static str)> {
        let marks = &self.row.marks;
        let closed = matches!(self.row.kind, RowKind::Folder { open: false, .. });
        if closed && marks.holds_change {
            Some(("tree-dot holds", "Holds a file the agent changed"))
        } else if marks.read && marks.change.is_none() {
            Some(("tree-dot", "Read by the agent"))
        } else {
            None
        }
    }
}

/// Names `row`, whether it is open or not. A folder can show twice, each time with its own way to
/// start.
fn row_key(row: &TreeRow) -> String {
    let kind = match row.kind {
        RowKind::Folder { starts_open, .. } => {
            if starts_open {
                "open-folder"
            } else {
                "folder"
            }
        }
        RowKind::File => "file",
        RowKind::Section => "section",
        RowKind::Loading => "loading",
        RowKind::Note => "note",
    };
    let TreeRow {
        path, name, depth, ..
    } = row;
    format!("{kind} {depth} {} {name}", path.display())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use cockpit_app::sample::{self, PARSER_FOLDER, in_folder};
    use cockpit_app::state::file_tree::OUTSIDE_SECTION;
    use cockpit_protocol::{DirEntry, ItemBody, ToolCallStatus};

    use super::*;
    use crate::demo;

    /// The files of the demo's first agent, opened.
    fn opened() -> (AppState, AgentId) {
        let (mut state, mut phone, agent) = demo::opened();
        phone.open_files(&mut state, agent);
        demo::settle(&mut state);
        (state, agent)
    }

    fn view(state: &AppState, agent: AgentId) -> FilesView {
        let mut watch = TreeWatch::default();
        watch.follow(state, agent);
        watch.view().unwrap()
    }

    fn names(view: &FilesView) -> Vec<&str> {
        view.rows.iter().map(|row| row.name.as_str()).collect()
    }

    #[test]
    fn the_folder_lists_with_what_the_agent_changed_and_read() {
        let (mut state, agent) = opened();
        let closed = view(&state, agent);
        let folder = |name: &str| {
            let row = closed.rows.iter().find(|row| row.name == name).unwrap();
            Rc::clone(row)
        };
        let src = folder("src");

        file_tree::toggle_folder(&mut state, agent, &src.row);
        demo::settle(&mut state);
        let open = view(&state, agent);

        assert_eq!(
            (closed.title.as_str(), closed.place.as_str()),
            ("calc-parser", PARSER_FOLDER)
        );
        assert_eq!((closed.changed, closed.read), (6, 1));
        assert!(names(&closed).contains(&OUTSIDE_SECTION));
        assert_eq!(src.dot().unwrap().0, "tree-dot holds");
        assert_eq!(folder("docs").dot(), None);
        assert!(!closed.can_collapse || open.can_collapse);
        let lexer = open.rows.iter().find(|row| row.name == "lexer.rs").unwrap();
        assert_eq!(
            lexer.counts(),
            Some(LineCounts {
                added: 1,
                removed: 1
            })
        );
        assert_eq!(lexer.class(), "tree-row changed");
        let opened = open.rows.iter().find(|row| row.name == "src").unwrap();
        assert_eq!(opened.dot(), None, "the file itself shows");
        assert_eq!(opened.key, src.key, "the row stays while it opens");
    }

    #[test]
    fn a_search_shows_each_files_name_then_its_folders() {
        let (mut state, agent) = opened();
        file_tree::set_filter(&mut state, agent, TreeFilter::Changed);
        file_tree::set_search(&mut state, agent, " lex ");
        demo::settle(&mut state);

        let view = view(&state, agent);

        assert_eq!(view.search, "lex");
        assert_eq!(
            view.filter,
            TreeFilter::All,
            "a search goes through all the files"
        );
        assert_eq!(names(&view), ["lexer.rs"]);
        assert_eq!(view.rows[0].found_in.as_deref(), Some("src"));
    }

    #[test]
    fn two_names_that_read_the_same_have_a_key_each() {
        use cockpit_app::state::Loadable;

        let (mut state, agent) = opened();
        let tree = &mut state.agents.get_mut(&agent).unwrap().tree;
        let listing = tree.listings.get_mut(Path::new(PARSER_FOLDER)).unwrap();
        let Loadable::Loaded(listed) = &mut listing.entries else {
            panic!("the folder is listed");
        };
        let unreadable = DirEntry {
            name: "caf\u{fffd}.txt".to_owned(),
            ..listed.entries.last().unwrap().clone()
        };
        listed.entries.extend([unreadable.clone(), unreadable]);

        let view = view(&state, agent);

        let keys: BTreeSet<&str> = view.rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys.len(), view.rows.len());
    }

    #[test]
    fn the_tree_is_made_again_only_when_it_changes() {
        let (mut state, agent) = opened();
        let mut watch = TreeWatch::default();
        let first = watch.follow(&state, agent);
        let entry = state.agents.get_mut(&agent).unwrap();
        entry
            .transcript
            .append(sample::item(900, None, sample::text("No file here.")));
        let after_words = watch.follow(&state, agent);
        file_tree::set_filter(&mut state, agent, TreeFilter::Changed);
        let after_filter = watch.follow(&state, agent);
        let same = watch.follow(&state, agent);
        state.agents.remove(&agent);
        let gone = watch.follow(&state, agent);

        assert_eq!(first, after_words);
        assert_ne!(after_words, after_filter);
        assert_eq!(after_filter, same);
        assert_ne!(same, gone);
        assert_eq!(watch.view(), None);
    }

    #[test]
    fn a_file_the_agent_reads_shows_so_at_once() {
        let (mut state, agent) = opened();
        let mut watch = TreeWatch::default();
        let before = watch.follow(&state, agent);
        let path = in_folder(PARSER_FOLDER, Path::new("README.md"));
        let mut call = sample::bash("", "", ToolCallStatus::Done, None);
        call.tool = "Read".to_owned();
        call.input = serde_json::json!({ "file_path": path });
        let read = ItemBody::ToolCall(call);
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.transcript.append(sample::item(900, None, read));

        let after = watch.follow(&state, agent);

        assert_ne!(before, after);
        assert_eq!(watch.view().unwrap().read, 2);
    }
}
