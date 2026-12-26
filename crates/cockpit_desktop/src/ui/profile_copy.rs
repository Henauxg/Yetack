//! The "Copy profiles" page: the profiles of one machine, ticked to copy to another, with what
//! the copy does with each.

use cockpit_app::state::profile_copy::{
    self, CopyProfilesForm, CopyRow, CopyView, INTRO, NO_TARGET, TITLE,
};
use cockpit_app::state::profiles::ProfilesView;
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::ui::icons::Icon;
use crate::ui::machine_picker::MachinePicker;
use crate::ui::machines::machine_icon;
use crate::ui::profiles::color_style;

const TARGET_ID: &str = "copy-profiles-to";

#[component]
pub fn CopyProfilesPage(form: CopyProfilesForm) -> Element {
    let cockpit: Cockpit = use_context();
    let CopyProfilesForm {
        back: ProfilesView { machine: from, .. },
        to,
        menu,
        ..
    } = form;
    let (view, targets) = {
        let state = cockpit.state.read();
        (
            profile_copy::view(&state, &form),
            profile_copy::targets(&state, from),
        )
    };
    let CopyView {
        from: from_name,
        to: to_name,
        lacks_target,
        rows,
        copy_label,
        can_copy,
    } = view;
    let close_menu = move || {
        if menu {
            cockpit.update(profile_copy::close_menu);
        }
    };
    rsx! {
        div {
            class: "page-form profiles copy-profiles",
            role: "region",
            aria_label: TITLE,
            tabindex: "-1",
            onmounted: move |event| async move {
                // The page may have closed already: nothing to focus then.
                let _ = event.data().set_focus(true).await;
            },
            onclick: move |_| close_menu(),
            div { class: "page-head",
                h2 { "{TITLE}" }
            }
            div {
                class: "page-body",
                // An open dropdown would stay behind.
                onscroll: move |_| close_menu(),
                span { class: "page-note", "{INTRO}" }
                div { class: "copy-machines",
                    div { class: "field-group",
                        span { class: "field-label", "From" }
                        span { class: "copy-from",
                            Icon { kind: machine_icon(from_name.local), size: 13 }
                            span { class: "name-badge-text", "{from_name.name}" }
                        }
                    }
                    div { class: "field-group",
                        span { class: "field-label", "To" }
                        MachinePicker {
                            id: TARGET_ID,
                            options: targets,
                            picked: to,
                            open: menu,
                            on_toggle: move |()| cockpit.update(profile_copy::toggle_menu),
                            on_pick: move |picked| {
                                cockpit.update(|state| profile_copy::pick_target(state, picked));
                            },
                        }
                    }
                }
                if lacks_target {
                    span { class: "page-note", "{NO_TARGET}" }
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
                    onclick: move |_| cockpit.update(profile_copy::back),
                    "Back"
                }
                span { class: "spacer" }
                button {
                    class: "button primary",
                    disabled: !can_copy,
                    onclick: move |_| cockpit.change(profile_copy::copy),
                    "{copy_label}"
                }
            }
        }
    }
}

/// A profile, its tick, and what the copy does with it on `to_name`.
#[component]
fn CopyRowView(row: CopyRow, to_name: String) -> Element {
    let cockpit: Cockpit = use_context();
    let profile = row.label.id;
    let note = profile_copy::note(&row, &to_name);
    let there = !row.what.can_copy();
    rsx! {
        label {
            class: if there { "check-row acct-card copy-row already" } else { "check-row acct-card copy-row" },
            style: color_style(row.label.color),
            input {
                r#type: "checkbox",
                checked: row.ticked,
                disabled: there,
                onchange: move |_| cockpit.update(|state| profile_copy::toggle(state, profile)),
            }
            span { class: "check-text",
                span { class: "copy-row-head",
                    span { class: "acct-swatch", aria_hidden: true }
                    b {
                        "{row.label.name}"
                        if profile.is_default() {
                            span { class: "default-tag", "Default" }
                        }
                    }
                }
                span { class: "muted small", "{note}" }
            }
        }
    }
}
