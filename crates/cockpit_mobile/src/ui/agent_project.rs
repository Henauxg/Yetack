//! The projects an agent can move to, and the name of a new one.

use cockpit_app::state::projects;
use cockpit_protocol::{AgentId, MAX_TITLE_CHARS};
use dioxus::prelude::*;

use super::agent_menu::MenuRow;
use super::composer;
use super::icons::IconKind;
use super::parts::{Button, ButtonKind};
use super::pickers::{ChoiceRow, Mark};
use super::presence::use_last;
use crate::agent_actions;
use crate::phone::Phone;
use crate::phone_state::Picker;

pub const TITLE: &str = "Project";
pub const NEW_TITLE: &str = "New project";

const NAME_FIELD_ID: &str = "project-name";

#[component]
pub fn AgentProjects(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let choices = use_memo(move || agent_actions::project_choices(&phone.state.read(), agent));
    let choices = use_last(choices()).unwrap_or_default();
    rsx! {
        for choice in choices {
            ChoiceRow {
                key: "{choice.key}",
                name: choice.name.clone(),
                mark: Mark::Swatch(choice.color),
                aside: choice.temporary.then(|| "temporary".to_owned()),
                chosen: choice.chosen,
                onclick: move |()| phone.update(|state, own| {
                    own.picker = None;
                    projects::move_agent(state, agent, &choice.key);
                }),
            }
        }
        div { class: "sheet-divider" }
        MenuRow {
            icon: IconKind::Plus,
            label: "New project…",
            onclick: move |()| phone.change_phone(|own| own.picker = Some(Picker::NewProject(agent))),
        }
    }
}

/// Makes a project under the name typed, and moves the agent to it. The field starts with the name of
/// the agent's repository or folder.
#[component]
pub fn NewProjectForm(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let suggested = use_hook(|| {
        let name = projects::suggested_name(&phone.state.peek(), agent);
        CopyValue::new(name.unwrap_or_default())
    });
    let mut text = use_signal(|| suggested.cloned());
    let unnamed = use_memo(move || text.read().trim().is_empty());
    let create = move || {
        if *unnamed.peek() {
            return;
        }
        phone.update(|state, own| {
            own.picker = None;
            projects::create_named_for(state, agent, &text.peek());
        });
    };
    rsx! {
        h2 { class: "sheet-title", "{NEW_TITLE}" }
        form {
            class: "rename-form",
            onsubmit: move |event| {
                event.prevent_default();
                create();
            },
            input {
                id: NAME_FIELD_ID,
                class: "text-field",
                r#type: "text",
                aria_label: "Project name",
                autocomplete: "off",
                maxlength: "{MAX_TITLE_CHARS}",
                // Follows the keyboard alone, as the agent's title does.
                initial_value: "{suggested.peek()}",
                onmounted: move |_| composer::focus_field(NAME_FIELD_ID.to_owned()),
                oninput: move |event: FormEvent| text.set(event.value()),
            }
            div { class: "form-buttons",
                Button { kind: ButtonKind::Plain, grow: true, onclick: move |()| phone.back(), "Cancel" }
                Button {
                    kind: ButtonKind::Primary,
                    grow: true,
                    submits: true,
                    disabled: unnamed(),
                    "Create"
                }
            }
        }
    }
}
