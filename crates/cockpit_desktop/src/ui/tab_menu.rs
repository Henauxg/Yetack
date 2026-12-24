//! The menu a right-click on a file view tab, or on its row in the list of open files, opens at
//! the pointer: pin it, close it or a group of tabs around it, copy its path, put it in the
//! message, or show it in the files pane.

use cockpit_app::state::docks::{self, PopoutId, TabKey};
use cockpit_app::state::tab_groups::ENDS_SHELLS_TITLE;
use cockpit_app::state::tab_menu::{self, TabGroup, TabItem, TabRow, TabTarget};
use cockpit_app::state::{TabMenuOrigin, actions, file_tree, git};
use dioxus::prelude::*;

use crate::bridge::{self, COMPOSER_ID};
use crate::connection::Cockpit;
use crate::ui::file_list::FILTER_ID;
use crate::ui::files_pane;
use crate::ui::menu::{FlatMenu, FlatRow};
use crate::ui::presence::use_presence;

/// The menu of a tab in `window`'s dock, or with `None`, in a dock of the main window: each window
/// draws the menus of its own tabs.
#[component]
pub fn TabMenu(window: Option<PopoutId>) -> Element {
    let cockpit: Cockpit = use_context();
    let open = {
        let state = cockpit.state.read();
        tab_menu::target(&state, &cockpit.drafts.read())
            .filter(|_| state.ui.popover_window() == window)
    };
    let Some(shown) = use_presence(open) else {
        return rsx! {};
    };
    let target = shown.value.clone();
    // A menu opened on another tab starts with nothing highlighted.
    let key = format!(
        "{}-{}-{}-{}",
        shown.opening,
        target.agent.get(),
        target.x,
        target.y
    );
    // GitHub and the file manager open outside the app: a line sets them apart.
    let first_outside = target
        .rows
        .iter()
        .map(|row| row.item)
        .find(|item| matches!(item, TabItem::OpenOnGitHub | TabItem::ShowInFileManager));
    let rows: Vec<FlatRow> = target
        .rows
        .iter()
        .map(|row| FlatRow {
            label: row
                .name
                .clone()
                .map_or_else(|| row.item.label(target.origin).into(), Into::into),
            key: row.item.key(target.origin),
            enabled: row.enabled,
            title: row.name.clone().unwrap_or_else(|| title(row)),
            divided: matches!(row.item, TabItem::Close(TabGroup::This) | TabItem::CopyPath)
                || Some(row.item) == first_outside,
            danger: row.ends_shells,
        })
        .collect();
    let focus_back = (target.origin == TabMenuOrigin::List).then_some(FILTER_ID);
    rsx! {
        div {
            class: if shown.leaving { "presence leaving" } else { "presence" },
            inert: shown.leaving.then_some(true),
            for key in [key] {
                FlatMenu {
                    key: "{key}",
                    x: target.x,
                    y: target.y,
                    fits_window: true,
                    rows: rows.clone(),
                    focus_back,
                    on_pick: {
                        let target = target.clone();
                        move |index: usize| {
                            if let Some(row) = target.rows.get(index) {
                                run(cockpit, &target, row.item);
                            }
                        }
                    },
                }
            }
        }
    }
}

/// What a row does or why it cannot run, where its label does not say it.
fn title(row: &TabRow) -> String {
    match row.item {
        TabItem::Close(_) if row.ends_shells => ENDS_SHELLS_TITLE.to_owned(),
        TabItem::ShowInPane if !row.enabled => {
            "The files pane shows the agent's folder and the files the agent read or changed"
                .to_owned()
        }
        _ => String::new(),
    }
}

fn run(cockpit: Cockpit, target: &TabTarget, item: TabItem) {
    let agent = target.agent;
    let path = &target.path;
    match item {
        TabItem::Pin | TabItem::Unpin => cockpit.update(|state| {
            tab_menu::close_menu(state);
            docks::toggle_pin(state, agent, &TabKey::File(path.clone()));
        }),
        TabItem::PopOut => cockpit.update(|state| {
            tab_menu::close_menu(state);
            actions::pop_out_file(state, agent, path);
        }),
        TabItem::MoveToWindow { window, .. } => cockpit.update(|state| {
            tab_menu::close_menu(state);
            actions::move_file_to_window(state, agent, path, Some(window));
        }),
        TabItem::MoveToMain => cockpit.update(|state| {
            tab_menu::close_menu(state);
            actions::move_file_to_main(state, agent, path);
        }),
        TabItem::Close(group) => cockpit.change_with_drafts(|state, drafts| {
            tab_menu::close(state, drafts, agent, path, group, target.origin)
        }),
        TabItem::CopyPath => {
            bridge::copy_to_clipboard(target.full.clone());
            cockpit.update(tab_menu::close_menu);
        }
        TabItem::CopyRelativePath => {
            if let Some(relative) = &target.relative {
                bridge::copy_to_clipboard(relative.clone());
            }
            cockpit.update(tab_menu::close_menu);
        }
        TabItem::Mention => {
            cockpit.update_with_drafts(|state, drafts| {
                tab_menu::close_menu(state);
                file_tree::mention(state, drafts, agent, &target.absolute);
            });
            bridge::focus_field_at_end(COMPOSER_ID);
        }
        TabItem::ShowInPane => cockpit.update(|state| {
            tab_menu::close_menu(state);
            state.ui.popover = None;
            file_tree::show_in_pane(state, agent, path);
        }),
        TabItem::ShowHistory => {
            let (x, y) = (target.x, target.y);
            cockpit.update(|state| {
                tab_menu::close_menu(state);
                state.ui.popover = None;
                actions::show_file(state, agent, path.clone());
                git::toggle_history(state, agent, x, y);
            });
        }
        TabItem::OpenOnGitHub => {
            if let Some(page) = target.github.clone() {
                cockpit.open_in_browser(page);
            }
            cockpit.update(tab_menu::close_menu);
        }
        TabItem::ShowInFileManager => {
            files_pane::show_in_file_manager(cockpit, target.absolute.clone());
            cockpit.update(tab_menu::close_menu);
        }
    }
}
