//! Dragging a tab along its row, to another dock, or to another window.
//!
//! Each window's page script follows the pointer: a lifted copy of the tab moves with it, and the
//! place it lands opens as a slot. While a tab is dragged, a closed dock shows an area to drop it
//! on, which opens the dock. Rust hears of a drag inside a window once, on release. A pinned tab
//! lands among the pinned tabs, and another tab after them. A tab lands in its own agent's group.
//! A press that moves less than `THRESHOLD_PX` stays a click, which shows the tab.
//!
//! Once the pointer leaves the window, [`TabDragRelay`] follows the drag across windows.

use cockpit_app::state::actions::{self, TabDrop};
use cockpit_app::state::docks::{Dock, PopoutId, TERMINAL_KEY_PREFIX, TabKey};
use cockpit_app::state::pages::{self, PAGE_PREFIX, PageKey};
use cockpit_app::state::terminals;

use crate::ui::pages::PAGES_ROW;
use cockpit_protocol::AgentId;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use strum::IntoStaticStr;

use crate::connection::Cockpit;
use crate::ui::tab_drag_relay::{Lifted, TabDragRelay};
use crate::ui::terminal_pane::TERMINAL_NAME_FIELD_ID;

/// The attribute a row of tabs carries, which names its dock.
pub const DOCK_ATTRIBUTE: &str = "data-dock";

/// The attribute a tab that can be dragged carries: its key, as [`TabKey::to_page`] writes it.
pub const TAB_ATTRIBUTE: &str = "data-tab";

/// On a pinned tab.
pub const PINNED_ATTRIBUTE: &str = "data-pinned";

/// On the area a closed dock shows while a tab is dragged. It carries the dock's attribute too.
pub const ZONE_ATTRIBUTE: &str = "data-dock-zone";

/// How far the pointer moves before a press becomes a drag.
const THRESHOLD_PX: u32 = 4;

/// Near a row's left or right edge, the row scrolls while a tab is dragged.
const EDGE_PX: u32 = 28;
const SCROLL_STEP_PX: u32 = 8;

/// How far above or below a row the pointer may be and still drop on it.
const ROW_REACH_PX: u32 = 24;

/// How long a slot takes to close, after which the page forgets it. Longer than the stylesheet's
/// `--motion-in`.
const SLOT_CLOSE_MS: u32 = 400;

/// Waits for its settings, then follows drags and the relay's messages. Field names are serde's
/// names for `Settings`, `FromPage` and `ToPage`, and the words of `Release`.
const SCRIPT: &str = include_str!("tab_drag.js");

#[derive(Debug, Serialize)]
struct Settings {
    dock_attribute: &'static str,
    /// On a row of tabs: the agent its tabs belong to.
    agent_attribute: &'static str,
    tab_attribute: &'static str,
    pinned_attribute: &'static str,
    zone_attribute: &'static str,
    /// On the drop area under the pointer.
    zone_target_class: &'static str,
    /// The tab's buttons and field, which a drag does not start from.
    button_selector: String,
    /// On the dragged tab, which stays in its place, dimmed.
    dragged_attribute: &'static str,
    /// On the lifted copy of the tab that follows the pointer.
    ghost_class: &'static str,
    /// On the shown tab, which its lifted copy drops.
    selected_class: &'static str,
    /// On the page's root while a tab is dragged.
    dragging_class: &'static str,
    /// On the element whose margin makes room for the slot.
    slot_attribute: &'static str,
    slot_class: &'static str,
    slot_group_class: &'static str,
    /// A pop-out's group of tabs: one agent's, after its chip, or the app pages'.
    group_selector: &'static str,
    /// The group of the app pages, which comes first: no other group opens before it.
    app_group_selector: &'static str,
    chip_class: &'static str,
    chip_name_class: &'static str,
    status_dot_class: &'static str,
    /// On the chip of a group the tab would open.
    arriving_class: &'static str,
    /// On the chip beside a tab dragged into a window without its agent.
    ghost_tag_class: &'static str,
    hint_class: &'static str,
    edge_class: &'static str,
    /// How a page tab's key starts.
    page_prefix: &'static str,
    /// How a terminal tab's key starts: such a tab never leaves its window.
    terminal_prefix: &'static str,
    /// The `data-agent` of the rows of the app pages' tabs.
    pages_row: &'static str,
    /// Whether the page is a pop-out window's, whose rows all carry `window_dock`.
    popout: bool,
    window_dock: &'static str,
    threshold_px: u32,
    edge_px: u32,
    scroll_step_px: u32,
    row_reach_px: u32,
    slot_close_ms: u32,
}

impl Settings {
    fn new(window: Option<PopoutId>) -> Self {
        Self {
            dock_attribute: DOCK_ATTRIBUTE,
            agent_attribute: "data-agent",
            tab_attribute: TAB_ATTRIBUTE,
            pinned_attribute: PINNED_ATTRIBUTE,
            zone_attribute: ZONE_ATTRIBUTE,
            zone_target_class: "drop-target",
            button_selector: format!(".file-tab-close, #{TERMINAL_NAME_FIELD_ID}"),
            dragged_attribute: "data-dragged",
            ghost_class: "tab-ghost",
            selected_class: "selected",
            dragging_class: "dragging-tab",
            slot_attribute: "data-slot",
            slot_class: "tab-slot",
            slot_group_class: "tab-slot-group",
            group_selector: ".tab-group",
            app_group_selector: ".app-group",
            chip_class: "agent-chip",
            chip_name_class: "agent-chip-name",
            status_dot_class: "status-dot",
            arriving_class: "arriving",
            ghost_tag_class: "tab-ghost-tag",
            hint_class: "tab-drag-hint",
            edge_class: "tab-drag-edge",
            page_prefix: PAGE_PREFIX,
            terminal_prefix: TERMINAL_KEY_PREFIX,
            pages_row: PAGES_ROW,
            popout: window.is_some(),
            window_dock: PageDock::Window.into(),
            threshold_px: THRESHOLD_PX,
            edge_px: EDGE_PX,
            scroll_step_px: SCROLL_STEP_PX,
            row_reach_px: ROW_REACH_PX,
            slot_close_ms: SLOT_CLOSE_MS,
        }
    }
}

/// A dock as a row of tabs names it on the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
enum PageDock {
    Bottom,
    Side,
    /// The dock of the pop-out window the page belongs to.
    Window,
}

/// Where a tab lands: in the row of `dock`, just before the tab `before`, or at the end when it
/// is `None`. A tab new to a pop-out window opens its agent's group before the group of
/// `group_before`, or last. With no dock, the tab goes back to the main window's dock it came
/// from. Tabs are named by their keys on the page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Landing {
    /// `None` for a tab of the app pages' row.
    agent: Option<AgentId>,
    tab: String,
    dock: Option<PageDock>,
    before: Option<String>,
    group_before: Option<AgentId>,
}

/// What a page's script says.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum FromPage {
    /// A tab was dropped in this window.
    Dropped(Landing),
    /// The dragged tab left the window.
    Out(Lifted),
    /// It moved outside the window.
    Moved,
    /// It came back in.
    In,
    /// It was released outside the window, where it would land in `local` if the pointer is
    /// still over the window.
    Released { local: Option<Landing> },
    /// The drag ended outside the window without a release.
    Ended,
}

/// Runs the drag's script for the window's life, in the main window with `None`. It finds the
/// tabs by their attribute, so it keeps working as tabs come and go.
pub fn use_tab_drag(cockpit: Cockpit, window: Option<PopoutId>) {
    let relay: TabDragRelay = use_context();
    let parting = relay.clone();
    use_hook(move || {
        let mut script = document::eval(SCRIPT);
        if let Err(error) = script.send(Settings::new(window)) {
            tracing::warn!("cannot start the tabs' drag script: {error}");
        }
        relay.join(window, script, dioxus::desktop::window());
        spawn(async move {
            loop {
                match script.recv::<FromPage>().await {
                    Ok(message) => heard(cockpit, &relay, window, message),
                    Err(error) => {
                        tracing::warn!("the tabs' drag script stopped: {error}");
                        return;
                    }
                }
            }
        });
    });
    use_drop(move || parting.part(window));
}

fn heard(cockpit: Cockpit, relay: &TabDragRelay, window: Option<PopoutId>, message: FromPage) {
    match message {
        FromPage::Dropped(landing) => drop_tab(cockpit, window, &landing),
        FromPage::Out(lifted) => relay.lift(cockpit, window, lifted),
        FromPage::Moved => relay.follow(cockpit),
        FromPage::In | FromPage::Ended => relay.settle(),
        FromPage::Released { local } => relay.release(cockpit, local.as_ref()),
    }
}

/// Puts the tab where `landing` says, on the page of `window`, or of the main window with `None`.
pub fn drop_tab(cockpit: Cockpit, window: Option<PopoutId>, landing: &Landing) {
    let dock = match (landing.dock, window) {
        (None, _) => None,
        (Some(PageDock::Bottom), None) => Some(Dock::Bottom),
        (Some(PageDock::Side), None) => Some(Dock::Side),
        (Some(PageDock::Window), Some(id)) => Some(Dock::Window(id)),
        // No such row on that page.
        (Some(PageDock::Bottom | PageDock::Side), Some(_)) | (Some(PageDock::Window), None) => {
            return;
        }
    };
    if let Some(page) = PageKey::from_page(&landing.tab) {
        let before = landing.before.as_deref().and_then(PageKey::from_page);
        let drop = match dock {
            Some(dock) => TabDrop::Dock {
                dock,
                before: None,
                group_before: landing.group_before,
            },
            None => TabDrop::Home,
        };
        cockpit.update(|state| pages::drop_page(state, page, drop, before));
        return;
    }
    let (Some(tab), Some(agent)) = (TabKey::from_page(&landing.tab), landing.agent) else {
        return;
    };
    let before = landing.before.as_deref().and_then(TabKey::from_page);
    cockpit.update(|state| match &tab {
        // A terminal moves between the main window's docks only, of the agent it shows.
        TabKey::Terminal(terminal) => {
            if let Some(dock @ (Dock::Side | Dock::Bottom)) = dock
                && state.ui.selected == Some(agent)
            {
                terminals::move_terminal(state, agent, *terminal, dock, before.as_ref());
            }
        }
        TabKey::File(path) => {
            let drop = match dock {
                Some(dock) => TabDrop::Dock {
                    dock,
                    before,
                    group_before: landing.group_before,
                },
                None => TabDrop::Home,
            };
            actions::drop_file(state, agent, path, drop);
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The script reads and writes these fields by name: a rename in Rust would make it read
    /// `undefined`, with no error.
    #[test]
    fn the_fields_the_script_reads_and_writes_are_pinned() {
        assert_eq!(
            serde_json::to_value(Settings::new(Some(PopoutId::new(2)))).unwrap(),
            json!({
                "dock_attribute": "data-dock",
                "agent_attribute": "data-agent",
                "tab_attribute": "data-tab",
                "pinned_attribute": "data-pinned",
                "zone_attribute": "data-dock-zone",
                "zone_target_class": "drop-target",
                "button_selector": ".file-tab-close, #terminal-name-field",
                "dragged_attribute": "data-dragged",
                "ghost_class": "tab-ghost",
                "selected_class": "selected",
                "dragging_class": "dragging-tab",
                "slot_attribute": "data-slot",
                "slot_class": "tab-slot",
                "slot_group_class": "tab-slot-group",
                "group_selector": ".tab-group",
                "app_group_selector": ".app-group",
                "chip_class": "agent-chip",
                "chip_name_class": "agent-chip-name",
                "status_dot_class": "status-dot",
                "arriving_class": "arriving",
                "ghost_tag_class": "tab-ghost-tag",
                "hint_class": "tab-drag-hint",
                "edge_class": "tab-drag-edge",
                "page_prefix": "page:",
                "terminal_prefix": "terminal:",
                "pages_row": "pages",
                "popout": true,
                "window_dock": "window",
                "threshold_px": 4,
                "edge_px": 28,
                "scroll_step_px": 8,
                "row_reach_px": 24,
                "slot_close_ms": 400,
            })
        );
        let dropped: FromPage = serde_json::from_str(
            r#"{"kind":"dropped","agent":3,"tab":"file:a.rs","dock":"window","before":null,"group_before":4}"#,
        )
        .unwrap();
        let released: FromPage =
            serde_json::from_str(r#"{"kind":"released","local":null}"#).unwrap();
        let out: FromPage = serde_json::from_str(
            r#"{"kind":"out","agent":3,"tab":"file:a.rs","pinned":true,"ghost":"<div></div>","grab_x":1.5,"grab_y":2}"#,
        )
        .unwrap();
        assert_eq!(
            dropped,
            FromPage::Dropped(Landing {
                agent: Some(AgentId::new(3)),
                tab: "file:a.rs".to_owned(),
                dock: Some(PageDock::Window),
                before: None,
                group_before: Some(AgentId::new(4)),
            })
        );
        assert_eq!(released, FromPage::Released { local: None });
        assert!(matches!(out, FromPage::Out(_)));
        for kind in ["moved", "in", "ended"] {
            let message = format!(r#"{{"kind":"{kind}"}}"#);
            assert!(serde_json::from_str::<FromPage>(&message).is_ok(), "{kind}");
        }
    }

    /// The dock words of the rows, as `Dock` writes them, read back.
    #[test]
    fn the_page_reads_the_docks_as_the_rows_name_them() {
        for (dock, page) in [
            (Dock::Bottom, PageDock::Bottom),
            (Dock::Side, PageDock::Side),
            (Dock::Window(PopoutId::new(1)), PageDock::Window),
        ] {
            let word: &str = dock.into();
            assert_eq!(
                serde_json::from_value::<PageDock>(json!(word)).unwrap(),
                page
            );
        }
    }
}
