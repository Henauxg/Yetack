//! What the app says of each machine's state: a tone, the Machines page's chip, and the line
//! under the head of its panel in the sidebar while it does not answer or has an update to show.
//! Without machine panels, the sidebar shows these lines in a strip at the top of its list, where
//! the machines that say the same share one line.

use super::app_state::{AppState, ConnectionState, MachineState};
use super::daemon_start::{self, DaemonStart};
use super::daemon_update::{self, DaemonUpdate, LineProgress, UpdateLink};
use super::machine_sources::{ListedState, MachineStop};
use super::machines::MachineName;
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

/// What a link of a machine's line does, or the Machines page's button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusAction {
    /// Opens the update's screens, under the link's label.
    Update(UpdateLink),
    Retry,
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
            Self::StartDaemon => "Start the daemon",
            Self::StartMachine => "Start",
            Self::InstallDaemon => "Install yetack",
        }
    }

    /// The button's text in the Machines page, where every button has one width.
    pub fn button_label(self) -> &'static str {
        match self {
            Self::InstallDaemon => "Install",
            Self::Update(_) | Self::Retry | Self::StartDaemon | Self::StartMachine => self.label(),
        }
    }
}

/// An action on a machine's line: a shared `StatusAction`, or an action of one app, whose type
/// wraps the shared ones.
pub trait LineLink: Copy + PartialEq + From<StatusAction> {
    /// The shared action it is, if it is one.
    fn shared(self) -> Option<StatusAction>;
    /// The link's text in the sidebar.
    fn label(self) -> &'static str;
}

impl LineLink for StatusAction {
    fn shared(self) -> Option<StatusAction> {
        Some(self)
    }

    fn label(self) -> &'static str {
        StatusAction::label(self)
    }
}

/// The line under a machine panel's head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusLine<A = StatusAction> {
    pub text: &'static str,
    /// An update under way, which the line shows in place of `text`, with a bar.
    pub progress: Option<LineProgress>,
    /// The error, on a row under the line, with the whole of it as a tooltip.
    pub error: Option<String>,
    /// Words for the line's tooltip, without a row of their own.
    pub tooltip: Option<String>,
    /// Words that are no failure, such as a list's own state or a machine's system: dim under
    /// the line, where an error would be, with no link.
    pub detail: Option<String>,
    /// The links after the text, in order.
    pub actions: Vec<A>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineStatus<A = StatusAction> {
    pub tone: Tone,
    /// The Machines page's chip.
    pub chip: &'static str,
    /// `None` while the machine answers and has nothing to show.
    pub line: Option<StatusLine<A>>,
}

impl MachineStatus {
    /// The same status, with each action converted to the app's action type.
    pub fn into_actions<A: From<StatusAction>>(self) -> MachineStatus<A> {
        let Self { tone, chip, line } = self;
        MachineStatus {
            tone,
            chip,
            line: line.map(|line| StatusLine {
                text: line.text,
                progress: line.progress,
                error: line.error,
                tooltip: line.tooltip,
                detail: line.detail,
                actions: line.actions.into_iter().map(A::from).collect(),
            }),
        }
    }
}

/// What the app says of `known`, as any app can.
pub fn status(known: &MachineState) -> MachineStatus {
    if let Some(status) = source_status(known) {
        return status;
    }
    with_update(known, connection_status(known))
}

/// What the app says of `known`, which answers as `answers` says: an update to show comes first.
pub fn with_update<A: From<StatusAction>>(
    known: &MachineState,
    answers: MachineStatus<A>,
) -> MachineStatus<A> {
    let Some(update) = daemon_update::update_line(known) else {
        return answers;
    };
    let mut actions = vec![A::from(StatusAction::Update(update.link))];
    if update.retry {
        actions.push(A::from(StatusAction::Retry));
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
            tooltip: None,
            detail: None,
            actions,
        }),
    }
}

/// What a source machine shows while its stop command runs, or before the app can reach it: the
/// state its list gives when it does not run, else where the app stands with its `yetack`.
fn source_status(known: &MachineState) -> Option<MachineStatus> {
    let from = known.source.as_ref()?;
    let line = |text, error, actions| {
        Some(StatusLine {
            text,
            progress: None,
            error,
            tooltip: None,
            detail: None,
            actions,
        })
    };
    if from.stop == Some(MachineStop::Running) {
        return Some(MachineStatus {
            tone: Tone::Busy,
            chip: "Stopping",
            line: line("Stopping…", None, Vec::new()),
        });
    }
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
        let actions = if from.offers_start() && tone != Tone::Busy && !from.stopping() {
            vec![StatusAction::StartMachine]
        } else {
            Vec::new()
        };
        // The list's own word, under the line, only where the line says "Not running" for it.
        let unknown = from
            .state
            .as_ref()
            .filter(|state| listed.is_none() && !state.trim().is_empty())
            .cloned();
        return Some(MachineStatus {
            tone,
            chip: words,
            line: line(words, None, actions).map(|line| StatusLine {
                detail: unknown,
                ..line
            }),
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
        SetupStage::CannotInstall { .. } => (
            Tone::Down,
            "Not installed",
            "Yetack is not installed, and the app has none for this system",
            None,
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
    // The system the app has no build for: no failure, but what the line is about.
    let detail = match &setup.stage {
        SetupStage::CannotInstall { system } => Some(system.clone()),
        _ => None,
    };
    Some(MachineStatus {
        tone,
        chip,
        line: line(text, error, actions).map(|line| StatusLine { detail, ..line }),
    })
}

/// The error on the row under the line of a machine whose attempt to connect failed. The line
/// keeps it while the next attempt runs.
pub(super) fn failed_attempt_error(known: &MachineState) -> Option<String> {
    match known.connection {
        ConnectionState::Disconnected { .. } => connection_status(known).line?.error,
        ConnectionState::Connecting { .. } | ConnectionState::Connected => None,
    }
}

fn connection_status(known: &MachineState) -> MachineStatus {
    let status = |tone, chip, line| MachineStatus { tone, chip, line };
    let line = |text, error, actions| {
        Some(StatusLine {
            text,
            progress: None,
            error,
            tooltip: None,
            detail: None,
            actions,
        })
    };
    match &known.connection {
        ConnectionState::Connected => status(Tone::Fine, "Connected", None),
        ConnectionState::Connecting { .. } => status(
            Tone::Notice,
            "Connecting",
            line("Connecting…", known.retry_error.clone(), Vec::new()),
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
                // The bridge's words ask whether the daemon runs, which the line already says.
                DaemonStart::Idle => status(
                    Tone::Down,
                    "Not running",
                    line(
                        "No daemon runs there.",
                        None,
                        vec![StatusAction::StartDaemon, StatusAction::Retry],
                    )
                    .map(|line| StatusLine {
                        tooltip: Some(error.clone()),
                        ..line
                    }),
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
        (Some(DaemonUpdate::Waiting(_)), _) => Some("Waiting"),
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

/// What a link of a strip's line does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripAction<A = StatusAction> {
    /// The machine's own link, on the line of one machine.
    Machine(A),
    /// Starts each machine's update once its agents are idle, as "Update when they are idle"
    /// does for one.
    UpdateAll,
    RetryAll,
    /// Opens the Machines page.
    Details,
}

impl<A: LineLink> StripAction<A> {
    pub fn label(self) -> &'static str {
        match self {
            Self::Machine(action) => action.label(),
            Self::UpdateAll => "Update all",
            Self::RetryAll => "Retry all",
            Self::Details => "Details",
        }
    }
}

/// A line of the strip at the top of a sidebar without machine panels: what a machine's panel
/// would say, or what two machines or more say alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StripLine<A = StatusAction> {
    /// The machines it speaks for, in the strip's order. The line shows in the first one's place.
    pub machines: Vec<MachineId>,
    /// Their names, in the same order.
    pub names: Vec<String>,
    pub tone: Tone,
    /// The line of each machine. The line of several has no error: each machine has its own.
    pub line: StatusLine<A>,
}

impl<A: LineLink> StripLine<A> {
    /// The machine's name, or "3 machines".
    pub fn name(&self) -> String {
        match self.names.as_slice() {
            [name] => name.clone(),
            names => format!("{} machines", names.len()),
        }
    }

    /// The names of the machines of a line of several: "lab, c3bxu and a7k2m".
    pub fn tooltip(&self) -> Option<String> {
        match self.names.as_slice() {
            [] | [_] => None,
            [first @ .., last] => Some(format!("{} and {last}", first.join(", "))),
        }
    }

    /// The links after the text: the machine's own. A line of several offers "Update all" and
    /// "Retry all" where each machine's line offers Update and "Retry now", then "Details".
    pub fn actions(&self) -> Vec<StripAction<A>> {
        if self.machines.len() < 2 {
            return self
                .line
                .actions
                .iter()
                .map(|action| StripAction::Machine(*action))
                .collect();
        }
        let mut actions: Vec<StripAction<A>> = self
            .line
            .actions
            .iter()
            .filter_map(|action| match action.shared() {
                Some(StatusAction::Update(UpdateLink::Update)) => Some(StripAction::UpdateAll),
                Some(StatusAction::Retry) => Some(StripAction::RetryAll),
                _ => None,
            })
            .collect();
        actions.push(StripAction::Details);
        actions
    }
}

/// Whether a machine's line may merge with the same line of other machines: each of its links
/// can act on all of them, and it shows no progress, which is each machine's own.
fn merges<A: LineLink>(line: &StatusLine<A>) -> bool {
    line.progress.is_none()
        && line.actions.iter().all(|action| {
            matches!(
                action.shared(),
                Some(StatusAction::Update(UpdateLink::Update) | StatusAction::Retry)
            )
        })
}

/// The strip's lines, in the machines' order, from what `status` says of each. None while the
/// sidebar groups by machine: each panel says it there.
///
/// - A source machine that its list gives as not running has no line. The Machines page shows
///   its state.
/// - The lines of two machines or more with the same text and links make one line, in the place
///   of the first. It says "Older version." for "Runs an older version.", to fit beside
///   "3 machines".
pub fn strip_lines<A: LineLink>(
    state: &AppState,
    status: impl Fn(MachineId, &MachineState) -> MachineStatus<A>,
) -> Vec<StripLine<A>> {
    if state.prefs.sidebar.group_by == GroupBy::Machine {
        return Vec::new();
    }
    let mut lines: Vec<StripLine<A>> = Vec::new();
    for (machine, known) in state.machines.all() {
        if known.source.as_ref().is_some_and(|from| !from.running()) {
            continue;
        }
        let MachineStatus { tone, line, .. } = status(machine, known);
        let Some(line) = line else {
            continue;
        };
        let name = MachineName::new(known).name;
        let alike = if merges(&line) {
            lines.iter_mut().find(|shown| {
                shown.tone == tone
                    && shown.line.text == line.text
                    && shown.line.actions == line.actions
                    && merges(&shown.line)
            })
        } else {
            None
        };
        match alike {
            Some(shown) => {
                shown.machines.push(machine);
                shown.names.push(name);
                shown.line.error = None;
                shown.line.tooltip = None;
                shown.line.detail = None;
            }
            None => lines.push(StripLine {
                machines: vec![machine],
                names: vec![name],
                tone,
                line,
            }),
        }
    }
    for shown in &mut lines {
        if shown.machines.len() > 1 && shown.line.text == daemon_update::OLDER_VERSION {
            shown.line.text = "Older version.";
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_protocol::{BuildCommit, PROTOCOL_VERSION};

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::daemon_probe::DaemonProbe;
    use crate::state::fixtures::{MACHINE, state_on, the_machine, the_machine_mut};
    use crate::state::machine_sources::SourceMachine;
    use crate::state::update_offer::{ProgramBuild, VersionGap};
    use crate::state::update_plan::{BusyAgents, CarriedDaemons, ServerPlan, UpdatePlan};

    /// The strip as any app shows it.
    fn strip(state: &AppState) -> Vec<StripLine> {
        strip_lines(state, |_, known| status(known))
    }

    fn down(error: &str) -> ConnectionState {
        ConnectionState::Disconnected {
            error: error.to_owned(),
            retry_at: Some(Instant::now()),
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
                tooltip: None,
                detail: None,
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

        state.machines.get_mut(devbox).unwrap().update =
            Some(DaemonUpdate::Waiting(BusyAgents::Refuse));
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
            (
                GapKind::OtherBuild,
                Some(DaemonUpdate::Waiting(BusyAgents::Refuse)),
            ),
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
        let by_machine = strip(&state);
        state.prefs.sidebar.group_by = GroupBy::Project;

        let names: Vec<(String, &str)> = strip(&state)
            .into_iter()
            .map(|strip| (strip.name(), strip.line.text))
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
        // Alone in its trouble: a server that says the same would share its line.
        state
            .machines
            .get_mut(MachineId::new(2))
            .unwrap()
            .connection = ConnectionState::Connected;

        let first = strip(&state).into_iter().next();

        assert_eq!(
            first.map(|strip| (strip.machines.clone(), strip.name(), strip.tone)),
            Some((vec![MACHINE], "Local".to_owned(), Tone::Down))
        );
    }

    /// `four_machines`, grouped by project, with more servers after lab, each like lab or gpu-box.
    fn strip_with(servers: &[(&str, bool)]) -> AppState {
        let mut state = four_machines();
        state.prefs.sidebar.group_by = GroupBy::Project;
        let lab = state.machines.get(MachineId::new(3)).cloned().unwrap();
        let gpu_box = state.machines.get(MachineId::new(2)).cloned().unwrap();
        for (id, (name, older)) in (4..).zip(servers) {
            let mut known = if *older { lab.clone() } else { gpu_box.clone() };
            known.daemon.machine = (*name).to_owned();
            if let ConnectionState::Disconnected { error, .. } = &mut known.connection {
                *error = format!("{name}: {error}");
            }
            state.machines.insert(MachineId::new(id), known);
        }
        state
    }

    fn from_source(state: &mut AppState, machine: u16, listed: &str) {
        let known = state.machines.get_mut(MachineId::new(machine)).unwrap();
        known.source = Some(SourceMachine {
            source: "Coder".to_owned(),
            listed: known.daemon.machine.clone(),
            state: Some(listed.to_owned()),
            startable: true,
            stoppable: false,
            stop: None,
            setup: None,
        });
    }

    #[test]
    fn the_strip_gives_one_line_to_the_machines_that_say_the_same() {
        let state = strip_with(&[("c3bxu", true), ("a7k2m", true), ("rrwj6", false)]);

        let lines = strip(&state);

        let shown: Vec<_> = lines
            .iter()
            .map(|strip| {
                (
                    strip.machines.clone(),
                    strip.name(),
                    strip.tooltip(),
                    strip.line.text,
                    strip.actions(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (
                    vec![MachineId::new(2), MachineId::new(6)],
                    "2 machines".to_owned(),
                    Some("gpu-box and rrwj6".to_owned()),
                    "Not connected.",
                    vec![StripAction::RetryAll, StripAction::Details],
                ),
                (
                    vec![MachineId::new(3), MachineId::new(4), MachineId::new(5)],
                    "3 machines".to_owned(),
                    Some("lab, c3bxu and a7k2m".to_owned()),
                    "Older version.",
                    vec![StripAction::UpdateAll, StripAction::Details],
                ),
            ]
        );
        assert_eq!(
            lines.first().map(|strip| strip.line.error.clone()),
            Some(None)
        );
    }

    #[test]
    fn a_line_alone_keeps_its_name_its_error_and_its_own_links() {
        let state = strip_with(&[]);

        let gpu_box = strip(&state).into_iter().next().unwrap();

        assert_eq!(
            (gpu_box.name(), gpu_box.tooltip(), gpu_box.actions()),
            (
                "gpu-box".to_owned(),
                None,
                vec![StripAction::Machine(StatusAction::Retry)]
            )
        );
        assert_eq!(
            gpu_box.line.error.as_deref(),
            Some("ssh: connection refused")
        );
    }

    /// An app's actions, with one of its own beside the shared ones.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum WithOwn {
        Shared(StatusAction),
        Own,
    }

    impl From<StatusAction> for WithOwn {
        fn from(action: StatusAction) -> Self {
            Self::Shared(action)
        }
    }

    impl LineLink for WithOwn {
        fn shared(self) -> Option<StatusAction> {
            match self {
                Self::Shared(action) => Some(action),
                Self::Own => None,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::Shared(action) => action.label(),
                Self::Own => "Own",
            }
        }
    }

    #[test]
    fn lines_with_an_apps_own_link_stay_apart() {
        let state = strip_with(&[("c3bxu", false)]);
        let alike = vec![MachineId::new(2), MachineId::new(4)];

        let shared: Vec<Vec<MachineId>> = strip(&state)
            .into_iter()
            .map(|line| line.machines)
            .collect();
        let own: Vec<(Vec<MachineId>, Vec<StripAction<WithOwn>>)> =
            strip_lines(&state, |_, known| {
                let mut said = status(known).into_actions::<WithOwn>();
                if let Some(line) = &mut said.line {
                    line.actions.push(WithOwn::Own);
                }
                said
            })
            .into_iter()
            .map(|line| (line.machines.clone(), line.actions()))
            .collect();

        assert!(shared.contains(&alike), "{shared:?}");
        for machines in [vec![MachineId::new(2)], vec![MachineId::new(4)]] {
            let line = own.iter().find(|(shown, _)| *shown == machines);
            assert_eq!(
                line.map(|(_, actions)| actions.clone()),
                Some(vec![
                    StripAction::Machine(WithOwn::Shared(StatusAction::Retry)),
                    StripAction::Machine(WithOwn::Own),
                ]),
                "{own:?}"
            );
        }
    }

    #[test]
    fn lines_with_a_link_for_one_machine_or_a_progress_stay_apart() {
        let mut state = strip_with(&[("c3bxu", true), ("a7k2m", true)]);
        // Without a plan, each older line opens its own machine's screens.
        for machine in [3, 4] {
            state
                .machines
                .get_mut(MachineId::new(machine))
                .unwrap()
                .update_plan = None;
        }
        daemon_update::start(&mut state, MachineId::new(5));

        let lines: Vec<(Vec<MachineId>, Vec<StripAction>)> = strip(&state)
            .into_iter()
            .skip(1)
            .map(|strip| (strip.machines.clone(), strip.actions()))
            .collect();

        let details = vec![
            StripAction::Machine(StatusAction::Update(UpdateLink::Details)),
            StripAction::Machine(StatusAction::Retry),
        ];
        let show = StripAction::Machine(StatusAction::Update(UpdateLink::Show));
        assert_eq!(
            lines,
            [
                (vec![MachineId::new(3)], details.clone()),
                (vec![MachineId::new(4)], details),
                (vec![MachineId::new(5)], vec![show]),
            ]
        );
    }

    #[test]
    fn a_source_machine_that_does_not_run_has_no_line_and_one_that_runs_keeps_its_trouble() {
        let mut state = strip_with(&[("c3bxu", true), ("rrwj6", false)]);
        from_source(&mut state, 4, "running");
        from_source(&mut state, 5, "stopped");

        let lines: Vec<Vec<MachineId>> = strip(&state)
            .into_iter()
            .map(|strip| strip.machines)
            .collect();

        assert_eq!(
            lines,
            [
                vec![MachineId::new(2)],
                vec![MachineId::new(3), MachineId::new(4)]
            ]
        );
        let stopped = status(state.machines.get(MachineId::new(5)).unwrap());
        assert_eq!(stopped.chip, "Stopped");
    }

    /// The row under a line shows the list's own word only where the line cannot say it.
    #[test]
    fn a_source_machine_shows_its_listed_state_only_when_the_app_does_not_know_it() {
        let mut state = strip_with(&[("c3bxu", true), ("a7k2m", true), ("rrwj6", false)]);
        from_source(&mut state, 4, "stopped");
        from_source(&mut state, 5, "hibernated");
        from_source(&mut state, 6, " ");
        let line = |machine| {
            let known = state.machines.get(MachineId::new(machine)).unwrap();
            status(known)
                .line
                .map(|line| (line.text, line.error, line.detail))
        };

        assert_eq!(line(4), Some(("Stopped", None, None)));
        assert_eq!(
            line(5),
            Some(("Not running", None, Some("hibernated".to_owned())))
        );
        assert_eq!(line(6), Some(("Not running", None, None)));
    }
}
