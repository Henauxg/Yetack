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
use crate::ui::voice::{DownloadBar, model_languages, model_name, model_size};
use crate::voice_desk::{VoiceCommand, VoiceDesk};
use crate::voice_prefs::{
    AfterDictation, DictationModel, LiveTextRefresh, SpeechProcessor, VoicePrefs, WhisperLanguage,
};
use crate::voice_state::{
    CpuBecause, Dictation, DownloadFrom, GpuMissing, MicrophoneList, ModelRowState, ModelStatus,
    RunsOn,
};

const DICTATION_LABEL_ID: &str = "voice-dictation-label";
const AFTER_LABEL_ID: &str = "voice-after-label";
const MICROPHONE_LABEL_ID: &str = "voice-microphone-label";
const LIVE_LABEL_ID: &str = "voice-live-label";
const GPU_LABEL_ID: &str = "voice-gpu-label";
const WHISPER_LANGUAGE_LABEL_ID: &str = "voice-whisper-language-label";
const RUNS_LABEL_ID: &str = "voice-runs-label";
const KEEP_LABEL_ID: &str = "voice-keep-label";

/// Whether this build has GPU support: the `gpu` feature.
const GPU_BUILT: bool = cfg!(feature = "gpu");

/// The microphone choice that follows the system's.
const SYSTEM_DEFAULT: &str = "System default";
/// The mark of a chosen microphone that is not plugged in.
const NOT_CONNECTED: &str = "not connected";

/// The classes of the dot of "Runs on": green on a GPU, amber when the GPU cannot run the model,
/// grey otherwise.
const DOT_OK: &str = "runs-dot ok";
const DOT_WARN: &str = "runs-dot warn";
const DOT_IDLE: &str = "runs-dot";

fn after_label(after: AfterDictation) -> &'static str {
    match after {
        AfterDictation::Insert => "Insert the text",
        AfterDictation::InsertAndSend => "Insert and send",
    }
}

/// What the list says of `model`, under its name.
fn model_help(model: DictationModel) -> &'static str {
    match model {
        DictationModel::ParakeetUnifiedEn => {
            "Trained on English alone: it never switches to another language. By NVIDIA. NVIDIA Open Model License."
        }
        DictationModel::ParakeetUltra => {
            "Picks the language of each sentence: English, French, German, Spanish and 21 others. By Moondream, after NVIDIA's Parakeet. CC-BY-4.0."
        }
        DictationModel::WhisperTurbo => {
            "Knows 99 languages: it detects each sentence's language, or keeps to English. By OpenAI. MIT."
        }
    }
}

/// What a model's row shows at its right.
#[derive(Debug, PartialEq, Eq)]
enum RowEnd {
    /// The download's state, and its button.
    Download,
    /// "Needs a GPU", or "Needs a GPU build" in a build without GPU support, for a model that
    /// needs one without it, and Remove when its files are on this computer.
    NeedsGpu { removable: bool },
}

/// What a model that needs a GPU says without one, in a build with GPU support or without.
fn needs_gpu_label(built: bool) -> &'static str {
    if built {
        "Needs a GPU"
    } else {
        "Needs a GPU build"
    }
}

/// What the row of a model with `status` shows at its right. One that is `unusable` without a
/// GPU still shows a download that runs, and can be removed.
fn row_end(unusable: bool, status: ModelStatus) -> RowEnd {
    match status {
        _ if !unusable => RowEnd::Download,
        ModelStatus::Downloading { .. } => RowEnd::Download,
        ModelStatus::Ready => RowEnd::NeedsGpu { removable: true },
        ModelStatus::Missing => RowEnd::NeedsGpu { removable: false },
    }
}

/// When `model` is the one to choose.
fn model_best(model: DictationModel) -> &'static str {
    match model {
        DictationModel::ParakeetUnifiedEn => "Recommended for English without a GPU.",
        DictationModel::ParakeetUltra => "Recommended for other languages without a GPU.",
        DictationModel::WhisperTurbo => "Recommended with a GPU, in any language.",
    }
}

fn whisper_language_label(language: WhisperLanguage) -> &'static str {
    match language {
        WhisperLanguage::English => "English",
        WhisperLanguage::Detect => "Detect it",
    }
}

/// The classes of a row's CPU and GPU tags, where the model chosen runs `on`. On the chosen row
/// the tag it runs on is brighter, and a GPU that runs no model is dimmed on every row.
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
/// the model chosen runs, and `gpu` whether a GPU can run a model: a model that needs one is
/// greyed out without it. Whisper's row, chosen, also chooses its language.
#[component]
fn ModelRow(
    model: DictationModel,
    chosen: bool,
    status: ModelStatus,
    failed: Option<String>,
    on: Option<RunsOn>,
    gpu: bool,
    whisper_language: WhisperLanguage,
) -> Element {
    use strum::VariantArray;

    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let unusable = model.needs_gpu() && !gpu;
    let (cpu_tag, gpu_tag) = tag_classes(chosen, on.as_ref());
    let class = match (chosen, unusable) {
        (true, true) => "model-row chosen unusable",
        (true, false) => "model-row chosen",
        (false, true) => "model-row unusable",
        (false, false) => "model-row",
    };
    rsx! {
        div { class,
            button {
                class: "model-choice",
                role: "radio",
                aria_checked: chosen,
                disabled: unusable && !chosen,
                onclick: move |_| {
                    if !chosen {
                        cockpit.change_desktop(|desktop| desktop.prefs.voice.model = model);
                        voice.send(VoiceCommand::ModelChanged);
                    }
                },
                span { class: "model-radio", aria_hidden: true }
                span { class: "model-text",
                    span { class: "model-title",
                        span { class: "model-name", "{model_name(model)}" }
                        span { class: "model-tags",
                            if !model.needs_gpu() {
                                span { class: cpu_tag, "CPU" }
                            }
                            span { class: gpu_tag, "GPU" }
                        }
                    }
                    span { class: "model-meta",
                        "{model_languages(model)} · {format::bytes(model_size(model))}"
                    }
                    span { class: "model-best", "{model_best(model)}" }
                    span { class: "model-help", "{model_help(model)}" }
                }
            }
            div { class: "model-state",
                match row_end(unusable, status) {
                    RowEnd::NeedsGpu { removable } => rsx! {
                        span { class: "model-missing", {needs_gpu_label(GPU_BUILT)} }
                        if removable {
                            button {
                                class: "button small",
                                onclick: move |_| voice.send(VoiceCommand::RemoveModel(model)),
                                "Remove"
                            }
                        }
                    },
                    RowEnd::Download => rsx! {
                        ModelState { model, chosen, status, failed }
                    },
                }
            }
            Presence { open: chosen && model == DictationModel::WhisperTurbo && !unusable,
                div { class: "model-language-fold",
                    div { class: "model-language-clip",
                        div { class: "model-language",
                            span { id: WHISPER_LANGUAGE_LABEL_ID, "Language" }
                            div {
                                class: "segmented",
                                role: "group",
                                aria_labelledby: WHISPER_LANGUAGE_LABEL_ID,
                                for &language in WhisperLanguage::VARIANTS {
                                    button {
                                        key: "{whisper_language_label(language)}",
                                        class: if language == whisper_language { "segment chosen" } else { "segment" },
                                        aria_pressed: language == whisper_language,
                                        onclick: move |_| {
                                            cockpit.change_desktop(|desktop| desktop.prefs.voice.whisper_language = language);
                                        },
                                        "{whisper_language_label(language)}"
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

/// A model's download: its state, and the button that downloads it, cancels its download, or
/// removes it.
#[component]
fn ModelState(
    model: DictationModel,
    chosen: bool,
    status: ModelStatus,
    failed: Option<String>,
) -> Element {
    let voice: VoiceDesk = use_context();
    rsx! {
        match status {
            ModelStatus::Ready => rsx! {
                span { class: "voice-model-ready",
                    span { class: "voice-ok", aria_hidden: true }
                    "Downloaded"
                }
                button {
                    class: "button small",
                    onclick: move |_| voice.send(VoiceCommand::RemoveModel(model)),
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

/// Where `model`, the one chosen, runs `on`. `turned_off` says that the app turned the GPU off
/// after it stopped the app's last run. A model that runs only on a GPU runs nowhere without one.
fn runs_status(on: Option<&RunsOn>, turned_off: bool, model: DictationModel) -> RunsStatus {
    let status = runs_status_of(on, turned_off);
    if !model.needs_gpu() || on.and_then(GpuMissing::of).is_none() {
        return status;
    }
    let why = status
        .detail
        .unwrap_or_else(|| "The GPU is off.".to_owned());
    let value = if on == Some(&RunsOn::CpuInstead(CpuBecause::NotBuilt)) {
        "No GPU build"
    } else {
        "No GPU"
    };
    RunsStatus {
        dot: Some(DOT_WARN),
        value: value.to_owned(),
        detail: Some(format!("{} runs only on a GPU. {why}", model_name(model))),
    }
}

fn runs_status_of(on: Option<&RunsOn>, turned_off: bool) -> RunsStatus {
    let cpu = |dot, detail: Option<String>| RunsStatus {
        dot: Some(dot),
        value: "CPU".to_owned(),
        detail,
    };
    if turned_off {
        return cpu(
            DOT_WARN,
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
            dot: Some(DOT_OK),
            value: name.clone(),
            detail: Some("Through Vulkan.".to_owned()),
        },
        Some(RunsOn::Cpu) => cpu(DOT_IDLE, None),
        Some(RunsOn::CpuInstead(why)) => {
            let dot = match why {
                CpuBecause::NotBuilt | CpuBecause::NoneFound => DOT_IDLE,
                CpuBecause::LowMemory { .. } | CpuBecause::Restart | CpuBecause::Failed { .. } => {
                    DOT_WARN
                }
            };
            cpu(dot, Some(why.sentence()))
        }
        Some(RunsOn::Unknown(why)) => RunsStatus {
            dot: Some(DOT_WARN),
            value: "Unknown".to_owned(),
            detail: Some(why.clone()),
        },
    }
}

/// Where the tab says the model runs `on`, in a build with GPU support or without. Without it the
/// switch is locked, so a saved Off is the build's doing.
fn shown_on(on: Option<RunsOn>, built: bool) -> Option<RunsOn> {
    match on {
        Some(RunsOn::Cpu) if !built => Some(RunsOn::CpuInstead(CpuBecause::NotBuilt)),
        on => on,
    }
}

/// Where the speech model runs: a GPU by its name, or the CPU, and why not the GPU.
#[component]
fn RunsOnRow(on: Option<RunsOn>, turned_off: bool, model: DictationModel) -> Element {
    let RunsStatus { dot, value, detail } = runs_status(on.as_ref(), turned_off, model);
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
    let chosen_model = prefs.model;
    let (rows, microphones, on, gpu, turned_off) = {
        let state = voice.state.read();
        let rows: Vec<(DictationModel, ModelRowState)> = DictationModel::VARIANTS
            .iter()
            .map(|&model| (model, state.model_row(model, model == chosen_model)))
            .collect();
        let on = shown_on(
            state.runs_on(chosen_model, prefs.processor).cloned(),
            GPU_BUILT,
        );
        // As "Runs on" shows it: Whisper loaded on a GPU takes memory that the tab's later check
        // finds missing.
        let gpu = state
            .gpu_missing(DictationModel::WhisperTurbo, prefs.processor)
            .is_none();
        let turned_off =
            GPU_BUILT && state.gpu_turned_off && prefs.processor == SpeechProcessor::Cpu;
        (rows, state.microphones.clone(), on, gpu, turned_off)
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
                for (model, ModelRowState { status, failed }) in rows {
                    ModelRow {
                        key: "{model_name(model)}",
                        model,
                        chosen: model == chosen_model,
                        status,
                        failed,
                        on: on.clone(),
                        gpu,
                        whisper_language: prefs.whisper_language,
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
            RunsOnRow { on, turned_off, model: chosen_model }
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

    /// Whisper downloaded on a GPU, then the GPU turned off: its 886 MB can still go.
    #[test]
    fn a_model_that_needs_a_gpu_can_still_be_removed_and_its_download_cancelled() {
        let downloading = ModelStatus::Downloading {
            done: 10,
            total: 20,
            from: DownloadFrom::Settings,
        };

        assert_eq!(
            row_end(true, ModelStatus::Ready),
            RowEnd::NeedsGpu { removable: true }
        );
        assert_eq!(
            row_end(true, ModelStatus::Missing),
            RowEnd::NeedsGpu { removable: false }
        );
        assert_eq!(row_end(true, downloading), RowEnd::Download);
        assert_eq!(row_end(false, ModelStatus::Ready), RowEnd::Download);
    }

    #[test]
    fn a_model_that_needs_a_gpu_runs_nowhere_without_one() {
        let none = RunsOn::CpuInstead(CpuBecause::NoneFound);
        let whisper = DictationModel::WhisperTurbo;

        let without = runs_status(Some(&none), false, whisper);
        let off = runs_status(Some(&RunsOn::Cpu), false, whisper);
        let on_gpu = runs_status(
            Some(&RunsOn::Gpu("Example GPU 7000".to_owned())),
            false,
            whisper,
        );

        assert_eq!(
            without,
            RunsStatus {
                dot: Some("runs-dot warn"),
                value: "No GPU".to_owned(),
                detail: Some(
                    "Whisper turbo runs only on a GPU. No GPU found that can run it.".to_owned()
                ),
            }
        );
        assert_eq!(
            off.detail.as_deref(),
            Some("Whisper turbo runs only on a GPU. The GPU is off.")
        );
        assert_eq!(on_gpu.value, "Example GPU 7000");
    }

    /// A build from source without the `gpu` feature says so where the eye lands, and how to
    /// build one with it.
    #[test]
    fn a_build_without_gpu_support_says_so_and_how_to_get_one() {
        let not_built = RunsOn::CpuInstead(CpuBecause::NotBuilt);

        let whisper = runs_status(Some(&not_built), false, DictationModel::WhisperTurbo);
        let english = runs_status(Some(&not_built), false, DictationModel::ParakeetUnifiedEn);

        assert_eq!(
            whisper,
            RunsStatus {
                dot: Some("runs-dot warn"),
                value: "No GPU build".to_owned(),
                detail: Some(
                    "Whisper turbo runs only on a GPU. This build has no GPU support. Build it with --features gpu, as just run-gpu does."
                        .to_owned()
                ),
            }
        );
        assert_eq!(english.value, "CPU");
        assert_eq!(needs_gpu_label(false), "Needs a GPU build");
        assert_eq!(needs_gpu_label(true), "Needs a GPU");
    }

    /// The switch is locked in a build without GPU support, so a saved Off, from a build with it,
    /// says that the build has none, not that the GPU is off.
    #[test]
    fn a_build_without_gpu_support_says_so_with_the_gpu_off_too() {
        let not_built = RunsOn::CpuInstead(CpuBecause::NotBuilt);
        let gpu = RunsOn::Gpu("Example GPU 7000".to_owned());

        assert_eq!(shown_on(Some(RunsOn::Cpu), false), Some(not_built.clone()));
        assert_eq!(shown_on(Some(not_built.clone()), false), Some(not_built));
        assert_eq!(shown_on(None, false), None);
        assert_eq!(shown_on(Some(RunsOn::Cpu), true), Some(RunsOn::Cpu));
        assert_eq!(shown_on(Some(gpu.clone()), true), Some(gpu));
    }

    #[test]
    fn a_model_that_needs_a_gpu_where_nobody_knows_where_it_runs_says_so() {
        let unknown =
            RunsOn::Unknown("The speech library found no CPU module to run on.".to_owned());

        let status = runs_status(Some(&unknown), false, DictationModel::WhisperTurbo);

        assert_eq!(status.value, "Unknown");
    }

    #[test]
    fn runs_on_names_the_gpu_or_says_why_the_cpu_runs_it() {
        let english = DictationModel::ParakeetUnifiedEn;
        let on_gpu = runs_status(
            Some(&RunsOn::Gpu("Example GPU 7000".to_owned())),
            false,
            english,
        );
        let short = runs_status(
            Some(&RunsOn::CpuInstead(CpuBecause::LowMemory {
                gpu: "Example GPU 7000".to_owned(),
                free: 900 * 1024 * 1024,
                needs: 1_500_000_000,
            })),
            false,
            english,
        );
        let off = runs_status(Some(&RunsOn::Cpu), false, english);
        let looking = runs_status(None, false, english);
        let turned_off = runs_status(Some(&RunsOn::Cpu), true, english);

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
