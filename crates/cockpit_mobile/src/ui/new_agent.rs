//! The new agent form: the desktop's, on a screen of its own. It starts an agent in a folder, or
//! resumes a past session (`ui/resume_session.rs`).

use std::path::PathBuf;

use cockpit_app::state::folder_field::FieldOwner;
use cockpit_app::state::model_menu::{self, ModelMenu};
use cockpit_app::state::new_agent_form::{self, AUTOMATIC, FormProjects};
use cockpit_app::state::profiles::{self, ProfileLabel};
use cockpit_app::state::{
    AppState, FormMenu, NewAgentForm, NewAgentTab, actions, claude_defaults, machine_picker,
};
use cockpit_app::{format, path_style};
use cockpit_protocol::MAX_TITLE_CHARS;
use dioxus::prelude::*;

use super::attachments::{AttachButton, AttachmentList};
use super::composer;
use super::dictation::{self, ListeningBar, MicButton, SpokenText};
use super::icons::{Icon, IconKind};
use super::parts::{AppBar, Button, ButtonKind, Lead};
use super::pickers::{Mark, MarkView};
use super::presence::use_last;
use super::resume_session::ResumeSession;
use super::slash_list::{FirstSlashButton, FirstSlashList};
use crate::dictation::Field;
use crate::message_images::MessageTo;
use crate::new_agent;
use crate::phone::Phone;
use crate::phone_state::Screen;

#[component]
pub fn NewAgent() -> Element {
    let phone: Phone = use_context();
    let form = phone.state.read().ui.pages.new_agent().cloned();
    // The form closes as its agent starts, and the screen goes on showing it as it leaves.
    let Some(form) = use_last(form) else {
        return rsx! {};
    };
    let tab = form.tab;
    rsx! {
        AppBar { title: "New agent", lead: Lead::Close }
        div { class: "top-tabs", role: "tablist", aria_label: "How to start",
            for (kind , label) in [
                (NewAgentTab::Start, "Start in a folder"),
                (NewAgentTab::Resume, "Resume a session"),
            ]
            {
                button {
                    key: "{label}",
                    class: if tab == kind { "top-tab chosen" } else { "top-tab" },
                    r#type: "button",
                    role: "tab",
                    aria_selected: tab == kind,
                    onclick: move |_| phone.update(|state, _| {
                        actions::with_new_agent_form(state, |form| form.tab = kind);
                    }),
                    "{label}"
                }
            }
        }
        match tab {
            NewAgentTab::Start => rsx! {
                StartForm { form }
            },
            NewAgentTab::Resume => rsx! {
                ResumeSession { form }
            },
        }
    }
}

/// The machine and the profile, which both tabs use. Each shows once there is a choice.
#[component]
pub fn FormTarget(form: NewAgentForm) -> Element {
    let phone: Phone = use_context();
    let (machine, profile) = target(&phone.state.read(), &form);
    if machine.is_none() && profile.is_none() {
        return rsx! {};
    }
    rsx! {
        div { class: "field-row",
            if let Some(machine) = machine {
                PickField { label: "Machine", menu: FormMenu::Machine,
                    MarkView { mark: Mark::Server }
                    span { class: "pick-text", "{machine}" }
                }
            }
            if let Some(profile) = profile {
                PickField { label: "Profile", menu: FormMenu::Profile,
                    MarkView { mark: Mark::Profile(profile.color) }
                    span { class: "pick-text", "{profile.name}" }
                }
            }
        }
    }
}

fn target(state: &AppState, form: &NewAgentForm) -> (Option<String>, Option<ProfileLabel>) {
    let machine = (!machine_picker::all_options(state).is_empty())
        .then(|| state.machines.get(form.machine))
        .flatten()
        .map(|known| known.daemon.machine.clone());
    let profile = profiles::shows_labels(state, form.machine)
        .then(|| {
            let id = profiles::new_agent_profile(state, form);
            profiles::label_of(state, form.machine, id)
        })
        .flatten();
    (machine, profile)
}

/// A field whose tap opens one of the form's menus.
#[component]
fn PickField(label: String, menu: FormMenu, children: Element) -> Element {
    let phone: Phone = use_context();
    rsx! {
        div { class: "fl",
            span { class: "l", aria_hidden: true, "{label}" }
            button {
                class: "text-field pick-field",
                r#type: "button",
                aria_haspopup: "dialog",
                onclick: move |_| open_menu(phone, menu),
                span { class: "visually-hidden", "{label}: " }
                {children}
                Icon { kind: IconKind::ChevronDown, size: 14 }
            }
        }
    }
}

/// The project picked, or the one the folder gives.
#[component]
fn ProjectField(projects: FormProjects) -> Element {
    rsx! {
        PickField { label: "Project", menu: FormMenu::Project,
            if let Some(picked) = projects.picked {
                MarkView { mark: Mark::Swatch(picked.color) }
                span { class: "pick-text", "{picked.name}" }
            } else {
                span { class: "pick-text",
                    "{AUTOMATIC}"
                    if let Some(automatic) = projects.automatic {
                        span { class: "pick-aside", " {automatic.name}" }
                    }
                }
            }
        }
    }
}

fn open_menu(phone: Phone, menu: FormMenu) {
    phone.update_form(|own, state, drafts| own.open_form_menu(state, drafts, menu));
}

/// A path on one line: its parent gives way first, since its end tells folders apart.
#[component]
pub fn FolderPath(folder: PathBuf) -> Element {
    let (parent, name) = path_style::parent_and_name(&folder);
    rsx! {
        span { class: "folder-path mono", title: "{path_style::shown(&folder)}",
            span { class: "folder-parent", "{parent}" }
            span { class: "folder-name", "{name}" }
        }
    }
}

#[component]
fn StartForm(form: NewAgentForm) -> Element {
    let phone: Phone = use_context();
    // Typing changes the drafts alone, and draws only what reads them here.
    let folder = use_memo(move || {
        let drafts = phone.drafts.read();
        drafts.folder(FieldOwner::NewAgent).trim().to_owned()
    });
    let name = use_memo(move || {
        let drafts = phone.drafts.read();
        let prompt = &drafts.new_agent.prompt.text;
        new_agent_form::default_name(prompt, drafts.folder(FieldOwner::NewAgent))
    });
    let typed = use_hook(|| {
        let drafts = phone.drafts.peek();
        (
            drafts.new_agent.name.clone(),
            drafts.new_agent.prompt.text.clone(),
        )
    });
    let (projects, machine) = {
        let state = phone.state.read();
        let known = state.machines.get(form.machine);
        (
            FormProjects::new(&state, &form, &folder.read()),
            known.map_or_else(String::new, |known| known.daemon.machine.clone()),
        )
    };
    // The message would leave without the images the page still reads.
    let attaching = phone.phone.read().is_attaching(MessageTo::NewAgent);
    let can_start = new_agent::can_start(&form, &folder.read()) && !attaching;
    let starting = form.starting;
    let dictated = dictation::use_dictated(phone, &Field::FirstMessage);
    rsx! {
        main { class: "page-scroll",
            div {
                class: if starting { "form resting" } else { "form" },
                // The start took what the form holds: a change would be lost.
                inert: starting.then_some(true),
                div { class: "form-fields",
                    FormTarget { form: form.clone() }
                    if !projects.targets.is_empty() {
                        ProjectField { projects }
                    }
                    div { class: "fl",
                        span { class: "l", aria_hidden: true, "Folder on {machine}" }
                        button {
                            class: if form.error.is_some() { "text-field pick-field wrong" } else { "text-field pick-field" },
                            r#type: "button",
                            onclick: move |_| phone.open(Screen::NewAgentFolder),
                            span { class: "visually-hidden", "Folder on {machine}: " }
                            if folder.read().is_empty() {
                                span { class: "pick-text none", "Pick a folder" }
                            } else {
                                FolderPath { folder: PathBuf::from(folder()) }
                            }
                            Icon { kind: IconKind::ChevronRight, size: 14 }
                        }
                        if let Some(error) = &form.error {
                            p { class: "form-error", role: "alert", "{error}" }
                        }
                    }
                    label { class: "fl",
                        span { class: "l", "Name" }
                        input {
                            class: "text-field",
                            r#type: "text",
                            maxlength: "{MAX_TITLE_CHARS}",
                            placeholder: "{name}",
                            initial_value: "{typed.0}",
                            oninput: move |event: FormEvent| {
                                let mut drafts = phone.drafts;
                                drafts.write().new_agent.name = event.value();
                            },
                        }
                    }
                    // A command picked there would change the text the words go into.
                    if !dictated.tools {
                        FirstSlashList {}
                    }
                }
                div {
                    class: "composer",
                    class: if dictated.tools { "listening" },
                    AttachmentList { to: MessageTo::NewAgent }
                    textarea {
                        id: Field::FirstMessage.id(),
                        class: "composer-input first-message",
                        aria_label: "First message",
                        placeholder: "What should the agent do?",
                        initial_value: "{typed.1}",
                        hidden: dictated.text,
                        oninput: move |event: FormEvent| {
                            let mut drafts = phone.drafts;
                            drafts.write().new_agent.prompt.text = event.value();
                        },
                    }
                    SpokenText { field: Field::FirstMessage, class: "composer-input first-message" }
                    if dictated.tools {
                        ListeningBar { field: Field::FirstMessage }
                    } else {
                        PromptTools { form: form.clone() }
                    }
                }
                p { class: "form-hint", "The message is optional: the agent can wait for it." }
            }
        }
        footer { class: "page-foot",
            Button {
                kind: ButtonKind::Plain,
                onclick: move |()| phone.update(|state, own| own.cancel_new_agent(state)),
                "Cancel"
            }
            Button {
                kind: ButtonKind::Primary,
                grow: true,
                busy: starting,
                disabled: !can_start,
                onclick: move |()| {
                    phone.keep_dictation();
                    phone.change_with_drafts(|state, drafts| actions::start_agent(state, drafts));
                },
                if starting { "Starting" } else { "Start the agent" }
            }
        }
    }
}

/// The model with its effort, and the mode, under the first message.
#[component]
fn PromptTools(form: NewAgentForm) -> Element {
    let phone: Phone = use_context();
    let (model, effort, harness) = {
        let state = phone.state.read();
        let profile = profiles::new_agent_profile(&state, &form);
        let menu = ModelMenu::of(&state, form.machine, profile);
        let effort = claude_defaults::shown(&state, &form).shown_effort(form.effort);
        (
            menu.form_label(form.model.as_deref()),
            effort.map(format::effort_label).unwrap_or_default(),
            menu.product.harness(),
        )
    };
    let mode = model_menu::form_mode_label(harness, form.mode);
    let shown_mode = form.mode.or(model_menu::default_mode(harness));
    let mode_icon = composer::mode_icon(shown_mode.unwrap_or_default());
    rsx! {
        div { class: "composer-tools",
            AttachButton { to: MessageTo::NewAgent }
            FirstSlashButton {}
            button {
                class: "menu-button model",
                r#type: "button",
                aria_haspopup: "dialog",
                aria_label: "Model: {model} {effort}",
                onclick: move |_| open_menu(phone, FormMenu::Model),
                span { class: "menu-label",
                    "{model}"
                    if !effort.is_empty() {
                        span { class: "pick-aside", " {effort}" }
                    }
                }
                Icon { kind: IconKind::ChevronDown, size: 14 }
            }
            button {
                class: "menu-button",
                r#type: "button",
                aria_haspopup: "dialog",
                aria_label: "Mode: {mode}",
                onclick: move |_| open_menu(phone, FormMenu::Mode),
                Icon { kind: mode_icon, size: 15 }
                span { class: "menu-label", "{mode}" }
                Icon { kind: IconKind::ChevronDown, size: 14 }
            }
            span { class: "spacer" }
            MicButton { field: Field::FirstMessage }
        }
    }
}
