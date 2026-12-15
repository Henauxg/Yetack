//! What a server waits for the user to settle.

use cockpit_app::machine::MachineId;
use dioxus::prelude::*;

use super::host_key::{DamagedHostKeys, FirstHostKey, HostKeyChanged};
use super::icons::IconKind;
use super::parts::{
    AppBar, Button, ButtonKind, Callout, CalloutTone, CommandBox, CopyButton, Empty, Lead,
};
use super::ssh_key::{AUTHORIZED_KEYS, authorize_command};
use crate::machines_view;
use crate::needs_user::NeedsUser;
use crate::phone::Phone;
use crate::phone_state::KeyState;

#[component]
pub fn Stopped(machine: MachineId) -> Element {
    let phone: Phone = use_context();
    // It stays on screen while it leaves, once the server no longer waits.
    let mut last = use_hook(|| CopyValue::new(None::<NeedsUser>));
    let current = phone.phone.read().stops.get(&machine).cloned();
    if current.is_some() {
        last.set(current);
    }
    let Some(needs) = last.read().clone() else {
        return rsx! {
            AppBar { title: "Machine", lead: Lead::Back }
            Empty { icon: IconKind::Check, title: "Settled", text: "The server waits for nothing." }
        };
    };
    match needs {
        NeedsUser::UnknownHostKey(host_key) => rsx! { FirstHostKey { machine, host_key } },
        NeedsUser::HostKeyChanged(host_key) => rsx! { HostKeyChanged { machine, host_key } },
        NeedsUser::KnownHostsDamaged { line } => rsx! { DamagedHostKeys { machine, line } },
        NeedsUser::KeyRefused { user } => rsx! { KeyRefused { machine, user } },
        NeedsUser::SignTimeout | NeedsUser::SignFailed(_) | NeedsUser::NoKey(_) => {
            rsx! { KeyTrouble { machine, needs } }
        }
    }
}

/// The server's name and address, which a stop's screen shows on top.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerTitle {
    pub name: String,
    pub host: String,
    pub login: String,
}

pub fn use_server_title(machine: MachineId) -> ServerTitle {
    let phone: Phone = use_context();
    let phone = phone.phone.read();
    let server = phone.servers.get(&machine);
    server
        .map(|server| ServerTitle {
            name: server.name.clone(),
            host: server.host.clone(),
            login: server.login(),
        })
        .unwrap_or_default()
}

#[component]
fn KeyRefused(machine: MachineId, user: String) -> Element {
    let phone: Phone = use_context();
    let title = use_server_title(machine);
    let line = match &phone.phone.read().key {
        KeyState::Ready(key) => Some(key.line()),
        KeyState::Opening | KeyState::Failed(_) => None,
    };
    rsx! {
        AppBar {
            title: title.name,
            lead: Lead::Back,
            sub: rsx! { span { class: "conn wait", "Key refused" } },
        }
        main { class: "page-scroll",
            div { class: "form whole",
                h2 { class: "question", "The server does not know this phone" }
                p { class: "muted",
                    b { "{title.host}" }
                    " refused this phone's key for the user "
                    b { "{user}" }
                    ". Add this line to its "
                    code { "{AUTHORIZED_KEYS}" }
                    ", then try again."
                }
                if let Some(line) = line {
                    code { class: "key-box", "{line}" }
                    div { class: "form-buttons", CopyButton { text: line.clone() } }
                    div { class: "fl",
                        span { class: "l", "Or run this on the server, as {user}" }
                        CommandBox { command: authorize_command(&line) }
                    }
                }
                span { class: "spacer" }
                TryAgain { machine }
            }
        }
    }
}

/// The phone's own key did not log in.
#[component]
fn KeyTrouble(machine: MachineId, needs: NeedsUser) -> Element {
    let title = use_server_title(machine);
    let chip = machines_view::stop_words(&needs).chip;
    let (question, text, error) = match needs {
        NeedsUser::SignTimeout => (
            "The key did not sign in time",
            "The app asked this phone's key to sign the login, and gave up after a while. The server was not logged in to.",
            None,
        ),
        NeedsUser::SignFailed(error) => (
            "The key did not sign",
            "The app asked this phone's key to sign the login, and the key refused. The server was not logged in to.",
            Some(error),
        ),
        NeedsUser::NoKey(error) => (
            "The app cannot open its key",
            "Without the key, the app logs in to no server.",
            Some(error),
        ),
        NeedsUser::UnknownHostKey(_)
        | NeedsUser::HostKeyChanged(_)
        | NeedsUser::KnownHostsDamaged { .. }
        | NeedsUser::KeyRefused { .. } => return rsx! {},
    };
    rsx! {
        AppBar {
            title: title.name,
            lead: Lead::Back,
            sub: rsx! { span { class: "conn wait", "{chip}" } },
        }
        main { class: "page-scroll",
            div { class: "form whole",
                h2 { class: "question", "{question}" }
                p { class: "muted", "{text}" }
                if let Some(error) = error {
                    Callout { icon: IconKind::Warning, tone: CalloutTone::Red, "{error}" }
                }
                span { class: "spacer" }
                TryAgain { machine }
            }
        }
    }
}

/// The stop's screen closes as the app tries again.
#[component]
fn TryAgain(machine: MachineId) -> Element {
    let phone: Phone = use_context();
    rsx! {
        Button {
            kind: ButtonKind::Primary,
            onclick: move |()| phone.retry(machine),
            "Try again"
        }
        Button { kind: ButtonKind::Quiet, onclick: move |()| phone.back(), "Not now" }
    }
}
