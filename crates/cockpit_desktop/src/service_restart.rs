//! The update of this computer's daemon when it is the background service: a restart with this
//! app's own program. Where it stands, what its screens say, and how it ends. The connection task
//! runs the restart (`service_update`), and reports here.

use std::path::PathBuf;

use cockpit_app::state::update_offer::{self, GapKind, ProgramBuild, VersionGap};
use cockpit_app::state::update_plan::BusyAgents;
use cockpit_app::state::update_view::{
    self, Confirmation, FailureText, LineFacts, LineProgress, Phase, StepPlace, StepRow,
    UpdateLine, UpdateLink,
};
use cockpit_app::state::{AppState, MachineState};
use cockpit_app::machine::MachineId;
use cockpit_protocol::{AgentId, PROGRAM, ProcessId, SERVE_SUBCOMMAND};

use crate::desktop_state::{DesktopDialog, DesktopState};
use crate::local;

/// This computer's background service, as the app restarts it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Service {
    /// How a restart runs, `None` when the app cannot restart the daemon it reaches. The
    /// connection task sets it from the daemon it reaches.
    pub plan: Option<ServicePlan>,
    /// The restart: waiting for idle agents, under way, or failed.
    pub restart: Option<ServiceRestart>,
    /// The resting agents that may hold a scheduled job, which a restart loses, as the app last
    /// read their raw logs.
    pub job_holders: Vec<AgentId>,
    /// The app reads the raw logs of the resting agents before it restarts the service: the
    /// update's buttons and the machine's line show it as under way.
    pub checking_jobs: bool,
}

/// The background service the app restarts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicePlan {
    /// The state folder whose `serve.lock` the daemon holds.
    pub state_dir: PathBuf,
    /// The app's own state folder, which holds the service's log.
    pub log_folder: PathBuf,
}

/// The raw logs to read before a restart, to tell which of the resting agents may hold a
/// scheduled job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobCheck {
    pub plan: ServicePlan,
    /// The resting agents, by the app's ids.
    pub agents: Vec<AgentId>,
}

/// A restart to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartRun {
    pub plan: ServicePlan,
    /// What it does about the busy agents. The app saw the running ones itself, and the restart
    /// reads the jobs again before it stops the daemon.
    pub busy: BusyAgents,
}

/// A step of a restart, in order: a step never goes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RestartStep {
    /// The app stops the daemon that holds the state folder.
    Stop,
    /// The app starts the service with its own program.
    Start,
    Reconnect,
}

/// The steps a restart's screen lists.
const STEPS: [RestartStep; 3] = [
    RestartStep::Stop,
    RestartStep::Start,
    RestartStep::Reconnect,
];

/// A restart under way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartProgress {
    pub plan: ServicePlan,
    pub step: RestartStep,
    /// The daemon's build when the restart started, while the app was connected to it.
    pub replaces: Option<ProgramBuild>,
    /// The machine's count of connections (`MachineState::connections`) as the stop started.
    connections_at_stop: Option<u32>,
}

impl RestartProgress {
    fn new(plan: ServicePlan, replaces: Option<ProgramBuild>) -> Self {
        Self {
            plan,
            step: RestartStep::Stop,
            replaces,
            connections_at_stop: None,
        }
    }

    /// Whether the app connected after the stop of the daemon started, `connections` being the
    /// machine's count now. Such a connection reaches a daemon that started since.
    fn connected_since_the_stop(&self, connections: u32) -> bool {
        self.connections_at_stop
            .is_some_and(|at_stop| connections > at_stop)
    }

    /// The steps its screen lists.
    pub fn rows(&self, app: &ProgramBuild) -> Vec<StepRow> {
        STEPS
            .iter()
            .map(|step| StepRow {
                label: match (step, &self.replaces) {
                    (RestartStep::Stop, Some(build)) => format!("Stop version {build}"),
                    (RestartStep::Stop, None) => "Stop the daemon".to_owned(),
                    (RestartStep::Start, _) => format!("Start version {app}"),
                    (RestartStep::Reconnect, _) => "Reconnect".to_owned(),
                },
                detail: None,
                place: StepPlace::new(step, &self.step),
            })
            .collect()
    }

    fn line(&self) -> LineProgress {
        let text = match self.step {
            RestartStep::Stop => "Stopping",
            RestartStep::Start => "Starting",
            RestartStep::Reconnect => "Reconnecting",
        };
        LineProgress::new(text.to_owned(), &STEPS, &self.step, 0)
    }
}

/// What the user stops by hand before a retry, when the app could not stop the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandStop {
    /// The daemon's process, which did not stop, took no signal, or could not be waited for.
    Process(ProcessId),
    /// A daemon older than the record of its process holds the state folder, so the app cannot
    /// tell which process it is. Once it is gone, the next daemon records its own.
    Unrecorded,
    /// The record names a process that no longer runs, or may be a later one with its pid: the
    /// app signals no process it cannot tell is the daemon.
    Unverified,
}

/// Why the daemon that holds this computer's state folder did not stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopFailure {
    /// The error, as the daemon's code words it.
    pub reason: String,
    pub by_hand: Option<HandStop>,
}

/// How the run of a restart failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartFailure {
    /// An agent started to run something since the restart began: nothing was stopped.
    Busy,
    /// These resting agents may hold scheduled jobs: nothing was stopped.
    HoldsJobs(Vec<AgentId>),
    NotStopped(StopFailure),
    NotStarted {
        error: String,
        /// The lines the service wrote to its log as it failed to start.
        log: Option<String>,
    },
}

/// Why a restart that did not succeed shows a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// An agent started to run something since the restart began: nothing changed.
    Busy,
    /// Resting agents may hold scheduled jobs, which a restart would lose
    /// (`Service::job_holders`): nothing changed.
    HoldsJobs,
    /// The daemon did not stop: it runs on.
    NotStopped { by_hand: Option<HandStop> },
    /// The daemon stopped, and the service did not start: no daemon runs.
    NotStarted,
    /// The service started, and the daemon that answers runs another build: another program
    /// restarted the old one, such as a systemd unit that restarts it whenever it stops.
    OtherBuildAnswers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedRestart {
    pub plan: ServicePlan,
    pub kind: FailureKind,
    /// What the screen's text block shows.
    pub message: String,
}

impl FailedRestart {
    /// The error, and for a service that did not start, the end of its log. Agents that may hold
    /// scheduled jobs show in a list of their own.
    fn new(plan: ServicePlan, failure: RestartFailure) -> Self {
        let (kind, message) = match failure {
            RestartFailure::Busy => (FailureKind::Busy, String::new()),
            RestartFailure::HoldsJobs(_) => (FailureKind::HoldsJobs, String::new()),
            RestartFailure::NotStopped(StopFailure { reason, by_hand }) => {
                (FailureKind::NotStopped { by_hand }, reason)
            }
            RestartFailure::NotStarted { error, log: None } => (FailureKind::NotStarted, error),
            RestartFailure::NotStarted {
                error,
                log: Some(log),
            } => (FailureKind::NotStarted, format!("{error}\n\n{log}")),
        };
        Self {
            plan,
            kind,
            message,
        }
    }

    /// Whether the screen offers "Update now": the restart refused for busy agents or scheduled
    /// jobs.
    pub fn offers_update_now(&self) -> bool {
        matches!(self.kind, FailureKind::Busy | FailureKind::HoldsJobs)
    }

    /// What the sidebar says.
    fn sidebar_text(&self) -> &'static str {
        match self.kind {
            FailureKind::Busy
            | FailureKind::HoldsJobs
            | FailureKind::NotStopped { .. }
            | FailureKind::OtherBuildAnswers => update_view::NOT_UPDATED,
            FailureKind::NotStarted => update_view::FAILED_IN_RESTART,
        }
    }

    /// The agents its screen lists: those that run something, or may hold a scheduled job.
    pub fn agents(&self, state: &AppState, service: &Service) -> Vec<AgentId> {
        match self.kind {
            FailureKind::Busy => update_offer::running_agents(state, MachineId::THIS),
            FailureKind::HoldsJobs => holding_agents(state, service),
            FailureKind::NotStopped { .. }
            | FailureKind::NotStarted
            | FailureKind::OtherBuildAnswers => Vec::new(),
        }
    }

    /// The texts of its screen, for this computer as the screens call it, `name`.
    pub fn text(&self, name: &str) -> FailureText {
        let not_updated = format!("{name} was not updated");
        let text = |title: String, lead: String| FailureText {
            title,
            lead,
            hint: None,
        };
        let state_dir = self.plan.state_dir.display();
        match self.kind {
            FailureKind::Busy => text(not_updated, update_view::BUSY_LEAD.to_owned()),
            FailureKind::HoldsJobs => text(
                not_updated,
                "These agents may hold scheduled jobs, which a restart would lose. Delete the jobs or stop the agents, then retry.".to_owned(),
            ),
            FailureKind::NotStopped { by_hand } => {
                let not_stopped = format!("The app could not stop the daemon, so {name} still runs its old version.");
                let (lead, hint) = match by_hand {
                    Some(HandStop::Process(pid)) => (
                        not_stopped,
                        Some(format!("Stop process {} yourself, then retry.", pid.get())),
                    ),
                    Some(HandStop::Unrecorded) => (
                        "The daemon that runs now comes from an older version, which does not record its process, so the app cannot tell which process to stop.".to_owned(),
                        Some(format!("Stop the {PROGRAM} {SERVE_SUBCOMMAND} of {state_dir} yourself, once, then retry. From then on, the app stops the daemon itself.")),
                    ),
                    Some(HandStop::Unverified) => (
                        "The app could not tell which process runs the daemon, so it stopped none.".to_owned(),
                        Some(format!("Stop the {PROGRAM} {SERVE_SUBCOMMAND} of {state_dir} yourself, then retry.")),
                    ),
                    None => (not_stopped, None),
                };
                FailureText {
                    title: not_updated,
                    lead,
                    hint,
                }
            }
            FailureKind::NotStarted => text(
                "The new daemon did not start".to_owned(),
                format!("The app stopped the old daemon on {name}, but the new one did not start, so no daemon runs there. The error and the end of the service's log are below."),
            ),
            FailureKind::OtherBuildAnswers => FailureText {
                title: not_updated,
                lead: "The app started this app's version, but the daemon that answers still runs another build: another program restarted the old one, such as a systemd unit that restarts it whenever it stops.".to_owned(),
                hint: Some("Stop that program, or point it at this app's version, then retry.".to_owned()),
            },
        }
    }
}

/// A restart and where it stands. It is the desktop's state, so it outlasts the connection's
/// attempts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceRestart {
    /// "Update when they are idle": the restart starts once none of the agents is busy.
    Waiting,
    Running(RestartProgress),
    /// The restart ended well: the app connects to the new daemon.
    Reconnecting(RestartProgress),
    Failed(FailedRestart),
}

impl ServiceRestart {
    fn phase(&self) -> Phase {
        match self {
            Self::Waiting => Phase::Waiting,
            Self::Running(progress) | Self::Reconnecting(progress) => {
                Phase::UnderWay(progress.line())
            }
            Self::Failed(failed) => Phase::Failed(failed.sidebar_text()),
        }
    }
}

impl Service {
    fn phase(&self) -> Option<Phase> {
        self.restart.as_ref().map(ServiceRestart::phase)
    }

    fn running_mut(&mut self) -> Option<&mut RestartProgress> {
        match &mut self.restart {
            Some(ServiceRestart::Running(progress)) => Some(progress),
            Some(
                ServiceRestart::Waiting
                | ServiceRestart::Reconnecting(_)
                | ServiceRestart::Failed(_),
            )
            | None => None,
        }
    }

    /// Takes the restart under way, for its end.
    fn take_running(&mut self) -> Option<RestartProgress> {
        match self.restart.take() {
            Some(ServiceRestart::Running(progress)) => Some(progress),
            other => {
                self.restart = other;
                None
            }
        }
    }

    /// The plan a restart runs now: `None` when one waits or runs already, when the daemon needs
    /// none or is newer, or when the app knows no way to restart it.
    fn plan_to_run(&self, known: &MachineState) -> Option<ServicePlan> {
        let gap = known.version_gap.as_ref().map(|gap| gap.kind);
        if update_offer::wanted(gap, self.phase().as_ref()) {
            self.plan.clone()
        } else {
            None
        }
    }

    /// Whether the app may restart the service and is not connected to its daemon, which last
    /// answered: it refuses the app, or the connection dropped. The app cannot list its agents,
    /// and nothing else checks them before the restart.
    pub fn agents_unseen(&self, known: &MachineState) -> bool {
        self.plan.is_some() && !known.is_connected() && known.version_gap.is_some()
    }

    /// What the sidebar says of this computer, `known`, while the app may restart its service.
    pub fn update_line(&self, known: &MachineState) -> Option<UpdateLine> {
        if self.checking_jobs {
            return Some(UpdateLine {
                text: "Checking scheduled jobs…",
                chip: "Checking",
                progress: None,
                link: UpdateLink::Show,
                down: false,
                under_way: true,
                retry: false,
            });
        }
        UpdateLine::new(LineFacts {
            phase: self.phase(),
            gap: known.version_gap.as_ref(),
            connected: known.is_connected(),
            offer: self.plan.as_ref().map(|_| UpdateLink::Update),
        })
    }
}

/// A failed attempt to connect, whose gap the shared state has already. An attempt that fails once
/// the restart is done ends its screen, so the machine's own one says why, unless the daemon
/// refuses the app for an older protocol: another program restarted the old daemon.
pub fn attempt_failed(state: &AppState, desktop: &mut DesktopState) {
    let gap = local::this(state).version_gap.as_ref();
    let service = &mut desktop.local.service;
    service.restart = match (service.restart.take(), gap) {
        (Some(ServiceRestart::Reconnecting(progress)), Some(gap)) => after_restart(progress, gap),
        (Some(ServiceRestart::Reconnecting(_)), None) => None,
        (Some(kept @ (ServiceRestart::Failed(_) | ServiceRestart::Waiting)), gap) => {
            update_offer::outlives_failed_attempt(gap).then_some(kept)
        }
        (Some(running @ ServiceRestart::Running(_)), _) => Some(running),
        (None, _) => None,
    };
    close_empty_dialog(state, desktop);
}

/// The first connection to the daemon after a refusal or a drop, which the shared state has
/// already. A daemon of this app's build ends any restart. Once the service stopped, the daemon
/// that answers is a new one: of another build, another program restarted the old daemon. A
/// connection made during the stop is judged once the restart ends ([`ended`]).
pub fn connected(state: &AppState, desktop: &mut DesktopState) {
    let gap = local::this(state).version_gap.as_ref();
    let service = &mut desktop.local.service;
    service.restart = match (service.restart.take(), gap) {
        (None, _) | (Some(_), None) => None,
        (Some(ServiceRestart::Waiting), Some(gap)) => {
            update_offer::wait_outlives_connection(gap).then_some(ServiceRestart::Waiting)
        }
        (Some(ServiceRestart::Running(progress)), Some(gap))
            if progress.step >= RestartStep::Start =>
        {
            after_restart(progress, gap)
        }
        (Some(running @ ServiceRestart::Running(_)), Some(_)) => Some(running),
        (Some(ServiceRestart::Reconnecting(progress)), Some(gap)) => after_restart(progress, gap),
        (Some(ServiceRestart::Failed(_)), Some(_)) => None,
    };
    close_empty_dialog(state, desktop);
}

/// What follows a restart once the daemon that answers is not of this app's build. The service
/// runs this app's own program, so a daemon of another, older build is another program's.
fn after_restart(progress: RestartProgress, gap: &VersionGap) -> Option<ServiceRestart> {
    (!gap.kind.is_newer()).then(|| {
        ServiceRestart::Failed(FailedRestart {
            plan: progress.plan,
            kind: FailureKind::OtherBuildAnswers,
            message: gap.details.clone(),
        })
    })
}

/// "Update" on a card, or "Retry" on a failure. Returns the restart to run: `None` when one waits
/// or runs already, when the app reads the jobs first or has no restart to run, or when the user
/// answers first, which the confirmation asks:
/// - the app is connected and agents are busy;
/// - the app cannot list the agents ([`Service::agents_unseen`]).
///
/// Before a restart while the app is connected, the connection task reads the raw logs
/// ([`jobs_to_check`]), then calls [`jobs_checked`], which calls this.
pub fn start(state: &mut AppState, desktop: &mut DesktopState) -> Option<RestartRun> {
    let service = &desktop.local.service;
    if service.checking_jobs {
        return None;
    }
    let known = local::this(state);
    service.plan_to_run(known)?;
    let ask = if known.is_connected() {
        !busy_agents(state, service).is_empty()
    } else {
        service.agents_unseen(known)
    };
    if ask {
        state.ui.popover = None;
        desktop.open_dialog(state, DesktopDialog::ConfirmRestart);
        return None;
    }
    begin(state, desktop, BusyAgents::Refuse)
}

/// The agents that a restart would hurt, in the sidebar's order: the running ones, and the resting
/// ones that may hold a scheduled job, which it would lose.
pub fn busy_agents(state: &AppState, service: &Service) -> Vec<AgentId> {
    let running = update_offer::running_agents(state, MachineId::THIS);
    let holding = holding_agents(state, service);
    state
        .agents_in_order()
        .into_iter()
        .map(|entry| entry.id())
        .filter(|agent| running.contains(agent) || holding.contains(agent))
        .collect()
}

/// The resting agents that may hold a scheduled job, in the sidebar's order.
fn holding_agents(state: &AppState, service: &Service) -> Vec<AgentId> {
    let mut resting = update_offer::resting_agents(state, MachineId::THIS);
    resting.retain(|agent| service.job_holders.contains(agent));
    resting
}

/// The raw logs to read before [`start`] restarts the service, while the app is connected to it:
/// its resting agents may hold scheduled jobs. The machine shows the read as under way until
/// [`jobs_checked`] or [`job_check_dropped`]. `None` when `start` needs no read, or when a read
/// runs already: `start` then does nothing.
pub fn jobs_to_check(state: &AppState, service: &mut Service) -> Option<JobCheck> {
    let known = local::this(state);
    if service.checking_jobs || !known.is_connected() {
        return None;
    }
    let plan = service.plan_to_run(known)?;
    service.checking_jobs = true;
    Some(JobCheck {
        plan,
        agents: update_offer::resting_agents(state, MachineId::THIS),
    })
}

/// The raw logs of [`jobs_to_check`] were read: `holders` may hold scheduled jobs, so they count
/// as busy. Returns what [`start`] returns. A read that ends once a restart waits or runs, such as
/// one "Update now" started meanwhile, changes nothing.
pub fn jobs_checked(
    state: &mut AppState,
    desktop: &mut DesktopState,
    holders: Vec<AgentId>,
) -> Option<RestartRun> {
    let service = &mut desktop.local.service;
    service.checking_jobs = false;
    service.plan_to_run(local::this(state))?;
    service.job_holders = holders;
    start(state, desktop)
}

/// The read of [`jobs_to_check`] will not run, as when the machine's connection task has ended.
pub fn job_check_dropped(service: &mut Service) {
    service.checking_jobs = false;
}

/// Whether an agent runs something, as the restart asks once it read the raw logs. The app sees
/// the agents only while it is connected: the ones it saw before the daemon went run nothing.
pub fn runs_something_now(state: &AppState) -> bool {
    local::this(state).is_connected()
        && !update_offer::running_agents(state, MachineId::THIS).is_empty()
}

/// "Update when they are idle", on the confirmation, which gives way to the screens. Returns the
/// restart to run when no agent is busy any more.
pub fn wait_for_idle(state: &AppState, desktop: &mut DesktopState) -> Option<RestartRun> {
    let service = &mut desktop.local.service;
    service.plan_to_run(local::this(state))?;
    service.restart = Some(ServiceRestart::Waiting);
    if desktop.dialog == Some(DesktopDialog::ConfirmRestart) {
        desktop.dialog = Some(DesktopDialog::ServiceUpdate);
    }
    start_when_idle(state, desktop)
}

/// Starts a waiting restart once no agent runs something.
///
/// An agent that may hold a scheduled job does not hold the wait: its job may never end, since
/// one that runs once ends with no `CronDelete`. The restart itself checks the jobs again, as it
/// starts, and refuses while one may be held ([`FailureKind::HoldsJobs`]), with "Update now" on
/// its screen.
pub fn start_when_idle(state: &AppState, desktop: &mut DesktopState) -> Option<RestartRun> {
    let service = &mut desktop.local.service;
    if service.restart != Some(ServiceRestart::Waiting)
        || !update_offer::idle(state, MachineId::THIS)
    {
        return None;
    }
    service.plan.as_ref()?;
    service.restart = None;
    begin(state, desktop, BusyAgents::Refuse)
}

/// "Update now", on the confirmation, a waiting restart, or a refusal for busy agents: the restart
/// ends their turns, which the new daemon resumes.
pub fn start_now(state: &AppState, desktop: &mut DesktopState) -> Option<RestartRun> {
    desktop
        .local
        .service
        .restart
        .take_if(|restart| *restart == ServiceRestart::Waiting);
    begin(state, desktop, BusyAgents::Interrupt)
}

/// "Cancel" on a waiting restart: nothing starts.
pub fn cancel_wait(state: &AppState, desktop: &mut DesktopState) {
    desktop
        .local
        .service
        .restart
        .take_if(|restart| *restart == ServiceRestart::Waiting);
    close_empty_dialog(state, desktop);
}

/// Starts the restart. It runs beside the window: its card or the confirmation closes, and the
/// sidebar's line shows the steps until "Show" opens the card again.
fn begin(state: &AppState, desktop: &mut DesktopState, busy: BusyAgents) -> Option<RestartRun> {
    let known = local::this(state);
    let service = &mut desktop.local.service;
    let plan = service.plan_to_run(known)?;
    service.job_holders.clear();
    service.restart = Some(ServiceRestart::Running(RestartProgress::new(
        plan.clone(),
        update_offer::replaced_build(known),
    )));
    close_dialog(desktop);
    Some(RestartRun { plan, busy })
}

/// The restart reached `step`.
pub fn step_started(state: &AppState, service: &mut Service, step: RestartStep) {
    let connections = local::this(state).connections;
    let Some(progress) = service.running_mut() else {
        return;
    };
    if step == RestartStep::Stop {
        progress.connections_at_stop.get_or_insert(connections);
    }
    progress.step = progress.step.max(step);
}

/// The restart ended. Returns whether the app should try to connect again at once.
///
/// A connection the app made before the stop is the stopped daemon's, which it has not seen end
/// yet: the next one reaches the daemon that runs now. A connection made since the stop started
/// reaches a daemon that started since, such as the old one another program restarted at once:
/// it is judged now, since no later connection comes.
pub fn ended(
    state: &AppState,
    desktop: &mut DesktopState,
    restarted: Result<(), RestartFailure>,
) -> bool {
    let known = local::this(state);
    let service = &mut desktop.local.service;
    let Some(mut progress) = service.take_running() else {
        return false;
    };
    match restarted {
        Ok(()) if known.is_connected() && progress.connected_since_the_stop(known.connections) => {
            // A daemon of this app's build would have ended the restart as it connected.
            service.restart = known
                .version_gap
                .as_ref()
                .and_then(|gap| after_restart(progress, gap));
            close_empty_dialog(state, desktop);
            false
        }
        Ok(()) => {
            progress.step = RestartStep::Reconnect;
            service.restart = Some(ServiceRestart::Reconnecting(progress));
            true
        }
        Err(failure) => {
            if let RestartFailure::HoldsJobs(holders) = &failure {
                service.job_holders.clone_from(holders);
            }
            service.restart = Some(ServiceRestart::Failed(FailedRestart::new(
                progress.plan,
                failure,
            )));
            false
        }
    }
}

/// "Back" on a failure: the card that offers the restart again, if the daemon still needs one.
pub fn back(state: &AppState, desktop: &mut DesktopState) {
    desktop
        .local
        .service
        .restart
        .take_if(|restart| matches!(restart, ServiceRestart::Failed(_)));
    close_empty_dialog(state, desktop);
}

/// Opens this computer's update screens.
pub fn open(state: &mut AppState, desktop: &mut DesktopState) {
    state.ui.popover = None;
    desktop.open_dialog(state, DesktopDialog::ServiceUpdate);
}

/// Closes the update's dialogs once they have nothing left to show: the daemon runs this app's
/// build, and no restart waits, runs or failed.
fn close_empty_dialog(state: &AppState, desktop: &mut DesktopState) {
    if desktop.local.service.restart.is_none() && local::this(state).version_gap.is_none() {
        close_dialog(desktop);
    }
}

fn close_dialog(desktop: &mut DesktopState) {
    desktop.dialog.take_if(|dialog| {
        matches!(
            dialog,
            DesktopDialog::ServiceUpdate | DesktopDialog::ConfirmRestart
        )
    });
}

/// The confirmation before a restart, for this computer as the screens call it, `name`.
pub fn confirmation(state: &AppState, service: &Service, name: &str) -> Confirmation {
    let known = local::this(state);
    let running = update_offer::running_agents(state, MachineId::THIS);
    let agents = busy_agents(state, service);
    let unseen = service.agents_unseen(known);
    let effect = if unseen {
        let why = match known.version_gap.as_ref().map(|gap| gap.kind) {
            Some(GapKind::OlderProtocol) => "while its daemon refuses the app",
            Some(GapKind::OtherBuild | GapKind::NewerRelease | GapKind::NewerProtocol) | None => {
                "while the app is not connected to it"
            }
        };
        format!(
            "The app cannot list {name}'s agents {why}. The restart interrupts any agent that works, which resumes its conversation after it, and loses every scheduled job."
        )
    } else {
        match (running.is_empty(), agents.len() > running.len()) {
            (false, true) => "It interrupts the busy agents, which resume their conversations after it, and loses the scheduled jobs the idle ones may hold.".to_owned(),
            (true, true) => "These agents may hold scheduled jobs, which it loses.".to_owned(),
            (_, false) => update_view::INTERRUPTS.to_owned(),
        }
    };
    Confirmation {
        text: format!(
            "The update restarts the background service with this app's version, {}. {effect}",
            state.app_build.version
        ),
        list_note: (unseen && !agents.is_empty())
            .then_some("These agents were busy when the app last saw them:"),
        agents,
        // The wait ends once no agent runs something: a scheduled job may never end.
        offers_wait: !unseen && !running.is_empty(),
    }
}
