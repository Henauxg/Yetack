//! The pages the user works in, which open as tabs of the docks, as files do.
//!
//! - App pages (Settings, Profiles, Machines, New agent, a scheduled task, an image opened from one
//!   of them) belong to no agent: their tabs stay as the window shows another agent.
//! - Agent pages (an agent's map, an image of its chat, the form that moves or forks it) follow
//!   their agent, as its files do: they show only while it is the shown agent.
//!
//! A dock's strip shows its app pages first, then a line, then the shown agent's own tabs: its
//! files and terminals, then its pages. A page already open is shown rather than opened twice.
//! Pages open in the side dock, and the preferences never keep them.
//!
//! A page tab goes to a pop-out window as a file's does. An agent page joins its agent's group
//! there, and goes back to its dock when the window closes. The app pages make a group of their
//! own, first, and close with the window.

use std::collections::BTreeMap;

use cockpit_protocol::{AgentId, TaskId};
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use super::actions::{self, TabDrop};
use super::agent_map::MapView;
use super::app_state::AppState;
use super::docks::{self, Dock, PopoutId};
use super::profiles::ProfilesPage;
use super::requests::Outgoing;
use super::tab_groups::{self, RowTab, TabGroup};
use super::tasks::{TaskForm, TaskKey};
use super::ui_state::{ImageView, MachinesView, NewAgentForm, Popout, RelocateForm, SettingsView};
use super::{tab_menu, terminals};
use crate::machine::MachineId;

/// A scheduled task's tab: the new one, or a saved one being edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TaskTab {
    New,
    Saved(TaskKey),
}

/// A page, as its tab names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PageKey {
    Settings,
    Profiles,
    Machines,
    NewAgent,
    Task(TaskTab),
    /// An image, numbered in the order the images opened. It belongs to `agent`, or to no agent
    /// when an app page opened it.
    Image {
        agent: Option<AgentId>,
        serial: u32,
    },
    AgentMap(AgentId),
    /// The form that moves or forks the agent's conversation, and then its progress.
    Relocate(AgentId),
}

/// How a page tab's key starts, as the page names it.
pub const PAGE_PREFIX: &str = "page:";

/// How an agent map's key starts, as the page names it.
pub const MAP_PAGE_PREFIX: &str = "page:map:";

/// Splits the parts of a page tab's key.
pub const KEY_SEPARATOR: char = ':';

/// The kind of page a page tab's key names, after `PAGE_PREFIX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
enum KindWord {
    Settings,
    Profiles,
    Machines,
    NewAgent,
    TaskNew,
    Task,
    Image,
    Map,
    Move,
}

impl PageKey {
    /// What a menu calls the page, as it names a window's tabs. The tab of an app page or a map
    /// shows it as its title.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::Profiles => "Profiles",
            Self::Machines => "Machines",
            Self::NewAgent => "New agent",
            Self::Task(_) => "a task",
            Self::Image { .. } => "an image",
            Self::AgentMap(_) => "Agent map",
            Self::Relocate(_) => "Move",
        }
    }

    /// The agent whose tabs the page is among, `None` for an app page.
    pub fn agent(&self) -> Option<AgentId> {
        match self {
            Self::Image { agent, .. } => *agent,
            Self::AgentMap(agent) | Self::Relocate(agent) => Some(*agent),
            Self::Settings | Self::Profiles | Self::Machines | Self::NewAgent | Self::Task(_) => {
                None
            }
        }
    }

    /// The key the page's drag script hands back, as `TabKey::to_page` writes a file's.
    pub fn to_page(&self) -> String {
        let word = match self {
            Self::Settings => KindWord::Settings.to_string(),
            Self::Profiles => KindWord::Profiles.to_string(),
            Self::Machines => KindWord::Machines.to_string(),
            Self::NewAgent => KindWord::NewAgent.to_string(),
            Self::Task(TaskTab::New) => KindWord::TaskNew.to_string(),
            Self::Task(TaskTab::Saved(key)) => format!(
                "{}{KEY_SEPARATOR}{}{KEY_SEPARATOR}{}",
                KindWord::Task,
                key.machine.get(),
                key.task.get()
            ),
            Self::Image {
                agent: Some(agent),
                serial,
            } => format!(
                "{}{KEY_SEPARATOR}{serial}{KEY_SEPARATOR}{}",
                KindWord::Image,
                agent.get()
            ),
            Self::Image {
                agent: None,
                serial,
            } => format!("{}{KEY_SEPARATOR}{serial}", KindWord::Image),
            Self::AgentMap(agent) => format!("{}{KEY_SEPARATOR}{}", KindWord::Map, agent.get()),
            Self::Relocate(agent) => format!("{}{KEY_SEPARATOR}{}", KindWord::Move, agent.get()),
        };
        format!("{PAGE_PREFIX}{word}")
    }

    pub fn from_page(key: &str) -> Option<Self> {
        let word = key.strip_prefix(PAGE_PREFIX)?;
        let mut parts = word.split(KEY_SEPARATOR);
        let kind: KindWord = parts.next()?.parse().ok()?;
        let mut number = || parts.next().and_then(|part| part.parse::<u32>().ok());
        let key = match kind {
            KindWord::Settings => Self::Settings,
            KindWord::Profiles => Self::Profiles,
            KindWord::Machines => Self::Machines,
            KindWord::NewAgent => Self::NewAgent,
            KindWord::TaskNew => Self::Task(TaskTab::New),
            KindWord::Task => {
                let machine = MachineId::new(u16::try_from(number()?).ok()?);
                let task = TaskId::new(number()?);
                Self::Task(TaskTab::Saved(TaskKey { machine, task }))
            }
            KindWord::Image => {
                let serial = number()?;
                Self::Image {
                    agent: number().map(AgentId::new),
                    serial,
                }
            }
            KindWord::Map => Self::AgentMap(AgentId::new(number()?)),
            KindWord::Move => Self::Relocate(AgentId::new(number()?)),
        };
        Some(key)
    }
}

/// What a page shows, with the state of its form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Page {
    Settings(SettingsView),
    Profiles(ProfilesPage),
    Machines(MachinesView),
    NewAgent(NewAgentForm),
    Task(Box<TaskForm>),
    Image(ImageView),
    AgentMap(MapView),
    Relocate(RelocateForm),
}

impl Page {
    /// Its key, but for an image, whose number the pages give.
    fn key(&self, serial: u32) -> PageKey {
        match self {
            Self::Settings(_) => PageKey::Settings,
            Self::Profiles(_) => PageKey::Profiles,
            Self::Machines(_) => PageKey::Machines,
            Self::NewAgent(_) => PageKey::NewAgent,
            Self::Task(form) => PageKey::Task(form.tab()),
            Self::Image(view) => PageKey::Image {
                agent: view.agent,
                serial,
            },
            Self::AgentMap(view) => PageKey::AgentMap(view.agent),
            Self::Relocate(form) => PageKey::Relocate(form.agent),
        }
    }

    /// Closes its open dropdown or menu, and nothing else: its folder list, its forms and its
    /// steps stay. Returns whether one was open.
    pub fn close_menu(&mut self) -> bool {
        match self {
            Self::NewAgent(form) => form.menu.take().is_some(),
            Self::Task(form) => form.menu.take().is_some(),
            Self::Relocate(form) => form.menu.take().is_some(),
            Self::AgentMap(view) => view.menu.take().is_some(),
            Self::Machines(view) => {
                let menu = view.menu.take().is_some();
                view.source_menu.take().is_some() || menu
            }
            Self::Profiles(page) => page.close_menu(),
            Self::Settings(_) | Self::Image(_) => false,
        }
    }

    /// Whether a dropdown or a menu of the page is open.
    fn menu_open(&self) -> bool {
        match self {
            Self::NewAgent(form) => form.menu.is_some(),
            Self::Task(form) => form.menu.is_some(),
            Self::Relocate(form) => form.menu.is_some(),
            Self::AgentMap(view) => view.menu.is_some(),
            Self::Machines(view) => view.menu.is_some() || view.source_menu.is_some(),
            Self::Profiles(ProfilesPage::List(view)) => view.machine_menu || view.server_menu,
            Self::Profiles(ProfilesPage::Copy(form)) => form.menu,
            Self::Profiles(ProfilesPage::Add(form)) => form.server_menu,
            Self::Profiles(ProfilesPage::Server(_)) | Self::Settings(_) | Self::Image(_) => false,
        }
    }
}

/// An open page: its tab's dock and pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPage {
    pub key: PageKey,
    pub page: Page,
    /// The dock its tab sits in: one of the main window's, or a pop-out window.
    pub dock: Dock,
    /// The main window's dock it sat in last, which an agent page goes back to.
    pub home: Dock,
    pub pinned: bool,
}

/// The open pages, in the order their tabs show, the pinned ones aside.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pages {
    open: Vec<OpenPage>,
    /// The page each dock shows over its agent's files and terminals, which a file or a terminal
    /// shown there takes the place of.
    shown: BTreeMap<Dock, PageKey>,
    /// The page the user opened or pressed in last.
    focused: Option<PageKey>,
    /// The last number given to an image.
    image_serial: u32,
    /// The page the user opened last, until its view gives it the focus. A page shown again, as
    /// by an agent switch, takes no focus.
    focus_wanted: Option<PageKey>,
}

impl Pages {
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &OpenPage> {
        self.open.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut OpenPage> {
        self.open.iter_mut()
    }

    pub fn get(&self, key: &PageKey) -> Option<&Page> {
        self.entry(key).map(|open| &open.page)
    }

    pub fn get_mut(&mut self, key: &PageKey) -> Option<&mut Page> {
        self.open
            .iter_mut()
            .find(|open| open.key == *key)
            .map(|open| &mut open.page)
    }

    fn entry(&self, key: &PageKey) -> Option<&OpenPage> {
        self.open.iter().find(|open| open.key == *key)
    }

    pub fn contains(&self, key: &PageKey) -> bool {
        self.entry(key).is_some()
    }

    pub fn settings_mut(&mut self) -> Option<&mut SettingsView> {
        match self.get_mut(&PageKey::Settings) {
            Some(Page::Settings(view)) => Some(view),
            _ => None,
        }
    }

    pub fn settings(&self) -> Option<&SettingsView> {
        match self.get(&PageKey::Settings) {
            Some(Page::Settings(view)) => Some(view),
            _ => None,
        }
    }

    pub fn profiles(&self) -> Option<&ProfilesPage> {
        match self.get(&PageKey::Profiles) {
            Some(Page::Profiles(page)) => Some(page),
            _ => None,
        }
    }

    pub fn profiles_mut(&mut self) -> Option<&mut ProfilesPage> {
        match self.get_mut(&PageKey::Profiles) {
            Some(Page::Profiles(page)) => Some(page),
            _ => None,
        }
    }

    pub fn machines(&self) -> Option<&MachinesView> {
        match self.get(&PageKey::Machines) {
            Some(Page::Machines(view)) => Some(view),
            _ => None,
        }
    }

    pub fn machines_mut(&mut self) -> Option<&mut MachinesView> {
        match self.get_mut(&PageKey::Machines) {
            Some(Page::Machines(view)) => Some(view),
            _ => None,
        }
    }

    pub fn new_agent(&self) -> Option<&NewAgentForm> {
        match self.get(&PageKey::NewAgent) {
            Some(Page::NewAgent(form)) => Some(form),
            _ => None,
        }
    }

    pub fn new_agent_mut(&mut self) -> Option<&mut NewAgentForm> {
        match self.get_mut(&PageKey::NewAgent) {
            Some(Page::NewAgent(form)) => Some(form),
            _ => None,
        }
    }

    pub fn task(&self, tab: TaskTab) -> Option<&TaskForm> {
        match self.get(&PageKey::Task(tab)) {
            Some(Page::Task(form)) => Some(form),
            _ => None,
        }
    }

    pub fn task_mut(&mut self, tab: TaskTab) -> Option<&mut TaskForm> {
        match self.get_mut(&PageKey::Task(tab)) {
            Some(Page::Task(form)) => Some(form),
            _ => None,
        }
    }

    /// The task forms.
    pub fn tasks(&self) -> impl Iterator<Item = &TaskForm> {
        self.open.iter().filter_map(|open| match &open.page {
            Page::Task(form) => Some(form.as_ref()),
            _ => None,
        })
    }

    pub fn tasks_mut(&mut self) -> impl Iterator<Item = &mut TaskForm> {
        self.open
            .iter_mut()
            .filter_map(|open| match &mut open.page {
                Page::Task(form) => Some(form.as_mut()),
                _ => None,
            })
    }

    pub fn map(&self, agent: AgentId) -> Option<&MapView> {
        match self.get(&PageKey::AgentMap(agent)) {
            Some(Page::AgentMap(view)) => Some(view),
            _ => None,
        }
    }

    pub fn map_mut(&mut self, agent: AgentId) -> Option<&mut MapView> {
        match self.get_mut(&PageKey::AgentMap(agent)) {
            Some(Page::AgentMap(view)) => Some(view),
            _ => None,
        }
    }

    pub fn relocate(&self, agent: AgentId) -> Option<&RelocateForm> {
        match self.get(&PageKey::Relocate(agent)) {
            Some(Page::Relocate(form)) => Some(form),
            _ => None,
        }
    }

    pub fn relocate_mut(&mut self, agent: AgentId) -> Option<&mut RelocateForm> {
        match self.get_mut(&PageKey::Relocate(agent)) {
            Some(Page::Relocate(form)) => Some(form),
            _ => None,
        }
    }

    /// The forms that move or fork a conversation.
    pub fn relocates(&self) -> impl Iterator<Item = &RelocateForm> {
        self.open.iter().filter_map(|open| match &open.page {
            Page::Relocate(form) => Some(form),
            _ => None,
        })
    }

    pub fn relocates_mut(&mut self) -> impl Iterator<Item = &mut RelocateForm> {
        self.open
            .iter_mut()
            .filter_map(|open| match &mut open.page {
                Page::Relocate(form) => Some(form),
                _ => None,
            })
    }

    /// Opens `page` in the side dock, shows it and focuses it. A page already open is shown as it
    /// is, its form kept, in the dock it sits in. Returns its key.
    pub fn open(&mut self, page: Page) -> PageKey {
        let already = match &page {
            Page::Image(view) => self.open.iter().find_map(|open| match &open.page {
                Page::Image(shown) if shown == view => Some(open.key),
                _ => None,
            }),
            other => {
                let key = other.key(0);
                self.contains(&key).then_some(key)
            }
        };
        if let Some(key) = already {
            self.show(key);
            self.focus_wanted = Some(key);
            return key;
        }
        if matches!(page, Page::Image(_)) {
            self.image_serial = self.image_serial.wrapping_add(1);
        }
        let key = page.key(self.image_serial);
        self.open.push(OpenPage {
            key,
            page,
            dock: Dock::Side,
            home: Dock::Side,
            pinned: false,
        });
        self.show(key);
        self.focus_wanted = Some(key);
        key
    }

    /// Puts `page` in place of the page of the same key, or opens it. Its tab keeps its place.
    pub fn replace(&mut self, page: Page) -> PageKey {
        let key = page.key(0);
        match self.get_mut(&key) {
            Some(open) if !matches!(page, Page::Image(_)) => {
                *open = page;
                self.show(key);
                key
            }
            _ => self.open(page),
        }
    }

    /// Shows the page in its dock, over the files and terminals there, and focuses it.
    pub fn show(&mut self, key: PageKey) {
        let Some(dock) = self.dock_of(&key) else {
            return;
        };
        self.shown.insert(dock, key);
        self.focused = Some(key);
    }

    /// The page the user pressed in.
    pub fn focus(&mut self, key: PageKey) {
        if self.contains(&key) {
            self.focused = Some(key);
        }
    }

    pub fn focused(&self) -> Option<PageKey> {
        self.focused
    }

    /// Whether the user just opened `key`, and its view should take the focus.
    pub fn wants_focus(&self, key: PageKey) -> bool {
        self.focus_wanted == Some(key)
    }

    /// The view of `key` took the focus it wanted. Returns whether it wanted it.
    pub fn take_focus(&mut self, key: PageKey) -> bool {
        let wanted = self.wants_focus(key);
        if wanted {
            self.focus_wanted = None;
        }
        wanted
    }

    pub fn dock_of(&self, key: &PageKey) -> Option<Dock> {
        self.entry(key).map(|open| open.dock)
    }

    /// The main window's dock the page sat in last.
    pub fn home_of(&self, key: &PageKey) -> Option<Dock> {
        self.entry(key).map(|open| open.home)
    }

    pub fn is_pinned(&self, key: &PageKey) -> bool {
        self.entry(key).is_some_and(|open| open.pinned)
    }

    /// A file or a terminal shows in `dock`, over its pages.
    pub fn hide_in(&mut self, dock: Dock) {
        self.shown.remove(&dock);
    }

    /// The page `dock` was last asked to show, whether or not its agent shows.
    pub fn shown_in(&self, dock: Dock) -> Option<PageKey> {
        self.shown.get(&dock).copied()
    }

    /// Closes the page. The dock that showed it shows the tab before it in the same group, or
    /// the one after it. Returns the page.
    pub fn close(&mut self, key: PageKey) -> Option<Page> {
        let neighbour = self.neighbour(key);
        let at = self.open.iter().position(|open| open.key == key)?;
        let closed = self.open.remove(at);
        if self.shown.get(&closed.dock) == Some(&key) {
            self.shown.remove(&closed.dock);
            if let Some(next) = neighbour {
                self.shown.insert(closed.dock, next);
            }
        }
        if self.focused == Some(key) {
            self.focused = self.shown.get(&closed.dock).copied();
        }
        Some(closed.page)
    }

    /// The tab its dock shows once the page's tab leaves it: the one before it in its group, else
    /// the one after it.
    fn neighbour(&self, key: PageKey) -> Option<PageKey> {
        let dock = self.dock_of(&key)?;
        let group: Vec<PageKey> = self
            .group(dock, key.agent())
            .iter()
            .map(|open| open.key)
            .collect();
        let place = group.iter().position(|tab| *tab == key)?;
        let before = place.checked_sub(1).and_then(|before| group.get(before));
        before.or_else(|| group.get(place + 1)).copied()
    }

    /// Whether a page but `except` has a dropdown or a menu open.
    pub fn menus_open(&self, except: Option<PageKey>) -> bool {
        self.open
            .iter()
            .any(|open| Some(open.key) != except && open.page.menu_open())
    }

    /// Closes the dropdowns and menus of every page but `except`, from a press outside them. Their
    /// folder lists, forms and steps stay.
    pub fn close_menus(&mut self, except: Option<PageKey>) {
        for open in &mut self.open {
            if Some(open.key) != except {
                open.page.close_menu();
            }
        }
    }

    /// Closes every page `close` picks.
    pub fn close_where(&mut self, mut close: impl FnMut(&OpenPage) -> bool) {
        let keys: Vec<PageKey> = self
            .open
            .iter()
            .filter(|open| close(open))
            .map(|open| open.key)
            .collect();
        for key in keys {
            self.close(key);
        }
    }

    /// Closes the pages of the agents `keep` refuses, as the agent goes.
    pub fn retain_agents(&mut self, mut keep: impl FnMut(AgentId) -> bool) {
        self.close_where(|open| open.key.agent().is_some_and(|agent| !keep(agent)));
    }

    /// The tabs of `dock`'s group: `agent`'s pages, or the app pages for `None`. The pinned ones
    /// come first.
    fn group(&self, dock: Dock, agent: Option<AgentId>) -> Vec<&OpenPage> {
        let mut tabs: Vec<&OpenPage> = self
            .open
            .iter()
            .filter(|open| open.dock == dock && open.key.agent() == agent)
            .collect();
        tabs.sort_by_key(|open| !open.pinned);
        tabs
    }

    /// The app pages of `dock`, in their tabs' order.
    pub fn app_tabs(&self, dock: Dock) -> Vec<&OpenPage> {
        self.group(dock, None)
    }

    /// `agent`'s pages in `dock`, in their tabs' order.
    pub fn agent_tabs(&self, dock: Dock, agent: AgentId) -> Vec<&OpenPage> {
        self.group(dock, Some(agent))
    }

    /// Whether the page's tab shows while `selected` is the shown agent. A pop-out window shows
    /// its tabs whatever agent the main window shows.
    pub fn is_visible(&self, key: &PageKey, selected: Option<AgentId>) -> bool {
        self.entry(key).is_some_and(|open| {
            matches!(open.dock, Dock::Window(_))
                || key.agent().is_none_or(|agent| Some(agent) == selected)
        })
    }

    /// Puts the page's tab in `to`, at the end of its group, without showing it. The focus stays
    /// on another page.
    fn place(&mut self, key: PageKey, to: Dock) {
        let shown = self.shown.get(&to).copied();
        let focused = self.focused;
        self.move_page(key, to, None);
        match shown {
            Some(kept) => self.shown.insert(to, kept),
            None => self.shown.remove(&to),
        };
        self.focused = if focused == Some(key) { shown } else { focused };
    }

    /// The pages of the pop-out window `id`.
    pub fn in_window(&self, id: PopoutId) -> Vec<PageKey> {
        self.open
            .iter()
            .filter(|open| open.dock == Dock::Window(id))
            .map(|open| open.key)
            .collect()
    }

    /// Whether `dock` holds a tab of a page that shows while `selected` is the shown agent.
    pub fn has_tabs(&self, dock: Dock, selected: Option<AgentId>) -> bool {
        self.open
            .iter()
            .any(|open| open.dock == dock && self.is_visible(&open.key, selected))
    }

    /// Moves the page's tab to `to`, just before the page `before`, or at the end of its group
    /// when `before` is `None` or names no page of that group. A pinned tab stays pinned. The page
    /// shows in `to`, and the dock it left shows the tab beside it, as after a close.
    pub fn move_page(&mut self, key: PageKey, to: Dock, before: Option<PageKey>) {
        let Some(at) = self.open.iter().position(|open| open.key == key) else {
            return;
        };
        let neighbour = self.neighbour(key);
        let mut moved = self.open.remove(at);
        let from = moved.dock;
        moved.dock = to;
        if !matches!(to, Dock::Window(_)) {
            moved.home = to;
        }
        let target = before
            .filter(|before| before.agent() == key.agent())
            .and_then(|before| {
                self.open
                    .iter()
                    .position(|open| open.key == before && open.dock == to)
            })
            .unwrap_or(self.open.len());
        self.open.insert(target, moved);
        if from != to && self.shown.get(&from) == Some(&key) {
            self.shown.remove(&from);
            if let Some(next) = neighbour {
                self.shown.insert(from, next);
            }
        }
        self.show(key);
    }

    /// Pins the page's tab, at the end of the pinned tabs, or unpins it, at the start of the
    /// others.
    pub fn toggle_pin(&mut self, key: PageKey) {
        let Some(at) = self.open.iter().position(|open| open.key == key) else {
            return;
        };
        let mut page = self.open.remove(at);
        page.pinned = !page.pinned;
        let dock = page.dock;
        let group = |open: &OpenPage| open.dock == dock && open.key.agent() == key.agent();
        let place = if page.pinned {
            // After the last pinned tab of its group.
            self.open
                .iter()
                .rposition(|open| group(open) && open.pinned)
                .map_or_else(
                    || self.open.iter().position(group).unwrap_or(self.open.len()),
                    |last| last + 1,
                )
        } else {
            // Before the first tab of its group that is not pinned.
            self.open
                .iter()
                .position(|open| group(open) && !open.pinned)
                .unwrap_or(self.open.len())
        };
        self.open.insert(place, page);
    }
}

/// The page `dock` shows for the shown agent: the one it was asked to show, when its tab shows,
/// else its first page while the agent has no file and no terminal there. A pop-out window shows
/// a page of any agent.
pub fn shown_page(state: &AppState, dock: Dock) -> Option<PageKey> {
    if let Dock::Window(id) = dock {
        return window_page(state, id);
    }
    let selected = state.ui.selected;
    let pages = &state.ui.pages;
    if let Some(key) = pages.shown_in(dock)
        && pages.is_visible(&key, selected)
        && pages.dock_of(&key) == Some(dock)
    {
        return Some(key);
    }
    if selected.is_some_and(|agent| agent_dock_open(state, agent, dock)) {
        return None;
    }
    pages
        .app_tabs(dock)
        .first()
        .map(|open| open.key)
        .or_else(|| {
            selected.and_then(|agent| pages.agent_tabs(dock, agent).first().map(|open| open.key))
        })
}

/// The page the pop-out window `id` shows: the one it was asked to show, else its first page
/// while the agent it shows has no file there.
fn window_page(state: &AppState, id: PopoutId) -> Option<PageKey> {
    let dock = Dock::Window(id);
    let pages = &state.ui.pages;
    if let Some(key) = pages.shown_in(dock)
        && pages.dock_of(&key) == Some(dock)
    {
        return Some(key);
    }
    let shown = state.ui.popouts.get(&id)?.shown;
    if shown.is_some_and(|agent| state.ui.file_view_in(agent, dock).is_some()) {
        return None;
    }
    pages.in_window(id).first().copied()
}

/// Whether the agent has files or terminals that show in `dock`.
fn agent_dock_open(state: &AppState, agent: AgentId, dock: Dock) -> bool {
    match dock {
        Dock::Side => terminals::side_open(state, agent),
        Dock::Bottom => terminals::bottom_open(state, agent),
        Dock::Window(_) => false,
    }
}

/// Whether `dock` shows: it holds a page tab that shows, or the shown agent's files or terminals.
pub fn dock_open(state: &AppState, dock: Dock) -> bool {
    let selected = state.ui.selected;
    state.ui.pages.has_tabs(dock, selected)
        || selected.is_some_and(|agent| agent_dock_open(state, agent, dock))
}

/// The page `dock` shows, as the user sees it: the focused one when it shows. Keys and the folder
/// field go to it.
pub fn focused_page(state: &AppState) -> Option<PageKey> {
    let focused = state.ui.pages.focused()?;
    let dock = state.ui.pages.dock_of(&focused)?;
    (shown_page(state, dock) == Some(focused)).then_some(focused)
}

/// Opens `page` and shows it. A dialog over the window gives way to it.
pub fn open(state: &mut AppState, page: Page) -> PageKey {
    state.ui.popover = None;
    state.ui.dialog = None;
    let key = state.ui.pages.open(page);
    raise_its_window(state, key);
    key
}

/// Puts `page` in place of the open page of its key, or opens it, and shows it, from a press
/// that opens it.
pub fn replace(state: &mut AppState, page: Page) -> PageKey {
    let key = state.ui.pages.replace(page);
    raise_its_window(state, key);
    key
}

/// A page in a pop-out window that shows comes to the front with its window.
fn raise_its_window(state: &mut AppState, key: PageKey) {
    if let Some(Dock::Window(id)) = state.ui.pages.dock_of(&key) {
        state.ui.raise_window(id);
    }
}

/// Shows a page's tab, from a click on it.
pub fn show(state: &mut AppState, key: PageKey) {
    state.ui.pages.show(key);
    raise_its_window(state, key);
}

/// The "×" of `dock`: the pages whose tabs show there for the shown agent close.
pub fn close_dock(state: &mut AppState, dock: Dock) {
    let selected = state.ui.selected;
    let pages = &mut state.ui.pages;
    let keys: Vec<PageKey> = pages
        .iter()
        .filter(|open| open.dock == dock && pages.is_visible(&open.key, selected))
        .map(|open| open.key)
        .collect();
    for key in keys {
        pages.close(key);
    }
}

/// Moves the page's tab into the pop-out window `window`, or into a new one with `None`, and
/// returns the window. An agent page joins its agent's group, which goes before the group of
/// `group_before` when the window has none for it yet.
pub fn move_to_window(
    state: &mut AppState,
    key: PageKey,
    window: Option<PopoutId>,
    group_before: Option<AgentId>,
) -> Option<PopoutId> {
    let from = state.ui.pages.dock_of(&key)?;
    if window.is_some_and(|window| {
        from == Dock::Window(window) || !state.ui.popouts.contains_key(&window)
    }) {
        return None;
    }
    let agent = key.agent();
    let id = window.unwrap_or_else(|| {
        state.ui.popout_serial = state.ui.popout_serial.wrapping_add(1);
        PopoutId::new(state.ui.popout_serial)
    });
    let popout = state.ui.popouts.entry(id).or_insert_with(|| Popout {
        agents: Vec::new(),
        shown: agent,
        back_to: BTreeMap::new(),
        opens_at: None,
    });
    if let Some(agent) = agent {
        if !popout.agents.contains(&agent) {
            let at = group_before
                .and_then(|next| popout.agents.iter().position(|kept| *kept == next))
                .unwrap_or(popout.agents.len());
            popout.agents.insert(at, agent);
        }
        popout.shown = Some(agent);
    }
    state.ui.pages.move_page(key, Dock::Window(id), None);
    if let Dock::Window(left) = from {
        settle_window(state, left);
    }
    Some(id)
}

/// Moves the page's tab from its pop-out window back to the main window: an agent page to the
/// dock it came from, an app page to the side dock.
pub fn move_to_main(state: &mut AppState, key: PageKey) {
    let Some(Dock::Window(id)) = state.ui.pages.dock_of(&key) else {
        return;
    };
    let to = match key.agent() {
        Some(_) => state.ui.pages.home_of(&key).unwrap_or(Dock::Side),
        None => Dock::Side,
    };
    state.ui.pages.move_page(key, to, None);
    settle_window(state, id);
}

/// Puts a dragged page tab where `drop` says, in any window, before the page `before` of its
/// group, or last.
pub fn drop_page(state: &mut AppState, key: PageKey, drop: TabDrop, before: Option<PageKey>) {
    let Some(from) = state.ui.pages.dock_of(&key) else {
        return;
    };
    let shown_agent = key
        .agent()
        .is_none_or(|agent| state.ui.selected == Some(agent));
    match drop {
        TabDrop::Dock {
            dock: Dock::Window(id),
            group_before,
            ..
        } => {
            if from != Dock::Window(id)
                && move_to_window(state, key, Some(id), group_before).is_none()
            {
                return;
            }
            state.ui.pages.move_page(key, Dock::Window(id), before);
        }
        TabDrop::Dock { dock, .. } if shown_agent => {
            state.ui.pages.move_page(key, dock, before);
            if let Dock::Window(left) = from {
                settle_window(state, left);
            }
        }
        // The main window's docks are the shown agent's: another agent's page goes back to its
        // own dock, and the main window shows that agent.
        TabDrop::Home | TabDrop::Dock { .. } => {
            move_to_main(state, key);
            if let Some(agent) = key.agent()
                && state.ui.selected != Some(agent)
            {
                actions::select_agent(state, agent);
            }
        }
        TabDrop::NewWindow(spot) => {
            if let Some(id) = move_to_window(state, key, None, None)
                && let Some(popout) = state.ui.popouts.get_mut(&id)
            {
                popout.opens_at = spot;
            }
        }
    }
}

/// Before the pop-out window `id` closes: its app pages close with it, and its agent pages go
/// back to the docks they came from.
pub fn leave_closing_window(state: &mut AppState, id: PopoutId) {
    for key in state.ui.pages.in_window(id) {
        if key.agent().is_some() {
            let home = state.ui.pages.home_of(&key).unwrap_or(Dock::Side);
            state.ui.pages.place(key, home);
        } else {
            state.ui.pages.close(key);
        }
    }
    state.ui.pages.hide_in(Dock::Window(id));
}

/// The pop-out window `id` once a page left it: an agent without tabs there leaves the window,
/// which closes once it holds no tab.
pub fn settle_window(state: &mut AppState, id: PopoutId) {
    let dock = Dock::Window(id);
    let Some(popout) = state.ui.popouts.get(&id) else {
        return;
    };
    let gone: Vec<AgentId> = popout
        .agents
        .iter()
        .copied()
        .filter(|&agent| {
            docks::tabs(state, agent, dock).is_empty()
                && state.ui.pages.agent_tabs(dock, agent).is_empty()
        })
        .collect();
    for agent in gone {
        actions::leave_window(state, agent, id);
    }
    let empty =
        state.ui.popouts.get(&id).is_some_and(|popout| {
            popout.agents.is_empty() && state.ui.pages.in_window(id).is_empty()
        });
    if empty {
        actions::forget_popout(state, id);
    }
}

/// Settles every pop-out window, once pages closed with their agent or their machine.
pub fn settle_windows(state: &mut AppState) {
    let windows: Vec<PopoutId> = state.ui.popouts.keys().copied().collect();
    for id in windows {
        settle_window(state, id);
    }
}

/// A row of a page tab's menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageTabItem {
    Pin,
    Unpin,
    /// Moves the tab to the main window's other dock.
    MoveTo(Dock),
    /// Into a pop-out window of its own.
    PopOut,
    /// From a pop-out window back to the main window.
    MoveToMain,
    /// Into another pop-out window. `number` is its row's digit, from 1.
    MoveToWindow {
        window: PopoutId,
        number: u8,
    },
    Close(TabGroup),
}

impl PageTabItem {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pin => "Pin the tab",
            Self::Unpin => "Unpin the tab",
            Self::MoveTo(Dock::Bottom) => "Move below the chat",
            Self::MoveTo(Dock::Side | Dock::Window(_)) => "Move beside the chat",
            Self::PopOut => "Open in a new window",
            Self::MoveToMain => "Move to the main window",
            Self::MoveToWindow { .. } => "Move to another window",
            Self::Close(group) => group.close_label(),
        }
    }

    /// The letter that picks it.
    pub fn key(self) -> char {
        match self {
            Self::Pin | Self::Unpin => 'p',
            Self::MoveTo(_) => 'm',
            Self::PopOut => 'n',
            Self::MoveToMain => 'b',
            Self::MoveToWindow { number, .. } => {
                char::from_digit(u32::from(number), 10).unwrap_or('0')
            }
            Self::Close(TabGroup::This) => 'c',
            Self::Close(TabGroup::Others) => 'o',
            Self::Close(TabGroup::Before) => 'l',
            Self::Close(TabGroup::After) => 'r',
            Self::Close(TabGroup::All) => 'a',
        }
    }
}

/// A row of a page tab's menu, with its label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageTabRow {
    pub item: PageTabItem,
    pub label: String,
    pub enabled: bool,
    /// Whether it closes a terminal, which ends its shell.
    pub ends_shells: bool,
}

/// The rows of the menu of `key`'s tab.
pub fn menu_rows(state: &AppState, key: PageKey) -> Vec<PageTabRow> {
    let pages = &state.ui.pages;
    let Some(dock) = pages.dock_of(&key) else {
        return Vec::new();
    };
    let row = |item: PageTabItem| PageTabRow {
        item,
        label: item.label().to_owned(),
        enabled: true,
        ends_shells: false,
    };
    let mut rows = vec![row(if pages.is_pinned(&key) {
        PageTabItem::Unpin
    } else {
        PageTabItem::Pin
    })];
    rows.push(row(match dock {
        Dock::Window(_) => PageTabItem::MoveToMain,
        Dock::Side | Dock::Bottom => PageTabItem::MoveTo(dock.other()),
    }));
    rows.push(row(PageTabItem::PopOut));
    let others = state
        .ui
        .popouts
        .keys()
        .copied()
        .filter(|&window| Dock::Window(window) != dock);
    for (number, window) in (1..=9).zip(others) {
        rows.push(PageTabRow {
            item: PageTabItem::MoveToWindow { window, number },
            label: format!(
                "Move to the window of {}",
                tab_menu::window_name(state, window)
            ),
            enabled: true,
            ends_shells: false,
        });
    }
    let closes = tab_groups::TabRow::of(state, key.agent(), dock);
    rows.extend(
        closes
            .close_rows(state, &RowTab::Page(key))
            .map(|close| PageTabRow {
                enabled: close.enabled,
                ends_shells: close.ends_shells,
                ..row(PageTabItem::Close(close.group))
            }),
    );
    rows
}

/// Runs a row of a page tab's menu, which closes.
pub fn run_menu(state: &mut AppState, key: PageKey, item: PageTabItem) -> Vec<Outgoing> {
    state.ui.popover = None;
    match item {
        PageTabItem::Pin | PageTabItem::Unpin => state.ui.pages.toggle_pin(key),
        PageTabItem::MoveTo(dock) => state.ui.pages.move_page(key, dock, None),
        PageTabItem::PopOut => {
            move_to_window(state, key, None, None);
        }
        PageTabItem::MoveToMain => move_to_main(state, key),
        PageTabItem::MoveToWindow { window, .. } => {
            if move_to_window(state, key, Some(window), None).is_some() {
                state.ui.raise_window(window);
            }
        }
        PageTabItem::Close(group) => {
            if let Some(dock) = state.ui.pages.dock_of(&key) {
                let row = tab_groups::TabRow::of(state, key.agent(), dock);
                return row.close(state, &RowTab::Page(key), group);
            }
        }
    }
    Vec::new()
}

/// Closes a page's tab, from its "×", Ctrl+W or its Cancel. A pop-out window it leaves without
/// tabs closes.
pub fn close(state: &mut AppState, key: PageKey) {
    let dock = state.ui.pages.dock_of(&key);
    if state.ui.pages.close(key).is_some() {
        state.ui.popover = None;
    }
    if let Some(Dock::Window(id)) = dock {
        settle_window(state, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::docks::Dock;
    use crate::state::fixtures::MACHINE;
    use cockpit_protocol::AgentStatus;

    use crate::state::ui_state::{FileView, WindowSpot};
    use crate::state::{Drafts, Popover, ViewMode, state_with, summary};

    fn settings() -> Page {
        Page::Settings(SettingsView::default())
    }

    fn machines() -> Page {
        Page::Machines(MachinesView::default())
    }

    fn map(agent: u32) -> Page {
        Page::AgentMap(MapView::new(AgentId::new(agent)))
    }

    fn keys(tabs: &[&OpenPage]) -> Vec<PageKey> {
        tabs.iter().map(|open| open.key).collect()
    }

    #[test]
    fn a_page_opens_in_the_side_dock_shown_and_focused() {
        let mut pages = Pages::default();

        let key = pages.open(settings());

        assert_eq!(key, PageKey::Settings);
        assert_eq!(pages.dock_of(&key), Some(Dock::Side));
        assert_eq!(pages.shown_in(Dock::Side), Some(key));
        assert_eq!(pages.focused(), Some(key));
    }

    #[test]
    fn a_page_already_open_is_shown_with_its_form_rather_than_opened_twice() {
        let mut pages = Pages::default();
        pages.open(Page::Settings(SettingsView {
            recording: Some(crate::keymap::Command::Find),
            ..SettingsView::default()
        }));
        pages.open(machines());
        pages.move_page(PageKey::Settings, Dock::Bottom, None);
        pages.show(PageKey::Machines);

        pages.open(settings());

        assert_eq!(pages.iter().count(), 2);
        assert_eq!(pages.dock_of(&PageKey::Settings), Some(Dock::Bottom));
        assert_eq!(pages.shown_in(Dock::Bottom), Some(PageKey::Settings));
        assert_eq!(pages.focused(), Some(PageKey::Settings));
        assert!(
            pages
                .settings()
                .is_some_and(|view| view.recording.is_some())
        );
    }

    #[test]
    fn the_same_image_opens_once_and_another_takes_the_next_number() {
        let mut pages = Pages::default();
        let image = |data: &str| {
            Page::Image(ImageView {
                agent: None,
                image: std::sync::Arc::new(cockpit_protocol::Image {
                    media_type: cockpit_protocol::ImageMediaType::Png,
                    data: cockpit_protocol::Base64::new(data.to_owned()),
                }),
            })
        };

        let first = pages.open(image("AAAA"));
        let again = pages.open(image("AAAA"));
        let second = pages.open(image("BBBB"));

        assert_eq!(first, again);
        assert_eq!(
            [first, second],
            [
                PageKey::Image {
                    agent: None,
                    serial: 1
                },
                PageKey::Image {
                    agent: None,
                    serial: 2
                }
            ]
        );
    }

    #[test]
    fn closing_the_shown_page_shows_the_tab_before_it_then_the_one_after() {
        let mut pages = Pages::default();
        pages.open(settings());
        pages.open(machines());
        pages.open(Page::NewAgent(NewAgentForm::default()));

        pages.close(PageKey::NewAgent);
        assert_eq!(pages.shown_in(Dock::Side), Some(PageKey::Machines));
        assert_eq!(pages.focused(), Some(PageKey::Machines));

        pages.show(PageKey::Settings);
        pages.close(PageKey::Settings);
        assert_eq!(pages.shown_in(Dock::Side), Some(PageKey::Machines));

        pages.close(PageKey::Machines);
        assert_eq!(pages.shown_in(Dock::Side), None);
        assert_eq!(pages.focused(), None);
    }

    #[test]
    fn app_pages_stay_and_agent_pages_follow_their_agent() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        let (first, second) = (AgentId::new(1), AgentId::new(2));
        state.ui.selected = Some(first);
        open(&mut state, settings());
        open(&mut state, map(1));
        assert_eq!(
            shown_page(&state, Dock::Side),
            Some(PageKey::AgentMap(first))
        );

        state.ui.selected = Some(second);

        assert_eq!(
            shown_page(&state, Dock::Side),
            Some(PageKey::Settings),
            "the other agent's map does not show"
        );
        assert!(state.ui.pages.has_tabs(Dock::Side, Some(second)));
        assert!(
            !state
                .ui
                .pages
                .is_visible(&PageKey::AgentMap(first), Some(second))
        );
        assert_eq!(
            focused_page(&state),
            None,
            "the focused map is out of sight"
        );

        state.ui.selected = Some(first);
        assert_eq!(
            shown_page(&state, Dock::Side),
            Some(PageKey::AgentMap(first))
        );
        assert_eq!(
            keys(&state.ui.pages.app_tabs(Dock::Side)),
            [PageKey::Settings]
        );
        assert_eq!(
            keys(&state.ui.pages.agent_tabs(Dock::Side, first)),
            [PageKey::AgentMap(first)]
        );
    }

    #[test]
    fn a_page_opens_the_side_dock_of_an_agent_without_files() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.ui.selected = Some(AgentId::new(1));
        assert!(!dock_open(&state, Dock::Side));

        open(&mut state, settings());

        assert!(dock_open(&state, Dock::Side));
        assert!(!dock_open(&state, Dock::Bottom));
        assert_eq!(shown_page(&state, Dock::Side), Some(PageKey::Settings));
    }

    #[test]
    fn a_page_shows_with_no_agent_at_all() {
        let mut state = state_with(Vec::new());
        open(&mut state, settings());

        assert!(dock_open(&state, Dock::Side));
        assert_eq!(shown_page(&state, Dock::Side), Some(PageKey::Settings));
        assert_eq!(focused_page(&state), Some(PageKey::Settings));
    }

    #[test]
    fn a_page_moved_to_the_other_dock_leaves_the_tab_beside_it_shown() {
        let mut pages = Pages::default();
        pages.open(settings());
        pages.open(machines());
        pages.open(Page::NewAgent(NewAgentForm::default()));
        pages.show(PageKey::Machines);

        pages.move_page(PageKey::Machines, Dock::Bottom, None);

        assert_eq!(pages.shown_in(Dock::Side), Some(PageKey::Settings));
        assert_eq!(pages.shown_in(Dock::Bottom), Some(PageKey::Machines));

        pages.show(PageKey::Settings);
        pages.move_page(PageKey::Settings, Dock::Bottom, None);
        assert_eq!(pages.shown_in(Dock::Side), Some(PageKey::NewAgent));
    }

    /// A press outside a page closes its dropdown, and leaves its folder list and the pressed
    /// page's own dropdown open.
    #[test]
    fn a_press_outside_a_page_closes_only_its_menus() {
        use super::super::profiles::ProfilesView;
        use super::super::ui_state::{FolderList, FormMenu};

        let mut pages = Pages::default();
        pages.open(Page::NewAgent(NewAgentForm {
            menu: Some(FormMenu::Machine),
            folders: Some(FolderList::new("/work".into())),
            ..NewAgentForm::default()
        }));
        pages.open(Page::Profiles(ProfilesPage::List(ProfilesView {
            machine_menu: true,
            ..ProfilesView::default()
        })));
        assert!(pages.menus_open(Some(PageKey::Profiles)));

        pages.close_menus(Some(PageKey::Profiles));

        let form = pages.new_agent();
        assert_eq!(form.map(|form| form.menu), Some(None));
        assert!(form.is_some_and(|form| form.folders.is_some()));
        assert!(matches!(
            pages.profiles(),
            Some(ProfilesPage::List(view)) if view.machine_menu
        ));
        assert!(!pages.menus_open(Some(PageKey::Profiles)));

        pages.close_menus(None);
        assert!(!pages.menus_open(None));
    }

    /// An image opened by the user takes the focus once: shown again, as by an agent switch, it
    /// leaves the focus where it is.
    #[test]
    fn an_opened_image_wants_the_focus_once() {
        let mut pages = Pages::default();
        let key = pages.open(Page::Image(ImageView {
            agent: Some(AgentId::new(1)),
            image: std::sync::Arc::new(cockpit_protocol::Image {
                media_type: cockpit_protocol::ImageMediaType::Png,
                data: cockpit_protocol::Base64::new("AAAA".to_owned()),
            }),
        }));

        assert!(pages.take_focus(key));
        pages.show(key);
        assert!(!pages.wants_focus(key));
        assert!(!pages.take_focus(key));

        pages.open(settings());
        assert!(pages.wants_focus(PageKey::Settings));
        assert!(!pages.wants_focus(key));
    }

    #[test]
    fn a_page_dragged_to_the_bottom_dock_shows_there_and_leaves_the_side_dock() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.ui.selected = Some(AgentId::new(1));
        open(&mut state, settings());
        open(&mut state, machines());

        state
            .ui
            .pages
            .move_page(PageKey::Machines, Dock::Bottom, None);

        assert_eq!(shown_page(&state, Dock::Bottom), Some(PageKey::Machines));
        assert_eq!(shown_page(&state, Dock::Side), Some(PageKey::Settings));
        assert!(dock_open(&state, Dock::Bottom));

        state
            .ui
            .pages
            .move_page(PageKey::Machines, Dock::Side, Some(PageKey::Settings));
        assert_eq!(
            keys(&state.ui.pages.app_tabs(Dock::Side)),
            [PageKey::Machines, PageKey::Settings]
        );
        assert!(!dock_open(&state, Dock::Bottom));
    }

    #[test]
    fn a_pinned_page_comes_first_and_an_unpinned_one_after_the_pins() {
        let mut pages = Pages::default();
        pages.open(settings());
        pages.open(machines());
        pages.open(Page::NewAgent(NewAgentForm::default()));

        pages.toggle_pin(PageKey::NewAgent);
        pages.toggle_pin(PageKey::Machines);
        assert_eq!(
            keys(&pages.app_tabs(Dock::Side)),
            [PageKey::NewAgent, PageKey::Machines, PageKey::Settings]
        );

        pages.toggle_pin(PageKey::NewAgent);
        assert_eq!(
            keys(&pages.app_tabs(Dock::Side)),
            [PageKey::Machines, PageKey::NewAgent, PageKey::Settings]
        );
    }

    #[test]
    fn a_file_shown_in_the_dock_takes_the_place_of_its_page() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        state.ui.selected = Some(agent);
        state.ui.file_views.insert(
            (agent, Dock::Side),
            FileView::new("src/lib.rs".into(), None, ViewMode::Diff),
        );
        open(&mut state, settings());
        assert_eq!(shown_page(&state, Dock::Side), Some(PageKey::Settings));

        state.ui.pages.hide_in(Dock::Side);

        assert_eq!(shown_page(&state, Dock::Side), None, "the file shows");
        assert_eq!(focused_page(&state), None);
    }

    #[test]
    fn an_agents_pages_close_as_it_goes() {
        let mut pages = Pages::default();
        pages.open(settings());
        pages.open(map(1));
        pages.open(map(2));

        pages.retain_agents(|agent| agent != AgentId::new(1));

        assert!(pages.contains(&PageKey::Settings));
        assert!(!pages.contains(&PageKey::AgentMap(AgentId::new(1))));
        assert!(pages.contains(&PageKey::AgentMap(AgentId::new(2))));
    }

    #[test]
    fn the_page_names_each_page_by_a_key_it_reads_back() {
        let keys = [
            PageKey::Settings,
            PageKey::Profiles,
            PageKey::Machines,
            PageKey::NewAgent,
            PageKey::Task(TaskTab::New),
            PageKey::Task(TaskTab::Saved(TaskKey {
                machine: MACHINE,
                task: TaskId::new(7),
            })),
            PageKey::Image {
                agent: None,
                serial: 3,
            },
            PageKey::Image {
                agent: Some(AgentId::new(4)),
                serial: 5,
            },
            PageKey::AgentMap(AgentId::new(2)),
            PageKey::Relocate(AgentId::new(2)),
        ];
        for key in keys {
            assert_eq!(PageKey::from_page(&key.to_page()), Some(key), "{key:?}");
        }
        assert_eq!(PageKey::from_page("file:a.rs"), None);
        assert_eq!(PageKey::from_page("page:unknown"), None);
    }

    #[test]
    fn page_kind_words_are_pinned() {
        let words: Vec<&str> = KindWord::VARIANTS.iter().map(|&kind| kind.into()).collect();
        assert_eq!(
            words,
            [
                "settings",
                "profiles",
                "machines",
                "new-agent",
                "task-new",
                "task",
                "image",
                "map",
                "move"
            ]
        );
        let map_key = PageKey::AgentMap(AgentId::new(2)).to_page();
        assert_eq!(map_key, format!("{MAP_PAGE_PREFIX}2"));
    }

    /// Agent 1, selected, with Settings and its map open in the side dock.
    fn with_settings_and_map() -> AppState {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        state.ui.selected = Some(AgentId::new(1));
        open(&mut state, settings());
        open(&mut state, map(1));
        state
    }

    fn window_of(state: &AppState, key: PageKey) -> Option<PopoutId> {
        match state.ui.pages.dock_of(&key)? {
            Dock::Window(id) => Some(id),
            Dock::Side | Dock::Bottom => None,
        }
    }

    #[test]
    fn an_app_page_pops_out_alone_and_comes_back_to_the_side_dock() {
        let mut state = with_settings_and_map();
        state
            .ui
            .pages
            .move_page(PageKey::Settings, Dock::Bottom, None);

        run_menu(&mut state, PageKey::Settings, PageTabItem::PopOut);

        let id = window_of(&state, PageKey::Settings).unwrap();
        let popout = state.ui.popouts.get(&id).unwrap();
        assert!(
            popout.agents.is_empty(),
            "an app page joins no agent's group"
        );
        assert_eq!(popout.shown, None);
        assert_eq!(
            shown_page(&state, Dock::Window(id)),
            Some(PageKey::Settings)
        );
        let rows: Vec<PageTabItem> = menu_rows(&state, PageKey::Settings)
            .into_iter()
            .map(|row| row.item)
            .collect();
        assert!(rows.contains(&PageTabItem::MoveToMain));

        run_menu(&mut state, PageKey::Settings, PageTabItem::MoveToMain);

        assert_eq!(state.ui.pages.dock_of(&PageKey::Settings), Some(Dock::Side));
        assert!(
            state.ui.popouts.is_empty(),
            "the window left without tabs closes"
        );
    }

    #[test]
    fn an_agent_page_joins_its_agents_group_in_a_window() {
        let mut state = with_settings_and_map();
        let map_key = PageKey::AgentMap(AgentId::new(1));
        let id = move_to_window(&mut state, PageKey::Settings, None, None).unwrap();

        run_menu(
            &mut state,
            map_key,
            PageTabItem::MoveToWindow {
                window: id,
                number: 1,
            },
        );

        let popout = state.ui.popouts.get(&id).unwrap();
        assert_eq!(popout.agents, [AgentId::new(1)]);
        assert_eq!(popout.shown, Some(AgentId::new(1)));
        assert_eq!(state.ui.raise.map(|raise| raise.window), Some(id));
        assert_eq!(
            keys(&state.ui.pages.agent_tabs(Dock::Window(id), AgentId::new(1))),
            [map_key]
        );
        state.ui.selected = Some(AgentId::new(2));
        assert!(
            state.ui.pages.is_visible(&map_key, Some(AgentId::new(2))),
            "a window shows its tabs whatever agent the main window shows"
        );
    }

    #[test]
    fn closing_a_window_closes_its_app_pages_and_sends_agent_pages_home() {
        let mut state = with_settings_and_map();
        let map_key = PageKey::AgentMap(AgentId::new(1));
        state.ui.pages.move_page(map_key, Dock::Bottom, None);
        let id = move_to_window(&mut state, map_key, None, None).unwrap();
        move_to_window(&mut state, PageKey::Settings, Some(id), None);

        actions::close_popout(&mut state, id);

        assert!(!state.ui.pages.contains(&PageKey::Settings));
        assert_eq!(state.ui.pages.dock_of(&map_key), Some(Dock::Bottom));
        assert!(state.ui.popouts.is_empty());
    }

    #[test]
    fn opening_a_page_that_sits_in_a_window_shows_it_there() {
        let mut state = with_settings_and_map();
        let id = move_to_window(&mut state, PageKey::Settings, None, None).unwrap();
        move_to_window(
            &mut state,
            PageKey::AgentMap(AgentId::new(1)),
            Some(id),
            None,
        );
        state.ui.raise = None;

        open(&mut state, settings());

        assert_eq!(window_of(&state, PageKey::Settings), Some(id));
        assert_eq!(
            shown_page(&state, Dock::Window(id)),
            Some(PageKey::Settings)
        );
        assert_eq!(state.ui.raise.map(|raise| raise.window), Some(id));
        assert_eq!(state.ui.pages.iter().count(), 2, "it opens once");
    }

    #[test]
    fn a_dragged_page_lands_in_a_new_window_another_window_or_back_home() {
        let mut state = with_settings_and_map();
        let map_key = PageKey::AgentMap(AgentId::new(1));
        let spot = WindowSpot { x: 40, y: 60 };

        drop_page(
            &mut state,
            PageKey::Settings,
            TabDrop::NewWindow(Some(spot)),
            None,
        );
        let id = window_of(&state, PageKey::Settings).unwrap();
        assert_eq!(state.ui.popouts.get(&id).unwrap().opens_at, Some(spot));

        let landing = TabDrop::Dock {
            dock: Dock::Window(id),
            before: None,
            group_before: None,
        };
        drop_page(&mut state, map_key, landing, None);
        assert_eq!(window_of(&state, map_key), Some(id));

        state.ui.selected = Some(AgentId::new(2));
        drop_page(&mut state, map_key, TabDrop::Home, None);
        assert_eq!(state.ui.pages.dock_of(&map_key), Some(Dock::Side));
        assert_eq!(
            state.ui.selected,
            Some(AgentId::new(1)),
            "the main window shows the page's agent"
        );
        assert!(state.ui.popouts.get(&id).unwrap().agents.is_empty());

        let side = TabDrop::Dock {
            dock: Dock::Bottom,
            before: None,
            group_before: None,
        };
        drop_page(&mut state, PageKey::Settings, side, None);
        assert_eq!(
            state.ui.pages.dock_of(&PageKey::Settings),
            Some(Dock::Bottom)
        );
        assert!(state.ui.popouts.is_empty());
    }

    #[test]
    fn a_window_keeps_an_agent_with_files_when_its_page_closes() {
        let mut state = with_settings_and_map();
        let agent = AgentId::new(1);
        let map_key = PageKey::AgentMap(agent);
        let id = move_to_window(&mut state, map_key, None, None).unwrap();
        state.ui.file_views.insert(
            (agent, Dock::Window(id)),
            FileView::new("src/lib.rs".into(), None, ViewMode::Diff),
        );

        close(&mut state, map_key);

        assert_eq!(
            state.ui.popouts.get(&id).map(|popout| popout.shown),
            Some(Some(agent))
        );
        let id = move_to_window(&mut state, PageKey::Settings, Some(id), None).unwrap();
        close(&mut state, PageKey::Settings);
        assert!(state.ui.popouts.contains_key(&id), "the agent's file stays");
    }

    #[test]
    fn a_page_tab_menu_draws_in_the_window_of_its_page() {
        let mut state = with_settings_and_map();
        let id = move_to_window(&mut state, PageKey::Settings, None, None).unwrap();

        state.ui.popover = Some(Popover::PageTabMenu {
            page: PageKey::Settings,
            x: 10,
            y: 10,
        });
        let in_window = state.ui.popover_window();
        state.ui.popover = Some(Popover::PageTabMenu {
            page: PageKey::AgentMap(AgentId::new(1)),
            x: 10,
            y: 10,
        });

        assert_eq!(in_window, Some(id));
        assert_eq!(state.ui.popover_window(), None);
    }

    #[test]
    fn a_window_left_without_tabs_by_a_closed_agent_closes() {
        let mut state = with_settings_and_map();
        let map_key = PageKey::AgentMap(AgentId::new(1));
        move_to_window(&mut state, map_key, None, None).unwrap();

        crate::state::apply::forget_agent(&mut state, &mut Drafts::default(), AgentId::new(1));

        assert!(!state.ui.pages.contains(&map_key));
        assert!(state.ui.popouts.is_empty());
    }

    #[test]
    fn closing_a_window_closes_the_menu_it_draws() {
        let mut state = with_settings_and_map();
        let id = move_to_window(&mut state, PageKey::Settings, None, None).unwrap();
        state.ui.popover = Some(Popover::PageTabMenu {
            page: PageKey::Settings,
            x: 10,
            y: 10,
        });

        actions::close_popout(&mut state, id);

        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn closing_a_window_leaves_the_focus_on_a_page_of_the_main_window() {
        let mut state = with_settings_and_map();
        let map_key = PageKey::AgentMap(AgentId::new(1));
        state.ui.pages.move_page(map_key, Dock::Bottom, None);
        let id = move_to_window(&mut state, map_key, None, None).unwrap();
        show(&mut state, PageKey::Settings);

        actions::close_popout(&mut state, id);

        assert_eq!(state.ui.pages.dock_of(&map_key), Some(Dock::Bottom));
        assert_eq!(state.ui.pages.focused(), Some(PageKey::Settings));
    }
}
