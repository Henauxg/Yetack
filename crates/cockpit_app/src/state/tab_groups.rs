//! Closing a group of tabs around one, from any tab's menu: the others, those before or after it,
//! or all of them. A pinned tab closes only by itself.
//!
//! A group stays on its tab's side of the line in a dock's row: the app pages on one, an agent's
//! files, terminals and pages on the other. So "Close all" on a file leaves the Settings page, and
//! in a pop-out window, the tabs of the other agents.

use cockpit_protocol::AgentId;

use super::app_state::AppState;
use super::docks::{self, Dock, TabKey};
use super::pages::{self, PageKey};
use super::requests::Outgoing;
use super::{actions, reopen_files, terminals};

/// The tabs a close takes, around the tab whose menu is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabGroup {
    This,
    Others,
    /// On the left of the tab, or above its row in the list of open files.
    Before,
    /// On the right of the tab, or below its row in the list of open files.
    After,
    All,
}

impl TabGroup {
    const EVERY: [Self; 5] = [
        Self::This,
        Self::Others,
        Self::Before,
        Self::After,
        Self::All,
    ];

    /// What closes the group, from a tab's menu.
    pub(super) fn close_label(self) -> &'static str {
        match self {
            Self::This => "Close",
            Self::Others => "Close the others",
            Self::Before => "Close the tabs on the left",
            Self::After => "Close the tabs on the right",
            Self::All => "Close all",
        }
    }
}

/// The tooltip of a row that closes a group with a terminal in it.
pub const ENDS_SHELLS_TITLE: &str = "Ends the shells of the terminals it closes";

/// A tab of a dock's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RowTab {
    /// A file or a terminal.
    Own(TabKey),
    Page(PageKey),
}

/// The tabs a group is taken from, in the order they show, and whose they are.
#[derive(Debug, Clone)]
pub(super) struct TabRow {
    /// `None` for the app pages.
    owner: Option<AgentId>,
    dock: Dock,
    tabs: Vec<RowTab>,
}

/// A row that closes `group`, in a tab's menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CloseRow {
    pub group: TabGroup,
    /// Whether the group has a tab to close.
    pub enabled: bool,
    /// Whether it closes a terminal, which ends its shell.
    pub ends_shells: bool,
}

impl TabRow {
    /// The tabs of `dock` on `owner`'s side of the line: an agent's, or the app pages for `None`.
    pub fn of(state: &AppState, owner: Option<AgentId>, dock: Dock) -> Self {
        let own = owner.map_or_else(Vec::new, |agent| docks::tabs(state, agent, dock));
        let pages = match owner {
            Some(agent) => state.ui.pages.agent_tabs(dock, agent),
            None => state.ui.pages.app_tabs(dock),
        };
        let pages = pages.into_iter().map(|open| RowTab::Page(open.key));
        Self {
            owner,
            dock,
            tabs: own.into_iter().map(RowTab::Own).chain(pages).collect(),
        }
    }

    /// `tabs`, some of the tabs `agent` has in `dock`, as a list shows them.
    pub fn listed(agent: AgentId, dock: Dock, tabs: impl Iterator<Item = TabKey>) -> Self {
        Self {
            owner: Some(agent),
            dock,
            tabs: tabs.map(RowTab::Own).collect(),
        }
    }

    pub fn contains(&self, tab: &RowTab) -> bool {
        self.tabs.contains(tab)
    }

    /// The rows that close the groups around `tab`.
    pub fn close_rows(&self, state: &AppState, tab: &RowTab) -> [CloseRow; 5] {
        TabGroup::EVERY.map(|group| {
            let closing = self.closing(state, tab, group);
            CloseRow {
                group,
                enabled: !closing.is_empty(),
                ends_shells: closing
                    .iter()
                    .any(|tab| matches!(tab, RowTab::Own(TabKey::Terminal(_)))),
            }
        })
    }

    /// The tabs that closing `group` around `tab` closes. None when `tab` is not in the row.
    fn closing(&self, state: &AppState, tab: &RowTab, group: TabGroup) -> Vec<RowTab> {
        let mut closing = taken(&self.tabs, tab, group);
        if group != TabGroup::This {
            closing.retain(|tab| !self.is_pinned(state, tab));
        }
        closing
    }

    fn is_pinned(&self, state: &AppState, tab: &RowTab) -> bool {
        match tab {
            RowTab::Own(key) => self
                .owner
                .is_some_and(|agent| docks::is_pinned(state, agent, key)),
            RowTab::Page(key) => state.ui.pages.is_pinned(key),
        }
    }

    /// The tab the dock shows, of the owner or a page of anyone.
    fn shown(&self, state: &AppState) -> Option<RowTab> {
        pages::shown_page(state, self.dock)
            .map(RowTab::Page)
            .or_else(|| self.shown_own(state))
    }

    /// The owner's file or terminal the dock shows, which a page may cover.
    fn shown_own(&self, state: &AppState) -> Option<RowTab> {
        terminals::shown_tab(state, self.owner?, self.dock).map(RowTab::Own)
    }

    fn show(&self, state: &mut AppState, tab: &RowTab) {
        match (tab, self.owner) {
            (RowTab::Page(key), _) => state.ui.pages.show(*key),
            (RowTab::Own(TabKey::File(path)), Some(agent)) => {
                actions::show_file(state, agent, path.clone());
            }
            (RowTab::Own(TabKey::Terminal(terminal)), Some(agent)) => {
                terminals::show(state, agent, *terminal);
            }
            (RowTab::Own(_), None) => {}
        }
    }

    /// Closes the tabs `group` takes around `tab`, and ends the shells of the terminals among them.
    /// When the shown tab goes with them and `tab` stays, `tab` shows in its place.
    pub fn close(&self, state: &mut AppState, tab: &RowTab, group: TabGroup) -> Vec<Outgoing> {
        let closing = self.closing(state, tab, group);
        let stays = |tab: &RowTab| !closing.contains(tab);
        let shown = self.shown(state);
        // The dock's terminal, which a page may cover.
        let under = self
            .shown_own(state)
            .filter(|tab| matches!(tab, RowTab::Own(TabKey::Terminal(_))));
        for closed in &closing {
            if let RowTab::Page(key) = closed {
                state.ui.pages.close(*key);
            }
        }
        let sent = match self.owner {
            Some(agent) => self.close_own(state, agent, tab, &closing),
            None => Vec::new(),
        };
        if let Dock::Window(id) = self.dock {
            pages::settle_window(state, id);
        }
        // A file that opened as the others closed took the terminal's place.
        if let Some(under) = under
            && stays(&under)
            && self.shown_own(state).as_ref() != Some(&under)
        {
            self.show(state, &under);
        }
        let shows = match shown {
            Some(shown) if stays(&shown) => Some(shown),
            Some(_) if stays(tab) => Some(tab.clone()),
            Some(_) | None => None,
        };
        if let Some(shows) = shows
            && self.shown(state).as_ref() != Some(&shows)
        {
            self.show(state, &shows);
        }
        sent
    }

    /// Closes the files and the terminals of `closing`, around `tab`.
    fn close_own(
        &self,
        state: &mut AppState,
        agent: AgentId,
        tab: &RowTab,
        closing: &[RowTab],
    ) -> Vec<Outgoing> {
        let dock = self.dock;
        let stays = |key: &TabKey| !closing.contains(&RowTab::Own(key.clone()));
        // The dock's file, which a terminal or a page may cover.
        let file = |state: &AppState| {
            let view = state.ui.file_view_in(agent, dock)?;
            Some(TabKey::File(view.path.clone()))
        };
        let mut sent = Vec::new();
        reopen_files::keeping(state, agent, |state| {
            actions::keeping_window_shown(state, dock, |state| {
                if let RowTab::Own(key @ TabKey::File(path)) = tab
                    && stays(key)
                    && file(state).is_some_and(|file| !stays(&file))
                {
                    actions::open_file(state, agent, path.clone(), None);
                }
                // The dock's file goes last: closing it shows a neighbour, which would read that
                // file first.
                let last = file(state).map(RowTab::Own);
                let (last, first): (Vec<&RowTab>, Vec<&RowTab>) = closing
                    .iter()
                    .partition(|closing| Some(*closing) == last.as_ref());
                let in_order = first.into_iter().chain(last);
                for closing in in_order {
                    match closing {
                        RowTab::Own(TabKey::File(path)) => actions::drop_tab(state, agent, path),
                        RowTab::Own(TabKey::Terminal(terminal)) => {
                            sent.extend(terminals::close(state, agent, *terminal));
                        }
                        RowTab::Page(_) => {}
                    }
                }
            });
        });
        sent
    }
}

/// The tabs `group` takes around `tab`. None when `tab` is not among `tabs`.
fn taken(tabs: &[RowTab], tab: &RowTab, group: TabGroup) -> Vec<RowTab> {
    let Some(at) = tabs.iter().position(|shown| shown == tab) else {
        return Vec::new();
    };
    let (before, rest) = tabs.split_at(at);
    let after = rest.get(1..).unwrap_or_default();
    match group {
        TabGroup::This => vec![tab.clone()],
        TabGroup::Others => before.iter().chain(after).cloned().collect(),
        TabGroup::Before => before.to_vec(),
        TabGroup::After => after.to_vec(),
        TabGroup::All => tabs.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use cockpit_protocol::{
        AgentStatus, Base64, Image, ImageMediaType, Request, TerminalId, TerminalInfo,
    };

    use super::*;
    use crate::state::pages::{Page, PageTabItem};
    use crate::state::ui_state::SettingsView;
    use crate::state::{chat_images, state_with, summary};

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn file(name: &str) -> RowTab {
        RowTab::Own(TabKey::File(PathBuf::from(name)))
    }

    fn shell(id: u32) -> RowTab {
        RowTab::Own(TabKey::Terminal(TerminalId::new(id)))
    }

    /// The agent's side dock shows `a.rs`, `b.rs`, terminals 1 and 2, then the image attached to a
    /// message, with the Settings page on the other side of the line. Terminal 1 is on screen.
    /// Gives the image's tab too.
    fn mixed_dock() -> (AppState, RowTab) {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.ui.selected = Some(agent());
        state.prefs.terminal.place = Dock::Side;
        for name in ["a.rs", "b.rs"] {
            actions::open_file(&mut state, agent(), PathBuf::from(name), None);
        }
        let infos = [1, 2].map(|id| TerminalInfo {
            terminal: TerminalId::new(id),
            title: "zsh".to_owned(),
            exited: None,
            shared: false,
            name: None,
        });
        terminals::listed(&mut state, agent(), Some(infos.to_vec()), Vec::new());
        pages::open(&mut state, Page::Settings(SettingsView::default()));
        let png = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgo=".to_owned()),
        };
        chat_images::open_attached_image(&mut state, agent(), Arc::new(png));
        let image = state.ui.pages.focused().expect("the image shows");
        terminals::show(&mut state, agent(), TerminalId::new(1));
        (state, RowTab::Page(image))
    }

    /// Closes `group` around `tab`. Gives the tabs left on the agent's side, the one on screen, and
    /// the terminals the daemon is asked to close.
    fn close(
        state: &mut AppState,
        tab: &RowTab,
        group: TabGroup,
    ) -> (Vec<RowTab>, Option<RowTab>, Vec<TerminalId>) {
        let row = TabRow::of(state, Some(agent()), Dock::Side);
        let sent = row.close(state, tab, group);
        let ended = sent
            .into_iter()
            .filter_map(|outgoing| match outgoing.request {
                Request::TerminalClose(params) => Some(params.terminal),
                _ => None,
            })
            .collect();
        let left = TabRow::of(state, Some(agent()), Dock::Side);
        let shown = left.shown(state);
        (left.tabs, shown, ended)
    }

    #[test]
    fn a_group_takes_the_files_terminals_and_pages_around_the_tab() {
        let after = |group| {
            let (mut state, image) = mixed_dock();
            let closed = close(&mut state, &shell(2), group);
            assert!(state.ui.pages.contains(&PageKey::Settings), "{group:?}");
            (closed, image)
        };
        let ids = |ids: &[u32]| -> Vec<TerminalId> {
            ids.iter().map(|&id| TerminalId::new(id)).collect()
        };

        let (others, _) = after(TabGroup::Others);
        assert_eq!(others, (vec![shell(2)], Some(shell(2)), ids(&[1])));
        let (before, image) = after(TabGroup::Before);
        assert_eq!(before, (vec![shell(2), image], Some(shell(2)), ids(&[1])));
        let (right, _) = after(TabGroup::After);
        assert_eq!(
            right,
            (
                vec![file("a.rs"), file("b.rs"), shell(1), shell(2)],
                Some(shell(1)),
                ids(&[])
            )
        );
        let ((left, _, ended), _) = after(TabGroup::All);
        assert_eq!((left, ended), (vec![], ids(&[1, 2])));
    }

    #[test]
    fn closing_around_a_page_shows_it_in_place_of_the_shown_tab() {
        let (mut state, image) = mixed_dock();

        let closed = close(&mut state, &image, TabGroup::Before);

        let ended = vec![TerminalId::new(1), TerminalId::new(2)];
        assert_eq!(closed, (vec![image.clone()], Some(image), ended));
    }

    #[test]
    fn a_page_on_screen_stays_there_as_the_files_behind_it_close() {
        let (mut state, image) = mixed_dock();
        if let RowTab::Page(key) = &image {
            pages::show(&mut state, *key);
        }

        let (left, shown, _) = close(&mut state, &file("b.rs"), TabGroup::Before);

        assert_eq!(left.first(), Some(&file("b.rs")));
        assert_eq!(shown, Some(image));
    }

    /// The bottom dock's terminal shows under a page as the files around another one close.
    #[test]
    fn a_terminal_under_a_page_is_still_there_once_the_page_closes() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.ui.selected = Some(agent());
        state.prefs.terminal.place = Dock::Bottom;
        for name in ["a.rs", "b.rs"] {
            let path = PathBuf::from(name);
            actions::open_file(&mut state, agent(), path.clone(), None);
            actions::move_file(&mut state, agent(), &path, Dock::Bottom, None);
        }
        let info = TerminalInfo {
            terminal: TerminalId::new(1),
            title: "zsh".to_owned(),
            exited: None,
            shared: false,
            name: None,
        };
        terminals::listed(&mut state, agent(), Some(vec![info]), Vec::new());
        actions::show_file(&mut state, agent(), PathBuf::from("b.rs"));
        terminals::show(&mut state, agent(), TerminalId::new(1));
        let settings = pages::open(&mut state, Page::Settings(SettingsView::default()));
        state.ui.pages.move_page(settings, Dock::Bottom, None);
        pages::show(&mut state, settings);
        let row = TabRow::of(&state, Some(agent()), Dock::Bottom);
        assert_eq!(row.tabs, [file("a.rs"), file("b.rs"), shell(1)]);

        // Pinned, the terminal stays as b.rs, the dock's file, closes.
        docks::toggle_pin(&mut state, agent(), &TabKey::Terminal(TerminalId::new(1)));
        row.close(&mut state, &file("a.rs"), TabGroup::Others);
        let over = row.shown(&state);
        pages::close(&mut state, settings);

        assert_eq!(over, Some(RowTab::Page(settings)));
        assert_eq!(row.shown(&state), Some(shell(1)));
    }

    /// As its "×" does, over the terminal that shows under both pages.
    #[test]
    fn closing_a_page_alone_shows_the_page_beside_it() {
        let (mut state, first) = mixed_dock();
        let png = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("AAAA".to_owned()),
        };
        chat_images::open_attached_image(&mut state, agent(), Arc::new(png));
        let second = RowTab::Page(state.ui.pages.focused().expect("the second image shows"));

        let (_, shown, _) = close(&mut state, &second, TabGroup::This);

        assert_eq!(shown, Some(first));
    }

    #[test]
    fn a_pages_menu_closes_the_terminals_beside_it() {
        let (mut state, image) = mixed_dock();
        let RowTab::Page(key) = image else {
            panic!("the image is a page");
        };
        let rows = pages::menu_rows(&state, key);
        let mut letters: Vec<char> = rows.iter().map(|row| row.item.key()).collect();
        letters.sort_unstable();
        letters.dedup();
        assert_eq!(letters.len(), rows.len(), "each row has its own letter");

        let others = PageTabItem::Close(TabGroup::Others);
        let sent = pages::run_menu(&mut state, key, others);

        assert_eq!(sent.len(), 2, "both shells end");
        let row = TabRow::of(&state, Some(agent()), Dock::Side);
        assert_eq!(row.tabs, [RowTab::Page(key)]);
        assert_eq!(row.shown(&state), Some(RowTab::Page(key)));
    }

    #[test]
    fn closing_around_an_app_page_leaves_the_agents_tabs() {
        let (mut state, _) = mixed_dock();
        let agents = TabRow::of(&state, Some(agent()), Dock::Side).tabs;

        let sent = TabRow::of(&state, None, Dock::Side).close(
            &mut state,
            &RowTab::Page(PageKey::Settings),
            TabGroup::All,
        );

        assert!(sent.is_empty());
        assert!(!state.ui.pages.contains(&PageKey::Settings));
        let row = TabRow::of(&state, Some(agent()), Dock::Side);
        assert_eq!(row.tabs, agents);
        assert_eq!(row.shown(&state), Some(shell(1)));
    }

    #[test]
    fn a_pinned_tab_closes_only_by_itself() {
        let (mut state, image) = mixed_dock();
        let pinned = TabKey::Terminal(TerminalId::new(2));
        docks::toggle_pin(&mut state, agent(), &pinned);
        if let RowTab::Page(key) = &image {
            state.ui.pages.toggle_pin(*key);
        }

        let (left, _, ended) = close(&mut state, &file("a.rs"), TabGroup::All);
        let (alone, _, _) = close(&mut state, &image, TabGroup::This);

        assert_eq!(left, [shell(2), image]);
        assert_eq!(ended, [TerminalId::new(1)]);
        assert_eq!(alone, [shell(2)]);
    }

    #[test]
    fn closing_the_shown_page_with_others_shows_the_file_around_which_they_close() {
        let (mut state, image) = mixed_dock();
        if let RowTab::Page(key) = &image {
            pages::show(&mut state, *key);
        }

        let (left, shown, _) = close(&mut state, &file("a.rs"), TabGroup::Others);

        assert_eq!(left, [file("a.rs")]);
        assert_eq!(shown, Some(file("a.rs")));
    }

    /// The first agent's tabs close in a window that shows the second one.
    #[test]
    fn a_window_goes_on_showing_the_other_agents_tabs() {
        let other = AgentId::new(2);
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        let mut window = None;
        for (agent, name) in [(agent(), "a.rs"), (agent(), "b.rs"), (other, "c.rs")] {
            let path = PathBuf::from(name);
            state.ui.selected = Some(agent);
            actions::open_file(&mut state, agent, path.clone(), None);
            window = actions::move_file_to_window(&mut state, agent, &path, window);
        }
        let id = window.expect("the files are in a window");
        let dock = Dock::Window(id);
        let shown = |state: &AppState| state.ui.popouts.get(&id).and_then(|popout| popout.shown);
        assert_eq!(shown(&state), Some(other));

        let row = TabRow::of(&state, Some(agent()), dock);
        row.close(&mut state, &file("a.rs"), TabGroup::Others);
        assert_eq!(TabRow::of(&state, Some(agent()), dock).tabs, [file("a.rs")]);
        assert_eq!(shown(&state), Some(other));

        let row = TabRow::of(&state, Some(agent()), dock);
        row.close(&mut state, &file("a.rs"), TabGroup::All);
        assert_eq!(TabRow::of(&state, Some(other), dock).tabs, [file("c.rs")]);
        assert_eq!(shown(&state), Some(other));

        let row = TabRow::of(&state, Some(other), dock);
        row.close(&mut state, &file("c.rs"), TabGroup::All);
        assert!(!state.ui.popouts.contains_key(&id));
    }

    /// The files a group closed come back with Ctrl+Shift+T, its terminals do not.
    #[test]
    fn the_files_closed_with_a_terminal_open_again() {
        let (mut state, _) = mixed_dock();
        close(&mut state, &shell(2), TabGroup::All);

        reopen_files::reopen(&mut state);

        let row = TabRow::of(&state, Some(agent()), Dock::Side);
        assert_eq!(row.tabs, [file("a.rs"), file("b.rs")]);
    }

    #[test]
    fn a_close_row_tells_whether_it_ends_a_shell_and_greys_out_with_no_tab() {
        let (state, image) = mixed_dock();
        let row = TabRow::of(&state, Some(agent()), Dock::Side);
        let of = |tab: &RowTab| {
            row.close_rows(&state, tab)
                .map(|close| (close.enabled, close.ends_shells))
        };

        let (off, quiet, ends) = ((false, false), (true, false), (true, true));
        assert_eq!(of(&file("a.rs")), [quiet, ends, off, ends, ends]);
        assert_eq!(of(&shell(1)), [ends, ends, quiet, ends, ends]);
        assert_eq!(of(&image), [quiet, ends, ends, off, ends]);
    }
}
