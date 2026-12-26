//! The pieces the screens share.

use std::time::Duration;

use cockpit_app::state::file_tree::LineCounts;
use cockpit_app::state::sign_in_card::{Emphasis, TextPart};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::presence::{Shown, use_presence};
use crate::chat_view::NamedFile;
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
pub fn AppBar(
    title: String,
    lead: Lead,
    sub: Option<Element>,
    /// The title is a file's name.
    #[props(default)]
    mono: bool,
    /// What stands before the title.
    mark: Option<Element>,
    children: Element,
) -> Element {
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
            {mark}
            div { class: "appbar-title",
                h1 { class: if mono { "t mono" } else { "t" }, title: "{title}", "{title}" }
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
    /// For a button that turns something on and off: whether it is on.
    pressed: Option<bool>,
    /// Its action runs: it spins, and takes no tap.
    #[props(default)]
    busy: bool,
    #[props(default)] disabled: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            class: if pressed == Some(true) { "tap on" } else { "tap" },
            r#type: "button",
            aria_label: "{label}",
            aria_pressed: pressed,
            aria_busy: busy,
            disabled: busy || disabled,
            onclick: move |_| onclick.call(()),
            if busy {
                span { class: "spinner", aria_hidden: true }
            } else {
                Icon { kind: icon, size: 22 }
            }
            // Always there, so that the style sheet can grow it in and shrink it out.
            span { class: if marked { "badge-dot on" } else { "badge-dot" }, aria_hidden: true }
        }
    }
}

/// A question may open under the finger of the tap before it, so an early tap confirms nothing.
pub const READING_TIME: Duration = Duration::from_millis(700);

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
    #[props(default)] disabled: bool,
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
            disabled: busy || disabled,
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

/// Whether `text`'s answer was just copied, and what copies it. `None` copies nothing.
pub fn use_copy(mut text: impl FnMut() -> Option<String> + 'static) -> (bool, Callback<()>) {
    let platform: Platform = use_context();
    let mut copies = use_signal(|| 0_u32);
    let mut copied = use_signal(|| false);
    let copy = use_callback(move |()| {
        if !text().is_some_and(|text| platform.copy(text)) {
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
    let (copied, copy) = use_copy(move || Some(text.clone()));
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
    let text = command.clone();
    let (copied, copy) = use_copy(move || Some(text.clone()));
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

/// What the screens of an agent say once it is gone.
#[component]
pub fn AgentGone(lead: Lead) -> Element {
    rsx! {
        AppBar { title: String::new(), lead }
        main { class: "page-scroll",
            Empty {
                icon: IconKind::Info,
                title: "The agent is gone",
                text: "It closed, or its server no longer lists it.",
            }
        }
    }
}

/// "+6 -2": the lines the agent added to a file and removed.
#[component]
pub fn LineCountsView(counts: LineCounts) -> Element {
    rsx! {
        span { class: "line-changes",
            span { class: "added", "+{counts.added}" }
            " "
            span { class: "removed", "-{counts.removed}" }
        }
    }
}

/// The name of a file that a tap opens, on its line when the call names one.
#[component]
pub fn FileNameLink(agent: AgentId, file: NamedFile) -> Element {
    let phone: Phone = use_context();
    let NamedFile { name, path, line } = file;
    rsx! {
        button {
            class: "path-link",
            r#type: "button",
            title: "{path.display()}",
            onclick: move |_| {
                let path = path.clone();
                phone.update(|state, own| own.open_file(state, agent, path, line));
            },
            "{name}"
        }
    }
}

/// A chevron that turns down as its part opens.
#[component]
pub fn Chevron(open: bool) -> Element {
    let class = if open { "chev open" } else { "chev" };
    rsx! {
        span { class, Icon { kind: IconKind::ChevronRight, size: 16 } }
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

/// A `Fold` that is there at once when its page draws it open.
#[component]
pub fn PageFold(open: bool, children: Element) -> Element {
    let instant = use_hook(|| open);
    rsx! {
        Fold { open, instant, {children} }
    }
}

/// A sentence whose names stand out.
#[component]
pub fn TextParts(parts: Vec<TextPart>) -> Element {
    rsx! {
        for (at, part) in parts.into_iter().enumerate() {
            match part.emphasis {
                Emphasis::Plain => rsx! { span { key: "{at}", "{part.text}" } },
                Emphasis::Strong => rsx! { b { key: "{at}", "{part.text}" } },
                Emphasis::Code => rsx! { code { key: "{at}", class: "card-path", "{part.text}" } },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app::STYLESHEET;

    /// A fold that showed at once starts an animation when it loses `instant`, and the animation
    /// hides the transition it leaves by.
    #[test]
    fn a_leaving_fold_does_not_unfold_again() {
        let rule = STYLESHEET
            .split_once(".chat-fold.leaving {")
            .and_then(|(_, rest)| rest.split_once('}'))
            .map(|(rule, _)| rule);

        assert!(
            rule.is_some_and(|rule| rule.lines().any(|line| line.trim() == "animation: none;")),
            "`.chat-fold.leaving` keeps the animation of `.chat-fold`: {rule:?}"
        );
    }
}
