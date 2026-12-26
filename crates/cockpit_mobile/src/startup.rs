use std::collections::BTreeMap;

use cockpit_app::sample::SampleAgent;
use cockpit_app::state::AppState;
use cockpit_protocol::AgentId;

use crate::app_lock::AppLock;
use crate::dictation::Dictation;
use crate::page_images::PageImages;
use crate::phone_state::PhoneState;
use crate::platform::Platform;
use crate::storage::Storage;

/// What the app starts with.
#[derive(Clone)]
pub struct Startup {
    pub platform: Platform,
    pub state: AppState,
    pub phone: PhoneState,
    pub dictation: Dictation,
    pub lock: AppLock,
    pub run: Run,
    pub images: PageImages,
}

#[derive(Clone)]
pub enum Run {
    /// Reaches the servers, whose list is in the app's folder.
    Live(Storage),
    /// The demo: reaches nothing, and answers each agent's history and details from its sample.
    Demo(BTreeMap<AgentId, SampleAgent>),
    /// Reaches nothing: an app that cannot use its folder.
    Still,
}
