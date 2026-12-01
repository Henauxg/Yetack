use cockpit_app::state::AppState;

use crate::phone_state::PhoneState;
use crate::platform::Platform;
use crate::storage::Storage;

/// What the app starts with.
#[derive(Clone)]
pub struct Startup {
    pub platform: Platform,
    pub state: AppState,
    pub phone: PhoneState,
    pub run: Run,
}

#[derive(Clone)]
pub enum Run {
    /// Reaches the servers, whose list is in the app's folder.
    Live(Storage),
    /// Shows the state as it is and reaches nothing: the demo's, or the error that kept the app
    /// from its folder.
    Still,
}
