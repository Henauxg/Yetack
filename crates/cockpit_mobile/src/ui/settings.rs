//! The settings of the app on this phone: its lock, and a link to its SSH key.

use dioxus::prelude::*;

use super::fields::{PickField, SwitchRow};
use super::icons::{Icon, IconKind};
use super::parts::{AppBar, Button, ButtonKind, Lead, PageFold};
use super::pickers::{ChoiceRow, Mark};
use crate::app_lock::{AppLock, LockAfter, ToLock};
use crate::phone::Phone;
use crate::phone_state::{Picker, Screen};

pub const TIMES_TITLE: &str = "When to lock";

const ON_NOTE: &str = "The app asks for your fingerprint or the phone's PIN when it opens.";
const OFF_NOTE: &str = "Whoever holds the unlocked phone can use your servers.";
const NO_PIN_NOTE: &str =
    "This phone has no PIN, pattern or password to ask for. Set one in Android's settings first.";

#[component]
pub fn SettingsPage() -> Element {
    let phone: Phone = use_context();
    rsx! {
        AppBar { title: "Settings", lead: Lead::Back }
        main { class: "page-scroll",
            div { class: "form sections settings",
                section { class: "profile-section", LockPart {} }
                section { class: "profile-section",
                    button {
                        class: "choice",
                        r#type: "button",
                        onclick: move |_| phone.open(Screen::SshKey),
                        span { class: "choice-mark", Icon { kind: IconKind::Key, size: 18 } }
                        span { class: "choice-text",
                            span { class: "choice-name", "This phone's SSH key" }
                            span { class: "choice-sub", "The servers know this phone by it" }
                        }
                        Icon { kind: IconKind::ChevronRight, size: 16 }
                    }
                }
            }
        }
    }
}

#[component]
fn LockPart() -> Element {
    let phone: Phone = use_context();
    let lock = phone.lock.read();
    let (on, is_secure) = (lock.is_on(), lock.is_secure());
    let after = lock.settings().after.label();
    let hint = match (is_secure, on) {
        (false, _) => NO_PIN_NOTE,
        (true, true) => ON_NOTE,
        (true, false) => OFF_NOTE,
    };
    rsx! {
        SwitchRow {
            label: "App lock",
            hint,
            on,
            disabled: !is_secure,
            onclick: move |()| phone.step_lock(AppLock::toggle),
        }
        PageFold { open: on,
            PickField {
                label: TIMES_TITLE,
                onclick: move |()| phone.change_phone(|own| own.picker = Some(Picker::LockAfter)),
                span { class: "pick-text", "{after}" }
            }
        }
        PageFold { open: !is_secure,
            Button {
                kind: ButtonKind::Plain,
                onclick: move |()| phone.tell_lock(&ToLock::Settings),
                "Open Android's settings"
            }
        }
    }
}

#[component]
pub fn LockTimes() -> Element {
    use strum::VariantArray;

    let phone: Phone = use_context();
    let chosen = phone.lock.read().settings().after;
    rsx! {
        for &after in LockAfter::VARIANTS {
            ChoiceRow {
                key: "{after:?}",
                name: after.label(),
                mark: Mark::None,
                chosen: after == chosen,
                onclick: move |()| {
                    phone.step_lock(|lock| lock.lock_after(after));
                    phone.change_phone(|own| own.picker = None);
                },
            }
        }
    }
}
