//! A server's host key: the first connection's question, and the stop at a changed key.

use std::time::{Duration, Instant};

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_client::ssh_key::{Algorithm, EcdsaCurve, HashAlg, PublicKey};
use dioxus::prelude::*;

use super::icons::IconKind;
use super::parts::{AppBar, Button, ButtonKind, Callout, CalloutTone, CommandBox, Lead};
use super::stopped::use_server_title;
use crate::phone::{Clock, Phone};

/// The key's kind as `ssh-keygen -l` names it, and the file sshd keeps it in.
struct KeyKind {
    name: String,
    file: &'static str,
}

impl KeyKind {
    fn of(key: &PublicKey) -> Self {
        match key.algorithm() {
            Algorithm::Ed25519 => Self {
                name: "ED25519".to_owned(),
                file: "ssh_host_ed25519_key.pub",
            },
            Algorithm::Ecdsa { curve } => Self {
                name: format!(
                    "ECDSA {}",
                    match curve {
                        EcdsaCurve::NistP256 => "P-256",
                        EcdsaCurve::NistP384 => "P-384",
                        EcdsaCurve::NistP521 => "P-521",
                    }
                ),
                file: "ssh_host_ecdsa_key.pub",
            },
            // The client offers the algorithms above only.
            other => Self {
                name: other.as_str().to_owned(),
                file: "ssh_host_*_key.pub",
            },
        }
    }
}

/// "today 13:38", "yesterday 17:05", "8 Nov 09:12", from what the chat writes under a message.
fn confirmed_when(time: &str) -> String {
    if time.starts_with(|first: char| first.is_ascii_digit()) && !time.contains(' ') {
        format!("today {time}")
    } else if let Some(rest) = time.strip_prefix("Yesterday") {
        format!("yesterday{rest}")
    } else {
        time.to_owned()
    }
}

/// The question may open by itself under the finger that added the server: a tap this soon after
/// confirms nothing.
const READING_TIME: Duration = Duration::from_millis(700);

fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

#[component]
pub fn FirstHostKey(machine: MachineId, host_key: PublicKey) -> Element {
    let phone: Phone = use_context();
    let title = use_server_title(machine);
    let kind = KeyKind::of(&host_key);
    let (confirming, error) = {
        let phone = phone.phone.read();
        (
            phone.confirming == Some(machine),
            phone.confirm_error.clone(),
        )
    };
    let shown = fingerprint(&host_key);
    let opened = use_hook(Instant::now);
    rsx! {
        AppBar {
            title: title.name,
            lead: Lead::Close,
            sub: rsx! { span { class: "ellipsis", "{title.login}" } },
        }
        main { class: "page-scroll",
            div { class: "form whole",
                h2 { class: "question", "Is this your server?" }
                p { class: "muted",
                    "First connection to "
                    b { "{title.host}" }
                    ". It shows this host key:"
                }
                code { class: "fp",
                    span { "{kind.name}" }
                    span { "{shown}" }
                }
                div { class: "fl",
                    span { class: "l", "To check it, run this on the server itself" }
                    CommandBox { command: "ssh-keygen -lf /etc/ssh/{kind.file}" }
                }
                Callout { icon: IconKind::Info, tone: CalloutTone::Plain,
                    "If the two differ, someone may be between the phone and the server: do not connect."
                }
                if let Some(error) = error {
                    Callout { icon: IconKind::Warning, tone: CalloutTone::Red,
                        "The key was not saved: {error}"
                    }
                }
                span { class: "spacer" }
                Button {
                    kind: ButtonKind::Primary,
                    busy: confirming,
                    onclick: move |()| {
                        if opened.elapsed() >= READING_TIME {
                            phone.confirm(machine, host_key.clone());
                        }
                    },
                    "They match: connect"
                }
                Button { kind: ButtonKind::Quiet, onclick: move |()| phone.back(), "Do not connect" }
            }
        }
    }
}

#[component]
pub fn HostKeyChanged(machine: MachineId, host_key: PublicKey) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    // The day changes at midnight alone.
    let today = use_memo(move || format::local_day(now()));
    let title = use_server_title(machine);
    let confirmed = phone.phone.read().confirmed_key(machine).cloned();
    rsx! {
        AppBar {
            title: title.name,
            lead: Lead::Back,
            sub: rsx! { span { class: "conn down", "Host key changed" } },
        }
        main { class: "page-scroll",
            div { class: "form whole",
                Callout { icon: IconKind::Warning, tone: CalloutTone::Red,
                    "The host key of "
                    b { "{title.host}" }
                    " is not the one you confirmed. The app stopped before logging in."
                }
                if let Some(confirmed) = confirmed {
                    div { class: "fl",
                        span { class: "l",
                            match format::message_time(confirmed.at, today()) {
                                Some(time) => rsx! { "You confirmed it: {confirmed_when(&time)}" },
                                None => rsx! { "You confirmed" },
                            }
                        }
                        code { class: "fp", "{confirmed.fingerprint}" }
                    }
                }
                div { class: "fl",
                    span { class: "l", "It shows now" }
                    code { class: "fp wrong", "{fingerprint(&host_key)}" }
                }
                p { class: "muted",
                    "The server may have been reinstalled, or someone may be between the phone and the server. Ask whoever runs it before you go on."
                }
                span { class: "spacer" }
                Button { kind: ButtonKind::Primary, onclick: move |()| phone.back(), "Close" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED25519: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAID0o7o/Tsk9iPIMFMw13k/npUcF3TBbplGrfVSYSgQyW";
    const P256: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBDJnZmVyl0Nif3ibjs7CAzxpC3VsaH/Ts+8KvBhmSQ8FHsQ3LXIs4HgQZQduxsKm+eywU+kGZSk6popONX61fiw=";

    #[test]
    fn a_confirmation_says_when() {
        assert_eq!(confirmed_when("13:38"), "today 13:38");
        assert_eq!(confirmed_when("Yesterday 17:05"), "yesterday 17:05");
        assert_eq!(confirmed_when("8 Nov 09:12"), "8 Nov 09:12");
    }

    #[test]
    fn a_host_keys_kind_names_the_file_to_check() {
        let kind = |line: &str| KeyKind::of(&PublicKey::from_openssh(line).unwrap());

        let ed25519 = kind(ED25519);
        assert_eq!(
            (ed25519.name.as_str(), ed25519.file),
            ("ED25519", "ssh_host_ed25519_key.pub")
        );
        let ecdsa = kind(P256);
        assert_eq!(
            (ecdsa.name.as_str(), ecdsa.file),
            ("ECDSA P-256", "ssh_host_ecdsa_key.pub")
        );
    }
}
