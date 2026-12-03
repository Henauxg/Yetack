//! The shells a new terminal can run: the button beside the tab bar's "+", and the menu it opens
//! under or above itself. With one machine, the menu lists the shells of the agent's machine. With
//! more, it has a column of machines, with a field that finds one by its name, beside the chosen
//! machine's folder and shells.

use std::rc::Rc;

use cockpit_app::machine::MachineId;
use cockpit_app::path_style;
use cockpit_app::state::docks::Dock;
use cockpit_app::state::machine_terminals::{self, StartFolder};
use cockpit_app::state::menu_keys::MenuKey;
use cockpit_app::state::terminals::{self, MenuFolder, MenuMachine, ShellsNote};
use cockpit_app::state::{MenuSide, terminal_folder};
use cockpit_protocol::{AgentId, ShellChoice};
use dioxus::prelude::*;

use crate::bridge::{self, HIGHLIGHTED_CLASS};
use crate::connection::Cockpit;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::menu::KeyedMenu;
use crate::ui::presence::{use_agent_presence, use_presence};

const WINDOW_HEIGHT_SCRIPT: &str = "return window.innerHeight;";

/// The field that finds a machine in the menu with a column of machines.
const MACHINE_FIND_ID: &str = "machine-find";

/// The button beside the "+", which opens the menu under or above itself, while the agent's daemon
/// `offers` a choice of shell, or the app reaches other machines. A switch shows the other agent's
/// at once, and only the agent whose shells go sees it leave.
#[component]
pub fn ShellButton(
    agent: AgentId,
    dock: Dock,
    offers: bool,
    open: bool,
    disabled: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let mut mounted = use_signal(|| None::<Rc<MountedData>>);
    let Some(shown) = use_agent_presence(Some(agent), offers.then_some(agent)) else {
        return rsx! {};
    };
    let base = if open {
        "terminal-shells open"
    } else {
        "terminal-shells"
    };
    rsx! {
        button {
            key: "{shown.opening}",
            class: shown.class(base),
            inert: shown.leaving.then_some(true),
            aria_label: "New terminal with another shell or on another machine",
            aria_haspopup: "menu",
            aria_expanded: open,
            title: "New terminal with another shell or on another machine",
            disabled,
            onmounted: move |event| mounted.set(Some(event.data())),
            // A click from the keyboard has no pointer position: the menu goes by the button.
            onclick: move |event: MouseEvent| async move {
                let pointer = event.client_coordinates();
                let (mut left, mut top, mut bottom) = (pointer.x, pointer.y, pointer.y);
                let button = mounted.cloned();
                if let Some(button) = button
                    && let Ok(rect) = button.get_client_rect().await
                {
                    (left, top, bottom) = (rect.min_x(), rect.min_y(), rect.max_y());
                }
                // A window whose height cannot be read takes the menu under the button.
                let window = document::eval(WINDOW_HEIGHT_SCRIPT).join::<f64>().await;
                let window = window.map_or(i32::MAX, pixels);
                let (x, top, bottom) = (pixels(left), pixels(top), pixels(bottom));
                cockpit.update(|state| {
                    let side = terminals::shell_menu_side(state, agent, top, bottom, window);
                    let y = match side {
                        MenuSide::Below => bottom,
                        MenuSide::Above => top,
                    };
                    terminals::toggle_shell_menu(state, agent, dock, x, y, side);
                });
            },
            Icon { kind: IconKind::ChevronDown, size: 12 }
        }
    }
}

/// Whole pixels, which are enough to place a menu.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a window's pixels fit in i32"
)]
fn pixels(value: f64) -> i32 {
    value.round() as i32
}

#[component]
pub fn ShellMenu() -> Element {
    let cockpit: Cockpit = use_context();
    let open = terminals::shell_menu(&cockpit.state.read());
    let Some(shown) = use_presence(open) else {
        return rsx! {};
    };
    // A menu opened again starts with nothing highlighted.
    let key = format!("{}-{}", shown.opening, shown.value.agent.get());
    rsx! {
        div {
            class: if shown.leaving { "presence leaving" } else { "presence" },
            inert: shown.leaving.then_some(true),
            for key in [key] {
                if shown.value.machines.is_empty() {
                    ShellList { key: "{key}", menu: shown.value.clone() }
                } else {
                    MachineShellMenu { key: "{key}", menu: shown.value.clone() }
                }
            }
        }
    }
}

#[component]
fn ShellList(menu: terminals::ShellMenu) -> Element {
    let cockpit: Cockpit = use_context();
    let mut highlighted = use_signal(|| None::<usize>);
    let terminals::ShellMenu {
        agent,
        dock,
        x,
        y,
        side,
        shells,
        machines: _,
    } = menu;
    let count = shells.len();
    let pick = {
        let shells = shells.clone();
        move |index: usize| {
            if let Some(shell) = shells.get(index) {
                let program = shell.program.clone();
                bridge::give_focus_back(None);
                let machine = MachineId::of(agent);
                cockpit.change(|state| terminals::pick_shell(state, agent, machine, program, dock));
            }
        }
    };
    let now = highlighted();
    rsx! {
        KeyedMenu {
            x,
            y,
            focus_back: None,
            class: match side {
                MenuSide::Below => "shell-menu",
                MenuSide::Above => "shell-menu above",
            },
            on_key: {
                let pick = pick.clone();
                move |key: MenuKey| {
                    let now = *highlighted.peek();
                    match key {
                        MenuKey::Down if count > 0 => {
                            highlighted.set(Some(now.map_or(0, |at| (at + 1).min(count - 1))));
                        }
                        MenuKey::Up if count > 0 => {
                            highlighted.set(Some(now.map_or(0, |at| at.saturating_sub(1))));
                        }
                        MenuKey::Enter => {
                            if let Some(at) = now {
                                pick(at);
                            }
                        }
                        _ => {}
                    }
                }
            },
            div { class: "shell-menu-head", "New terminal with" }
            for (index, shell) in shells.into_iter().enumerate() {
                {
                    let pick = pick.clone();
                    let label = terminals::program_label(&shell.program);
                    let path = shell.program.display().to_string();
                    rsx! {
                        button {
                            key: "{path}",
                            class: if now == Some(index) { format!("menu-item {HIGHLIGHTED_CLASS}") } else { "menu-item".to_owned() },
                            role: "menuitem",
                            tabindex: -1,
                            title: "{shell.name}: {path}",
                            onmouseenter: move |_| {
                                if *highlighted.peek() != Some(index) {
                                    highlighted.set(Some(index));
                                }
                            },
                            onclick: move |_| pick(index),
                            span { class: "menu-label", "{shell.name}" }
                            if shell.default {
                                span { class: "shell-default", "· default" }
                            }
                            span { class: "shell-program mono", "{label}" }
                        }
                    }
                }
            }
        }
    }
}

/// The menu with a column of machines. The focus stays in the field that finds a machine: typing
/// there chooses the first machine whose name holds the text, ↑ ↓ move through the chosen
/// machine's shells, and Enter opens the one lit.
#[component]
fn MachineShellMenu(menu: terminals::ShellMenu) -> Element {
    let cockpit: Cockpit = use_context();
    let mut find = use_signal(String::new);
    let mut chosen = use_signal(|| None::<MachineId>);
    let mut highlighted = use_signal(|| None::<usize>);
    let terminals::ShellMenu {
        agent,
        dock,
        x,
        y,
        side,
        machines,
        ..
    } = menu;
    let query = find().to_lowercase();
    let found: Vec<MenuMachine> = machines
        .iter()
        .filter(|machine| query.is_empty() || machine.name.name.to_lowercase().contains(&query))
        .cloned()
        .collect();
    // The chosen machine follows the field: one it no longer finds gives way to the first found.
    let current = chosen()
        .filter(|picked| found.iter().any(|machine| machine.machine == *picked))
        .or_else(|| found.first().map(|machine| machine.machine));
    let current = current.and_then(|picked| {
        machines
            .iter()
            .find(|machine| machine.machine == picked)
            .cloned()
    });
    let shells: Vec<ShellChoice> = current
        .as_ref()
        .filter(|machine| machine.answers)
        .map(|machine| machine.shells.clone())
        .unwrap_or_default();
    let count = shells.len();
    // The keys start on the default shell, the one the "+" opens.
    let default = shells.iter().position(|shell| shell.default);
    let pick = {
        let shells = shells.clone();
        let machine = current.as_ref().map(|machine| machine.machine);
        move |index: usize| {
            if let (Some(shell), Some(machine)) = (shells.get(index), machine) {
                let program = shell.program.clone();
                bridge::give_focus_back(None);
                cockpit.change(|state| terminals::pick_shell(state, agent, machine, program, dock));
            }
        }
    };
    let class = match side {
        MenuSide::Below => "popover menu row-menu compact-menu keyed-menu shell-menu machine-menu",
        MenuSide::Above => {
            "popover menu row-menu compact-menu keyed-menu shell-menu machine-menu above"
        }
    };
    let lit = highlighted().or(default);
    rsx! {
        div {
            class,
            role: "menu",
            tabindex: -1,
            "data-own-keys": true,
            style: "--menu-x: {x}px; --menu-y: {y}px",
            // The frame takes the focus first, so that the page keeps where it came from for Esc,
            // then gives it to the field.
            onmounted: move |event| async move {
                // The menu may have closed already: nothing to focus then.
                let _ = event.data().set_focus(true).await;
                bridge::focus_field_at_end(MACHINE_FIND_ID);
            },
            div { class: "machine-menu-side",
                input {
                    id: MACHINE_FIND_ID,
                    class: "machine-find",
                    r#type: "text",
                    placeholder: "Find a machine",
                    aria_label: "Find a machine",
                    spellcheck: false,
                    value: "{find}",
                    oninput: move |event: FormEvent| {
                        find.set(event.value());
                        chosen.set(None);
                        highlighted.set(None);
                    },
                    onkeydown: {
                        let pick = pick.clone();
                        move |event: KeyboardEvent| {
                            let now = (*highlighted.peek()).or(default);
                            match event.key() {
                                Key::ArrowDown if count > 0 => {
                                    event.prevent_default();
                                    highlighted.set(Some(now.map_or(0, |at| (at + 1).min(count - 1))));
                                }
                                Key::ArrowUp if count > 0 => {
                                    event.prevent_default();
                                    highlighted.set(Some(now.map_or(0, |at| at.saturating_sub(1))));
                                }
                                Key::Enter => {
                                    event.prevent_default();
                                    if let Some(at) = now.or((count > 0).then_some(0)) {
                                        pick(at);
                                    }
                                }
                                // The menu keeps the focus while it is open.
                                Key::Tab => event.prevent_default(),
                                Key::Escape => bridge::give_focus_back(None),
                                _ => {}
                            }
                        }
                    },
                }
                div { class: "machine-menu-list scroll", role: "listbox", aria_label: "Machines",
                    for machine in found {
                        MachineRow {
                            key: "{machine.machine.get()}",
                            chosen: current.as_ref().is_some_and(|current| current.machine == machine.machine),
                            on_choose: move |picked: MachineId| {
                                chosen.set(Some(picked));
                                highlighted.set(None);
                            },
                            machine,
                        }
                    }
                }
            }
            // Every machine's pane sits in the same cell, the chosen one alone in sight, so that the
            // menu keeps its height when another machine is chosen.
            div { class: "machine-menu-main",
                for machine in machines.clone() {
                    MachinePane {
                        key: "{machine.machine.get()}",
                        agent,
                        dock,
                        chosen: current.as_ref().is_some_and(|current| current.machine == machine.machine),
                        lit: lit.filter(|_| current.as_ref().is_some_and(|current| current.machine == machine.machine)),
                        on_light: move |index: usize| {
                            if *highlighted.peek() != Some(index) {
                                highlighted.set(Some(index));
                            }
                        },
                        machine,
                    }
                }
            }
        }
    }
}

/// The chosen machine's side of the menu: where its terminal starts, its shells, and its
/// terminals that no dock shows. `lit` is the shell the keys would open.
#[component]
fn MachinePane(
    agent: AgentId,
    dock: Dock,
    machine: MenuMachine,
    chosen: bool,
    lit: Option<usize>,
    on_light: EventHandler<usize>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let shells: Vec<ShellChoice> = if machine.answers {
        machine.shells.clone()
    } else {
        Vec::new()
    };
    let target = machine.machine;
    rsx! {
        div {
            class: if chosen { "machine-pane chosen" } else { "machine-pane" },
            aria_hidden: (!chosen).then_some(true),
            div { class: "shell-menu-head", "New terminal on {machine.name.name}" }
            FolderLine { agent, dock, machine: machine.clone() }
            div { class: "menu-divider" }
            match machine.note {
                Some(ShellsNote::NotConnected) => rsx! { div { class: "machine-menu-note", "Not connected" } },
                Some(ShellsNote::Finding) => rsx! { div { class: "machine-menu-note", "Finding its shells…" } },
                Some(ShellsNote::NoneFound) => rsx! { div { class: "machine-menu-note", "No shells found" } },
                None => rsx! {},
            }
            for (index, shell) in shells.into_iter().enumerate() {
                {
                    let label = terminals::program_label(&shell.program);
                    let path = shell.program.display().to_string();
                    let program = shell.program.clone();
                    rsx! {
                        button {
                            key: "{path}",
                            class: if lit == Some(index) { format!("menu-item {HIGHLIGHTED_CLASS}") } else { "menu-item".to_owned() },
                            role: "menuitem",
                            tabindex: -1,
                            title: "{shell.name}: {path}",
                            onmouseenter: move |_| on_light.call(index),
                            onclick: move |_| {
                                let program = program.clone();
                                bridge::give_focus_back(None);
                                cockpit.change(|state| terminals::pick_shell(state, agent, target, program, dock));
                            },
                            span { class: "menu-label", "{shell.name}" }
                            if shell.default {
                                span { class: "shell-default", "· default" }
                            }
                            span { class: "shell-program mono", "{label}" }
                        }
                    }
                }
            }
            if !machine.unplaced.is_empty() {
                div { class: "menu-divider" }
                div { class: "shell-menu-head", "Not in any dock" }
                for unplaced in machine.unplaced.clone() {
                    div { key: "{unplaced.terminal.get()}", class: "machine-menu-unplaced",
                        span { class: "machine-menu-unplaced-text",
                            span {
                                class: "menu-label",
                                title: "Terminal {MachineId::daemon_terminal(unplaced.terminal).get()} · {unplaced.title}",
                                "Terminal {MachineId::daemon_terminal(unplaced.terminal).get()} · {unplaced.title}"
                            }
                            span { class: "menu-sub", "In {path_style::shown(&unplaced.folder)}, opened from another computer" }
                        }
                        button {
                            class: "keep-button",
                            title: "End its shell",
                            // The find field keeps the focus, and with it the menu's keys.
                            onmousedown: move |event| event.prevent_default(),
                            onclick: move |_| {
                                let terminal = unplaced.terminal;
                                cockpit.change(|state| machine_terminals::close_unplaced(state, terminal));
                            },
                            "Close"
                        }
                    }
                }
            }
        }
    }
}

/// A machine in the menu's column: greyed while its daemon does not answer.
#[component]
fn MachineRow(machine: MenuMachine, chosen: bool, on_choose: EventHandler<MachineId>) -> Element {
    let icon = if machine.name.local {
        IconKind::Laptop
    } else {
        IconKind::Server
    };
    let class = match (chosen, machine.answers) {
        (true, _) => "machine-menu-row chosen",
        (false, true) => "machine-menu-row",
        (false, false) => "machine-menu-row down",
    };
    let picked = machine.machine;
    rsx! {
        button {
            class,
            role: "option",
            tabindex: -1,
            aria_selected: chosen,
            // The find field keeps the focus, and with it the menu's keys.
            onmousedown: move |event| event.prevent_default(),
            onclick: move |_| on_choose.call(picked),
            Icon { kind: icon, size: 12 }
            span { class: "machine-menu-name", title: "{machine.name.name}", "{machine.name.name}" }
            if machine.own {
                span { class: "machine-menu-tag", "this agent" }
            } else if !machine.answers {
                span { class: "machine-menu-tag", "offline" }
            }
        }
    }
}

/// Where a terminal of the chosen machine starts, and why there. "Change…" picks another folder of
/// another machine than the agent's.
#[component]
fn FolderLine(agent: AgentId, dock: Dock, machine: MenuMachine) -> Element {
    let cockpit: Cockpit = use_context();
    let (path, why) = match &machine.start {
        MenuFolder::Agent(folder) => (path_style::shown(folder), "this agent's folder".to_owned()),
        MenuFolder::Elsewhere(StartFolder::Project {
            folder,
            agent_title,
        }) => (
            path_style::shown(folder),
            format!("where “{agent_title}” runs"),
        ),
        MenuFolder::Elsewhere(StartFolder::Home(Some(home))) => {
            (path_style::shown(home), "the home folder".to_owned())
        }
        MenuFolder::Elsewhere(StartFolder::Home(None)) => {
            (String::new(), "the home folder".to_owned())
        }
    };
    let target = machine.machine;
    rsx! {
        div { class: "mm-folder",
            Icon { kind: IconKind::Folder, size: 12 }
            if !path.is_empty() {
                span { class: "mono mm-path", title: "{path}", "{path}" }
            }
            span { class: "mm-why", title: "{why}", "{why}" }
            if !machine.own && machine.answers {
                button {
                    class: "keep-button mm-change",
                    tabindex: -1,
                    title: "Open the terminal in another folder of {machine.name.name}",
                    onclick: move |_| {
                        bridge::give_focus_back(None);
                        cockpit.update_with_drafts(|state, drafts| {
                            terminal_folder::open(state, drafts, agent, target, dock);
                        });
                    },
                    "Change…"
                }
            }
        }
    }
}
