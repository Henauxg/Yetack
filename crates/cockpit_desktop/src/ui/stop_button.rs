//! The Stop button of a running thing: a background task, a call, a subagent, a command, a session
//! or a search. Every one in the app is this button: a square in a ring, or a square and a word in
//! a pill, grey at rest and red under the pointer. The composer's Stop is the Send button in
//! another state (`EndButton` in `composer.rs`), and shares only the square.

use dioxus::prelude::*;

/// The classes of a Stop with a word, for a button that turns into a Stop in place and so cannot
/// be a [`StopButton`]. It holds a [`StopMark`] before its word.
pub const STOP_WITH_LABEL_CLASS: &str = "stop-button with-label";

/// Where the button sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StopPlace {
    /// In a card or a row.
    #[default]
    Card,
    /// In place of a call's status dot, while the call runs: alone, smaller, on the dot's center.
    Dot,
}

/// `label` is the word beside the square. Without it, the button shows the square alone in its
/// ring, and `title` names it.
#[component]
pub fn StopButton(
    label: Option<String>,
    title: String,
    /// The name a screen reader says, when it must say more than `label`.
    aria_label: Option<String>,
    #[props(default)] place: StopPlace,
    /// Classes the place adds, such as the one that keeps find away from the button.
    #[props(default)]
    extra_class: &'static str,
    onclick: EventHandler<MouseEvent>,
) -> Element {
    let class = match (&label, place) {
        (Some(_), _) => STOP_WITH_LABEL_CLASS,
        (None, StopPlace::Card) => "stop-button alone",
        (None, StopPlace::Dot) => "stop-button alone dot",
    };
    let aria_label = aria_label.or_else(|| label.is_none().then(|| title.clone()));
    rsx! {
        button {
            class: "{class} {extra_class}",
            aria_label,
            title: "{title}",
            onclick: move |event| onclick.call(event),
            StopMark {}
            if let Some(label) = label {
                "{label}"
            }
        }
    }
}

/// The square, in its ring when the button has no word.
#[component]
pub fn StopMark() -> Element {
    rsx! {
        span { class: "stop-ring", aria_hidden: true,
            span { class: "stop-square" }
        }
    }
}
