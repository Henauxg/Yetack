//! What the phone does around a server's session: it stops where the user must act, keeps when it
//! last saw the server, and shows the server's load on the Machines screen.

use std::collections::BTreeSet;
use std::time::SystemTime;

use cockpit_app::machine::MachineId;
use cockpit_app::state::machine_load::LoadView;
use cockpit_app::state::{AppState, MachineState};
use cockpit_client::SessionError;
use cockpit_link::Shell;
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use crate::needs_user::{self, Stop};
use crate::phone_state::{PhoneState, Screen};
use crate::server_feed::{self, FailedAttempt};

pub struct ServerShell {
    machine: MachineId,
    state: Signal<AppState>,
    phone: Signal<PhoneState>,
    /// What the last failed attempt says of the daemon's protocol, for the state once it took the
    /// failure.
    failed_attempt: Option<FailedAttempt>,
    /// The unread agents before an update.
    unread: BTreeSet<AgentId>,
}

impl ServerShell {
    pub fn new(machine: MachineId, state: Signal<AppState>, phone: Signal<PhoneState>) -> Self {
        Self {
            machine,
            state,
            phone,
            failed_attempt: None,
            unread: BTreeSet::new(),
        }
    }
}

impl Shell for ServerShell {
    type End = Stop;

    /// An error that needs the user ends the session: nothing tries again until they act.
    fn ends(&mut self, error: &SessionError, _connected_before: bool) -> Option<Stop> {
        let stop = needs_user::needs_user(error)?;
        self.failed_attempt = None;
        server_feed::stopped(&mut self.state.write(), self.machine, error);
        Some(stop)
    }

    fn disconnected(&mut self, error: &SessionError) {
        let was_connected = self
            .state
            .peek()
            .machines
            .get(self.machine)
            .is_some_and(MachineState::is_connected);
        if was_connected {
            self.phone
                .write()
                .last_seen
                .insert(self.machine, SystemTime::now());
        }
        self.failed_attempt = server_feed::failed_attempt(error);
    }

    fn applying(&mut self, state: &AppState) {
        self.unread.clone_from(&state.ui.unread);
    }

    fn applied(&mut self, state: &mut AppState, new_connection: bool) {
        if new_connection {
            self.phone.write().connected(self.machine);
        }
        let failed = self.failed_attempt.take();
        server_feed::after_update(state, self.machine, failed, &self.unread);
    }

    /// The Machines screen shows each server's load.
    fn wants_load(&self, _state: &AppState) -> bool {
        self.phone.peek().screens.last() == Some(&Screen::Machines)
    }

    /// A load the screen already shows renders nothing again.
    fn show_load(&mut self, view: LoadView) {
        if self.phone.peek().loads.get(&self.machine) != Some(&view) {
            self.phone.write().loads.insert(self.machine, view);
        }
    }
}
