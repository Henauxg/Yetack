//! This phone's SSH key.

use dioxus::prelude::*;

use super::icons::IconKind;
use super::parts::{AppBar, Callout, CalloutTone, CommandBox, CopyButton, Lead};
use crate::key::{KeyPlace, PhoneKey};
use crate::phone::Phone;
use crate::phone_state::KeyState;

#[component]
pub fn SshKey() -> Element {
    let phone: Phone = use_context();
    let key = phone.phone.read().key.clone();
    rsx! {
        AppBar { title: "This phone's SSH key", lead: Lead::Back }
        main { class: "page-scroll",
            div { class: "form",
                match key {
                    KeyState::Opening => rsx! {
                        div { class: "opening",
                            span { class: "spinner", aria_hidden: true }
                            "Opening the key…"
                        }
                    },
                    KeyState::Failed(error) => rsx! {
                        Callout { icon: IconKind::Warning, tone: CalloutTone::Red,
                            "The app cannot open its key: {error}"
                        }
                    },
                    KeyState::Ready(key) => rsx! {
                        KeyView { key_line: key.line(), phone_key: key }
                    },
                }
            }
        }
    }
}

/// The file of the server's user that lists the keys it lets in.
pub const AUTHORIZED_KEYS: &str = "~/.ssh/authorized_keys";

/// The command that lets the phone in to the server it runs on. The newline before the line keeps
/// it apart from a last line that has none, and sshd skips the blank line it may leave.
pub fn authorize_command(line: &str) -> String {
    format!("mkdir -p -m 700 ~/.ssh && printf '\\n%s\\n' '{line}' >> {AUTHORIZED_KEYS}")
}

#[component]
fn KeyView(phone_key: PhoneKey, key_line: String) -> Element {
    rsx! {
        p { class: "muted",
            "Each server lets this phone in once this line is in its "
            code { "{AUTHORIZED_KEYS}" }
            "."
        }
        code { class: "key-box", "{key_line}" }
        div { class: "form-buttons",
            CopyButton { text: key_line.clone() }
        }
        div { class: "fl",
            span { class: "l", "Or run this on the server" }
            CommandBox { command: authorize_command(&key_line) }
        }
        div { class: "fl",
            span { class: "l", "Fingerprint" }
            code { class: "fingerprint", "{phone_key.fingerprint()}" }
        }
        Callout { icon: IconKind::Lock, tone: CalloutTone::Plain, {place_text(phone_key.place())} }
    }
}

/// Where the key is, and what keeps it there.
fn place_text(place: KeyPlace) -> &'static str {
    match place {
        KeyPlace::StrongBox => {
            "An ECDSA P-256 key, made in this phone's secure chip. Its private part can never leave the chip: the app asks it to sign, and cannot read it."
        }
        KeyPlace::TrustedEnvironment => {
            "An ECDSA P-256 key, made in this phone's secure hardware. Its private part can never leave it: the app asks it to sign, and cannot read it."
        }
        KeyPlace::Keystore => {
            "An ECDSA P-256 key, made in the Android Keystore. Its private part can never leave the keystore: the app asks it to sign, and cannot read it."
        }
        KeyPlace::Software => {
            "An ECDSA P-256 key, made in the Android Keystore. This phone has no secure hardware for it, so Android itself keeps it, apart from the app."
        }
        KeyPlace::File => {
            "An Ed25519 key, in a file of the app's folder that only this user may read. On a phone, the key is made in the Android Keystore."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_adds_the_line_whole() {
        assert_eq!(
            authorize_command("ssh-ed25519 AAAA yetack-phone"),
            r"mkdir -p -m 700 ~/.ssh && printf '\n%s\n' 'ssh-ed25519 AAAA yetack-phone' >> ~/.ssh/authorized_keys"
        );
    }
}
