//! Reopening the file tabs the user closed last: one tab, the tabs a menu closed together, or a
//! dock's files. Each agent has its own closes, for the session.

use std::path::{Path, PathBuf};

use cockpit_protocol::{AgentId, TerminalId};

use super::app_state::AppState;
use super::docks::{Dock, MAIN_DOCKS, TabKey};
use super::ui_state::{FilePlace, FileView};
use super::{actions, docks, terminals};
use crate::path_style::PathStyle;

/// The closes kept for each agent.
const MAX_CLOSES: usize = 20;

/// File tabs that closed together, and their dock as it was before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedTabs {
    /// Of the count of the notes, one of which may offer it back.
    id: u32,
    files: Vec<ClosedFile>,
    before: DockBefore,
}

/// The files of a dock its "×" closed, as the note that offers them back says them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedDock {
    /// The note's id, and the close's.
    pub id: u32,
    pub agent: AgentId,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClosedFile {
    path: PathBuf,
    pinned: bool,
    /// The main window's dock it goes to, once its pop-out window is gone.
    home: Dock,
}

/// A dock that shows files, before a close.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DockBefore {
    dock: Dock,
    files: Vec<ClosedFile>,
    /// Every tab, in the dock's order.
    tabs: Vec<TabKey>,
    view: FileView,
    terminals: TerminalsBefore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TerminalsBefore {
    Hidden,
    /// Their tabs showed, beside the file on screen.
    Beside,
    /// One of them was on screen, over the file.
    Over(TerminalId),
}

impl TerminalsBefore {
    fn of(state: &AppState, agent: AgentId, dock: Dock) -> Self {
        let over = match dock {
            Dock::Side => terminals::side_terminal(state, agent),
            Dock::Bottom => terminals::bottom_terminal(state, agent),
            Dock::Window(_) => None,
        };
        match over {
            Some(terminal) => Self::Over(terminal),
            None if docks::terminals_shown(state, agent, dock) => Self::Beside,
            None => Self::Hidden,
        }
    }
}

impl DockBefore {
    fn of(state: &AppState, agent: AgentId, dock: Dock) -> Option<Self> {
        let view = state.ui.file_view_in(agent, dock)?.clone();
        let files = docks::file_tabs_in(state, agent, dock)
            .into_iter()
            .map(|path| {
                let tab = TabKey::File(path.clone());
                let home = match dock {
                    Dock::Side | Dock::Bottom => dock,
                    Dock::Window(id) => state
                        .ui
                        .popouts
                        .get(&id)
                        .map_or(Dock::Side, |popout| popout.back_of(agent, &tab)),
                };
                ClosedFile {
                    pinned: docks::is_pinned(state, agent, &tab),
                    path,
                    home,
                }
            })
            .collect();
        Some(Self {
            dock,
            files,
            tabs: docks::tabs(state, agent, dock),
            view,
            terminals: TerminalsBefore::of(state, agent, dock),
        })
    }
}

/// Runs `close`, a close the user asked for, and keeps the file tabs it closes.
pub fn keeping(state: &mut AppState, agent: AgentId, close: impl FnOnce(&mut AppState)) {
    let docks: Vec<DockBefore> = state
        .ui
        .docks_of(agent)
        .into_iter()
        .filter_map(|dock| DockBefore::of(state, agent, dock))
        .collect();
    close(state);
    for before in docks {
        let mut files = before.files.clone();
        files.retain(|file| !is_open(state, agent, &file.path));
        if files.is_empty() {
            continue;
        }
        let id = state.ui.take_note_id();
        let kept = state.ui.closed_tabs.entry(agent).or_default();
        kept.push(ClosedTabs { id, files, before });
        let past = kept.len().saturating_sub(MAX_CLOSES);
        kept.drain(..past);
    }
}

/// As [`keeping`], for a dock's "×": a note offers the files back.
pub fn closing_dock(state: &mut AppState, agent: AgentId, close: impl FnOnce(&mut AppState)) {
    let last = |state: &AppState| {
        let style = PathStyle::of(&state.agents.get(&agent)?.summary.folder);
        let closed = state.ui.closed_tabs.get(&agent)?.last()?;
        Some(ClosedDock {
            id: closed.id,
            agent,
            text: closed_text(style, &closed.files),
        })
    };
    let before = last(state);
    keeping(state, agent, close);
    let after = last(state);
    if after != before {
        state.ui.closed_dock = after;
    }
}

fn closed_text(style: PathStyle, files: &[ClosedFile]) -> String {
    match files {
        [file] => {
            let path = file.path.to_string_lossy();
            format!("Closed {}", style.file_name(&path).unwrap_or(&path))
        }
        files => format!("Closed {} files", files.len()),
    }
}

/// Brings back the files the note offers, and shows their agent.
pub fn undo(state: &mut AppState) {
    let Some(note) = state.ui.closed_dock.take() else {
        return;
    };
    let Some(kept) = state.ui.closed_tabs.get_mut(&note.agent) else {
        return;
    };
    let Some(at) = kept.iter().position(|closed| closed.id == note.id) else {
        return;
    };
    let closed = kept.remove(at);
    if state.ui.selected != Some(note.agent) {
        actions::select_agent(state, note.agent);
    }
    if let Some(closed) = still_closed(state, note.agent, closed) {
        put_back(state, note.agent, closed);
    }
}

/// Brings back the selected agent's last close that has a file to bring back: a file the user
/// opened again since is none.
pub fn reopen(state: &mut AppState) {
    let Some(agent) = state.ui.selected else {
        return;
    };
    loop {
        let last = state.ui.closed_tabs.get_mut(&agent).and_then(Vec::pop);
        let Some(closed) = last else {
            return;
        };
        state.ui.closed_dock.take_if(|note| note.id == closed.id);
        if let Some(closed) = still_closed(state, agent, closed) {
            return put_back(state, agent, closed);
        }
    }
}

/// `closed` without the files opened again since. `None` when none is left.
fn still_closed(state: &AppState, agent: AgentId, mut closed: ClosedTabs) -> Option<ClosedTabs> {
    closed
        .files
        .retain(|file| !is_open(state, agent, &file.path));
    (!closed.files.is_empty()).then_some(closed)
}

/// Whether a dock has a tab for `path`.
fn is_open(state: &AppState, agent: AgentId, path: &Path) -> bool {
    let dock = docks::dock_of_file(state, agent, path);
    docks::file_tabs_in(state, agent, dock)
        .iter()
        .any(|tab| tab == path)
}

fn put_back(state: &mut AppState, agent: AgentId, closed: ClosedTabs) {
    let ClosedTabs {
        id: _,
        files,
        before,
    } = closed;
    // The file the dock showed, else the last of those that closed.
    let shown = files
        .iter()
        .find(|file| file.path == before.view.path)
        .or(files.last());
    let Some(shown) = shown.cloned() else {
        return;
    };
    let place = if shown.path == before.view.path {
        before.view.to_place()
    } else {
        start_of(&shown.path)
    };
    let window_open = match before.dock {
        Dock::Window(id) => state
            .ui
            .popouts
            .get(&id)
            .is_some_and(|popout| popout.agents.contains(&agent)),
        Dock::Side | Dock::Bottom => true,
    };
    let dock_of = |file: &ClosedFile| {
        if window_open { before.dock } else { file.home }
    };
    let dock = dock_of(&shown);
    let dock_closed = state.ui.file_view_in(agent, dock).is_none();

    actions::show_place_in(state, agent, place, dock);
    for file in files.iter().filter(|file| file.path != shown.path) {
        add_tab(state, agent, &file.path, dock_of(file));
    }
    if dock_closed && let Some(view) = state.ui.file_view_in_mut(agent, dock) {
        view.back = before.view.back;
        view.forward = before.view.forward;
    }
    let docks = if window_open {
        vec![before.dock]
    } else {
        MAIN_DOCKS.to_vec()
    };
    for dock in docks {
        let there: Vec<ClosedFile> = files
            .iter()
            .filter(|file| dock_of(file) == dock)
            .cloned()
            .collect();
        arrange(state, agent, &there, &before.tabs, dock);
    }
    // Terminals that stayed on screen as the files closed leave the file on top.
    if dock_closed && dock == before.dock && !docks::terminals_shown(state, agent, dock) {
        show_terminals(state, agent, dock, before.terminals);
    }
}

/// The file as it opens, with no line marked and no mode chosen.
fn start_of(path: &Path) -> FilePlace {
    FilePlace {
        path: path.to_owned(),
        line: None,
        mode: None,
        commit: None,
    }
}

/// Gives `path` its tab in `dock`, which shows another file.
fn add_tab(state: &mut AppState, agent: AgentId, path: &Path, dock: Dock) {
    let listed = dock == Dock::Side
        && state.ui.shown.changed_tabs
        && state
            .agents
            .get(&agent)
            .is_some_and(|entry| entry.has_changed(path));
    let Some(view) = state.ui.file_view_in_mut(agent, dock) else {
        // Its dock shows nothing yet, as when the tabs of a window go to both docks.
        return actions::show_place_in(state, agent, start_of(path), dock);
    };
    view.closed.remove(path);
    if !listed && !view.opened.iter().any(|opened| opened == path) {
        view.opened.push(path.to_owned());
    }
}

/// Pins those of `files`, all in `dock`, that were pinned, and puts each where `tabs` had it.
fn arrange(
    state: &mut AppState,
    agent: AgentId,
    files: &[ClosedFile],
    tabs: &[TabKey],
    dock: Dock,
) {
    let back: Vec<TabKey> = files
        .iter()
        .map(|file| TabKey::File(file.path.clone()))
        .collect();
    for (file, tab) in files.iter().zip(&back) {
        if file.pinned && !docks::is_pinned(state, agent, tab) {
            docks::toggle_pin(state, agent, tab);
        }
    }
    let mut order = docks::tabs(state, agent, dock);
    order.retain(|tab| !back.contains(tab));
    for tab in &back {
        let at = place_in(&order, tab, tabs);
        order.insert(at, tab.clone());
    }
    // From the last, so that the tab each goes before is in place.
    for (at, tab) in order.iter().enumerate().rev() {
        if back.contains(tab) {
            docks::move_tab(state, agent, tab, dock, order.get(at.saturating_add(1)));
        }
    }
}

/// Where `tab` goes in `order`: after the nearest tab that came before it in `tabs`, else before
/// the nearest that came after it, else first.
fn place_in(order: &[TabKey], tab: &TabKey, tabs: &[TabKey]) -> usize {
    let position = |wanted: &TabKey| order.iter().position(|shown| shown == wanted);
    let Some(was) = tabs.iter().position(|before| before == tab) else {
        return order.len();
    };
    let (before, after) = tabs.split_at(was);
    before
        .iter()
        .rev()
        .find_map(position)
        .map(|at| at.saturating_add(1))
        .or_else(|| after.iter().find_map(position))
        .unwrap_or(0)
}

/// Shows the terminals of a dock that closed as they were.
fn show_terminals(state: &mut AppState, agent: AgentId, dock: Dock, before: TerminalsBefore) {
    match before {
        TerminalsBefore::Hidden => {}
        TerminalsBefore::Beside => {
            state.ui.terminal_docks.insert((agent, dock));
        }
        TerminalsBefore::Over(terminal) => {
            // It may have ended, or moved, since.
            if docks::terminals_in(state, agent, dock).contains(&terminal) {
                terminals::show(state, agent, terminal);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use cockpit_protocol::{AgentDetails, AgentStatus, ChangedFile};

    use super::*;
    use crate::state::drafts::Drafts;
    use crate::state::notes::{self, Note};
    use crate::state::tab_menu::{self, TabGroup};
    use crate::state::ui_state::{TabMenuOrigin, Travel, ViewMode};
    use crate::state::{Loadable, state_with, summary};

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn open(state: &mut AppState, path: &str) {
        actions::open_file(state, agent(), PathBuf::from(path), None);
    }

    fn close(state: &mut AppState, path: &str) {
        actions::close_tab(state, agent(), Path::new(path));
    }

    /// The agent with these files open in its side dock, the last one shown.
    fn with_files(files: &[&str]) -> AppState {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        actions::select_agent(&mut state, agent());
        for file in files {
            open(&mut state, file);
        }
        state
    }

    /// The agent changed these files.
    fn change(state: &mut AppState, files: &[&str]) {
        let changed_files = files
            .iter()
            .map(|path| ChangedFile {
                path: PathBuf::from(path),
                lines_added: 1,
                lines_removed: 0,
            })
            .collect();
        state.agents.get_mut(&agent()).unwrap().details = Loadable::Loaded(AgentDetails {
            changed_files,
            ..AgentDetails::default()
        });
    }

    /// The dock's file tabs, and the file it shows.
    fn shown_in(state: &AppState, dock: Dock) -> (Vec<String>, Option<String>) {
        let tabs = docks::file_tabs_in(state, agent(), dock);
        let shown = state.ui.file_view_in(agent(), dock);
        (
            tabs.iter().map(|tab| tab.display().to_string()).collect(),
            shown.map(|view| view.path.display().to_string()),
        )
    }

    fn files(tabs: &[&str], shown: &str) -> (Vec<String>, Option<String>) {
        let tabs = tabs.iter().map(|tab| (*tab).to_owned()).collect();
        (tabs, Some(shown.to_owned()))
    }

    #[test]
    fn a_closed_tab_comes_back_in_its_place_and_shows() {
        let mut state = with_files(&["a.rs", "b.rs", "c.rs"]);

        close(&mut state, "b.rs");
        reopen(&mut state);

        assert_eq!(
            shown_in(&state, Dock::Side),
            files(&["a.rs", "b.rs", "c.rs"], "b.rs")
        );
    }

    #[test]
    fn each_press_brings_back_the_close_before() {
        let mut state = with_files(&["a.rs", "b.rs", "c.rs"]);
        close(&mut state, "a.rs");
        close(&mut state, "c.rs");

        reopen(&mut state);
        let once = shown_in(&state, Dock::Side);
        reopen(&mut state);
        let twice = shown_in(&state, Dock::Side);
        reopen(&mut state);

        assert_eq!(once, files(&["b.rs", "c.rs"], "c.rs"));
        assert_eq!(twice, files(&["a.rs", "b.rs", "c.rs"], "a.rs"));
        assert_eq!(shown_in(&state, Dock::Side), twice);
    }

    #[test]
    fn a_closed_dock_comes_back_with_its_file_its_mode_and_its_history() {
        let mut state = with_files(&["a.rs", "b.rs"]);
        actions::open_file(&mut state, agent(), PathBuf::from("c.md"), Some(7));
        actions::set_view_mode(&mut state, agent(), ViewMode::Preview);
        let place = |state: &AppState| {
            let view = state.ui.file_view_in(agent(), Dock::Side).unwrap();
            (view.to_place(), view.back.clone())
        };
        let before = place(&state);
        let tabs = shown_in(&state, Dock::Side);

        actions::close_file_panel(&mut state, agent());
        let closed = shown_in(&state, Dock::Side);
        reopen(&mut state);

        assert_eq!(closed, (Vec::new(), None));
        assert_eq!(shown_in(&state, Dock::Side), tabs);
        assert_eq!(place(&state), before);
        actions::travel_files(&mut state, agent(), Travel::Back);
        assert_eq!(shown_in(&state, Dock::Side).1.as_deref(), Some("b.rs"));
    }

    #[test]
    fn a_docks_cross_offers_its_files_back_and_a_tabs_close_does_not() {
        let mut state = with_files(&["a.rs", "src/b.rs"]);
        close(&mut state, "a.rs");
        let after_a_tab = notes::listed(&state.ui);

        actions::close_file_panel(&mut state, agent());
        let one_file = notes::listed(&state.ui);
        reopen(&mut state);
        let once_back = notes::listed(&state.ui);
        reopen(&mut state);
        actions::close_file_panel(&mut state, agent());
        let two_files = notes::listed(&state.ui);

        let texts = |notes: &[Note]| -> Vec<String> {
            notes.iter().map(|note| note.text.clone()).collect()
        };
        assert!(after_a_tab.is_empty());
        assert_eq!(texts(&one_file), ["Closed b.rs"]);
        assert!(once_back.is_empty());
        assert_eq!(texts(&two_files), ["Closed 2 files"]);
    }

    #[test]
    fn a_file_of_a_windows_machine_is_named_without_its_folders() {
        let mut state = with_files(&["src\\b.rs"]);
        state.agents.get_mut(&agent()).unwrap().summary.folder = PathBuf::from(r"C:\work\shop");

        actions::close_file_panel(&mut state, agent());

        assert_eq!(notes::listed(&state.ui)[0].text, "Closed b.rs");
    }

    #[test]
    fn the_notes_undo_brings_its_dock_back_whatever_closed_or_opened_since() {
        let mut state = with_files(&["a.rs", "b.rs"]);
        state.agents.insert(
            AgentId::new(2),
            state_with(vec![summary(2, AgentStatus::Idle)])
                .agents
                .remove(&AgentId::new(2))
                .unwrap(),
        );
        actions::close_file_panel(&mut state, agent());
        open(&mut state, "c.rs");
        close(&mut state, "c.rs");
        actions::select_agent(&mut state, AgentId::new(2));

        undo(&mut state);

        assert_eq!(state.ui.selected, Some(agent()));
        assert_eq!(
            shown_in(&state, Dock::Side),
            files(&["a.rs", "b.rs"], "b.rs")
        );
        assert!(notes::listed(&state.ui).is_empty());
        reopen(&mut state);
        assert_eq!(shown_in(&state, Dock::Side).1.as_deref(), Some("c.rs"));
    }

    #[test]
    fn the_changed_files_come_back_but_those_closed_before() {
        let mut state = with_files(&["notes.md"]);
        change(&mut state, &["a.rs", "b.rs", "c.rs"]);
        close(&mut state, "b.rs");
        let tabs = shown_in(&state, Dock::Side);

        actions::close_file_panel(&mut state, agent());
        reopen(&mut state);
        let dock_back = shown_in(&state, Dock::Side);
        reopen(&mut state);

        assert_eq!(dock_back, tabs);
        assert_eq!(
            shown_in(&state, Dock::Side),
            files(&["a.rs", "b.rs", "c.rs", "notes.md"], "b.rs")
        );
    }

    #[test]
    fn a_dock_reopened_beside_a_file_opened_since_keeps_it() {
        let mut state = with_files(&["a.rs", "b.rs"]);
        actions::close_file_panel(&mut state, agent());
        open(&mut state, "new.rs");

        reopen(&mut state);

        assert_eq!(
            shown_in(&state, Dock::Side),
            files(&["a.rs", "b.rs", "new.rs"], "b.rs")
        );
        actions::travel_files(&mut state, agent(), Travel::Back);
        assert_eq!(shown_in(&state, Dock::Side).1.as_deref(), Some("new.rs"));
    }

    #[test]
    fn a_file_opened_again_by_hand_is_no_close_to_bring_back() {
        let mut state = with_files(&["a.rs", "b.rs", "c.rs"]);
        close(&mut state, "a.rs");
        close(&mut state, "b.rs");
        open(&mut state, "b.rs");

        reopen(&mut state);

        assert_eq!(shown_in(&state, Dock::Side).1.as_deref(), Some("a.rs"));
    }

    #[test]
    fn the_tabs_a_menu_closes_together_come_back_together() {
        let mut state = with_files(&["a.rs", "b.rs", "c.rs"]);
        let mut drafts = Drafts::default();

        tab_menu::close(
            &mut state,
            &mut drafts,
            agent(),
            Path::new("b.rs"),
            TabGroup::Others,
            TabMenuOrigin::Tabs,
        );
        let left = shown_in(&state, Dock::Side);
        reopen(&mut state);

        assert_eq!(left, files(&["b.rs"], "b.rs"));
        assert_eq!(
            shown_in(&state, Dock::Side),
            files(&["a.rs", "b.rs", "c.rs"], "c.rs")
        );
    }

    #[test]
    fn a_pinned_tab_comes_back_pinned() {
        let mut state = with_files(&["a.rs", "b.rs", "c.rs"]);
        let pinned = |path: &str| TabKey::File(PathBuf::from(path));
        docks::toggle_pin(&mut state, agent(), &pinned("c.rs"));
        docks::toggle_pin(&mut state, agent(), &pinned("a.rs"));

        close(&mut state, "c.rs");
        reopen(&mut state);

        assert_eq!(
            shown_in(&state, Dock::Side),
            files(&["c.rs", "a.rs", "b.rs"], "c.rs")
        );
        assert!(docks::is_pinned(&state, agent(), &pinned("c.rs")));
    }

    #[test]
    fn a_tab_comes_back_in_the_bottom_dock() {
        let mut state = with_files(&["a.rs", "b.rs"]);
        actions::move_file(&mut state, agent(), Path::new("b.rs"), Dock::Bottom, None);

        actions::close_bottom_dock(&mut state, agent());
        reopen(&mut state);

        assert_eq!(shown_in(&state, Dock::Side), files(&["a.rs"], "a.rs"));
        assert_eq!(shown_in(&state, Dock::Bottom), files(&["b.rs"], "b.rs"));
    }

    #[test]
    fn a_move_to_another_dock_is_no_close() {
        let mut state = with_files(&["a.rs", "b.rs"]);
        actions::move_file(&mut state, agent(), Path::new("b.rs"), Dock::Bottom, None);
        actions::pop_out_file(&mut state, agent(), Path::new("a.rs")).unwrap();
        let before = state.ui.file_views.clone();

        reopen(&mut state);

        assert_eq!(state.ui.file_views, before);
    }

    #[test]
    fn a_tab_of_a_window_that_closed_comes_back_in_the_main_window() {
        let mut state = with_files(&["a.rs", "b.rs"]);
        actions::move_file(&mut state, agent(), Path::new("b.rs"), Dock::Bottom, None);
        let window = actions::pop_out_file(&mut state, agent(), Path::new("b.rs")).unwrap();

        close(&mut state, "b.rs");
        assert!(!state.ui.popouts.contains_key(&window));
        reopen(&mut state);

        assert!(state.ui.popouts.is_empty());
        assert_eq!(shown_in(&state, Dock::Bottom), files(&["b.rs"], "b.rs"));
    }

    #[test]
    fn a_tab_comes_back_in_its_window_while_that_is_open() {
        let mut state = with_files(&["a.rs", "b.rs", "c.rs"]);
        let window = actions::pop_out_file(&mut state, agent(), Path::new("a.rs")).unwrap();
        actions::move_file_to_window(&mut state, agent(), Path::new("b.rs"), Some(window));

        close(&mut state, "b.rs");
        reopen(&mut state);

        assert_eq!(
            shown_in(&state, Dock::Window(window)),
            files(&["a.rs", "b.rs"], "b.rs")
        );
    }

    #[test]
    fn an_agent_keeps_its_latest_closes_only_and_not_another_agents() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        open(&mut state, "kept.rs");
        for index in 0..=MAX_CLOSES {
            let name = format!("{index}.rs");
            open(&mut state, &name);
            close(&mut state, &name);
        }

        let kept = state.ui.closed_tabs.get(&agent()).map(Vec::len);
        actions::select_agent(&mut state, AgentId::new(2));
        reopen(&mut state);

        assert_eq!(kept, Some(MAX_CLOSES));
        assert!(
            !state
                .ui
                .file_views
                .contains_key(&(AgentId::new(2), Dock::Side))
        );
        assert_eq!(state.ui.closed_tabs.get(&agent()).map(Vec::len), kept);
    }
}
