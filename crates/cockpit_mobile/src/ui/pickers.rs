//! The agents list's menus, which slide up from the bottom.

use cockpit_app::prefs::AccountColor;
use dioxus::prelude::*;
use strum::VariantArray;

use super::icons::{Icon, IconKind};
use super::presence::use_presence;
use crate::agents_view::{self, Choice};
use crate::phone::Phone;
use crate::phone_state::{Grouping, Picker};

#[component]
pub fn PickerSheet() -> Element {
    let phone: Phone = use_context();
    let picker = phone.phone.read().picker;
    let Some(shown) = use_presence(picker) else {
        return rsx! {};
    };
    let title = match shown.value {
        Picker::Project => "Project",
        Picker::Machine => "Machine",
        Picker::Grouping => "Group the agents",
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
                onclick: move |()| {
                    let Choice { key, .. } = choice.clone();
                    phone.change_phone(|own| {
                        own.project = key;
                        own.picker = None;
                    });
                },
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
    let phone: Phone = use_context();
    let chosen = Grouping::of(&phone.state.read());
    rsx! {
        for &grouping in Grouping::VARIANTS {
            ChoiceRow {
                key: "{grouping:?}",
                name: grouping.label(),
                mark: Mark::None,
                chosen: grouping == chosen,
                onclick: move |()| phone.change(|state, own| {
                    grouping.apply(state);
                    own.picker = None;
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
    /// A project's color.
    Swatch(Option<AccountColor>),
}

#[component]
fn ChoiceRow(
    name: String,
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
                Mark::Swatch(Some(color)) => rsx! {
                    span { class: "choice-mark",
                        span { class: "swatch", style: "--project: {color.css()}" }
                    }
                },
                Mark::Swatch(None) => rsx! {
                    span { class: "choice-mark", span { class: "swatch none" } }
                },
            }
            span { class: "choice-name", "{name}" }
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
