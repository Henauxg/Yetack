//! Dictation in the composer: the mic button and its menu of the agent's speech hints, the strip
//! that shows the recording and its text, and the card for the model's download, a failure, a
//! microphone that gave way to the system default, or the offer of speech hints. A dictation into
//! another agent shows a strip that leads back to it. A quote's comment, a question's "Other"
//! answer and a page's prompt have a mic and a row of words of their own.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use cockpit_app::format;
use cockpit_app::keymap::Command;
use cockpit_app::state::prompt_box::PromptField;
use cockpit_app::state::speech_hints::{self, SpeechHints};
use cockpit_app::state::{AppState, Popover, SettingsTab, actions, settings};
use cockpit_protocol::{AgentId, AgentStatus};
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::{Clock, Cockpit};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::{LEAVING, use_agent_presence, use_presence, use_screen_presence};
use crate::ui::{COMMENT_FIELD_ID, answer_field_id, dialog_height, prompt_field_id};
use crate::voice_desk::{VoiceCommand, VoiceDesk};
use crate::voice_hints::{self, HintsTask};
use crate::voice_prefs::{AfterDictation, DictationModel, VoicePrefs};
use crate::voice_state::{
    Destination, DownloadFrom, Field, LiveWords, MicMissing, ModelStatus, VoiceCard, VoicePhase,
    VoiceState, WarmUp,
};

/// How the level meter's bars stand against each other, so that one level reads as a voice.
const BARS: [f32; 12] = [
    0.45, 0.7, 0.95, 0.75, 1.0, 0.8, 0.55, 0.85, 0.65, 0.9, 0.5, 0.6,
];

/// The strip's clip, whose height follows its text.
const STRIP_CLIP_ID: &str = "voice-strip-clip";
/// How long a copy button says "Copied".
const COPIED_FOR: Duration = Duration::from_secs(1);

/// The mic, before Send: a click starts a dictation, which runs until the next click. It is off
/// for an exited agent, as the message field is. The card shows above it, unless the last
/// dictation started in a page's prompt that shows: that prompt's mic then shows the card.
#[component]
pub fn MicButton(agent: AgentId, exited: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let (enabled, after, keys, card, menu) = {
        let state = cockpit.state.read();
        let voice_prefs = &cockpit.desktop.read().prefs.voice;
        (
            voice_prefs.enabled,
            voice_prefs.after,
            state.prefs.keys.shown(Command::Talk),
            voice.state.read().card_prompt(&state).is_none(),
            state.ui.popover == Some(Popover::SpeechHints { agent }),
        )
    };
    let (available, phase, note, sends) = {
        let voice = voice.state.read();
        let desktop = cockpit.desktop.read();
        (
            voice.available(),
            voice.phase,
            mic_note(&voice, &desktop.prefs.voice, exited),
            stop_sends(&voice, after, &cockpit.state.read()),
        )
    };
    if !available || !enabled {
        return rsx! {};
    }
    let here = Destination::Message { agent };
    let recording = matches!(phase, VoicePhase::Recording { to, .. } if to == here);
    let finishing = matches!(phase, VoicePhase::Finishing { to, .. } if to == here);
    // A recording into the agent still stops from here.
    let off = exited && !recording;
    let class = match (recording, finishing) {
        (true, _) => "icon-button small mic-button recording",
        (_, true) => "icon-button small mic-button finishing",
        _ => "icon-button small mic-button",
    };
    let title = mic_title(
        MicState {
            here,
            phase,
            sends,
            exited,
            note,
        },
        &keys,
    );
    rsx! {
        span { class: "mic-anchor",
            button {
                class,
                aria_label: if recording { "Stop dictating" } else { "Dictate" },
                aria_pressed: recording,
                disabled: off,
                title,
                // The message keeps the focus and its caret, where the text goes.
                onmousedown: move |event| event.prevent_default(),
                onclick: move |_| voice.send(VoiceCommand::Click(Field::Message)),
                oncontextmenu: move |event| {
                    event.prevent_default();
                    event.stop_propagation();
                    cockpit.update(|state| voice_hints::toggle_menu(state, agent));
                },
                Icon { kind: IconKind::Mic, size: 16 }
                MicBadge { note, agent }
            }
            VoiceCardPopover { agent, here: card }
            HintsMenu { agent, open: menu, exited }
        }
    }
}

/// The mic's menu, from a right-click: the agent's speech hints, and ways to have the agent write
/// or update them.
#[component]
fn HintsMenu(agent: AgentId, open: bool, exited: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let kept = use_presence(open.then_some(()));
    let Some(shown) = kept else {
        return rsx! {};
    };
    let (hints, unsupported) = {
        let state = cockpit.state.read();
        (
            speech_hints::hints(&state, agent).cloned(),
            speech_hints::unsupported(&state, agent),
        )
    };
    let close = move || cockpit.update(|state| state.ui.popover = None);
    let class = if shown.leaving {
        "popover menu compact-menu hints-menu leaving"
    } else {
        "popover menu compact-menu hints-menu"
    };
    let ask = move |prompt: String| {
        cockpit.change_with_drafts(|state, drafts| {
            state.ui.popover = None;
            voice_hints::ask(drafts, agent, &prompt);
            Vec::new()
        });
    };
    let copy = move |prompt: String| {
        bridge::copy_to_clipboard(prompt);
        close();
    };
    rsx! {
        div {
            class,
            role: "menu",
            aria_label: "Speech hints",
            onclick: move |event| event.stop_propagation(),
            match (hints, unsupported) {
                (_, true) => rsx! {
                    div { class: "menu-title",
                        "No speech hints here"
                        div { class: "menu-sub", "This machine's Yetack is too old to look for them." }
                    }
                },
                (None, false) => rsx! {
                    div { class: "menu-title", "Looking for speech hints…" }
                },
                (Some(SpeechHints { file: Some(file), folder }), false) => {
                    let prompt = voice_hints::prompt(&file.path, HintsTask::Update);
                    let copied = prompt.clone();
                    let path = file.path.clone();
                    rsx! {
                        div { class: "menu-title",
                            span { class: "hints-count", "{hint_count(file.terms.len())}" }
                            div { class: "menu-sub mono", "{voice_hints::shown_path(&file.path, &folder)}" }
                        }
                        div { class: "menu-divider" }
                        if !exited {
                            button {
                                class: "menu-item",
                                role: "menuitem",
                                onclick: move |_| ask(prompt.clone()),
                                Icon { kind: IconKind::ArrowRight, size: 14 }
                                span { class: "menu-label", "Ask the agent to update them" }
                            }
                        }
                        button {
                            class: "menu-item",
                            role: "menuitem",
                            onclick: move |_| copy(copied.clone()),
                            Icon { kind: IconKind::Copy, size: 14 }
                            span { class: "menu-label", "Copy the prompt" }
                        }
                        button {
                            class: "menu-item",
                            role: "menuitem",
                            onclick: move |_| {
                                let path = path.clone();
                                cockpit.change(|state| {
                                    state.ui.popover = None;
                                    actions::open_file(state, agent, path, None);
                                    Vec::new()
                                });
                            },
                            Icon { kind: IconKind::File, size: 14 }
                            span { class: "menu-label", "Show the file" }
                        }
                    }
                }
                (Some(SpeechHints { file: None, folder }), false) => {
                    let prompt = voice_hints::prompt(&voice_hints::new_file(&folder), HintsTask::Write);
                    let copied = prompt.clone();
                    rsx! {
                        div { class: "menu-title",
                            "No speech hints here"
                            div { class: "menu-sub",
                                "Dictation looks for {voice_hints::hints_file()} from the agent's folder up."
                            }
                        }
                        div { class: "menu-divider" }
                        if !exited {
                            button {
                                class: "menu-item",
                                role: "menuitem",
                                onclick: move |_| ask(prompt.clone()),
                                Icon { kind: IconKind::ArrowRight, size: 14 }
                                span { class: "menu-label", "Ask the agent to write them" }
                            }
                        }
                        button {
                            class: "menu-item",
                            role: "menuitem",
                            onclick: move |_| copy(copied.clone()),
                            Icon { kind: IconKind::Copy, size: 14 }
                            span { class: "menu-label", "Copy the prompt" }
                        }
                    }
                }
            }
        }
    }
}

/// "38 speech hints", "1 speech hint".
fn hint_count(count: usize) -> String {
    if count == 1 {
        "1 speech hint".to_owned()
    } else {
        format!("{count} speech hints")
    }
}

/// The card above the mic of `agent`'s message, or of a page's prompt for `None`, when it shows
/// `here`: the model's download, why dictation stopped, or the offer of speech hints.
#[component]
fn VoiceCardPopover(agent: Option<AgentId>, here: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let (card, model) = {
        let state = voice.state.read();
        (state.card.clone(), state.model)
    };
    // Filtered once shown, so that a switch to another agent hides the offer at once.
    let Some(shown) = use_presence(card).filter(|shown| here && shown.value.shows_above(agent))
    else {
        return rsx! {};
    };
    let (keys, chosen) = {
        let state = cockpit.state.read();
        (
            state.prefs.keys.shown(Command::Talk),
            cockpit.desktop.read().prefs.voice.model,
        )
    };
    let class = if shown.leaving {
        "popover voice-card leaving"
    } else {
        "popover voice-card"
    };
    let close = move |_| voice.send(VoiceCommand::CloseCard);
    rsx! {
        div { class, role: "dialog", aria_label: "Dictation",
            match shown.value {
                VoiceCard::Model => match model {
                    ModelStatus::Missing => rsx! {
                        h3 { "Dictation needs a speech model" }
                        p {
                            "{model_name(chosen)}, {format::bytes(model_size(chosen))}, downloaded once. It runs on this computer: your voice never leaves it."
                            if chosen == DictationModel::ParakeetUnifiedEn {
                                " For other languages, choose {model_name(DictationModel::ParakeetUltra)} in Settings."
                            }
                        }
                        div { class: "voice-card-actions",
                            button { class: "button small", onclick: close, "Not now" }
                            button {
                                class: "button small primary",
                                onclick: move |_| voice.send(VoiceCommand::Download(DownloadFrom::Card)),
                                "Download"
                            }
                        }
                    },
                    ModelStatus::Downloading { done, total, .. } => rsx! {
                        h3 { "Downloading the speech model" }
                        DownloadBar { done, total }
                        div { class: "voice-card-count",
                            span { class: "mono", "{format::bytes(done)}" }
                            " of "
                            span { class: "mono", "{format::bytes(total)}" }
                            span { class: "spacer" }
                            button {
                                class: "button small",
                                title: "The download goes on. The mic and Settings show it.",
                                onclick: close,
                                "Hide"
                            }
                            button {
                                class: "button small",
                                onclick: move |_| voice.send(VoiceCommand::CancelDownload),
                                "Cancel"
                            }
                        }
                    },
                    ModelStatus::Ready => rsx! {
                        h3 { "The speech model is ready" }
                        p { "Hold {keys} and talk, or click the mic." }
                        div { class: "voice-card-actions",
                            button { class: "button small primary", onclick: close, "OK" }
                        }
                    },
                },
                VoiceCard::Failed(why) => rsx! {
                    h3 { "Dictation stopped" }
                    p { "{why}" }
                    div { class: "voice-card-actions",
                        button { class: "button small", onclick: close, "OK" }
                    }
                },
                VoiceCard::Fallback { chosen, using, missing } => rsx! {
                    h3 { "Recording from the system default" }
                    p { "{fallback_sentence(&chosen, using.as_deref(), missing)}" }
                    div { class: "voice-card-actions",
                        button { class: "button small", onclick: close, "OK" }
                    }
                },
                VoiceCard::NeedsGpu(missing) => rsx! {
                    h3 { "Whisper turbo needs a GPU" }
                    p { "{missing.sentence()}" }
                    div { class: "voice-card-actions",
                        button { class: "button small", onclick: close, "Not now" }
                        button {
                            class: "button small primary",
                            onclick: move |_| {
                                cockpit.update(|state| {
                                    settings::open(state);
                                    settings::show_tab(state, SettingsTab::Voice);
                                });
                                voice.send(VoiceCommand::CloseCard);
                            },
                            "Open Settings"
                        }
                    }
                },
                VoiceCard::OfferHints { agent, file } => rsx! {
                    HintsOffer { agent, file }
                },
            }
        }
    }
}

/// The card's offer of speech hints, when none were found for the agent dictated into.
#[component]
fn HintsOffer(agent: AgentId, file: PathBuf) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let mut copied = use_signal(|| false);
    let prompt = voice_hints::prompt(&file, HintsTask::Write);
    let to_copy = prompt.clone();
    rsx! {
        h3 { "No speech hints in this project" }
        p {
            "Dictation spells the project's names better with a list of them. The agent can write one in "
            span { class: "mono", "{voice_hints::hints_file()}" }
            "."
        }
        div { class: "voice-card-actions",
            button {
                class: "button small",
                onclick: move |_| voice.send(VoiceCommand::CloseCard),
                "Not now"
            }
            button {
                class: "button small",
                onclick: move |_| {
                    bridge::copy_to_clipboard(to_copy.clone());
                    copied.set(true);
                    spawn(async move {
                        tokio::time::sleep(COPIED_FOR).await;
                        copied.set(false);
                    });
                },
                if copied() { "Copied" } else { "Copy the prompt" }
            }
            button {
                class: "button small primary",
                onclick: move |_| {
                    let prompt = prompt.clone();
                    cockpit.with_drafts(|_, drafts| voice_hints::ask(drafts, agent, &prompt));
                    voice.send(VoiceCommand::CloseCard);
                },
                "Ask the agent"
            }
        }
    }
}

/// Why the dictation records from the system default, as the card says it.
fn fallback_sentence(chosen: &str, using: Option<&str>, missing: MicMissing) -> String {
    let using = using.unwrap_or("the system default");
    match missing {
        MicMissing::AtStart => {
            format!("{chosen} is not connected, so this dictation uses {using}.")
        }
        MicMissing::MidWay => {
            format!("{chosen} was disconnected. The dictation goes on with {using}.")
        }
    }
}

/// The model's download, as the app's update bar.
#[component]
pub fn DownloadBar(done: u64, total: u64) -> Element {
    let fraction = if total == 0 {
        0.0
    } else {
        (done as f64 / total as f64).min(1.0)
    };
    let percent = (fraction * 100.0).round();
    rsx! {
        span {
            class: "update-bar",
            role: "progressbar",
            aria_label: "Download of the speech model",
            aria_valuenow: "{percent}",
            span { style: "transform: scaleX({fraction})" }
        }
    }
}

/// The languages `model` writes, as its row in Settings says them.
pub fn model_languages(model: DictationModel) -> &'static str {
    match model {
        DictationModel::ParakeetUnifiedEn => "English",
        DictationModel::ParakeetUltra => "25 languages",
        DictationModel::WhisperTurbo => "99 languages",
    }
}

pub fn model_name(model: DictationModel) -> &'static str {
    match model {
        DictationModel::ParakeetUnifiedEn => "Parakeet unified EN",
        DictationModel::ParakeetUltra => "Parakeet Ultra",
        DictationModel::WhisperTurbo => "Whisper turbo",
    }
}

/// The size of `model`'s download.
pub fn model_size(model: DictationModel) -> u64 {
    #[cfg(feature = "voice")]
    {
        crate::voice_models::total_size(crate::voice_models::speech_model(model))
    }
    #[cfg(not(feature = "voice"))]
    {
        let _ = model;
        0
    }
}

/// Above the message while a dictation runs into it: the level and time, then the text, the
/// words since the last pause lighter. A dictation into a comment shows in the comment's box.
#[component]
pub fn VoiceStrip(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let (phase, heard, hints, sends) = {
        let state = voice.state.read();
        (
            state.phase,
            words_into(&state, Destination::Message { agent }),
            state.hints_given,
            stop_sends(
                &state,
                cockpit.desktop.read().prefs.voice.after,
                &cockpit.state.read(),
            ),
        )
    };
    let open = heard.as_ref().map(|_| agent);
    let Some(shown) = use_agent_presence(Some(agent), open) else {
        return rsx! {};
    };
    let hint = stop_hint(
        phase,
        sends,
        &cockpit.state.read().prefs.keys.shown(Command::Talk),
    );
    let finishing = matches!(phase, VoicePhase::Finishing { .. });
    let listening = heard.as_ref().is_some_and(|heard| heard.listening);
    rsx! {
        div { class: shown.class("voice-strip"), role: "status", aria_label: "Dictation",
            div {
                id: STRIP_CLIP_ID,
                class: "voice-strip-clip",
                onmounted: move |_| dialog_height::follow_content(STRIP_CLIP_ID),
                div { class: "voice-strip-body",
                    div { class: "voice-strip-head",
                        if finishing {
                            span { class: "voice-finishing",
                                span { class: "spinner", aria_hidden: true }
                                "Writing the last words"
                            }
                        } else if !listening {
                            span { class: "spinner", aria_hidden: true }
                        } else {
                            span { class: "voice-dot", aria_hidden: true }
                            LevelMeter {}
                            if let VoicePhase::Recording { since, .. } = phase {
                                RecordingTime { since }
                            }
                        }
                        span { class: "spacer" }
                        span { class: "voice-hint",
                            if hints > 0 {
                                "{hint_count(hints)} · "
                            }
                            "{hint}"
                            kbd { "Esc" }
                            " cancels"
                        }
                    }
                    div { class: "voice-live",
                        if let Some(heard) = heard {
                            DictationWords { heard }
                        }
                    }
                }
            }
        }
    }
}

/// Above the message of the agent on screen while a dictation runs into another one: which
/// agent, a button back to it, and the keys that stop and cancel. Enter here sends this agent's
/// message, not the dictation.
#[component]
pub fn AwayStrip(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let away = {
        let state = voice.state.read();
        let sends = stop_sends(
            &state,
            cockpit.desktop.read().prefs.voice.after,
            &cockpit.state.read(),
        );
        state
            .dictating()
            .filter(|&dictating| dictating != agent)
            .map(|dictating| (dictating, state.phase, sends))
    };
    let shown = use_agent_presence(Some(agent), away.map(|_| agent));
    // Kept for the exit: after Esc the phase is idle.
    let kept = use_presence(away);
    let (Some(shown), Some(kept)) = (shown, kept) else {
        return rsx! {};
    };
    let (to, phase, sends) = kept.value;
    let listening = voice.state.read().listening;
    let (title, hint) = {
        let state = cockpit.state.read();
        // An agent closed during the dictation has no title, and nothing to go back to.
        let title = state
            .agents
            .get(&to)
            .map(|entry| entry.summary.title.clone());
        let hint = away_hint(phase, sends, &state.prefs.keys.shown(Command::Talk));
        (title, hint)
    };
    rsx! {
        div {
            class: shown.class("voice-strip"),
            role: "status",
            aria_label: "Dictation into another agent",
            div { class: "voice-strip-clip",
                div { class: "voice-strip-body",
                    div { class: "voice-strip-head",
                        match phase {
                            VoicePhase::Recording { since, .. } => rsx! {
                                if listening {
                                    span { class: "voice-dot", aria_hidden: true }
                                    LevelMeter {}
                                    RecordingTime { since }
                                } else {
                                    span { class: "spinner", aria_hidden: true }
                                }
                                span {
                                    class: "voice-away",
                                    title: title.as_ref().map(|title| format!("Dictating into {title}")),
                                    if let Some(title) = &title {
                                        "Dictating into "
                                        b { "{title}" }
                                    } else {
                                        "Dictating into a closed agent"
                                    }
                                }
                            },
                            VoicePhase::Finishing { .. } | VoicePhase::Idle => rsx! {
                                span { class: "voice-finishing",
                                    span { class: "spinner", aria_hidden: true }
                                    span {
                                        class: "voice-away",
                                        title: title.as_ref().map(|title| format!("Writing the last words for {title}")),
                                        if let Some(title) = &title {
                                            "Writing the last words for "
                                            b { "{title}" }
                                        } else {
                                            "Writing the last words"
                                        }
                                    }
                                }
                            },
                        }
                        if let Some(title) = &title {
                            button {
                                class: "button small voice-go-back",
                                title: "Show {title}",
                                onclick: move |_| cockpit.update(|state| actions::select_agent(state, to)),
                                Icon { kind: IconKind::ArrowLeft, size: 12 }
                                "Go back"
                            }
                        }
                        span { class: "spacer" }
                        span { class: "voice-hint",
                            "{hint}"
                            kbd { "Esc" }
                            " cancels"
                        }
                    }
                }
            }
        }
    }
}

/// What a dictation shows of itself, in the strip or under a field.
#[derive(Debug, Clone, PartialEq)]
struct Heard {
    live: LiveWords,
    /// The recording stopped, and the last words are on their way.
    finishing: bool,
    /// The microphone is open.
    listening: bool,
    preparing: Option<WarmUp>,
}

/// What shows in place of a dictation's words.
#[derive(Debug, PartialEq, Eq)]
enum Shown {
    /// The words, or "Listening…" before the first.
    Words,
    /// The microphone is not open yet, while the model kept ready loads.
    NotListening,
    /// The GPU's warm-up, during which the words are kept.
    Preparing(WarmUp),
}

impl Heard {
    fn shown(&self) -> Shown {
        match (self.finishing, self.listening, self.preparing) {
            (true, _, _) | (false, true, None) => Shown::Words,
            (false, false, _) => Shown::NotListening,
            (false, true, Some(warm_up)) => Shown::Preparing(warm_up),
        }
    }
}

/// The dictation's words, or what it waits for: the microphone, while the model kept ready loads,
/// then the GPU's warm-up, during which the words are kept.
#[component]
fn DictationWords(heard: Heard) -> Element {
    match heard.shown() {
        Shown::Words => rsx! {
            LiveText { live: heard.live, finishing: heard.finishing }
        },
        Shown::NotListening => rsx! {
            span { class: "voice-waiting", "Not listening yet: the speech model is getting ready." }
        },
        Shown::Preparing(WarmUp { done, of }) => rsx! {
            Preparing { done, of }
        },
    }
}

/// In place of the words while the model warms up on the GPU, which its driver needs once after
/// an install or an update: `done` steps of `of`.
#[component]
fn Preparing(done: usize, of: usize) -> Element {
    let percent = (done * 100 / of.max(1)).min(100);
    let scale = format!("{}.{:02}", percent / 100, percent % 100);
    rsx! {
        span { class: "voice-preparing",
            span { class: "voice-finishing",
                span { class: "spinner", aria_hidden: true }
                "Preparing the GPU for dictation, once after an install or an update"
            }
            span {
                class: "update-bar",
                role: "progressbar",
                aria_label: "Preparing the GPU",
                aria_valuenow: "{percent}",
                span { style: "transform: scaleX({scale})" }
            }
            span { class: "voice-keep-talking", "Keep talking: your words show when it is ready." }
        }
    }
}

/// The words so far, the words since the last pause lighter, or "Listening…" before the first.
/// Once the recording stops, every word is final.
#[component]
fn LiveText(live: LiveWords, finishing: bool) -> Element {
    let listening = live.said.is_empty() && live.hearing.is_empty();
    rsx! {
        if listening && !finishing {
            span { class: "voice-hearing", "Listening…" }
        }
        span { class: "voice-said", "{live.said}" }
        if !live.said.is_empty() && !live.hearing.is_empty() {
            " "
        }
        span { class: if finishing { "voice-said" } else { "voice-hearing" }, "{live.hearing}" }
    }
}

/// Why a mic wears a dot: what a click shows instead of a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MicNote {
    /// The speech model's download.
    Download,
    /// Why the model chosen, which runs only on a GPU, cannot run.
    NeedsGpu(DictationModel),
}

/// The mics' dot, if any. A model that cannot run and is not downloaded either gets the dot that
/// says it cannot run, since a click shows that first. No dot shows on the mic of an `exited`
/// agent, which is off. No dot shows either while a dictation runs or finishes, since a click then
/// stops it or does nothing.
fn mic_note(voice: &VoiceState, prefs: &VoicePrefs, exited: bool) -> Option<MicNote> {
    if exited || voice.phase != VoicePhase::Idle {
        None
    } else if prefs.model.needs_gpu() && voice.gpu_missing(prefs.model, prefs.processor).is_some() {
        Some(MicNote::NeedsGpu(prefs.model))
    } else if voice.model != ModelStatus::Ready {
        Some(MicNote::Download)
    } else {
        None
    }
}

/// The dot on a mic: teal while the speech model is missing, amber while the model chosen cannot
/// run, as Settings' "Runs on" marks it. The mic writes into a field of `agent`, if any. A dot
/// drawn with its mic or its agent, as after a switch, draws at once.
#[component]
fn MicBadge(note: Option<MicNote>, agent: Option<AgentId>) -> Element {
    let Some(badge) = use_screen_presence(agent, note) else {
        return rsx! {};
    };
    let base = match badge.value {
        MicNote::Download => "mic-badge",
        MicNote::NeedsGpu(_) => "mic-badge warn",
    };
    let class = match (badge.leaving, badge.instant) {
        (true, _) => format!("{base} {LEAVING}"),
        (false, true) => format!("{base} instant"),
        (false, false) => base.to_owned(),
    };
    rsx! {
        span { class, aria_hidden: true }
    }
}

/// What a click on a mic with `note` shows, as its tooltip says it. `what` names a field besides
/// the message.
fn noted_title(note: MicNote, what: Option<&str>) -> String {
    match (note, what) {
        (MicNote::Download, None) => {
            "Dictate: a click shows the speech model's download".to_owned()
        }
        (MicNote::Download, Some(what)) => {
            format!("Dictate {what}: a click shows the speech model's download")
        }
        (MicNote::NeedsGpu(model), _) => {
            format!("{} needs a GPU: a click says why", model_name(model))
        }
    }
}

/// What a mic is in, for its tooltip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MicState {
    /// The field the mic writes into.
    here: Destination,
    phase: VoicePhase,
    /// A stop of the dictation that runs sends a message, as [`stop_sends`] says.
    sends: bool,
    /// The field's agent exited.
    exited: bool,
    note: Option<MicNote>,
}

/// The tooltip of a mic: what a click does now. The message's mic names no field.
fn mic_title(mic: MicState, keys: &str) -> String {
    let recording = matches!(mic.phase, VoicePhase::Recording { to, .. } if to == mic.here);
    // An exited agent's mic still stops a recording into its own field.
    if mic.exited && !recording {
        return "Resume the agent to dictate".to_owned();
    }
    let what = match mic.here {
        Destination::Message { .. } => None,
        Destination::Comment { .. } | Destination::Answer { .. } | Destination::Prompt(_) => {
            Some(field_name(mic.here))
        }
    };
    let what = what.as_deref();
    match (mic.phase, mic.note, what) {
        (VoicePhase::Recording { to, .. }, _, _) => stop_title(to, mic.sends, mic.here),
        (VoicePhase::Finishing { .. }, _, _) => "Finishing the dictation…".to_owned(),
        (VoicePhase::Idle, Some(note), _) => noted_title(note, what),
        (VoicePhase::Idle, None, None) => format!("Dictate: hold {keys}, or click"),
        (VoicePhase::Idle, None, Some(what)) => format!("Dictate {what}: hold {keys}, or click"),
    }
}

/// What a click on the mic of the field `here` does while a dictation into `to` runs: it stops
/// the dictation, from any mic. `sends` when the stop sends the message.
fn stop_title(to: Destination, sends: bool, here: Destination) -> String {
    let noun = field_noun(to);
    let field = if to.agent().is_some() && to.agent() != here.agent() {
        format!("the {noun} of another agent")
    } else if to != here && noun == field_noun(here) {
        // The answer of a question's other tab, or the prompt of another task page.
        format!("another {noun}")
    } else {
        format!("the {noun}")
    };
    if sends {
        format!("Stop and send {field}")
    } else {
        format!("Stop: the text goes in {field}")
    }
}

/// Whether `agent`'s `claude` process ended.
fn agent_exited(state: &AppState, agent: AgentId) -> bool {
    state
        .agents
        .get(&agent)
        .is_some_and(|entry| entry.summary.status == AgentStatus::Exited)
}

/// Whether a stop of the dictation that runs or finishes sends a message, with `after` chosen.
/// Only a message sends, and an exited agent takes none: the text then stays in its draft. A
/// closed agent takes none either, and a recording a dialog stopped goes in unsent.
fn stop_sends(voice: &VoiceState, after: AfterDictation, state: &AppState) -> bool {
    let to = match voice.phase {
        VoicePhase::Recording { to, .. } | VoicePhase::Finishing { to, covered: false } => to,
        VoicePhase::Finishing { covered: true, .. } | VoicePhase::Idle => return false,
    };
    let live = |agent| {
        state
            .agents
            .get(&agent)
            .is_some_and(|entry| entry.summary.status != AgentStatus::Exited)
    };
    after == AfterDictation::InsertAndSend
        && matches!(to, Destination::Message { agent } if live(agent))
}

/// The mic of a field besides the message: a quote's comment, a question's "Other" answer, or a
/// page's prompt. A click starts a dictation into the field, which runs until the
/// next click, and gives the field the focus, so that Enter and Esc reach it. It is off for an
/// exited agent, as the message's mic is. A page's prompt's mic has the card above it.
#[component]
pub fn FieldMic(to: Destination) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let (enabled, after, exited, keys) = {
        let state = cockpit.state.read();
        let voice_prefs = &cockpit.desktop.read().prefs.voice;
        let exited = to.agent().is_some_and(|agent| agent_exited(&state, agent));
        (
            voice_prefs.enabled,
            voice_prefs.after,
            exited,
            state.prefs.keys.shown(Command::Talk),
        )
    };
    let (available, phase, note, sends, card) = {
        let voice = voice.state.read();
        let desktop = cockpit.desktop.read();
        let state = cockpit.state.read();
        (
            voice.available(),
            voice.phase,
            mic_note(&voice, &desktop.prefs.voice, exited),
            stop_sends(&voice, after, &state),
            voice.card_prompt(&state),
        )
    };
    if !available || !enabled {
        return rsx! {};
    }
    let recording = matches!(phase, VoicePhase::Recording { to: into, .. } if into == to);
    let finishing = matches!(phase, VoicePhase::Finishing { to: into, .. } if into == to);
    let off = exited && !recording;
    let (size, icon) = match to {
        Destination::Prompt(_) => ("small", 16),
        Destination::Message { .. } | Destination::Comment { .. } | Destination::Answer { .. } => {
            ("tiny", 13)
        }
    };
    let class = match (recording, finishing) {
        (true, _) => format!("icon-button {size} mic-button recording"),
        (_, true) => format!("icon-button {size} mic-button finishing"),
        _ => format!("icon-button {size} mic-button"),
    };
    let what = field_name(to);
    let title = mic_title(
        MicState {
            here: to,
            phase,
            sends,
            exited,
            note,
        },
        &keys,
    );
    let field = to.field();
    let field_id = field_id(to);
    let button = rsx! {
        button {
            class,
            aria_label: if recording { "Stop dictating".to_owned() } else { format!("Dictate {what}") },
            aria_pressed: recording,
            disabled: off,
            title,
            // The field keeps its caret, where the text goes.
            onmousedown: move |event| event.prevent_default(),
            onclick: move |_| {
                bridge::focus_keeping_caret(&field_id);
                voice.send(VoiceCommand::Click(field));
            },
            Icon { kind: IconKind::Mic, size: icon }
            MicBadge { note, agent: to.agent() }
        }
    };
    match to {
        Destination::Prompt(prompt) => rsx! {
            span { class: "mic-anchor",
                {button}
                VoiceCardPopover { here: card == Some(prompt) }
            }
        },
        Destination::Message { .. } | Destination::Comment { .. } | Destination::Answer { .. } => {
            button
        }
    }
}

/// Returns true when a dictation runs or finishes into a field that `writes_into` accepts, and
/// stops it as Enter does. The button that would send the field's text then sends nothing: its
/// next press sends the text with the words in.
pub fn stop_dictation_first(voice: VoiceDesk, writes_into: impl Fn(Destination) -> bool) -> bool {
    let writing = voice.state.peek().writing();
    if !writing.is_some_and(writes_into) {
        return false;
    }
    voice.send(VoiceCommand::Stop);
    true
}

/// The field `to` names, as the mic's title says it.
fn field_name(to: Destination) -> String {
    format!("the {}", field_noun(to))
}

/// What [`field_name`] says, without "the".
fn field_noun(to: Destination) -> &'static str {
    match to {
        Destination::Message { .. } => "message",
        Destination::Comment { .. } => "comment",
        Destination::Answer { .. } => "answer",
        Destination::Prompt(PromptField::NewAgent) => "first message",
        Destination::Prompt(PromptField::Task(_)) => "prompt",
    }
}

/// The id of the field `to` names.
fn field_id(to: Destination) -> String {
    match to {
        Destination::Message { .. } => bridge::COMPOSER_ID.to_owned(),
        Destination::Comment { .. } => COMMENT_FIELD_ID.to_owned(),
        Destination::Answer { agent, item, asked } => answer_field_id(agent, item, asked),
        Destination::Prompt(field) => prompt_field_id(field),
    }
}

/// What the dictation that runs or finishes into `to` shows.
fn words_into(state: &VoiceState, to: Destination) -> Option<Heard> {
    let finishing = match state.phase {
        VoicePhase::Recording { to: into, .. } if into == to => false,
        VoicePhase::Finishing { to: into, .. } if into == to => true,
        VoicePhase::Idle | VoicePhase::Recording { .. } | VoicePhase::Finishing { .. } => {
            return None;
        }
    };
    Some(Heard {
        live: state.live.clone(),
        finishing,
        listening: state.listening,
        preparing: state.preparing,
    })
}

/// Under a field besides the message while a dictation runs into it: the level, the words, and
/// the keys that stop and cancel. It plays its exit with the last words.
#[component]
pub fn FieldWords(to: Destination) -> Element {
    let voice: VoiceDesk = use_context();
    let shown = words_into(&voice.state.read(), to);
    let Some(shown) = use_presence(shown) else {
        return rsx! {};
    };
    let heard = shown.value;
    let finishing = heard.finishing;
    rsx! {
        div {
            class: if shown.leaving { "field-voice leaving" } else { "field-voice" },
            role: "status",
            aria_label: "Dictation into {field_name(to)}",
            if finishing || !heard.listening {
                span { class: "spinner", aria_hidden: true }
            } else {
                LevelMeter {}
            }
            span { class: "field-voice-words",
                span {
                    DictationWords { heard }
                }
            }
            span { class: "field-voice-keys",
                if !finishing {
                    kbd { "Enter" }
                    " stops · "
                }
                kbd { "Esc" }
                " cancels"
            }
        }
    }
}

/// [`FieldWords`] in a row of their own, under a field with no key hints to give way to: the row
/// opens and closes with the dictation, and its height follows the words. A row open as it
/// mounts, as when its agent comes on screen, draws at once.
#[component]
pub fn FieldWordsRow(to: Destination, clip_id: String) -> Element {
    let voice: VoiceDesk = use_context();
    let open = words_into(&voice.state.read(), to).is_some();
    let open_at_mount = use_hook(|| open);
    let Some(shown) = use_presence(open.then_some(())) else {
        return rsx! {};
    };
    let class = match (shown.leaving, open_at_mount && shown.opening == 1) {
        (true, _) => "field-voice-row leaving",
        (false, true) => "field-voice-row instant",
        (false, false) => "field-voice-row",
    };
    let follow = clip_id.clone();
    rsx! {
        div { class,
            div {
                id: "{clip_id}",
                class: "field-voice-clip",
                onmounted: move |_| dialog_height::follow_content(&follow),
                div { class: "field-voice-body",
                    FieldWords { to }
                }
            }
        }
    }
}

/// How the recording stops, and what its text then does, as the strip says it. `sends` when the
/// stop sends the message.
fn stop_hint(phase: VoicePhase, sends: bool, keys: &str) -> String {
    let (verb, verbs) = stop_verbs(sends);
    match phase {
        VoicePhase::Recording { latched: false, .. } => format!("Release {keys} to {verb} · "),
        VoicePhase::Recording { latched: true, .. } => format!("{keys} again or Enter {verbs} · "),
        VoicePhase::Finishing { .. } | VoicePhase::Idle => String::new(),
    }
}

/// How a dictation into another agent stops, as its strip says it: Enter here would send this
/// agent's message, so only the talk key stops it. `sends` when the stop sends the message.
fn away_hint(phase: VoicePhase, sends: bool, keys: &str) -> String {
    let (verb, verbs) = stop_verbs(sends);
    match phase {
        VoicePhase::Recording { latched: false, .. } => format!("Release {keys} to {verb} · "),
        VoicePhase::Recording { latched: true, .. } => format!("{keys} again {verbs} · "),
        VoicePhase::Finishing { .. } | VoicePhase::Idle => String::new(),
    }
}

/// What a stop does to the text, as the strips say it: the verb, then its third person.
fn stop_verbs(sends: bool) -> (&'static str, &'static str) {
    if sends {
        ("send", "sends")
    } else {
        ("insert", "inserts")
    }
}

/// The microphone's level, as bars. It reads the level signal alone, so that only the meter
/// draws again 30 times a second.
#[component]
fn LevelMeter() -> Element {
    let voice: VoiceDesk = use_context();
    let level = (voice.level)();
    // From -60 dB, the quiet of a room, to 0 dB.
    let loudness = ((20.0 * level.max(1e-6).log10() + 60.0) / 60.0).clamp(0.0, 1.0);
    rsx! {
        span { class: "voice-meter", aria_hidden: true,
            for (index, weight) in BARS.iter().enumerate() {
                i { key: "{index}", style: "transform: scaleY({(loudness * weight).max(0.15)})" }
            }
        }
    }
}

/// The recording's time, which the app's clock updates each second.
#[component]
fn RecordingTime(since: Instant) -> Element {
    let clock: Clock = use_context();
    // Read for the tick alone.
    let _ = (clock.0)();
    let seconds = Instant::now().saturating_duration_since(since).as_secs();
    rsx! {
        span { class: "voice-time mono", "{seconds / 60}:{seconds % 60:02}" }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use cockpit_protocol::ItemId;
    use dioxus::dioxus_core::{AttributeValue, Mutation, Mutations};

    use super::*;

    thread_local! {
        static MIC: RefCell<Option<Signal<Mic>>> = const { RefCell::new(None) };
    }

    const WITHOUT_GPU: Option<MicNote> = Some(MicNote::NeedsGpu(DictationModel::WhisperTurbo));

    /// The agent whose mic a test draws, and the mic's dot.
    #[derive(Clone, Copy)]
    struct Mic {
        agent: AgentId,
        note: Option<MicNote>,
    }

    /// A mic of the first agent drawn with the dot of `at_start`, which the test changes.
    #[component]
    fn MicOnScreen(at_start: Option<MicNote>) -> Element {
        let mic = use_signal(|| Mic {
            agent: AgentId::new(1),
            note: at_start,
        });
        MIC.with(|slot| slot.replace(Some(mic)));
        let Mic { agent, note } = mic();
        rsx! {
            MicBadge { note, agent }
        }
    }

    /// A mic drawn alone, with the signal that holds its agent and its dot.
    struct DrawnMic {
        dom: VirtualDom,
        mic: Signal<Mic>,
    }

    impl DrawnMic {
        /// Draws a mic with the dot of `at_start`. Returns it with the classes of that draw.
        fn draw(at_start: Option<MicNote>) -> (Self, Vec<String>) {
            let mut dom = VirtualDom::new_with_props(MicOnScreen, MicOnScreenProps { at_start });
            let drawn = classes(&dom.rebuild_to_vec());
            let mic = MIC
                .with(|slot| *slot.borrow())
                .expect("the first draw keeps the signal");
            (Self { dom, mic }, drawn)
        }

        /// Gives the mic the dot of `note`. Returns the edits of that draw.
        fn change(&mut self, note: Option<MicNote>) -> Mutations {
            let agent = self.mic.peek().agent;
            self.switch(agent, note)
        }

        /// Draws the mic of `agent`, with the dot of `note`, as a switch to that agent does.
        /// Returns the edits of that draw.
        fn switch(&mut self, agent: AgentId, note: Option<MicNote>) -> Mutations {
            let mut signal = self.mic;
            self.dom.in_runtime(|| signal.set(Mic { agent, note }));
            self.dom.render_immediate_to_vec()
        }
    }

    /// Whether the draw took an element off the page.
    fn removes(mutations: &Mutations) -> bool {
        mutations
            .edits
            .iter()
            .any(|edit| matches!(edit, Mutation::ReplaceWith { .. } | Mutation::Remove { .. }))
    }

    fn classes(mutations: &Mutations) -> Vec<String> {
        mutations
            .edits
            .iter()
            .filter_map(|edit| match edit {
                Mutation::SetAttribute {
                    name: "class",
                    value: AttributeValue::Text(class),
                    ..
                } => Some(class.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_model_that_cannot_run_wears_an_amber_dot() {
        let (_mic, drawn) = DrawnMic::draw(WITHOUT_GPU);

        assert_eq!(drawn, ["mic-badge warn instant"]);
    }

    /// A dot that turns from teal to amber or back while it shows changes its class alone: it
    /// does not leave, and a dot drawn with its mic does not play its entry then.
    #[test]
    fn a_dot_changes_color_in_place() {
        let (mut came, _) = DrawnMic::draw(None);
        came.change(Some(MicNote::Download));
        let came_to_amber = came.change(WITHOUT_GPU);
        let came_to_teal = came.change(Some(MicNote::Download));
        let (mut drawn, _) = DrawnMic::draw(Some(MicNote::Download));
        let drawn_to_amber = drawn.change(WITHOUT_GPU);

        assert_eq!(came_to_amber.edits.len(), 1, "{came_to_amber:?}");
        assert_eq!(classes(&came_to_amber), ["mic-badge warn"]);
        assert_eq!(came_to_teal.edits.len(), 1, "{came_to_teal:?}");
        assert_eq!(classes(&came_to_teal), ["mic-badge"]);
        assert_eq!(drawn_to_amber.edits.len(), 1, "{drawn_to_amber:?}");
        assert_eq!(classes(&drawn_to_amber), ["mic-badge warn instant"]);
    }

    #[test]
    fn a_mic_says_a_model_without_its_gpu_before_its_missing_download() {
        use crate::voice_prefs::SpeechProcessor;

        let whisper = |processor| VoicePrefs {
            model: DictationModel::WhisperTurbo,
            processor,
            ..VoicePrefs::default()
        };
        let parakeet = VoicePrefs::default();
        let missing = VoiceState::default();
        let ready = VoiceState {
            model: ModelStatus::Ready,
            ..VoiceState::default()
        };

        assert_eq!(
            mic_note(&missing, &whisper(SpeechProcessor::Cpu), false),
            WITHOUT_GPU
        );
        assert_eq!(
            mic_note(&ready, &whisper(SpeechProcessor::Cpu), false),
            WITHOUT_GPU,
            "a downloaded model that cannot run says so too"
        );
        assert_eq!(
            mic_note(&missing, &whisper(SpeechProcessor::Gpu), false),
            Some(MicNote::Download),
            "until the app knows the GPU, the download comes first"
        );
        assert_eq!(
            mic_note(&missing, &parakeet, false),
            Some(MicNote::Download)
        );
        assert_eq!(mic_note(&ready, &parakeet, false), None);
        assert_eq!(
            noted_title(
                MicNote::NeedsGpu(DictationModel::WhisperTurbo),
                Some("the comment")
            ),
            "Whisper turbo needs a GPU: a click says why"
        );
        assert_eq!(
            noted_title(MicNote::Download, None),
            "Dictate: a click shows the speech model's download"
        );
    }

    #[test]
    fn an_exited_agents_mic_wears_no_dot() {
        use crate::voice_prefs::SpeechProcessor;

        let whisper = VoicePrefs {
            model: DictationModel::WhisperTurbo,
            processor: SpeechProcessor::Cpu,
            ..VoicePrefs::default()
        };
        let missing = VoiceState::default();

        assert_eq!(
            mic_note(&missing, &VoicePrefs::default(), true),
            None,
            "a click does nothing"
        );
        assert_eq!(mic_note(&missing, &whisper, true), None);
    }

    #[test]
    fn a_mic_wears_no_dot_while_a_dictation_runs() {
        use crate::voice_prefs::SpeechProcessor;

        let whisper = VoicePrefs {
            model: DictationModel::WhisperTurbo,
            processor: SpeechProcessor::Cpu,
            ..VoicePrefs::default()
        };
        let to = Destination::Prompt(PromptField::NewAgent);
        let recording = VoiceState {
            phase: VoicePhase::Recording {
                to,
                since: Instant::now(),
                latched: true,
            },
            ..VoiceState::default()
        };
        let finishing = VoiceState {
            phase: VoicePhase::Finishing { to, covered: false },
            ..VoiceState::default()
        };

        assert_eq!(
            mic_note(&recording, &whisper, false),
            None,
            "a click stops the dictation"
        );
        assert_eq!(
            mic_note(&recording, &VoicePrefs::default(), false),
            None,
            "a model switched to one not downloaded waits for the dictation's end too"
        );
        assert_eq!(mic_note(&finishing, &whisper, false), None);
    }

    /// A dot drawn with its mic, as when a switch shows a question's "Other" answer, shows at
    /// once. A dot that comes while its mic is on screen plays its entry.
    #[test]
    fn a_mic_badge_drawn_with_its_mic_shows_at_once() {
        let (_drawn_missing, at_mount) = DrawnMic::draw(Some(MicNote::Download));
        let (mut on_screen, before) = DrawnMic::draw(None);
        let later = classes(&on_screen.change(Some(MicNote::Download)));

        assert_eq!(at_mount, ["mic-badge instant"]);
        assert!(before.is_empty());
        assert_eq!(later, ["mic-badge"]);
    }

    /// A switch between an agent whose mic wears the dot and an exited one, whose mic wears none,
    /// draws the other agent's mic at once. The agent on screen that exits sees its dot leave.
    // The dot's exit waits on a Tokio timer.
    #[tokio::test]
    async fn a_switch_draws_the_other_agents_dot_at_once() {
        let (mut mic, _) = DrawnMic::draw(Some(MicNote::Download));
        let to_exited = mic.switch(AgentId::new(2), None);
        let back = classes(&mic.switch(AgentId::new(1), Some(MicNote::Download)));
        let to_live = mic.switch(AgentId::new(3), Some(MicNote::Download));
        let exits = classes(&mic.change(None));

        assert!(classes(&to_exited).is_empty(), "{to_exited:?}");
        assert!(removes(&to_exited), "{to_exited:?}");
        assert_eq!(back, ["mic-badge instant"]);
        assert!(to_live.edits.is_empty(), "{to_live:?}");
        assert_eq!(exits, ["mic-badge leaving"]);
    }

    #[test]
    fn a_dictation_shows_no_words_until_its_microphone_opens() {
        let to = Destination::Message {
            agent: AgentId::new(1),
        };
        let warm_up = WarmUp { done: 2, of: 7 };
        let mut state = VoiceState {
            phase: VoicePhase::Recording {
                to,
                since: Instant::now(),
                latched: true,
            },
            live: LiveWords {
                said: "Run the".to_owned(),
                hearing: String::new(),
            },
            preparing: Some(warm_up),
            ..VoiceState::default()
        };
        let shown = |state: &VoiceState| words_into(state, to).map(|heard| heard.shown());

        assert_eq!(shown(&state), Some(Shown::NotListening));
        state.listening = true;
        assert_eq!(shown(&state), Some(Shown::Preparing(warm_up)));
        state.preparing = None;
        assert_eq!(shown(&state), Some(Shown::Words));
        state.listening = false;
        state.phase = VoicePhase::Finishing { to, covered: false };
        assert_eq!(
            shown(&state),
            Some(Shown::Words),
            "a stopped dictation shows its last words"
        );
        assert_eq!(
            words_into(&state, Destination::Prompt(PromptField::NewAgent)),
            None
        );
    }

    /// The "Other" answer of the first agent's question, and the mic of that field, idle.
    fn answer_mic() -> MicState {
        MicState {
            here: Destination::Answer {
                agent: AgentId::new(1),
                item: ItemId::new(7),
                asked: 0,
            },
            phase: VoicePhase::Idle,
            sends: false,
            exited: false,
            note: None,
        }
    }

    /// Recording into `to`, started by a click.
    fn recording_into(to: Destination) -> VoicePhase {
        VoicePhase::Recording {
            to,
            since: Instant::now(),
            latched: true,
        }
    }

    #[test]
    fn a_field_mic_without_its_model_says_a_click_shows_the_download() {
        let idle = answer_mic();
        let missing = MicState {
            note: Some(MicNote::Download),
            ..idle
        };
        let exited = MicState {
            exited: true,
            ..missing
        };
        // An exited agent's mic still stops a recording into its own field.
        let recording = MicState {
            phase: recording_into(idle.here),
            note: None,
            ..exited
        };

        assert_eq!(
            mic_title(missing, "Ctrl+Space"),
            "Dictate the answer: a click shows the speech model's download"
        );
        assert_eq!(
            mic_title(exited, "Ctrl+Space"),
            "Resume the agent to dictate"
        );
        assert_eq!(
            mic_title(idle, "Ctrl+Space"),
            "Dictate the answer: hold Ctrl+Space, or click"
        );
        assert_eq!(
            mic_title(recording, "Ctrl+Space"),
            "Stop: the text goes in the answer"
        );
    }

    #[test]
    fn a_mic_says_a_click_stops_a_dictation_into_another_field() {
        let message = Destination::Message {
            agent: AgentId::new(1),
        };
        let elsewhere = Destination::Message {
            agent: AgentId::new(2),
        };
        let page = Destination::Prompt(PromptField::NewAgent);
        let other_answer = Destination::Answer {
            agent: AgentId::new(1),
            item: ItemId::new(7),
            asked: 1,
        };
        let into = |to, sends| MicState {
            phase: recording_into(to),
            sends,
            ..answer_mic()
        };
        let title = |mic| mic_title(mic, "Ctrl+Space");

        assert_eq!(
            title(into(message, false)),
            "Stop: the text goes in the message"
        );
        assert_eq!(title(into(message, true)), "Stop and send the message");
        assert_eq!(
            title(into(elsewhere, true)),
            "Stop and send the message of another agent"
        );
        assert_eq!(
            title(into(page, false)),
            "Stop: the text goes in the first message"
        );
        assert_eq!(
            title(into(other_answer, false)),
            "Stop: the text goes in another answer",
            "the answer of the question's next tab"
        );
        assert_eq!(
            title(MicState {
                exited: true,
                ..into(message, false)
            }),
            "Resume the agent to dictate",
            "an exited agent's mic is off"
        );
        assert_eq!(
            title(MicState {
                here: page,
                ..into(message, false)
            }),
            "Stop: the text goes in the message of another agent",
            "a page has no agent of its own"
        );
    }

    #[test]
    fn a_mic_says_another_only_for_another_field_of_its_kind() {
        use cockpit_app::machine::MachineId;
        use cockpit_app::state::pages::TaskTab;
        use cockpit_app::state::tasks::TaskKey;
        use cockpit_protocol::TaskId;

        let new_task = Destination::Prompt(PromptField::Task(TaskTab::New));
        let saved_task = Destination::Prompt(PromptField::Task(TaskTab::Saved(TaskKey {
            machine: MachineId::new(1),
            task: TaskId::new(4),
        })));
        let new_agent = Destination::Prompt(PromptField::NewAgent);
        let message = Destination::Message {
            agent: AgentId::new(1),
        };
        let title = |here, to| {
            mic_title(
                MicState {
                    here,
                    phase: recording_into(to),
                    ..answer_mic()
                },
                "Ctrl+Space",
            )
        };

        assert_eq!(
            title(new_task, saved_task),
            "Stop: the text goes in another prompt"
        );
        assert_eq!(
            title(saved_task, saved_task),
            "Stop: the text goes in the prompt",
            "its own prompt"
        );
        assert_eq!(
            title(new_agent, new_task),
            "Stop: the text goes in the prompt"
        );
        assert_eq!(
            title(message, new_task),
            "Stop: the text goes in the prompt"
        );
        assert_eq!(
            title(answer_mic().here, message),
            "Stop: the text goes in the message",
            "the message of the answer's own agent"
        );
    }

    #[test]
    fn a_mic_says_a_click_waits_while_the_last_words_come() {
        let mic = answer_mic();
        let finishing = |to| MicState {
            phase: VoicePhase::Finishing { to, covered: false },
            ..mic
        };
        let message = Destination::Message {
            agent: AgentId::new(1),
        };

        assert_eq!(
            mic_title(finishing(mic.here), "Ctrl+Space"),
            "Finishing the dictation…"
        );
        assert_eq!(
            mic_title(finishing(message), "Ctrl+Space"),
            "Finishing the dictation…"
        );
    }

    #[test]
    fn a_stop_sends_only_the_message_of_a_live_agent() {
        use cockpit_app::state::{state_with, summary};

        let state = state_with(vec![
            summary(1, AgentStatus::Exited),
            summary(2, AgentStatus::Idle),
        ]);
        let dictating = |phase| VoiceState {
            phase,
            ..VoiceState::default()
        };
        let message = |id| Destination::Message {
            agent: AgentId::new(id),
        };
        let sends = |phase| stop_sends(&dictating(phase), AfterDictation::InsertAndSend, &state);

        assert!(sends(recording_into(message(2))));
        assert!(sends(VoicePhase::Finishing {
            to: message(2),
            covered: false
        }));
        assert!(!stop_sends(
            &dictating(recording_into(message(2))),
            AfterDictation::Insert,
            &state
        ));
        assert!(
            !sends(recording_into(message(1))),
            "an exited agent takes no message"
        );
        assert!(
            !sends(recording_into(message(3))),
            "a closed agent takes no message"
        );
        assert!(
            !sends(VoicePhase::Finishing {
                to: message(2),
                covered: true
            }),
            "a recording a dialog stopped goes in unsent"
        );
        assert!(
            !sends(recording_into(Destination::Answer {
                agent: AgentId::new(2),
                item: ItemId::new(7),
                asked: 0,
            })),
            "only the message sends"
        );
        assert!(!sends(recording_into(Destination::Prompt(
            PromptField::NewAgent
        ))));
        assert!(!sends(VoicePhase::Idle));
    }

    #[test]
    fn the_strip_says_whether_the_stop_sends() {
        let to = Destination::Message {
            agent: AgentId::new(1),
        };
        let held = VoicePhase::Recording {
            to,
            since: Instant::now(),
            latched: false,
        };
        let tapped = VoicePhase::Recording {
            to,
            since: Instant::now(),
            latched: true,
        };

        assert_eq!(
            stop_hint(held, false, "Ctrl+Space"),
            "Release Ctrl+Space to insert · "
        );
        assert_eq!(
            stop_hint(held, true, "Ctrl+Space"),
            "Release Ctrl+Space to send · "
        );
        assert_eq!(
            stop_hint(tapped, true, "Ctrl+Space"),
            "Ctrl+Space again or Enter sends · "
        );
        assert_eq!(
            stop_hint(
                VoicePhase::Finishing { to, covered: false },
                false,
                "Ctrl+Space"
            ),
            ""
        );
    }

    #[test]
    fn the_strip_of_another_agent_stops_with_the_talk_key_alone() {
        let to = Destination::Message {
            agent: AgentId::new(1),
        };
        let tapped = VoicePhase::Recording {
            to,
            since: Instant::now(),
            latched: true,
        };
        let held = VoicePhase::Recording {
            to,
            since: Instant::now(),
            latched: false,
        };

        assert_eq!(
            away_hint(tapped, false, "Ctrl+Space"),
            "Ctrl+Space again inserts · "
        );
        assert_eq!(
            away_hint(held, true, "Ctrl+Space"),
            "Release Ctrl+Space to send · "
        );
    }

    #[test]
    fn the_card_says_which_microphone_the_dictation_uses_and_why() {
        assert_eq!(
            fallback_sentence("Headset", Some("Built-in microphone"), MicMissing::AtStart),
            "Headset is not connected, so this dictation uses Built-in microphone."
        );
        assert_eq!(
            fallback_sentence("Headset", None, MicMissing::MidWay),
            "Headset was disconnected. The dictation goes on with the system default."
        );
    }
}
