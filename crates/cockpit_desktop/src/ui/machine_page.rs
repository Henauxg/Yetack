//! A machine's own page, which its row in the Machines page opens: how it answers, its daemon's
//! version, and a line per program its agents run in.

use std::rc::Rc;

use cockpit_app::machine::MachineId;
use cockpit_app::state::harnesses::{self, HarnessLine, HarnessLines, LineState, UnderLine};
use cockpit_app::state::machine_status::{StatusAction, Tone};
use cockpit_app::state::machines::{self, MachineRow};
use cockpit_app::state::product::Product;
use cockpit_app::state::{MachineEdit, MachinesView};
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::machine_line::LineAction;
use crate::ui::harness_tile::HarnessTile;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machines::{
    MachineEditView, RowNoteView, RowWords, StopLink, UnderRow, VersionCellView, machine_icon,
    open_menu_under, run_action,
};
use crate::ui::presence::use_presence;

/// The way back to the list, and the server's ⋯ menu.
#[component]
pub fn MachineHead(row: MachineRow<LineAction>, menu_open: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let mut more = use_signal(|| None::<Rc<MountedData>>);
    let machine = row.machine;
    let name = row.name.name;
    rsx! {
        div { class: "page-head machine-head",
            nav { class: "update-crumbs", aria_label: "Breadcrumb",
                button {
                    class: "crumb-link",
                    onclick: move |_| cockpit.update(machines::back_to_list),
                    "Machines"
                }
                span { class: "crumb-arrow", aria_hidden: true,
                    Icon { kind: IconKind::ChevronRight, size: 12 }
                }
                span { class: "crumb-here", aria_current: "page", title: "{name}", "{name}" }
            }
            if row.server.is_some() {
                button {
                    class: if menu_open { "icon-button small server-more active" } else { "icon-button small server-more" },
                    title: "More",
                    aria_label: "More for {name}",
                    aria_haspopup: "menu",
                    aria_expanded: menu_open,
                    onmounted: move |event| more.set(Some(event.data())),
                    onclick: move |event| open_menu_under(cockpit, machine, more(), &event),
                    Icon { kind: IconKind::Dots, size: 16 }
                }
            }
        }
    }
}

#[component]
pub fn MachineBody(row: MachineRow<LineAction>, view: MachinesView) -> Element {
    let cockpit: Cockpit = use_context();
    let machine = row.machine;
    let edit: Option<MachineEdit> = view.editing.filter(|edit| edit.machine == machine);
    let words = row
        .error
        .clone()
        .map(UnderRow::Error)
        .or(row.detail.clone().map(UnderRow::Detail));
    let lines = harnesses::lines(&cockpit.state.read(), machine);
    let name = row.name.name.clone();
    rsx! {
        match edit {
            Some(edit) => rsx! {
                MachineEditView { name: name.clone(), agents: row.agents, edit }
            },
            None => rsx! {
                div { class: "machine-title",
                    span { class: "machine-cell-icon", Icon { kind: machine_icon(row.name.local), size: 22 } }
                    div { class: "machine-cell-main",
                        h1 { "{name}" }
                        span { class: "machine-cell-detail", "{row.place}" }
                        if let Some(note) = row.note {
                            RowNoteView { note }
                        }
                    }
                    span { class: "machine-cell-state",
                        span { class: "machine-chip {row.tone.class()}",
                            span { class: "chip-dot", aria_hidden: true }
                            "{row.chip}"
                        }
                        StopLink { machine, name: name.clone(), offered: row.offers_stop }
                    }
                    RowWords { words }
                }
            },
        }
        h2 { class: "machine-section", "Yetack" }
        DaemonLine { row: row.clone() }
        h2 { class: "machine-section", "Agent programs" }
        match lines {
            HarnessLines::Lines(lines) => rsx! {
                for line in lines {
                    HarnessLineView { key: "{line.kind:?}", machine, line }
                }
            },
            HarnessLines::Missing(why) => rsx! {
                p { class: "machine-programs-none", "{why}" }
            },
        }
    }
}

/// The daemon's version, and what to do about it.
#[component]
fn DaemonLine(row: MachineRow<LineAction>) -> Element {
    let cockpit: Cockpit = use_context();
    let machine = row.machine;
    let state = if row.tone == Tone::Fine {
        "Up to date"
    } else {
        row.chip
    };
    rsx! {
        div { class: "program-row",
            div { class: "program-main",
                span { class: "program-name",
                    "Daemon"
                    if let Some(version) = row.version {
                        span { class: "machine-cell-version mono", VersionCellView { version } }
                    }
                }
                span { class: "program-state", "{state}" }
            }
            if let Some(action) = row.action {
                button {
                    class: if matches!(action, LineAction::Shared(StatusAction::Update(_))) { "button small line-button primary" } else { "button small line-button" },
                    onclick: move |_| run_action(cockpit, machine, action),
                    "{action.button_label()}"
                }
            }
        }
    }
}

#[component]
fn HarnessLineView(machine: MachineId, line: HarnessLine) -> Element {
    let cockpit: Cockpit = use_context();
    let harness = line.kind;
    let program = Product::from(harness);
    let name = program.name();
    let button = use_presence(line.button);
    rsx! {
        div { class: "program-row with-tile",
            HarnessTile { program }
            div { class: "program-main",
                span { class: "program-name",
                    "{name}"
                    if let Some(version) = &line.version {
                        span { class: "program-version mono",
                            "{version}"
                            if let Some(newer) = &line.newer {
                                Icon { kind: IconKind::ArrowRight, size: 11 }
                                span { class: "visually-hidden", " to " }
                                span { class: "program-newer", "{newer}" }
                            }
                        }
                    }
                    if let Some(untested) = &line.untested {
                        span { class: "program-untested", tabindex: 0, title: "{untested}", aria_label: "{untested}",
                            "untested"
                        }
                    }
                }
                span { class: "program-state",
                    if matches!(line.state, LineState::Busy(_)) {
                        span { class: "spinner", aria_hidden: true }
                    }
                    span {
                        class: if matches!(line.state, LineState::Failed(_)) { "program-failed" },
                        role: "status",
                        match &line.state {
                            LineState::Text(text) | LineState::Busy(text) => rsx! { "{text}" },
                            LineState::Failed(text) => rsx! { "{text}" },
                        }
                    }
                    if let Some(restart) = &line.restart {
                        span { aria_hidden: true, "·" }
                        button {
                            class: "link-button",
                            title: "Starts each idle agent again on the new version, on the same conversation. Agents that work, wait for you or run a background task are left alone.",
                            onclick: move |_| cockpit.change(|state| harnesses::restart_idle(state, machine)),
                            "{restart}"
                        }
                    }
                }
            }
            if let Some(shown) = button {
                button {
                    class: if shown.leaving { "button small line-button presence-fade leaving" } else { "button small line-button presence-fade" },
                    inert: shown.leaving.then_some(true),
                    aria_label: "{shown.value} {name}",
                    onclick: move |_| cockpit.change(|state| harnesses::update(state, machine, harness)),
                    "{shown.value}"
                }
            }
            RowWords {
                words: line.under.map(|under| match under {
                    UnderLine::Error(error) => UnderRow::Error(error),
                    UnderLine::Output(output) => UnderRow::Detail(output),
                }),
            }
        }
    }
}
