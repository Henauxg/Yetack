//! "Add a profile". The profile's page opens once its daemon added it, on the sign-in.

use cockpit_app::machine::MachineId;
use cockpit_app::prefs::{MAX_PROFILE_LETTERS, ProfileLetters};
use cockpit_app::state::model_servers::{self, ServerSwitch};
use cockpit_app::state::product::Product;
use cockpit_app::state::profile_cards::{
    self, ADD_LABEL, COMMAND_EXAMPLE, VARIABLES_EXAMPLE, VARIABLES_LABEL,
};
use cockpit_app::state::profiles::{self, AddProfileForm, ProfilesPage};
use cockpit_app::state::sign_in_card::Emphasis;
use cockpit_protocol::HarnessKind;
use dioxus::prelude::*;

use super::composer;
use super::fields::{DraftField, PickField};
use super::icons::IconKind;
use super::model_servers::ServerPart;
use super::parts::{AppBar, Button, ButtonKind, Callout, CalloutTone, Lead, PageFold, TextParts};
use super::pickers::{ChoiceRow, Mark, MarkView};
use super::presence::use_last;
use super::profiles::{KeyPart, Section};
use super::projects::ColorDots;
use crate::phone::Phone;
use crate::phone_state::Picker;

pub const PROGRAM_TITLE: &str = "Program";
const NAME_FIELD_ID: &str = "add-profile-name";
const FOLDER_FIELD_ID: &str = "add-profile-folder";

/// The form, also under the one that adds a server for it.
fn form_of(page: Option<&ProfilesPage>) -> Option<&AddProfileForm> {
    match page? {
        ProfilesPage::Add(form) => Some(form),
        ProfilesPage::Server(form) => form_of(Some(&form.back)),
        ProfilesPage::List(_) | ProfilesPage::Copy(_) => None,
    }
}

fn use_form(phone: Phone) -> Option<AddProfileForm> {
    let form = use_memo(move || form_of(phone.state.read().ui.pages.profiles()).cloned());
    // The form closes once the profile is added, and what shows it leaves.
    use_last(form())
}

/// Keeps the name typed, and shows the folder that follows it.
fn show_folder(folder: Option<String>) {
    if let Some(folder) = folder {
        composer::write_field(FOLDER_FIELD_ID.to_owned(), folder, None);
    }
}

#[component]
pub fn AddProfile() -> Element {
    let phone: Phone = use_context();
    let seed = use_hook(|| phone.drafts.peek().add_profile.clone());
    let Some(form) = use_form(phone) else {
        return rsx! {};
    };
    let program = form.program;
    let harness = program.harness();
    let (machine, has_programs, placeholder, servers_offered) = {
        let state = phone.state.read();
        let known = state.machines.get(form.machine);
        (
            known.map_or_else(String::new, |known| known.daemon.machine.clone()),
            profiles::programs(&state, form.machine).len() > 1,
            profile_cards::folder_placeholder(&state, form.machine, harness),
            model_servers::offered(&state, form.machine),
        )
    };
    let (can_add, name_letters) = {
        let drafts = phone.drafts.read();
        let draft = &drafts.add_profile;
        (
            profiles::can_add_profile(&form, draft),
            ProfileLetters::of_name(&draft.name),
        )
    };
    let has_server = form.model_server.is_some();
    let warning = profile_cards::asks_little(program);
    let warns = warning.is_some();
    let warning = use_last(warning).unwrap_or_default();
    let mut drafts = phone.drafts;
    rsx! {
        AppBar { title: ADD_LABEL, lead: Lead::Close }
        main { class: "page-scroll",
            div {
                class: if form.adding { "form sections resting" } else { "form sections" },
                inert: form.adding.then_some(true),
                Section {
                    if has_programs {
                        PickField {
                            label: PROGRAM_TITLE,
                            onclick: move |()| phone.change_phone(|own| own.picker = Some(Picker::ProfileProgram)),
                            MarkView { mark: Mark::Program(program) }
                            span { class: "pick-text", {profile_cards::program_choice_name(program)} }
                        }
                    }
                    PageFold { open: warns,
                        Callout { icon: IconKind::Warning, tone: CalloutTone::Plain,
                            TextParts { parts: warning }
                        }
                    }
                    div { class: "field-row",
                        DraftField {
                            label: "Name",
                            id: NAME_FIELD_ID,
                            seed: seed.name.clone(),
                            placeholder: "Work",
                            focus: true,
                            oninput: move |typed| {
                                let folder = profiles::type_profile_name(&phone.state.peek(), &mut drafts.write(), typed);
                                show_folder(folder);
                            },
                        }
                        DraftField {
                            label: "Letters",
                            seed: seed.letters.clone(),
                            placeholder: name_letters.as_str(),
                            max_length: MAX_PROFILE_LETTERS,
                            oninput: move |typed| drafts.write().add_profile.letters = typed,
                        }
                    }
                    div { class: "fl",
                        span { class: "l", "Color" }
                        ColorDots {
                            chosen: form.color,
                            onpick: move |color| phone.update(|state, _| {
                                profiles::with_add_form(state, |form| form.color = color);
                            }),
                        }
                    }
                }
                Section {
                    // A key counts on the root of a loop alone: another program's command mounts afresh.
                    for program in [program] {
                        if program.harness() == HarnessKind::Acp {
                            CommandFields { key: "{program.name()}", machine: machine.clone(), program }
                        }
                    }
                    DraftField {
                        label: "Folder on {machine}",
                        id: FOLDER_FIELD_ID,
                        seed: seed.folder.clone(),
                        mono: true,
                        placeholder,
                        oninput: move |typed| profiles::type_profile_folder(&mut drafts.write(), typed),
                    }
                    p { class: "form-hint", TextParts { parts: profile_cards::folder_hint(program) } }
                    PageFold { open: !has_server,
                        KeyPart {
                            machine: form.machine,
                            harness,
                            uses: form.use_environment,
                            note: profile_cards::new_environment_note(harness, form.use_environment),
                            onchange: move |uses| phone.update(|state, _| {
                                profiles::with_add_form(state, |form| form.use_environment = uses);
                            }),
                        }
                    }
                }
                Section { open: servers_offered,
                    FormServer { machine: form.machine, form: form.clone() }
                }
            }
            if let Some(error) = &form.error {
                p { class: "form-error page-hint", role: "alert", "{error}" }
            }
        }
        footer { class: "page-foot",
            Button { kind: ButtonKind::Plain, onclick: move |()| phone.back(), "Cancel" }
            Button {
                kind: ButtonKind::Primary,
                grow: true,
                busy: form.adding,
                disabled: !can_add,
                onclick: move |()| phone.change_with_drafts(|state, drafts| profiles::add_profile(state, drafts)),
                if form.adding { "Adding" } else { "Add the profile" }
            }
        }
    }
}

#[component]
fn FormServer(machine: MachineId, form: AddProfileForm) -> Element {
    let phone: Phone = use_context();
    let harness = form.program.harness();
    let asks = form.model_server.is_some() && model_servers::asks_about_login(harness);
    rsx! {
        ServerPart {
            machine,
            harness,
            switch: Some(ServerSwitch::of_form(&form)),
            login: asks.then_some(form.server_login),
            onswitch: move |()| phone.update(|state, own| {
                model_servers::turn_form_switch(state);
                own.follow_profiles(state);
            }),
            onlogin: move |login| phone.update(|state, _| {
                profiles::with_add_form(state, |form| form.server_login = login);
            }),
        }
    }
}

/// How the daemon runs a program of the ACP: its command and, for one the app does not know, the
/// variables that give it the profile's folder.
#[component]
fn CommandFields(machine: String, program: Product) -> Element {
    let phone: Phone = use_context();
    let seed = use_hook(|| phone.drafts.peek().add_profile.clone());
    let mut drafts = phone.drafts;
    rsx! {
        div { class: "signin-part",
            DraftField {
                label: "Command on {machine}",
                seed: seed.command.clone(),
                mono: true,
                placeholder: COMMAND_EXAMPLE,
                oninput: move |typed| drafts.write().add_profile.command = typed,
            }
            p { class: "form-hint", TextParts { parts: profile_cards::command_hint(program) } }
            if program.acp_setup().is_none() {
                DraftField {
                    label: VARIABLES_LABEL,
                    seed: seed.folder_variables.clone(),
                    mono: true,
                    placeholder: VARIABLES_EXAMPLE,
                    oninput: move |typed| drafts.write().add_profile.folder_variables = typed,
                }
            }
        }
    }
}

/// The programs that the new profile can run.
#[component]
pub fn ProgramRows() -> Element {
    let phone: Phone = use_context();
    let Some(form) = use_form(phone) else {
        return rsx! {};
    };
    let programs = profiles::programs(&phone.state.read(), form.machine);
    rsx! {
        for program in programs {
            ProgramRow {
                key: "{profile_cards::program_choice_name(program)}",
                program,
                chosen: program == form.program,
            }
        }
    }
}

#[component]
fn ProgramRow(program: Product, chosen: bool) -> Element {
    let phone: Phone = use_context();
    let detail = profile_cards::program_detail(program);
    rsx! {
        ChoiceRow {
            name: profile_cards::program_choice_name(program),
            detail: rsx! {
                span { class: if detail.emphasis == Emphasis::Code { "mono" }, "{detail.text}" }
            },
            mark: Mark::Program(program),
            chosen,
            onclick: move |()| {
                let mut folder = None;
                phone.update_form(|own, state, drafts| {
                    own.picker = None;
                    folder = profiles::pick_program(state, drafts, program);
                });
                show_folder(folder);
            },
        }
    }
}
