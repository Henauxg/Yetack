//! The windows popped out of the main window. Each shows a dock of tabs from any agents, under a
//! strip that names the agent whose tab shows. The main window opens a window for each pop-out
//! the state holds, and closes it once the state drops it. A window the user closes puts its tabs
//! back, and the main window takes its pop-outs with it as it closes.
//!
//! A pop-out's page is a VirtualDom of its own, which shares the app's signals: a change made in
//! one window shows in every window.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use cockpit_app::machine::MachineId;
use cockpit_app::state::docks::{self, Dock, PopoutId};
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::{actions, file_reread, find};
use cockpit_app::{format, path_style};
use cockpit_protocol::AgentId;
use dioxus::desktop::DesktopContext;
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::{Clock, Cockpit};
use crate::ui::file_git::FileHistory;
use crate::ui::file_view::{DockTabRow, FileShown, close_by_key, focus_files};
use crate::ui::find::use_window_find;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::tab_drag::use_tab_drag;
use crate::ui::tab_drag_relay::TabDragRelay;
use crate::ui::tab_menu::TabMenu;
use crate::ui::tooltip::use_tooltips;
use crate::ui::zoom::KeptZooms;

/// The main window, which a pop-out's strip brings to the front.
#[derive(Clone)]
struct MainWindow(DesktopContext);

/// Brings `window` to the front. A minimized window takes no focus, so it is restored first.
fn bring_to_front(window: &DesktopContext) {
    if window.window.is_minimized() {
        window.window.set_minimized(false);
    }
    window.window.set_focus();
}

/// Says when the window comes back in front, as the main window's page script does.
const FOCUS_SCRIPT: &str = r#"
window.addEventListener("focus", () => dioxus.send(true));
await new Promise(() => {});
"#;

/// The open pop-out windows. A window being created has no context yet.
#[derive(Clone, Default)]
pub struct PopoutWindows {
    open: Rc<RefCell<BTreeMap<PopoutId, Option<DesktopContext>>>>,
    /// The main window closes: the pop-outs go with it, and leave the state alone.
    ending: Rc<Cell<bool>>,
}

impl PopoutWindows {
    /// Brings the window of `id` to the front.
    pub fn focus(&self, id: PopoutId) {
        if let Some(Some(window)) = self.open.borrow().get(&id) {
            bring_to_front(window);
        }
    }

    fn close_all(&self) {
        self.ending.set(true);
        for window in self.open.borrow_mut().values().flatten() {
            window.close();
        }
    }
}

/// Opens a window for each pop-out the state holds, closes the windows of the pop-outs it drops,
/// and closes them all when the main window closes. Run it in the main window.
pub fn use_popout_windows(cockpit: Cockpit) {
    let windows = use_context_provider(PopoutWindows::default);
    let clock: Clock = use_context();
    let zooms: KeptZooms = use_context();
    let relay: TabDragRelay = use_context();
    let main = use_hook(|| MainWindow(dioxus::desktop::window()));
    let ids = use_memo(move || {
        cockpit
            .state
            .read()
            .ui
            .popouts
            .keys()
            .copied()
            .collect::<BTreeSet<PopoutId>>()
    });
    let follow = windows.clone();
    use_effect(move || {
        let ids = ids();
        let mut open = follow.open.borrow_mut();
        open.retain(|id, window| {
            let kept = ids.contains(id);
            if let (false, Some(window)) = (kept, window) {
                window.close();
            }
            kept
        });
        for id in ids {
            if open.contains_key(&id) {
                continue;
            }
            open.insert(id, None);
            let dom = VirtualDom::new_with_props(PopoutPage, PopoutPageProps { id })
                .with_root_context(cockpit)
                .with_root_context(clock)
                .with_root_context(zooms)
                .with_root_context(relay.clone())
                .with_root_context(main.clone())
                .with_root_context(follow.clone());
            let title = window_title(cockpit, id);
            let spot = cockpit
                .state
                .peek()
                .ui
                .popouts
                .get(&id)
                .and_then(|popout| popout.opens_at);
            let config = crate::popout_config(&title, spot);
            let pending = dioxus::desktop::window().new_window(dom, config);
            let created = follow.clone();
            spawn(async move {
                let window = pending.await;
                match created.open.borrow_mut().get_mut(&id) {
                    Some(slot) => *slot = Some(window),
                    // The pop-out went while its window was being created.
                    None => window.close(),
                }
            });
        }
    });
    // A file opened from the main window in a pop-out's tab brings the pop-out forward.
    let raise = use_memo(move || cockpit.state.read().ui.raise);
    let raising = windows.clone();
    use_effect(move || {
        if let Some(raise) = raise() {
            raising.focus(raise.window);
        }
    });
    use_drop(move || windows.close_all());
}

/// The window's title: the title of the agent whose tab shows.
fn window_title(cockpit: Cockpit, id: PopoutId) -> String {
    let state = cockpit.state.peek();
    state
        .ui
        .popouts
        .get(&id)
        .and_then(|popout| state.agents.get(&popout.shown))
        .map_or_else(String::new, |entry| entry.summary.title.clone())
}

/// A pop-out window's page: the agent's strip, the window's tabs and the file it shows.
#[component]
fn PopoutPage(id: PopoutId) -> Element {
    let cockpit: Cockpit = use_context();
    let windows: PopoutWindows = use_context();
    use_tooltips();
    let leaving = windows.clone();
    // The user closed the window: its tabs go back to the main window.
    use_drop(move || {
        if !leaving.ending.get() {
            cockpit.update(|state| actions::close_popout(state, id));
        }
    });
    // A window made as the main window closed has no state left to read.
    let ending = windows.ending.get();
    let title = if ending {
        String::new()
    } else {
        window_title(cockpit, id)
    };
    use_effect(use_reactive((&title,), |(title,)| {
        dioxus::desktop::window().set_title(&title);
    }));
    if ending {
        dioxus::desktop::window().close();
        return rsx! {};
    }
    let shown = cockpit
        .state
        .read()
        .ui
        .popouts
        .get(&id)
        .map(|popout| (popout.shown, popout.agents.clone()));
    let Some((agent, agents)) = shown else {
        return rsx! {};
    };
    rsx! {
        PopoutBody { id, agent, agents }
    }
}

/// The page of a window that holds the tabs of `agents` and shows a tab of `agent`, with the file's
/// find of its own. Back in front, the window reads its file again. In the main window, the page
/// script closes a menu on Esc. Here, the page does.
#[component]
fn PopoutBody(id: PopoutId, agent: AgentId, agents: Vec<AgentId>) -> Element {
    let cockpit: Cockpit = use_context();
    let windows: PopoutWindows = use_context();
    use_window_find(cockpit, id);
    use_tab_drag(cockpit, Some(id));
    bridge::use_menu_fit();
    use_hook(|| {
        let mut script = document::eval(FOCUS_SCRIPT);
        spawn(async move {
            while script.recv::<bool>().await.is_ok() {
                // The state goes with the main window.
                if !windows.ending.get() {
                    cockpit.update(|state| file_reread::popout_focused(state, id));
                }
            }
        });
    });
    let closes_on_click = cockpit.state.read().ui.popover_closes_on_click();
    rsx! {
        div {
            class: "popout",
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Escape && cockpit.state.peek().ui.popover.is_some() {
                    cockpit.update(|state| state.ui.close_popover());
                }
            },
            AgentStrip { agent }
            WindowDock { id, agent, agents }
            if closes_on_click {
                div {
                    class: "popover-backdrop",
                    onclick: move |_| cockpit.update(|state| state.ui.close_popover()),
                    oncontextmenu: move |event: MouseEvent| {
                        event.prevent_default();
                        cockpit.update(|state| state.ui.close_popover());
                    },
                }
            }
            TabMenu { window: Some(id) }
            FileHistory { window: Some(id) }
        }
    }
}

/// Above the tabs: the agent, its machine and its folder, and a way back to the main window.
#[component]
fn AgentStrip(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let MainWindow(main) = use_context();
    let state = cockpit.state.read();
    let Some(entry) = state.agents.get(&agent) else {
        return rsx! {};
    };
    let status = format::agent_status_class(&entry.summary);
    let title = entry.summary.title.clone();
    let machine = MachineName::of(&state, MachineId::of(agent)).name;
    let folder = path_style::shown(&entry.summary.folder);
    drop(state);
    rsx! {
        div { class: "popout-strip {status}",
            span { class: "status-dot", aria_hidden: true }
            span { class: "popout-agent", title: "{title}", "{title}" }
            span { class: "popout-where mono", title: "{folder}",
                if !machine.is_empty() {
                    "{machine} · "
                }
                "{folder}"
            }
            span { class: "spacer" }
            button {
                class: "popout-show",
                title: "Show this agent in the main window",
                onclick: move |_| {
                    cockpit.update(|state| actions::select_agent(state, agent));
                    bring_to_front(&main);
                },
                "Show in the main window"
            }
        }
    }
}

/// The window's dock: each agent's tabs after the agent's chip, and the file it shows of `agent`.
/// Ctrl+W closes the shown tab.
#[component]
fn WindowDock(id: PopoutId, agent: AgentId, agents: Vec<AgentId>) -> Element {
    let cockpit: Cockpit = use_context();
    let dock = Dock::Window(id);
    let state = cockpit.state.read();
    let active = state.ui.active_files_dock(agent) == dock;
    let shown = state
        .ui
        .file_view_in(agent, dock)
        .map(|view| view.path.clone());
    drop(state);
    rsx! {
        section {
            class: "file-view",
            aria_label: "File view",
            "data-file-view": "",
            "data-active": active.then_some(""),
            // Focusable, so that a click in the view lets Ctrl+W close its tab.
            tabindex: -1,
            onpointerdown: move |_| focus_files(cockpit, agent, dock, active),
            onkeydown: move |event: KeyboardEvent| {
                let command = event.modifiers().ctrl() || event.modifiers().meta();
                if command && event.key() == Key::Character("f".to_owned()) {
                    event.prevent_default();
                    cockpit.update(|state| find::open_in_dock(state, agent, dock));
                    return;
                }
                close_by_key(cockpit, agent, shown.clone(), &event);
            },
            div { class: "file-tabs",
                div {
                    class: "window-tabs scroll-x",
                    // A press on a tab sets the dock of that tab's agent, not of the shown one.
                    onpointerdown: move |event| event.stop_propagation(),
                    for group in agents {
                        div { key: "{group.get()}", class: "tab-group",
                            AgentChip { agent: group }
                            DockTabRow { agent: group, dock }
                        }
                    }
                }
                button {
                    class: "icon-button",
                    aria_label: "Close the window",
                    title: "Close the window: its tabs go back to the main window",
                    onclick: move |_| cockpit.update(|state| actions::close_popout(state, id)),
                    Icon { kind: IconKind::Close, size: 16 }
                }
            }
            FileShown { agent, dock }
        }
    }
}

/// Before an agent's tabs in a window: its status and its name. A click shows the agent in the
/// main window.
#[component]
fn AgentChip(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let MainWindow(main) = use_context();
    let state = cockpit.state.read();
    let Some(entry) = state.agents.get(&agent) else {
        return rsx! {};
    };
    let status = format::agent_status_class(&entry.summary);
    let title = entry.summary.title.clone();
    drop(state);
    rsx! {
        button {
            class: "agent-chip {status}",
            title: "{title}: show it in the main window",
            onclick: move |_| {
                cockpit.update(|state| actions::select_agent(state, agent));
                bring_to_front(&main);
            },
            span { class: "status-dot", aria_hidden: true }
            span { class: "agent-chip-name", "{title}" }
        }
    }
}

/// In a dock of the main window, the tabs that left it for windows of their own: a click brings
/// the last window to the front.
#[component]
pub fn AwayChip(agent: AgentId, dock: Dock) -> Element {
    let cockpit: Cockpit = use_context();
    let windows: PopoutWindows = use_context();
    let away = docks::away_tabs(&cockpit.state.read(), agent, dock);
    let tabs: usize = away.iter().map(|(_, tabs)| tabs).sum();
    let Some(&(last, _)) = away.last() else {
        return rsx! {};
    };
    let label = match away.len() {
        1 => format!("{tabs} in a window"),
        count => format!("{tabs} in {count} windows"),
    };
    rsx! {
        button {
            class: "away-chip",
            title: "Tabs in windows of their own: a click shows the last one",
            onclick: move |_| windows.focus(last),
            Icon { kind: IconKind::External, size: 12 }
            "{label}"
        }
    }
}
