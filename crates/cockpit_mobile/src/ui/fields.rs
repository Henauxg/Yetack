//! The fields and the switches of the pages that save what changes at once, without a Save button,
//! and of the forms whose text is in the drafts.

use dioxus::prelude::*;

use super::composer;
use super::icons::{Icon, IconKind};
use crate::phone::Phone;

/// A field that saves its text once the user leaves it, or leaves the page or the app with it open.
#[component]
pub fn SavedField(
    label: &'static str,
    value: String,
    #[props(default)] mono: bool,
    #[props(default)] placeholder: &'static str,
    #[props(default)] hint: Option<&'static str>,
    #[props(default)] max_length: Option<usize>,
    /// The value follows the text at once: it needs no answer of a daemon.
    #[props(default)]
    at_once: bool,
    onsave: EventHandler<String>,
) -> Element {
    let phone: Phone = use_context();
    // The field keeps the text typed until its value changes. A text that changes nothing, such as
    // an empty name, gives way to the value under another key.
    let mut resets = use_signal(|| 0_u32);
    use_drop(move || phone.forget_field());
    rsx! {
        label { class: "fl",
            span { class: "l", "{label}" }
            // A key counts on the root of a loop alone.
            for value in [value] {
                input {
                    key: "{resets} {value}",
                    class: if mono { "text-field mono" } else { "text-field" },
                    r#type: "text",
                    inputmode: if mono { "url" } else { "text" },
                    enterkeyhint: "done",
                    autocapitalize: if mono { "off" } else { "sentences" },
                    autocomplete: "off",
                    "autocorrect": "off",
                    spellcheck: "false",
                    maxlength: max_length.map(|length| length.to_string()),
                    placeholder,
                    initial_value: "{value}",
                    oninput: move |event: FormEvent| {
                        let typed = event.value();
                        phone.hold_field(Box::new(move || onsave.call(typed.clone())));
                    },
                    onchange: move |event: FormEvent| {
                        phone.save_field();
                        if at_once || event.value().trim().is_empty() {
                            resets += 1;
                        }
                    },
                }
            }
        }
        if let Some(hint) = hint {
            p { class: "form-hint", "{hint}" }
        }
    }
}

/// A field of a form whose text goes in the drafts.
#[component]
pub fn DraftField(
    label: String,
    #[props(default)] id: Option<&'static str>,
    /// The text it opens with. It then follows the keyboard alone.
    seed: String,
    #[props(default)] mono: bool,
    #[props(default)] placeholder: String,
    #[props(default)] max_length: Option<usize>,
    /// It has the focus as its form opens.
    #[props(default)]
    focus: bool,
    oninput: EventHandler<String>,
) -> Element {
    let seed = use_hook(|| seed);
    rsx! {
        label { class: "fl",
            span { class: "l", "{label}" }
            input {
                id,
                class: if mono { "text-field mono" } else { "text-field" },
                r#type: "text",
                inputmode: if mono { "url" } else { "text" },
                autocapitalize: if mono { "off" } else { "sentences" },
                autocomplete: "off",
                "autocorrect": "off",
                spellcheck: "false",
                maxlength: max_length.map(|length| length.to_string()),
                placeholder: "{placeholder}",
                initial_value: "{seed}",
                onmounted: move |_| {
                    if focus && let Some(id) = id {
                        composer::focus_field(id.to_owned());
                    }
                },
                oninput: move |event: FormEvent| oninput.call(event.value()),
            }
        }
    }
}

/// Something to turn on and off, with what it does as it stands.
#[component]
pub fn SwitchRow(
    label: String,
    hint: String,
    on: bool,
    #[props(default)] disabled: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            class: "switch-row",
            r#type: "button",
            role: "switch",
            aria_checked: on,
            disabled,
            onclick: move |_| onclick.call(()),
            span { class: "choice-text",
                span { class: "switch-label", "{label}" }
                if !hint.is_empty() {
                    span { class: "choice-sub", "{hint}" }
                }
            }
            span { class: if on { "switch on" } else { "switch" }, aria_hidden: true }
        }
    }
}

/// A field whose tap opens a menu.
#[component]
pub fn PickField(label: String, onclick: EventHandler<()>, children: Element) -> Element {
    rsx! {
        div { class: "fl",
            span { class: "l", aria_hidden: true, "{label}" }
            button {
                class: "text-field pick-field",
                r#type: "button",
                aria_haspopup: "dialog",
                onclick: move |_| onclick.call(()),
                span { class: "visually-hidden", "{label}: " }
                {children}
                Icon { kind: IconKind::ChevronDown, size: 14 }
            }
        }
    }
}
