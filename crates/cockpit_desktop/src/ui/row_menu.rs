//! The menu a right-click on a sidebar row opens, at the pointer: the agent's mark, its unread
//! dot, its name, its notifications and its working folder in two submenus, the stop of its
//! session, and its close.
//!
//! One highlight runs through the menu and its open submenu, moved by the pointer and the arrows.
//! While the menu is open, a letter or a digit picks the item that shows it.

use std::time::Duration;

use cockpit_app::keymap::{Command, Keymap};
use cockpit_app::prefs::{NotificationLevel, ProfileColor};
use cockpit_app::state::actions::Direction;
use cockpit_app::state::menu_keys::{self, MenuKey};
use cockpit_app::state::product::Product;
use cockpit_app::state::{
    AgentEntry, AppState, Loadable, Popover, RelocateAction, actions, file_tree, git,
    notification_levels, projects, relocate, settings, stop_session, to_handle, unread,
};
use cockpit_protocol::{AgentId, Mark};
use dioxus::prelude::*;

use crate::bridge::{self, HIGHLIGHTED_CLASS};
use crate::connection::Cockpit;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::menu::KeyedMenu;
use crate::ui::presence::{Presence, use_presence};
use crate::ui::{notification_levels as levels_ui, projects_tab};

/// How long the pointer may cross other rows on its way into the open submenu before the submenu
/// follows the row under the pointer.
const SUBMENU_DELAY: Duration = Duration::from_millis(200);

/// A row of the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Mark,
    Unread,
    Rename,
    Project,
    Notifications,
    Git,
    Fork,
    Move,
    Stop,
    Close,
}

/// The menu's rows, in order.
const ITEMS: [Item; 10] = [
    Item::Mark,
    Item::Unread,
    Item::Rename,
    Item::Project,
    Item::Notifications,
    Item::Git,
    Item::Fork,
    Item::Move,
    Item::Stop,
    Item::Close,
];

impl Item {
    fn submenu(self) -> Option<Submenu> {
        match self {
            Self::Project => Some(Submenu::Project),
            Self::Notifications => Some(Submenu::Notifications),
            Self::Git => Some(Submenu::Git),
            Self::Mark
            | Self::Unread
            | Self::Rename
            | Self::Fork
            | Self::Move
            | Self::Stop
            | Self::Close => None,
        }
    }

    /// What the row does when picked. A row that opens a submenu does nothing itself.
    fn pick(self) -> Option<Pick> {
        match self {
            Self::Mark => Some(Pick::Mark),
            Self::Unread => Some(Pick::Unread),
            Self::Rename => Some(Pick::Rename),
            Self::Fork => Some(Pick::Relocate(RelocateAction::Fork)),
            Self::Move => Some(Pick::Relocate(RelocateAction::Move)),
            Self::Stop => Some(Pick::Stop),
            Self::Close => Some(Pick::Close),
            Self::Project | Self::Notifications | Self::Git => None,
        }
    }

    /// The key that picks it while the menu is open.
    fn key(self) -> Option<char> {
        match self {
            Self::Mark => Some('h'),
            Self::Unread => Some('u'),
            Self::Rename => Some('r'),
            Self::Fork => Some('f'),
            Self::Move => Some('m'),
            Self::Stop => Some('s'),
            Self::Close => Some('w'),
            Self::Project | Self::Notifications | Self::Git => None,
        }
    }

    fn index(self) -> usize {
        ITEMS.iter().position(|&item| item == self).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Submenu {
    Project,
    Notifications,
    Git,
}

impl Submenu {
    /// The menu row that opens it.
    fn trigger(self) -> Item {
        match self {
            Self::Project => Item::Project,
            Self::Notifications => Item::Notifications,
            Self::Git => Item::Git,
        }
    }
}

/// The Notifications submenu's rows: like the app, then the overrides.
const LEVEL_PICKS: [Option<NotificationLevel>; 4] = [
    None,
    Some(NotificationLevel::All),
    Some(NotificationLevel::NeedsYou),
    Some(NotificationLevel::Off),
];

/// What a click, Enter or a key picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Mark,
    Unread,
    Rename,
    Stop,
    Close,
    /// The project at this place among the ones the submenu lists (`projects::move_targets`).
    Project(usize),
    NewProject,
    /// The agent's override, `None` to follow the app.
    Level(Option<NotificationLevel>),
    Relocate(RelocateAction),
    CopyBranch,
    ShowUncommitted,
    OpenBranch,
}

impl Pick {
    /// The key that picks it, for a submenu's row.
    fn key(self) -> Option<char> {
        match self {
            Self::Level(None) => Some('0'),
            Self::Level(Some(NotificationLevel::All)) => Some('1'),
            Self::Level(Some(NotificationLevel::NeedsYou)) => Some('2'),
            Self::Level(Some(NotificationLevel::Off)) => Some('3'),
            Self::CopyBranch => Some('b'),
            Self::ShowUncommitted => Some('c'),
            Self::OpenBranch => Some('g'),
            Self::Mark
            | Self::Unread
            | Self::Rename
            | Self::Stop
            | Self::Close
            | Self::Project(_)
            | Self::NewProject
            | Self::Relocate(_) => None,
        }
    }
}

/// A submenu's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SubRow {
    pick: Pick,
    enabled: bool,
}

/// A project the agent can move to, as the submenu shows it.
#[derive(Debug, Clone, PartialEq)]
struct ProjectChoice {
    name: String,
    /// The color's CSS value, `None` for "No project".
    color: Option<&'static str>,
    temporary: bool,
    /// The agent is in it.
    chosen: bool,
}

/// The projects the agent can move to, in the order `projects::move_targets` gives.
fn project_choices(state: &AppState, entry: &AgentEntry) -> Vec<ProjectChoice> {
    let current = projects::project_of(state, entry);
    projects::move_targets(state)
        .into_iter()
        .map(|key| {
            let look = projects::look(state, &key);
            ProjectChoice {
                name: look.name,
                color: look.color.map(ProfileColor::css),
                temporary: look.temporary,
                chosen: key == current,
            }
        })
        .collect()
}

/// What the menu shows, read as it opens.
#[derive(Debug, Clone, PartialEq)]
struct RowMenuShown {
    agent: AgentId,
    x: i32,
    y: i32,
    mark: Mark,
    /// The mark the menu's mark row gives, as the shortcut would.
    next_mark: Mark,
    unread: bool,
    program: Product,
    /// The agent's project, and the ones it can move to.
    project: String,
    projects: Vec<ProjectChoice>,
    /// The agent's override, `None` when it follows the app.
    notifications: Option<NotificationLevel>,
    /// The app's level, which "Like the app" gives.
    app_notifications: NotificationLevel,
    /// The agent's program can fork a conversation, and move one: the menu has a row for each.
    forks: bool,
    moves: bool,
    /// Why the fork or the move cannot run now.
    fork_blocked: Option<&'static str>,
    move_blocked: Option<&'static str>,
    /// Why the session cannot stop: it ended.
    stop_blocked: Option<&'static str>,
    git: RowGit,
}

impl RowMenuShown {
    /// The menu of `agent`'s row, at a place in the window.
    fn of(state: &AppState, agent: AgentId, x: i32, y: i32) -> Option<Self> {
        let entry = state.agents.get(&agent)?;
        Some(Self {
            agent,
            x,
            y,
            mark: entry.summary.mark,
            next_mark: to_handle::next(entry.summary.mark, state.prefs.sidebar.first_mark),
            unread: state.is_unread(agent),
            program: Product::of_summary(state, &entry.summary),
            project: projects::look(state, &projects::project_of(state, entry)).name,
            projects: project_choices(state, entry),
            notifications: notification_levels::agent_override(state, agent),
            app_notifications: notification_levels::app_level(state),
            forks: relocate::offered(state, agent, RelocateAction::Fork),
            moves: relocate::offered(state, agent, RelocateAction::Move),
            fork_blocked: relocate::blocked(state, agent, RelocateAction::Fork),
            move_blocked: relocate::blocked(state, agent, RelocateAction::Move),
            stop_blocked: (!stop_session::can_stop(&entry.summary))
                .then_some("Its session has ended: Resume starts it again"),
            git: row_git(entry),
        })
    }
}

/// The agent's branch, as the menu's Git row shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RowGit {
    Reading,
    Outside,
    /// The daemon answered with an error, as one older than the git requests does: the menu has
    /// no Git row, as before.
    Unavailable,
    Branch {
        branch: String,
        words: String,
        /// On a branch, not on a detached HEAD.
        named: bool,
        uncommitted: bool,
        on_github: bool,
    },
}

impl RowMenuShown {
    fn rows(&self, submenu: Submenu) -> Vec<SubRow> {
        match submenu {
            Submenu::Project => (0..self.projects.len())
                .map(|index| SubRow {
                    pick: Pick::Project(index),
                    enabled: true,
                })
                .chain(std::iter::once(SubRow {
                    pick: Pick::NewProject,
                    enabled: true,
                }))
                .collect(),
            Submenu::Notifications => LEVEL_PICKS
                .iter()
                .map(|&level| SubRow {
                    pick: Pick::Level(level),
                    enabled: true,
                })
                .collect(),
            Submenu::Git => {
                let (branch, uncommitted, on_github) = match &self.git {
                    RowGit::Branch {
                        named,
                        uncommitted,
                        on_github,
                        ..
                    } => (*named, *uncommitted, *on_github),
                    RowGit::Reading | RowGit::Outside | RowGit::Unavailable => {
                        (false, false, false)
                    }
                };
                vec![
                    SubRow {
                        pick: Pick::CopyBranch,
                        enabled: branch,
                    },
                    SubRow {
                        pick: Pick::ShowUncommitted,
                        enabled: uncommitted,
                    },
                    SubRow {
                        pick: Pick::OpenBranch,
                        enabled: on_github,
                    },
                ]
            }
        }
    }

    /// Why the row cannot run now.
    fn blocked(&self, item: Item) -> Option<&'static str> {
        match item {
            Item::Fork => self.fork_blocked,
            Item::Move => self.move_blocked,
            Item::Stop => self.stop_blocked,
            Item::Mark
            | Item::Unread
            | Item::Rename
            | Item::Project
            | Item::Notifications
            | Item::Git
            | Item::Close => None,
        }
    }

    /// Whether the menu has the row.
    fn has(&self, item: Item) -> bool {
        match item {
            Item::Git => self.git != RowGit::Unavailable,
            Item::Fork => self.forks,
            Item::Move => self.moves,
            Item::Mark
            | Item::Unread
            | Item::Rename
            | Item::Project
            | Item::Notifications
            | Item::Stop
            | Item::Close => true,
        }
    }

    /// What the row does when picked, unless the menu has none or it cannot run now.
    fn pick(&self, item: Item) -> Option<Pick> {
        item.pick()
            .filter(|_| self.has(item) && self.blocked(item).is_none())
    }

    /// The menu's rows the arrows reach: those the menu has, but for those that cannot run.
    fn items_shown(&self) -> [bool; ITEMS.len()] {
        ITEMS.map(|item| self.has(item) && self.blocked(item).is_none())
    }
}

/// Where the highlight is, and which submenu is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Cursor {
    /// The highlighted row of the menu.
    item: Option<usize>,
    open: Option<Submenu>,
    /// The highlighted row of the open submenu. While it is set, the arrows move in the submenu.
    sub: Option<usize>,
}

impl Cursor {
    /// After a key: the cursor, and what the key picks.
    fn after_key(self, key: &MenuKey, shown: &RowMenuShown) -> (Self, Option<Pick>) {
        let in_submenu = self.open.zip(self.sub);
        match key {
            MenuKey::Down | MenuKey::Up => {
                let direction = if *key == MenuKey::Down {
                    Direction::Down
                } else {
                    Direction::Up
                };
                let moved = match in_submenu {
                    Some((submenu, at)) => Self {
                        sub: menu_keys::next(&enabled(&shown.rows(submenu)), Some(at), direction),
                        ..self
                    },
                    None => Self {
                        item: menu_keys::next(&shown.items_shown(), self.item, direction),
                        open: None,
                        sub: None,
                    },
                };
                (moved, None)
            }
            MenuKey::Right => (self.opened(shown), None),
            MenuKey::Left => (
                Self {
                    open: None,
                    sub: None,
                    ..self
                },
                None,
            ),
            MenuKey::Enter => match in_submenu {
                Some((submenu, at)) => {
                    let row = shown.rows(submenu).get(at).copied();
                    (self, row.filter(|row| row.enabled).map(|row| row.pick))
                }
                None => {
                    let item = self.item.and_then(|index| ITEMS.get(index)).copied();
                    match item.and_then(|item| shown.pick(item)) {
                        Some(pick) => (self, Some(pick)),
                        None => (self.opened(shown), None),
                    }
                }
            },
            MenuKey::Char(letter) => {
                let sub_rows = self.open.map(|submenu| shown.rows(submenu));
                let in_open = sub_rows
                    .unwrap_or_default()
                    .into_iter()
                    .find(|row| row.enabled && row.pick.key() == Some(*letter))
                    .map(|row| row.pick);
                let in_menu = || {
                    ITEMS
                        .into_iter()
                        .find(|item| item.key() == Some(*letter))
                        .and_then(|item| shown.pick(item))
                };
                (self, in_open.or_else(in_menu))
            }
        }
    }

    /// The highlighted row's submenu open, its first row that can run highlighted.
    fn opened(self, shown: &RowMenuShown) -> Self {
        let submenu = self
            .item
            .and_then(|index| ITEMS.get(index))
            .and_then(|item| item.submenu());
        match submenu {
            Some(submenu) => Self {
                open: Some(submenu),
                sub: menu_keys::next(&enabled(&shown.rows(submenu)), None, Direction::Down),
                ..self
            },
            None => self,
        }
    }

    /// The pointer on the menu's row `index`. The open submenu stays until `followed`.
    fn pointed(self, index: usize) -> Self {
        Self {
            item: Some(index),
            sub: None,
            ..self
        }
    }

    /// The highlighted row's submenu open, or none.
    fn followed(self) -> Self {
        let open = self
            .item
            .and_then(|index| ITEMS.get(index))
            .and_then(|item| item.submenu());
        if open == self.open {
            return self;
        }
        Self {
            open,
            sub: None,
            ..self
        }
    }

    /// The pointer on the open submenu's row `index`: its trigger stays highlighted too. A row
    /// that cannot run takes no highlight.
    fn pointed_in_submenu(self, index: usize, can_run: bool) -> Self {
        let Some(submenu) = self.open else {
            return self;
        };
        Self {
            item: Some(submenu.trigger().index()),
            open: Some(submenu),
            sub: can_run.then_some(index),
        }
    }
}

fn enabled(rows: &[SubRow]) -> Vec<bool> {
    rows.iter().map(|row| row.enabled).collect()
}

/// The tooltip of a row whose action also has a shortcut outside the menu.
fn shortcut_title(item: Item, program: Product, keys: &Keymap) -> String {
    let command = match item {
        Item::Mark => Command::MarkToHandle,
        Item::Rename => Command::Rename,
        Item::Close => Command::CloseAgent,
        Item::Fork => {
            return "A new agent carries on this conversation, here or elsewhere".to_owned();
        }
        Item::Move => {
            return "This conversation goes to another machine, profile or folder".to_owned();
        }
        Item::Stop => {
            return format!(
                "Its {} ends, with the commands it started. Resume brings it back",
                program.process()
            );
        }
        Item::Unread | Item::Project | Item::Notifications | Item::Git => {
            return String::new();
        }
    };
    format!("{} does this for the selected agent", keys.shown(command))
}

/// The row menu, at the pointer that opened it. It acts on that row's agent, selected or not.
/// The style sheet keeps it inside the window.
#[component]
pub fn RowMenu() -> Element {
    let cockpit: Cockpit = use_context();
    let open = {
        let state = cockpit.state.read();
        match state.ui.popover {
            Some(Popover::RowMenu { agent, x, y }) => RowMenuShown::of(&state, agent, x, y),
            _ => None,
        }
    };
    let Some(shown) = use_presence(open) else {
        return rsx! {};
    };
    // A menu opened on another row starts with nothing highlighted.
    let key = format!(
        "{}-{}-{}-{}",
        shown.opening,
        shown.value.agent.get(),
        shown.value.x,
        shown.value.y
    );
    rsx! {
        div {
            class: if shown.leaving { "presence leaving" } else { "presence" },
            inert: shown.leaving.then_some(true),
            for key in [key] {
                MenuBody { key: "{key}", shown: shown.value.clone() }
            }
        }
    }
}

#[component]
fn MenuBody(shown: RowMenuShown) -> Element {
    let cockpit: Cockpit = use_context();
    let mut cursor = use_signal(Cursor::default);
    // Counts the pointer's moves, so that a submenu change it delayed is dropped once it moves
    // again.
    let mut moves = use_hook(|| CopyValue::new(0_u32));
    let RowMenuShown {
        agent,
        x,
        y,
        mark,
        next_mark,
        unread,
        program,
        ref project,
        ref projects,
        notifications,
        app_notifications,
        ref git,
        ..
    } = shown;
    let git = git.clone();
    let projects = projects.clone();
    let act = move |pick: Pick| run(cockpit, agent, next_mark, unread, pick);
    let keys = cockpit.state.read().prefs.keys.clone();
    let mut cancel_delay = move || {
        let next = moves.peek().wrapping_add(1);
        moves.set(next);
        next
    };
    let mut point = move |index: usize| {
        let before = *cursor.peek();
        let pointed = before.pointed(index);
        if pointed == before {
            return;
        }
        let this_move = cancel_delay();
        let followed = pointed.followed();
        if before.open.is_none() || followed == pointed {
            cursor.set(followed);
            return;
        }
        // Another submenu is open: the pointer may be crossing this row on its way to it.
        cursor.set(pointed);
        spawn(async move {
            tokio::time::sleep(SUBMENU_DELAY).await;
            if *moves.peek() == this_move {
                cursor.with_mut(|cursor| *cursor = cursor.followed());
            }
        });
    };
    let shown_for_keys = shown.clone();
    let shown_for_rows = shown.clone();
    let mut point_in_submenu = move |index: usize, can_run: bool| {
        cancel_delay();
        let pointed = cursor.peek().pointed_in_submenu(index, can_run);
        if pointed != *cursor.peek() {
            cursor.set(pointed);
        }
    };
    let now = cursor();
    let row_class = |index: usize, extra: &str| {
        if now.item == Some(index) {
            format!("menu-item{extra} {HIGHLIGHTED_CLASS}")
        } else {
            format!("menu-item{extra}")
        }
    };
    let sub_class = |submenu: Submenu, index: usize| {
        if now.open == Some(submenu) && now.sub == Some(index) {
            format!("menu-item {HIGHLIGHTED_CLASS}")
        } else {
            "menu-item".to_owned()
        }
    };
    let action_row = move |item: Item, label: &'static str, extra: &'static str| {
        let index = item.index();
        let hint = item.key().map(|key| key.to_ascii_uppercase());
        let blocked = shown_for_rows.blocked(item);
        let title = match blocked {
            Some(reason) => reason.to_owned(),
            None => shortcut_title(item, program, &keys),
        };
        rsx! {
            button {
                class: row_class(index, extra),
                role: "menuitem",
                tabindex: -1,
                disabled: blocked.is_some(),
                title,
                onmouseenter: move |_| {
                    if blocked.is_none() {
                        point(index);
                    }
                },
                onclick: move |_| {
                    if let Some(pick) = item.pick() {
                        act(pick);
                    }
                },
                span { class: "menu-label", "{label}" }
                if let Some(hint) = hint {
                    span { class: "menu-hint", "{hint}" }
                }
            }
        }
    };
    let trigger_row = move |submenu: Submenu, label: &'static str, value: Option<&str>| {
        let index = submenu.trigger().index();
        let open = now.open == Some(submenu);
        rsx! {
            button {
                class: row_class(index, ""),
                role: "menuitem",
                tabindex: -1,
                aria_haspopup: "menu",
                aria_expanded: open,
                onmouseenter: move |_| point(index),
                onclick: move |_| {
                    cancel_delay();
                    cursor.with_mut(|cursor| *cursor = cursor.pointed(index).followed());
                },
                span { class: "menu-label", "{label}" }
                if let Some(value) = value {
                    span {
                        class: "menu-value",
                        // The project and the branch come from outside the app.
                        title: (submenu != Submenu::Notifications).then(|| value.to_owned()),
                        "{value}"
                    }
                }
                Icon { kind: IconKind::ChevronRight, size: 14 }
            }
        }
    };
    let project_row = move |index: usize, choice: ProjectChoice| {
        let pick = Pick::Project(index);
        let swatch = match (choice.color, choice.temporary) {
            (None, _) => "menu-swatch none",
            (Some(_), true) => "menu-swatch temporary",
            (Some(_), false) => "menu-swatch",
        };
        let style = projects_tab::swatch_style(choice.color);
        rsx! {
            button {
                key: "{index}",
                class: sub_class(Submenu::Project, index),
                role: "menuitemradio",
                tabindex: -1,
                aria_checked: choice.chosen,
                title: "{choice.name}",
                onmouseenter: move |_| point_in_submenu(index, /* can_run */ true),
                onclick: move |_| act(pick),
                span { class: "menu-check",
                    if choice.chosen {
                        Icon { kind: IconKind::Check, size: 14 }
                    }
                }
                span { class: swatch, style, aria_hidden: true }
                span { class: "menu-label", "{choice.name}" }
                if choice.temporary {
                    span { class: "menu-tag", "temporary" }
                }
            }
        }
    };
    let new_project_index = projects.len();
    // The submenu's rows after "Like the app", which comes first.
    let overrides = LEVEL_PICKS.iter().copied().enumerate().skip(1);
    let level_row = move |index: usize, level: Option<NotificationLevel>| {
        let pick = Pick::Level(level);
        let chosen = level == notifications;
        let label = match level {
            Some(level) => levels_ui::choice_label(level).to_owned(),
            None => format!(
                "{} \u{b7} {}",
                levels_ui::FOLLOW_LABEL,
                levels_ui::override_word(app_notifications)
            ),
        };
        let hint = pick.key().unwrap_or(' ');
        rsx! {
            button {
                key: "{index}",
                class: sub_class(Submenu::Notifications, index),
                role: "menuitemradio",
                tabindex: -1,
                aria_checked: chosen,
                onmouseenter: move |_| point_in_submenu(index, /* can_run */ true),
                onclick: move |_| act(pick),
                span { class: "menu-check",
                    if chosen {
                        Icon { kind: IconKind::Check, size: 14 }
                    }
                }
                span { class: "menu-label", "{label}" }
                span { class: "menu-hint", "{hint}" }
            }
        }
    };
    let git_value = match &git {
        RowGit::Reading => "…".to_owned(),
        RowGit::Outside | RowGit::Unavailable => "none".to_owned(),
        RowGit::Branch { branch, .. } => branch.clone(),
    };
    let git_shown = shown.has(Item::Git);
    let (has_fork, has_move) = (shown.has(Item::Fork), shown.has(Item::Move));
    let git_rows = shown.rows(Submenu::Git);
    let git_row = move |index: usize, pick: Pick, label: &'static str| {
        let enabled = git_rows.get(index).is_some_and(|row| row.enabled);
        let hint = pick
            .key()
            .map(|key| key.to_ascii_uppercase())
            .unwrap_or(' ');
        rsx! {
            button {
                class: sub_class(Submenu::Git, index),
                role: "menuitem",
                tabindex: -1,
                disabled: !enabled,
                onmouseenter: move |_| point_in_submenu(index, enabled),
                onclick: move |_| act(pick),
                span { class: "menu-label", "{label}" }
                span { class: "menu-hint", "{hint}" }
            }
        }
    };
    rsx! {
        KeyedMenu {
            x,
            y,
            focus_back: None,
            fits_window: true,
            on_key: move |key: MenuKey| {
                cancel_delay();
                let (moved, pick) = cursor.peek().after_key(&key, &shown_for_keys);
                if moved != *cursor.peek() {
                    cursor.set(moved);
                }
                if let Some(pick) = pick {
                    act(pick);
                }
            },
            {action_row(Item::Mark, to_handle::action_label(mark, next_mark), "")}
            {action_row(Item::Unread, if unread { "Mark as read" } else { "Mark as unread" }, "")}
            {action_row(Item::Rename, "Rename", "")}
            div { class: "menu-divider" }
            div { class: "submenu-anchor",
                {trigger_row(Submenu::Project, "Project", Some(project.as_str()))}
                Presence { open: now.open == Some(Submenu::Project),
                    div {
                        class: "popover menu submenu project-submenu",
                        role: "menu",
                        aria_label: "Project",
                        for (index, choice) in projects.into_iter().enumerate() {
                            {project_row(index, choice)}
                        }
                        div { class: "menu-divider" }
                        button {
                            class: sub_class(Submenu::Project, new_project_index),
                            role: "menuitem",
                            tabindex: -1,
                            onmouseenter: move |_| point_in_submenu(new_project_index, /* can_run */ true),
                            onclick: move |_| act(Pick::NewProject),
                            span { class: "menu-check" }
                            span { class: "menu-label", "New project…" }
                        }
                    }
                }
            }
            div { class: "submenu-anchor",
                {trigger_row(Submenu::Notifications, "Notifications", Some(notifications.map_or(levels_ui::FOLLOW_LABEL, levels_ui::short_label)))}
                Presence { open: now.open == Some(Submenu::Notifications),
                    div {
                        class: "popover menu submenu notification-submenu",
                        role: "menu",
                        aria_label: "Notifications",
                        {level_row(0, None)}
                        div { class: "menu-divider" }
                        span { class: "menu-title menu-section", "{levels_ui::OVERRIDE_TITLE}" }
                        for (index, level) in overrides {
                            {level_row(index, level)}
                        }
                    }
                }
            }
            if git_shown {
                div { class: "submenu-anchor",
                    {trigger_row(Submenu::Git, "Git", Some(git_value.as_str()))}
                    Presence { open: now.open == Some(Submenu::Git),
                        div {
                            class: "popover menu submenu",
                            role: "menu",
                            aria_label: "Git",
                            if let RowGit::Branch { words, .. } = &git {
                                span { class: "menu-folder menu-git", title: "{words}", "{words}" }
                                div { class: "menu-divider" }
                            }
                            {git_row(0, Pick::CopyBranch, "Copy the branch name")}
                            {git_row(1, Pick::ShowUncommitted, "Show the uncommitted files")}
                            {git_row(2, Pick::OpenBranch, "Open the branch on GitHub")}
                        }
                    }
                }
            }
            if has_fork || has_move {
                div { class: "menu-divider" }
            }
            if has_fork {
                {action_row(Item::Fork, "Fork to…", "")}
            }
            if has_move {
                {action_row(Item::Move, "Move to…", "")}
            }
            div { class: "menu-divider" }
            {action_row(Item::Stop, "Stop the session", "")}
            {action_row(Item::Close, "Close", " danger")}
        }
    }
}

/// Runs what the menu picked, on the menu's agent. `next_mark` and `unread` come from what the
/// menu showed: a row does what its label said, even if the agent changed since.
fn run(cockpit: Cockpit, agent: AgentId, next_mark: Mark, unread: bool, pick: Pick) {
    let close_menu = |state: &mut AppState| state.ui.popover = None;
    match pick {
        Pick::Mark => cockpit.change(|state| to_handle::set(state, agent, next_mark)),
        Pick::Unread if unread => cockpit.update(|state| unread::mark_read(state, agent)),
        Pick::Unread => cockpit.update(|state| unread::mark_unread(state, agent)),
        Pick::Rename => cockpit.change_with_drafts(|state, drafts| {
            close_menu(state);
            actions::start_rename_in_sidebar(state, drafts, agent);
            Vec::new()
        }),
        Pick::Stop => cockpit.change(|state| {
            close_menu(state);
            stop_session::request_stop(state, agent)
        }),
        Pick::Close => cockpit.change_with_drafts(|state, drafts| {
            close_menu(state);
            actions::request_close(state, drafts, agent)
        }),
        Pick::Project(index) => cockpit.update(|state| {
            close_menu(state);
            if let Some(target) = projects::move_targets(state).get(index).cloned() {
                projects::move_agent(state, agent, &target);
            }
        }),
        Pick::NewProject => cockpit.update(|state| {
            close_menu(state);
            if let Some(project) = projects::create_for(state, agent) {
                settings::open_project(state, project);
            }
        }),
        Pick::Level(level) => cockpit.set_agent_notifications(agent, level),
        Pick::Relocate(action) => cockpit.update_with_drafts(|state, drafts| {
            relocate::open(state, drafts, agent, action);
        }),
        Pick::CopyBranch | Pick::OpenBranch => {
            let (name, page) = {
                let state = cockpit.state.peek();
                match state.agents.get(&agent).and_then(git::branch_summary) {
                    Some(summary) => (summary.checkout.branch.name.clone(), summary.github),
                    None => (None, None),
                }
            };
            match (pick, name, page) {
                (Pick::CopyBranch, Some(name), _) => bridge::copy_to_clipboard(name),
                (Pick::OpenBranch, _, Some(page)) => cockpit.open_in_browser(page),
                _ => {}
            }
            cockpit.update(close_menu);
        }
        Pick::ShowUncommitted => cockpit.update(|state| {
            close_menu(state);
            file_tree::open_on_changes(state, agent);
        }),
    }
}

/// The agent's branch for the Git row: reading while the daemon has not said.
fn row_git(entry: &AgentEntry) -> RowGit {
    match (git::branch_summary(entry), &entry.git.status.value) {
        (Some(summary), _) => RowGit::Branch {
            named: summary.checkout.branch.name.is_some(),
            uncommitted: !summary.checkout.files.is_empty(),
            on_github: summary.github.is_some(),
            branch: summary.branch,
            words: summary.words,
        },
        (None, Loadable::NotRequested | Loadable::Loading) => RowGit::Reading,
        (None, Loadable::Loaded(_)) => RowGit::Outside,
        (None, Loadable::Failed(_)) => RowGit::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::fixtures::{acp_state, summary};
    use cockpit_protocol::AgentStatus;

    use super::*;

    fn shown() -> RowMenuShown {
        RowMenuShown {
            agent: AgentId::new(1),
            x: 10,
            y: 20,
            mark: Mark::Unmarked,
            next_mark: Mark::ToHandleKept,
            unread: false,
            program: Product::ClaudeCode,
            project: "billing".to_owned(),
            projects: Vec::new(),
            notifications: None,
            app_notifications: NotificationLevel::All,
            forks: true,
            moves: true,
            fork_blocked: None,
            move_blocked: None,
            stop_blocked: None,
            git: RowGit::Branch {
                branch: "fix/columns".to_owned(),
                words: "fix/columns · 2 to push".to_owned(),
                named: true,
                uncommitted: false,
                on_github: true,
            },
        }
    }

    #[test]
    fn the_git_submenu_offers_only_what_the_branch_allows() {
        let shown = shown();

        let (_, copy) = press(
            Cursor::default(),
            &[
                MenuKey::Up,
                MenuKey::Up,
                MenuKey::Up,
                MenuKey::Up,
                MenuKey::Up,
                MenuKey::Right,
                MenuKey::Enter,
            ],
            &shown,
        );
        let rows = enabled(&shown.rows(Submenu::Git));
        let outside = RowMenuShown {
            git: RowGit::Outside,
            ..shown
        };

        assert_eq!(copy, Some(Pick::CopyBranch));
        assert_eq!(rows, [true, false, true], "no uncommitted file to show");
        assert_eq!(enabled(&outside.rows(Submenu::Git)), [false, false, false]);
    }

    fn checkout_entry(branch: Option<&str>) -> AgentEntry {
        use cockpit_protocol::{
            AgentStatus, BranchState, CheckoutKind, CheckoutState, Commit, CommitHash,
            Completeness, GitStatus, Timestamp,
        };

        let mut entry = AgentEntry::new(cockpit_app::state::summary(1, AgentStatus::Idle));
        entry.summary.folder = "/work/project".into();
        let head = Commit {
            hash: CommitHash::new(&"9".repeat(40)).unwrap(),
            title: "Start".to_owned(),
            body: String::new(),
            author: "Dev".to_owned(),
            time: Timestamp::from_unix_millis(0),
        };
        entry.git.status.value = Loadable::Loaded(GitStatus {
            checkouts: vec![CheckoutState {
                root: "/work/project".into(),
                remote: None,
                kind: CheckoutKind::MainWorktree,
                branch: BranchState {
                    name: branch.map(str::to_owned),
                    head: Some(head),
                    upstream: None,
                },
                files: Vec::new(),
                completeness: Completeness::Complete,
            }],
        });
        entry
    }

    #[test]
    fn without_gits_answer_the_menu_has_no_git_row() {
        let mut entry = checkout_entry(Some("main"));
        entry.git.status.value = Loadable::Failed("unknown method `agent.git_status`".to_owned());
        let shown = RowMenuShown {
            git: row_git(&entry),
            ..shown()
        };

        let up = [const { MenuKey::Up }; 5];
        let (cursor, _) = press(Cursor::default(), &up, &shown);

        assert_eq!(
            cursor.item,
            Some(Item::Notifications.index()),
            "the arrows skip it"
        );
    }

    #[test]
    fn a_program_that_cannot_fork_or_move_has_neither_row_nor_key() {
        let shown = RowMenuShown {
            forks: false,
            moves: false,
            ..shown()
        };

        let up = [const { MenuKey::Up }; 3];
        let (cursor, _) = press(Cursor::default(), &up, &shown);
        let (_, fork) = press(Cursor::default(), &[MenuKey::Char('f')], &shown);
        let (_, moved) = press(Cursor::default(), &[MenuKey::Char('m')], &shown);

        assert_eq!(cursor.item, Some(Item::Git.index()), "the arrows skip them");
        assert_eq!((fork, moved), (None, None));
    }

    #[test]
    fn a_detached_head_has_no_branch_name_to_copy() {
        let shown = RowMenuShown {
            git: row_git(&checkout_entry(None)),
            ..shown()
        };

        assert_eq!(enabled(&shown.rows(Submenu::Git)), [false, false, false]);
    }

    fn press(cursor: Cursor, keys: &[MenuKey], shown: &RowMenuShown) -> (Cursor, Option<Pick>) {
        keys.iter().fold((cursor, None), |(cursor, _), key| {
            cursor.after_key(key, shown)
        })
    }

    #[test]
    fn the_arrows_walk_the_menu_and_stop_at_its_ends() {
        let shown = shown();

        let (first, _) = press(Cursor::default(), &[MenuKey::Down], &shown);
        let (top, _) = press(first, &[MenuKey::Up], &shown);
        let (last, _) = press(Cursor::default(), &[MenuKey::Up], &shown);
        let (bottom, _) = press(last, &[MenuKey::Down], &shown);

        assert_eq!(first.item, Some(0));
        assert_eq!(top.item, Some(0));
        assert_eq!(last.item, Some(ITEMS.len() - 1));
        assert_eq!(bottom.item, Some(ITEMS.len() - 1));
    }

    #[test]
    fn the_project_submenu_lists_the_projects_then_new_project() {
        let choice = |name: &str| ProjectChoice {
            name: name.to_owned(),
            color: None,
            temporary: false,
            chosen: false,
        };
        let shown = RowMenuShown {
            projects: vec![choice("billing"), choice("No project")],
            ..shown()
        };
        let on_project = Cursor {
            item: Some(Item::Project.index()),
            ..Cursor::default()
        };

        let (opened, _) = press(on_project, &[MenuKey::Right], &shown);
        let (_, second) = press(opened, &[MenuKey::Down, MenuKey::Enter], &shown);
        let (_, new) = press(
            opened,
            &[MenuKey::Down, MenuKey::Down, MenuKey::Enter],
            &shown,
        );

        assert_eq!(opened.open, Some(Submenu::Project));
        assert_eq!(second, Some(Pick::Project(1)));
        assert_eq!(new, Some(Pick::NewProject));
    }

    #[test]
    fn right_opens_a_submenu_on_its_first_row_and_left_closes_it() {
        let shown = shown();
        let on_notifications = Cursor {
            item: Some(Item::Notifications.index()),
            ..Cursor::default()
        };

        let (opened, _) = press(on_notifications, &[MenuKey::Right], &shown);
        let (moved, _) = press(opened, &[MenuKey::Down], &shown);
        let (closed, _) = press(moved, &[MenuKey::Left], &shown);
        let (on_mark, _) = press(
            on_notifications,
            &[MenuKey::Up, MenuKey::Up, MenuKey::Right],
            &shown,
        );

        assert_eq!(opened.open, Some(Submenu::Notifications));
        assert_eq!(opened.sub, Some(0));
        assert_eq!(moved.sub, Some(1));
        assert_eq!(moved.item, on_notifications.item);
        assert_eq!(closed, on_notifications);
        assert_eq!(on_mark.open, None);
    }

    #[test]
    fn enter_picks_the_highlighted_row_or_opens_its_submenu() {
        let shown = shown();
        let on = |item: Item| Cursor {
            item: Some(item.index()),
            ..Cursor::default()
        };

        let (_, close) = press(on(Item::Close), &[MenuKey::Enter], &shown);
        let (opened, nothing) = press(on(Item::Notifications), &[MenuKey::Enter], &shown);
        let (_, off) = press(
            opened,
            &[MenuKey::Down, MenuKey::Down, MenuKey::Down, MenuKey::Enter],
            &shown,
        );

        assert_eq!(close, Some(Pick::Close));
        assert_eq!(nothing, None);
        assert_eq!(opened.open, Some(Submenu::Notifications));
        assert_eq!(off, Some(Pick::Level(Some(NotificationLevel::Off))));
    }

    #[test]
    fn an_ended_session_has_no_stop_to_pick() {
        let shown = RowMenuShown {
            stop_blocked: Some("Its session has ended"),
            ..shown()
        };
        let on_move = Cursor {
            item: Some(Item::Move.index()),
            ..Cursor::default()
        };

        let (below, _) = press(on_move, &[MenuKey::Down], &shown);
        let (_, by_letter) = press(Cursor::default(), &[MenuKey::Char('s')], &shown);
        let (_, running) = press(Cursor::default(), &[MenuKey::Char('s')], &self::shown());

        assert_eq!(below.item, Some(Item::Close.index()));
        assert_eq!(by_letter, None);
        assert_eq!(running, Some(Pick::Stop));
    }

    #[test]
    fn the_keys_skip_a_move_that_cannot_run() {
        let shown = RowMenuShown {
            move_blocked: Some("The agent is working"),
            ..shown()
        };
        let on_fork = Cursor {
            item: Some(Item::Fork.index()),
            ..Cursor::default()
        };

        let (below, _) = press(on_fork, &[MenuKey::Down], &shown);
        let (_, by_letter) = press(Cursor::default(), &[MenuKey::Char('m')], &shown);
        let (_, fork) = press(Cursor::default(), &[MenuKey::Char('f')], &shown);
        let (_, by_enter) = press(on_fork, &[MenuKey::Enter], &shown);

        assert_eq!(below.item, Some(Item::Stop.index()));
        assert_eq!(by_letter, None);
        assert_eq!(fork, Some(Pick::Relocate(RelocateAction::Fork)));
        assert_eq!(by_enter, fork);
    }

    #[test]
    fn a_submenu_letter_works_only_while_its_submenu_is_open() {
        let shown = shown();
        let open = Cursor {
            item: Some(Item::Notifications.index()),
            open: Some(Submenu::Notifications),
            sub: None,
        };

        let (_, closed_two) = press(Cursor::default(), &[MenuKey::Char('2')], &shown);
        let (_, open_two) = press(open, &[MenuKey::Char('2')], &shown);
        let (_, open_zero) = press(open, &[MenuKey::Char('0')], &shown);
        let (_, close) = press(open, &[MenuKey::Char('w')], &shown);
        let (_, mark) = press(Cursor::default(), &[MenuKey::Char('h')], &shown);

        assert_eq!(closed_two, None);
        assert_eq!(
            open_two,
            Some(Pick::Level(Some(NotificationLevel::NeedsYou)))
        );
        assert_eq!(
            open_zero,
            Some(Pick::Level(None)),
            "0 makes the agent follow the app"
        );
        assert_eq!(close, Some(Pick::Close));
        assert_eq!(mark, Some(Pick::Mark));
    }

    #[test]
    fn u_or_enter_on_its_row_marks_the_agent_unread() {
        let shown = shown();
        let on_unread = Cursor {
            item: Some(Item::Unread.index()),
            ..Cursor::default()
        };

        let (_, by_letter) = press(Cursor::default(), &[MenuKey::Char('u')], &shown);
        let (_, by_enter) = press(on_unread, &[MenuKey::Enter], &shown);

        assert_eq!(by_letter, Some(Pick::Unread));
        assert_eq!(by_enter, Some(Pick::Unread));
    }

    #[test]
    fn the_pointer_in_a_submenu_keeps_its_trigger_highlighted() {
        // The pointer crossed "Close" on its way to the open submenu.
        let crossing = Cursor {
            item: Some(Item::Close.index()),
            open: Some(Submenu::Notifications),
            sub: None,
        };

        let on_move = crossing.pointed_in_submenu(1, true);
        let on_blocked_fork = crossing.pointed_in_submenu(0, false);

        assert_eq!(on_move.item, Some(Item::Notifications.index()));
        assert_eq!(on_move.sub, Some(1));
        assert_eq!(on_blocked_fork.sub, None);
        assert_eq!(crossing.followed().open, None);
    }

    #[test]
    fn the_stop_of_an_acp_agent_names_its_program() {
        let title = |command: &str| {
            let state = acp_state(command, vec![summary(1, AgentStatus::Idle)]);
            let shown = RowMenuShown::of(&state, AgentId::new(1), 0, 0).unwrap();
            shortcut_title(Item::Stop, shown.program, &Keymap::default())
        };

        assert!(title("opencode acp").starts_with("Its opencode ends,"));
        assert!(title("my-agent acp").starts_with("Its program ends,"));
    }
}
