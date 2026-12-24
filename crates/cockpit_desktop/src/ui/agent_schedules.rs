//! The header's chips of an agent's schedules: what tasks and Send later will send it, with their
//! popover, and the task whose run started it. Each shortens in steps as the header narrows, by
//! the header's container queries.

use cockpit_app::state::agent_schedules::{
    self, RunChip, ScheduleChip, ScheduledMessage, ScheduledTask,
};
use cockpit_app::state::{Popover, tasks};
use cockpit_protocol::{AgentId, ScheduledPromptId};
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::{Clock, Cockpit};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::{Presence, use_agent_presence};

/// The id of a message's row above the composer, which "Show" scrolls to.
pub fn scheduled_row_id(agent: AgentId, prompt: ScheduledPromptId) -> String {
    format!("scheduled-row-{}-{}", agent.get(), prompt.get())
}

/// The chip of the agent's schedules, after its profile. It shows while a task of its machine
/// sends to it or it holds a message to send later.
#[component]
pub fn SchedulesChip(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let state = cockpit.state.read();
    let view = agent_schedules::schedules(&state, agent, now());
    let open = state.ui.popover == Some(Popover::AgentSchedules);
    drop(state);
    // While it leaves, the chip keeps what it showed.
    let mut last = use_hook(|| CopyValue::new(None::<ScheduleChip>));
    if let Some(view) = &view {
        last.set(Some(view.chip.clone()));
    }
    let shown = use_agent_presence(Some(agent), view.is_some().then_some(agent));
    let (Some(shown), Some(chip)) = (shown, last.read().clone()) else {
        return rsx! {};
    };
    let class = match (shown.leaving, shown.instant) {
        (true, _) => "presence leaving",
        (false, true) => "presence instant",
        (false, false) => "presence",
    };
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            span { class: "tag-anchor schedule-anchor",
                button {
                    class: if open { "header-tag schedule-tag open" } else { "header-tag schedule-tag" },
                    title: if open { String::new() } else { chip.title() },
                    aria_label: "{chip.title()}",
                    aria_haspopup: "dialog",
                    aria_expanded: open,
                    onclick: move |_| cockpit.update(agent_schedules::toggle),
                    Icon { kind: IconKind::CalendarClock, size: 12 }
                    span { class: "tag-full", "{chip.full()}" }
                    span { class: "tag-medium", "{chip.medium()}" }
                    span { class: "tag-narrow", "{chip.narrow()}" }
                }
                Presence { open: open && view.is_some(),
                    SchedulesPopover { agent }
                }
            }
        }
    }
}

/// What the chip opens: the tasks that send to the agent, its messages to send later, and a new
/// task for it.
#[component]
fn SchedulesPopover(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let state = cockpit.state.read();
    let title = state
        .agents
        .get(&agent)
        .map(|entry| entry.summary.title.clone())
        .unwrap_or_default();
    let Some(view) = agent_schedules::schedules(&state, agent, now()) else {
        return rsx! {};
    };
    drop(state);
    rsx! {
        div {
            class: "popover menu scheduled-menu schedules-menu",
            role: "dialog",
            aria_label: "Scheduled for {title}",
            onclick: move |event| event.stop_propagation(),
            div { class: "scheduled-head",
                span { class: "menu-title schedules-title", title: "Scheduled for {title}", "Scheduled for {title}" }
            }
            div { class: "scheduled-body scroll",
                if !view.tasks.is_empty() {
                    span { class: "scheduled-section", "Tasks" }
                    for task in view.tasks {
                        TaskRow { key: "task-{task.key.task.get()}", task }
                    }
                }
                if !view.messages.is_empty() {
                    span { class: "scheduled-section", "Messages" }
                    for message in view.messages {
                        MessageRow { key: "message-{message.id.get()}", agent, message }
                    }
                }
            }
            div { class: "menu-divider" }
            button {
                class: "menu-item scheduled-new",
                onclick: move |_| cockpit.update_with_drafts(|state, drafts| {
                    state.ui.popover = None;
                    tasks::open_new_for_agent(state, drafts, agent, now());
                }),
                Icon { kind: IconKind::Plus, size: 14 }
                "New task for this agent"
            }
        }
    }
}

#[component]
fn TaskRow(task: ScheduledTask) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let key = task.key;
    rsx! {
        button {
            class: "scheduled-row schedules-row",
            title: "Open {task.name}",
            onclick: move |_| cockpit.update_with_drafts(|state, drafts| {
                state.ui.popover = None;
                tasks::open_task(state, drafts, key, now());
            }),
            span { class: "scheduled-name", "{task.name}" }
            span { class: "scheduled-next", "{task.next.clone().unwrap_or_default()}" }
            span { class: "scheduled-how", "{task.how}" }
            span { class: "schedules-action", "Open \u{2197}" }
        }
    }
}

#[component]
fn MessageRow(agent: AgentId, message: ScheduledMessage) -> Element {
    let cockpit: Cockpit = use_context();
    let row = scheduled_row_id(agent, message.id);
    rsx! {
        button {
            class: "scheduled-row schedules-row",
            title: "{message.text}\nShow it above the composer",
            onclick: move |_| {
                cockpit.update(|state| state.ui.popover = None);
                bridge::reveal_element(&row);
            },
            span { class: "scheduled-name", "{message.text}" }
            span { class: "scheduled-next", "{message.at}" }
            span { class: if message.failed { "scheduled-how failed" } else { "scheduled-how" }, "{message.why}" }
            span { class: "schedules-action", "Show" }
        }
    }
}

/// The chip of an agent that a task's run started, which opens the task.
#[component]
pub fn RunOfChip(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let chip: Option<RunChip> = agent_schedules::run_chip(&cockpit.state.read(), agent);
    let Some(chip) = chip else {
        return rsx! {};
    };
    rsx! {
        button {
            class: "header-tag run-tag",
            title: "{chip.title()}",
            aria_label: "{chip.title()}",
            onclick: move |_| cockpit.update_with_drafts(|state, drafts| {
                agent_schedules::open_run_task(state, drafts, agent, now());
            }),
            Icon { kind: IconKind::CalendarClock, size: 12 }
            match &chip.name {
                Some(name) => rsx! {
                    span { class: "tag-full", "Run of " span { class: "tag-name", "{name}" } }
                    span { class: "tag-medium tag-name", "{name}" }
                },
                None => rsx! {
                    span { class: "tag-full", "{chip.full()}" }
                    span { class: "tag-medium", "{chip.medium()}" }
                },
            }
        }
    }
}
