//! How to sign in to a profile, in the chat of an agent that waits for it and on the profile's
//! page: the code or the command, and whether it is signed in.

use cockpit_app::machine::MachineId;
use cockpit_app::state::code_sign_in::{self, CodeSignIn};
use cockpit_app::state::profile_cards::{self, SignInCommands};
use cockpit_app::state::profiles;
use cockpit_app::state::sign_in_card::{self, SignInStatus, StatusTone};
use cockpit_protocol::{CONSOLE_LOGIN_FLAG, LoginKind, ProfileId};
use dioxus::prelude::*;
use strum::VariantArray;

use super::icons::{Icon, IconKind};
use super::parts::{self, CommandBox};
use super::presence::use_presence;
use crate::phone::Phone;
use crate::platform::Platform;

/// A sign-in by a code: a button, then the page and the code, or why it failed.
#[component]
pub fn CodeSignInBox(machine: MachineId, profile: ProfileId) -> Element {
    let phone: Phone = use_context();
    let sign_in = code_sign_in::shown(&phone.state.read(), machine, profile);
    let start = move |_| phone.change(|state, _| code_sign_in::start(state, machine, profile));
    let cancel = move |_| phone.change(|state, _| code_sign_in::cancel(state, machine, profile));
    let steps = use_presence(sign_in.as_ref().and_then(CodeSignIn::code).cloned());
    let words = sign_in.as_ref().map(CodeSignIn::words).unwrap_or_default();
    rsx! {
        if let Some(shown) = &steps {
            div { class: parts::fold_class(shown, false), inert: shown.leaving.then_some(true),
                div { class: "fold-clip",
                    div { class: "code-steps",
                        span { class: "card-note", "Open this page and sign in, here or on another device. Type this code there." }
                        CommandBox { command: shown.value.code.clone() }
                        CodePageButton { url: shown.value.url.clone() }
                    }
                }
            }
        }
        match sign_in {
            None => rsx! {
                button { class: "button primary", r#type: "button", onclick: start, "{code_sign_in::START}" }
            },
            Some(CodeSignIn::Starting | CodeSignIn::Waiting(_)) => rsx! {
                div { class: "signin-status", role: "status",
                    span { class: "spinner", aria_hidden: true }
                    span { class: "signin-words", span { class: "signin-state", "{words}" } }
                    button { class: "button", r#type: "button", onclick: cancel, "Cancel" }
                }
            },
            Some(CodeSignIn::Failed(reason)) => rsx! {
                div { class: "signin-status missing", role: "alert",
                    span { class: "status-dot", aria_hidden: true }
                    span { class: "signin-words",
                        span { class: "signin-state", "{words}" }
                        span { class: "signin-detail", "{reason}" }
                    }
                    button { class: "button", r#type: "button", onclick: start, "Try again" }
                }
            },
        }
    }
}

/// Opens the page of a sign-in in the browser, or shows its address when it cannot.
#[component]
fn CodePageButton(url: String) -> Element {
    let platform: Platform = use_context();
    let mut refused = use_signal(|| false);
    let address = url.clone();
    let open = move |_| {
        if let Err(error) = platform.open_url(&url) {
            tracing::warn!("cannot open the sign-in page: {error}");
            refused.set(true);
        }
    };
    rsx! {
        button { class: "button primary", r#type: "button", onclick: open, "Open the page" }
        if refused() {
            CommandBox { command: address }
        }
    }
}

/// Whether the profile is signed in, as the daemon last saw it, with "Check again".
#[component]
pub fn SignInStatusRow(machine: MachineId, status: SignInStatus) -> Element {
    rsx! {
        div {
            class: match status.tone {
                StatusTone::Signed => "signin-status signed",
                StatusTone::Missing => "signin-status missing",
                StatusTone::Plain => "signin-status",
            },
            span { class: "status-dot", aria_hidden: true }
            span { class: "signin-words",
                span { class: "signin-state", "{status.word}" }
                if !status.detail.is_empty() {
                    span { class: "signin-detail", "{status.detail}" }
                }
            }
            CheckAgain { machine, checking: status.checking }
        }
    }
}

#[component]
pub fn CheckAgain(machine: MachineId, checking: bool) -> Element {
    let phone: Phone = use_context();
    rsx! {
        button {
            class: "button",
            r#type: "button",
            disabled: checking,
            onclick: move |_| phone.update(|state, _| profiles::check_again(state, machine)),
            if checking {
                span { class: "spinner", aria_hidden: true }
            } else {
                Icon { kind: IconKind::Reconnect, size: 17 }
            }
            "{sign_in_card::CHECK_AGAIN}"
        }
    }
}

/// How to sign in to the profile: a code where its program offers one, else a command, under the
/// choice of the login it makes when the daemon gives a command for each.
#[component]
pub fn SignInSteps(machine: MachineId, profile: ProfileId, picked: Option<LoginKind>) -> Element {
    let phone: Phone = use_context();
    let (commands, login, by_code, place) = {
        let state = phone.state.read();
        let Some(known) = state.machines.get(machine) else {
            return rsx! {};
        };
        let shell = profile_cards::shell_words(known.daemon.path_style());
        (
            profile_cards::sign_in_commands(Some(&known.sign_ins), profile),
            profiles::shown_login(&state, machine, profile, picked),
            code_sign_in::offered(&state, machine, profile),
            format!("Run this in {shell} on {}", known.daemon.machine),
        )
    };
    rsx! {
        div { class: "code-steps",
            match commands {
                SignInCommands::Unknown => rsx! {},
                SignInCommands::OtherProgram(_) if by_code => rsx! {
                    CodeSignInBox { machine, profile }
                },
                SignInCommands::OtherProgram(command) => rsx! {
                    LabelledCommand { place, command }
                },
                SignInCommands::Subscription(command) => rsx! {
                    LabelledCommand { place, command }
                    p { class: "form-hint",
                        "For an Anthropic Console account, which bills per token, add "
                        code { class: "card-path", "{CONSOLE_LOGIN_FLAG}" }
                        " to the command."
                    }
                },
                SignInCommands::Each(each) => rsx! {
                    div { class: "segmented", role: "group", aria_label: "Kind of login",
                        for &kind in LoginKind::VARIANTS {
                            button {
                                key: "{profiles::login_label(kind)}",
                                class: if kind == login { "segment chosen" } else { "segment" },
                                r#type: "button",
                                aria_pressed: kind == login,
                                onclick: move |_| phone.update(|state, _| profiles::pick_card_login(state, kind)),
                                {profiles::login_label(kind)}
                            }
                        }
                    }
                    p { class: "form-hint", {profiles::login_note(login)} }
                    // Each login's box keeps its own "Copied".
                    for (kind, command) in each.into_iter().filter(|(kind, _)| *kind == login) {
                        LabelledCommand {
                            key: "{profiles::login_label(kind)}",
                            place: place.clone(),
                            command,
                        }
                    }
                },
            }
        }
    }
}

#[component]
fn LabelledCommand(place: String, command: String) -> Element {
    rsx! {
        div { class: "fl",
            span { class: "l", "{place}" }
            CommandBox { command }
        }
    }
}
