//! "Disconnect" and "Connect": the app stops trying a server until the user connects it again. The
//! preferences keep the choice by the machine's name, so it holds after a restart. The machine's
//! daemon and its agents keep running.

use super::app_state::{AppState, ConnectionState, MachineState};
use super::daemon_start::DaemonStart;
use super::{daemon_update, machines, source_stop};
use crate::machine::MachineId;

/// A machine disconnected a moment ago, which its note offers to connect again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisconnectedNote {
    /// The note's id.
    pub note: u32,
    pub machine: MachineId,
    pub name: String,
}

/// Whether the user can disconnect `known`: a server, while no update runs there. The app follows
/// an update through its connection.
pub fn offered(known: &MachineState) -> bool {
    !known.is_off() && machines::can_edit(known)
}

/// The user disconnects `machine`. The app's connection task for it must end when this returns
/// true.
#[must_use]
pub fn disconnect(state: &mut AppState, machine: MachineId) -> bool {
    if !state.machines.get(machine).is_some_and(offered) {
        return false;
    }
    // A wait for idle agents would act on a machine the app no longer sees.
    daemon_update::forget_version(state, machine);
    source_stop::cancel_wait(state, machine);
    let Some(known) = state.machines.get_mut(machine) else {
        return false;
    };
    let name = known.daemon.machine.clone();
    switch_off(known);
    state.prefs.disconnected.insert(name.clone());
    state.ui.folded_machines.insert(machine);
    let note = state.ui.take_note_id();
    state.ui.disconnected.push(DisconnectedNote {
        note,
        machine,
        name,
    });
    true
}

/// The user connects `machine` again. The app must start its connection task when this returns
/// true.
#[must_use]
pub fn connect(state: &mut AppState, machine: MachineId) -> bool {
    let Some(known) = state
        .machines
        .get_mut(machine)
        .filter(|known| known.is_off())
    else {
        return false;
    };
    known.connection = ConnectionState::Connecting { attempt: 1 };
    let name = known.daemon.machine.clone();
    state.prefs.disconnected.remove(&name);
    state.ui.folded_machines.remove(&machine);
    drop_note(state, machine);
    true
}

/// Switches `machine` off when the user left it disconnected, such as before a restart of the app.
/// Returns whether it is off: the app then starts no connection task for it.
pub fn restore(state: &mut AppState, machine: MachineId) -> bool {
    let Some(known) = state.machines.get_mut(machine) else {
        return false;
    };
    if state.prefs.disconnected.contains(&known.daemon.machine) && !known.is_off() {
        switch_off(known);
        state.ui.folded_machines.insert(machine);
    }
    known.is_off()
}

/// The user removes `machine` from the app: a server added later under its name connects.
pub fn removed(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get(machine) {
        state.prefs.disconnected.remove(&known.daemon.machine);
    }
}

/// The user adds a server as `name`. It connects, even if an earlier machine with this name was
/// disconnected.
pub fn added(state: &mut AppState, name: &str) {
    state.prefs.disconnected.remove(name);
}

/// `machine`'s note goes, with the machine or once it connects.
pub(super) fn drop_note(state: &mut AppState, machine: MachineId) {
    state.ui.disconnected.retain(|gone| gone.machine != machine);
}

fn switch_off(known: &mut MachineState) {
    known.connection = ConnectionState::Off;
    known.last_failure = None;
    known.attempt_asked = false;
    known.caught_up = false;
    known.start = DaemonStart::Idle;
    if let Some(from) = known.source.as_mut() {
        from.setup = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use cockpit_client::SessionUpdate;
    use cockpit_protocol::{BuildCommit, Catchup, PROTOCOL_VERSION};

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::machine_config::MachineConfig;
    use crate::state::app_state::LastError;
    use crate::state::daemon_update::{DaemonUpdate, FailedUpdate, UpdateFailure};
    use crate::state::fixtures::{MACHINE, connected_update, state_on};
    use crate::state::notes::{self, NoteAction};
    use crate::state::update_offer::{GapKind, VersionGap};
    use crate::state::update_plan::{BusyAgents, CarriedDaemons, ServerPlan, UpdatePlan};
    use crate::state::{Drafts, apply_update};

    const LAB: MachineId = MachineId::new(1);

    /// This computer, and the server lab, which does not answer.
    fn with_lab() -> AppState {
        let mut state = state_on(DaemonLabel::ssh("here".to_owned()));
        let mut lab = MachineState::new(DaemonLabel::ssh("lab".to_owned()));
        lab.server = Some(MachineConfig {
            name: "lab".to_owned(),
            host: "dev@lab".to_owned(),
            remote_command: "/opt/yetack".to_owned(),
            source_dir: None,
        });
        lab.lost("ssh: connection refused".to_owned(), Some(Instant::now()));
        state.machines.insert(LAB, lab);
        state
    }

    fn lab(state: &AppState) -> &MachineState {
        state.machines.get(LAB).unwrap()
    }

    fn older() -> VersionGap {
        VersionGap {
            kind: GapKind::OlderProtocol,
            details: "the daemon speaks protocol 1, the client 4".to_owned(),
            daemon: None,
            protocol: PROTOCOL_VERSION - 1,
        }
    }

    #[test]
    fn a_disconnected_server_stays_off_through_a_restart_until_it_connects() {
        let mut state = with_lab();

        let first = disconnect(&mut state, LAB);
        let again = disconnect(&mut state, LAB);
        let mut restarted = with_lab();
        restarted.prefs = state.prefs.clone();
        let stays = restore(&mut restarted, LAB);
        let connects = connect(&mut restarted, LAB);
        let connects_again = connect(&mut restarted, LAB);
        let stays_then = restore(&mut restarted, LAB);

        assert_eq!((first, again), (true, false));
        assert!(lab(&state).is_off());
        assert!(stays);
        assert_eq!((connects, connects_again), (true, false));
        assert!(!stays_then);
        assert_eq!(
            lab(&restarted).connection,
            ConnectionState::Connecting { attempt: 1 }
        );
        assert!(restarted.prefs.disconnected.is_empty());
    }

    #[test]
    fn this_computer_cannot_be_disconnected() {
        let mut state = with_lab();

        assert!(!disconnect(&mut state, MACHINE));
        assert!(state.prefs.disconnected.is_empty());
    }

    #[test]
    fn what_an_ending_session_still_says_changes_nothing() {
        let mut state = with_lab();
        assert!(disconnect(&mut state, LAB));

        for update in [
            SessionUpdate::Connecting { attempt: 2 },
            connected_update(Catchup::Replay),
        ] {
            apply_update(
                &mut state,
                &mut Drafts::default(),
                update,
                Instant::now(),
                LAB,
            );
        }
        let known = state.machines.get_mut(LAB).unwrap();
        known.connecting(1, LastError::Keep);
        known.lost(
            "ssh: timed out".to_owned(),
            Some(Instant::now() + Duration::from_secs(5)),
        );
        daemon_update::attempt_failed(&mut state, LAB, Some(older()));

        assert!(lab(&state).is_off());
        assert_eq!(lab(&state).version_gap, None);
    }

    #[test]
    fn an_update_that_waits_or_failed_goes_with_the_connection_and_so_does_its_page() {
        let failed = FailedUpdate {
            plan: UpdatePlan::Server(ServerPlan {
                host: "dev@lab".to_owned(),
                remote_command: "/opt/yetack".to_owned(),
                source_dir: None,
                commit: BuildCommit::new("3f9c2e1a7b4d5c6e".to_owned()),
                carried: CarriedDaemons::default(),
                daemon: None,
            }),
            failure: UpdateFailure::Failed,
            message: "the build failed".to_owned(),
        };
        for update in [
            Some(DaemonUpdate::Waiting(BusyAgents::Refuse)),
            Some(DaemonUpdate::Failed(failed)),
            None,
        ] {
            let mut state = with_lab();
            let known = state.machines.get_mut(LAB).unwrap();
            known.update = update;
            known.version_gap = Some(older());
            daemon_update::open(&mut state, LAB);
            let opened = daemon_update::shown(&state);

            assert!(disconnect(&mut state, LAB));

            assert_eq!(opened, Some(LAB));
            assert_eq!(lab(&state).update, None);
            assert_eq!(daemon_update::shown(&state), None);
        }
    }

    #[test]
    fn the_note_offers_to_connect_again_and_goes_once_the_server_does() {
        let mut state = with_lab();
        assert!(disconnect(&mut state, LAB));
        let said: Vec<_> = notes::listed(&state.ui)
            .into_iter()
            .map(|note| (note.text, note.action))
            .collect();

        assert!(connect(&mut state, LAB));

        assert_eq!(
            said,
            [(
                "Disconnected from lab".to_owned(),
                Some(NoteAction::Connect(LAB))
            )]
        );
        assert!(notes::listed(&state.ui).is_empty());
    }

    #[test]
    fn a_server_added_again_after_its_removal_connects() {
        let mut state = with_lab();
        assert!(disconnect(&mut state, LAB));

        removed(&mut state, LAB);
        machines::forget(&mut state, &mut Drafts::default(), LAB);
        let notes = notes::listed(&state.ui);
        let mut added = with_lab();
        added.prefs = state.prefs;

        assert!(notes.is_empty(), "no note offers a server that is gone");
        assert!(!restore(&mut added, LAB));
    }
}
