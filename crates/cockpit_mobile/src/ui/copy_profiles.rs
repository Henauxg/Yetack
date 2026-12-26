//! "Copy profiles": the profiles of one machine, ticked to copy to another, with what the copy does
//! with each.

use cockpit_app::state::machine_picker;
use cockpit_app::state::profile_copy::{self, CopyProfilesForm, CopyRow, INTRO, NO_TARGET, TITLE};
use cockpit_app::state::profiles::ProfilesPage;
use dioxus::prelude::*;

use super::fields::PickField;
use super::icons::{Icon, IconKind};
use super::parts::{AppBar, Button, ButtonKind, Lead};
use super::pickers::{ChoiceRow, Mark, MarkView};
use super::presence::use_last;
use super::profiles::profile_mark;
use crate::phone::Phone;
use crate::phone_state::Picker;

fn use_form(phone: Phone) -> Option<CopyProfilesForm> {
    let form = use_memo(move || match phone.state.read().ui.pages.profiles() {
        Some(ProfilesPage::Copy(form)) => Some(form.clone()),
        _ => None,
    });
    // The page shows it as it leaves.
    use_last(form())
}

#[component]
pub fn CopyProfiles() -> Element {
    let phone: Phone = use_context();
    let Some(form) = use_form(phone) else {
        return rsx! {};
    };
    let from = form.back.machine;
    let (view, marks) = {
        let state = phone.state.read();
        let view = profile_copy::view(&state, &form);
        let marks: Vec<Mark> = view
            .rows
            .iter()
            .map(|row| profile_mark(&state, from, row.label.id))
            .collect();
        (view, marks)
    };
    let has_target = form.to.is_some();
    rsx! {
        AppBar { title: TITLE, lead: Lead::Back }
        main { class: "page-scroll",
            div { class: "profile-cards",
                p { class: "form-hint list-hint", "{INTRO}" }
                div { class: "field-row copy-machines",
                    div { class: "fl",
                        span { class: "l", "From" }
                        span { class: "copy-from",
                            MarkView { mark: Mark::Server }
                            span { class: "pick-text", "{view.from.name}" }
                        }
                    }
                    PickField {
                        label: "To",
                        onclick: move |()| phone.change_phone(|own| own.picker = Some(Picker::CopyTarget)),
                        MarkView { mark: Mark::Server }
                        span { class: "pick-text",
                            if has_target {
                                "{view.to}"
                            } else {
                                "{machine_picker::NO_PICK}"
                            }
                        }
                    }
                }
                if view.lacks_target {
                    p { class: "form-hint list-hint", "{NO_TARGET}" }
                }
                for (row , mark) in view.rows.into_iter().zip(marks) {
                    CopyRowView { key: "{row.label.id.get()}", row, mark, to: view.to.clone() }
                }
            }
        }
        footer { class: "page-foot",
            Button { kind: ButtonKind::Plain, onclick: move |()| phone.back(), "Cancel" }
            Button {
                kind: ButtonKind::Primary,
                grow: true,
                disabled: !view.can_copy,
                onclick: move |()| phone.change(|state, own| own.copy_profiles(state)),
                "{view.copy_label}"
            }
        }
    }
}

/// A profile, its tick, and what the copy does with it on the machine `to`.
#[component]
fn CopyRowView(row: CopyRow, mark: Mark, to: String) -> Element {
    let phone: Phone = use_context();
    let profile = row.label.id;
    rsx! {
        article { class: "machine-card",
            button {
                class: "copy-row",
                r#type: "button",
                role: "checkbox",
                aria_checked: row.ticked,
                disabled: !row.what.can_copy(),
                onclick: move |_| phone.update(|state, _| profile_copy::toggle(state, profile)),
                span { class: "copy-box", aria_hidden: true,
                    Icon { kind: IconKind::Check, size: 15 }
                }
                MarkView { mark }
                span { class: "choice-text",
                    span { class: "choice-name",
                        "{row.label.name}"
                        if profile.is_default() {
                            span { class: "tag", "Default" }
                        }
                    }
                    span { class: "choice-sub", {profile_copy::note(&row, &to)} }
                }
            }
        }
    }
}

/// The machines that the profiles can go to.
#[component]
pub fn CopyTargets() -> Element {
    let phone: Phone = use_context();
    let Some(form) = use_form(phone) else {
        return rsx! {};
    };
    let targets = profile_copy::targets(&phone.state.read(), form.back.machine);
    rsx! {
        for option in targets {
            ChoiceRow {
                key: "{option.machine.get()}",
                name: option.name.name,
                mark: Mark::Server,
                aside: option.blocked.map(str::to_owned),
                disabled: option.blocked.is_some(),
                chosen: Some(option.machine) == form.to,
                onclick: move |()| phone.update(|state, own| {
                    own.pick_copy_target(state, option.machine);
                }),
            }
        }
    }
}
