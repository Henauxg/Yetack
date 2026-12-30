//! What the window says of each machine: the shared state's words, and those of features only the
//! desktop has, such as this computer's "No daemon answers" screen.

use cockpit_app::machine::MachineId;
use cockpit_app::state::machine_status::{
    self, LineLink, MachineStatus, StatusAction, StatusLine, StripLine, Tone,
};
use cockpit_app::state::machines::{self, MachineRow, RowNote};
use cockpit_app::state::{AppState, ConnectionState, MachineState};

use crate::local::{self, LocalDaemon};
use crate::no_daemon::{Absence, NoDaemon};
use crate::reach_label::ReachPlace;

/// The note of this computer's row while its daemon runs in the app.
const STOPS_WITH_APP: &str = "Its agents stop when the app closes.";

/// What a link of a machine's line does, or the Machines page's button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineAction {
    Shared(StatusAction),
    /// Opens the "No daemon answers" screen as a dialog, to choose how agents run on this
    /// computer.
    ChooseDaemon,
}

impl From<StatusAction> for LineAction {
    fn from(action: StatusAction) -> Self {
        Self::Shared(action)
    }
}

impl LineLink for LineAction {
    fn shared(self) -> Option<StatusAction> {
        match self {
            Self::Shared(action) => Some(action),
            Self::ChooseDaemon => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Shared(action) => action.label(),
            Self::ChooseDaemon => "Choose how agents run here",
        }
    }
}

impl LineAction {
    /// The button's text in the Machines page, where every button has one width.
    pub fn button_label(self) -> &'static str {
        match self {
            Self::Shared(action) => action.button_label(),
            Self::ChooseDaemon => "Choose",
        }
    }
}

/// What the window says of `machine`. While this computer shows its screen, the screen's words
/// take the place of its connection's.
pub fn status(
    local: &LocalDaemon,
    machine: MachineId,
    known: &MachineState,
) -> MachineStatus<LineAction> {
    match &local.screen {
        Some(screen) if machine == local::THIS => {
            machine_status::with_update(known, screen_status(screen))
        }
        Some(_) | None => machine_status::status(known).into_actions(),
    }
}

fn screen_status(screen: &NoDaemon) -> MachineStatus<LineAction> {
    let (tone, chip, text, error, actions) = match screen.absence {
        Absence::NothingRuns => (
            Tone::Quiet,
            "No daemon",
            "No daemon yet.",
            None,
            vec![LineAction::ChooseDaemon],
        ),
        Absence::Failed => (
            Tone::Down,
            "Not answering",
            "Its daemon does not answer.",
            Some(screen.error.clone()),
            vec![
                LineAction::ChooseDaemon,
                LineAction::Shared(StatusAction::Retry),
            ],
        ),
    };
    MachineStatus {
        tone,
        chip,
        line: Some(StatusLine {
            text,
            progress: None,
            error,
            tooltip: None,
            detail: None,
            actions,
        }),
    }
}

/// The lines of the strip at the top of a sidebar without machine panels, in the machines' order.
pub fn strip_lines(state: &AppState, local: &LocalDaemon) -> Vec<StripLine<LineAction>> {
    machine_status::strip_lines(state, |machine, known| status(local, machine, known))
}

/// The Machines page's rows, in the machines' order.
pub fn rows(state: &AppState, local: &LocalDaemon) -> Vec<MachineRow<LineAction>> {
    let mut rows = machines::rows(state, |machine, known| status(local, machine, known));
    for row in &mut rows {
        let stops_with_app = row.machine == local::THIS
            && local.label.place == ReachPlace::InApp
            && state
                .machines
                .get(row.machine)
                .is_some_and(MachineState::is_connected);
        if stops_with_app {
            row.note = Some(RowNote::Text(STOPS_WITH_APP));
        }
    }
    rows
}

/// Whether the window says that the app lost `known`'s daemon and retries on its own, which holds
/// while a retry runs. While this computer shows its screen, the app waits for a choice.
pub fn lost_connection(known: &MachineState) -> bool {
    let waits = matches!(
        known.connection,
        ConnectionState::Disconnected {
            retry_at: Some(_),
            ..
        }
    );
    waits || known.retries_by_itself()
}

/// What the window says over a chat whose machine does not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatBanner {
    /// The app lost the machine's daemon, and retries on its own.
    Lost,
    /// The user disconnected the machine, which has this name.
    Off(MachineId, String),
}

/// The tones a line of the strip can have. Each has its dot in the strip's row, which shrinks while
/// no line has it.
pub const STRIP_TONES: [Tone; 4] = [Tone::Down, Tone::Notice, Tone::Busy, Tone::Quiet];

/// The banner over the selected agent's chat.
pub fn chat_banner(state: &AppState) -> Option<ChatBanner> {
    let machine = state.selected_machine()?;
    let known = state.machines.get(machine)?;
    if known.is_off() {
        return Some(ChatBanner::Off(machine, known.daemon.machine.clone()));
    }
    lost_connection(known).then_some(ChatBanner::Lost)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_app::daemon_label::DaemonLabel;
    use cockpit_app::prefs::GroupBy;
    use cockpit_app::state::daemon_update::UpdateLink;
    use cockpit_app::state::update_offer::{GapKind, VersionGap};
    use cockpit_app::state::{AgentEntry, LastError, summary};
    use cockpit_protocol::{AgentStatus, AgentSummary, PROTOCOL_VERSION};

    use super::*;
    use crate::reach_label::ReachLabel;
    use crate::{local, no_daemon};

    /// Shows this computer's screen.
    fn ask(state: &mut AppState, local: &mut LocalDaemon, error: &str, absence: Absence) {
        let label = ReachLabel::service();
        no_daemon::show(state, local, &label, error.to_owned(), absence, None);
    }

    fn local_status(state: &AppState, local: &LocalDaemon) -> MachineStatus<LineAction> {
        status(local, local::THIS, local::this(state))
    }

    #[test]
    fn this_computer_says_how_it_connects_and_asks_where_agents_run() {
        let mut state = local::new_state(&ReachLabel::service());
        let mut local = LocalDaemon::default();
        let connecting = local_status(&state, &local);
        ask(&mut state, &mut local, "no socket", Absence::NothingRuns);
        let nothing_runs = local_status(&state, &local);
        ask(
            &mut state,
            &mut local,
            "connection refused",
            Absence::Failed,
        );
        let failed = local_status(&state, &local);

        assert_eq!(
            (connecting.tone, connecting.line.map(|line| line.text)),
            (Tone::Notice, Some("Connecting…"))
        );
        assert_eq!(
            (
                nothing_runs.tone,
                nothing_runs.line.map(|line| line.actions)
            ),
            (Tone::Quiet, Some(vec![LineAction::ChooseDaemon]))
        );
        assert_eq!(failed.tone, Tone::Down);
        assert_eq!(
            failed.line.map(|line| (line.error, line.actions)),
            Some((
                Some("connection refused".to_owned()),
                vec![
                    LineAction::ChooseDaemon,
                    LineAction::Shared(StatusAction::Retry)
                ]
            ))
        );
    }

    #[test]
    fn an_older_daemon_of_this_computer_offers_its_update_before_the_screens_choice() {
        let mut state = local::new_state(&ReachLabel::service());
        let mut local = LocalDaemon::default();
        ask(&mut state, &mut local, "refused", Absence::Failed);
        local::this_mut(&mut state).version_gap = Some(VersionGap {
            kind: GapKind::OlderProtocol,
            details: String::new(),
            daemon: None,
            protocol: PROTOCOL_VERSION - 1,
        });

        let shown = local_status(&state, &local);

        assert_eq!(shown.chip, "Older version");
        assert_eq!(
            shown.line.map(|line| (line.text, line.actions)),
            Some((
                "Runs an older version.",
                vec![
                    LineAction::Shared(StatusAction::Update(UpdateLink::Details)),
                    LineAction::Shared(StatusAction::Retry)
                ]
            ))
        );
    }

    #[test]
    fn the_screen_is_this_computers_alone() {
        let mut state = local::new_state(&ReachLabel::socket());
        let mut local = LocalDaemon::default();
        let server = MachineId::new(1);
        state.machines.insert(
            server,
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        state.prefs.sidebar.group_by = GroupBy::Project;
        ask(&mut state, &mut local, "no socket", Absence::NothingRuns);

        let strip = strip_lines(&state, &local);
        let has_dots = strip.iter().all(|line| STRIP_TONES.contains(&line.tone));
        let lines: Vec<(Vec<MachineId>, &str)> = strip
            .into_iter()
            .map(|strip| (strip.machines, strip.line.text))
            .collect();

        assert_eq!(
            lines,
            [
                (vec![local::THIS], "No daemon yet."),
                (vec![server], "Connecting…")
            ]
        );
        assert!(has_dots);
    }

    #[test]
    fn a_row_says_that_the_agents_in_the_app_stop_with_it_and_counts_to_no_retry_on_the_screen() {
        let mut state = local::new_state(&ReachLabel::in_app());
        let mut local = LocalDaemon {
            label: ReachLabel::in_app(),
            ..LocalDaemon::default()
        };
        let note = |state: &AppState, local: &LocalDaemon| {
            rows(state, local)
                .into_iter()
                .next()
                .and_then(|row| row.note)
                .map(|note| note.text(Instant::now()))
        };
        let connecting = note(&state, &local);
        local::this_mut(&mut state).connection = ConnectionState::Connected;
        let in_app = note(&state, &local);
        local::set_label(&mut state, &mut local, ReachLabel::service());
        let service = note(&state, &local);
        ask(&mut state, &mut local, "refused", Absence::Failed);
        let asked = rows(&state, &local).remove(0);

        assert_eq!(connecting, None);
        assert_eq!(in_app.as_deref(), Some(STOPS_WITH_APP));
        assert_eq!(service, None);
        assert_eq!(asked.note, None);
        assert_eq!(asked.action, Some(LineAction::ChooseDaemon));
    }

    #[test]
    fn the_chat_says_that_its_server_is_disconnected_rather_than_retried() {
        let mut state = local::new_state(&ReachLabel::socket());
        let server = MachineId::new(1);
        let mut devbox = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        devbox.lost("timed out".to_owned(), Some(Instant::now()));
        state.machines.insert(server, devbox);
        let agent = summary(1, AgentStatus::Idle);
        let agent = AgentSummary {
            id: server.app_agent(agent.id),
            ..agent
        };
        state.ui.selected = Some(agent.id);
        state.agents.insert(agent.id, AgentEntry::new(agent));
        let lost = chat_banner(&state);

        state.machines.get_mut(server).unwrap().connection = ConnectionState::Off;

        assert_eq!(lost, Some(ChatBanner::Lost));
        assert_eq!(
            chat_banner(&state),
            Some(ChatBanner::Off(server, "devbox".to_owned()))
        );
    }

    #[test]
    fn the_window_says_it_retries_only_when_it_does() {
        let mut state = local::new_state(&ReachLabel::socket());
        let mut local = LocalDaemon::default();
        ask(&mut state, &mut local, "refused", Absence::Failed);
        let on_the_screen = lost_connection(local::this(&state));
        local::this_mut(&mut state).connection = ConnectionState::Disconnected {
            error: "connection reset".to_owned(),
            retry_at: Some(Instant::now()),
        };

        assert!(!on_the_screen);
        assert!(lost_connection(local::this(&state)));
        local::this_mut(&mut state).connecting(2, LastError::Keep);
        assert!(
            lost_connection(local::this(&state)),
            "the banner does not come and go with each retry"
        );
    }
}
