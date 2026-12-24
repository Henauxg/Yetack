//! The tabs of an agent's two docks: which dock each terminal sits in, the order the user drags
//! the tabs into, and the pinned tabs, which come first. A tab the user never moved keeps its
//! place after the moved ones, in the order it came.
//!
//! The side dock holds the file view's files and the terminals moved there. The bottom dock holds
//! the other terminals. A pop-out window is a dock of its own, which the preferences never keep.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cockpit_protocol::{AgentId, TerminalId};
use serde::{Deserialize, Serialize};

use super::app_state::AppState;
use crate::machine::MachineId;
pub use crate::prefs::{Dock, MAIN_DOCKS, PopoutId};

/// A tab, as the order and the pins name it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabKey {
    /// A file, as the file view names it: relative to the agent's folder when inside it.
    File(PathBuf),
    Terminal(TerminalId),
}

// The prefixes of the keys the page names tabs by.
const FILE_KEY_PREFIX: &str = "file:";
pub const TERMINAL_KEY_PREFIX: &str = "terminal:";

impl TabKey {
    /// The key the page's drag script hands back.
    pub fn to_page(&self) -> String {
        match self {
            Self::File(path) => format!("{FILE_KEY_PREFIX}{}", path.display()),
            Self::Terminal(terminal) => format!("{TERMINAL_KEY_PREFIX}{}", terminal.get()),
        }
    }

    pub fn from_page(key: &str) -> Option<Self> {
        if let Some(path) = key.strip_prefix(FILE_KEY_PREFIX) {
            return Some(Self::File(PathBuf::from(path)));
        }
        let terminal = key.strip_prefix(TERMINAL_KEY_PREFIX)?.parse().ok()?;
        Some(Self::Terminal(TerminalId::new(terminal)))
    }
}

/// A dock's order and pins.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DockTabs {
    /// The tabs as the user last arranged them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<TabKey>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub pinned: BTreeSet<TabKey>,
}

impl DockTabs {
    pub fn is_empty(&self) -> bool {
        self.order.is_empty() && self.pinned.is_empty()
    }

    /// `tabs` in the dock's order: the pinned ones first, then the others, each in the order the
    /// user left them. Tabs the order does not name follow, as `tabs` has them.
    pub fn arrange(&self, mut tabs: Vec<TabKey>) -> Vec<TabKey> {
        let rank = |tab: &TabKey| {
            self.order
                .iter()
                .position(|ordered| ordered == tab)
                .unwrap_or(usize::MAX)
        };
        tabs.sort_by_cached_key(|tab| (!self.pinned.contains(tab), rank(tab)));
        tabs
    }

    fn forget(&mut self, tab: &TabKey) {
        self.order.retain(|ordered| ordered != tab);
        self.pinned.remove(tab);
    }

    fn retain(&mut self, keep: impl Fn(&TabKey) -> bool) {
        self.order.retain(&keep);
        self.pinned.retain(&keep);
    }
}

/// An agent's docks, as the preferences keep them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentLayout {
    #[serde(skip_serializing_if = "DockTabs::is_empty")]
    pub side: DockTabs,
    #[serde(skip_serializing_if = "DockTabs::is_empty")]
    pub bottom: DockTabs,
    /// The dock each terminal sits in. A terminal missing here sits in the agent's default dock.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub terminals: BTreeMap<TerminalId, Dock>,
    /// The order and the pins of the pop-out windows' tabs.
    #[serde(skip)]
    pub windows: BTreeMap<PopoutId, DockTabs>,
}

impl AgentLayout {
    pub fn is_empty(&self) -> bool {
        self.side.is_empty()
            && self.bottom.is_empty()
            && self.terminals.is_empty()
            && self.windows.is_empty()
    }

    /// The layout as the preferences keep it, for an agent of `machine`: its terminals by their
    /// daemon's ids. A terminal of another machine is left out: its ids start again when its
    /// daemon restarts, which the agent's own outlive.
    pub fn to_daemon(&self, machine: MachineId) -> Self {
        self.map_terminals(|terminal| {
            (MachineId::of_terminal(terminal) == machine)
                .then(|| MachineId::daemon_terminal(terminal))
        })
    }

    /// A layout the preferences keep, for an agent of `machine`, by the app's terminal ids.
    pub fn to_app(&self, machine: MachineId) -> Self {
        self.map_terminals(|terminal| Some(machine.app_terminal(terminal)))
    }

    /// The layout with each terminal `map` names in its place, and without those it drops.
    fn map_terminals(&self, map: impl Fn(TerminalId) -> Option<TerminalId>) -> Self {
        let tab = |tab: &TabKey| match tab {
            TabKey::File(path) => Some(TabKey::File(path.clone())),
            TabKey::Terminal(terminal) => map(*terminal).map(TabKey::Terminal),
        };
        let dock = |tabs: &DockTabs| DockTabs {
            order: tabs.order.iter().filter_map(tab).collect(),
            pinned: tabs.pinned.iter().filter_map(tab).collect(),
        };
        Self {
            side: dock(&self.side),
            bottom: dock(&self.bottom),
            terminals: self
                .terminals
                .iter()
                .filter_map(|(terminal, place)| Some((map(*terminal)?, *place)))
                .collect(),
            windows: BTreeMap::new(),
        }
    }

    /// The dock's order and pins, or `None` for a pop-out window that has none yet.
    fn dock(&self, dock: Dock) -> Option<&DockTabs> {
        match dock {
            Dock::Side => Some(&self.side),
            Dock::Bottom => Some(&self.bottom),
            Dock::Window(id) => self.windows.get(&id),
        }
    }

    fn dock_mut(&mut self, dock: Dock) -> &mut DockTabs {
        match dock {
            Dock::Side => &mut self.side,
            Dock::Bottom => &mut self.bottom,
            Dock::Window(id) => self.windows.entry(id).or_default(),
        }
    }

    fn all_docks_mut(&mut self) -> impl Iterator<Item = &mut DockTabs> {
        [&mut self.side, &mut self.bottom]
            .into_iter()
            .chain(self.windows.values_mut())
    }
}

fn layout(state: &AppState, agent: AgentId) -> Option<&AgentLayout> {
    state.ui.layouts.get(&agent)
}

/// Writes `change` into the agent's layout, and drops a layout left empty.
fn change_layout(state: &mut AppState, agent: AgentId, change: impl FnOnce(&mut AgentLayout)) {
    let layout = state.ui.layouts.entry(agent).or_default();
    change(layout);
    if layout.is_empty() {
        state.ui.layouts.remove(&agent);
    }
}

/// The dock a terminal of `agent` opens in when nothing else says.
pub fn default_dock(state: &AppState, agent: AgentId) -> Dock {
    state
        .daemon_machine(agent)
        .map_or(state.prefs.terminal.place, |machine| {
            state
                .prefs
                .terminal
                .agent(machine, MachineId::daemon_agent(agent))
        })
}

/// The dock `terminal` sits in.
pub fn terminal_dock(state: &AppState, agent: AgentId, terminal: TerminalId) -> Dock {
    layout(state, agent)
        .and_then(|layout| layout.terminals.get(&terminal).copied())
        .unwrap_or_else(|| default_dock(state, agent))
}

/// The dock a tab sits in.
pub fn tab_dock(state: &AppState, agent: AgentId, tab: &TabKey) -> Dock {
    match tab {
        TabKey::File(path) => dock_of_file(state, agent, path),
        TabKey::Terminal(terminal) => terminal_dock(state, agent, *terminal),
    }
}

/// The dock that holds the tab of `path`: the bottom dock or a pop-out window when its file view
/// has it, else the side dock.
pub fn dock_of_file(state: &AppState, agent: AgentId, path: &Path) -> Dock {
    state
        .ui
        .docks_of(agent)
        .into_iter()
        .filter(|&dock| dock != Dock::Side)
        .find(|&dock| opened_in(state, agent, dock).iter().any(|tab| tab == path))
        .unwrap_or(Dock::Side)
}

/// The files opened in `dock`'s file view, the changed files aside.
fn opened_in(state: &AppState, agent: AgentId, dock: Dock) -> Vec<PathBuf> {
    state
        .ui
        .file_view_in(agent, dock)
        .map(|view| view.tabs(&[]))
        .unwrap_or_default()
}

/// The agent's terminals in `dock`, in the order they opened.
pub fn terminals_in(state: &AppState, agent: AgentId, dock: Dock) -> Vec<TerminalId> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    entry
        .terminals
        .tabs
        .iter()
        .map(|tab| tab.terminal)
        .filter(|&terminal| terminal_dock(state, agent, terminal) == dock)
        .collect()
}

/// Whether the terminals of `agent`'s `dock` show. A pop-out window's always do.
pub fn terminals_shown(state: &AppState, agent: AgentId, dock: Dock) -> bool {
    matches!(dock, Dock::Window(_)) || state.ui.terminal_docks.contains(&(agent, dock))
}

/// The tabs `dock` shows, in its order: its files, and its terminals when they show. The side
/// dock's file tabs include the changed files, where the app lists them. The bottom dock's hold
/// only the files opened there.
pub fn tabs(state: &AppState, agent: AgentId, dock: Dock) -> Vec<TabKey> {
    let mut tabs = Vec::new();
    if let (Some(entry), Some(view)) =
        (state.agents.get(&agent), state.ui.file_view_in(agent, dock))
    {
        // A changed file whose tab is in another dock is not the side dock's.
        let changed = match dock {
            Dock::Side if state.ui.shown.changed_tabs => {
                let elsewhere: Vec<PathBuf> = state
                    .ui
                    .docks_of(agent)
                    .into_iter()
                    .filter(|&other| other != Dock::Side)
                    .flat_map(|other| opened_in(state, agent, other))
                    .collect();
                let mut changed = entry.changed_paths();
                changed.retain(|path| !elsewhere.contains(path));
                changed
            }
            Dock::Side | Dock::Bottom | Dock::Window(_) => Vec::new(),
        };
        tabs.extend(view.tabs(&changed).into_iter().map(TabKey::File));
    }
    if terminals_shown(state, agent, dock) {
        tabs.extend(
            terminals_in(state, agent, dock)
                .into_iter()
                .map(TabKey::Terminal),
        );
    }
    match layout(state, agent).and_then(|layout| layout.dock(dock)) {
        Some(order) => order.arrange(tabs),
        None => tabs,
    }
}

/// The file tabs of the dock the file actions act on, in its order.
pub fn file_tabs(state: &AppState, agent: AgentId) -> Vec<PathBuf> {
    file_tabs_in(state, agent, state.ui.active_files_dock(agent))
}

/// The file tabs of `dock`, in its order.
pub fn file_tabs_in(state: &AppState, agent: AgentId, dock: Dock) -> Vec<PathBuf> {
    tabs(state, agent, dock)
        .into_iter()
        .filter_map(|tab| match tab {
            TabKey::File(path) => Some(path),
            TabKey::Terminal(_) => None,
        })
        .collect()
}

pub fn is_pinned(state: &AppState, agent: AgentId, tab: &TabKey) -> bool {
    let dock = tab_dock(state, agent, tab);
    layout(state, agent)
        .and_then(|layout| layout.dock(dock))
        .is_some_and(|order| order.pinned.contains(tab))
}

/// Puts `tab` in `to`, just before `before`, or at the end when `before` is `None`. A pinned tab
/// stays among the pinned ones, and another tab after them. A file's tab moves to another dock
/// with `actions::move_file`, which calls this.
pub fn move_tab(
    state: &mut AppState,
    agent: AgentId,
    tab: &TabKey,
    to: Dock,
    before: Option<&TabKey>,
) {
    let from = tab_dock(state, agent, tab);
    let pinned = is_pinned(state, agent, tab);
    let left: Vec<TabKey> = tabs(state, agent, from)
        .into_iter()
        .filter(|shown| shown != tab)
        .collect();
    let mut arrived: Vec<TabKey> = if from == to {
        left.clone()
    } else {
        tabs(state, agent, to)
    };
    let at = before
        .and_then(|before| arrived.iter().position(|shown| shown == before))
        .unwrap_or(arrived.len());
    arrived.insert(at, tab.clone());
    change_layout(state, agent, |layout| {
        if from != to {
            let source = layout.dock_mut(from);
            let old: Vec<TabKey> = source
                .order
                .iter()
                .filter(|old| *old != tab)
                .cloned()
                .collect();
            source.order = keep_hidden(&old, left);
            source.pinned.remove(tab);
        }
        let target = layout.dock_mut(to);
        target.order = keep_hidden(&target.order, arrived);
        if pinned {
            target.pinned.insert(tab.clone());
        }
        if let TabKey::Terminal(terminal) = tab {
            layout.terminals.insert(*terminal, to);
        }
    });
}

/// Pins `tab`, at the end of the pinned tabs, or unpins it, at the start of the others.
pub fn toggle_pin(state: &mut AppState, agent: AgentId, tab: &TabKey) {
    let dock = tab_dock(state, agent, tab);
    let mut tabs = tabs(state, agent, dock);
    let Some(from) = tabs.iter().position(|shown| shown == tab) else {
        return;
    };
    let moved = tabs.remove(from);
    change_layout(state, agent, |layout| {
        let dock = layout.dock_mut(dock);
        if !dock.pinned.remove(tab) {
            dock.pinned.insert(tab.clone());
        }
        let at = tabs
            .iter()
            .filter(|shown| dock.pinned.contains(shown))
            .count();
        tabs.insert(at, moved);
        dock.order = keep_hidden(&dock.order, tabs);
    });
}

/// Gives each of the agent's terminals that has no dock yet the agent's default dock, so that a
/// later change of the default leaves it where it is.
pub fn settle_terminals(state: &mut AppState, agent: AgentId) {
    let default = default_dock(state, agent);
    let Some(entry) = state.agents.get(&agent) else {
        return;
    };
    let terminals: Vec<TerminalId> = entry
        .terminals
        .tabs
        .iter()
        .map(|tab| tab.terminal)
        .collect();
    change_layout(state, agent, |layout| {
        for terminal in terminals {
            layout.terminals.entry(terminal).or_insert(default);
        }
    });
}

/// `shown`, the tabs a dock shows in a new order, with the tabs `old` holds that it does not show,
/// such as hidden terminals, each before the shown tab that followed it in `old`.
fn keep_hidden(old: &[TabKey], mut shown: Vec<TabKey>) -> Vec<TabKey> {
    let visible: Vec<TabKey> = shown.clone();
    for (index, tab) in old.iter().enumerate() {
        if visible.contains(tab) || shown.contains(tab) {
            continue;
        }
        let next = old
            .iter()
            .skip(index + 1)
            .find(|later| visible.contains(later));
        let at = next
            .and_then(|next| shown.iter().position(|placed| placed == next))
            .unwrap_or(shown.len());
        shown.insert(at, tab.clone());
    }
    shown
}

/// Puts a new terminal in `dock`, after its tabs.
pub fn place_terminal(state: &mut AppState, agent: AgentId, terminal: TerminalId, dock: Dock) {
    change_layout(state, agent, |layout| {
        layout.terminals.insert(terminal, dock);
    });
}

/// The terminals the agent's layout gives a dock.
pub fn placed_terminals(state: &AppState, agent: AgentId) -> Vec<TerminalId> {
    layout(state, agent).map_or_else(Vec::new, |layout| {
        layout.terminals.keys().copied().collect()
    })
}

/// Drops a closed tab from its dock's order and pins.
pub fn forget_tab(state: &mut AppState, agent: AgentId, tab: &TabKey) {
    change_layout(state, agent, |layout| {
        for dock in layout.all_docks_mut() {
            dock.forget(tab);
        }
        if let TabKey::Terminal(terminal) = tab {
            layout.terminals.remove(terminal);
        }
    });
}

/// Drops the file tabs of `dock`'s file view, which closed.
pub fn forget_files(state: &mut AppState, agent: AgentId, dock: Dock) {
    change_layout(state, agent, |layout| {
        layout
            .dock_mut(dock)
            .retain(|tab| matches!(tab, TabKey::Terminal(_)));
    });
}

/// The pop-out windows that hold tabs of `agent` that go back to the main window's `dock`, each
/// with how many: its files, terminals and pages.
pub fn away_tabs(state: &AppState, agent: AgentId, dock: Dock) -> Vec<(PopoutId, usize)> {
    state
        .ui
        .popouts
        .iter()
        .filter(|(_, popout)| popout.agents.contains(&agent))
        .map(|(&id, popout)| {
            let window = Dock::Window(id);
            let tabs = tabs(state, agent, window)
                .iter()
                .filter(|tab| popout.back_of(agent, tab) == dock)
                .count();
            let pages = state
                .ui
                .pages
                .agent_tabs(window, agent)
                .iter()
                .filter(|page| page.home == dock)
                .count();
            (id, tabs.saturating_add(pages))
        })
        .filter(|&(_, tabs)| tabs > 0)
        .collect()
}

/// Drops the order and the pins of `agent`'s tabs in the pop-out window `id`, which they left.
pub fn forget_window(state: &mut AppState, agent: AgentId, id: PopoutId) {
    change_layout(state, agent, |layout| {
        layout.windows.remove(&id);
    });
}

/// Keeps the terminals the daemon lists: a terminal that ended while the app was away goes from
/// the layout.
pub fn keep_terminals(state: &mut AppState, agent: AgentId, listed: &BTreeSet<TerminalId>) {
    let kept = |tab: &TabKey| match tab {
        TabKey::File(_) => true,
        TabKey::Terminal(terminal) => listed.contains(terminal),
    };
    change_layout(state, agent, |layout| {
        for dock in layout.all_docks_mut() {
            dock.retain(kept);
        }
        layout
            .terminals
            .retain(|terminal, _| listed.contains(terminal));
    });
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use cockpit_protocol::{AgentDetails, AgentStatus, ChangedFile};

    use super::*;
    use crate::state::actions::TabDrop;
    use crate::state::fixtures::MACHINE;
    use crate::state::pages::{self, PageKey};
    use crate::state::tab_menu::TabGroup;
    use crate::state::ui_state::Popout;
    use crate::state::{
        AgentEntry, Drafts, Loadable, TabMenuOrigin, ViewMode, WindowSpot, actions, state_with,
        summary,
    };

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    /// The agent with the files a.rs to d.rs open, in that order.
    fn with_tabs() -> AppState {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        for name in ["a.rs", "b.rs", "c.rs", "d.rs"] {
            actions::open_file(&mut state, agent(), PathBuf::from(name), None);
        }
        state
    }

    fn names(state: &AppState) -> Vec<String> {
        file_tabs(state, agent())
            .iter()
            .map(|tab| tab.display().to_string())
            .collect()
    }

    #[test]
    fn a_dragged_tab_lands_before_the_tab_it_was_dropped_on_or_at_the_end() {
        let mut state = with_tabs();

        move_tab(
            &mut state,
            agent(),
            &file("d.rs"),
            Dock::Side,
            Some(&file("b.rs")),
        );
        let before_b = names(&state);
        move_tab(&mut state, agent(), &file("a.rs"), Dock::Side, None);
        actions::open_file(&mut state, agent(), PathBuf::from("e.rs"), None);

        assert_eq!(before_b, ["a.rs", "d.rs", "b.rs", "c.rs"]);
        assert_eq!(names(&state), ["d.rs", "b.rs", "c.rs", "a.rs", "e.rs"]);
    }

    #[test]
    fn a_pinned_tab_goes_after_the_pinned_ones_and_back_after_them_when_unpinned() {
        let mut state = with_tabs();

        toggle_pin(&mut state, agent(), &file("c.rs"));
        toggle_pin(&mut state, agent(), &file("d.rs"));
        let pinned = names(&state);
        toggle_pin(&mut state, agent(), &file("c.rs"));

        assert_eq!(pinned, ["c.rs", "d.rs", "a.rs", "b.rs"]);
        assert_eq!(names(&state), ["d.rs", "c.rs", "a.rs", "b.rs"]);
        assert!(is_pinned(&state, agent(), &file("d.rs")));
        assert!(!is_pinned(&state, agent(), &file("c.rs")));
    }

    #[test]
    fn a_closed_tab_leaves_the_order_and_the_pins() {
        let mut state = with_tabs();
        toggle_pin(&mut state, agent(), &file("c.rs"));

        actions::close_tab(&mut state, agent(), Path::new("c.rs"));
        actions::open_file(&mut state, agent(), PathBuf::from("c.rs"), None);

        assert_eq!(names(&state), ["a.rs", "b.rs", "d.rs", "c.rs"]);
        assert!(!is_pinned(&state, agent(), &file("c.rs")));
    }

    fn shown(state: &AppState, dock: Dock) -> Option<String> {
        let view = state.ui.file_view_in(agent(), dock)?;
        Some(view.path.display().to_string())
    }

    fn files_in(state: &AppState, dock: Dock) -> Vec<String> {
        file_tabs_in(state, agent(), dock)
            .iter()
            .map(|tab| tab.display().to_string())
            .collect()
    }

    #[test]
    fn the_side_dock_closes_when_its_only_file_moves_to_the_bottom() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        actions::open_file(&mut state, agent(), PathBuf::from("a.rs"), None);

        actions::move_file(&mut state, agent(), Path::new("a.rs"), Dock::Bottom, None);

        assert!(!crate::state::terminals::side_open(&state, agent()));
        assert_eq!(shown(&state, Dock::Bottom).as_deref(), Some("a.rs"));
    }

    #[test]
    fn a_file_changed_after_its_move_to_the_bottom_keeps_its_one_tab() {
        let mut state = with_tabs();
        actions::move_file(&mut state, agent(), Path::new("b.rs"), Dock::Bottom, None);

        let entry = state.agents.get_mut(&agent()).unwrap();
        entry.details = crate::state::Loadable::Loaded(cockpit_protocol::AgentDetails {
            changed_files: vec![cockpit_protocol::ChangedFile {
                path: PathBuf::from("/work/project-1/b.rs"),
                lines_added: 1,
                lines_removed: 0,
            }],
            ..cockpit_protocol::AgentDetails::default()
        });

        assert_eq!(files_in(&state, Dock::Side), ["a.rs", "c.rs", "d.rs"]);
        assert_eq!(files_in(&state, Dock::Bottom), ["b.rs"]);
    }

    /// Pops `name` out of its dock, and returns the window.
    fn popped(state: &mut AppState, name: &str) -> PopoutId {
        actions::pop_out_file(state, agent(), Path::new(name)).unwrap()
    }

    #[test]
    fn a_file_popped_out_comes_back_and_shows_when_its_window_closes() {
        let mut state = with_tabs();
        let id = popped(&mut state, "b.rs");
        let window = Dock::Window(id);
        let (side, in_window) = (files_in(&state, Dock::Side), files_in(&state, window));

        actions::close_popout(&mut state, id);

        assert_eq!(side, ["a.rs", "c.rs", "d.rs"]);
        assert_eq!(in_window, ["b.rs"]);
        assert_eq!(
            files_in(&state, Dock::Side),
            ["a.rs", "c.rs", "d.rs", "b.rs"]
        );
        assert_eq!(shown(&state, Dock::Side).as_deref(), Some("b.rs"));
        assert!(state.ui.popouts.is_empty());
        assert_eq!(state.ui.docks_of(agent()), MAIN_DOCKS);
        assert_eq!(shown(&state, window), None, "the window's view goes");
    }

    #[test]
    fn a_tab_moves_between_windows_and_back_to_the_dock_it_first_left() {
        let mut state = with_tabs();
        let first = popped(&mut state, "c.rs");
        let second = actions::pop_out_file(&mut state, agent(), Path::new("c.rs"));
        let open: Vec<PopoutId> = state.ui.popouts.keys().copied().collect();

        actions::move_file_to_main(&mut state, agent(), Path::new("c.rs"));

        assert!(second.is_some_and(|second| second != first));
        assert_eq!(
            open,
            second.into_iter().collect::<Vec<_>>(),
            "the first one closed"
        );
        assert!(state.ui.popouts.is_empty());
        assert_eq!(
            files_in(&state, Dock::Side),
            ["a.rs", "b.rs", "d.rs", "c.rs"]
        );
    }

    #[test]
    fn a_window_holds_the_tabs_of_several_agents_and_each_goes_back_to_its_own() {
        let mut state = with_tabs();
        state.agents.insert(
            AgentId::new(2),
            AgentEntry::new(summary(2, AgentStatus::Idle)),
        );
        actions::open_file(&mut state, AgentId::new(2), PathBuf::from("notes.md"), None);
        let id = popped(&mut state, "a.rs");

        let joined = actions::move_file_to_window(
            &mut state,
            AgentId::new(2),
            Path::new("notes.md"),
            Some(id),
        );
        let popout = state.ui.popouts.get(&id).cloned();
        actions::close_popout(&mut state, id);

        assert_eq!(joined, Some(id));
        assert_eq!(
            popout.as_ref().map(|popout| popout.agents.clone()),
            Some(vec![agent(), AgentId::new(2)])
        );
        assert_eq!(
            popout.and_then(|popout| popout.shown),
            Some(AgentId::new(2))
        );
        assert!(state.ui.popouts.is_empty());
        assert_eq!(
            files_in(&state, Dock::Side),
            ["b.rs", "c.rs", "d.rs", "a.rs"]
        );
        let second: Vec<PathBuf> = file_tabs_in(&state, AgentId::new(2), Dock::Side);
        assert_eq!(second, [PathBuf::from("notes.md")]);
    }

    #[test]
    fn an_agent_whose_last_tab_leaves_a_shared_window_leaves_the_window() {
        let mut state = with_tabs();
        state.agents.insert(
            AgentId::new(2),
            AgentEntry::new(summary(2, AgentStatus::Idle)),
        );
        actions::open_file(&mut state, AgentId::new(2), PathBuf::from("notes.md"), None);
        let id = popped(&mut state, "a.rs");
        actions::move_file_to_window(&mut state, AgentId::new(2), Path::new("notes.md"), Some(id));

        actions::close_tab(&mut state, AgentId::new(2), Path::new("notes.md"));

        let popout = state.ui.popouts.get(&id);
        assert_eq!(
            popout.map(|popout| popout.agents.clone()),
            Some(vec![agent()])
        );
        assert_eq!(popout.and_then(|popout| popout.shown), Some(agent()));
    }

    fn second() -> AgentId {
        AgentId::new(2)
    }

    /// The first agent's a.rs popped out, then the second agent's notes.md and plan.md moved into
    /// its window, which shows a.rs again.
    fn shared_window() -> (AppState, PopoutId) {
        let mut state = with_tabs();
        state
            .agents
            .insert(second(), AgentEntry::new(summary(2, AgentStatus::Idle)));
        for name in ["notes.md", "plan.md"] {
            actions::open_file(&mut state, second(), PathBuf::from(name), None);
        }
        let id = popped(&mut state, "a.rs");
        for name in ["notes.md", "plan.md"] {
            actions::move_file_to_window(&mut state, second(), Path::new(name), Some(id));
        }
        actions::show_file(&mut state, agent(), PathBuf::from("a.rs"));
        (state, id)
    }

    fn shown_agent(state: &AppState, id: PopoutId) -> Option<AgentId> {
        state.ui.popouts.get(&id).and_then(|popout| popout.shown)
    }

    #[test]
    fn closing_or_moving_a_tab_of_an_agent_a_window_does_not_show_leaves_the_window_as_it_is() {
        let (mut closed, id) = shared_window();
        let (mut moved, _) = shared_window();
        let (mut others, _) = shared_window();

        actions::close_tab(&mut closed, second(), Path::new("plan.md"));
        actions::move_file_to_main(&mut moved, second(), Path::new("plan.md"));
        others.ui.pressed_dock.insert(second(), Dock::Window(id));
        crate::state::tab_menu::close(
            &mut others,
            &mut Drafts::default(),
            second(),
            Path::new("notes.md"),
            TabGroup::Others,
            TabMenuOrigin::Tabs,
        );

        for state in [&closed, &moved, &others] {
            assert_eq!(shown_agent(state, id), Some(agent()));
            let view = state.ui.file_view_in(second(), Dock::Window(id));
            assert_eq!(
                view.map(|view| view.path.clone()),
                Some(PathBuf::from("notes.md"))
            );
        }
    }

    fn dropped(dock: Dock, before: Option<&str>, group_before: Option<AgentId>) -> TabDrop {
        TabDrop::Dock {
            dock,
            before: before.map(file),
            group_before,
        }
    }

    #[test]
    fn a_tab_dropped_on_a_window_lands_before_the_tab_it_was_dropped_on() {
        let mut state = with_tabs();
        let id = popped(&mut state, "a.rs");
        let window = Dock::Window(id);

        actions::drop_file(
            &mut state,
            agent(),
            Path::new("c.rs"),
            dropped(window, Some("a.rs"), None),
        );
        let arrived = files_in(&state, window);
        actions::drop_file(
            &mut state,
            agent(),
            Path::new("a.rs"),
            dropped(window, Some("c.rs"), None),
        );

        assert_eq!(arrived, ["c.rs", "a.rs"]);
        assert_eq!(files_in(&state, window), ["a.rs", "c.rs"]);
        assert_eq!(files_in(&state, Dock::Side), ["b.rs", "d.rs"]);
        let popout = state.ui.popouts.get(&id);
        assert_eq!(
            popout.map(|popout| popout.back_of(agent(), &file("c.rs"))),
            Some(Dock::Side)
        );
    }

    #[test]
    fn a_tab_dropped_from_one_window_on_another_keeps_the_dock_it_goes_back_to() {
        let mut state = with_tabs();
        actions::move_file(&mut state, agent(), Path::new("b.rs"), Dock::Bottom, None);
        let first = popped(&mut state, "a.rs");
        let second = popped(&mut state, "b.rs");

        actions::drop_file(
            &mut state,
            agent(),
            Path::new("b.rs"),
            dropped(Dock::Window(first), None, None),
        );

        let open: Vec<PopoutId> = state.ui.popouts.keys().copied().collect();
        assert_eq!(open, [first], "the window left empty closes");
        assert_ne!(first, second);
        assert_eq!(files_in(&state, Dock::Window(first)), ["a.rs", "b.rs"]);
        let popout = state.ui.popouts.get(&first);
        assert_eq!(
            popout.map(|popout| popout.back_of(agent(), &file("b.rs"))),
            Some(Dock::Bottom)
        );
    }

    #[test]
    fn the_tab_of_an_agent_new_to_a_window_opens_its_group_where_it_was_dropped() {
        let (mut state, id) = shared_window();
        let third = AgentId::new(3);
        state
            .agents
            .insert(third, AgentEntry::new(summary(3, AgentStatus::Idle)));
        actions::open_file(&mut state, third, PathBuf::from("x.md"), None);
        let mut last = state.clone();

        actions::drop_file(
            &mut state,
            third,
            Path::new("x.md"),
            dropped(Dock::Window(id), None, Some(second())),
        );
        actions::drop_file(
            &mut last,
            third,
            Path::new("x.md"),
            dropped(Dock::Window(id), None, None),
        );

        let agents = |state: &AppState| {
            state
                .ui
                .popouts
                .get(&id)
                .map(|popout| popout.agents.clone())
        };
        assert_eq!(agents(&state), Some(vec![agent(), third, second()]));
        assert_eq!(agents(&last), Some(vec![agent(), second(), third]));
        assert_eq!(shown_agent(&state, id), Some(third));
    }

    #[test]
    fn another_agents_tab_dropped_on_the_main_window_goes_back_to_its_dock_and_shows_there() {
        let (mut state, id) = shared_window();
        state.ui.selected = Some(agent());

        actions::drop_file(
            &mut state,
            agent(),
            Path::new("a.rs"),
            dropped(Dock::Side, Some("c.rs"), None),
        );
        actions::drop_file(
            &mut state,
            second(),
            Path::new("plan.md"),
            dropped(Dock::Bottom, None, None),
        );

        assert_eq!(
            files_in(&state, Dock::Side),
            ["b.rs", "a.rs", "c.rs", "d.rs"]
        );
        let back: Vec<PathBuf> = file_tabs_in(&state, second(), Dock::Side);
        assert_eq!(
            back,
            [PathBuf::from("plan.md")],
            "back to its own side dock"
        );
        assert_eq!(
            state.ui.selected,
            Some(second()),
            "the main window shows it"
        );
        let popout = state.ui.popouts.get(&id);
        assert_eq!(
            popout.map(|popout| popout.agents.clone()),
            Some(vec![second()])
        );
        assert_eq!(
            file_tabs_in(&state, second(), Dock::Window(id)),
            [PathBuf::from("notes.md")]
        );
    }

    #[test]
    fn a_tab_dropped_outside_every_window_opens_a_window_there() {
        let mut state = with_tabs();
        let spot = WindowSpot { x: -1200, y: 300 };

        actions::drop_file(
            &mut state,
            agent(),
            Path::new("b.rs"),
            TabDrop::NewWindow(Some(spot)),
        );

        let popouts: Vec<&Popout> = state.ui.popouts.values().collect();
        assert_eq!(popouts.len(), 1);
        assert_eq!(
            popouts.first().and_then(|popout| popout.opens_at),
            Some(spot)
        );
        let id = state.ui.popouts.keys().next().copied();
        assert_eq!(
            id.map(|id| files_in(&state, Dock::Window(id))),
            Some(vec!["b.rs".to_owned()])
        );
    }

    #[test]
    fn the_main_windows_chip_counts_only_the_tabs_still_in_windows() {
        let mut state = with_tabs();
        let id = popped(&mut state, "a.rs");
        actions::move_file_to_window(&mut state, agent(), Path::new("b.rs"), Some(id));

        actions::close_tab(&mut state, agent(), Path::new("b.rs"));

        assert_eq!(away_tabs(&state, agent(), Dock::Side), [(id, 1)]);
    }

    /// The agent's map in a window counts in the chip of the dock it goes back to, alone or beside
    /// a file.
    #[test]
    fn the_main_windows_chip_counts_the_agents_pages_in_windows() {
        let mut state = with_tabs();
        state.ui.selected = Some(agent());
        crate::state::agent_map::toggle(&mut state);
        let map = PageKey::AgentMap(agent());
        let id = pages::move_to_window(&mut state, map, None, None).unwrap();
        let alone = away_tabs(&state, agent(), Dock::Side);
        actions::move_file_to_window(&mut state, agent(), Path::new("a.rs"), Some(id));

        assert_eq!(state.ui.pages.home_of(&map), Some(Dock::Side));
        assert_eq!(alone, [(id, 1)]);
        assert_eq!(away_tabs(&state, agent(), Dock::Side), [(id, 2)]);
    }

    #[test]
    fn a_window_that_shows_another_agents_tab_reads_its_file_again() {
        use crate::state::app_state::FoundAmong;
        use crate::state::{FileRead, Reread};

        let (mut state, id) = shared_window();
        for (owner, name) in [(agent(), "a.rs"), (second(), "plan.md")] {
            let path = Path::new(name);
            let read = FileRead::unedited("one\n");
            actions::show_read_file(
                &mut state,
                owner,
                path,
                path,
                read,
                None,
                FoundAmong::ListedFiles,
            );
        }

        let mut closed = state.clone();
        actions::show_file(&mut state, second(), PathBuf::from("plan.md"));
        actions::close_tab(&mut closed, agent(), Path::new("a.rs"));

        for state in [&state, &closed] {
            assert_eq!(shown_agent(state, id), Some(second()));
            let entry = &state.agents[&second()];
            assert_eq!(
                entry.file_freshness[Path::new("plan.md")].reread,
                Reread::Wanted
            );
        }
    }

    #[test]
    fn an_app_without_the_changed_tabs_lists_only_the_files_opened() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.ui.shown.changed_tabs = false;
        let changed = ["a.rs", "b.rs"].map(|name| ChangedFile {
            path: PathBuf::from(name),
            lines_added: 1,
            lines_removed: 0,
        });
        let entry = state.agents.get_mut(&agent()).unwrap();
        entry.details = Loadable::Loaded(AgentDetails {
            changed_files: changed.to_vec(),
            ..AgentDetails::default()
        });
        let open = |state: &mut AppState, name: &str| {
            actions::open_file(state, agent(), PathBuf::from(name), None);
            names(state)
        };

        let one = open(&mut state, "a.rs");
        let two = open(&mut state, "c.rs");
        actions::close_tab(&mut state, agent(), Path::new("a.rs"));
        let closed = names(&state);
        let again = open(&mut state, "a.rs");

        assert_eq!(one, ["a.rs"]);
        assert_eq!(two, ["a.rs", "c.rs"], "a changed file keeps its tab");
        assert_eq!(closed, ["c.rs"]);
        assert_eq!(again, ["c.rs", "a.rs"]);
    }

    #[test]
    fn a_changed_file_in_a_window_has_no_tab_in_the_side_dock() {
        let mut state = with_tabs();
        let window = Dock::Window(popped(&mut state, "b.rs"));

        let entry = state.agents.get_mut(&agent()).unwrap();
        entry.details = Loadable::Loaded(AgentDetails {
            changed_files: vec![ChangedFile {
                path: PathBuf::from("/work/project-1/b.rs"),
                lines_added: 1,
                lines_removed: 0,
            }],
            ..AgentDetails::default()
        });

        assert_eq!(files_in(&state, Dock::Side), ["a.rs", "c.rs", "d.rs"]);
        assert_eq!(files_in(&state, window), ["b.rs"]);
    }

    #[test]
    fn opening_a_file_whose_tab_is_in_a_window_brings_the_window_forward() {
        let mut state = with_tabs();
        let id = popped(&mut state, "b.rs");
        state.ui.raise = None;

        actions::open_file(&mut state, agent(), PathBuf::from("b.rs"), Some(3));
        let first = state.ui.raise;
        actions::show_file(&mut state, agent(), PathBuf::from("b.rs"));

        assert_eq!(first.map(|raise| raise.window), Some(id));
        assert_ne!(state.ui.raise, first, "a second request is a change too");
        assert_eq!(shown(&state, Dock::Window(id)).as_deref(), Some("b.rs"));
    }

    #[test]
    fn closing_a_windows_last_tab_closes_the_window() {
        let mut state = with_tabs();
        popped(&mut state, "d.rs");

        actions::close_tab(&mut state, agent(), Path::new("d.rs"));

        assert!(state.ui.popouts.is_empty());
        assert_eq!(files_in(&state, Dock::Side), ["a.rs", "b.rs", "c.rs"]);
    }

    #[test]
    fn the_main_windows_ctrl_f_finds_in_its_dock_after_a_pop_out() {
        use crate::state::find::{self, FindPane};

        let mut state = with_tabs();
        state.ui.selected = Some(agent());
        let window = Dock::Window(popped(&mut state, "b.rs"));

        find::open(&mut state, &mut Drafts::default(), FindPane::File, "");

        let finds = |dock| state.ui.file_view_in(agent(), dock).map(|view| view.find);
        assert_eq!(state.ui.active_files_dock(agent()), Dock::Side);
        assert_eq!(finds(Dock::Side), Some(true));
        assert_eq!(finds(window), Some(false));
    }

    #[test]
    fn a_tab_menu_and_a_history_draw_in_the_window_of_the_dock_they_act_on() {
        let mut state = with_tabs();
        let id = popped(&mut state, "b.rs");
        state.ui.pressed_dock.insert(agent(), Dock::Window(id));
        crate::state::git::toggle_history(&mut state, agent(), 10, 20);
        let history = state.ui.popover_window();

        state.ui.pressed_dock.insert(agent(), Dock::Side);
        let origin = TabMenuOrigin::Tabs;
        crate::state::tab_menu::open(&mut state, agent(), Path::new("a.rs"), 10, 20, origin);

        assert_eq!(history, Some(id));
        assert_eq!(state.ui.popover_window(), None);
    }

    #[test]
    fn a_closed_agents_windows_go_with_it() {
        let mut state = with_tabs();
        popped(&mut state, "a.rs");
        let mut drafts = Drafts::default();

        crate::state::apply::forget_agent(&mut state, &mut drafts, agent());

        assert!(state.ui.popouts.is_empty());
        assert!(state.ui.file_views.is_empty());
    }

    #[test]
    fn back_in_the_side_skips_a_file_moved_to_the_bottom() {
        let mut state = with_tabs();
        actions::move_file(&mut state, agent(), Path::new("c.rs"), Dock::Bottom, None);
        state.ui.pressed_dock.insert(agent(), Dock::Side);

        actions::travel_files(&mut state, agent(), crate::state::Travel::Back);

        assert_eq!(shown(&state, Dock::Side).as_deref(), Some("b.rs"));
        assert_eq!(files_in(&state, Dock::Side), ["a.rs", "b.rs", "d.rs"]);
    }

    #[test]
    fn each_docks_file_keeps_its_git() {
        let mut state = with_tabs();
        actions::move_file(&mut state, agent(), Path::new("b.rs"), Dock::Bottom, None);
        let text = || crate::state::FileRead::Text {
            text: "fn main() {}\n".to_owned(),
            edits: Vec::new(),
        };
        let entry = state.agents.get_mut(&agent()).unwrap();
        for name in ["b.rs", "d.rs"] {
            entry
                .files
                .insert(PathBuf::from(name), crate::state::Loadable::Loaded(text()));
        }

        crate::state::git::requests(&mut state, agent());

        assert_eq!(state.agents[&agent()].git.files.len(), 2);
    }

    #[test]
    fn a_moved_file_keeps_its_mode() {
        let mut state = with_tabs();
        actions::set_view_mode(&mut state, agent(), ViewMode::Diff);

        actions::move_file(&mut state, agent(), Path::new("d.rs"), Dock::Bottom, None);

        let bottom = state.ui.file_view_in(agent(), Dock::Bottom).unwrap();
        assert_eq!((bottom.mode, bottom.mode_settled), (ViewMode::Diff, true));
    }

    #[test]
    fn a_file_moved_to_the_bottom_dock_shows_there_and_leaves_the_side() {
        let mut state = with_tabs();

        actions::move_file(&mut state, agent(), Path::new("d.rs"), Dock::Bottom, None);
        actions::move_file(&mut state, agent(), Path::new("b.rs"), Dock::Bottom, None);

        assert_eq!(files_in(&state, Dock::Side), ["a.rs", "c.rs"]);
        assert_eq!(files_in(&state, Dock::Bottom), ["d.rs", "b.rs"]);
        assert_eq!(shown(&state, Dock::Side).as_deref(), Some("c.rs"));
        assert_eq!(shown(&state, Dock::Bottom).as_deref(), Some("b.rs"));
        let read: Vec<&PathBuf> = state.agents[&agent()].files.keys().collect();
        assert_eq!(read, [Path::new("b.rs"), Path::new("c.rs")]);
    }

    #[test]
    fn a_file_whose_tab_is_in_the_bottom_dock_opens_there_and_its_actions_follow() {
        let mut state = with_tabs();
        actions::move_file(&mut state, agent(), Path::new("b.rs"), Dock::Bottom, None);
        actions::open_file(&mut state, agent(), PathBuf::from("a.rs"), None);
        let after_side = state.ui.active_files_dock(agent());

        actions::open_file(&mut state, agent(), PathBuf::from("b.rs"), Some(3));
        actions::set_view_mode(&mut state, agent(), ViewMode::Diff);

        assert_eq!(after_side, Dock::Side);
        assert_eq!(state.ui.active_files_dock(agent()), Dock::Bottom);
        let bottom = state.ui.file_view_in(agent(), Dock::Bottom).unwrap();
        assert_eq!((bottom.line, bottom.mode), (Some(3), ViewMode::Diff));
        assert_eq!(shown(&state, Dock::Side).as_deref(), Some("a.rs"));
    }

    #[test]
    fn a_file_moved_back_to_the_side_leaves_the_bottom_dock_closed() {
        let mut state = with_tabs();
        actions::move_file(&mut state, agent(), Path::new("b.rs"), Dock::Bottom, None);

        actions::move_file(
            &mut state,
            agent(),
            Path::new("b.rs"),
            Dock::Side,
            Some(&file("a.rs")),
        );

        assert!(state.ui.file_view_in(agent(), Dock::Bottom).is_none());
        assert_eq!(
            files_in(&state, Dock::Side),
            ["b.rs", "a.rs", "c.rs", "d.rs"]
        );
        assert!(!state.ui.bottom_picks_file.contains(&agent()));
    }

    #[test]
    fn closing_the_bottom_dock_closes_its_files_and_leaves_the_sides() {
        let mut state = with_tabs();
        actions::move_file(&mut state, agent(), Path::new("b.rs"), Dock::Bottom, None);

        actions::close_bottom_dock(&mut state, agent());

        assert!(state.ui.file_view_in(agent(), Dock::Bottom).is_none());
        assert_eq!(files_in(&state, Dock::Side), ["a.rs", "c.rs", "d.rs"]);
        assert_eq!(state.ui.active_files_dock(agent()), Dock::Side);
    }

    fn file(name: &str) -> TabKey {
        TabKey::File(PathBuf::from(name))
    }

    fn files(names: &[&str]) -> Vec<TabKey> {
        names.iter().map(|name| file(name)).collect()
    }

    #[test]
    fn the_pinned_tabs_come_first_then_the_moved_ones_then_the_new_ones() {
        let dock = DockTabs {
            order: files(&["c", "a", "d"]),
            pinned: BTreeSet::from([file("d")]),
        };

        let arranged = dock.arrange(files(&["a", "b", "c", "d", "e"]));

        assert_eq!(arranged, files(&["d", "c", "a", "b", "e"]));
    }

    #[test]
    fn a_tab_key_goes_to_the_page_and_back() {
        let key = file("src/a b:c.rs");

        assert_eq!(TabKey::from_page(&key.to_page()), Some(key));
        assert_eq!(
            TabKey::from_page("terminal:3"),
            Some(TabKey::Terminal(TerminalId::new(3)))
        );
        assert_eq!(TabKey::from_page("folder:src"), None);
    }

    #[test]
    fn a_saved_layout_keeps_the_agents_own_terminals_by_their_daemons_ids() {
        let devbox = MachineId::new(1);
        let own = devbox.app_terminal(TerminalId::new(2));
        let elsewhere = MACHINE.app_terminal(TerminalId::new(5));
        let layout = AgentLayout {
            side: DockTabs {
                order: vec![TabKey::Terminal(elsewhere), TabKey::Terminal(own)],
                pinned: BTreeSet::from([TabKey::Terminal(own)]),
            },
            bottom: DockTabs::default(),
            terminals: BTreeMap::from([(own, Dock::Side), (elsewhere, Dock::Side)]),
            windows: BTreeMap::new(),
        };

        let saved = layout.to_daemon(devbox);
        let restored = saved.to_app(devbox);

        assert_eq!(
            saved.side.order,
            [TabKey::Terminal(TerminalId::new(2))],
            "a terminal of another machine is not kept"
        );
        assert_eq!(
            saved.terminals,
            BTreeMap::from([(TerminalId::new(2), Dock::Side)])
        );
        assert_eq!(restored.side.order, [TabKey::Terminal(own)]);
        assert_eq!(
            restored.side.pinned,
            BTreeSet::from([TabKey::Terminal(own)])
        );
    }
}
