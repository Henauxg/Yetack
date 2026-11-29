//! This computer in the shared state: machine 0, which the desktop app always has. `main` adds it
//! before the window opens, and no change removes it.

use cockpit_app::daemon_label::DaemonLabel;
use cockpit_app::machine::MachineId;
use cockpit_app::state::{AppState, MachineState};

/// The state of the desktop app, with this computer's daemon as `daemon` names it.
pub fn new_state(daemon: DaemonLabel) -> AppState {
    let mut state = AppState::new();
    state
        .machines
        .insert(MachineId::THIS, MachineState::new(daemon));
    state
}

/// What the app knows of this computer.
pub fn this(state: &AppState) -> &MachineState {
    state
        .machines
        .get(MachineId::THIS)
        .unwrap_or_else(|| MachineState::unknown())
}

/// What the app knows of this computer, to change.
pub fn this_mut(state: &mut AppState) -> &mut MachineState {
    state
        .machines
        .get_or_insert(MachineId::THIS, || MachineState::new(DaemonLabel::socket()))
}
