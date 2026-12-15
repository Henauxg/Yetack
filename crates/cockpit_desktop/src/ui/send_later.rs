//! "Send later": the menu above the composer, with ready-made times and a day and time of your
//! own, and the buttons under a turn that stopped at the plan's limit.

use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::state::send_later::{self, ChoiceKind, LaterChoice, LimitStop, SEND_LATER};
use cockpit_app::state::{Draft, Popover};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::{Clock, Cockpit};
use crate::ui::icons::{Icon, IconKind};

/// The menu's first choice that takes a click.
const FIRST_CHOICE: &str = ".send-later-menu .later-choice:not(:disabled)";

/// The custom line's day picker, which its "At" names.
const DAY_FIELD_ID: &str = "send-later-day";

#[component]
pub fn SendLaterMenu(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let now = now();
    let state = cockpit.state.read();
    let empty = cockpit
        .drafts
        .read()
        .draft(agent)
        .is_none_or(Draft::is_empty);
    let choices = send_later::choices(&state, agent, now);
    let form = state.ui.send_later.clone();
    let days = send_later::day_labels(now);
    let typed = form.time.trim().to_owned();
    let send_label = if typed.is_empty() {
        "Send".to_owned()
    } else {
        format!("Send at {typed}")
    };
    let busy = send_later::is_pending(&state, send_later::Pending::Schedule(agent));
    // The first choice takes the focus as the menu opens, so the keys can pick one.
    use_effect(|| bridge::focus_selector(FIRST_CHOICE.to_owned()));
    let send_custom = move || {
        cockpit.change_with_drafts(|state, drafts| {
            send_later::send_at_custom(state, drafts, agent, SystemTime::now())
        });
    };
    rsx! {
        div { class: "popover menu compact-menu send-later-menu", role: "menu", aria_label: SEND_LATER,
            span { class: "menu-title", {SEND_LATER} }
            for choice in choices {
                ChoiceRow { key: "{choice.label()}", agent, choice, disabled: empty, busy }
            }
            div { class: "menu-divider" }
            div { class: "later-custom",
                label { r#for: DAY_FIELD_ID, "At" }
                select {
                    id: DAY_FIELD_ID,
                    class: "text-field later-day",
                    title: "The day it goes",
                    disabled: empty,
                    onchange: move |event| {
                        let day: u8 = event.value().parse().unwrap_or_default();
                        cockpit.update(|state| send_later::pick_day(state, day));
                    },
                    for (index, label) in days.iter().enumerate() {
                        option {
                            key: "{index}",
                            value: "{index}",
                            selected: index == usize::from(form.day),
                            "{label}"
                        }
                    }
                }
                ClockField {
                    class: "later-time",
                    title: "The time it goes, as HH:MM, on this computer's clock",
                    disabled: empty,
                    value: form.time.clone(),
                    on_input: move |time| cockpit.update(|state| send_later::type_time(state, time)),
                    on_enter: move |()| send_custom(),
                }
                span { class: "spacer" }
                button {
                    class: "button small",
                    disabled: empty,
                    title: "Send the composer's message at that time. The server sends it, even with this app closed.",
                    onclick: move |_| send_custom(),
                    "{send_label}"
                }
            }
            if let Some(refusal) = form.refusal {
                p { class: "later-refusal", role: "alert", "{refusal}" }
            }
            if empty {
                p { class: "later-note", "Write a message first: the menu sends the composer's text and images." }
            }
        }
    }
}

/// A time of day typed as HH:MM, on the 24-hour clock whatever the system's locale: a native
/// time field shows "02:00 AM" in a 12-hour locale. `format::parse_clock` reads it.
///
/// Its text starts from `value`, then follows the keyboard alone: a field that takes its value at
/// each render loses a key typed before the render of the one before.
#[component]
pub(super) fn ClockField(
    class: &'static str,
    title: &'static str,
    #[props(default)] disabled: bool,
    value: String,
    on_input: EventHandler<String>,
    on_enter: Option<EventHandler<()>>,
) -> Element {
    rsx! {
        input {
            class: "text-field clock-field {class}",
            r#type: "text",
            inputmode: "numeric",
            aria_label: "Time",
            title,
            placeholder: "HH:MM",
            maxlength: 5,
            disabled,
            initial_value: "{value}",
            oninput: move |event| on_input.call(event.value()),
            onkeydown: move |event| {
                if let Some(on_enter) = on_enter
                    && event.key() == Key::Enter
                {
                    event.prevent_default();
                    on_enter.call(());
                }
            },
        }
    }
}

/// A ready-made time: its name, its time on the right, and for a reset the plan under them.
#[component]
fn ChoiceRow(agent: AgentId, choice: LaterChoice, disabled: bool, busy: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let label = choice.label();
    let (at, trigger) = (choice.at, choice.trigger());
    let plan = match &choice.kind {
        ChoiceKind::LimitReset { plan, .. } => Some(plan.clone()),
        ChoiceKind::InAnHour | ChoiceKind::Morning { .. } => None,
    };
    let title = match plan {
        Some(_) => {
            "Sends the message a minute after the limit resets. The server sends it, even with this app closed."
        }
        None => "The server sends the message then, even with this app closed.",
    };
    rsx! {
        button {
            class: "menu-item two-lines later-choice",
            role: "menuitem",
            disabled: disabled || busy,
            aria_busy: busy,
            title,
            onclick: move |_| cockpit.change_with_drafts(|state, drafts| send_later::schedule(state, drafts, agent, at, trigger)),
            span { class: "later-line",
                span { class: "menu-label", "{label}" }
                span { class: "later-time-shown", "{choice.time}" }
            }
            if let Some(plan) = plan {
                span { class: "menu-sub", "{plan}" }
            }
        }
    }
}

/// Under a turn that stopped at the plan's limit: "continue" once the limit resets, or the menu
/// for the composer's message.
#[component]
pub fn LimitStopActions(agent: AgentId, stop: LimitStop) -> Element {
    let cockpit: Cockpit = use_context();
    let now = SystemTime::now();
    let time = format::scheduled_time(stop.resets_at, now).unwrap_or_default();
    let title = send_later::continue_title(&stop, now);
    let state = cockpit.state.read();
    let open = state.ui.popover == Some(Popover::SendLater { agent });
    let busy = send_later::is_pending(&state, send_later::Pending::Schedule(agent));
    drop(state);
    rsx! {
        div { class: "limit-actions",
            button {
                class: "button small later-continue",
                title: "{title}",
                aria_busy: busy,
                aria_disabled: busy,
                onclick: move |_| {
                    let stop = stop.clone();
                    cockpit.change(move |state| send_later::continue_after_reset(state, &stop, agent));
                },
                Icon { kind: IconKind::Clock, size: 14 }
                "Continue at {time}"
            }
            button {
                class: if open { "button small active" } else { "button small" },
                title: "Pick when the composer's message goes",
                aria_expanded: open,
                onclick: move |_| cockpit.update(|state| send_later::toggle(state, agent, SystemTime::now())),
                "{SEND_LATER}…"
            }
        }
    }
}
