//! What the app says of each machine's state: a tone, the Machines dialog's chip, and the line
//! under the head of its panel in the sidebar while it does not answer or has an update to show.
//! Without machine panels, the sidebar shows these lines in a strip at the top of its list.

use super::app_state::{AppState, ConnectionState, MachineState};
use super::daemon_start::{self, DaemonStart};
use super::daemon_update::{self, DaemonUpdate, LineProgress, UpdateLink};
use super::machine_sources::ListedState;
use super::machines::MachineName;
use super::no_daemon::Absence;
use super::server_setup::{InstallStep, SetupStage};
use super::update_offer::GapKind;
use crate::machine::MachineId;
use crate::prefs::GroupBy;

/// How a machine's state shows: the color of its chip, and of the mark before its line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// It answers: green.
    Fine,
    /// Nothing answers yet, and nothing went wrong: grey.
    Quiet,
    /// Under way, such as an update: teal, with a spinner.
    Busy,
    /// Worth a look: amber.
    Notice,
    /// It answers no request: red, and its panel's edge turns red.
    Down,
}

impl Tone {
    /// The class that gives it its color.
    pub fn class(self) -> &'static str {
        match self {
            Self::Fine => "tone-fine",
            Self::Quiet => "tone-quiet",
            Self::Busy => "tone-busy",
            Self::Notice => "tone-notice",
            Self::Down => "tone-down",
        }
    }
}

/// What a link of a machine's line does, or the Machines dialog's button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusAction {
    /// Opens the update's screens, under the link's label.
    Update(UpdateLink),
    Retry,
    /// Opens the "No daemon answers" screen as a dialog, to choose how agents run on this
    /// computer.
    ChooseDaemon,
    /// Starts the daemon over SSH on a server where none runs.
    StartDaemon,
    /// Runs the source's start command for a machine it lists as stopped.
    StartMachine,
    /// Installs the app's daemon on a source machine that has none, or looks for it again after
    /// a failure.
    InstallDaemon,
}

impl StatusAction {
    /// The link's text in the sidebar.
    pub fn label(self) -> &'static str {
        match self {
            Self::Update(link) => link.label(),
            Self::Retry => "Retry now",
            Self::ChooseDaemon => "Choose how agents run here",
            Self::StartDaemon => "Start the daemon",
            Self::StartMachine => "Start",
            Self::InstallDaemon => "Install yetack",
        }
    }

    /// The button's text in the Machines dialog, where every button has one width.
    pub fn button_label(self) -> &'static str {
        match self {
            Self::ChooseDaemon => "Choose",
            Self::InstallDaemon => "Install",
            Self::Update(_) | Self::Retry | Self::StartDaemon | Self::StartMachine => self.label(),
        }
    }
}

/// The line under a machine panel's head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusLine {
    pub text: &'static str,
    /// An update under way, which the line shows in place of `text`, with a bar.
    pub progress: Option<LineProgress>,
    /// The error, as a tooltip.
    pub error: Option<String>,
    /// The links after the text, in order.
    pub actions: Vec<StatusAction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineStatus {
    pub tone: Tone,
    /// The Machines dialog's chip.
    pub chip: &'static str,
    /// `None` while the machine answers and has nothing to show.
    pub line: Option<StatusLine>,
}

/// What the app says of `known`: an update to show comes before how it answers.
pub fn status(known: &MachineState) -> MachineStatus {
    if let Some(status) = source_status(known) {
        return status;
    }
    let answers = connection_status(known);
    let Some(update) = daemon_update::update_line(known) else {
        return answers;
    };
    let mut actions = vec![StatusAction::Update(update.link)];
    if update.retry {
        actions.push(StatusAction::Retry);
    }
    MachineStatus {
        tone: if update.down {
            Tone::Down
        } else if update.under_way {
            Tone::Busy
        } else {
            Tone::Notice
        },
        chip: update_chip(known).unwrap_or(answers.chip),
        line: Some(StatusLine {
            text: update.text,
            progress: update.progress,
            error: None,
            actions,
        }),
    }
}

/// What a source machine shows before the app can reach it: the state its list gives when it
/// does not run, else where the app stands with its `yetack`.
fn source_status(known: &MachineState) -> Option<MachineStatus> {
    let from = known.source.as_ref()?;
    let line = |text, error, actions| {
        Some(StatusLine {
            text,
            progress: None,
            error,
            actions,
        })
    };
    if !from.running() {
        let listed: Option<ListedState> =
            from.state.as_deref().and_then(|state| state.parse().ok());
        let (tone, words) = match listed {
            Some(ListedState::Stopped) => (Tone::Quiet, "Stopped"),
            Some(ListedState::Stopping) => (Tone::Quiet, "Stopping"),
            Some(ListedState::Starting | ListedState::Pending) => (Tone::Busy, "Starting"),
            Some(ListedState::Failed) => (Tone::Down, "Failed"),
            Some(ListedState::Deleting) => (Tone::Quiet, "Deleting"),
            Some(ListedState::Running) | None => (Tone::Quiet, "Not running"),
        };
        let actions = if from.offers_start() && tone != Tone::Busy {
            vec![StatusAction::StartMachine]
        } else {
            Vec::new()
        };
        return Some(MachineStatus {
            tone,
            chip: words,
            line: line(words, from.state.clone(), actions),
        });
    }
    let setup = from.setup.as_ref()?;
    let (tone, chip, text, error, actions) = match &setup.stage {
        SetupStage::Looking => (
            Tone::Busy,
            "Looking",
            "Looking for yetack",
            None,
            Vec::new(),
        ),
        SetupStage::Offer { .. } => (
            Tone::Notice,
            "Not installed",
            "Yetack is not installed",
            None,
            vec![StatusAction::InstallDaemon],
        ),
        SetupStage::CannotInstall { system } => (
            Tone::Down,
            "Not installed",
            "Yetack is not installed, and the app has none for this system",
            Some(system.clone()),
            Vec::new(),
        ),
        SetupStage::Installing { .. } => (
            Tone::Busy,
            "Installing",
            "Installing yetack",
            None,
            Vec::new(),
        ),
        // ssh did not reach the machine: the next list looks again.
        SetupStage::Failed {
            step: InstallStep::Reach,
            message,
        } => (
            Tone::Down,
            "Not connected",
            "Not connected.",
            Some(message.clone()),
            vec![StatusAction::InstallDaemon],
        ),
        SetupStage::Failed { message, .. } => (
            Tone::Down,
            "Install failed",
            "The install of yetack failed",
            Some(message.clone()),
            vec![StatusAction::InstallDaemon],
        ),
        SetupStage::Installed(_) => return None,
    };
    Some(MachineStatus {
        tone,
        chip,
        line: line(text, error, actions),
    })
}

fn connection_status(known: &MachineState) -> MachineStatus {
    let status = |tone, chip, line| MachineStatus { tone, chip, line };
    let line = |text, error, actions| {
        Some(StatusLine {
            text,
            progress: None,
            error,
            actions,
        })
    };
    match &known.connection {
        ConnectionState::Connected => status(Tone::Fine, "Connected", None),
        ConnectionState::Connecting { .. } => status(
            Tone::Notice,
            "Connecting",
            line("Connecting…", None, Vec::new()),
        ),
        // The server answers SSH, and its bridge says no daemon listens.
        ConnectionState::Disconnected { error, .. } if daemon_start::no_daemon_runs(known) => {
            match &known.start {
                DaemonStart::Starting => status(
                    Tone::Notice,
                    "Starting",
                    line("Starting the daemon…", None, Vec::new()),
                ),
                DaemonStart::Failed(message) => status(
                    Tone::Down,
                    "Not running",
                    line(
                        "The daemon did not start.",
                        Some(message.clone()),
                        vec![StatusAction::StartDaemon, StatusAction::Retry],
                    ),
                ),
                DaemonStart::Idle => status(
                    Tone::Down,
                    "Not running",
                    line(
                        "No daemon runs there.",
                        Some(error.clone()),
                        vec![StatusAction::StartDaemon, StatusAction::Retry],
                    ),
                ),
            }
        }
        ConnectionState::Disconnected { error, .. } => status(
            Tone::Down,
            "Not connected",
            line(
                "Not connected.",
                Some(error.clone()),
                vec![StatusAction::Retry],
            ),
        ),
        ConnectionState::NoDaemon(screen) => match screen.absence {
            Absence::NothingRuns => status(
                Tone::Quiet,
                "No daemon",
                line("No daemon yet.", None, vec![StatusAction::ChooseDaemon]),
            ),
            Absence::Failed => status(
                Tone::Down,
                "Not answering",
                line(
                    "Its daemon does not answer.",
                    Some(screen.error.clone()),
                    vec![StatusAction::ChooseDaemon, StatusAction::Retry],
                ),
            ),
        },
    }
}

/// The chip of a machine whose daemon does not run the app's build, or whose update reads the
/// scheduled jobs first, waits, runs or failed.
fn update_chip(known: &MachineState) -> Option<&'static str> {
    if known.checking_jobs {
        return Some("Checking");
    }
    match (&known.update, &known.version_gap) {
        (Some(DaemonUpdate::Running(_) | DaemonUpdate::Reconnecting(_)), _) => Some("Updating"),
        (Some(DaemonUpdate::Waiting), _) => Some("Waiting"),
        (Some(DaemonUpdate::Failed(_)), _) => Some("Update failed"),
        (None, Some(gap)) => Some(match gap.kind {
            GapKind::OlderProtocol => "Older version",
            GapKind::OtherBuild if gap.is_other_commit() => "Other build",
            GapKind::OtherBuild => "Update available",
            GapKind::NewerRelease | GapKind::NewerProtocol => "Newer version",
        }),
        (None, None) => None,
    }
}

/// A line of the strip at the top of a sidebar without machine panels: a machine and what its
/// panel would say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StripLine {
    pub machine: MachineId,
    pub name: String,
    pub tone: Tone,
    pub line: StatusLine,
}

/// The strip's lines, this computer first. None while the sidebar groups by machine: each panel
/// says it there.
pub fn strip_lines(state: &AppState) -> Vec<StripLine> {
    if state.prefs.sidebar.group_by == GroupBy::Machine {
        return Vec::new();
    }
    state
        .machines
        .all()
        .filter_map(|(machine, known)| {
            let MachineStatus { tone, line, .. } = status(known);
            Some(StripLine {
                machine,
                name: MachineName::new(known).name,
                tone,
                line: line?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_protocol::{BuildCommit, PROTOCOL_VERSION};

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::daemon_probe::DaemonProbe;
    use crate::state::fixtures::{MACHINE, state_on, the_machine, the_machine_mut};
    use crate::state::no_daemon;
    use crate::state::update_offer::{ProgramBuild, VersionGap};
    use crate::state::update_plan::{CarriedDaemons, ServerPlan, UpdatePlan};

    fn down(error: &str) -> ConnectionState {
        ConnectionState::Disconnected {
            error: error.to_owned(),
            retry_at: Instant::now(),
        }
    }

    fn older() -> VersionGap {
        VersionGap {
            kind: GapKind::OlderProtocol,
            details: "the daemon speaks protocol 8, the client 9".to_owned(),
            daemon: None,
            protocol: PROTOCOL_VERSION - 1,
        }
    }

    fn lab_plan() -> UpdatePlan {
        UpdatePlan::Server(ServerPlan {
            host: "dev@lab".to_owned(),
            remote_command: "/opt/yetack".to_owned(),
            source_dir: None,
            commit: BuildCommit::new("3f9c2e1a7b4d5c6e".to_owned()),
            carried: CarriedDaemons::default(),
            daemon: None,
        })
    }

    /// Local in the app, connected, and the servers devbox (connected), gpu-box (not connected)
    /// and lab (older), in that order.
    fn four_machines() -> AppState {
        let mut state = state_on(DaemonLabel::in_app());
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        let servers = [
            ("devbox", ConnectionState::Connected, None),
            ("gpu-box", down("ssh: connection refused"), None),
            (
                "lab",
                down("the daemon refused the connection"),
                Some(older()),
            ),
        ];
        for (id, (name, connection, gap)) in (1..).zip(servers) {
            let mut known = MachineState::new(DaemonLabel::ssh(name.to_owned()));
            known.connection = connection;
            known.update_plan = gap.is_some().then(lab_plan);
            known.daemon_probe = DaemonProbe::owned_at("/opt/yetack");
            known.version_gap = gap;
            state.machines.insert(MachineId::new(id), known);
        }
        state
    }

    fn line(state: &AppState, machine: u16) -> Option<StatusLine> {
        let known = state.machines.get(MachineId::new(machine))?;
        status(known).line
    }

    #[test]
    fn a_machine_that_answers_says_nothing_and_shows_a_green_chip() {
        let state = four_machines();

        let local = status(the_machine(&state));

        assert_eq!(
            local,
            MachineStatus {
                tone: Tone::Fine,
                chip: "Connected",
                line: None
            }
        );
    }

    #[test]
    fn each_trouble_says_what_to_do() {
        let state = four_machines();

        let not_connected = line(&state, 2);
        let older = line(&state, 3);

        assert_eq!(
            not_connected,
            Some(StatusLine {
                text: "Not connected.",
                progress: None,
                error: Some("ssh: connection refused".to_owned()),
                actions: vec![StatusAction::Retry],
            })
        );
        assert_eq!(
            older.map(|line| (line.text, line.actions)),
            Some((
                "Runs an older version.",
                vec![StatusAction::Update(UpdateLink::Update)]
            ))
        );
        let lab = status(state.machines.get(MachineId::new(3)).unwrap());
        assert_eq!((lab.tone, lab.chip), (Tone::Down, "Older version"));
    }

    #[test]
    fn this_computer_says_how_it_connects_and_asks_where_agents_run() {
        let mut state = state_on(DaemonLabel::service());
        let connecting = status(the_machine(&state));
        no_daemon::show(
            &mut state,
            &DaemonLabel::service(),
            "no socket".to_owned(),
            Absence::NothingRuns,
            None,
        );
        let nothing_runs = status(the_machine(&state));
        no_daemon::show(
            &mut state,
            &DaemonLabel::service(),
            "connection refused".to_owned(),
            Absence::Failed,
            None,
        );
        let failed = status(the_machine(&state));

        assert_eq!(
            (connecting.tone, connecting.line.map(|line| line.text)),
            (Tone::Notice, Some("Connecting…"))
        );
        assert_eq!(
            (
                nothing_runs.tone,
                nothing_runs.line.map(|line| line.actions)
            ),
            (Tone::Quiet, Some(vec![StatusAction::ChooseDaemon]))
        );
        assert_eq!(failed.tone, Tone::Down);
        assert_eq!(
            failed.line.map(|line| (line.error, line.actions)),
            Some((
                Some("connection refused".to_owned()),
                vec![StatusAction::ChooseDaemon, StatusAction::Retry]
            ))
        );
    }

    #[test]
    fn an_update_under_way_shows_before_the_refused_connection() {
        let mut state = four_machines();
        let lab = MachineId::new(3);

        daemon_update::start(&mut state, lab);
        let running = status(state.machines.get(lab).unwrap());

        assert_eq!((running.tone, running.chip), (Tone::Busy, "Updating"));
        assert_eq!(
            running.line.map(|line| line.actions),
            Some(vec![StatusAction::Update(UpdateLink::Show)])
        );
    }

    #[test]
    fn checking_jobs_and_reconnecting_are_work_under_way_on_a_refused_server() {
        let mut state = four_machines();
        let lab = MachineId::new(3);
        let tone = |state: &AppState| status(state.machines.get(lab).unwrap()).tone;
        if let Some(known) = state.machines.get_mut(lab) {
            known.checking_jobs = true;
        }
        let checking = tone(&state);
        if let Some(known) = state.machines.get_mut(lab) {
            known.checking_jobs = false;
        }

        daemon_update::start(&mut state, lab);
        if let Some(known) = state.machines.get_mut(lab)
            && let Some(DaemonUpdate::Running(progress)) = known.update.take()
        {
            known.update = Some(DaemonUpdate::Reconnecting(progress));
        }
        let reconnecting = tone(&state);

        assert_eq!((checking, reconnecting), (Tone::Busy, Tone::Busy));
    }

    #[test]
    fn a_connected_machine_of_another_build_or_a_newer_one_names_it_on_its_chip() {
        let mut state = four_machines();
        let devbox = MachineId::new(1);
        let chip = |state: &AppState| {
            let shown = status(state.machines.get(devbox).unwrap());
            (shown.tone, shown.chip)
        };
        let known = state.machines.get_mut(devbox).unwrap();
        known.update_plan = Some(lab_plan());
        known.version_gap = Some(VersionGap {
            kind: GapKind::OtherBuild,
            details: String::new(),
            daemon: None,
            protocol: PROTOCOL_VERSION,
        });
        let other_build = chip(&state);

        state.machines.get_mut(devbox).unwrap().update = Some(DaemonUpdate::Waiting);
        let waiting = chip(&state);

        let known = state.machines.get_mut(devbox).unwrap();
        known.update = None;
        known.version_gap = Some(VersionGap {
            kind: GapKind::NewerRelease,
            details: String::new(),
            daemon: None,
            protocol: PROTOCOL_VERSION,
        });
        let newer = chip(&state);

        assert_eq!(other_build, (Tone::Notice, "Update available"));
        assert_eq!(waiting, (Tone::Notice, "Waiting"));
        assert_eq!(newer, (Tone::Notice, "Newer version"));
    }

    #[test]
    fn a_daemon_of_this_release_from_another_commit_is_another_build_not_an_update() {
        let mut state = four_machines();
        let devbox = MachineId::new(1);
        let known = state.machines.get_mut(devbox).unwrap();
        known.update_plan = Some(lab_plan());
        known.version_gap = Some(VersionGap {
            kind: GapKind::OtherBuild,
            details: String::new(),
            daemon: Some(ProgramBuild {
                version: ProgramBuild::this_program().version,
                commit: Some(BuildCommit::new(
                    "743d6640000000000000000000000000000000aa".to_owned(),
                )),
            }),
            protocol: PROTOCOL_VERSION,
        });

        let shown = status(state.machines.get(devbox).unwrap());

        assert_eq!((shown.tone, shown.chip), (Tone::Notice, "Other build"));
    }

    #[test]
    fn a_machine_in_use_that_lost_its_connection_says_so_before_its_version() {
        let mut state = four_machines();
        let devbox = MachineId::new(1);
        let known = state.machines.get_mut(devbox).unwrap();
        known.update_plan = Some(lab_plan());
        known.connection = down("connection reset");
        let mut shown = Vec::new();
        for (kind, update) in [
            (GapKind::OtherBuild, None),
            (GapKind::NewerRelease, None),
            (GapKind::OtherBuild, Some(DaemonUpdate::Waiting)),
        ] {
            let known = state.machines.get_mut(devbox).unwrap();
            known.version_gap = Some(VersionGap {
                kind,
                details: String::new(),
                daemon: None,
                protocol: PROTOCOL_VERSION,
            });
            known.update = update;
            let status = status(state.machines.get(devbox).unwrap());
            shown.push((status.tone, status.chip, status.line.map(|line| line.text)));
        }

        let not_connected = (Tone::Down, "Not connected", Some("Not connected."));
        assert_eq!(shown, [not_connected; 3]);
    }

    #[test]
    fn the_strip_shows_only_without_machine_panels_and_only_the_machines_in_trouble() {
        let mut state = four_machines();
        let by_machine = strip_lines(&state);
        state.prefs.sidebar.group_by = GroupBy::Project;

        let names: Vec<(String, &str)> = strip_lines(&state)
            .into_iter()
            .map(|strip| (strip.name, strip.line.text))
            .collect();

        assert_eq!(by_machine, []);
        assert_eq!(
            names,
            [
                ("gpu-box".to_owned(), "Not connected."),
                ("lab".to_owned(), "Runs an older version."),
            ]
        );
    }

    #[test]
    fn the_strip_names_this_computer_local_and_puts_it_first() {
        let mut state = four_machines();
        state.prefs.sidebar.group_by = GroupBy::None;
        the_machine_mut(&mut state).connection = down("the daemon stopped");

        let first = strip_lines(&state).into_iter().next();

        assert_eq!(
            first.map(|strip| (strip.machine, strip.name, strip.tone)),
            Some((MACHINE, "Local".to_owned(), Tone::Down))
        );
    }
}
