//! The "Copy accounts" dialog: the accounts of one machine, ticked to copy to another, with what
//! the copy does with each.

use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::state::account_copy::{self, CopyAccountsForm, CopyRow};
use crate::state::accounts::AccountsView;
use crate::state::machines::MachineName;
use crate::ui::accounts::color_style;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machines::machine_choices;

#[component]
pub fn CopyAccountsDialog(form: CopyAccountsForm) -> Element {
    let cockpit: Cockpit = use_context();
    let CopyAccountsForm {
        back: AccountsView { machine: from, .. },
        to,
        ..
    } = form;
    let (from_name, to_name, targets, rows) = {
        let state = cockpit.state.read();
        let name = |machine| {
            state
                .machines
                .get(machine)
                .map(|known| MachineName::new(machine, known).name)
                .unwrap_or_default()
        };
        let targets: Vec<_> = machine_choices(&state, to.unwrap_or(from))
            .into_iter()
            .filter(|choice| choice.machine != from)
            .map(|choice| {
                let takes = account_copy::takes_accounts(&state, choice.machine);
                (choice, takes)
            })
            .collect();
        let to_name = to.map(name).unwrap_or_default();
        (
            name(from),
            to_name,
            targets,
            account_copy::rows(&state, &form),
        )
    };
    let count = rows.iter().filter(|row| row.ticked).count();
    let target_answers = targets
        .iter()
        .any(|(choice, takes)| choice.chosen && *takes);
    let copy_label = match count {
        1 => "Copy 1 account".to_owned(),
        count => format!("Copy {count} accounts"),
    };
    let close = move |_| cockpit.update(|state| state.ui.close_dialog());
    rsx! {
        div {
            class: "dialog accounts copy-accounts",
            role: "dialog",
            aria_label: "Copy accounts",
            tabindex: "-1",
            onmounted: move |event| async move {
                // The dialog may have closed already: nothing to focus then.
                let _ = event.data().set_focus(true).await;
            },
            onclick: move |event| event.stop_propagation(),
            div { class: "dialog-head",
                h2 { "Copy accounts" }
                button { class: "icon-button small", aria_label: "Close", onclick: close,
                    Icon { kind: IconKind::Close, size: 14 }
                }
            }
            div { class: "dialog-body",
                span { class: "dialog-note",
                    "Copies {from_name}'s accounts to another machine: their names, colors, order and how they sign in. Logins stay on each machine: sign each new account in there, with the command its card shows."
                }
                div { class: "field-group",
                    span { class: "field-label", id: "copy-accounts-to", "To" }
                    div { class: "machine-choice", role: "radiogroup", aria_labelledby: "copy-accounts-to",
                        for (choice, takes) in targets {
                            {
                                let picked = choice.machine;
                                rsx! {
                                    button {
                                        key: "{choice.name}",
                                        class: if choice.chosen { "machine-option checked" } else { "machine-option" },
                                        role: "radio",
                                        aria_checked: choice.chosen,
                                        disabled: !takes,
                                        title: if !takes { "Its daemon does not answer, or is older than accounts" },
                                        onclick: move |_| cockpit.update(|state| account_copy::pick_target(state, picked)),
                                        Icon { kind: choice.icon, size: 13 }
                                        "{choice.name}"
                                    }
                                }
                            }
                        }
                    }
                }
                if to.is_none() {
                    span { class: "dialog-note", "No other machine answers with accounts yet." }
                }
                div { class: "acct-list",
                    for row in rows {
                        CopyRowView { key: "{row.label.id.get()}", row, to_name: to_name.clone() }
                    }
                }
            }
            div { class: "dialog-footer row",
                button {
                    class: "button",
                    onclick: move |_| cockpit.update(account_copy::back),
                    "Back"
                }
                span { class: "spacer" }
                button {
                    class: "button primary",
                    disabled: count == 0 || !target_answers,
                    onclick: move |_| cockpit.change(account_copy::copy),
                    "{copy_label}"
                }
            }
        }
    }
}

/// An account, its tick, and what the copy does with it on `to_name`.
#[component]
fn CopyRowView(row: CopyRow, to_name: String) -> Element {
    let cockpit: Cockpit = use_context();
    let account = row.label.id;
    let note = account_copy::note(&row, &to_name);
    let there = !row.what.can_copy();
    rsx! {
        label {
            class: if there { "check-row acct-card copy-row already" } else { "check-row acct-card copy-row" },
            style: color_style(row.label.color),
            input {
                r#type: "checkbox",
                checked: row.ticked,
                disabled: there,
                onchange: move |_| cockpit.update(|state| account_copy::toggle(state, account)),
            }
            span { class: "check-text",
                span { class: "copy-row-head",
                    span { class: "acct-swatch", aria_hidden: true }
                    b {
                        "{row.label.name}"
                        if account.is_default() {
                            span { class: "default-tag", "Default" }
                        }
                    }
                }
                span { class: "muted small", "{note}" }
            }
        }
    }
}
