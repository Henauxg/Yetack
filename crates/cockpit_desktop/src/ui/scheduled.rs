//! The sidebar's "Scheduled" button and its list: the scheduled tasks of every machine, then the
//! messages to send later.

use cockpit_app::state::tasks::{self, LastRun, MessageRow, TaskRow};
use cockpit_app::state::{Popover, actions};
use dioxus::prelude::*;

use crate::connection::{Clock, Cockpit};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::Presence;

#[component]
pub fn ScheduledButton() -> Element {
    let cockpit: Cockpit = use_context();
    let open = cockpit.state.read().ui.popover == Some(Popover::Scheduled);
    let label = "Scheduled tasks and messages";
    rsx! {
        div { class: "bell-anchor",
            button {
                class: if open { "icon-button active" } else { "icon-button" },
                title: if open { "" } else { label },
                aria_label: label,
                aria_haspopup: "menu",
                aria_expanded: open,
                onclick: move |_| cockpit.update(tasks::toggle_list),
                Icon { kind: IconKind::CalendarClock, size: 16 }
            }
            Presence { open,
                ScheduledList {}
            }
        }
    }
}

#[component]
fn ScheduledList() -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let view = tasks::list_view(&cockpit.state.read(), now());
    let empty = view.tasks.is_empty() && view.older.is_empty();
    rsx! {
        div { class: "popover menu scheduled-menu", role: "menu",
            div { class: "scheduled-head",
                span { class: "menu-title", "Scheduled" }
                span { class: "scheduled-count", "{view.count}" }
            }
            div { class: "scheduled-body scroll",
                span { class: "scheduled-section", "Tasks" }
                if empty {
                    p { class: "scheduled-empty",
                        "No task yet. A task sends a prompt on a schedule, even with the app closed."
                    }
                }
                for row in view.tasks {
                    TaskRowView { key: "{row.key.machine.get()}-{row.key.task.get()}", row }
                }
                for name in view.older {
                    div { key: "older-{name}", class: "scheduled-older",
                        span { class: "scheduled-name", title: "{name}", "{name}" }
                        span { class: "scheduled-how", "{tasks::OLDER_DAEMON}" }
                    }
                }
                if !view.messages.is_empty() {
                    span { class: "scheduled-section", "Messages" }
                    for row in view.messages {
                        MessageRowView { key: "message-{row.agent.get()}", row }
                    }
                }
            }
            div { class: "menu-divider" }
            button {
                class: "menu-item scheduled-new",
                onclick: move |_| cockpit.update_with_drafts(|state, drafts| {
                    tasks::open_new(state, drafts, now());
                }),
                Icon { kind: IconKind::Plus, size: 14 }
                "New task"
            }
        }
    }
}

#[component]
fn TaskRowView(row: TaskRow) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let key = row.key;
    if row.confirming {
        return rsx! {
            div { class: "scheduled-row confirming", role: "group",
                span { class: "scheduled-name", title: "{row.name}", "Delete {row.name}?" }
                span { class: "scheduled-how", "Its agents stay." }
                div { class: "scheduled-confirm",
                    button {
                        class: "button small",
                        // The trash button that asked is gone: the keys go on from here.
                        onmounted: move |event| async move {
                            let _ = event.data().set_focus(true).await;
                        },
                        onclick: move |_| cockpit.update(tasks::keep),
                        "Keep"
                    }
                    button {
                        class: "button small danger",
                        disabled: row.busy,
                        aria_busy: row.busy,
                        onclick: move |_| cockpit.change(|state| tasks::remove(state, key).into_iter().collect()),
                        "Delete"
                    }
                }
            }
        };
    }
    let name_class = if row.paused {
        "scheduled-name off"
    } else {
        "scheduled-name"
    };
    let pause_label = if row.paused { "Resume" } else { "Pause" };
    let paused = row.paused;
    rsx! {
        div { class: "scheduled-row",
            button {
                class: "scheduled-open",
                title: "Open {row.name}",
                onclick: move |_| cockpit.update_with_drafts(|state, drafts| {
                    tasks::open_task(state, drafts, key, now());
                }),
                span { class: name_class, "{row.name}" }
                span { class: "scheduled-next",
                    if row.paused {
                        span {
                            class: "scheduled-pill",
                            title: row.paused_because.clone().unwrap_or_default(),
                            "Paused"
                        }
                    } else if let Some(next) = &row.next {
                        "{next}"
                    }
                }
                span { class: "scheduled-how", title: "{row.how}", "{row.how}" }
                {last_run(&row.last)}
            }
            div { class: "scheduled-actions",
                button {
                    class: "icon-button tiny",
                    title: "Run now",
                    aria_label: "Run {row.name} now",
                    disabled: row.busy,
                    aria_busy: row.busy,
                    onclick: move |_| cockpit.change(|state| tasks::run_now(state, key).into_iter().collect()),
                    Icon { kind: IconKind::RunNow, size: 13 }
                }
                button {
                    class: "icon-button tiny",
                    title: pause_label,
                    aria_label: "{pause_label} {row.name}",
                    disabled: row.busy,
                    aria_busy: row.busy,
                    onclick: move |_| cockpit.change(|state| tasks::set_paused(state, key, !paused).into_iter().collect()),
                    Icon { kind: if row.paused { IconKind::Play } else { IconKind::Pause }, size: 13 }
                }
                button {
                    class: "icon-button tiny",
                    title: "Delete",
                    aria_label: "Delete {row.name}",
                    disabled: row.busy,
                    onclick: move |_| cockpit.update(|state| tasks::ask_delete(state, key)),
                    Icon { kind: IconKind::Trash, size: 13 }
                }
            }
        }
    }
}

fn last_run(last: &LastRun) -> Element {
    match last {
        LastRun::Never => rsx! {
            span { class: "scheduled-last", "Not run yet" }
        },
        LastRun::NeedsYou => rsx! {
            span { class: "scheduled-last needs", "● Last run needs you" }
        },
        LastRun::Ran { day } => rsx! {
            span { class: "scheduled-last",
                span { class: "scheduled-check", "✓" }
                "Last run {day}"
            }
        },
        LastRun::Skipped { day, reason } => rsx! {
            span { class: "scheduled-last", title: "Skipped: {reason}", "Skipped {day}" }
        },
        LastRun::Failed { day, reason } => rsx! {
            span { class: "scheduled-last failed", title: "Failed: {reason}", "Failed {day}" }
        },
    }
}

#[component]
fn MessageRowView(row: MessageRow) -> Element {
    let cockpit: Cockpit = use_context();
    let agent = row.agent;
    rsx! {
        button {
            class: "scheduled-row scheduled-message",
            title: "Show {row.title}",
            onclick: move |_| cockpit.update(|state| {
                state.ui.popover = None;
                actions::select_agent(state, agent);
            }),
            span { class: "scheduled-name", "{row.title}" }
            span { class: "scheduled-next",
                Icon { kind: IconKind::Clock, size: 12 }
                "{row.at}"
            }
        }
    }
}
