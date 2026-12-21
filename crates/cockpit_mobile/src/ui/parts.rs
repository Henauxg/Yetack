//! The pieces the screens share.

use std::time::Duration;

use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::presence::{Shown, use_presence};
use crate::phone::Phone;
use crate::platform::Platform;

/// The way out of a screen, at the left of its bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lead {
    Back,
    Close,
}

/// A screen's top bar. `children` are its buttons, at the right.
#[component]
pub fn AppBar(title: String, lead: Lead, sub: Option<Element>, children: Element) -> Element {
    let phone: Phone = use_context();
    let (icon, label) = match lead {
        Lead::Back => (IconKind::ArrowLeft, "Back"),
        Lead::Close => (IconKind::Close, "Close"),
    };
    rsx! {
        header { class: "appbar",
            button {
                class: "tap",
                "data-back": true,
                aria_label: label,
                onclick: move |_| phone.back(),
                Icon { kind: icon, size: 22 }
            }
            div { class: "appbar-title",
                h1 { class: "t", "{title}" }
                if let Some(sub) = sub {
                    div { class: "s", {sub} }
                }
            }
            {children}
        }
    }
}

/// An icon to tap.
#[component]
pub fn TapButton(
    icon: IconKind,
    label: String,
    #[props(default)] marked: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            class: "tap",
            aria_label: "{label}",
            onclick: move |_| onclick.call(()),
            Icon { kind: icon, size: 22 }
            // Always there, so that the style sheet can grow it in and shrink it out.
            span { class: if marked { "badge-dot on" } else { "badge-dot" }, aria_hidden: true }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Plain,
    Quiet,
    /// An action that gives up a safeguard, such as a host key.
    Danger,
}

impl ButtonKind {
    fn class(self) -> &'static str {
        match self {
            Self::Primary => "button primary",
            Self::Plain => "button",
            Self::Quiet => "button quiet",
            Self::Danger => "button danger",
        }
    }
}

#[component]
pub fn Button(
    kind: ButtonKind,
    /// Its action runs: it spins, and takes no tap.
    #[props(default)]
    busy: bool,
    #[props(default)] grow: bool,
    /// It submits its form, which handles it: Enter in a field presses it too. Any other button of
    /// a form only does its own `onclick`.
    #[props(default)]
    submits: bool,
    #[props(default)] onclick: Option<EventHandler<()>>,
    children: Element,
) -> Element {
    let class = kind.class();
    rsx! {
        button {
            class: if grow { "{class} grow" } else { "{class}" },
            r#type: if submits { "submit" } else { "button" },
            disabled: busy,
            onclick: move |_| {
                if let Some(onclick) = onclick {
                    onclick.call(());
                }
            },
            if busy {
                span { class: "spinner", aria_hidden: true }
            }
            {children}
        }
    }
}

/// How long a copy button says it copied.
const COPIED: Duration = Duration::from_millis(1500);

/// Whether the text was just copied, and what copies it.
fn use_copy(text: String) -> (bool, Callback<()>) {
    let platform: Platform = use_context();
    let mut copies = use_signal(|| 0_u32);
    let mut copied = use_signal(|| false);
    let copy = use_callback(move |()| {
        if !platform.copy(text.clone()) {
            return;
        }
        copied.set(true);
        let this = copies() + 1;
        copies.set(this);
        spawn(async move {
            tokio::time::sleep(COPIED).await;
            // A later copy has its own wait.
            if copies() == this {
                copied.set(false);
            }
        });
    });
    (copied(), copy)
}

#[component]
pub fn CopyButton(text: String) -> Element {
    let (copied, copy) = use_copy(text);
    rsx! {
        Button { kind: ButtonKind::Primary, grow: true, onclick: move |()| copy.call(()),
            Icon { kind: if copied { IconKind::Check } else { IconKind::Copy }, size: 18 }
            span { aria_live: "polite", if copied { "Copied" } else { "Copy" } }
        }
    }
}

/// A command, whole, and its copy button.
#[component]
pub fn CommandBox(command: String) -> Element {
    let (copied, copy) = use_copy(command.clone());
    rsx! {
        div { class: "command-box",
            code { class: "c", "{command}" }
            button {
                class: "tap",
                aria_label: if copied { "Copied" } else { "Copy the command" },
                onclick: move |_| copy.call(()),
                Icon { kind: if copied { IconKind::Check } else { IconKind::Copy }, size: 18 }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalloutTone {
    Plain,
    Red,
}

#[component]
pub fn Callout(icon: IconKind, tone: CalloutTone, children: Element) -> Element {
    rsx! {
        div {
            class: match tone {
                CalloutTone::Plain => "callout",
                CalloutTone::Red => "callout red",
            },
            Icon { kind: icon, size: 18 }
            div { class: "callout-text", {children} }
        }
    }
}

/// What an empty screen says, in its middle.
#[component]
pub fn Empty(icon: IconKind, title: String, text: String, children: Element) -> Element {
    rsx! {
        div { class: "empty",
            span { class: "empty-icon", Icon { kind: icon, size: 26 } }
            h2 { "{title}" }
            p { "{text}" }
            {children}
        }
    }
}

/// The class of a part that unfolds, and folds away before it leaves. `instant`: open as the page
/// draws it, it shows at once the first time.
pub fn fold_class<T>(shown: &Shown<T>, instant: bool) -> &'static str {
    if shown.leaving {
        "chat-fold leaving"
    } else if instant && shown.opening == 1 {
        "chat-fold instant"
    } else {
        "chat-fold"
    }
}

/// What opens below a line, or above the tools: it unfolds, and folds away before it leaves the page.
/// `instant`: open as the page draws it, it shows at once the first time, as a card drawn answered
/// does.
#[component]
pub fn Fold(open: bool, #[props(default)] instant: bool, children: Element) -> Element {
    let Some(shown) = use_presence(open.then_some(())) else {
        return rsx! {};
    };
    let class = fold_class(&shown, instant);
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip", {children} }
        }
    }
}
