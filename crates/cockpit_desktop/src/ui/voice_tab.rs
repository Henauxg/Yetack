//! Settings' Voice tab: dictation on or off, its key, what happens once it stops, the
//! microphone, the speech model and where it runs, and how often the live text comes up to date.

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
use crate::voice_prefs::{
    AfterDictation, DictationLanguage, LiveTextRefresh, SpeechProcessor, VoicePrefs,
};
use crate::voice_state::{
    CpuBecause, Dictation, DownloadFrom, MicrophoneList, ModelRowState, ModelStatus, RunsOn,
};

const DICTATION_LABEL_ID: &str = "voice-dictation-label";
const AFTER_LABEL_ID: &str = "voice-after-label";
const MICROPHONE_LABEL_ID: &str = "voice-microphone-label";
const LIVE_LABEL_ID: &str = "voice-live-label";
const GPU_LABEL_ID: &str = "voice-gpu-label";
const RUNS_LABEL_ID: &str = "voice-runs-label";
const KEEP_LABEL_ID: &str = "voice-keep-label";

/// Whether this build has GPU support: the `gpu` feature.
const GPU_BUILT: bool = cfg!(feature = "gpu");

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

/// The classes of a row's CPU and GPU tags, where the model of the language chosen runs `on`. On
/// the chosen row the tag it runs on is brighter, and a GPU that runs no model is dimmed on every
/// row.
fn tag_classes(chosen: bool, on: Option<&RunsOn>) -> (&'static str, &'static str) {
    const TAG: &str = "model-tag";
    const IN_USE: &str = "model-tag in-use";
    const OFF: &str = "model-tag off";
    match on {
        Some(RunsOn::Gpu(_)) => (TAG, if chosen { IN_USE } else { TAG }),
        Some(RunsOn::Cpu | RunsOn::CpuInstead(_)) => (if chosen { IN_USE } else { TAG }, OFF),
        Some(RunsOn::Unknown(_)) | None => (TAG, TAG),
    }
}

/// A model in the list, with where it can run, its languages and its state. A click on it chooses
/// it. Only the model chosen offers its download, and says why its last one failed. `on` is where
/// the model chosen runs.
#[component]
fn ModelRow(
    language: DictationLanguage,
    chosen: bool,
    status: ModelStatus,
    failed: Option<String>,
    on: Option<RunsOn>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let remove = if chosen {
        VoiceCommand::RemoveModel
    } else {
        VoiceCommand::RemoveOtherModel
    };
    let (cpu, gpu) = tag_classes(chosen, on.as_ref());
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
                        span { class: "model-name", "{model_name(language)}" }
                        span { class: "model-tags",
                            span { class: cpu, "CPU" }
                            span { class: gpu, "GPU" }
                        }
                    }
                    span { class: "model-meta",
                        "{language_label(language)} · {format::bytes(model_size(language))}"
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

/// Where the model runs, as the "Runs on" row shows it.
#[derive(Debug, PartialEq, Eq)]
struct RunsStatus {
    /// The dot's class: green on a GPU, amber when the GPU cannot run it, grey otherwise. `None`
    /// while the tab looks for a GPU.
    dot: Option<&'static str>,
    value: String,
    /// Why, under "Runs on".
    detail: Option<String>,
}

/// Where the model runs `on`. `turned_off` says that the app turned the GPU off after it stopped
/// the app's last run.
fn runs_status(on: Option<&RunsOn>, turned_off: bool) -> RunsStatus {
    const OK: &str = "runs-dot ok";
    const WARN: &str = "runs-dot warn";
    const IDLE: &str = "runs-dot";
    let cpu = |dot, detail: Option<String>| RunsStatus {
        dot: Some(dot),
        value: "CPU".to_owned(),
        detail,
    };
    if turned_off {
        return cpu(
            WARN,
            Some(
                "The app stopped while it started the GPU last time, so the GPU was turned off. Turn it on to try again."
                    .to_owned(),
            ),
        );
    }
    match on {
        None => RunsStatus {
            dot: None,
            value: "Looking for a GPU".to_owned(),
            detail: None,
        },
        Some(RunsOn::Gpu(name)) => RunsStatus {
            dot: Some(OK),
            value: name.clone(),
            detail: Some("Through Vulkan.".to_owned()),
        },
        Some(RunsOn::Cpu) => cpu(IDLE, None),
        Some(RunsOn::CpuInstead(why)) => match why {
            CpuBecause::NotBuilt => cpu(IDLE, Some("This build has no GPU support.".to_owned())),
            CpuBecause::NoneFound => cpu(IDLE, Some("No GPU found that can run it.".to_owned())),
            CpuBecause::LowMemory { gpu, free, needs } => cpu(
                WARN,
                Some(format!(
                    "{gpu} has only {} free, and the model needs {}.",
                    format::bytes(*free),
                    format::bytes(*needs)
                )),
            ),
            CpuBecause::Restart => cpu(WARN, Some("Restart the app to use the GPU.".to_owned())),
            CpuBecause::Failed { gpu, error } => cpu(WARN, Some(format!("{gpu} failed: {error}"))),
        },
        Some(RunsOn::Unknown(why)) => RunsStatus {
            dot: Some(WARN),
            value: "Unknown".to_owned(),
            detail: Some(why.clone()),
        },
    }
}

/// Where the speech model runs: a GPU by its name, or the CPU, and why not the GPU.
#[component]
fn RunsOnRow(on: Option<RunsOn>, turned_off: bool) -> Element {
    let RunsStatus { dot, value, detail } = runs_status(on.as_ref(), turned_off);
    rsx! {
        div { class: "setting-row",
            div { class: "setting-text",
                span { id: RUNS_LABEL_ID, class: "setting-label", "Runs on" }
                if let Some(detail) = detail {
                    span { class: "setting-help runs-why", title: "{detail}", "{detail}" }
                }
            }
            span { class: "runs-on", role: "status", aria_labelledby: RUNS_LABEL_ID,
                if let Some(dot) = dot {
                    span { class: dot, aria_hidden: true }
                } else {
                    span { class: "spinner", aria_hidden: true }
                }
                "{value}"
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
            div { class: "page-body voice-tab",
                h3 { class: "settings-title", "Dictation" }
                if offers_files {
                    SpeechFilesOffer { why: why.to_string() }
                } else {
                    p { class: "page-note", "Dictation is off on this computer: {why}." }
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
    let (rows, microphones, on, turned_off) = {
        let state = voice.state.read();
        let rows: Vec<(DictationLanguage, ModelRowState)> = DictationLanguage::VARIANTS
            .iter()
            .map(|&choice| (choice, state.model_row(choice == language)))
            .collect();
        let on = state.runs_on(language, prefs.processor).cloned();
        let turned_off = state.gpu_turned_off && prefs.processor == SpeechProcessor::Cpu;
        (rows, state.microphones.clone(), on, turned_off)
    };
    // The microphones and the GPU are looked for at each opening of the tab, so that a
    // microphone plugged in since then shows.
    use_hook(move || {
        voice.send(VoiceCommand::ListMicrophones);
        voice.send(VoiceCommand::LookForGpu);
    });
    let mut menu = use_signal(|| false);
    rsx! {
        div {
            class: "page-body voice-tab",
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
                                voice.send(VoiceCommand::KeepReadyChanged);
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
            p { class: "model-intro", "Each model runs on this computer: your voice never leaves it." }
            div { class: "model-list", role: "radiogroup", aria_label: "Speech model",
                for (choice, ModelRowState { status, failed }) in rows {
                    ModelRow {
                        key: "{language_label(choice)}",
                        language: choice,
                        chosen: choice == language,
                        status,
                        failed,
                        on: on.clone(),
                    }
                }
            }
            div { class: "setting-row",
                div { class: "setting-text",
                    span { id: GPU_LABEL_ID, class: "setting-label", "Use the GPU for the speech model" }
                    span { class: "setting-help",
                        "On runs it on a dedicated GPU when there is one. Off keeps it on the CPU, and loads no GPU driver."
                    }
                }
                div { class: "segmented", role: "group", aria_labelledby: GPU_LABEL_ID,
                    for (processor, label) in [(SpeechProcessor::Gpu, "On"), (SpeechProcessor::Cpu, "Off")] {
                        button {
                            key: "{label}",
                            class: if processor == prefs.processor { "segment chosen" } else { "segment" },
                            aria_pressed: processor == prefs.processor,
                            disabled: !GPU_BUILT,
                            onclick: move |_| {
                                cockpit.change_desktop(|desktop| desktop.prefs.voice.processor = processor);
                                voice.send(VoiceCommand::ProcessorChanged);
                            },
                            "{label}"
                        }
                    }
                }
            }
            RunsOnRow { on, turned_off }
            div { class: "setting-row",
                div { class: "setting-text",
                    span { id: KEEP_LABEL_ID, class: "setting-label", "Keep the speech model ready" }
                    span { class: "setting-help",
                        "Loads it when the app starts and keeps it in memory, so a dictation starts at once. Off unloads it after 10 minutes without a dictation."
                    }
                }
                div { class: "segmented", role: "group", aria_labelledby: KEEP_LABEL_ID,
                    for (keep, label) in [(true, "On"), (false, "Off")] {
                        button {
                            key: "{label}",
                            class: if keep == prefs.keep_ready { "segment chosen" } else { "segment" },
                            aria_pressed: keep == prefs.keep_ready,
                            onclick: move |_| {
                                cockpit.change_desktop(|desktop| desktop.prefs.voice.keep_ready = keep);
                                voice.send(VoiceCommand::KeepReadyChanged);
                            },
                            "{label}"
                        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tag_the_chosen_model_runs_on_is_brighter_and_an_unused_gpu_dims() {
        let gpu = RunsOn::Gpu("Example GPU 7000".to_owned());
        let instead = RunsOn::CpuInstead(CpuBecause::NoneFound);

        assert_eq!(
            tag_classes(true, Some(&gpu)),
            ("model-tag", "model-tag in-use")
        );
        assert_eq!(tag_classes(false, Some(&gpu)), ("model-tag", "model-tag"));
        assert_eq!(
            tag_classes(true, Some(&instead)),
            ("model-tag in-use", "model-tag off")
        );
        assert_eq!(
            tag_classes(false, Some(&RunsOn::Cpu)),
            ("model-tag", "model-tag off")
        );
        assert_eq!(tag_classes(true, None), ("model-tag", "model-tag"));
    }

    #[test]
    fn runs_on_names_the_gpu_or_says_why_the_cpu_runs_it() {
        let on_gpu = runs_status(Some(&RunsOn::Gpu("Example GPU 7000".to_owned())), false);
        let short = runs_status(
            Some(&RunsOn::CpuInstead(CpuBecause::LowMemory {
                gpu: "Example GPU 7000".to_owned(),
                free: 900 * 1024 * 1024,
                needs: 1_500_000_000,
            })),
            false,
        );
        let off = runs_status(Some(&RunsOn::Cpu), false);
        let looking = runs_status(None, false);
        let turned_off = runs_status(Some(&RunsOn::Cpu), true);

        assert_eq!(
            on_gpu,
            RunsStatus {
                dot: Some("runs-dot ok"),
                value: "Example GPU 7000".to_owned(),
                detail: Some("Through Vulkan.".to_owned()),
            }
        );
        assert_eq!(
            short,
            RunsStatus {
                dot: Some("runs-dot warn"),
                value: "CPU".to_owned(),
                detail: Some(
                    "Example GPU 7000 has only 900 MB free, and the model needs 1.4 GB.".to_owned()
                ),
            }
        );
        assert_eq!(off.dot, Some("runs-dot"));
        assert_eq!(off.detail, None);
        assert_eq!(looking.dot, None);
        assert_eq!(turned_off.dot, Some("runs-dot warn"));
        assert!(
            turned_off
                .detail
                .is_some_and(|detail| detail.contains("Turn it on to try again"))
        );
    }
}
