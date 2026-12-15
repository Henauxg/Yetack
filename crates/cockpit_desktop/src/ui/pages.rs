//! The pages of the docks (`state/pages.rs`): their tabs, the page a dock shows, and a page tab's
//! menu. The app pages' tabs come first in a dock's strip, in a row of their own, then a line, then
//! the shown agent's tabs, whose row ends with the agent's pages.

use cockpit_app::path_style::PathStyle;
use cockpit_app::state::docks::{Dock, PopoutId};
use cockpit_app::state::pages::{self, OpenPage, Page, PageKey, PageTabItem, TaskTab};
use cockpit_app::state::{AppState, Drafts, Popover, RelocateAction, tasks};
use cockpit_protocol::AgentId;
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::Cockpit;
use crate::ui::accounts as accounts_view;
use crate::ui::agent_map::AgentMapPage;
use crate::ui::daemon_update::{DaemonUpdateScreens, ScreensPlace};
use crate::ui::file_view::{CLOSE_TAB_KEY, shown_tab_id};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::image_page::ImagePage;
use crate::ui::machines::MachinesPage;
use crate::ui::menu::{FlatMenu, FlatRow};
use crate::ui::new_agent_page::NewAgentPage;
use crate::ui::presence::use_presence;
use crate::ui::relocate_page::RelocatePage;
use crate::ui::settings::SettingsPage;
use crate::ui::task_page::TaskPage;

/// The `data-agent` of the row of the app pages' tabs: a page tab lands only in a row of pages.
pub const PAGES_ROW: &str = "pages";

/// What a page's tab shows.
#[derive(Debug, Clone, PartialEq)]
struct TabLook {
    title: String,
    tooltip: String,
    icon: IconKind,
}

/// A page's tab title, its tooltip and its icon. A task's tab follows the name typed.
fn look(state: &AppState, drafts: &Drafts, open: &OpenPage) -> TabLook {
    let plain = |title: &str, icon| TabLook {
        title: title.to_owned(),
        tooltip: title.to_owned(),
        icon,
    };
    match &open.page {
        Page::Settings(_) => plain(open.key.name(), IconKind::Gear),
        Page::Accounts(_) => plain(open.key.name(), IconKind::Person),
        Page::Machines(_) => plain(open.key.name(), IconKind::Server),
        Page::NewAgent(_) => plain(open.key.name(), IconKind::Plus),
        Page::Task(form) => {
            let tab = form.tab();
            let typed = drafts.task(tab).name.trim().to_owned();
            let saved = match tab {
                TaskTab::Saved(key) => tasks::task(state, key).map(|task| task.spec.name.clone()),
                TaskTab::New => None,
            };
            let name = if typed.is_empty() {
                saved.unwrap_or_default()
            } else {
                typed
            };
            let title = match (tab, name.is_empty()) {
                (TaskTab::New, _) => "New task".to_owned(),
                (TaskTab::Saved(_), true) => "Task".to_owned(),
                (TaskTab::Saved(_), false) => format!("Task: {name}"),
            };
            TabLook {
                tooltip: title.clone(),
                title,
                icon: IconKind::CalendarClock,
            }
        }
        Page::Image(view) => {
            let (title, tooltip) = match &view.path {
                Some(path) => {
                    let full = path.to_string_lossy().into_owned();
                    let name = PathStyle::of(path)
                        .file_name(&full)
                        .unwrap_or(&full)
                        .to_owned();
                    (name, full)
                }
                None => {
                    let title = match open.key {
                        PageKey::Image { serial, .. } => format!("Image {serial}"),
                        _ => "Image".to_owned(),
                    };
                    (title.clone(), title)
                }
            };
            TabLook {
                title,
                tooltip,
                icon: IconKind::Image,
            }
        }
        Page::AgentMap(_) => plain(open.key.name(), IconKind::Map),
        Page::Relocate(form) => match form.action {
            RelocateAction::Move => plain("Move", IconKind::ArrowRight),
            RelocateAction::Fork => plain("Fork", IconKind::ArrowRight),
        },
    }
}

/// The props of the tabs of `open`, as `dock` shows them.
fn tab_props(
    state: &AppState,
    drafts: &Drafts,
    tabs: &[&OpenPage],
    dock: Dock,
) -> Vec<PageTabProps> {
    let shown = pages::shown_page(state, dock);
    tabs.iter()
        .map(|open| {
            let TabLook {
                title,
                tooltip,
                icon,
            } = look(state, drafts, open);
            PageTabProps {
                page: open.key,
                dock,
                title,
                tooltip,
                icon,
                selected: shown == Some(open.key),
                pinned: open.pinned,
            }
        })
        .collect()
}

/// The app pages' tabs of `dock`, then the line before the shown agent's tabs. The row stays on
/// the page while empty, so that a page tab dragged from the other dock can land in it.
#[component]
pub fn PageTabRow(dock: Dock, agent_tabs: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let tabs = {
        let state = cockpit.state.read();
        let drafts = cockpit.drafts.read();
        tab_props(&state, &drafts, &state.ui.pages.app_tabs(dock), dock)
    };
    let empty = tabs.is_empty();
    let divided = !empty && agent_tabs;
    let class = match (empty, agent_tabs) {
        (true, _) => "tab-list page-tabs empty",
        (false, true) => "tab-list page-tabs scroll-x",
        (false, false) => "tab-list page-tabs alone scroll-x",
    };
    rsx! {
        div {
            class,
            role: "tablist",
            aria_label: "Pages",
            "data-dock": <&str>::from(dock),
            "data-agent": PAGES_ROW,
            for tab in tabs {
                PageTab { key: "{tab.page.to_page()}", ..tab }
            }
        }
        if divided {
            span { class: "page-tabs-divider", aria_hidden: true }
        }
    }
}

/// `agent`'s pages in `dock`, at the end of the agent's row of tabs.
#[component]
pub fn AgentPageTabs(agent: AgentId, dock: Dock) -> Element {
    let cockpit: Cockpit = use_context();
    let tabs = {
        let state = cockpit.state.read();
        let drafts = cockpit.drafts.read();
        tab_props(
            &state,
            &drafts,
            &state.ui.pages.agent_tabs(dock, agent),
            dock,
        )
    };
    rsx! {
        for tab in tabs {
            PageTab { key: "{tab.page.to_page()}", ..tab }
        }
    }
}

/// Whether `agent` has a page in `dock`.
pub fn agent_has_pages(state: &AppState, agent: AgentId, dock: Dock) -> bool {
    !state.ui.pages.agent_tabs(dock, agent).is_empty()
}

#[component]
fn PageTab(
    page: PageKey,
    dock: Dock,
    title: String,
    tooltip: String,
    icon: IconKind,
    selected: bool,
    pinned: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    use_effect(use_reactive!(|selected, dock| {
        if selected {
            bridge::reveal_tab(shown_tab_id(dock));
        }
    }));
    let close = move || cockpit.update(|state| pages::close(state, page));
    rsx! {
        div {
            id: selected.then(|| shown_tab_id(dock)),
            class: if selected { "file-tab page-tab selected" } else { "file-tab page-tab" },
            role: "tab",
            aria_selected: selected,
            title: "{tooltip}",
            "data-tab": "{page.to_page()}",
            // A key on the tab is the page's too: Esc there never stops a turn.
            "data-page": "{page.to_page()}",
            "data-pinned": pinned.then_some(""),
            onauxclick: move |event| {
                if event.trigger_button() == Some(MouseButton::Auxiliary) {
                    event.prevent_default();
                    close();
                }
            },
            oncontextmenu: move |event: MouseEvent| {
                event.prevent_default();
                let point = event.client_coordinates();
                // Whole pixels are enough to place a menu.
                #[expect(clippy::cast_possible_truncation, reason = "a window's pixels fit in i32")]
                let (x, y) = (point.x.round() as i32, point.y.round() as i32);
                cockpit.update(|state| state.ui.popover = Some(Popover::PageTabMenu { page, x, y }));
            },
            button {
                class: "file-tab-name",
                onclick: move |_| cockpit.update(|state| pages::show(state, page)),
                Icon { kind: icon, size: 13 }
                span { class: "page-tab-title", "{title}" }
            }
            if pinned {
                button {
                    class: "file-tab-close file-tab-pin",
                    aria_label: "Unpin {title}",
                    title: "Unpin",
                    onclick: move |_| cockpit.update(|state| state.ui.pages.toggle_pin(page)),
                    Icon { kind: IconKind::Pin, size: 12 }
                }
            } else {
                button {
                    class: "file-tab-close",
                    aria_label: "Close {title}",
                    title: "Close (middle-click, or Ctrl+W in the page)",
                    onclick: move |_| close(),
                    Icon { kind: IconKind::Close, size: 12 }
                }
            }
        }
    }
}

/// The page `page` shows, which fills its dock under the tabs. A press in it focuses it, and
/// Ctrl+W closes it.
#[component]
pub fn PageShown(page: PageKey) -> Element {
    let cockpit: Cockpit = use_context();
    let shown = cockpit.state.read().ui.pages.get(&page).cloned();
    let dock = cockpit.state.read().ui.pages.dock_of(&page);
    let (Some(shown), Some(dock)) = (shown, dock) else {
        return rsx! {};
    };
    let body = match shown {
        Page::Settings(view) => rsx! {
            SettingsPage { view }
        },
        Page::Accounts(page) => accounts_view::page(page),
        Page::Machines(view) => match view.update {
            Some(machine) => rsx! {
                div { class: "page-steps",
                    button {
                        class: "link-button page-back",
                        onclick: move |_| {
                            cockpit.update(|state| {
                                if let Some(view) = state.ui.pages.machines_mut() {
                                    view.update = None;
                                }
                            });
                        },
                        Icon { kind: IconKind::ArrowLeft, size: 14 }
                        "All machines"
                    }
                }
                DaemonUpdateScreens { machine, place: ScreensPlace::Page }
            },
            None => rsx! {
                MachinesPage { view }
            },
        },
        Page::NewAgent(form) => rsx! {
            NewAgentPage { form }
        },
        Page::Task(form) => rsx! {
            TaskPage { form: *form }
        },
        Page::Image(view) => rsx! {
            ImagePage { key: "{page.to_page()}", page, view }
        },
        Page::AgentMap(view) => rsx! {
            AgentMapPage { view }
        },
        Page::Relocate(form) => rsx! {
            RelocatePage { form }
        },
    };
    let kind = page_kind(page);
    rsx! {
        // A page shown in place of another mounts afresh: its fields start from its drafts.
        for name in [page.to_page()] {
        section {
            key: "{name}",
            class: "page {kind}",
            role: "tabpanel",
            aria_labelledby: shown_tab_id(dock),
            tabindex: -1,
            "data-page": "{page.to_page()}",
            onpointerdown: move |_| {
                let focused = cockpit.state.peek().ui.pages.focused() == Some(page);
                if !focused {
                    cockpit.update(|state| state.ui.pages.focus(page));
                }
            },
            onkeydown: move |event: KeyboardEvent| {
                let command = event.modifiers().ctrl() || event.modifiers().meta();
                if command && event.key() == Key::Character(CLOSE_TAB_KEY.to_owned()) {
                    event.prevent_default();
                    event.stop_propagation();
                    cockpit.update(|state| pages::close(state, page));
                }
            },
            {body.clone()}
        }
        }
    }
}

/// The class that names a page's kind, for the style sheet.
fn page_kind(page: PageKey) -> &'static str {
    match page {
        PageKey::Settings => "settings-page",
        PageKey::Accounts => "accounts-page",
        PageKey::Machines => "machines-page",
        PageKey::NewAgent => "new-agent-page",
        PageKey::Task(_) => "task-page",
        PageKey::Image { .. } => "image-page",
        PageKey::AgentMap(_) => "map-page",
        PageKey::Relocate(_) => "move-page",
    }
}

/// The menu a right-click on a page's tab opens in `window`, or in the main window with `None`:
/// pin or unpin it, move it to another dock or window, or close it.
#[component]
pub fn PageTabMenu(window: Option<PopoutId>) -> Element {
    let cockpit: Cockpit = use_context();
    let open = {
        let state = cockpit.state.read();
        match state.ui.popover {
            Some(Popover::PageTabMenu { page, x, y }) if state.ui.popover_window() == window => {
                Some((page, x, y))
            }
            _ => None,
        }
    };
    let Some(shown) = use_presence(open) else {
        return rsx! {};
    };
    let (page, x, y) = shown.value;
    let menu = pages::menu_rows(&cockpit.state.read(), page);
    let items: Vec<PageTabItem> = menu.iter().map(|row| row.item).collect();
    let rows = flat_rows(menu);
    let key = format!("{}-{}-{x}-{y}", shown.opening, page.to_page());
    rsx! {
        div {
            class: if shown.leaving { "presence leaving" } else { "presence" },
            inert: shown.leaving.then_some(true),
            for key in [key] {
                FlatMenu {
                    key: "{key}",
                    x,
                    y,
                    fits_window: true,
                    rows: rows.clone(),
                    focus_back: None,
                    heading: None,
                    on_pick: {
                        let items = items.clone();
                        move |index: usize| {
                            if let Some(item) = items.get(index) {
                                let item = *item;
                                cockpit.update(|state| pages::run_menu(state, page, item));
                            }
                        }
                    },
                }
            }
        }
    }
}

/// The rows of a page tab's menu. A row that names a window, which the menu may cut, gives it whole
/// in its tooltip.
fn flat_rows(menu: Vec<pages::PageTabRow>) -> Vec<FlatRow> {
    menu.into_iter()
        .map(|row| FlatRow {
            title: match row.item {
                PageTabItem::MoveToWindow { .. } => row.label.clone(),
                _ => String::new(),
            },
            label: row.label.into(),
            key: row.item.key(),
            enabled: true,
            divided: row.item == PageTabItem::Close,
            danger: false,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::docks::PopoutId;
    use cockpit_app::state::pages::PageTabRow;

    use super::*;

    /// A window's name may be cut in its row: the row's tooltip gives it whole.
    #[test]
    fn a_move_to_a_windows_row_gives_its_whole_label_as_its_title() {
        let label = "Move to the window of a_very_long_file_name_without_any_space.rs, Machines";
        let rows = flat_rows(vec![
            PageTabRow {
                item: PageTabItem::MoveToWindow {
                    window: PopoutId::new(1),
                    number: 1,
                },
                label: label.to_owned(),
            },
            PageTabRow {
                item: PageTabItem::Close,
                label: PageTabItem::Close.label().to_owned(),
            },
        ]);

        assert_eq!(rows[0].title, label);
        assert_eq!(rows[1].title, "");
        assert!(rows[1].divided);
    }
}
