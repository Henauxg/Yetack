//! Settings' Voice tab: dictation on or off, its key, what happens once it stops, the
//! microphone, the language and with it the speech model, and how often the live text comes up
//! to date.

use cockpit_app::format;
use cockpit_app::keymap::Command;
use cockpit_app::state::RefusedChord;
use dioxus::prelude::*;

use crate::app_update;
use crate::connection::Cockpit;
use crate::ui::app_update::SpeechFilesOffer;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::Presence;
use crate::ui::settings::CommandRow;
use crate::ui::voice::{DownloadBar, language_label, model_name, model_size};
use crate::voice_desk::{VoiceCommand, VoiceDesk};
use crate::voice_prefs::{AfterDictation, DictationLanguage, LiveTextRefresh, VoicePrefs};
use crate::voice_state::{Dictation, DownloadFrom, MicrophoneList, ModelRowState, ModelStatus};

const DICTATION_LABEL_ID: &str = "voice-dictation-label";
const AFTER_LABEL_ID: &str = "voice-after-label";
const MICROPHONE_LABEL_ID: &str = "voice-microphone-label";
const LIVE_LABEL_ID: &str = "voice-live-label";

/// The microphone choice that follows the system's.
const SYSTEM_DEFAULT: &str = "System default";
/// The mark of a chosen microphone that is not plugged in.
const NOT_CONNECTED: &str = "not connected";

fn after_label(after: AfterDictation) -> &'static str {
    match after {
        AfterDictation::Insert => "Insert the text",
        AfterDictation::InsertAndSend => "Insert and send",
    }
}

/// What the list says of the model of `language`, under its name.
fn model_help(language: DictationLanguage) -> &'static str {
    match language {
        DictationLanguage::English => {
            "Trained on English alone: it never switches to another language. By NVIDIA. NVIDIA Open Model License."
        }
        DictationLanguage::Multilingual => {
            "Picks the language of each sentence: English, French, German, Spanish and 21 others. By Moondream, after NVIDIA's Parakeet. CC-BY-4.0."
        }
    }
}

/// A language in the list, with its model and the model's state. A click on the language chooses
/// it. Only the language chosen offers its model's download, and says why its last one failed.
#[component]
fn ModelRow(
    language: DictationLanguage,
    chosen: bool,
    status: ModelStatus,
    failed: Option<String>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let remove = if chosen {
        VoiceCommand::RemoveModel
    } else {
        VoiceCommand::RemoveOtherModel
    };
    rsx! {
        div { class: if chosen { "model-row chosen" } else { "model-row" },
            button {
                class: "model-choice",
                role: "radio",
                aria_checked: chosen,
                onclick: move |_| {
                    if !chosen {
                        cockpit.change_desktop(|desktop| desktop.prefs.voice.language = language);
                        voice.send(VoiceCommand::LanguageChanged);
                    }
                },
                span { class: "model-radio", aria_hidden: true }
                span { class: "model-text",
                    span { class: "model-title",
                        span { class: "model-language", "{language_label(language)}" }
                        span { class: "model-name",
                            "{model_name(language)} · {format::bytes(model_size(language))}"
                        }
                    }
                    span { class: "model-help", "{model_help(language)}" }
                }
            }
            div { class: "model-state",
                match status {
                    ModelStatus::Ready => rsx! {
                        span { class: "voice-model-ready",
                            span { class: "voice-ok", aria_hidden: true }
                            "Downloaded"
                        }
                        button {
                            class: "button small",
                            onclick: move |_| voice.send(remove),
                            "Remove"
                        }
                    },
                    ModelStatus::Missing => rsx! {
                        if let Some(why) = failed {
                            span { class: "model-failed", title: "{why}",
                                span { class: "model-failed-title", "Download failed" }
                                span { class: "model-failed-why", "{why}" }
                            }
                        } else {
                            span { class: "model-missing", "Not downloaded" }
                        }
                        if chosen {
                            button {
                                class: "button small primary",
                                onclick: move |_| voice.send(VoiceCommand::Download(DownloadFrom::Settings)),
                                "Download"
                            }
                        }
                    },
                    ModelStatus::Downloading { done, total, .. } => rsx! {
                        div { class: "voice-model-progress",
                            DownloadBar { done, total }
                            div { class: "voice-card-count",
                                span { class: "mono", "{format::bytes(done)}" }
                                " of "
                                span { class: "mono", "{format::bytes(total)}" }
                                span { class: "spacer" }
                                button {
                                    class: "button small",
                                    onclick: move |_| voice.send(VoiceCommand::CancelDownload),
                                    "Cancel"
                                }
                            }
                        }
                    },
                }
            }
        }
    }
}

fn live_label(live: LiveTextRefresh) -> &'static str {
    match live {
        LiveTextRefresh::Auto => "Auto",
        LiveTextRefresh::EverySecond => "Every second",
        LiveTextRefresh::Off => "At each pause",
    }
}

/// The microphone's menu button, and its menu: the system default, then each microphone. A
/// chosen one that is not connected stays in the list, marked.
#[component]
fn MicrophoneChoice(
    chosen: Option<String>,
    microphones: Option<MicrophoneList>,
    mut menu: Signal<bool>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let listed = microphones.is_some();
    let MicrophoneList { default, mut names } = microphones.unwrap_or_default();
    // Before the list arrives, the chosen one counts as connected.
    let missing = chosen
        .as_ref()
        .filter(|chosen| listed && !names.contains(chosen))
        .cloned();
    if let Some(missing) = &missing {
        names.push(missing.clone());
    }
    let open = menu();
    let shown = match (&chosen, &default) {
        (Some(chosen), _) if missing.is_some() => format!("{chosen} \u{b7} {NOT_CONNECTED}"),
        (Some(chosen), _) => chosen.clone(),
        (None, Some(default)) => format!("{SYSTEM_DEFAULT} \u{b7} {default}"),
        (None, None) => SYSTEM_DEFAULT.to_owned(),
    };
    let mut pick = move |microphone: Option<String>| {
        menu.set(false);
        // `None` records from the system default.
        cockpit.change_desktop(|desktop| desktop.prefs.voice.microphone = microphone);
    };
    rsx! {
        span { class: "mic-choice-anchor",
            button {
                class: if open { "menu-button mic-choice raised" } else { "menu-button mic-choice" },
                aria_labelledby: MICROPHONE_LABEL_ID,
                aria_expanded: open,
                title: "{shown}",
                onclick: move |event| {
                    event.stop_propagation();
                    menu.set(!open);
                },
                span { class: "menu-button-label",
                    match (&chosen, &default) {
                        (Some(chosen), _) => rsx! {
                            "{chosen}"
                            if missing.is_some() {
                                span { class: "muted", " · {NOT_CONNECTED}" }
                            }
                        },
                        (None, Some(default)) => rsx! {
                            "{SYSTEM_DEFAULT}"
                            span { class: "muted", " · {default}" }
                        },
                        (None, None) => rsx! { "{SYSTEM_DEFAULT}" },
                    }
                }
                Icon { kind: IconKind::ChevronDown, size: 12 }
            }
            Presence { open,
                div {
                    class: "popover menu compact-menu mic-menu",
                    onclick: move |event| event.stop_propagation(),
                    button {
                        class: if chosen.is_none() { "menu-item two-lines chosen" } else { "menu-item two-lines" },
                        aria_pressed: chosen.is_none(),
                        onclick: move |_| pick(None),
                        span { class: "mic-menu-line",
                            span { class: "menu-label", "{SYSTEM_DEFAULT}" }
                            if chosen.is_none() {
                                Icon { kind: IconKind::Check, size: 14 }
                            }
                        }
                        if let Some(default) = &default {
                            span { class: "menu-sub", "{default}" }
                        }
                    }
                    if !names.is_empty() {
                        div { class: "menu-divider" }
                    }
                    for name in names {
                        {
                            let picked = chosen.as_ref() == Some(&name);
                            let absent = missing.as_ref() == Some(&name);
                            let value = name.clone();
                            rsx! {
                                button {
                                    key: "{name}",
                                    class: if picked { "menu-item chosen" } else { "menu-item" },
                                    aria_pressed: picked,
                                    title: "{name}",
                                    onclick: move |_| pick(Some(value.clone())),
                                    span { class: "menu-label", "{name}" }
                                    if absent {
                                        span { class: "menu-tag", "{NOT_CONNECTED}" }
                                    }
                                    if picked {
                                        Icon { kind: IconKind::Check, size: 14 }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// On a computer that cannot dictate, the tab says why, and offers dictation's files to a Windows
/// zip that came without them.
#[component]
pub fn VoiceTab(recording: Option<Command>, refused: Option<RefusedChord>) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let dictation = use_memo(move || voice.state.read().dictation.clone())();
    let offers_files =
        app_update::offers_speech_files(&cockpit.desktop.read().app_update, &dictation);
    match dictation {
        Dictation::Unavailable(why) => rsx! {
            div { class: "dialog-body voice-tab",
                h3 { class: "settings-title", "Dictation" }
                if offers_files {
                    SpeechFilesOffer { why: why.to_string() }
                } else {
                    p { class: "dialog-note", "Dictation is off on this computer: {why}." }
                }
            }
        },
        Dictation::NotBuilt | Dictation::Available => rsx! {
            VoiceSettings { recording, refused }
        },
    }
}

#[component]
fn VoiceSettings(recording: Option<Command>, refused: Option<RefusedChord>) -> Element {
    use strum::VariantArray;

    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let (prefs, keys): (VoicePrefs, _) = {
        let keys = cockpit.state.read().prefs.keys.clone();
        (cockpit.desktop.read().prefs.voice.clone(), keys)
    };
    let language = prefs.language;
    let (rows, microphones) = {
        let state = voice.state.read();
        let rows: Vec<(DictationLanguage, ModelRowState)> = DictationLanguage::VARIANTS
            .iter()
            .map(|&choice| (choice, state.model_row(choice == language)))
            .collect();
        (rows, state.microphones.clone())
    };
    // Listed at each opening of the tab, so a microphone plugged in since then shows.
    use_hook(move || voice.send(VoiceCommand::ListMicrophones));
    let mut menu = use_signal(|| false);
    rsx! {
        div {
            class: "dialog-body voice-tab",
            onclick: move |_| {
                if menu() {
                    menu.set(false);
                }
            },
            h3 { class: "settings-title", "Dictation" }
            div { class: "setting-row",
                div { class: "setting-text",
                    span { id: DICTATION_LABEL_ID, class: "setting-label", "Dictation" }
                    span { class: "setting-help",
                        "Talk instead of typing. The text goes in the message at the cursor. Off hides the mic and frees its key."
                    }
                }
                div { class: "segmented", role: "group", aria_labelledby: DICTATION_LABEL_ID,
                    for (enabled, label) in [(true, "On"), (false, "Off")] {
                        button {
                            key: "{label}",
                            class: if enabled == prefs.enabled { "segment chosen" } else { "segment" },
                            aria_pressed: enabled == prefs.enabled,
                            onclick: move |_| {
                                cockpit.change_desktop(|desktop| desktop.prefs.voice.enabled = enabled);
                                // Off hides the mic and frees the key that could stop it.
                                if !enabled {
                                    voice.send(VoiceCommand::Cancel);
                                }
                            },
                            "{label}"
                        }
                    }
                }
            }
            CommandRow {
                command: Command::Talk,
                chord: keys.chord(Command::Talk),
                changed: keys.is_changed(Command::Talk),
                recording: recording == Some(Command::Talk),
                refused: refused.filter(|refused| refused.command == Command::Talk),
            }
            div { class: "setting-row",
                div { class: "setting-text",
                    span { id: AFTER_LABEL_ID, class: "setting-label", "When you stop" }
                    span { class: "setting-help",
                        "Insert and send puts the text at the end of the message and sends it."
                    }
                }
                div { class: "segmented", role: "group", aria_labelledby: AFTER_LABEL_ID,
                    for &after in AfterDictation::VARIANTS {
                        button {
                            key: "{after_label(after)}",
                            class: if after == prefs.after { "segment chosen" } else { "segment" },
                            aria_pressed: after == prefs.after,
                            onclick: move |_| cockpit.change_desktop(|desktop| desktop.prefs.voice.after = after),
                            "{after_label(after)}"
                        }
                    }
                }
            }
            div { class: "setting-row",
                div { class: "setting-text",
                    span { id: MICROPHONE_LABEL_ID, class: "setting-label", "Microphone" }
                    span { class: "setting-help",
                        "System default follows the microphone this computer uses, and a dictation goes on when it changes, as when you plug in a headset. A chosen microphone that is not connected gives way to the system default."
                    }
                }
                MicrophoneChoice { chosen: prefs.microphone, microphones, menu }
            }
            h3 { class: "settings-title", "Speech model" }
            p { class: "model-intro",
                "Dictate in English, or in one of 25 languages. Each has its own model, which runs on this computer: your voice never leaves it."
            }
            div { class: "model-list", role: "radiogroup", aria_label: "Language",
                for (choice, ModelRowState { status, failed }) in rows {
                    ModelRow {
                        key: "{language_label(choice)}",
                        language: choice,
                        chosen: choice == language,
                        status,
                        failed,
                    }
                }
            }
            div { class: "setting-row",
                div { class: "setting-text",
                    span { id: LIVE_LABEL_ID, class: "setting-label", "Words while you talk" }
                    span { class: "setting-help",
                        "The strip above the message shows your words as you say them. Auto updates them as often as this computer allows: every half second on a fast one, every second or two on a slower one. At each pause updates them only when you stop for a moment, which takes the least work."
                    }
                }
                div { class: "segmented", role: "group", aria_labelledby: LIVE_LABEL_ID,
                    for &live in LiveTextRefresh::VARIANTS {
                        button {
                            key: "{live_label(live)}",
                            class: if live == prefs.live { "segment chosen" } else { "segment" },
                            aria_pressed: live == prefs.live,
                            onclick: move |_| cockpit.change_desktop(|desktop| desktop.prefs.voice.live = live),
                            "{live_label(live)}"
                        }
                    }
                }
            }
        }
    }
}
