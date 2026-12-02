//! Updating a server's daemon from the app: where an update stands, what its screens say, and how
//! it ends. The connection task runs the update script on the server, and reports here.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

use super::app_state::{AppState, MachineState};
use super::daemon_probe::{DaemonProbe, ProbeTarget, ServerInstall};
use super::ui_state::Dialog;
use super::update_offer::{self, ProgramBuild, VersionGap};
use super::update_plan::{
    BusyAgents, CarriedDaemons, SendProgress, ServerPlan, UpdateRun, UpdateStep,
};
use super::update_view::{
    self, Confirmation, FailureText, LineFacts, LineProgress, Phase, StepPlace, StepRow,
    UpdateLine, UpdateLink,
};
use crate::config::MachineConfig;
use crate::machine::MachineId;

/// The most lines of output kept. A build prints a line per crate.
const OUTPUT_LINES: usize = 500;

/// The number of the next probe of a server's daemon.
static NEXT_PROBE: AtomicU64 = AtomicU64::new(1);

/// How many of the last lines a failure shows.
const FAILURE_LINES: usize = 30;

/// Which of the script's streams a line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputLine {
    pub stream: OutputStream,
    pub text: String,
}

/// What the screen of an update under way shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateProgress {
    pub plan: ServerPlan,
    pub step: UpdateStep,
    /// The daemon's build when the update started, while the app was connected to it.
    pub replaces: Option<ProgramBuild>,
    /// The script's output, the oldest lines dropped.
    pub output: VecDeque<String>,
    /// What the script wrote to stderr, which says why it stopped, the oldest lines dropped.
    errors: Vec<String>,
    /// How far the send of the daemon has gone, once the app started to send it.
    pub sent: Option<SendProgress>,
    /// "Cancel the update" was pressed.
    pub cancel_asked: bool,
}

impl UpdateProgress {
    fn new(plan: ServerPlan, replaces: Option<ProgramBuild>) -> Self {
        Self {
            step: plan.first_step(),
            plan,
            replaces,
            output: VecDeque::new(),
            errors: Vec::new(),
            sent: None,
            cancel_asked: false,
        }
    }

    /// An update stops before it installs, which it does right before the restart. A send has
    /// nothing to cancel: no script runs on the server yet, and the send takes seconds.
    pub fn offers_cancel(&self) -> bool {
        self.step != UpdateStep::Send && self.step < UpdateStep::Restart
    }

    /// The steps its screen lists, for the machine the screens call `name`.
    pub fn rows(&self, name: &str, app: &ProgramBuild) -> Vec<StepRow> {
        self.plan
            .steps()
            .iter()
            .map(|step| StepRow {
                label: match step {
                    UpdateStep::GetVersion => {
                        format!("Get version {}", self.plan.commit.short())
                    }
                    UpdateStep::Build => format!("Build it on {name}"),
                    UpdateStep::Send => format!("Send {} to {name}", app.version),
                    UpdateStep::Check => format!("Check it on {name}"),
                    UpdateStep::Restart => "Restart the daemon".to_owned(),
                    UpdateStep::Reconnect => "Reconnect".to_owned(),
                },
                detail: match step {
                    UpdateStep::Send => self.sent.map(SendProgress::detail),
                    UpdateStep::Check if self.step == UpdateStep::Check => {
                        Some("Its checksum, then its version".to_owned())
                    }
                    UpdateStep::GetVersion
                    | UpdateStep::Build
                    | UpdateStep::Check
                    | UpdateStep::Restart
                    | UpdateStep::Reconnect => None,
                },
                place: StepPlace::new(step, &self.step),
            })
            .collect()
    }

    fn line(&self) -> LineProgress {
        let release = &ProgramBuild::this_program().version;
        let text = match self.step {
            UpdateStep::GetVersion | UpdateStep::Build => format!("Building {release}"),
            UpdateStep::Send => format!("Sending {release}"),
            UpdateStep::Check => format!("Checking {release}"),
            UpdateStep::Restart => "Restarting".to_owned(),
            UpdateStep::Reconnect => "Reconnecting".to_owned(),
        };
        let within = match (self.step, self.sent) {
            (UpdateStep::Send, Some(sent)) => sent.percent(),
            _ => 0,
        };
        LineProgress::new(text, self.plan.steps(), &self.step, within)
    }
}

/// How an update that did not succeed ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateFailure {
    /// Agents are busy, or may hold a scheduled job: nothing changed.
    Refused,
    /// The update failed before it changed anything.
    Failed,
    /// The user cancelled it, and it stopped before it changed anything.
    Cancelled,
    /// The install or the restart failed: the daemon may be down.
    InstallFailed,
    /// The new daemon did not start, and the previous version runs again.
    RolledBack,
    /// Another update holds the server's lock, such as one the user left running.
    AlreadyRunning,
    /// ssh lost the connection, or the exit status means nothing to the script: the app cannot
    /// tell how the update went.
    Unknown,
}

impl UpdateFailure {
    /// The failure an exit status of the script means, `None` for success. See the script's
    /// header.
    pub fn from_exit_code(code: Option<i32>) -> Option<Self> {
        match code {
            Some(0) => None,
            Some(3) => Some(Self::Refused),
            Some(1) => Some(Self::Failed),
            Some(4) => Some(Self::InstallFailed),
            Some(5) => Some(Self::RolledBack),
            Some(6) => Some(Self::AlreadyRunning),
            Some(_) | None => Some(Self::Unknown),
        }
    }

    /// What the sidebar says of a machine whose update ended this way.
    fn sidebar_text(self) -> &'static str {
        match self {
            Self::Refused | Self::Failed | Self::Cancelled | Self::RolledBack => {
                update_view::NOT_UPDATED
            }
            Self::InstallFailed => update_view::FAILED_IN_RESTART,
            Self::AlreadyRunning => "An update is already running.",
            Self::Unknown => "Update status unknown.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedUpdate {
    pub plan: ServerPlan,
    pub failure: UpdateFailure,
    /// What the screen's text block shows.
    pub message: String,
}

impl FailedUpdate {
    /// The agent the hint under a refusal names: the first row of the script's listing.
    pub fn first_agent(&self) -> Option<&str> {
        self.message.lines().find_map(|line| {
            let first = line.split_whitespace().next()?;
            first
                .chars()
                .all(|character| character.is_ascii_digit())
                .then_some(first)
        })
    }

    /// The agent that the hint under a refusal tells how to stop, `<id>` when the listing names
    /// none.
    pub fn stop_hint(&self) -> Option<&str> {
        (self.failure == UpdateFailure::Refused).then(|| self.first_agent().unwrap_or("<id>"))
    }

    /// Whether the screen offers "Update now": the update refused for busy agents.
    pub fn offers_update_now(&self) -> bool {
        self.failure == UpdateFailure::Refused
    }
}

/// An update and where it stands. It lives in the machine's state, so it outlasts the connection's
/// attempts, which an old daemon keeps refusing while it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonUpdate {
    /// "Update when they are idle": the update starts once none of the machine's agents is busy.
    Waiting,
    Running(UpdateProgress),
    /// The update ended well: the app connects to the new daemon.
    Reconnecting(UpdateProgress),
    Failed(FailedUpdate),
}

impl DaemonUpdate {
    /// Whether the update waits for idle agents, which leaves the machine in use meanwhile.
    pub fn is_waiting(&self) -> bool {
        matches!(self, Self::Waiting)
    }

    fn phase(&self) -> Phase {
        match self {
            Self::Waiting => Phase::Waiting,
            Self::Running(progress) | Self::Reconnecting(progress) => {
                Phase::UnderWay(progress.line())
            }
            Self::Failed(failed) => Phase::Failed(failed.failure.sidebar_text()),
        }
    }
}

/// A failed attempt to connect. The gap, if any, replaces the last one. An attempt that fails once
/// the script ended ends the update's screen, so the machine's own one says why. A daemon that is
/// now newer ends a failure's screen, whose "Update again" would move it backwards, and a wait for
/// idle agents.
pub fn attempt_failed(state: &mut AppState, machine: MachineId, gap: Option<VersionGap>) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    known.version_gap = gap;
    let outlives = update_offer::outlives_failed_attempt(known.version_gap.as_ref());
    known.update.take_if(|update| match update {
        DaemonUpdate::Reconnecting(_) => true,
        DaemonUpdate::Failed(_) | DaemonUpdate::Waiting => !outlives,
        DaemonUpdate::Running(_) => false,
    });
    close_empty_dialog(state, machine);
}

/// The first connection to `machine`'s daemon after a refusal or a drop. Its build, already in the
/// machine's state, tells whether it still needs an update.
///
/// A daemon of this app's build ends any update: a wait, a failure, or one under way, which
/// reached its end or was overtaken. Otherwise an update runs on until its script ends, since the
/// app may have reconnected to the old daemon.
pub fn connected(state: &mut AppState, machine: MachineId) {
    let app = state.app_build.clone();
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    known.connections = known.connections.saturating_add(1);
    known.version_gap = known.daemon_version.clone().and_then(|version| {
        let daemon = ProgramBuild {
            version,
            commit: known.daemon_commit.clone(),
        };
        update_offer::build_gap(&daemon, &app)
    });
    let gap = known.version_gap.as_ref();
    known.update.take_if(|update| match (update, gap) {
        (_, None) => true,
        (DaemonUpdate::Waiting, Some(gap)) => !update_offer::wait_outlives_connection(gap),
        (DaemonUpdate::Running(_), Some(_)) => false,
        (DaemonUpdate::Reconnecting(_) | DaemonUpdate::Failed(_), Some(_)) => true,
    });
    close_empty_dialog(state, machine);
}

/// "Update" on a card, or "Update again" on a failure. Returns the update to run: `None` when one
/// waits or runs already, when the app has no update to run, or when the user answers first, since
/// a machine the app is connected to has busy agents, which the confirmation names. A server the
/// app does not reach shows no agents to ask about: its script checks them itself.
pub fn start(state: &mut AppState, machine: MachineId) -> Option<UpdateRun> {
    let known = state.machines.get(machine)?;
    plan_to_run(known)?;
    if known.is_connected() && !update_offer::running_agents(state, machine).is_empty() {
        state.ui.popover = None;
        state.ui.dialog = Some(Dialog::ConfirmUpdate(machine));
        return None;
    }
    begin(state, machine, BusyAgents::Refuse)
}

/// "Update when they are idle", on the confirmation. Returns the update to run when none of the
/// machine's agents is busy any more.
pub fn wait_for_idle(state: &mut AppState, machine: MachineId) -> Option<UpdateRun> {
    let known = state.machines.get_mut(machine)?;
    plan_to_run(known)?;
    known.update = Some(DaemonUpdate::Waiting);
    show_progress(state, machine);
    start_when_idle(state, machine)
}

/// Starts a waiting update once none of the machine's agents runs something. The app sees them
/// only while it is connected: a machine it does not reach keeps waiting.
///
/// An agent that may hold a scheduled job does not hold the wait: its job may never end, since
/// one that runs once ends with no `CronDelete`. The script itself checks the jobs, and refuses
/// while one may be held (`UpdateFailure::Refused`), with "Update now" on its screen.
pub fn start_when_idle(state: &mut AppState, machine: MachineId) -> Option<UpdateRun> {
    let known = state.machines.get(machine)?;
    let due = known.update.as_ref().is_some_and(DaemonUpdate::is_waiting)
        && update_offer::idle(state, machine);
    if !due {
        return None;
    }
    // A daemon the app may not replace ends the wait: the card says how to update it.
    let blocked = owned_by_another(known) || matches!(known.daemon_probe, DaemonProbe::Failed(_));
    if blocked {
        state.machines.get_mut(machine)?.update = None;
        return None;
    }
    // After an edit or a retry, the wait holds until the probe says the update can run.
    runnable(known)?;
    state.machines.get_mut(machine)?.update = None;
    begin(state, machine, BusyAgents::Refuse)
}

/// "Update now", on the confirmation, a waiting update, or a refusal for busy agents: the
/// restart ends their turns, which the new daemon resumes.
pub fn start_now(state: &mut AppState, machine: MachineId) -> Option<UpdateRun> {
    let known = state.machines.get_mut(machine)?;
    known.update.take_if(|update| update.is_waiting());
    begin(state, machine, BusyAgents::Interrupt)
}

/// "Cancel" on a waiting update: nothing starts.
pub fn cancel_wait(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.update.take_if(|update| update.is_waiting());
    }
    close_empty_dialog(state, machine);
}

/// The plan an update of `known` runs now: `None` when one waits or runs already, when the daemon
/// needs none or is newer, or when the app knows no way to update it.
fn plan_to_run(known: &MachineState) -> Option<ServerPlan> {
    let gap = known.version_gap.as_ref().map(|gap| gap.kind);
    let phase = known.update.as_ref().map(DaemonUpdate::phase);
    if update_offer::wanted(gap, phase.as_ref()) {
        runnable(known)
    } else {
        None
    }
}

/// The machine's plan as an update runs it, once the probe answered: the app replaces only a
/// daemon it owns, at the path the probe resolved, and sends the daemon it carries only to a
/// system it runs on. Elsewhere the script builds it.
fn runnable(known: &MachineState) -> Option<ServerPlan> {
    let plan = known.update_plan.clone()?;
    let DaemonProbe::Read(install) = &known.daemon_probe else {
        return None;
    };
    install.replaceable()?;
    Some(install.plan_for(plan))
}

/// Whether "Update" can start now: it needs the probe's word that the app owns the daemon.
pub fn update_ready(known: &MachineState) -> bool {
    runnable(known).is_some()
}

/// Whether the probe found a daemon the app must not replace, which the screens then say how to
/// update by hand.
pub fn owned_by_another(known: &MachineState) -> bool {
    matches!(&known.daemon_probe, DaemonProbe::Read(install) if install.replaceable().is_none())
}

/// Whether `machine` is a server whose daemon the app has not looked at yet.
pub fn probe_due(state: &AppState, machine: MachineId) -> bool {
    state.machines.get(machine).is_some_and(|known| {
        known.update_plan.is_some() && known.daemon_probe == DaemonProbe::Unknown
    })
}

/// The server and the daemon's path to probe, when `machine`'s update screens need the probe and
/// the app has not looked yet. The probe counts as under way from here.
pub fn probe_to_run(state: &mut AppState, machine: MachineId) -> Option<ProbeTarget> {
    let known = state.machines.get_mut(machine)?;
    let plan = known.update_plan.as_ref()?;
    if known.daemon_probe != DaemonProbe::Unknown {
        return None;
    }
    let number = NEXT_PROBE.fetch_add(1, Ordering::Relaxed);
    let target = ProbeTarget {
        host: plan.host.clone(),
        binary: plan.remote_command.clone(),
        number,
    };
    known.daemon_probe = DaemonProbe::Probing(number);
    Some(target)
}

/// The probe a wait for idle agents needs before its update can start, once its agents are idle:
/// an edit or a retry made the app forget the last one.
pub fn probe_for_wait(state: &mut AppState, machine: MachineId) -> Option<ProbeTarget> {
    let known = state.machines.get(machine)?;
    let due = known.update.as_ref().is_some_and(DaemonUpdate::is_waiting)
        && update_offer::idle(state, machine);
    if !due {
        return None;
    }
    probe_to_run(state, machine)
}

/// The daemons the app has for the machine's server plan, as it knows them once a probe ended:
/// GitHub may have said by then whether the app can download its release's.
pub fn carry(state: &mut AppState, machine: MachineId, carried: CarriedDaemons) {
    let plan = state
        .machines
        .get_mut(machine)
        .and_then(|known| known.update_plan.as_mut());
    if let Some(plan) = plan {
        plan.carried = carried;
    }
}

/// The probe of `target` ended. It counts only while it is the probe under way: an edit or a
/// retry started another since.
pub fn probed(
    state: &mut AppState,
    machine: MachineId,
    target: &ProbeTarget,
    read: Result<ServerInstall, String>,
) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    if known.daemon_probe != DaemonProbe::Probing(target.number) {
        return;
    }
    known.daemon_probe = match read {
        Ok(install) => DaemonProbe::Read(install),
        Err(error) => DaemonProbe::Failed(error),
    };
}

/// The daemon may have moved, as after an update by hand: the next screen probes again.
pub fn forget_probe(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.daemon_probe = DaemonProbe::Unknown;
    }
}

/// Starts the update `machine` calls for.
fn begin(state: &mut AppState, machine: MachineId, busy: BusyAgents) -> Option<UpdateRun> {
    let known = state.machines.get_mut(machine)?;
    let plan = plan_to_run(known)?;
    known.update = Some(DaemonUpdate::Running(UpdateProgress::new(
        plan.clone(),
        update_offer::replaced_build(known),
    )));
    hide_progress(state, machine);
    Some(UpdateRun { plan, busy })
}

/// The confirmation gives way to the machine's update screens, which show the wait.
fn show_progress(state: &mut AppState, machine: MachineId) {
    if state.ui.dialog == Some(Dialog::ConfirmUpdate(machine)) {
        state.ui.dialog = Some(Dialog::DaemonUpdate(machine));
    }
}

/// An update that starts runs beside the window: its card or the confirmation closes, and the
/// sidebar's line shows the steps until "Show" opens the card again.
fn hide_progress(state: &mut AppState, machine: MachineId) {
    state.ui.dialog.take_if(|dialog| {
        matches!(dialog, Dialog::DaemonUpdate(shown) | Dialog::ConfirmUpdate(shown) if *shown == machine)
    });
}

/// Adds lines the script wrote, and moves the steps on.
pub fn output(state: &mut AppState, machine: MachineId, lines: Vec<OutputLine>) {
    let Some(progress) = running_mut(state, machine) else {
        return;
    };
    for line in lines {
        if let Some(step) = UpdateStep::from_line(&line.text) {
            progress.step = progress.step.max(step);
        }
        if line.stream == OutputStream::Stderr {
            progress.errors.push(line.text.clone());
        }
        progress.output.push_back(line.text);
    }
    while progress.output.len() > OUTPUT_LINES {
        progress.output.pop_front();
    }
    let dropped = progress.errors.len().saturating_sub(OUTPUT_LINES);
    progress.errors.drain(..dropped);
}

/// The send of the daemon reached `sent`.
pub fn sending(state: &mut AppState, machine: MachineId, sent: SendProgress) {
    if let Some(progress) = running_mut(state, machine) {
        progress.sent = Some(sent);
    }
}

/// The app has no daemon to send after all, since its download failed: the script builds on the
/// server, and the screen lists the build's steps.
pub fn builds_instead(state: &mut AppState, machine: MachineId) {
    let Some(progress) = running_mut(state, machine) else {
        return;
    };
    progress.plan.daemon = None;
    progress.step = progress.plan.first_step();
}

/// The script ended with `code`, `None` when ssh lost it. Returns whether the app should try the
/// machine again at once.
pub fn finished(state: &mut AppState, machine: MachineId, code: Option<i32>) -> bool {
    ended(state, machine, UpdateFailure::from_exit_code(code))
}

/// The send of the daemon failed, so the script never ran: nothing changed on the server.
pub fn send_failed(state: &mut AppState, machine: MachineId) {
    ended(state, machine, Some(UpdateFailure::Failed));
}

/// The update ended, with `failure` unless it succeeded. Returns whether the app should try the
/// machine again at once.
fn ended(state: &mut AppState, machine: MachineId, failure: Option<UpdateFailure>) -> bool {
    let Some(known) = state.machines.get_mut(machine) else {
        return false;
    };
    let Some(DaemonUpdate::Running(mut progress)) = known
        .update
        .take_if(|update| matches!(update, DaemonUpdate::Running(_)))
    else {
        return false;
    };
    match failure {
        // The script waits for the new daemon to answer: a connection the app has now reaches it.
        None if known.is_connected() => {
            close_empty_dialog(state, machine);
            false
        }
        None => {
            progress.step = UpdateStep::Reconnect;
            known.update = Some(DaemonUpdate::Reconnecting(progress));
            true
        }
        Some(failure) => {
            known.update = Some(DaemonUpdate::Failed(failure_of(progress, failure)));
            false
        }
    }
}

/// A refusal or a rollback is what the script said. A failure also shows the end of the build's
/// output. Another update running needs no text beyond its card's.
fn failure_of(progress: UpdateProgress, failure: UpdateFailure) -> FailedUpdate {
    let failure = match failure {
        UpdateFailure::Failed if progress.cancel_asked => UpdateFailure::Cancelled,
        other => other,
    };
    let message = match failure {
        UpdateFailure::Refused | UpdateFailure::RolledBack => progress.errors.join("\n"),
        UpdateFailure::AlreadyRunning => String::new(),
        UpdateFailure::Failed
        | UpdateFailure::Cancelled
        | UpdateFailure::InstallFailed
        | UpdateFailure::Unknown => {
            let tail = progress.output.len().saturating_sub(FAILURE_LINES);
            let last: Vec<&str> = progress
                .output
                .iter()
                .skip(tail)
                .map(String::as_str)
                .collect();
            last.join("\n")
        }
    };
    FailedUpdate {
        plan: progress.plan,
        failure,
        message,
    }
}

/// "Cancel the update". Returns what to ask the server, once.
pub fn ask_cancel(state: &mut AppState, machine: MachineId) -> Option<ServerPlan> {
    let progress = running_mut(state, machine)?;
    if progress.cancel_asked || !progress.offers_cancel() {
        return None;
    }
    progress.cancel_asked = true;
    Some(progress.plan.clone())
}

/// The server could not be asked to cancel: the button comes back, and the output says why.
pub fn cancel_failed(state: &mut AppState, machine: MachineId, error: String) {
    if let Some(progress) = running_mut(state, machine) {
        progress.cancel_asked = false;
        progress.output.push_back(error);
    }
}

/// The server's config changed: the next update runs with it. An update under way keeps its
/// plan, since its cancel must reach the server it runs on.
pub fn follow_config(known: &mut MachineState, config: &MachineConfig) {
    let failed_plan = match &mut known.update {
        Some(DaemonUpdate::Failed(failed)) => Some(&mut failed.plan),
        Some(DaemonUpdate::Waiting | DaemonUpdate::Running(_) | DaemonUpdate::Reconnecting(_))
        | None => None,
    };
    known.daemon_probe = DaemonProbe::Unknown;
    let plans = known.update_plan.as_mut().into_iter().chain(failed_plan);
    for plan in plans {
        config.host.clone_into(&mut plan.host);
        config.remote_command.clone_into(&mut plan.remote_command);
        plan.source_dir.clone_from(&config.source_dir);
    }
}

/// "Back" on a failure: the card that offers the update again, if the daemon still needs one.
pub fn back(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine)
        && matches!(known.update, Some(DaemonUpdate::Failed(_)))
    {
        known.update = None;
    }
    close_empty_dialog(state, machine);
}

fn running_mut(state: &mut AppState, machine: MachineId) -> Option<&mut UpdateProgress> {
    match &mut state.machines.get_mut(machine)?.update {
        Some(DaemonUpdate::Running(progress)) => Some(progress),
        Some(DaemonUpdate::Waiting | DaemonUpdate::Reconnecting(_) | DaemonUpdate::Failed(_))
        | None => None,
    }
}

/// Closes `machine`'s update dialogs once they have nothing left to show: its daemon runs this
/// app's build, and no update waits, runs or failed.
fn close_empty_dialog(state: &mut AppState, machine: MachineId) {
    let nothing_to_show = state
        .machines
        .get(machine)
        .is_none_or(|known| known.update.is_none() && known.version_gap.is_none());
    if nothing_to_show {
        state.ui.dialog.take_if(|dialog| {
            matches!(dialog, Dialog::DaemonUpdate(shown) | Dialog::ConfirmUpdate(shown) if *shown == machine)
        });
    }
}

/// Opens a machine's update screens.
pub fn open(state: &mut AppState, machine: MachineId) {
    state.ui.popover = None;
    state.ui.dialog = Some(Dialog::DaemonUpdate(machine));
}

/// The line of a machine with an update to show.
pub fn update_line(known: &MachineState) -> Option<UpdateLine> {
    // A daemon that Nix, a package or the user owns gets the screens that say how to update it.
    let link = if owned_by_another(known) {
        UpdateLink::Details
    } else {
        UpdateLink::Update
    };
    UpdateLine::new(LineFacts {
        phase: known.update.as_ref().map(DaemonUpdate::phase),
        gap: known.version_gap.as_ref(),
        connected: known.is_connected(),
        offer: known.update_plan.as_ref().map(|_| link),
    })
}

/// The confirmation before `machine`'s update, for the machine the screens call `name`.
pub fn confirmation(state: &AppState, machine: MachineId, name: &str) -> Option<Confirmation> {
    let known = state.machines.get(machine)?;
    let app = &state.app_build.version;
    let agents = update_offer::running_agents(state, machine);
    // The probe says which daemon the update sends, if any.
    let sends = runnable(known)
        .or_else(|| known.update_plan.clone())
        .is_some_and(|plan| plan.daemon.is_some());
    let does = if sends {
        format!("The update sends this app's version, {app}, to {name} and restarts its daemon.")
    } else {
        format!("The update builds this app's version, {app}, on {name} and restarts its daemon.")
    };
    Some(Confirmation {
        text: format!("{does} {}", update_view::INTERRUPTS),
        list_note: None,
        offers_wait: !agents.is_empty(),
        agents,
    })
}

/// The texts of `failed`'s screen, for the machine the screens call `name`.
pub fn failure_text(failed: &FailedUpdate, name: &str) -> FailureText {
    let not_updated = format!("{name} was not updated");
    let text = |title: String, lead: String| FailureText {
        title,
        lead,
        hint: None,
    };
    match failed.failure {
        UpdateFailure::Refused => text(
            not_updated,
            update_view::BUSY_LEAD.to_owned(),
        ),
        UpdateFailure::Failed => text(
            not_updated,
            format!("The update failed, so {name} still runs its old version."),
        ),
        UpdateFailure::Cancelled => text(
            not_updated,
            format!("The update was cancelled, so {name} still runs its old version."),
        ),
        UpdateFailure::InstallFailed => text(
            not_updated,
            format!("The update failed during the install or the restart, so the daemon on {name} may not have come back. Check the server."),
        ),
        UpdateFailure::RolledBack => text(
            not_updated,
            format!("The new version did not start, so {name} runs its old version again."),
        ),
        UpdateFailure::AlreadyRunning => text(
            format!("An update is already running on {name}"),
            "Try again in a few minutes.".to_owned(),
        ),
        UpdateFailure::Unknown => text(
            "The app lost track of the update".to_owned(),
            format!("The app cannot tell how the update of {name} went. If it started, it goes on on the server: try again in a few minutes."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Instant;

    use cockpit_client::{ConnectError, SessionError};
    use cockpit_protocol::{AgentId, AgentStatus, BuildCommit, PROTOCOL_VERSION, ReleaseVersion};

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::daemon_probe::LinuxCpu;
    use crate::state::fixtures::{MACHINE, state_with, summary, the_machine, the_machine_mut};
    use crate::state::update_offer::OlderDaemon;
    use crate::state::update_plan::{CarriedDaemons, DaemonSource};
    use crate::state::{AgentEntry, ConnectionState, Drafts, MachineState, machines};

    fn build_box() -> MachineId {
        MachineId::new(1)
    }

    fn server_plan() -> ServerPlan {
        ServerPlan {
            host: "build-box".to_owned(),
            remote_command: "/opt/yetack".to_owned(),
            source_dir: None,
            commit: BuildCommit::new("3f9c2e1a7b4d5c6e".to_owned()),
            carried: CarriedDaemons::default(),
            daemon: None,
        }
    }

    fn plan() -> ServerPlan {
        server_plan()
    }

    fn run(plan: ServerPlan) -> UpdateRun {
        UpdateRun {
            plan,
            busy: BusyAgents::Refuse,
        }
    }

    fn refused(reason: &str) -> SessionError {
        SessionError::Connect(ConnectError::Refused {
            reason: reason.to_owned(),
            daemon_version: None,
            daemon_commit: None,
        })
    }

    fn gap_over_ssh(reason: &str) -> Option<VersionGap> {
        update_offer::protocol_gap(&refused(reason), OlderDaemon::Updatable)
    }

    fn newer_over_ssh() -> Option<VersionGap> {
        gap_over_ssh(&format!(
            "the daemon speaks protocol {}, the client {PROTOCOL_VERSION}",
            PROTOCOL_VERSION + 1
        ))
    }

    fn older() -> VersionGap {
        VersionGap {
            kind: GapKind::OlderProtocol,
            details: "the daemon speaks protocol 1, the client 4".to_owned(),
            daemon: None,
            protocol: PROTOCOL_VERSION - 1,
        }
    }

    /// The probe of a server whose daemon the app owns, at the plan's path.
    fn owned_probe() -> DaemonProbe {
        DaemonProbe::owned_at("/opt/yetack")
    }

    fn with_server() -> AppState {
        let mut state = state_with(Vec::new());
        let mut known = MachineState::new(DaemonLabel::ssh("build-box".to_owned()));
        known.update_plan = Some(plan());
        known.daemon_probe = owned_probe();
        state.machines.insert(build_box(), known);
        state
    }

    fn known_mut(state: &mut AppState) -> &mut MachineState {
        state.machines.get_mut(build_box()).unwrap()
    }

    fn with_older_server() -> AppState {
        let mut state = with_server();
        known_mut(&mut state).version_gap = Some(older());
        state
    }

    fn known(state: &AppState) -> &MachineState {
        state.machines.get(build_box()).unwrap()
    }

    fn update(state: &AppState) -> Option<&DaemonUpdate> {
        known(state).update.as_ref()
    }

    fn progress(state: &AppState) -> &UpdateProgress {
        match update(state) {
            Some(DaemonUpdate::Running(progress) | DaemonUpdate::Reconnecting(progress)) => {
                progress
            }
            other => panic!("expected an update under way, got {other:?}"),
        }
    }

    fn line(stream: OutputStream, text: &str) -> OutputLine {
        OutputLine {
            stream,
            text: text.to_owned(),
        }
    }

    fn stdout(state: &mut AppState, text: &str) {
        output(state, build_box(), vec![line(OutputStream::Stdout, text)]);
    }

    /// The build the app has in these tests, from `state_with`.
    fn app_build(state: &AppState) -> ProgramBuild {
        state.app_build.clone()
    }

    fn other_build() -> ProgramBuild {
        ProgramBuild {
            version: ReleaseVersion::new("0.4.2".to_owned()),
            commit: Some(BuildCommit::new(
                "9d8c7b6a5f4e3d2c1b0a9f8e7d6c5b4a3f2e1d0c".to_owned(),
            )),
        }
    }

    fn newer_build() -> ProgramBuild {
        ProgramBuild {
            version: ReleaseVersion::new("9.0.0".to_owned()),
            commit: None,
        }
    }

    /// The app connects to `machine`'s daemon, which runs `daemon`.
    fn connect(state: &mut AppState, machine: MachineId, daemon: &ProgramBuild) {
        let known = state.machines.get_mut(machine).unwrap();
        known.connection = ConnectionState::Connected;
        known.daemon_version = Some(daemon.version.clone());
        known.daemon_commit.clone_from(&daemon.commit);
        connected(state, machine);
    }

    /// The machine's connection drops.
    fn drop_connection(state: &mut AppState, machine: MachineId) {
        state.machines.get_mut(machine).unwrap().connection = ConnectionState::Disconnected {
            error: "connection reset".to_owned(),
            retry_at: Some(Instant::now()),
        };
    }

    /// A server the app is connected to, whose daemon runs another build.
    fn with_server_of_another_build(agents: &[AgentStatus]) -> AppState {
        let mut state = with_server();
        for (number, status) in (1..).zip(agents) {
            let mut agent = summary(number, *status);
            agent.id = build_box().app_agent(AgentId::new(number));
            state.agents.insert(agent.id, AgentEntry::new(agent));
        }
        connect(&mut state, build_box(), &other_build());
        state
    }

    fn set_status(state: &mut AppState, agent: AgentId, status: AgentStatus) {
        state.agents.get_mut(&agent).unwrap().summary.status = status;
    }

    #[test]
    fn the_scripts_lines_move_the_steps_and_never_back() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        assert_eq!(progress(&state).step, UpdateStep::GetVersion);

        stdout(&mut state, "update-daemon: building 3f9c2e1");
        assert_eq!(progress(&state).step, UpdateStep::Build);
        stdout(&mut state, "   Compiling cockpit_daemon v0.1.0");
        assert_eq!(progress(&state).step, UpdateStep::Build);

        stdout(&mut state, "update-daemon: restarting the daemon");
        assert_eq!(progress(&state).step, UpdateStep::Restart);
        stdout(&mut state, "update-daemon: building again?");
        assert_eq!(progress(&state).step, UpdateStep::Restart, "never back");

        stdout(&mut state, "update-daemon: the daemon runs 3f9c2e1");
        assert_eq!(progress(&state).step, UpdateStep::Reconnect);
    }

    #[test]
    fn an_exit_status_means_one_failure() {
        assert_eq!(UpdateFailure::from_exit_code(Some(0)), None);
        assert_eq!(
            UpdateFailure::from_exit_code(Some(3)),
            Some(UpdateFailure::Refused)
        );
        assert_eq!(
            UpdateFailure::from_exit_code(Some(1)),
            Some(UpdateFailure::Failed)
        );
        assert_eq!(
            UpdateFailure::from_exit_code(Some(4)),
            Some(UpdateFailure::InstallFailed)
        );
        assert_eq!(
            UpdateFailure::from_exit_code(Some(5)),
            Some(UpdateFailure::RolledBack)
        );
        assert_eq!(
            UpdateFailure::from_exit_code(Some(6)),
            Some(UpdateFailure::AlreadyRunning)
        );
        assert_eq!(
            UpdateFailure::from_exit_code(Some(255)),
            Some(UpdateFailure::Unknown)
        );
        assert_eq!(
            UpdateFailure::from_exit_code(None),
            Some(UpdateFailure::Unknown)
        );
    }

    #[test]
    fn the_update_survives_the_refused_attempts_of_the_old_daemon() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        stdout(&mut state, "update-daemon: building 3f9c2e1");
        let shown = update(&state).cloned();

        for _ in 0..3 {
            known_mut(&mut state).connection = ConnectionState::Connecting { attempt: 1 };
            attempt_failed(&mut state, build_box(), Some(older()));
        }

        assert_eq!(update(&state).cloned(), shown);
        assert_eq!(known(&state).version_gap, Some(older()));
    }

    #[test]
    fn an_update_survives_the_daemon_being_down_during_the_restart() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        stdout(&mut state, "update-daemon: restarting the daemon");

        attempt_failed(&mut state, build_box(), None);

        assert_eq!(progress(&state).step, UpdateStep::Restart);
        assert_eq!(known(&state).version_gap, None);
    }

    #[test]
    fn a_failed_attempt_after_the_script_ended_ends_the_screen() {
        let mut state = with_older_server();
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));
        start(&mut state, build_box()).unwrap();
        stdout(&mut state, "update-daemon: the daemon runs 3f9c2e1");
        assert!(finished(&mut state, build_box(), Some(0)));
        assert_eq!(progress(&state).step, UpdateStep::Reconnect);

        attempt_failed(&mut state, build_box(), None);

        assert_eq!(update(&state), None);
        assert_eq!(state.ui.dialog, None, "nothing is left to show");
    }

    #[test]
    fn a_refusal_after_the_script_ended_offers_the_update_again() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        assert!(finished(&mut state, build_box(), Some(0)));

        attempt_failed(&mut state, build_box(), Some(older()));

        assert_eq!(update(&state), None);
        assert_eq!(known(&state).version_gap, Some(older()));
    }

    #[test]
    fn a_failed_update_gives_way_to_a_daemon_that_is_now_newer() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        finished(&mut state, build_box(), Some(1));

        attempt_failed(&mut state, build_box(), newer_over_ssh());

        assert_eq!(update(&state), None);
        assert_eq!(
            start(&mut state, build_box()),
            None,
            "it would move the server backwards"
        );
    }

    #[test]
    fn the_first_connection_closes_the_screen() {
        let mut state = with_older_server();
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));
        start(&mut state, build_box()).unwrap();
        assert!(finished(&mut state, build_box(), Some(0)));

        connected(&mut state, build_box());

        assert_eq!(update(&state), None);
        assert_eq!(known(&state).version_gap, None);
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn a_connection_elsewhere_leaves_this_machines_dialog_open() {
        let mut state = with_older_server();
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));

        connected(&mut state, MACHINE);

        assert_eq!(state.ui.dialog, Some(Dialog::DaemonUpdate(build_box())));
        assert_eq!(known(&state).version_gap, Some(older()));
    }

    #[test]
    fn a_refusal_shows_what_the_script_said_and_a_failure_the_end_of_the_output() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        stdout(&mut state, "   Compiling cockpit_daemon v0.1.0");
        output(
            &mut state,
            build_box(),
            vec![
                line(
                    OutputStream::Stderr,
                    "update-daemon: not restarting the daemon, these agents are busy:",
                ),
                line(
                    OutputStream::Stderr,
                    "3    working   0    12    Fix the parser",
                ),
            ],
        );
        let mut other = state.clone();

        assert!(!finished(&mut state, build_box(), Some(3)));
        let Some(DaemonUpdate::Failed(refused)) = update(&state).cloned() else {
            panic!("expected a failure");
        };
        assert_eq!(refused.failure, UpdateFailure::Refused);
        assert_eq!(
            refused.message,
            "update-daemon: not restarting the daemon, these agents are busy:\n3    working   0    12    Fix the parser"
        );
        assert_eq!(refused.first_agent(), Some("3"));

        assert!(!finished(&mut other, build_box(), Some(1)));
        let Some(DaemonUpdate::Failed(failed)) = update(&other).cloned() else {
            panic!("expected a failure");
        };
        assert_eq!(failed.failure, UpdateFailure::Failed);
        assert!(failed.message.starts_with("   Compiling cockpit_daemon"));
    }

    #[test]
    fn a_rollback_shows_what_the_script_said_and_another_update_nothing() {
        let ended = |code| {
            let mut state = with_older_server();
            start(&mut state, build_box()).unwrap();
            stdout(&mut state, "   Compiling cockpit_daemon v0.1.0");
            output(
                &mut state,
                build_box(),
                vec![line(OutputStream::Stderr, "update-daemon: made-up message")],
            );
            finished(&mut state, build_box(), Some(code));
            match update(&state) {
                Some(DaemonUpdate::Failed(failed)) => failed.message.clone(),
                other => panic!("expected a failure, got {other:?}"),
            }
        };

        assert_eq!(ended(5), "update-daemon: made-up message");
        assert_eq!(ended(6), "");
    }

    #[test]
    fn back_returns_to_the_older_card_and_update_again_reruns_the_plan() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        finished(&mut state, build_box(), Some(1));

        assert_eq!(start(&mut state, build_box()), Some(run(plan())));
        assert!(matches!(update(&state), Some(DaemonUpdate::Running(_))));

        finished(&mut state, build_box(), Some(1));
        back(&mut state, build_box());

        assert_eq!(update(&state), None);
        assert_eq!(known(&state).version_gap, Some(older()));
    }

    #[test]
    fn back_with_no_refusal_left_closes_the_dialog() {
        let mut state = with_older_server();
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));
        start(&mut state, build_box()).unwrap();
        finished(&mut state, build_box(), Some(4));
        attempt_failed(&mut state, build_box(), None);

        back(&mut state, build_box());

        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn with_no_commit_known_nothing_starts() {
        let mut state = with_server();
        known_mut(&mut state).update_plan = None;
        attempt_failed(
            &mut state,
            build_box(),
            gap_over_ssh("the daemon speaks protocol 1, the client 4"),
        );

        assert_eq!(start(&mut state, build_box()), None);
        assert_eq!(update(&state), None);
    }

    #[test]
    fn with_no_commit_known_the_sidebar_offers_no_update() {
        let mut state = with_server();
        known_mut(&mut state).update_plan = None;
        attempt_failed(
            &mut state,
            build_box(),
            gap_over_ssh("the daemon speaks protocol 1, the client 4"),
        );

        let shown = update_line(known(&state)).unwrap();

        assert_eq!(
            (shown.text, shown.link),
            ("Runs an older version.", UpdateLink::Details)
        );
        assert!(shown.down);
    }

    #[test]
    fn a_second_start_while_one_runs_or_reconnects_is_refused() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();

        assert_eq!(start(&mut state, build_box()), None);

        finished(&mut state, build_box(), Some(0));
        assert_eq!(start(&mut state, build_box()), None);
    }

    #[test]
    fn what_happens_to_one_machines_update_leaves_the_others_alone() {
        let gpu_box = MachineId::new(2);
        let mut state = with_older_server();
        let mut second = MachineState::new(DaemonLabel::ssh("gpu-box".to_owned()));
        second.version_gap = Some(older());
        second.update_plan = Some(plan());
        second.daemon_probe = owned_probe();
        state.machines.insert(gpu_box, second);
        start(&mut state, build_box()).unwrap();
        start(&mut state, gpu_box).unwrap();
        state.ui.dialog = Some(Dialog::DaemonUpdate(gpu_box));
        let untouched = state.machines.get(gpu_box).unwrap().clone();

        stdout(&mut state, "update-daemon: building 3f9c2e1");
        ask_cancel(&mut state, build_box()).unwrap();
        cancel_failed(&mut state, build_box(), "ssh: connect failed".to_owned());
        attempt_failed(&mut state, build_box(), None);
        finished(&mut state, build_box(), Some(1));
        back(&mut state, build_box());
        connected(&mut state, build_box());

        assert_eq!(state.machines.get(gpu_box), Some(&untouched));
        assert_eq!(state.ui.dialog, Some(Dialog::DaemonUpdate(gpu_box)));
    }

    #[test]
    fn a_machine_removed_during_its_update_leaves_nothing_behind() {
        let mut state = with_older_server();
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));
        start(&mut state, build_box()).unwrap();

        machines::forget(&mut state, &mut Drafts::default(), build_box());
        stdout(&mut state, "update-daemon: building 3f9c2e1");
        cancel_failed(&mut state, build_box(), "ssh: connect failed".to_owned());

        assert_eq!(state.ui.dialog, None);
        assert_eq!(ask_cancel(&mut state, build_box()), None);
        assert!(
            !finished(&mut state, build_box(), Some(0)),
            "nothing to try again"
        );
        assert!(state.machines.get(build_box()).is_none());
    }

    #[test]
    fn a_machine_removed_while_its_busy_agents_are_asked_about_closes_the_question() {
        let mut state = with_server_of_another_build(&[AgentStatus::Working]);
        start(&mut state, build_box());
        assert_eq!(state.ui.dialog, Some(Dialog::ConfirmUpdate(build_box())));

        machines::forget(&mut state, &mut Drafts::default(), build_box());

        assert_eq!(state.ui.dialog, None);
        assert_eq!(wait_for_idle(&mut state, build_box()), None);
        assert_eq!(start_now(&mut state, build_box()), None);
    }

    #[test]
    fn a_connection_during_a_run_ends_it_and_its_last_lines_change_nothing() {
        let mut state = with_older_server();
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));
        start(&mut state, build_box()).unwrap();
        stdout(&mut state, "update-daemon: restarting the daemon");

        connected(&mut state, build_box());
        stdout(&mut state, "update-daemon: the daemon runs 3f9c2e1");

        assert_eq!(update(&state), None);
        assert_eq!(state.ui.dialog, None);
        assert!(
            !finished(&mut state, build_box(), Some(0)),
            "the app is connected already"
        );
        assert_eq!(update(&state), None);
    }

    #[test]
    fn back_during_a_run_changes_nothing() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));

        back(&mut state, build_box());

        assert!(matches!(update(&state), Some(DaemonUpdate::Running(_))));
        assert_eq!(state.ui.dialog, Some(Dialog::DaemonUpdate(build_box())));
    }

    #[test]
    fn closing_the_dialog_during_a_run_keeps_the_update() {
        let mut state = with_older_server();
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));
        start(&mut state, build_box()).unwrap();

        state.ui.close_dialog();
        stdout(&mut state, "update-daemon: building 3f9c2e1");

        assert_eq!(progress(&state).step, UpdateStep::Build);
        let shown = update_line(known(&state)).unwrap();
        assert_eq!((shown.text, shown.link), ("Updating…", UpdateLink::Show));
    }

    #[test]
    fn a_run_keeps_its_screen_when_the_daemon_is_newer() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();

        attempt_failed(&mut state, build_box(), newer_over_ssh());

        assert!(matches!(update(&state), Some(DaemonUpdate::Running(_))));
    }

    #[test]
    fn a_newer_daemon_is_offered_no_plan() {
        let mut state = with_server();

        attempt_failed(&mut state, build_box(), newer_over_ssh());

        assert_eq!(update_offer::offer(&state, build_box()).unwrap().plan, None);
        assert_eq!(start(&mut state, build_box()), None);
    }

    #[test]
    fn cancel_is_asked_once_and_only_until_the_restart_starts() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        stdout(&mut state, "update-daemon: building 3f9c2e1");

        assert_eq!(ask_cancel(&mut state, build_box()), Some(server_plan()));
        assert_eq!(ask_cancel(&mut state, build_box()), None);

        cancel_failed(&mut state, build_box(), "ssh: connect failed".to_owned());
        assert!(!progress(&state).cancel_asked);
        assert_eq!(
            progress(&state).output.back().unwrap(),
            "ssh: connect failed"
        );

        stdout(&mut state, "update-daemon: restarting the daemon");
        assert!(!progress(&state).offers_cancel());
        assert_eq!(ask_cancel(&mut state, build_box()), None);
    }

    fn failure(state: &AppState) -> UpdateFailure {
        match update(state) {
            Some(DaemonUpdate::Failed(failed)) => failed.failure,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn a_cancel_the_user_asked_for_ends_as_cancelled() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        stdout(&mut state, "update-daemon: building 3f9c2e1");
        ask_cancel(&mut state, build_box()).unwrap();

        assert!(!finished(&mut state, build_box(), Some(1)));

        assert_eq!(failure(&state), UpdateFailure::Cancelled);
    }

    #[test]
    fn a_cancel_that_never_reached_the_server_ends_as_a_failure() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        ask_cancel(&mut state, build_box()).unwrap();
        cancel_failed(&mut state, build_box(), "ssh: connect failed".to_owned());

        finished(&mut state, build_box(), Some(1));

        assert_eq!(failure(&state), UpdateFailure::Failed);
    }

    #[test]
    fn a_cancel_does_not_hide_any_other_ending() {
        for (code, ending) in [
            (Some(3), UpdateFailure::Refused),
            (Some(4), UpdateFailure::InstallFailed),
            (Some(5), UpdateFailure::RolledBack),
            (Some(6), UpdateFailure::AlreadyRunning),
            (None, UpdateFailure::Unknown),
        ] {
            let mut state = with_older_server();
            start(&mut state, build_box()).unwrap();
            ask_cancel(&mut state, build_box()).unwrap();

            finished(&mut state, build_box(), code);

            assert_eq!(failure(&state), ending, "{code:?}");
        }
    }

    #[test]
    fn a_late_finish_leaves_what_the_screen_shows() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        finished(&mut state, build_box(), Some(4));
        let shown = update(&state).cloned();

        assert!(!finished(&mut state, build_box(), Some(0)));

        assert_eq!(update(&state).cloned(), shown);
    }

    #[test]
    fn a_long_stderr_keeps_its_last_lines() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        let warnings: Vec<OutputLine> = (0..=OUTPUT_LINES)
            .map(|number| line(OutputStream::Stderr, &format!("warning {number}")))
            .collect();
        output(&mut state, build_box(), warnings);
        output(
            &mut state,
            build_box(),
            vec![line(
                OutputStream::Stderr,
                "3    working   0    12    Fix it",
            )],
        );

        finished(&mut state, build_box(), Some(3));

        let Some(DaemonUpdate::Failed(refused)) = update(&state) else {
            panic!("expected a failure");
        };
        assert_eq!(refused.message.lines().count(), OUTPUT_LINES);
        assert_eq!(refused.first_agent(), Some("3"));
    }

    #[test]
    fn the_output_keeps_its_last_lines() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();

        for number in 0..=OUTPUT_LINES {
            stdout(&mut state, &format!("line {number}"));
        }

        let kept = &progress(&state).output;
        assert_eq!(kept.len(), OUTPUT_LINES);
        assert_eq!(kept.front().unwrap(), "line 1");
    }

    #[test]
    fn the_sidebar_line_follows_the_update() {
        let mut state = with_older_server();
        let text = |state: &AppState| update_line(known(state)).map(|line| (line.text, line.link));

        assert_eq!(
            text(&state),
            Some(("Runs an older version.", UpdateLink::Update))
        );
        start(&mut state, build_box()).unwrap();
        assert_eq!(text(&state), Some(("Updating…", UpdateLink::Show)));
        finished(&mut state, build_box(), Some(1));
        assert_eq!(text(&state), Some(("Was not updated.", UpdateLink::Show)));

        known_mut(&mut state).update = None;
        known_mut(&mut state).version_gap = Some(VersionGap {
            kind: GapKind::NewerProtocol,
            details: String::new(),
            daemon: None,
            protocol: PROTOCOL_VERSION + 1,
        });
        assert_eq!(
            text(&state),
            Some(("Runs a newer version.", UpdateLink::Details))
        );

        known_mut(&mut state).version_gap = None;
        assert_eq!(text(&state), None);
    }

    #[test]
    fn the_sidebar_says_how_the_update_ended() {
        for (code, expected) in [
            (Some(1), "Was not updated."),
            (Some(3), "Was not updated."),
            (Some(4), "Update failed during the restart."),
            (Some(5), "Was not updated."),
            (Some(6), "An update is already running."),
            (Some(255), "Update status unknown."),
            (Some(42), "Update status unknown."),
            (None, "Update status unknown."),
        ] {
            let mut state = with_older_server();
            start(&mut state, build_box()).unwrap();

            finished(&mut state, build_box(), code);

            let shown = update_line(known(&state)).unwrap();
            assert_eq!(
                (shown.text, shown.link),
                (expected, UpdateLink::Show),
                "{code:?}"
            );
            assert!(shown.down, "{code:?}");
        }
    }

    #[test]
    fn a_daemon_of_this_release_from_another_commit_runs_another_build_and_still_offers_it() {
        let mut state = with_server();
        state.app_build.version = ProgramBuild::this_program().version;
        let same_release = ProgramBuild {
            version: ProgramBuild::this_program().version,
            ..other_build()
        };
        connect(&mut state, build_box(), &same_release);

        let shown = update_line(known(&state)).unwrap();

        assert_eq!(
            (shown.text, shown.link, shown.down),
            ("Runs another build.", UpdateLink::Update, false)
        );
    }

    #[test]
    fn a_connected_machine_of_another_build_offers_an_update_and_stays_in_use() {
        let mut state = with_server_of_another_build(&[]);

        let shown = update_line(known(&state)).unwrap();

        assert_eq!(
            (shown.text, shown.link, shown.down),
            ("Update available.", UpdateLink::Update, false)
        );
        assert_eq!(start(&mut state, build_box()), Some(run(plan())));
        assert_eq!(progress(&state).replaces, Some(other_build()));
    }

    #[test]
    fn a_connected_machine_of_a_newer_release_suggests_updating_the_app() {
        let mut state = with_server();
        connect(&mut state, build_box(), &newer_build());

        let shown = update_line(known(&state)).unwrap();

        assert_eq!(
            (shown.text, shown.link, shown.down),
            ("Runs a newer version.", UpdateLink::Details, false)
        );
        assert_eq!(start(&mut state, build_box()), None);
    }

    #[test]
    fn a_connected_machine_of_this_apps_build_shows_nothing() {
        let mut state = with_server();
        let app = app_build(&state);

        connect(&mut state, build_box(), &app);

        assert_eq!(known(&state).version_gap, None);
        assert_eq!(update_line(known(&state)), None);
        assert_eq!(start(&mut state, build_box()), None);
    }

    #[test]
    fn another_build_the_app_knows_no_way_to_update_shows_nothing() {
        let mut state = with_server_of_another_build(&[]);
        known_mut(&mut state).update_plan = None;

        assert_eq!(update_line(known(&state)), None);
        assert_eq!(start(&mut state, build_box()), None);
    }

    #[test]
    fn busy_agents_of_a_connected_machine_are_asked_about_first() {
        let mut state = with_server_of_another_build(&[AgentStatus::Working, AgentStatus::Idle]);
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));

        assert_eq!(start(&mut state, build_box()), None);

        assert_eq!(state.ui.dialog, Some(Dialog::ConfirmUpdate(build_box())));
        assert_eq!(update(&state), None, "nothing starts before the answer");
    }

    #[test]
    fn an_agent_that_waits_for_an_answer_is_busy_too() {
        let mut state = with_server_of_another_build(&[AgentStatus::NeedsYou]);

        assert_eq!(start(&mut state, build_box()), None);

        assert_eq!(state.ui.dialog, Some(Dialog::ConfirmUpdate(build_box())));
    }

    #[test]
    fn idle_and_exited_agents_let_the_update_start_at_once() {
        let mut state = with_server_of_another_build(&[AgentStatus::Idle, AgentStatus::Exited]);

        assert_eq!(start(&mut state, build_box()), Some(run(plan())));
    }

    #[test]
    fn a_machine_the_app_does_not_reach_updates_at_once_and_its_script_checks() {
        let mut state = with_server_of_another_build(&[AgentStatus::Working]);
        drop_connection(&mut state, build_box());
        known_mut(&mut state).version_gap = Some(older());

        assert_eq!(start(&mut state, build_box()), Some(run(plan())));
    }

    #[test]
    fn update_now_ends_the_busy_agents_turns_and_runs_beside_the_window() {
        let mut state = with_server_of_another_build(&[AgentStatus::Working]);
        start(&mut state, build_box());

        let now = start_now(&mut state, build_box());

        assert_eq!(
            now,
            Some(UpdateRun {
                plan: plan(),
                busy: BusyAgents::Interrupt
            })
        );
        assert!(matches!(update(&state), Some(DaemonUpdate::Running(_))));
        assert_eq!(state.ui.dialog, None, "the confirmation closed");
    }

    #[test]
    fn an_update_that_starts_closes_its_card_and_leaves_another_machines_open() {
        let mut state = with_older_server();
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));

        start(&mut state, build_box()).unwrap();

        assert_eq!(state.ui.dialog, None);
        let line = update_line(state.machines.get(build_box()).unwrap()).unwrap();
        assert_eq!(line.link, UpdateLink::Show, "the sidebar opens it again");

        state.ui.dialog = Some(Dialog::DaemonUpdate(MACHINE));
        finished(&mut state, build_box(), Some(1));
        assert_eq!(state.ui.dialog, Some(Dialog::DaemonUpdate(MACHINE)));
    }

    #[test]
    fn a_probe_that_a_retry_replaced_is_dropped() {
        let mut state = with_older_server();
        known_mut(&mut state).daemon_probe = DaemonProbe::Unknown;
        let before = probe_to_run(&mut state, build_box()).unwrap();
        forget_probe(&mut state, build_box());
        let after = probe_to_run(&mut state, build_box()).unwrap();
        let nothing = || {
            Ok(ServerInstall {
                system: "Linux x86_64".to_owned(),
                daemon: None,
            })
        };

        probed(&mut state, build_box(), &before, nothing());
        assert_eq!(
            known(&state).daemon_probe,
            DaemonProbe::Probing(after.number)
        );

        probed(&mut state, build_box(), &after, nothing());
        assert!(matches!(known(&state).daemon_probe, DaemonProbe::Read(_)));
    }

    #[test]
    fn a_wait_whose_probe_was_forgotten_probes_once_its_agents_are_idle() {
        let mut state = with_server_of_another_build(&[AgentStatus::Idle]);
        known_mut(&mut state).update = Some(DaemonUpdate::Waiting);
        known_mut(&mut state).daemon_probe = DaemonProbe::Unknown;

        let probe = probe_for_wait(&mut state, build_box());

        assert!(probe.is_some());
        assert!(
            probe_for_wait(&mut state, build_box()).is_none(),
            "one runs already"
        );
    }

    #[test]
    fn a_wait_ends_when_the_daemon_is_not_the_apps_to_replace() {
        let mut state = with_server_of_another_build(&[AgentStatus::Idle]);
        known_mut(&mut state).update = Some(DaemonUpdate::Waiting);
        known_mut(&mut state).daemon_probe = DaemonProbe::Failed("ssh: timed out".to_owned());

        assert_eq!(start_when_idle(&mut state, build_box()), None);
        assert_eq!(update(&state), None);
    }

    #[test]
    fn a_wait_holds_until_the_probe_says_the_update_can_run() {
        let mut state = with_server_of_another_build(&[AgentStatus::Idle]);
        known_mut(&mut state).update = Some(DaemonUpdate::Waiting);
        known_mut(&mut state).daemon_probe = DaemonProbe::Unknown;

        assert_eq!(start_when_idle(&mut state, build_box()), None);
        assert_eq!(update(&state), Some(&DaemonUpdate::Waiting));

        known_mut(&mut state).daemon_probe = owned_probe();
        assert!(start_when_idle(&mut state, build_box()).is_some());
    }

    /// The plan came before GitHub said the app is its release's build: the probe brings it.
    #[test]
    fn the_daemons_known_after_a_probe_reach_the_servers_plan() {
        let mut state = with_older_server();
        known_mut(&mut state).update_plan = Some(server_plan());
        let downloads = CarriedDaemons {
            release: true,
            ..CarriedDaemons::default()
        };

        carry(&mut state, build_box(), downloads.clone());

        assert!(matches!(
            &known_mut(&mut state).update_plan,
            Some(plan) if plan.carried == downloads
        ));
    }

    #[test]
    fn the_confirmation_says_the_update_sends_the_daemon_carried_for_the_servers_cpu() {
        let mut state = with_older_server();
        known_mut(&mut state).update_plan = Some(ServerPlan {
            carried: CarriedDaemons {
                x86_64: Some("/opt/app/yetack-x86_64-linux".into()),
                ..CarriedDaemons::default()
            },
            ..server_plan()
        });

        let asked = confirmation(&state, build_box(), "build-box").unwrap();

        assert!(asked.text.starts_with("The update sends"), "{}", asked.text);
    }

    #[test]
    fn a_failed_send_ends_the_update_as_failed_with_what_the_app_said() {
        let mut state = with_older_server();
        let sends = ServerPlan {
            carried: CarriedDaemons {
                x86_64: Some("/opt/app/yetack-x86_64-linux".into()),
                aarch64: None,
                release: false,
            },
            daemon: Some(DaemonSource::Carried("/opt/app/yetack-x86_64-linux".into())),
            ..server_plan()
        };
        known_mut(&mut state).update_plan = Some(sends.clone());
        start(&mut state, build_box()).unwrap();
        let said = "Could not send the daemon: Connection refused";
        output(
            &mut state,
            build_box(),
            vec![line(OutputStream::Stderr, said)],
        );

        send_failed(&mut state, build_box());

        assert_eq!(
            update(&state),
            Some(&DaemonUpdate::Failed(FailedUpdate {
                plan: sends,
                failure: UpdateFailure::Failed,
                message: said.to_owned(),
            }))
        );
    }

    #[test]
    fn a_failed_download_shows_the_build_and_lets_it_be_cancelled() {
        let mut state = with_older_server();
        let downloads = ServerPlan {
            carried: CarriedDaemons {
                release: true,
                ..CarriedDaemons::default()
            },
            ..server_plan()
        };
        known_mut(&mut state).update_plan = Some(downloads.clone());
        start(&mut state, build_box()).unwrap();
        assert_eq!(
            progress(&state).plan,
            ServerPlan {
                daemon: Some(DaemonSource::Release(LinuxCpu::X86_64)),
                ..downloads.clone()
            }
        );

        builds_instead(&mut state, build_box());
        stdout(&mut state, "update-daemon: building 3f9c2e1");

        let progress = progress(&state);
        assert_eq!(progress.plan, downloads);
        assert_eq!(progress.step, UpdateStep::Build);
        assert!(progress.offers_cancel());
    }

    #[test]
    fn the_sidebar_line_names_the_step_and_counts_the_bytes_of_a_send() {
        let mut state = with_older_server();
        let sends = ServerPlan {
            carried: CarriedDaemons {
                x86_64: Some("/opt/app/yetack-x86_64-linux".into()),
                aarch64: None,
                release: false,
            },
            daemon: Some(DaemonSource::Carried("/opt/app/yetack-x86_64-linux".into())),
            ..server_plan()
        };
        state.machines.get_mut(build_box()).unwrap().update_plan = Some(sends);
        start(&mut state, build_box()).unwrap();
        let release = ProgramBuild::this_program().version;
        let progress = |state: &AppState| {
            update_line(state.machines.get(build_box()).unwrap())
                .and_then(|line| line.progress)
                .map(|progress| (progress.text, progress.percent))
        };

        sending(&mut state, build_box(), SendProgress { sent: 2, total: 4 });
        assert_eq!(
            progress(&state),
            Some((format!("Sending {release}"), 12)),
            "half of the first of four steps"
        );

        stdout(&mut state, "update-daemon: checking /home/someone/.cache/x");
        assert_eq!(progress(&state), Some((format!("Checking {release}"), 25)));

        stdout(&mut state, "update-daemon: restarting the daemon");
        assert_eq!(progress(&state), Some(("Restarting".to_owned(), 50)));
    }

    #[test]
    fn update_when_idle_waits_then_starts_once_the_last_busy_agent_is_idle() {
        let mut state =
            with_server_of_another_build(&[AgentStatus::Working, AgentStatus::NeedsYou]);
        start(&mut state, build_box());
        let (first, second) = (
            build_box().app_agent(AgentId::new(1)),
            build_box().app_agent(AgentId::new(2)),
        );

        assert_eq!(wait_for_idle(&mut state, build_box()), None);
        assert_eq!(update(&state), Some(&DaemonUpdate::Waiting));
        assert_eq!(state.ui.dialog, Some(Dialog::DaemonUpdate(build_box())));
        let shown = update_line(known(&state)).unwrap();
        assert_eq!(
            (shown.text, shown.link, shown.down),
            ("Updates once its agents are idle.", UpdateLink::Show, false)
        );

        set_status(&mut state, first, AgentStatus::Idle);
        assert_eq!(start_when_idle(&mut state, build_box()), None);
        set_status(&mut state, second, AgentStatus::Idle);
        assert_eq!(start_when_idle(&mut state, build_box()), Some(run(plan())));
        assert!(matches!(update(&state), Some(DaemonUpdate::Running(_))));
        assert_eq!(start_when_idle(&mut state, build_box()), None, "once");
    }

    #[test]
    fn update_when_idle_with_no_busy_agent_left_starts_at_once() {
        let mut state = with_server_of_another_build(&[AgentStatus::Working]);
        start(&mut state, build_box());
        set_status(
            &mut state,
            build_box().app_agent(AgentId::new(1)),
            AgentStatus::Idle,
        );

        assert_eq!(wait_for_idle(&mut state, build_box()), Some(run(plan())));
    }

    #[test]
    fn a_wait_holds_while_the_app_does_not_see_the_agents() {
        let mut state = with_server_of_another_build(&[AgentStatus::Working]);
        start(&mut state, build_box());
        wait_for_idle(&mut state, build_box());
        drop_connection(&mut state, build_box());
        set_status(
            &mut state,
            build_box().app_agent(AgentId::new(1)),
            AgentStatus::Idle,
        );

        assert_eq!(start_when_idle(&mut state, build_box()), None);
        assert_eq!(update(&state), Some(&DaemonUpdate::Waiting));

        connect(&mut state, build_box(), &other_build());
        assert_eq!(update(&state), Some(&DaemonUpdate::Waiting));
        assert_eq!(start_when_idle(&mut state, build_box()), Some(run(plan())));
    }

    #[test]
    fn a_daemon_updated_another_way_ends_the_wait() {
        let mut state = with_server_of_another_build(&[AgentStatus::Working]);
        start(&mut state, build_box());
        wait_for_idle(&mut state, build_box());
        let app = app_build(&state);

        connect(&mut state, build_box(), &app);

        assert_eq!(update(&state), None);
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn a_wait_ends_for_a_daemon_that_is_now_newer() {
        let mut state = with_server_of_another_build(&[AgentStatus::Working]);
        start(&mut state, build_box());
        wait_for_idle(&mut state, build_box());

        attempt_failed(&mut state, build_box(), newer_over_ssh());

        assert_eq!(update(&state), None);
    }

    #[test]
    fn cancel_ends_the_wait_and_update_now_skips_it() {
        let mut state = with_server_of_another_build(&[AgentStatus::Working]);
        start(&mut state, build_box());
        wait_for_idle(&mut state, build_box());

        cancel_wait(&mut state, build_box());
        assert_eq!(update(&state), None);
        assert_eq!(
            state.ui.dialog,
            Some(Dialog::DaemonUpdate(build_box())),
            "the offer stays"
        );

        start(&mut state, build_box());
        wait_for_idle(&mut state, build_box());
        assert!(start_now(&mut state, build_box()).is_some());
        assert!(matches!(update(&state), Some(DaemonUpdate::Running(_))));
    }

    #[test]
    fn a_waiting_or_running_update_cannot_start_again() {
        let mut state = with_server_of_another_build(&[AgentStatus::Working]);
        start(&mut state, build_box());
        wait_for_idle(&mut state, build_box());

        assert_eq!(start(&mut state, build_box()), None);
        assert_eq!(wait_for_idle(&mut state, build_box()), None);

        start_now(&mut state, build_box()).unwrap();
        assert_eq!(start_now(&mut state, build_box()), None);
        assert_eq!(wait_for_idle(&mut state, build_box()), None);
    }

    #[test]
    fn a_servers_refusal_for_busy_agents_offers_update_now() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        finished(&mut state, build_box(), Some(3));
        let Some(DaemonUpdate::Failed(refused)) = update(&state).cloned() else {
            panic!("expected a failure");
        };
        assert!(refused.offers_update_now());

        let now = start_now(&mut state, build_box()).unwrap();

        assert_eq!(now.busy, BusyAgents::Interrupt);
        finished(&mut state, build_box(), Some(1));
        let Some(DaemonUpdate::Failed(failed)) = update(&state) else {
            panic!("expected a failure");
        };
        assert!(!failed.offers_update_now());
    }

    #[test]
    fn a_servers_run_survives_a_reconnection_to_its_old_daemon() {
        let mut state = with_server_of_another_build(&[]);
        start(&mut state, build_box()).unwrap();
        stdout(&mut state, "update-daemon: building 3f9c2e1");
        drop_connection(&mut state, build_box());

        connect(&mut state, build_box(), &other_build());

        assert_eq!(progress(&state).step, UpdateStep::Build);
    }

    #[test]
    fn a_script_that_ends_once_the_new_daemon_answers_needs_no_retry() {
        let mut state = with_server_of_another_build(&[]);
        state.ui.dialog = Some(Dialog::DaemonUpdate(build_box()));
        start(&mut state, build_box()).unwrap();
        stdout(&mut state, "update-daemon: restarting the daemon");
        drop_connection(&mut state, build_box());
        connect(&mut state, build_box(), &other_build());

        assert!(!finished(&mut state, build_box(), Some(0)));

        assert_eq!(update(&state), None);
        assert_eq!(
            update_line(known(&state)).map(|line| line.text),
            Some("Update available."),
            "the build still differs"
        );
    }

    #[test]
    fn a_server_that_refuses_the_app_updates_at_once_and_its_script_checks() {
        let state = with_older_server();

        assert!(!agents_unseen(known(&state)));
    }

    #[test]
    fn this_computers_screens_open_as_any_servers() {
        let mut state = with_server();

        open(&mut state, MACHINE);
        assert_eq!(state.ui.dialog, Some(Dialog::DaemonUpdate(MACHINE)));

        open(&mut state, build_box());
        assert_eq!(state.ui.dialog, Some(Dialog::DaemonUpdate(build_box())));
    }

    #[test]
    fn a_follow_up_edit_moves_the_plan_and_the_failed_one_but_not_a_run() {
        let mut state = with_older_server();
        start(&mut state, build_box()).unwrap();
        let config = MachineConfig {
            name: "lab".to_owned(),
            host: "dev@lab".to_owned(),
            remote_command: "/srv/yetack".to_owned(),
            source_dir: Some("/src/yetack".to_owned()),
        };

        follow_config(known_mut(&mut state), &config);
        assert_eq!(progress(&state).plan, plan(), "the run keeps its server");

        finished(&mut state, build_box(), Some(1));
        follow_config(known_mut(&mut state), &config);
        let moved = ServerPlan {
            host: "dev@lab".to_owned(),
            remote_command: "/srv/yetack".to_owned(),
            source_dir: Some("/src/yetack".to_owned()),
            commit: server_plan().commit,
            carried: CarriedDaemons::default(),
            daemon: None,
        };
        assert_eq!(known(&state).update_plan, Some(moved.clone()));
        let Some(DaemonUpdate::Failed(failed)) = update(&state) else {
            panic!("expected a failure");
        };
        assert_eq!(failed.plan, moved);
    }

    fn failed_with(failure: UpdateFailure) -> FailedUpdate {
        FailedUpdate {
            plan: plan(),
            failure,
            message: String::new(),
        }
    }

    #[test]
    fn a_cancel_the_user_asked_for_reads_as_one() {
        let lead = |failure| failure_text(&failed_with(failure), "build-box").lead;

        assert_eq!(
            lead(UpdateFailure::Cancelled),
            "The update was cancelled, so build-box still runs its old version."
        );
        assert_eq!(
            lead(UpdateFailure::Failed),
            "The update failed, so build-box still runs its old version."
        );
    }

    #[test]
    fn a_rollback_and_another_update_have_their_own_words() {
        let text = |failure| {
            let text = failure_text(&failed_with(failure), "build-box");
            (text.title, text.lead)
        };

        assert_eq!(
            text(UpdateFailure::RolledBack),
            (
                "build-box was not updated".to_owned(),
                "The new version did not start, so build-box runs its old version again."
                    .to_owned()
            )
        );
        assert_eq!(
            text(UpdateFailure::AlreadyRunning),
            (
                "An update is already running on build-box".to_owned(),
                "Try again in a few minutes.".to_owned()
            )
        );
    }
}
