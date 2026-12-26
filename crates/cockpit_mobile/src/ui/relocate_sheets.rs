//! The menus of the page that forks or moves a conversation: the machine and the profile it goes
//! to.

use cockpit_app::state::{RelocateForm, RelocateMenu, relocate};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::pickers::{ChoiceRow, Mark};
use super::presence::use_last;
use super::profiles::profile_mark;
use crate::phone::Phone;

/// The words beside the machine or the profile the agent has now.
const OWN: &str = "this agent’s";

pub fn title(menu: RelocateMenu) -> &'static str {
    match menu {
        RelocateMenu::Machine => "Machine",
        RelocateMenu::Profile => "Profile",
    }
}

#[component]
pub fn RelocateChoices(agent: AgentId, menu: RelocateMenu) -> Element {
    let phone: Phone = use_context();
    let form = phone.state.read().ui.pages.relocate(agent).cloned();
    // The page may close under its menu, which goes on showing its rows as it leaves.
    let Some(form) = use_last(form) else {
        return rsx! {};
    };
    match menu {
        RelocateMenu::Machine => rsx! { MachineRows { form } },
        RelocateMenu::Profile => rsx! { ProfileRows { form } },
    }
}

#[component]
fn MachineRows(form: RelocateForm) -> Element {
    let phone: Phone = use_context();
    let agent = form.agent;
    let options = relocate::machines(&phone.state.read(), agent);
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
                    relocate::pick_machine(state, drafts, option.machine, agent);
                    own.picker = None;
                }),
            }
        }
    }
}

#[component]
fn ProfileRows(form: RelocateForm) -> Element {
    let phone: Phone = use_context();
    let agent = form.agent;
    let choices: Vec<_> = {
        let state = phone.state.read();
        let choices = relocate::profile_choices(&state, &form).into_iter();
        choices
            .map(|choice| (profile_mark(&state, form.machine, choice.label.id), choice))
            .collect()
    };
    rsx! {
        for (mark , choice) in choices {
            ChoiceRow {
                key: "{choice.label.id.get()}",
                name: choice.label.name,
                mark,
                aside: choice.blocked.or(choice.own.then_some(OWN)).map(str::to_owned),
                disabled: choice.blocked.is_some(),
                chosen: Some(choice.label.id) == form.profile,
                onclick: move |()| phone.update(|state, own| {
                    relocate::pick_profile(state, choice.label.id, agent);
                    own.picker = None;
                }),
            }
        }
    }
}
