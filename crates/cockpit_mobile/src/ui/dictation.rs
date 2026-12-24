//! Dictation: the microphone beside a field, what shows in the field's and its tools' place while
//! the phone listens, and the menus about the language and the speech service.

use std::time::{Duration, Instant};

use dioxus::prelude::*;

use super::ask_sheet::Ask as Question;
use super::composer::keep_focus;
use super::icons::{Icon, IconKind};
use super::parts::{Button, ButtonKind};
use super::pickers::{ChoiceRow, Mark};
use super::presence::use_last;
use crate::dictation::{Ask, Dictation, Field, Phase, Spoken};
use crate::phone::Phone;
use crate::phone_state::Picker;
use crate::speech::{Lacks, Presence, Support};

pub const LANGUAGE_TITLE: &str = "Dictation language";

/// The height of each bar at the loudest, as a part of the row's.
const BARS: [f32; 14] = [
    0.35, 0.6, 0.9, 0.5, 0.75, 1.0, 0.65, 0.4, 0.7, 0.95, 0.55, 0.8, 0.45, 0.3,
];

/// Brings the end of the words into view, in a field that scrolls.
const REVEAL_SCRIPT: &str =
    r#"document.querySelector(".spoken > .spoken-caret")?.scrollIntoView({ block: "nearest" });"#;

/// What a dictation takes the place of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dictated {
    /// The field's tools.
    pub tools: bool,
    /// Its text too, once the page read it.
    pub text: bool,
}

pub fn use_dictated(phone: Phone, field: &Field) -> Dictated {
    let field = field.clone();
    let dictated = use_memo(move || {
        let dictation = phone.dictation.read();
        let session = dictation.session_of(&field);
        Dictated {
            tools: session.is_some(),
            text: session.is_some_and(|session| session.spoken().is_some()),
        }
    });
    dictated()
}

/// Starts to dictate into `field`. A long press opens the languages. Nothing shows on a phone that
/// recognizes no speech.
#[component]
pub fn MicButton(field: Field, #[props(default)] disabled: bool) -> Element {
    let phone: Phone = use_context();
    let is_available = use_memo(move || phone.dictation.read().is_available);
    if !is_available() {
        return rsx! {};
    }
    rsx! {
        button {
            class: "tap mic-tap",
            r#type: "button",
            aria_label: "Dictate",
            disabled,
            // The page reads the caret from the field that has the focus.
            onmousedown: keep_focus,
            onclick: move |_| phone.dictate(field.clone()),
            // A long press, or a mouse's right button.
            oncontextmenu: move |event| {
                event.prevent_default();
                phone.change_phone(|own| own.picker = Some(Picker::DictationLanguage));
            },
            Icon { kind: IconKind::Mic, size: 20 }
        }
    }
}

/// The words heard, among the text of `field`, which they take the place of.
#[component]
pub fn SpokenText(field: Field, class: &'static str) -> Element {
    let phone: Phone = use_context();
    let spoken = use_memo(move || {
        let dictation = phone.dictation.read();
        let session = dictation.session_of(&field)?;
        Some((session.spoken()?, hint(session.phase)))
    });
    use_effect(move || {
        if spoken.read().is_some() {
            document::eval(REVEAL_SCRIPT);
        }
    });
    let Some((Spoken { sure, last, after }, hint)) = spoken() else {
        return rsx! {};
    };
    let is_empty = sure.is_empty() && last.is_empty() && after.is_empty();
    rsx! {
        div { class: "{class} spoken", role: "status",
            if is_empty {
                span { class: "spoken-hint", "{hint}" }
            } else {
                "{sure}"
                span { class: "spoken-last", "{last}" }
                span { class: "spoken-caret", aria_hidden: true }
                "{after}"
            }
        }
    }
}

fn hint(phase: Phase) -> &'static str {
    match phase {
        Phase::Starting => "Starting…",
        Phase::Listening { .. } => "Listening…",
        Phase::Finishing => "Last words…",
    }
}

/// What takes the place of the tools of `field`: the way to drop the words, how loud the voice is,
/// the time, and the tick, which stands where Send does.
#[component]
pub fn ListeningBar(field: Field) -> Element {
    let phone: Phone = use_context();
    let of_field = field.clone();
    let phase = use_memo(move || {
        let dictation = phone.dictation.read();
        dictation.session_of(&of_field).map(|session| session.phase)
    });
    use_drop(move || phone.leave_dictation(&field));
    // The bar folds away as it was.
    let Some(phase) = use_last(phase()) else {
        return rsx! {};
    };
    let is_finishing = phase == Phase::Finishing;
    rsx! {
        div { class: "listening-bar",
            button {
                class: "tap",
                r#type: "button",
                aria_label: "Drop the words",
                onclick: move |_| phone.step_dictation(Dictation::cancel),
                Icon { kind: IconKind::Close, size: 20 }
            }
            // What the phone's back presses: it is too easy to press to lose the words.
            button {
                class: "back-target",
                r#type: "button",
                "data-back": true,
                onclick: move |_| phone.keep_dictation(),
            }
            if is_finishing {
                span { class: "spinner", aria_hidden: true }
                span { class: "spoken-hint", "{hint(phase)}" }
            } else {
                span { class: "listening-dot", aria_hidden: true }
                // The page's script sets how loud the voice is.
                span { class: "speech-level", aria_hidden: true,
                    for (at , height) in BARS.into_iter().enumerate() {
                        i { key: "{at}", style: "--bar: {height}" }
                    }
                }
            }
            span { class: "spacer" }
            if let Phase::Listening { since } = phase {
                Elapsed { since }
            }
            button {
                class: if is_finishing { "send-button resting" } else { "send-button" },
                r#type: "button",
                aria_label: "Done talking",
                aria_disabled: is_finishing,
                onclick: move |_| phone.step_dictation(Dictation::finish),
                Icon { kind: IconKind::Check, size: 20 }
            }
        }
    }
}

#[component]
fn Elapsed(since: Instant) -> Element {
    const TICK: Duration = Duration::from_secs(1);

    let mut now = use_signal(Instant::now);
    use_future(move || async move {
        loop {
            tokio::time::sleep(TICK).await;
            now.set(Instant::now());
        }
    });
    let elapsed = clock(now().saturating_duration_since(since));
    rsx! {
        span { class: "listening-time", "{elapsed}" }
    }
}

/// `1:07`.
fn clock(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The languages to dictate in, and the way out of the speech service.
#[component]
pub fn DictationLanguages() -> Element {
    let phone: Phone = use_context();
    use_effect(move || {
        // The sheet can open before the page's script runs, as in the demo.
        if phone.speech.read().is_some() {
            phone.ask_languages();
        }
    });
    let (support, settings) = {
        let dictation = phone.dictation.read();
        (dictation.support.clone(), dictation.settings.clone())
    };
    let Some(support) = support else {
        return rsx! {
            div { class: "sheet-empty", role: "status",
                span { class: "spinner", aria_hidden: true }
                "Asking the phone for its languages…"
            }
        };
    };
    let pick = move |tag: Option<String>| {
        phone.back();
        phone.step_dictation(|dictation| dictation.pick_language(tag));
    };
    let foot = foot(&support, settings.service_allowed);
    rsx! {
        ChoiceRow {
            name: "The phone's language",
            sub: Some(support.name_of(&support.phone_language.tag)),
            mark: Mark::None,
            chosen: settings.language.is_none(),
            onclick: move |()| pick(None),
        }
        for choice in support.choices() {
            ChoiceRow {
                key: "{choice.tag}",
                name: choice.name,
                sub: match choice.presence {
                    Presence::Here => None,
                    Presence::Downloading => Some("On its way to this phone".to_owned()),
                    Presence::Downloadable => Some("Not downloaded yet".to_owned()),
                },
                mark: Mark::None,
                chosen: settings.language.as_ref() == Some(&choice.tag),
                onclick: move |()| pick(Some(choice.tag.clone())),
            }
        }
        p { class: "sheet-foot", "{foot}" }
        if settings.service_allowed {
            div { class: "form-buttons sheet-buttons",
                Button {
                    kind: ButtonKind::Plain,
                    grow: true,
                    onclick: move |()| {
                        phone.step_dictation(|dictation| dictation.allow_service(/* allowed */ false));
                    },
                    "Stop using the speech service"
                }
            }
        }
    }
}

/// Where speech is recognized.
fn foot(support: &Support, service_allowed: bool) -> &'static str {
    match (support.on_device, service_allowed) {
        (true, false) => "Speech is recognized on this phone.",
        (true, true) => {
            "Speech is recognized on this phone, or by its speech service in a language the phone \
             lacks."
        }
        (false, true) => {
            "Speech is recognized by the phone's speech service, which probably sends your voice \
             to its maker's servers."
        }
        (false, false) => "This phone cannot recognize speech by itself.",
    }
}

/// Before Android downloads a language.
#[component]
pub fn AskDownload() -> Element {
    let phone: Phone = use_context();
    let language = use_memo(move || match &phone.dictation.read().ask {
        Some(Ask::Download(language)) => Some(language.name.clone()),
        _ => None,
    });
    let name = language().unwrap_or_default();
    rsx! {
        Question {
            title: "Download {name} speech?",
            question: Some(
                format!("This phone then recognizes {name} by itself, and your voice stays on it."),
            ),
            does: "Download",
            kind: ButtonKind::Primary,
            cancel: "Not now",
            onconfirm: move |()| {
                phone.back();
                phone.step_dictation(Dictation::download);
            },
        }
    }
}

/// Before the voice may leave the phone.
#[component]
pub fn AskService() -> Element {
    let phone: Phone = use_context();
    let asked = use_memo(move || match &phone.dictation.read().ask {
        Some(Ask::Service { lacks, field }) => Some((lacks.clone(), field.clone())),
        _ => None,
    });
    let Some((lacks, field)) = asked() else {
        return rsx! {};
    };
    rsx! {
        Question {
            title: "Send your voice to recognize it?",
            question: Some(service_question(&lacks)),
            does: "Use the service",
            kind: ButtonKind::Primary,
            cancel: "Not now",
            onconfirm: move |()| {
                phone.back();
                phone.step_dictation(|dictation| dictation.allow_service(/* allowed */ true));
                phone.dictate(field.clone());
            },
        }
    }
}

fn service_question(lacks: &Lacks) -> String {
    let (what, can) = match lacks {
        Lacks::Speech => ("speech", "can"),
        Lacks::Language(name) => (name.as_str(), "may"),
    };
    format!(
        "This phone cannot recognize {what} by itself. Its speech service {can}, but probably \
         sends your voice to the servers of its maker, such as Google."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_counts_in_minutes_and_seconds() {
        assert_eq!(clock(Duration::from_millis(7_900)), "0:07");
        assert_eq!(clock(Duration::from_secs(67)), "1:07");
        assert_eq!(clock(Duration::from_secs(600)), "10:00");
    }

    #[test]
    fn the_question_names_what_the_phone_lacks() {
        let speech = service_question(&Lacks::Speech);
        let breton = service_question(&Lacks::Language("Breton".to_owned()));

        assert!(speech.starts_with("This phone cannot recognize speech by itself."));
        assert!(breton.starts_with("This phone cannot recognize Breton by itself."));
    }
}
