//! This computer: machine 0 of the shared state, which the desktop app always has, and what the
//! desktop keeps of its daemon beside it. `main` adds the machine before the window opens, and no
//! change removes it.

use cockpit_app::config::DaemonConfig;
use cockpit_app::daemon_label::{DaemonLabel, DaemonPlace};
use cockpit_app::machine::MachineId;
use cockpit_app::state::update_offer::OlderDaemon;
use cockpit_app::state::update_plan::ServerPlan;
use cockpit_app::state::{AppState, ConnectionState, MachineState};

use crate::desktop_state::{DesktopDialog, DesktopState};
use crate::no_daemon::{NoDaemon, SERVICE_OFFERED};
use crate::service_restart::{self, Service, ServicePlan, ServiceRestart};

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
    /// The background service, and its restart.
    pub service: Service,
}

/// How an update of this computer's daemon runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalPlan {
    /// The config reaches the daemon over SSH: it updates as any server's.
    Server(ServerPlan),
    Service(ServicePlan),
}

impl Default for LocalDaemon {
    fn default() -> Self {
        Self {
            configured: None,
            service_offered: SERVICE_OFFERED,
            screen: None,
            start_error: None,
            service: Service::default(),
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
    plan: Option<LocalPlan>,
) {
    set_plan(state, &mut desktop.local, plan);
    let this = this_mut(state);
    this.daemon = daemon;
    this.connection = ConnectionState::Connecting { attempt: 1 };
    desktop.local.screen = None;
    if this.update.is_none() && desktop.local.service.restart.is_none() {
        close_question(desktop);
    }
}

/// How an update of this computer's daemon runs from now on.
pub fn set_plan(state: &mut AppState, local: &mut LocalDaemon, plan: Option<LocalPlan>) {
    let (server, service) = match plan {
        Some(LocalPlan::Server(plan)) => (Some(plan), None),
        Some(LocalPlan::Service(plan)) => (None, Some(plan)),
        None => (None, None),
    };
    this_mut(state).update_plan = server;
    local.service.plan = service;
}

/// The app connected to this computer's daemon, which answers the question of its dialog. The
/// shared state has the connection already.
pub fn connected(state: &AppState, desktop: &mut DesktopState) {
    close_question(desktop);
    service_restart::connected(state, desktop);
}

/// Whether this computer's daemon, `this`, runs here, not over SSH: an update restarts the
/// background service.
fn runs_here(this: &MachineState) -> bool {
    this.daemon.place != DaemonPlace::Ssh
}

/// The background service whose restart updates `machine`: this computer's, unless its daemon
/// runs over SSH.
pub fn service_of<'local>(
    local: &'local LocalDaemon,
    machine: MachineId,
    known: &MachineState,
) -> Option<&'local Service> {
    (machine == MachineId::THIS && runs_here(known)).then_some(&local.service)
}

/// Whether the restart of this computer's background service updates `machine`.
pub fn restarts_service(state: &AppState, machine: MachineId) -> bool {
    machine == MachineId::THIS && runs_here(this(state))
}

/// Whether this computer's update screens take the place of the window's panes, while the app
/// reaches no server: an update runs or failed, and the app cannot use the daemon meanwhile. A
/// wait for idle agents, or a daemon that still answers, leaves the panes in use.
pub fn update_takes_the_window(state: &AppState, local: &LocalDaemon) -> bool {
    let this = this(state);
    let server = this
        .update
        .as_ref()
        .is_some_and(|update| !update.is_waiting());
    let service = local
        .service
        .restart
        .as_ref()
        .is_some_and(|restart| *restart != ServiceRestart::Waiting);
    (server || service) && !this.is_connected()
}

/// Whether this computer has an update to show, which its screens show in the question's place.
pub fn has_update(state: &AppState, local: &LocalDaemon) -> bool {
    let this = this(state);
    this.update.is_some() || local.service.restart.is_some() || this.version_gap.is_some()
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
        DaemonPlace::Service | DaemonPlace::Socket | DaemonPlace::InApp => OlderDaemon::Fixed,
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::daemon_update::DaemonUpdate;
    use cockpit_app::state::update_offer::{self, GapKind};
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
        let mut over_ssh = (state.clone(), desktop.clone());
        desktop.local.service.restart = Some(ServiceRestart::Waiting);
        this_mut(&mut over_ssh.0).update = Some(DaemonUpdate::Waiting);

        for (state, desktop) in [(&mut state, &mut desktop), (&mut over_ssh.0, &mut over_ssh.1)] {
            reached(state, desktop, DaemonLabel::service(), None);
            let while_connecting = desktop.dialog;
            connected(state, desktop);

            assert_eq!(while_connecting, Some(DesktopDialog::NoDaemon));
            assert_eq!(desktop.dialog, None);
        }
    }

    #[test]
    fn a_connection_leaves_the_desktops_other_dialogs_open() {
        let mut desktop = DesktopState {
            dialog: Some(DesktopDialog::AppUpdate),
            ..DesktopState::default()
        };

        connected(&new_state(DaemonLabel::socket()), &mut desktop);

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
