//! The "Copy accounts" page: the accounts of one machine, ticked to copy to another, with what
//! the copy does with each.

use cockpit_app::state::account_copy::{self, CopyAccountsForm, CopyRow};
use cockpit_app::state::accounts::AccountsView;
use cockpit_app::state::machine_picker;
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::pages::{self, PageKey};
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::ui::accounts::color_style;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machine_picker::MachinePicker;

const TARGET_ID: &str = "copy-accounts-to";

#[component]
pub fn CopyAccountsPage(form: CopyAccountsForm) -> Element {
    let cockpit: Cockpit = use_context();
    let CopyAccountsForm {
        back: AccountsView { machine: from, .. },
        to,
        menu,
        ..
    } = form;
    let (from_name, to_name, targets, rows) = {
        let state = cockpit.state.read();
        let name = |machine| MachineName::of(&state, machine).name;
        let targets: Vec<_> = machine_picker::all_options(&state)
            .into_iter()
            .filter(|option| option.machine != from)
            .map(|option| {
                let takes = account_copy::takes_accounts(&state, option.machine);
                option.or_blocked((!takes).then_some("older than accounts"))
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
        .any(|option| Some(option.machine) == to && option.blocked.is_none());
    let copy_label = match count {
        1 => "Copy 1 account".to_owned(),
        count => format!("Copy {count} accounts"),
    };
    let close = move |_| cockpit.update(|state| pages::close(state, PageKey::Accounts));
    let close_menu = move || {
        if menu {
            cockpit.update(account_copy::close_menu);
        }
    };
    rsx! {
        div {
            class: "page-form accounts copy-accounts",
            role: "region",
            aria_label: "Copy accounts",
            tabindex: "-1",
            onmounted: move |event| async move {
                // The page may have closed already: nothing to focus then.
                let _ = event.data().set_focus(true).await;
            },
            onclick: move |event| {
                event.stop_propagation();
                close_menu();
            },
            div { class: "page-head",
                h2 { "Copy accounts" }
                button { class: "icon-button small", aria_label: "Close", onclick: close,
                    Icon { kind: IconKind::Close, size: 14 }
                }
            }
            div {
                class: "page-body",
                // An open dropdown would stay behind.
                onscroll: move |_| close_menu(),
                span { class: "page-note",
                    "Copies {from_name}'s accounts to another machine: their names, colors, order and how they sign in. Logins stay on each machine: sign each new account in there, with the command its card shows."
                }
                div { class: "field-group",
                    span { class: "field-label", "To" }
                    MachinePicker {
                        id: TARGET_ID,
                        options: targets,
                        picked: to,
                        open: menu,
                        on_toggle: move |()| cockpit.update(account_copy::toggle_menu),
                        on_pick: move |picked| {
                            cockpit.update(|state| account_copy::pick_target(state, picked));
                        },
                    }
                }
                if to.is_none() {
                    span { class: "page-note", "No other machine answers with accounts yet." }
                }
                div { class: "acct-list",
                    for row in rows {
                        CopyRowView { key: "{row.label.id.get()}", row, to_name: to_name.clone() }
                    }
                }
            }
            div { class: "page-footer row",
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
