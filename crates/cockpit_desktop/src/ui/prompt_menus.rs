//! The model and effort menu and the permission mode menu of a prompt box, with their buttons.
//! The composer's act on its running agent at once. A page's (the new agent page, a task's) keep
//! a choice in the page's form, with "Default".

use std::rc::Rc;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::agent_options::{self, AgentOptions, ModelLabel};
use cockpit_app::state::claude_defaults::{Lookup, PageDefaults};
use cockpit_app::state::composer::DEFAULT_MODEL;
use cockpit_app::state::model_menu::{self, Listing, ModelMenu};
use cockpit_app::state::product::Product;
use cockpit_app::state::{Popover, actions};
use cockpit_protocol::{AgentId, AgentOption, Effort, HarnessKind, PermissionMode};
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::{Presence, use_presence};

/// The label and the icon of a page's mode button: without a choice, those of the mode the agent
/// starts in.
fn mode_button(harness: HarnessKind, mode: Option<PermissionMode>) -> (&'static str, IconKind) {
    match mode.or(model_menu::default_mode(harness)) {
        Some(mode) => (format::mode_label(harness, mode), mode_icon(mode)),
        None => ("Default mode", mode_icon(PermissionMode::Default)),
    }
}

/// The models of the agent's program.
fn agent_models(cockpit: Cockpit, agent: AgentId) -> Option<ModelMenu> {
    let state = cockpit.state.read();
    let entry = state.agents.get(&agent)?;
    Some(ModelMenu::of_agent(&state, &entry.summary))
}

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
        agent: AgentId,
        model: Option<String>,
        effort: Option<Effort>,
    },
    /// The settings a running agent's own program lists, the model first. The composer draws the
    /// menu above itself (`Popover::Model`).
    Options { options: Rc<AgentOptions> },
    /// A page's choice, with "Default". `defaults` names what "Default" gives, once the daemon
    /// said it.
    Form {
        menu: Rc<ModelMenu>,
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
    Agent {
        harness: HarnessKind,
        mode: PermissionMode,
    },
    /// The mode of a running agent's own program (`Popover::Mode`). No button for one without.
    Options { options: Rc<AgentOptions> },
    /// A page's choice, with "Default" where the program has one.
    Form {
        harness: HarnessKind,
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
        ModelPick::Agent { .. } | ModelPick::Options { .. } => None,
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
        ModelPick::Agent {
            agent,
            model,
            effort,
        } => {
            let menu = agent_models(cockpit, agent);
            let model_label = match (&model, &menu) {
                (Some(model), Some(menu)) => menu.label(model),
                (Some(model), None) => format::model_label(model),
                (None, _) => DEFAULT_MODEL.to_owned(),
            };
            let effort_label = effort.map(format::effort_label).unwrap_or_default();
            rsx! {
                button {
                    class: "menu-button raised model-button",
                    title: format!("Model and effort: {model_label} {effort_label}").trim_end().to_owned(),
                    onclick: move |_| cockpit.update(|state| {
                        model_menu::opened(state, MachineId::of(agent));
                        state.ui.toggle_popover(Popover::Model);
                    }),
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
        ModelPick::Options { options } => {
            let ModelLabel { model, others } = options.model_label();
            rsx! {
                button {
                    class: "menu-button raised model-button",
                    title: format!("Model and options: {model} {others}").trim_end().to_owned(),
                    onclick: move |_| cockpit.update(|state| state.ui.toggle_popover(Popover::Model)),
                    span { class: "menu-button-label",
                        "{model}"
                        if !others.is_empty() {
                            span { class: "muted", " {others}" }
                        }
                    }
                    Icon { kind: IconKind::ChevronDown, size: 12 }
                }
            }
        }
        ModelPick::Form {
            menu,
            model,
            effort,
            defaults,
            open,
            on_toggle,
            on_model,
            on_effort,
        } => {
            let model_label = match &model {
                Some(model) => menu
                    .chosen(model)
                    .map_or_else(|| model.clone(), |choice| choice.label.clone()),
                None => DEFAULT_MODEL.to_owned(),
            };
            rsx! {
                div { class: "menu-anchor",
                    button {
                        class: if open { "menu-button raised open" } else { "menu-button raised" },
                        aria_haspopup: "menu",
                        aria_expanded: open,
                        title: "Model and effort: {model_label}",
                        onclick: move |event| {
                            event.stop_propagation();
                            on_toggle.call(());
                        },
                        span { class: "menu-button-label", "{model_label}" }
                        if let Some(effort) = level {
                            span {
                                class: if effort.leaving { "muted button-level leaving" } else { "muted button-level" },
                                "{effort.value}"
                            }
                        }
                        Icon { kind: IconKind::ChevronDown, size: 12 }
                    }
                    Presence { open,
                        FormModelMenu { menu, model, effort, defaults, on_model, on_effort }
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
        ModePick::Agent { harness, mode } => rsx! {
            button {
                class: "menu-button mode-button",
                title: "Permission mode",
                onclick: move |_| cockpit.update(|state| state.ui.toggle_popover(Popover::Mode)),
                Icon { kind: mode_icon(mode), size: 14 }
                span { class: "menu-button-label", "{format::mode_label(harness, mode)}" }
                Icon { kind: IconKind::ChevronDown, size: 12 }
            }
        },
        ModePick::Options { options } => {
            let Some(mode) = &options.mode else {
                return rsx! {};
            };
            let label = agent_options::current_name(mode);
            rsx! {
                button {
                    class: "menu-button mode-button",
                    title: "{mode.name}: {label}",
                    onclick: move |_| cockpit.update(|state| state.ui.toggle_popover(Popover::Mode)),
                    Icon { kind: IconKind::Bolt, size: 14 }
                    span { class: "menu-button-label", "{label}" }
                    Icon { kind: IconKind::ChevronDown, size: 12 }
                }
            }
        }
        ModePick::Form {
            harness,
            mode,
            open,
            on_toggle,
            on_mode,
        } => {
            let (label, icon) = mode_button(harness, mode);
            rsx! {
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
                        Icon { kind: icon, size: 14 }
                        "{label}"
                        Icon { kind: IconKind::ChevronDown, size: 12 }
                    }
                    Presence { open,
                        FormModeMenu { harness, mode, on_mode }
                    }
                }
            }
        }
    }
}

/// Why the menu has no models yet, or none.
fn listing_note(menu: &ModelMenu) -> Element {
    let Some(note) = menu.listing_note() else {
        return rsx! {};
    };
    let asking = menu.listing == Listing::Asking;
    rsx! {
        span { class: "menu-note listing-note", role: "status",
            if asking {
                span { class: "spinner", aria_hidden: true }
            }
            "{note}"
        }
    }
}

/// A button for each effort level.
#[component]
fn EffortButtons(
    efforts: Vec<Effort>,
    chosen: Option<Effort>,
    on_pick: EventHandler<Effort>,
) -> Element {
    rsx! {
        for level in efforts {
            button {
                key: "{format::effort_short_label(level)}",
                class: if chosen == Some(level) { "effort chosen" } else { "effort" },
                aria_pressed: chosen == Some(level),
                title: format::effort_label(level),
                onclick: move |_| on_pick.call(level),
                "{format::effort_short_label(level)}"
            }
        }
    }
}

/// The composer's model menu: a pick changes the running agent's model or effort at once.
#[component]
pub fn AgentModelMenu(agent: AgentId, model: Option<String>, effort: Option<Effort>) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(menu) = agent_models(cockpit, agent) else {
        return rsx! {};
    };
    let current = model
        .as_deref()
        .and_then(|model| menu.chosen(model))
        .map(|choice| choice.model.clone());
    let efforts = menu.efforts(model.as_deref());
    let two_rows = model_menu::takes_two_rows(&efforts);
    rsx! {
        div { class: "popover menu compact-menu model-menu",
            span { class: "menu-title", "Model" }
            {listing_note(&menu)}
            for choice in menu.models {
                {
                    let chosen = current.as_ref() == Some(&choice.model);
                    rsx! {
                        button {
                            key: "{choice.model}",
                            class: if chosen { "menu-item chosen" } else { "menu-item" },
                            aria_pressed: chosen,
                            onclick: move |_| {
                                cockpit.change(|state| {
                                    state.ui.popover = None;
                                    actions::set_model(agent, choice.model.clone())
                                });
                            },
                            span { class: "menu-label", title: "{choice.label}", "{choice.label}" }
                            if chosen {
                                Icon { kind: IconKind::Check, size: 14 }
                            }
                        }
                    }
                }
            }
            if !efforts.is_empty() {
                div { class: "menu-divider" }
                span { class: "menu-title", "Effort" }
                div {
                    class: if two_rows { "effort-row two-rows" } else { "effort-row" },
                    role: "group",
                    aria_label: "Effort",
                    EffortButtons {
                        efforts,
                        chosen: effort,
                        on_pick: move |level| cockpit.change(|_| actions::set_effort(agent, level)),
                    }
                }
            }
        }
    }
}

/// The values of one of the program's own options. A pick changes it at once.
#[component]
fn OptionChoices(agent: AgentId, option: AgentOption, closes: bool) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        for choice in agent_options::choices(&option) {
            {
                let id = option.id.clone();
                let value = choice.value.clone();
                let two_lines = choice.description.is_some();
                let mut class = String::from("menu-item");
                if two_lines {
                    class.push_str(" two-lines");
                }
                if choice.chosen {
                    class.push_str(" chosen");
                }
                rsx! {
                    if let Some(heading) = &choice.heading {
                        span { class: "menu-title option-group", "{heading}" }
                    }
                    button {
                        class: "{class}",
                        aria_pressed: choice.chosen,
                        onclick: move |_| {
                            let (id, value) = (id.clone(), value.clone());
                            cockpit.change(|state| {
                                if closes {
                                    state.ui.popover = None;
                                }
                                agent_options::choose(agent, id, value)
                            });
                        },
                        span { class: "menu-label", title: "{choice.name}", "{choice.name}" }
                        if let Some(description) = &choice.description {
                            span { class: "menu-sub", "{description}" }
                        } else if choice.chosen {
                            Icon { kind: IconKind::Check, size: 14 }
                        }
                    }
                }
            }
        }
    }
}

/// The composer's menu of what the agent's own program lets the user choose, but its mode.
#[component]
pub fn AgentOptionsMenu(agent: AgentId, program: Product, options: Rc<AgentOptions>) -> Element {
    rsx! {
        div { class: "popover menu compact-menu model-menu options-menu",
            if options.model.is_empty() {
                span { class: "menu-note", role: "status", "{agent_options::nothing_to_choose(program)}" }
            }
            for (at, option) in options.model.iter().enumerate() {
                if at > 0 {
                    div { class: "menu-divider" }
                }
                span { class: "menu-title", title: option.description.clone(), "{option.name}" }
                OptionChoices { agent, option: option.clone(), closes: option.chooses_model() }
            }
        }
    }
}

/// The composer's menu of the modes of the agent's own program.
#[component]
pub fn AgentOwnModeMenu(agent: AgentId, program: Product, options: Rc<AgentOptions>) -> Element {
    let Some(mode) = options.mode.clone() else {
        return rsx! {};
    };
    rsx! {
        div { class: "popover menu compact-menu mode-menu options-menu",
            span { class: "menu-title", "{agent_options::mode_title(program)}" }
            OptionChoices { agent, option: mode, closes: true }
            span { class: "menu-note", "{agent_options::OWN_MODES}" }
        }
    }
}

/// The composer's mode menu: a pick changes the running agent's mode at once.
#[component]
pub fn AgentModeMenu(agent: AgentId, harness: HarnessKind, mode: PermissionMode) -> Element {
    let cockpit: Cockpit = use_context();
    let modes = model_menu::modes(harness, Some(mode));
    rsx! {
        div { class: "popover menu compact-menu mode-menu",
            for choice in modes {
                button {
                    key: "{format::mode_label(harness, choice)}",
                    class: if choice == mode { "menu-item two-lines chosen" } else { "menu-item two-lines" },
                    aria_pressed: choice == mode,
                    onclick: move |_| cockpit.change(|state| {
                        state.ui.popover = None;
                        actions::set_mode(agent, choice)
                    }),
                    span { class: "menu-label", "{format::mode_label(harness, choice)}" }
                    span { class: "menu-sub", "{format::mode_description(harness, choice)}" }
                }
            }
        }
    }
}

/// A page's model menu: with "Default", and without a running agent.
#[component]
fn FormModelMenu(
    menu: Rc<ModelMenu>,
    model: Option<String>,
    effort: Option<Effort>,
    defaults: PageDefaults,
    on_model: EventHandler<Option<String>>,
    on_effort: EventHandler<Option<Effort>>,
) -> Element {
    let default_model = model.is_none();
    let default_effort = effort.is_none();
    let program = menu.product.name();
    let default_source = match &defaults.model {
        Some(name) => format!(" {name}, from your settings"),
        None => format!(" from your {program} settings"),
    };
    let efforts = menu.efforts(model.as_deref());
    let two_rows = model_menu::takes_two_rows(&efforts);
    let has_efforts = !efforts.is_empty() || menu.listing != Listing::Ready;
    let current = model
        .as_deref()
        .and_then(|model| menu.chosen(model))
        .map(|choice| choice.model.clone());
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
            {listing_note(&menu)}
            for choice in menu.models.clone() {
                {
                    let chosen = current.as_ref() == Some(&choice.model);
                    rsx! {
                        button {
                            key: "{choice.model}",
                            class: if chosen { "menu-item chosen" } else { "menu-item" },
                            aria_pressed: chosen,
                            onclick: move |_| pick_model(Some(choice.model.clone())),
                            span { class: "menu-label", title: "{choice.label}", "{choice.label}" }
                            if chosen {
                                Icon { kind: IconKind::Check, size: 14 }
                            }
                        }
                    }
                }
            }
            if has_efforts {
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
                div {
                    class: if two_rows { "effort-row with-default two-rows" } else { "effort-row with-default" },
                    role: "group",
                    aria_label: "Effort",
                    button {
                        class: if default_effort { "effort chosen" } else { "effort" },
                        aria_pressed: default_effort,
                        title: "The effort your {program} settings choose",
                        onclick: move |_| on_effort.call(None),
                        "Default"
                    }
                    EffortButtons {
                        efforts,
                        chosen: effort,
                        on_pick: move |level| on_effort.call(Some(level)),
                    }
                }
            }
        }
    }
}

/// A page's mode menu, with "Default" where the program's settings give one.
#[component]
fn FormModeMenu(
    harness: HarnessKind,
    mode: Option<PermissionMode>,
    on_mode: EventHandler<Option<PermissionMode>>,
) -> Element {
    let modes = model_menu::modes(harness, mode);
    let default = model_menu::default_mode(harness);
    let shown = mode.or(default);
    rsx! {
        div {
            class: "popover menu mode-menu form-menu",
            onclick: move |event| event.stop_propagation(),
            if default.is_none() {
                button {
                    class: if mode.is_none() { "menu-item two-lines chosen" } else { "menu-item two-lines" },
                    aria_pressed: mode.is_none(),
                    onclick: move |_| on_mode.call(None),
                    span { "Default" }
                    span { class: "muted small", "The mode your Claude Code settings choose" }
                }
            }
            for choice in modes {
                button {
                    key: "{format::mode_label(harness, choice)}",
                    class: if shown == Some(choice) { "menu-item two-lines chosen" } else { "menu-item two-lines" },
                    aria_pressed: shown == Some(choice),
                    onclick: move |_| on_mode.call(Some(choice)),
                    span { "{format::mode_label(harness, choice)}" }
                    span { class: "muted small", "{format::mode_description(harness, choice)}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_without_a_mode_shows_the_one_the_agent_starts_in() {
        let claude_code = mode_button(HarnessKind::ClaudeCode, None);
        let codex = mode_button(HarnessKind::Codex, None);

        assert_eq!(
            claude_code,
            ("Default mode", mode_icon(PermissionMode::Default))
        );
        assert_eq!(codex, ("Auto review", mode_icon(PermissionMode::Auto)));
    }
}
