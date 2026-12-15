//! Dictation in the window: the talk key and the mic buttons start and stop recordings, the
//! worker's events update [`VoiceState`], and the final text goes into the message, a comment, a
//! question's "Other" answer or the new agent's first message.
//!
//! The state and the level are signals of their own: the level changes 30 times a second, and
//! only the meter reads it.

use dioxus::prelude::*;

use crate::app_update;
use crate::connection::Cockpit;
use crate::voice_prefs::DictationLanguage;
use crate::voice_state::{self, DownloadFrom, Field, FieldState, VoicePhase, VoiceState};

/// What the window asks of dictation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceCommand {
    /// The talk key went down, in the field it names.
    Press(Field),
    /// The talk key came up.
    Release,
    /// The window lost the focus with the talk key down.
    Blur,
    /// The mic button of the message or of another field.
    Click(Field),
    /// Esc, or dictation turned off.
    Cancel,
    /// Enter in the field the dictation goes to.
    Stop,
    /// A dialog covered the field dictated into, or the field closed, gave way to another, or went
    /// with its agent or its dialog.
    FieldChanged,
    Download(DownloadFrom),
    CancelDownload,
    /// Removes the model of the language chosen.
    RemoveModel,
    /// Removes the model of the other language.
    RemoveOtherModel,
    /// The language changed in Settings, and with it the model.
    LanguageChanged,
    CloseCard,
    /// Settings' Voice tab opened: it lists the microphones.
    ListMicrophones,
    /// Settings' Voice tab opened: it asks where the speech model would run.
    LookForGpu,
    /// The switch "Use the GPU for the speech model" changed.
    ProcessorChanged,
    /// Dictation, or "Keep the speech model ready", changed in Settings: the model loads now and
    /// stays, or may unload.
    KeepReadyChanged,
    /// Dictation's files are in place: a speech library that was missing loads.
    LookForLibrary,
    /// The update put its files in place, and dictation is idle: it turns off until the restart.
    UpdatePlaced,
}

#[derive(Clone, Copy)]
pub struct VoiceDesk {
    pub state: Signal<VoiceState>,
    /// The microphone's level while it records, from 0 to 1.
    pub level: Signal<f32>,
    commands: Coroutine<VoiceCommand>,
}

impl VoiceDesk {
    pub fn send(&self, command: VoiceCommand) {
        self.commands.send(command);
    }
}

/// Starts dictation's task, and provides the [`VoiceDesk`] to every component.
pub fn use_voice(cockpit: Cockpit) -> VoiceDesk {
    let state = use_signal(move || initial_state(cockpit.desktop.peek().prefs.voice.language));
    let level = use_signal(|| 0.0_f32);
    let commands = use_coroutine(move |commands: UnboundedReceiver<VoiceCommand>| {
        run(cockpit, state, level, commands)
    });
    // A field that closes, or that a dialog covers, stops the recording into it. A field gone with
    // its agent or its dialog cancels the recording and drops its text.
    let field = use_memo(move || {
        let to = state.read().writing()?;
        Some(voice_state::field_state(
            to,
            &cockpit.state.read(),
            &cockpit.drafts.read(),
            cockpit.desktop.read().dialog.is_some(),
        ))
    });
    use_effect(move || {
        if field().is_some_and(|field| field != FieldState::Open) {
            commands.send(VoiceCommand::FieldChanged);
        }
    });
    let placed = use_memo(move || app_update::files_placed(&cockpit.desktop.read().app_update));
    let idle = use_memo(move || state.read().phase == VoicePhase::Idle);
    use_effect(move || {
        if placed() && idle() {
            commands.send(VoiceCommand::UpdatePlaced);
        }
    });
    use_context_provider(|| VoiceDesk {
        state,
        level,
        commands,
    })
}

#[cfg(feature = "voice")]
fn initial_state(language: DictationLanguage) -> VoiceState {
    crate::voice_engine::initial_state(language)
}

/// This build has no dictation: the window shows none.
#[cfg(not(feature = "voice"))]
fn initial_state(_: DictationLanguage) -> VoiceState {
    VoiceState::default()
}

#[cfg(feature = "voice")]
async fn run(
    cockpit: Cockpit,
    state: Signal<VoiceState>,
    level: Signal<f32>,
    commands: UnboundedReceiver<VoiceCommand>,
) {
    crate::voice_engine::run(cockpit, state, level, commands).await;
}

#[cfg(not(feature = "voice"))]
async fn run(
    _: Cockpit,
    _: Signal<VoiceState>,
    _: Signal<f32>,
    mut commands: UnboundedReceiver<VoiceCommand>,
) {
    use futures_util::StreamExt;

    while commands.next().await.is_some() {}
}
