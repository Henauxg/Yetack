//! The menus of the new agent form, which slide up as the other menus do: the machine, the profile,
//! the project, the model with its effort, and the mode.

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::folder_field::FieldOwner;
use cockpit_app::state::model_menu::{self, ModelMenu};
use cockpit_app::state::new_agent_form::{AUTOMATIC, FormProjects};
use cockpit_app::state::profiles::{self, ProfileChoice};
use cockpit_app::state::{FormMenu, NewAgentForm, actions, claude_defaults, machine_picker};
use cockpit_protocol::Effort;
use dioxus::prelude::*;

use super::agent_menu::MenuRow;
use super::composer;
use super::icons::IconKind;
use super::pickers::{ChoiceRow, Mark};
use super::presence::use_last;
use super::profiles::profile_mark;
use crate::phone::{Clock, Phone};

pub fn title(menu: FormMenu) -> &'static str {
    match menu {
        FormMenu::Machine => "Machine",
        FormMenu::Profile => "Profile",
        FormMenu::Project => "Project",
        FormMenu::Model => "Model",
        FormMenu::Mode => "Permission mode",
    }
}

#[component]
pub fn FormChoices(menu: FormMenu) -> Element {
    let phone: Phone = use_context();
    let form = phone.state.read().ui.pages.new_agent().cloned();
    // The form may close under its menu, which goes on showing its rows as it leaves.
    let Some(form) = use_last(form) else {
        return rsx! {};
    };
    match menu {
        FormMenu::Machine => rsx! { MachineRows { form } },
        FormMenu::Profile => rsx! { ProfileRows { form } },
        FormMenu::Project => rsx! { ProjectRows { form } },
        FormMenu::Model => rsx! { ModelRows { form } },
        FormMenu::Mode => rsx! { ModeRows { form } },
    }
}

/// The machines, and why one of them cannot be picked.
#[component]
fn MachineRows(form: NewAgentForm) -> Element {
    let phone: Phone = use_context();
    let options = machine_picker::all_options(&phone.state.read());
    rsx! {
        for option in options {
            ChoiceRow {
                key: "{option.machine.get()}",
                name: option.name.name,
                mark: Mark::Server,
                aside: option.blocked.or(option.note).map(str::to_owned),
                disabled: option.blocked.is_some(),
                chosen: option.machine == form.machine,
                onclick: move |()| phone.update_form(|own, state, drafts| {
                    actions::pick_new_agent_machine(state, drafts, option.machine);
                    own.close_form_menu(state);
                }),
            }
        }
    }
}

/// The profiles with what is left of their plans, under their program when there are several.
#[component]
fn ProfileRows(form: NewAgentForm) -> Element {
    let phone: Phone = use_context();
    let Clock(clock) = use_context();
    // The menu is open for a moment: the time as it opens is enough.
    let now = use_hook(|| *clock.peek());
    let (groups, picked) = {
        let state = phone.state.read();
        let choices = profiles::choices(&state, form.machine, now);
        (
            profiles::by_program(choices, |choice| choice.program),
            profiles::new_agent_profile(&state, &form),
        )
    };
    let several_programs = groups.len() > 1;
    rsx! {
        for (program , choices) in groups {
            if several_programs {
                h2 { key: "{program.name()}", class: "sheet-title", "{program.name()}" }
            }
            for choice in choices {
                ProfileRow {
                    key: "{choice.label.id.get()}",
                    machine: form.machine,
                    chosen: choice.label.id == picked,
                    choice,
                }
            }
        }
        div { class: "sheet-divider" }
        MenuRow {
            icon: IconKind::Pencil,
            label: "Manage profiles",
            onclick: move |()| phone.update(|state, own| {
                own.close_form_menu(state);
                own.open_profiles(state, form.machine);
            }),
        }
    }
}

#[component]
fn ProfileRow(machine: MachineId, choice: ProfileChoice, chosen: bool) -> Element {
    let phone: Phone = use_context();
    let ProfileChoice {
        label,
        program,
        detail,
    } = choice;
    let mark = profile_mark(&phone.state.read(), machine, label.id);
    rsx! {
        ChoiceRow {
            name: label.name,
            detail: rsx! {
                for part in detail.parts(program.harness()) {
                    span { class: if part.warns { "warns" }, "{part.text}" }
                }
            },
            mark,
            chosen,
            onclick: move |()| phone.update_form(|own, state, drafts| {
                profiles::pick_new_agent_profile(state, drafts, label.id);
                own.close_form_menu(state);
            }),
        }
    }
}

/// "Automatic", then the projects the agent can join.
#[component]
fn ProjectRows(form: NewAgentForm) -> Element {
    let phone: Phone = use_context();
    let projects = {
        let drafts = phone.drafts.read();
        let folder = drafts.folder(FieldOwner::NewAgent).trim();
        FormProjects::new(&phone.state.read(), &form, folder)
    };
    let automatic_note = projects.automatic_note();
    let picked = projects.picked.map(|project| project.key);
    rsx! {
        ChoiceRow {
            name: AUTOMATIC,
            sub: automatic_note,
            mark: Mark::None,
            chosen: picked.is_none(),
            onclick: move |()| phone.update_form(|own, state, _| {
                actions::with_new_agent_form(state, |form| form.project = None);
                own.close_form_menu(state);
            }),
        }
        for project in projects.targets {
            ChoiceRow {
                key: "{project.key}",
                name: project.name.clone(),
                mark: Mark::Swatch(project.color),
                aside: project.temporary.then(|| "temporary".to_owned()),
                chosen: picked.as_ref() == Some(&project.key),
                onclick: move |()| {
                    let key = project.key.clone();
                    phone.update_form(|own, state, drafts| {
                        actions::pick_new_agent_project(state, drafts, key);
                        own.close_form_menu(state);
                    });
                },
            }
        }
    }
}

/// The models with "Default", then the efforts, whose picks leave the menu open.
#[component]
fn ModelRows(form: NewAgentForm) -> Element {
    let phone: Phone = use_context();
    let (menu, defaults) = {
        let state = phone.state.read();
        let profile = profiles::new_agent_profile(&state, &form);
        (
            ModelMenu::of(&state, form.machine, profile),
            claude_defaults::shown(&state, &form),
        )
    };
    let model = form.model.as_deref();
    let current = model
        .and_then(|model| menu.chosen(model))
        .map(|choice| choice.model.clone());
    let efforts = menu.efforts(model);
    let has_efforts = !efforts.is_empty();
    let pick = move |model: Option<String>| {
        phone.update_form(|own, state, drafts| {
            actions::pick_new_agent_model(state, drafts, model);
            own.close_form_menu(state);
        });
    };
    rsx! {
        ChoiceRow {
            name: "Default",
            sub: defaults.model_source(menu.product),
            mark: Mark::None,
            chosen: model.is_none(),
            onclick: move |()| pick(None),
        }
        if let Some(note) = menu.listing_note() {
            div { class: "sheet-empty", role: "status", "{note}" }
        }
        for choice in menu.models {
            ChoiceRow {
                key: "{choice.model}",
                name: choice.label.clone(),
                mark: Mark::None,
                chosen: current.as_ref() == Some(&choice.model),
                onclick: move |()| pick(Some(choice.model.clone())),
            }
        }
        if has_efforts {
            h2 { class: "sheet-title divided",
                "Effort"
                if let Some(note) = defaults.effort_note() {
                    span { class: "title-note", "{note.before}{note.level}{note.after}" }
                }
            }
            Efforts { efforts, chosen: form.effort }
        }
    }
}

/// "Default", then the levels, in rows of three.
#[component]
fn Efforts(efforts: Vec<Effort>, chosen: Option<Effort>) -> Element {
    let phone: Phone = use_context();
    let choices = std::iter::once(None).chain(efforts.into_iter().map(Some));
    rsx! {
        div {
            class: "segmented effort-row two-rows",
            role: "group",
            aria_label: "Effort",
            for effort in choices {
                button {
                    key: "{effort.map_or(\"Default\", format::effort_label)}",
                    class: if effort == chosen { "segment chosen" } else { "segment" },
                    r#type: "button",
                    aria_pressed: effort == chosen,
                    aria_label: effort.map_or("Default", format::effort_label),
                    onclick: move |_| phone.update(|state, _| {
                        actions::with_new_agent_form(state, |form| form.effort = effort);
                    }),
                    {effort.map_or("Default", format::effort_short_label)}
                }
            }
        }
    }
}

/// The modes with what each does, and "Default" where the program's settings give one.
#[component]
fn ModeRows(form: NewAgentForm) -> Element {
    let phone: Phone = use_context();
    let harness = {
        let state = phone.state.read();
        let profile = profiles::new_agent_profile(&state, &form);
        profiles::harness(&state, form.machine, profile)
    };
    let default = model_menu::default_mode(harness);
    let shown = form.mode.or(default);
    let pick = move |mode| {
        phone.update_form(|own, state, _| {
            actions::with_new_agent_form(state, |form| form.mode = mode);
            own.close_form_menu(state);
        });
    };
    rsx! {
        if default.is_none() {
            ChoiceRow {
                name: "Default",
                sub: model_menu::DEFAULT_MODE_NOTE,
                mark: Mark::Icon(composer::mode_icon(shown.unwrap_or_default())),
                chosen: form.mode.is_none(),
                onclick: move |()| pick(None),
            }
        }
        for mode in model_menu::modes(harness, form.mode) {
            ChoiceRow {
                key: "{format::mode_label(harness, mode)}",
                name: format::mode_label(harness, mode),
                sub: format::mode_description(harness, mode),
                mark: Mark::Icon(composer::mode_icon(mode)),
                chosen: shown == Some(mode),
                onclick: move |()| pick(Some(mode)),
            }
        }
    }
}
