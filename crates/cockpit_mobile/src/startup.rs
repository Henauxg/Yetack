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
    /// Reaches nothing: the demo, or an app that cannot use its folder.
    Still,
}
