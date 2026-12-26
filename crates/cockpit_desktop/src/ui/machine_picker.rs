//! The machine dropdown of the new agent, Profiles, "Copy profiles", "Move to…" and task pages: a
//! button with the picked machine, and a list with a filter field and a heading per group.

use std::rc::Rc;

use cockpit_app::machine::MachineId;
use cockpit_app::state::actions::Direction;
use cockpit_app::state::machine_picker::{self, MachineOption, RowEnter};
use cockpit_app::state::machines::MachineChange;
use dioxus::prelude::*;

use crate::bridge::{self, HIGHLIGHTED_CLASS, HighlightedList};
use crate::connection::Cockpit;
use crate::ui::dialogs::{PointerMoves, use_pointer_moves};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machines::machine_icon;
use crate::ui::presence::Presence;

/// The field that finds a machine has its picker's id with this after it: a page in each dock may
/// have its dropdown open.
const FIND_SUFFIX: &str = "find";
/// The space between a picker and its dropdown.
const MENU_GAP: f64 = 6.0;

/// Where a dropdown opens, in the window's pixels: a page's body that scrolls would clip it
/// otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MenuSpot {
    pub x: f64,
    pub y: f64,
}

/// Measures where the dropdown of `picker` opens, then opens it with `open`. A closed page has
/// no picker to measure, and nothing opens.
pub fn open_under(
    picker: Option<Rc<MountedData>>,
    mut spot: Signal<MenuSpot>,
    open: impl FnOnce() + 'static,
) {
    let Some(picker) = picker else {
        return;
    };
    spawn(async move {
        let Ok(rect) = picker.get_client_rect().await else {
            return;
        };
        spot.set(MenuSpot {
            x: rect.min_x().round(),
            y: (rect.max_y() + MENU_GAP).round(),
        });
        open();
    });
}

/// A page's machine picker. The page keeps whether the list is open, closes it on a click
/// beside it and on Esc, and decides what a pick does.
#[component]
pub fn MachinePicker(
    /// The button's id, which takes the focus back when the list closes.
    #[props(into)]
    id: String,
    options: Vec<MachineOption>,
    picked: Option<MachineId>,
    open: bool,
    #[props(default)] disabled: bool,
    /// The field that takes the focus once a pick closes the list, in place of the button.
    #[props(default)]
    focus_after_pick: Option<String>,
    on_toggle: EventHandler<()>,
    on_pick: EventHandler<MachineId>,
) -> Element {
    let mut button = use_signal(|| None::<Rc<MountedData>>);
    let spot = use_signal(MenuSpot::default);
    // A second click while the button is measured would close the list as it opens.
    let mut opening = use_signal(|| false);
    let shown = options
        .iter()
        .find(|option| Some(option.machine) == picked)
        .map(|option| option.name.clone());
    let back = id.clone();
    let pick = move |machine: MachineId| {
        on_pick.call(machine);
        match &focus_after_pick {
            Some(field) => bridge::focus_field_at_end(field),
            None => bridge::focus_field(&back),
        }
    };
    rsx! {
        div { class: "menu-anchor",
            button {
                id: "{id}",
                class: if open { "menu-button machine-picker open" } else { "menu-button machine-picker" },
                aria_haspopup: "listbox",
                aria_expanded: open,
                aria_label: "Machine",
                title: shown.as_ref().map(|name| format!("Machine: {}", name.name)),
                disabled,
                onmounted: move |event| button.set(Some(event.data())),
                onclick: move |event| {
                    event.stop_propagation();
                    if open {
                        on_toggle.call(());
                    } else if !opening() {
                        opening.set(true);
                        open_under(button(), spot, move || {
                            opening.set(false);
                            on_toggle.call(());
                        });
                    }
                },
                match &shown {
                    Some(name) => rsx! {
                        Icon { kind: machine_icon(name.local), size: 13 }
                        span { class: "name-badge-text", "{name.name}" }
                    },
                    None => rsx! {
                        span { class: "name-badge-text", "{machine_picker::NO_PICK}" }
                    },
                }
                Icon { kind: IconKind::ChevronDown, size: 12 }
            }
            Presence { open,
                MachineList {
                    options: options.clone(),
                    picked,
                    spot: spot(),
                    back: id.clone(),
                    on_pick: pick,
                }
            }
        }
    }
}

#[component]
fn MachineList(
    options: Vec<MachineOption>,
    picked: Option<MachineId>,
    spot: MenuSpot,
    /// The button, which takes the focus back on Esc.
    back: String,
    on_pick: EventHandler<MachineId>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let mut find = use_signal(String::new);
    let mut lit = use_signal(|| None::<MachineId>);
    let pointer = use_pointer_moves();
    let groups = machine_picker::groups(&options, &find());
    let pickable = machine_picker::pickable(&groups);
    let keyed = machine_picker::keyed(&groups);
    // The first match is lit, and the machine picked while nothing is typed.
    let current = lit()
        .filter(|machine| keyed.contains(machine))
        .or_else(|| picked.filter(|machine| pickable.contains(machine) && find().trim().is_empty()))
        .or_else(|| pickable.first().copied())
        .or_else(|| keyed.first().copied());
    let entered = current.and_then(|machine| machine_picker::enter(&groups, machine));
    let mut step = move |direction: Direction| {
        let at = current.and_then(|machine| keyed.iter().position(|other| *other == machine));
        let next = match (at, direction) {
            (Some(at), Direction::Down) => at.saturating_add(1),
            (Some(at), Direction::Up) => at.saturating_sub(1),
            (None, _) => 0,
        };
        if let Some(machine) = keyed.get(next.min(keyed.len().saturating_sub(1))) {
            lit.set(Some(*machine));
            bridge::scroll_to_highlighted(HighlightedList::DialogOrPage);
        }
    };
    let empty = groups.is_empty();
    let find_id = format!("{back}-{FIND_SUFFIX}");
    let focus_find = find_id.clone();
    rsx! {
        div {
            class: "popover menu picker-menu machine-dropdown",
            style: "--menu-x: {spot.x}px; --menu-y: {spot.y}px",
            onclick: move |event| event.stop_propagation(),
            input {
                id: "{find_id}",
                class: "machine-find",
                r#type: "text",
                placeholder: "Find a machine",
                aria_label: "Find a machine",
                spellcheck: false,
                // It follows the keyboard alone: a render that lags behind would put an older text
                // back.
                initial_value: "",
                onmounted: move |_| bridge::focus_field_at_end(&focus_find),
                oninput: move |event: FormEvent| {
                    find.set(event.value());
                    lit.set(None);
                },
                onkeydown: move |event: KeyboardEvent| {
                    if event.is_composing() {
                        return;
                    }
                    match event.key() {
                        Key::ArrowDown => {
                            event.prevent_default();
                            step(Direction::Down);
                        }
                        Key::ArrowUp => {
                            event.prevent_default();
                            step(Direction::Up);
                        }
                        Key::Enter => {
                            event.prevent_default();
                            event.stop_propagation();
                            match entered {
                                Some(RowEnter::Pick(machine)) => on_pick.call(machine),
                                // As a click on its Start: the list stays open.
                                Some(RowEnter::Start(machine)) => {
                                    cockpit.change_machines(MachineChange::StartSourceMachine(machine));
                                }
                                None => {}
                            }
                        }
                        Key::Tab => event.prevent_default(),
                        // The app's own Esc closes the list.
                        Key::Escape => bridge::focus_field(&back),
                        _ => {}
                    }
                },
            }
            div { class: "picker-rows scroll", role: "listbox", aria_label: "Machines",
                for (index, group) in groups.into_iter().enumerate() {
                    div { key: "{group.heading}", class: "machine-options", role: "group", aria_label: "{group.heading}",
                        if index > 0 {
                            div { class: "menu-divider" }
                        }
                        div { class: "menu-heading", "{group.heading}" }
                        for option in group.options {
                            {
                                let row = Row {
                                    lit: current == Some(option.machine),
                                    picked: picked == Some(option.machine),
                                    find: find_id.clone(),
                                    option,
                                };
                                machine_row(cockpit, row, pointer, lit, on_pick)
                            }
                        }
                    }
                }
                if empty {
                    span { class: "list-empty", "No machine holds \"{find}\"." }
                }
            }
        }
    }
}

/// A machine's row, as the list draws it.
struct Row {
    option: MachineOption,
    lit: bool,
    picked: bool,
    /// The list's find field, which takes the focus back after a Start.
    find: String,
}

/// A row, and a stopped machine's Start beside it, which leaves the list open.
fn machine_row(
    cockpit: Cockpit,
    row: Row,
    pointer: PointerMoves,
    mut lit: Signal<Option<MachineId>>,
    on_pick: EventHandler<MachineId>,
) -> Element {
    let Row {
        option,
        lit: highlighted,
        find,
        picked,
    } = row;
    let machine = option.machine;
    let blocked = option.blocked.is_some();
    // A greyed row the keys stop on, which Enter starts. The highlight goes on the whole row:
    // the greyed button would dim it.
    let startable = blocked && option.offers_start;
    let keyed = !blocked || startable;
    let value = option.blocked.or(option.note).unwrap_or_default();
    let row_class = if startable && highlighted {
        format!("machine-row {HIGHLIGHTED_CLASS}")
    } else {
        "machine-row".to_owned()
    };
    let class = match (highlighted && !startable, picked) {
        (true, true) => format!("menu-item picked {HIGHLIGHTED_CLASS}"),
        (true, false) => format!("menu-item {HIGHLIGHTED_CLASS}"),
        (false, true) => "menu-item picked".to_owned(),
        (false, false) => "menu-item".to_owned(),
    };
    rsx! {
        div {
            key: "{machine.get()}",
            class: row_class,
            title: "{option.name.name}",
            // On the row, since a disabled button gets no mouse event.
            onmousemove: move |event| {
                if keyed && pointer.moved(&event) && *lit.peek() != Some(machine) {
                    lit.set(Some(machine));
                }
            },
            button {
                class,
                role: "option",
                tabindex: -1,
                aria_selected: picked,
                disabled: blocked,
                onclick: move |_| on_pick.call(machine),
                Icon { kind: machine_icon(option.name.local), size: 13 }
                span { class: "menu-label", "{option.name.name}" }
                span { class: "menu-value", "{value}" }
                if picked {
                    span { class: "menu-check", Icon { kind: IconKind::Check, size: 13 } }
                }
            }
            if option.offers_start {
                button {
                    class: "link-button machine-start",
                    title: "Runs the source's start command. The machine can be picked once it answers.",
                    onclick: move |event| {
                        event.stop_propagation();
                        cockpit.change_machines(MachineChange::StartSourceMachine(machine));
                        bridge::focus_field_at_end(&find);
                    },
                    "Start"
                }
            }
        }
    }
}
