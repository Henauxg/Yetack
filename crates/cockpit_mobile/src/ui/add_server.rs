//! "Add a server".

use dioxus::prelude::*;

use super::icons::IconKind;
use super::parts::{AppBar, Button, ButtonKind, Callout, CalloutTone, Lead};
use crate::add_server::{AddServerForm, FormField};
use crate::phone::Phone;
use crate::phone_state::Screen;

#[component]
pub fn AddServer() -> Element {
    let phone: Phone = use_context();
    // The fields follow the keyboard alone: a render that lags behind typing would put an older
    // text back.
    let initial: AddServerForm = use_hook(|| phone.phone.peek().form.clone());
    let error = phone.phone.read().form.error.clone();
    let wrong = error.as_ref().and_then(|error| error.field());
    rsx! {
        AppBar { title: "Add a server", lead: Lead::Close }
        main { class: "page-scroll",
            form {
                class: "form",
                onsubmit: move |event| {
                    event.prevent_default();
                    phone.add_server();
                },
                Callout { icon: IconKind::Key, tone: CalloutTone::Plain,
                    div { class: "callout-row",
                        span { "The server must have this phone's key first." }
                        button {
                            r#type: "button",
                            class: "link-button",
                            onclick: move |_| phone.open(Screen::SshKey),
                            "Show the key"
                        }
                    }
                }
                Field {
                    label: "SSH host",
                    initial: initial.address,
                    placeholder: "ops@lark.example.org",
                    input: FieldInput::Address,
                    wrong: wrong == Some(FormField::Address),
                    oninput: move |text| phone.change_phone(|own| own.form.address = text),
                }
                div { class: "field-row",
                    Field {
                        label: "Name in the app",
                        initial: initial.name,
                        placeholder: "The host",
                        input: FieldInput::Text,
                        wrong: wrong == Some(FormField::Name),
                        oninput: move |text| phone.change_phone(|own| own.form.name = text),
                    }
                    Field {
                        label: "Port",
                        initial: initial.port,
                        placeholder: "22",
                        input: FieldInput::Number,
                        wrong: wrong == Some(FormField::Port),
                        oninput: move |text| phone.change_phone(|own| own.form.port = text),
                    }
                }
                Field {
                    label: "Path of yetack on the server",
                    initial: initial.path,
                    placeholder: "/home/ops/.local/share/yetack/bin/yetack",
                    input: FieldInput::Path,
                    wrong: wrong == Some(FormField::Path),
                    oninput: move |text| phone.change_phone(|own| own.form.path = text),
                }
                if let Some(error) = error {
                    p { class: "form-error", role: "alert", "{error}" }
                }
                div { class: "form-buttons",
                    Button { kind: ButtonKind::Plain, onclick: move |()| phone.back(), "Cancel" }
                    Button {
                        kind: ButtonKind::Primary,
                        grow: true,
                        onclick: move |()| phone.add_server(),
                        "Add the server"
                    }
                }
            }
        }
    }
}

/// What a field takes, which the phone's keyboard follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldInput {
    Text,
    Address,
    Number,
    Path,
}

#[component]
fn Field(
    label: String,
    initial: String,
    placeholder: String,
    input: FieldInput,
    wrong: bool,
    oninput: EventHandler<String>,
) -> Element {
    let mode = match input {
        FieldInput::Text => "text",
        FieldInput::Address => "email",
        FieldInput::Number => "numeric",
        FieldInput::Path => "url",
    };
    let class = match input {
        FieldInput::Text | FieldInput::Number => "text-field",
        FieldInput::Address | FieldInput::Path => "text-field mono",
    };
    rsx! {
        label { class: if input == FieldInput::Number { "fl narrow" } else { "fl" },
            span { class: "l", "{label}" }
            input {
                class: if wrong { "{class} wrong" } else { "{class}" },
                r#type: "text",
                inputmode: mode,
                autocapitalize: "off",
                autocomplete: "off",
                "autocorrect": "off",
                spellcheck: "false",
                aria_invalid: wrong,
                placeholder: "{placeholder}",
                initial_value: "{initial}",
                oninput: move |event| oninput.call(event.value()),
            }
        }
    }
}
