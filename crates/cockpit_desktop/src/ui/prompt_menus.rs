//! The model and effort menu and the permission mode menu of a prompt box, with their buttons.
//! The composer's act on its running agent at once. A page's (the new agent page, a task's) keep
//! a choice in the page's form, with "Default".

use cockpit_app::format::{self, MODE_CHOICES, MODEL_CHOICES};
use cockpit_app::state::claude_defaults::{Lookup, PageDefaults};
use cockpit_app::state::composer::DEFAULT_MODEL;
use cockpit_app::state::{Popover, actions};
use cockpit_protocol::{AgentId, Effort, PermissionMode};
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::{Presence, use_presence};

/// What the mode button says when a page keeps Claude Code's default.
const DEFAULT_MODE: &str = "Default mode";

pub fn mode_icon(mode: PermissionMode) -> IconKind {
    match mode {
        PermissionMode::Default | PermissionMode::DontAsk => IconKind::Shield,
        PermissionMode::AcceptEdits => IconKind::Pencil,
        PermissionMode::Plan => IconKind::List,
        PermissionMode::Auto | PermissionMode::BypassPermissions => IconKind::Bolt,
    }
}

/// The model and effort a prompt box shows and changes.
#[derive(Clone, PartialEq)]
pub enum ModelPick {
    /// The running agent's, which a pick changes at once. The composer draws the menu above
    /// itself (`Popover::Model`).
    Agent {
        model: Option<String>,
        effort: Option<Effort>,
    },
    /// A page's choice, with "Default". `defaults` names what "Default" gives, once the daemon
    /// said it.
    Form {
        model: Option<String>,
        effort: Option<Effort>,
        defaults: PageDefaults,
        open: bool,
        on_toggle: EventHandler<()>,
        on_model: EventHandler<Option<String>>,
        on_effort: EventHandler<Option<Effort>>,
    },
}

/// The permission mode a prompt box shows and changes.
#[derive(Clone, PartialEq)]
pub enum ModePick {
    /// The running agent's. The composer draws the menu above itself (`Popover::Mode`).
    Agent { mode: PermissionMode },
    /// A page's choice, with "Default".
    Form {
        mode: Option<PermissionMode>,
        open: bool,
        on_toggle: EventHandler<()>,
        on_mode: EventHandler<Option<PermissionMode>>,
    },
}

/// The model button, and a page's menu under it.
#[component]
pub fn ModelButton(pick: ModelPick) -> Element {
    let cockpit: Cockpit = use_context();
    // Left to Claude Code, a page's effort shows as a chosen one does once the daemon said it.
    let shown_effort = match &pick {
        ModelPick::Agent { .. } => None,
        ModelPick::Form {
            effort, defaults, ..
        } => effort
            .or(match &defaults.effort {
                Lookup::Known(known) => Some(known.effort),
                Lookup::Asking | Lookup::Nothing => None,
            })
            .map(format::effort_label),
    };
    let level = use_presence(shown_effort);
    match pick {
        ModelPick::Agent { model, effort } => {
            let model_label = model
                .as_deref()
                .map_or_else(|| DEFAULT_MODEL.to_owned(), format::model_label);
            let effort_label = effort.map(format::effort_label).unwrap_or_default();
            rsx! {
                button {
                    class: "menu-button raised model-button",
                    title: format!("Model and effort: {model_label} {effort_label}").trim_end().to_owned(),
                    onclick: move |_| cockpit.update(|state| state.ui.toggle_popover(Popover::Model)),
                    span { class: "menu-button-label",
                        "{model_label}"
                        if !effort_label.is_empty() {
                            span { class: "muted", " {effort_label}" }
                        }
                    }
                    Icon { kind: IconKind::ChevronDown, size: 12 }
                }
            }
        }
        ModelPick::Form {
            model,
            effort,
            defaults,
            open,
            on_toggle,
            on_model,
            on_effort,
        } => {
            let model_label = model
                .as_deref()
                .and_then(|alias| MODEL_CHOICES.iter().find(|choice| choice.alias == alias))
                .map_or(DEFAULT_MODEL, |choice| choice.label);
            rsx! {
                div { class: "menu-anchor",
                    button {
                        class: if open { "menu-button raised open" } else { "menu-button raised" },
                        aria_haspopup: "menu",
                        aria_expanded: open,
                        title: "Model and effort",
                        onclick: move |event| {
                            event.stop_propagation();
                            on_toggle.call(());
                        },
                        "{model_label}"
                        if let Some(effort) = level {
                            span {
                                class: if effort.leaving { "muted button-level leaving" } else { "muted button-level" },
                                "{effort.value}"
                            }
                        }
                        Icon { kind: IconKind::ChevronDown, size: 12 }
                    }
                    Presence { open,
                        FormModelMenu { model, effort, defaults, on_model, on_effort }
                    }
                }
            }
        }
    }
}

/// The mode button, and a page's menu under it.
#[component]
pub fn ModeButton(pick: ModePick) -> Element {
    let cockpit: Cockpit = use_context();
    match pick {
        ModePick::Agent { mode } => rsx! {
            button {
                class: "menu-button mode-button",
                title: "Permission mode",
                onclick: move |_| cockpit.update(|state| state.ui.toggle_popover(Popover::Mode)),
                Icon { kind: mode_icon(mode), size: 14 }
                span { class: "menu-button-label", "{format::mode_label(mode)}" }
                Icon { kind: IconKind::ChevronDown, size: 12 }
            }
        },
        ModePick::Form {
            mode,
            open,
            on_toggle,
            on_mode,
        } => rsx! {
            div { class: "menu-anchor",
                button {
                    class: if open { "menu-button open" } else { "menu-button" },
                    aria_haspopup: "menu",
                    aria_expanded: open,
                    title: "Permission mode",
                    onclick: move |event| {
                        event.stop_propagation();
                        on_toggle.call(());
                    },
                    Icon { kind: mode_icon(mode.unwrap_or_default()), size: 14 }
                    "{mode.map_or(DEFAULT_MODE, format::mode_label)}"
                    Icon { kind: IconKind::ChevronDown, size: 12 }
                }
                Presence { open,
                    FormModeMenu { mode, on_mode }
                }
            }
        },
    }
}

/// The composer's model menu: a pick changes the running agent's model or effort at once.
#[component]
pub fn AgentModelMenu(agent: AgentId, model: Option<String>, effort: Option<Effort>) -> Element {
    use strum::VariantArray;

    let cockpit: Cockpit = use_context();
    let current = model
        .as_deref()
        .map(format::model_label)
        .unwrap_or_default();
    rsx! {
        div { class: "popover menu compact-menu model-menu",
            span { class: "menu-title", "Model" }
            for choice in MODEL_CHOICES {
                {
                    let chosen = current.starts_with(choice.label);
                    rsx! {
                        button {
                            key: "{choice.alias}",
                            class: if chosen { "menu-item chosen" } else { "menu-item" },
                            aria_pressed: chosen,
                            onclick: move |_| {
                                cockpit.change(|state| {
                                    state.ui.popover = None;
                                    actions::set_model(agent, choice.alias.to_owned())
                                });
                            },
                            span { class: "menu-label", "{choice.label}" }
                            if chosen {
                                Icon { kind: IconKind::Check, size: 14 }
                            }
                        }
                    }
                }
            }
            div { class: "menu-divider" }
            span { class: "menu-title", "Effort" }
            div { class: "effort-row", role: "group", aria_label: "Effort",
                for level in Effort::VARIANTS.iter().copied() {
                    button {
                        key: "{format::effort_short_label(level)}",
                        class: if effort == Some(level) { "effort chosen" } else { "effort" },
                        aria_pressed: effort == Some(level),
                        title: format::effort_label(level),
                        onclick: move |_| cockpit.change(|_| actions::set_effort(agent, level)),
                        "{format::effort_short_label(level)}"
                    }
                }
            }
        }
    }
}

/// The composer's mode menu: a pick changes the running agent's mode at once.
#[component]
pub fn AgentModeMenu(agent: AgentId, mode: PermissionMode) -> Element {
    let cockpit: Cockpit = use_context();
    let mut modes: Vec<PermissionMode> = MODE_CHOICES.to_vec();
    if !modes.contains(&mode) {
        modes.push(mode);
    }
    rsx! {
        div { class: "popover menu compact-menu mode-menu",
            for choice in modes {
                button {
                    key: "{format::mode_label(choice)}",
                    class: if choice == mode { "menu-item two-lines chosen" } else { "menu-item two-lines" },
                    aria_pressed: choice == mode,
                    onclick: move |_| cockpit.change(|state| {
                        state.ui.popover = None;
                        actions::set_mode(agent, choice)
                    }),
                    span { class: "menu-label", "{format::mode_label(choice)}" }
                    span { class: "menu-sub", "{format::mode_description(choice)}" }
                }
            }
        }
    }
}

/// A page's model menu: with "Default", and without a running agent.
#[component]
fn FormModelMenu(
    model: Option<String>,
    effort: Option<Effort>,
    defaults: PageDefaults,
    on_model: EventHandler<Option<String>>,
    on_effort: EventHandler<Option<Effort>>,
) -> Element {
    use strum::VariantArray;

    let default_model = model.is_none();
    let default_effort = effort.is_none();
    let default_source = match &defaults.model {
        Some(name) => format!(" {name}, from your settings"),
        None => " from your Claude Code settings".to_owned(),
    };
    let pick_model = move |model: Option<String>| on_model.call(model);
    rsx! {
        // A click in the menu stays in it: the page closes its menus on the clicks it gets.
        div {
            class: "popover menu model-menu form-menu",
            onclick: move |event| event.stop_propagation(),
            span { class: "menu-title", "Model" }
            button {
                class: if default_model { "menu-item chosen" } else { "menu-item" },
                aria_pressed: default_model,
                onclick: move |_| pick_model(None),
                span { "Default" span { class: "muted", "{default_source}" } }
                if default_model {
                    Icon { kind: IconKind::Check, size: 14 }
                }
            }
            for choice in MODEL_CHOICES {
                {
                    let chosen = model.as_deref() == Some(choice.alias);
                    rsx! {
                        button {
                            key: "{choice.alias}",
                            class: if chosen { "menu-item chosen" } else { "menu-item" },
                            aria_pressed: chosen,
                            onclick: move |_| pick_model(Some(choice.alias.to_owned())),
                            "{choice.label}"
                            if chosen {
                                Icon { kind: IconKind::Check, size: 14 }
                            }
                        }
                    }
                }
            }
            div { class: "menu-divider" }
            div { class: "menu-title-row",
                span { class: "menu-title", "Effort" }
                match &defaults.effort {
                    Lookup::Known(known) => rsx! {
                        span { class: "menu-title default-note",
                            "Default is "
                            strong { "{format::effort_label(known.effort)}" }
                            if let Some(model) = &known.model {
                                " for {model}"
                            }
                        }
                    },
                    Lookup::Asking => rsx! {
                        span { class: "menu-title default-note", "Default is …" }
                    },
                    Lookup::Nothing => rsx! {},
                }
            }
            div { class: "effort-row with-default", role: "group", aria_label: "Effort",
                button {
                    class: if default_effort { "effort chosen" } else { "effort" },
                    aria_pressed: default_effort,
                    title: "The effort your Claude Code settings choose",
                    onclick: move |_| on_effort.call(None),
                    "Default"
                }
                for level in Effort::VARIANTS.iter().copied() {
                    button {
                        key: "{format::effort_short_label(level)}",
                        class: if effort == Some(level) { "effort chosen" } else { "effort" },
                        aria_pressed: effort == Some(level),
                        title: format::effort_label(level),
                        onclick: move |_| on_effort.call(Some(level)),
                        "{format::effort_short_label(level)}"
                    }
                }
            }
        }
    }
}

/// A page's mode menu, with "Default".
#[component]
fn FormModeMenu(
    mode: Option<PermissionMode>,
    on_mode: EventHandler<Option<PermissionMode>>,
) -> Element {
    let mut modes: Vec<PermissionMode> = MODE_CHOICES.to_vec();
    if let Some(mode) = mode
        && !modes.contains(&mode)
    {
        modes.push(mode);
    }
    rsx! {
        div {
            class: "popover menu mode-menu form-menu",
            onclick: move |event| event.stop_propagation(),
            button {
                class: if mode.is_none() { "menu-item two-lines chosen" } else { "menu-item two-lines" },
                aria_pressed: mode.is_none(),
                onclick: move |_| on_mode.call(None),
                span { "Default" }
                span { class: "muted small", "The mode your Claude Code settings choose" }
            }
            for choice in modes {
                button {
                    key: "{format::mode_label(choice)}",
                    class: if mode == Some(choice) { "menu-item two-lines chosen" } else { "menu-item two-lines" },
                    aria_pressed: mode == Some(choice),
                    onclick: move |_| on_mode.call(Some(choice)),
                    span { "{format::mode_label(choice)}" }
                    span { class: "muted small", "{format::mode_description(choice)}" }
                }
            }
        }
    }
}
