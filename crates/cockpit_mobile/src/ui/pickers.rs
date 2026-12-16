//! The menus that slide up from the bottom: the agents list's, and the agent page's model and
//! mode.

use cockpit_app::format::{self, MODE_CHOICES, MODEL_CHOICES};
use cockpit_app::prefs::AccountColor;
use cockpit_app::state::actions;
use cockpit_protocol::{AgentId, Effort};
use dioxus::prelude::*;

use super::composer;
use super::icons::{Icon, IconKind};
use super::presence::use_presence;
use crate::agents_view;
use crate::phone::Phone;
use crate::phone_state::{Grouping, Picker};

#[component]
pub fn PickerSheet() -> Element {
    let phone: Phone = use_context();
    let picker = phone.phone.read().shown_picker(&phone.state.read());
    let Some(shown) = use_presence(picker) else {
        return rsx! {};
    };
    let title = match shown.value {
        Picker::Project => "Project",
        Picker::Machine => "Machine",
        Picker::Grouping => "Group the agents",
        Picker::Model(_) => "Model",
        Picker::Mode(_) => "Permission mode",
    };
    rsx! {
        div {
            key: "{shown.opening}",
            class: if shown.leaving { "sheet-layer leaving" } else { "sheet-layer" },
            inert: shown.leaving.then_some(true),
            button {
                class: "scrim",
                "data-back": true,
                aria_label: "Close the menu",
                onclick: move |_| phone.back(),
            }
            div { class: "sheet", role: "dialog", aria_label: title,
                div { class: "sheet-grip", aria_hidden: true }
                h2 { class: "sheet-title", "{title}" }
                div { class: "sheet-items",
                    match shown.value {
                        Picker::Project => rsx! { ProjectChoices {} },
                        Picker::Machine => rsx! { MachineChoices {} },
                        Picker::Grouping => rsx! { GroupingChoices {} },
                        Picker::Model(agent) => rsx! { ModelChoices { agent } },
                        Picker::Mode(agent) => rsx! { ModeChoices { agent } },
                    }
                }
            }
        }
    }
}

#[component]
fn ProjectChoices() -> Element {
    let phone: Phone = use_context();
    let choices = agents_view::project_choices(&phone.state.read(), &phone.phone.read());
    rsx! {
        for (at, choice) in choices.into_iter().enumerate() {
            ChoiceRow {
                key: "{at}",
                name: choice.name.clone(),
                mark: if choice.key.is_some() { Mark::Swatch(choice.color) } else { Mark::None },
                count: choice.count,
                chosen: choice.chosen,
                onclick: move |()| phone.change_phone(|own| {
                    own.project = choice.key.clone();
                    own.picker = None;
                }),
            }
        }
    }
}

#[component]
fn MachineChoices() -> Element {
    let phone: Phone = use_context();
    let choices = agents_view::machine_choices(&phone.state.read(), &phone.phone.read());
    rsx! {
        for (at, choice) in choices.into_iter().enumerate() {
            ChoiceRow {
                key: "{at}",
                name: choice.name.clone(),
                mark: if choice.key.is_some() { Mark::Server } else { Mark::None },
                count: choice.count,
                chosen: choice.chosen,
                onclick: move |()| phone.change_phone(|own| {
                    own.machine = choice.key;
                    own.picker = None;
                }),
            }
        }
    }
}

#[component]
fn GroupingChoices() -> Element {
    use strum::VariantArray;

    let phone: Phone = use_context();
    let chosen = Grouping::of(&phone.state.read());
    rsx! {
        for &grouping in Grouping::VARIANTS {
            ChoiceRow {
                key: "{grouping:?}",
                name: grouping.label(),
                mark: Mark::None,
                chosen: grouping == chosen,
                onclick: move |()| phone.update(|state, own| {
                    grouping.apply(state);
                    own.picker = None;
                }),
            }
        }
    }
}

/// The agent's model, then its effort. A pick changes the running agent at once.
#[component]
fn ModelChoices(agent: AgentId) -> Element {
    use strum::VariantArray;

    let phone: Phone = use_context();
    let Some((model, effort)) = phone
        .state
        .read()
        .agents
        .get(&agent)
        .map(|entry| (entry.summary.model.clone(), entry.summary.effort))
    else {
        return rsx! {};
    };
    let current = model
        .as_deref()
        .map(format::model_label)
        .unwrap_or_default();
    rsx! {
        for choice in MODEL_CHOICES {
            ChoiceRow {
                key: "{choice.alias}",
                name: choice.label,
                mark: Mark::None,
                chosen: current.starts_with(choice.label),
                onclick: move |()| phone.change(|_, own| {
                    own.picker = None;
                    actions::set_model(agent, choice.alias.to_owned())
                }),
            }
        }
        h2 { class: "sheet-title divided", "Effort" }
        div { class: "segmented effort-row", role: "group", aria_label: "Effort",
            for &level in Effort::VARIANTS {
                button {
                    key: "{format::effort_short_label(level)}",
                    class: if effort == Some(level) { "segment chosen" } else { "segment" },
                    r#type: "button",
                    aria_pressed: effort == Some(level),
                    aria_label: format::effort_label(level),
                    onclick: move |_| phone.change(|_, _| actions::set_effort(agent, level)),
                    "{format::effort_short_label(level)}"
                }
            }
        }
    }
}

/// The agent's permission mode, with what each does. A pick changes the running agent at once.
#[component]
fn ModeChoices(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let Some(current) = phone
        .state
        .read()
        .agents
        .get(&agent)
        .map(|entry| entry.summary.mode)
    else {
        return rsx! {};
    };
    let mut modes = MODE_CHOICES.to_vec();
    if !modes.contains(&current) {
        modes.push(current);
    }
    rsx! {
        for mode in modes {
            ChoiceRow {
                key: "{format::mode_label(mode)}",
                name: format::mode_label(mode),
                sub: format::mode_description(mode),
                mark: Mark::Icon(composer::mode_icon(mode)),
                chosen: mode == current,
                onclick: move |()| phone.change(|_, own| {
                    own.picker = None;
                    actions::set_mode(agent, mode)
                }),
            }
        }
    }
}

/// What a row of a menu shows before its name.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Mark {
    None,
    Server,
    Icon(IconKind),
    /// A project's color.
    Swatch(Option<AccountColor>),
}

#[component]
fn ChoiceRow(
    name: String,
    /// What the choice does, under its name.
    sub: Option<&'static str>,
    mark: Mark,
    count: Option<usize>,
    chosen: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            class: if chosen { "choice chosen" } else { "choice" },
            aria_pressed: chosen,
            onclick: move |_| onclick.call(()),
            match mark {
                Mark::None => rsx! {},
                Mark::Server => rsx! {
                    span { class: "choice-mark", Icon { kind: IconKind::Server, size: 16 } }
                },
                Mark::Icon(kind) => rsx! {
                    span { class: "choice-mark", Icon { kind, size: 18 } }
                },
                Mark::Swatch(Some(color)) => rsx! {
                    span { class: "choice-mark",
                        span { class: "swatch", style: "--project: {color.css()}" }
                    }
                },
                Mark::Swatch(None) => rsx! {
                    span { class: "choice-mark", span { class: "swatch none" } }
                },
            }
            match sub {
                Some(sub) => rsx! {
                    span { class: "choice-text",
                        span { class: "choice-name", "{name}" }
                        span { class: "choice-sub", "{sub}" }
                    }
                },
                None => rsx! {
                    span { class: "choice-name", "{name}" }
                },
            }
            if let Some(count) = count {
                span { class: "count", "{count}" }
            }
            span { class: "choice-check",
                if chosen {
                    Icon { kind: IconKind::Check, size: 18 }
                }
            }
        }
    }
}
