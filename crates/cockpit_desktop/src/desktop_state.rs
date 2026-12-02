//! What the desktop app holds beside the shared state: the values of features only the desktop
//! has. A rule over both is the desktop's, and takes both.

use cockpit_app::state::AppState;
use serde::{Deserialize, Serialize};

use crate::app_update::{AppUpdate, UpdatePrefs};
use crate::local::LocalDaemon;
use crate::voice_prefs::VoicePrefs;

/// The desktop's own state, in a signal beside the shared one (`Cockpit::desktop`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DesktopState {
    pub prefs: DesktopPrefs,
    /// The desktop's own dialog. The window shows one dialog at a time: this one, or the shared
    /// state's (`UiState::dialog`), whichever opened last.
    pub dialog: Option<DesktopDialog>,
    /// This computer's daemon, beside what the shared state knows of it.
    pub local: LocalDaemon,
    /// The app's own newer release, and its update.
    pub app_update: AppUpdate,
}

impl DesktopState {
    /// Opens `dialog` in the place of the shared state's: the window shows one dialog at a time.
    pub fn open_dialog(&mut self, state: &mut AppState, dialog: DesktopDialog) {
        state.ui.dialog = None;
        self.dialog = Some(dialog);
    }
}

/// The dialogs of features only the desktop has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopDialog {
    /// The app's own newer release, and its update.
    AppUpdate,
    /// "Where should agents run?" for this computer, while servers are in use.
    NoDaemon,
    /// The update screens of this computer's background service.
    ServiceUpdate,
    /// Names the busy agents before the restart of this computer's background service, which would
    /// end their turns.
    ConfirmRestart,
}

/// The desktop's own preferences, which `prefs.json` keeps beside the shared ones.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopPrefs {
    pub voice: VoicePrefs,
    pub updates: UpdatePrefs,
}
