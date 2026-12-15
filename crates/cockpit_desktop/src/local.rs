//! This computer: machine 0 of the shared state, which the desktop app always has, and what the
//! desktop keeps of its daemon beside it. `main` adds the machine before the window opens, and no
//! change removes it.

use cockpit_app::config::DaemonConfig;
use cockpit_app::daemon_label::{DaemonLabel, DaemonPlace};
use cockpit_app::machine::MachineId;
use cockpit_app::state::update_offer::OlderDaemon;
use cockpit_app::state::update_plan::UpdatePlan;
use cockpit_app::state::{AppState, ConnectionState, MachineState};

use crate::desktop_state::{DesktopDialog, DesktopState};
use crate::no_daemon::{NoDaemon, SERVICE_OFFERED};

/// What the desktop app keeps of this computer's daemon.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalDaemon {
    /// The daemon as the config file's `[daemon]` section names it, which the next start reaches.
    /// `None` until the file has the section: the next start where nothing runs is then a first
    /// start.
    pub configured: Option<DaemonConfig>,
    /// This computer runs the background service and reaches a daemon's socket, as
    /// [`SERVICE_OFFERED`] says. The demo shows Unix's choices on any platform.
    pub service_offered: bool,
    /// The "No daemon answers" screen, while it shows: the first connection failed, and the app
    /// waits for a choice. This computer's connection is then down, with no retry planned.
    pub screen: Option<NoDaemon>,
    /// Why the config did not take the last choice of where Local's agents run, which Settings
    /// says under it.
    pub start_error: Option<String>,
}

impl Default for LocalDaemon {
    fn default() -> Self {
        Self {
            configured: None,
            service_offered: SERVICE_OFFERED,
            screen: None,
            start_error: None,
        }
    }
}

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

/// The app reached this computer's daemon and connects to it: the screen gives way. Its dialog
/// does too, unless an update under way keeps it until the new daemon answers.
pub fn reached(
    state: &mut AppState,
    desktop: &mut DesktopState,
    daemon: DaemonLabel,
    plan: Option<UpdatePlan>,
) {
    let this = this_mut(state);
    this.daemon = daemon;
    this.update_plan = plan;
    this.connection = ConnectionState::Connecting { attempt: 1 };
    desktop.local.screen = None;
    if this.update.is_none() {
        close_question(desktop);
    }
}

/// The app connected to this computer's daemon, which answers the question of its dialog.
pub fn connected(desktop: &mut DesktopState) {
    close_question(desktop);
}

fn close_question(desktop: &mut DesktopState) {
    desktop
        .dialog
        .take_if(|dialog| *dialog == DesktopDialog::NoDaemon);
}

/// Whether the app updates a daemon at `place` of an older protocol: over SSH, and this computer's
/// service or socket where the app runs the service. The daemon in the app runs the app's own
/// code. Any other keeps the "No daemon answers" screen.
pub fn older_daemon(place: DaemonPlace) -> OlderDaemon {
    match place {
        DaemonPlace::Ssh => OlderDaemon::Updatable,
        DaemonPlace::Service | DaemonPlace::Socket if SERVICE_OFFERED => OlderDaemon::Updatable,
        DaemonPlace::Service | DaemonPlace::Socket | DaemonPlace::InApp => {
            OlderDaemon::NotUpdatable
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::daemon_update::DaemonUpdate;
    use cockpit_app::state::update_offer::{self, GapKind};
    use cockpit_app::state::update_plan::BusyAgents;
    use cockpit_client::{ConnectError, SessionError};
    use cockpit_protocol::PROTOCOL_VERSION;

    use super::*;
    use crate::no_daemon::{self, Absence};

    /// This computer asks where its agents run, in a dialog beside servers.
    fn question() -> (AppState, DesktopState) {
        let label = DaemonLabel::socket();
        let mut state = new_state(label.clone());
        let mut desktop = DesktopState::default();
        no_daemon::show(
            &mut state,
            &mut desktop.local,
            &label,
            "no daemon listens on its socket".to_owned(),
            Absence::NothingRuns,
            None,
        );
        desktop.dialog = Some(DesktopDialog::NoDaemon);
        (state, desktop)
    }

    #[test]
    fn the_screen_and_its_dialog_give_way_to_the_daemon_the_app_reached() {
        let (mut state, mut desktop) = question();

        reached(&mut state, &mut desktop, DaemonLabel::in_app(), None);

        assert_eq!(desktop.local.screen, None);
        assert_eq!(desktop.dialog, None);
        assert_eq!(
            this(&state).connection,
            ConnectionState::Connecting { attempt: 1 }
        );
        assert_eq!(this(&state).daemon, DaemonLabel::in_app());
    }

    #[test]
    fn an_update_under_way_keeps_the_questions_dialog_until_the_new_daemon_answers() {
        let (mut state, mut desktop) = question();
        this_mut(&mut state).update = Some(DaemonUpdate::Waiting(BusyAgents::Refuse));

        reached(&mut state, &mut desktop, DaemonLabel::service(), None);
        let while_connecting = desktop.dialog;
        connected(&mut desktop);

        assert_eq!(while_connecting, Some(DesktopDialog::NoDaemon));
        assert_eq!(desktop.dialog, None);
    }

    #[test]
    fn a_connection_leaves_the_desktops_other_dialogs_open() {
        let mut desktop = DesktopState {
            dialog: Some(DesktopDialog::AppUpdate),
            ..DesktopState::default()
        };

        connected(&mut desktop);

        assert_eq!(desktop.dialog, Some(DesktopDialog::AppUpdate));
    }

    /// The gap of a daemon at `place` that speaks `protocol`, as its refusal of the app says.
    fn gap_at(place: DaemonPlace, protocol: u16) -> Option<GapKind> {
        let refused = SessionError::Connect(ConnectError::Refused {
            reason: format!("the daemon speaks protocol {protocol}, the client {PROTOCOL_VERSION}"),
            daemon_version: None,
            daemon_commit: None,
        });
        update_offer::protocol_gap(&refused, older_daemon(place)).map(|gap| gap.kind)
    }

    #[test]
    fn this_computers_service_or_socket_is_offered_an_update_where_the_app_runs_the_service() {
        for place in [DaemonPlace::Socket, DaemonPlace::Service] {
            assert_eq!(
                gap_at(place, 1),
                SERVICE_OFFERED.then_some(GapKind::OlderProtocol),
                "{place:?}"
            );
        }
        assert_eq!(gap_at(DaemonPlace::Ssh, 1), Some(GapKind::OlderProtocol));
    }

    #[test]
    fn the_daemon_in_the_app_is_never_older() {
        assert_eq!(gap_at(DaemonPlace::InApp, 1), None);
    }

    #[test]
    fn a_newer_daemon_counts_wherever_it_runs() {
        for place in [
            DaemonPlace::Ssh,
            DaemonPlace::Socket,
            DaemonPlace::Service,
            DaemonPlace::InApp,
        ] {
            assert_eq!(
                gap_at(place, PROTOCOL_VERSION + 1),
                Some(GapKind::NewerProtocol),
                "{place:?}"
            );
        }
    }
}
