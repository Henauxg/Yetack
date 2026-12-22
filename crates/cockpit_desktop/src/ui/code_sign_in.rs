//! The sign-in to a profile by a code: the page to open, the code to type there, and the profile's
//! command for a terminal as the other way.

use cockpit_app::machine::MachineId;
use cockpit_app::state::code_sign_in::{self, CodeSignIn, SignInCode};
use cockpit_protocol::ProfileId;
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::ui::code::{CopyButton, CopyLook};
use crate::ui::presence::{Presence, use_presence};
use crate::ui::profiles::CommandBox;

/// How to sign in to a profile whose program offers a code: the code first, and its command for a
/// terminal behind a link, once the daemon told it.
#[component]
pub fn CodeOrCommand(
    machine: MachineId,
    profile: ProfileId,
    command: Option<String>,
    primary: bool,
) -> Element {
    let mut shows_command = use_signal(|| false);
    rsx! {
        div { class: "code-or-command",
            CodeSignInBox { machine, profile, primary }
            if let Some(command) = command {
                button {
                    class: "link-button other-way",
                    aria_expanded: shows_command(),
                    onclick: move |_| shows_command.toggle(),
                    if shows_command() { "Hide the command" } else { "Use a command in a terminal" }
                }
                Presence { open: shows_command(),
                    div { class: "code-fold",
                        div { class: "code-fold-clip", CommandBox { command } }
                    }
                }
            }
        }
    }
}

/// A sign-in by a code: a button, then the page and the code, or why it failed.
#[component]
fn CodeSignInBox(machine: MachineId, profile: ProfileId, primary: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let sign_in = code_sign_in::shown(&cockpit.state.read(), machine, profile);
    let start = move |_| cockpit.change(|state| code_sign_in::start(state, machine, profile));
    let cancel = move |_| cockpit.change(|state| code_sign_in::cancel(state, machine, profile));
    let steps = use_presence(sign_in.as_ref().and_then(CodeSignIn::code).cloned());
    let words = sign_in.as_ref().map(CodeSignIn::words).unwrap_or_default();
    rsx! {
        div { class: "code-sign-in",
            if let Some(shown) = steps {
                div {
                    class: if shown.leaving { "code-fold leaving" } else { "code-fold" },
                    inert: shown.leaving.then_some(true),
                    div { class: "code-fold-clip",
                        CodeSteps { code: shown.value }
                    }
                }
            }
            match sign_in {
                None => rsx! {
                    button {
                        class: if primary { "button primary small code-start" } else { "button small code-start" },
                        onclick: start,
                        "{code_sign_in::START}"
                    }
                },
                Some(CodeSignIn::Starting | CodeSignIn::Waiting(_)) => rsx! {
                    div { class: "signin-status", role: "status",
                        span { class: "spinner", aria_hidden: true }
                        span { class: "signin-state", "{words}" }
                        span { class: "spacer" }
                        button { class: "button small", onclick: cancel, "Cancel" }
                    }
                },
                Some(CodeSignIn::Failed(reason)) => rsx! {
                    div { class: "signin-status missing", role: "alert",
                        span { class: "status-dot", aria_hidden: true }
                        span { class: "signin-state", "{words}" }
                        span { class: "signin-detail code-failure", title: "{reason}", "{reason}" }
                        span { class: "spacer" }
                        button { class: "button small", onclick: start, "Try again" }
                    }
                },
            }
        }
    }
}

/// The page to open, and the code to type there.
#[component]
fn CodeSteps(code: SignInCode) -> Element {
    let cockpit: Cockpit = use_context();
    let SignInCode { url, code } = code;
    rsx! {
        div { class: "code-step",
            span { class: "code-label", "Open this page and sign in, here or on another device" }
            span { class: "spacer" }
            CopyButton { text: url.clone(), label: "Copy the page's address", look: CopyLook::Icon }
            button {
                class: "button small",
                title: "{url}",
                onclick: move |_| cockpit.open_in_browser(url.clone()),
                "Open the page"
            }
        }
        div { class: "code-step",
            span { class: "code-label", "Type this code there" }
            span { class: "code-value mono", "{code}" }
            span { class: "spacer" }
            CopyButton { text: code, label: "Copy the code", look: CopyLook::Worded }
        }
    }
}
