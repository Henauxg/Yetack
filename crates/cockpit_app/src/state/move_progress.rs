//! How far a fork or a move is: the steps its page lists, and, while the page is hidden, the
//! line on the agent's row and the bar above its composer.
//!
//! On the agent's own machine, the daemon runs the steps and says where it is ([`MoveProgress`]).
//! Across machines, the app runs them ([`super::transfer`]) and knows where it is.

use std::cmp::Ordering;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cockpit_protocol::{
    AgentId, ByteCount, HarnessKind, MemoryCopy, MoveProgress, MoveStep, ProfileId, TransferAction,
};

use super::actions;
use super::app_state::AppState;
use super::drafts::Drafts;
use super::machines::MachineName;
use super::pages::PageKey;
use super::product::Product;
use super::relocate::{self, FormId};
use super::requests::Outgoing;
use super::transfer::{self, TransferRun};
use super::ui_state::RelocateAction;
use crate::format;
use crate::machine::MachineId;

/// Most steps end before their time shows.
const TIME_SHOWS_AFTER: Duration = Duration::from_secs(2);

/// Where a fork or a move goes, as its page chose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    /// The page that sent it.
    pub form: FormId,
    pub agent: AgentId,
    pub action: RelocateAction,
    pub machine: MachineId,
    pub profile: ProfileId,
    pub folder: PathBuf,
    pub memory: MemoryCopy,
}

/// A fork or a move on the agent's own machine, from its request to its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalRun {
    pub to: Destination,
    /// The daemon's latest word on it: `None` until its first step starts.
    pub progress: Option<MoveProgress>,
    /// When the app heard that the latest step started, or that the copy's files are there.
    pub(super) step_since: Option<Instant>,
}

/// A fork or a move that failed once a step had started. Its page shows the step that failed
/// until it closes. One that failed out of sight also shows in the bar above the agent's
/// composer, until dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedRun {
    pub to: Destination,
    steps: Vec<StepKind>,
    /// The index of the step that failed.
    failed: usize,
    /// How far the copy was.
    bytes: Option<ByteCount>,
    reason: String,
    unsure: bool,
    /// The page was hidden when it failed.
    pub out_of_sight: bool,
}

impl FailedRun {
    pub(super) fn new(
        to: Destination,
        steps: Vec<StepKind>,
        failed: usize,
        failure: &transfer::Failed,
        out_of_sight: bool,
    ) -> Self {
        Self {
            to,
            steps,
            failed,
            bytes: None,
            reason: failure.message.clone(),
            unsure: failure.unanswered,
            out_of_sight,
        }
    }
}

/// The conversation on screen that went on in another agent, which the app then selected: a fork
/// opens from its page, and a move to another machine takes the place of the agent it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WentOn {
    pub from: AgentId,
    pub to: AgentId,
}

/// A step, as the app names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Stop,
    /// The copy on the agent's own machine.
    Copy,
    /// The chunks sent to another machine.
    Send,
    Start,
    SetAside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Done,
    Current,
    Next,
    Failed,
}

/// A row of the page's "Progress".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepLine {
    pub state: StepState,
    pub text: String,
    /// "18.0 of 48.0 MB", while the step is under way and the bytes are known.
    pub amount: Option<String>,
    /// From 0 to 100, with `amount`.
    pub percent: Option<u8>,
    /// When the step under way started.
    pub since: Option<Instant>,
    /// Why it failed, on the step that failed.
    pub error: Option<String>,
}

impl StepLine {
    /// "45 s", for a step that goes on without an amount: a program can take minutes to start.
    pub fn waited(&self, now: Instant) -> Option<String> {
        let waited = now.saturating_duration_since(self.since?);
        (self.amount.is_none() && waited >= TIME_SHOWS_AFTER).then(|| format::duration(waited))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Running {
        /// Give up still stops it.
        can_give_up: bool,
    },
    /// Given up: both sides end, and the agent goes back to work where it was.
    GivingUp,
    Failed {
        reason: String,
        /// The daemon got the request and never answered: it may have done it.
        unsure: bool,
    },
}

/// A fork or a move, as the app shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub to: Destination,
    /// Empty before the first step starts.
    steps: Vec<StepKind>,
    /// The index of the step under way, or of the one that failed.
    current: usize,
    /// When the step under way started.
    since: Option<Instant>,
    bytes: Option<ByteCount>,
    pub phase: Phase,
}

impl Run {
    /// The rows of the page's "Progress".
    pub fn lines(&self, state: &AppState) -> Vec<StepLine> {
        let names = Names::of(state, &self.to);
        let lines = self.steps.iter().enumerate().map(|(index, kind)| {
            let step_state = match (index.cmp(&self.current), &self.phase) {
                (Ordering::Less, _) => StepState::Done,
                (Ordering::Equal, Phase::Failed { .. }) => StepState::Failed,
                (Ordering::Equal, _) => StepState::Current,
                (Ordering::Greater, _) => StepState::Next,
            };
            let is_current = step_state == StepState::Current;
            let opens = index == self.current && self.opens_copy(&names);
            let bytes = self.bytes.filter(|_| is_current && !opens);
            StepLine {
                state: step_state,
                text: if opens {
                    format!("Opening the copy in {}", names.program)
                } else {
                    names.step(*kind, step_state == StepState::Done)
                },
                amount: bytes.map(|bytes| format::bytes_of(bytes.done, bytes.total)),
                percent: bytes.map(percent),
                since: self.since.filter(|_| is_current),
                error: match &self.phase {
                    Phase::Failed { reason, .. } if step_state == StepState::Failed => {
                        Some(format::sentence(reason))
                    }
                    _ => None,
                },
            }
        });
        lines.collect()
    }

    /// The files are copied, and Codex starts to read them.
    fn opens_copy(&self, names: &Names) -> bool {
        names.is_codex
            && self.steps.get(self.current) == Some(&StepKind::Copy)
            && self.bytes.is_some_and(is_whole)
    }

    /// "2 of 4", for the agent's row: a narrow sidebar keeps room for the title. "Forking" before
    /// the first step. `None` once it failed: the bar says so.
    pub fn row_text(&self) -> Option<String> {
        match self.phase {
            Phase::Running { .. } if !self.has_step() => {
                Some(doing_word(self.to.action).to_owned())
            }
            Phase::Running { .. } => Some(format!(
                "{} of {}",
                self.current.saturating_add(1),
                self.steps.len()
            )),
            Phase::GivingUp => Some("Giving up".to_owned()),
            Phase::Failed { .. } => None,
        }
    }

    /// "Moving · 2 of 4", for a row whose words have a line of their own.
    pub fn row_words(&self) -> Option<String> {
        let text = self.row_text()?;
        Some(match self.phase {
            Phase::Running { .. } if self.has_step() => {
                format!("{} \u{b7} {text}", doing_word(self.to.action))
            }
            Phase::Running { .. } | Phase::GivingUp | Phase::Failed { .. } => text,
        })
    }

    /// "Moving to devbox, …/shop: sending the conversation, 18.0 of 48.0 MB", for the bar above
    /// the agent's composer.
    pub fn bar_text(&self, state: &AppState) -> String {
        let names = Names::of(state, &self.to);
        let place = names.place();
        match &self.phase {
            Phase::Running { .. } => {
                let doing = doing_word(self.to.action);
                let Some(step) = self.steps.get(self.current) else {
                    return format!("{doing} to {place}");
                };
                if self.opens_copy(&names) {
                    return format!("{doing} to {place}: opening the copy in {}", names.program);
                }
                let step = names.bar_step(*step);
                match self.bytes {
                    Some(bytes) => format!(
                        "{doing} to {place}: {step}, {}",
                        format::bytes_of(bytes.done, bytes.total)
                    ),
                    None => format!("{doing} to {place}: {step}"),
                }
            }
            Phase::GivingUp => format!("Giving up the {} to {place}", noun(self.to.action)),
            // The bar names what failed beside it.
            Phase::Failed { reason, .. } => format::sentence(reason),
        }
    }

    pub fn has_step(&self) -> bool {
        !self.steps.is_empty()
    }

    pub fn can_give_up(&self) -> bool {
        matches!(self.phase, Phase::Running { can_give_up: true })
    }

    /// "Not moved", for the bar of one that failed.
    pub fn failed_words(&self) -> Option<&'static str> {
        let Phase::Failed { unsure, .. } = &self.phase else {
            return None;
        };
        Some(match (self.to.action, unsure) {
            (RelocateAction::Fork, false) => "Not forked",
            (RelocateAction::Move, false) => "Not moved",
            (RelocateAction::Fork, true) => "May have forked",
            (RelocateAction::Move, true) => "May have moved",
        })
    }
}

/// The names a run's words take: of its machines and its folder.
struct Names {
    from: MachineName,
    to: MachineName,
    other_machine: bool,
    folder: String,
    /// "Claude Code", which starts there.
    program: &'static str,
    /// Codex opens a copy itself, and archives a conversation that moved. Yetack sets one of
    /// Claude Code aside.
    is_codex: bool,
}

impl Names {
    fn of(state: &AppState, to: &Destination) -> Self {
        let from = MachineId::of(to.agent);
        Self {
            from: MachineName::of(state, from),
            to: MachineName::of(state, to.machine),
            other_machine: from != to.machine,
            folder: relocate::short_folder(&to.folder),
            program: Product::of_agent(state, to.agent).name(),
            is_codex: state
                .agents
                .get(&to.agent)
                .is_some_and(|entry| entry.summary.harness == HarnessKind::Codex),
        }
    }

    /// "devbox, …/shop", or "…/shop" on the agent's own machine.
    fn place(&self) -> String {
        if self.other_machine {
            format!("{}, {}", machine_words(&self.to), self.folder)
        } else {
            self.folder.clone()
        }
    }

    fn step(&self, kind: StepKind, done: bool) -> String {
        let to = machine_words(&self.to);
        let from = machine_words(&self.from);
        match (kind, done) {
            (StepKind::Stop, false) => "Stopping the agent".to_owned(),
            (StepKind::Stop, true) => "Stopped the agent".to_owned(),
            (StepKind::Copy, false) => "Copying the conversation".to_owned(),
            (StepKind::Copy, true) => "Copied the conversation".to_owned(),
            (StepKind::Send, false) => format!("Sending the conversation to {to}"),
            (StepKind::Send, true) => format!("Sent the conversation to {to}"),
            (StepKind::Start, false) if self.other_machine => {
                format!("Starting {} on {to}", self.program)
            }
            (StepKind::Start, true) if self.other_machine => {
                format!("Started {} on {to}", self.program)
            }
            (StepKind::Start, false) => format!("Starting {} in {}", self.program, self.folder),
            (StepKind::Start, true) => format!("Started {} in {}", self.program, self.folder),
            (StepKind::SetAside, done) if self.other_machine => {
                format!("{} on {from}", self.put_away(done))
            }
            (StepKind::SetAside, done) => self.put_away(done).to_owned(),
        }
    }

    /// What becomes of the original once the conversation moved.
    fn put_away(&self, done: bool) -> &'static str {
        match (self.is_codex, done) {
            (false, false) => "Setting the old copy aside",
            (false, true) => "Set the old copy aside",
            (true, false) => "Archiving the old copy",
            (true, true) => "Archived the old copy",
        }
    }

    /// A step in the bar's sentence, which names the place already.
    fn bar_step(&self, kind: StepKind) -> String {
        match kind {
            StepKind::Stop => "stopping the agent".to_owned(),
            StepKind::Copy => "copying the conversation".to_owned(),
            StepKind::Send => "sending the conversation".to_owned(),
            StepKind::Start => format!("starting {}", self.program),
            StepKind::SetAside if self.is_codex => "archiving the old copy".to_owned(),
            StepKind::SetAside => "setting the old copy aside".to_owned(),
        }
    }
}

/// A machine's name inside a sentence.
fn machine_words(name: &MachineName) -> String {
    if name.local {
        "this computer".to_owned()
    } else {
        name.name.clone()
    }
}

pub fn doing_word(action: RelocateAction) -> &'static str {
    match action {
        RelocateAction::Fork => "Forking",
        RelocateAction::Move => "Moving",
    }
}

pub fn noun(action: RelocateAction) -> &'static str {
    match action {
        RelocateAction::Fork => "fork",
        RelocateAction::Move => "move",
    }
}

fn is_whole(bytes: ByteCount) -> bool {
    bytes.done >= bytes.total
}

fn percent(bytes: ByteCount) -> u8 {
    if bytes.total == 0 {
        return 100;
    }
    let part = u128::from(bytes.done.min(bytes.total)) * 100 / u128::from(bytes.total);
    u8::try_from(part).unwrap_or(100)
}

impl From<MoveStep> for StepKind {
    fn from(step: MoveStep) -> Self {
        match step {
            MoveStep::Stop => Self::Stop,
            MoveStep::Copy => Self::Copy,
            MoveStep::Start => Self::Start,
            MoveStep::SetAside => Self::SetAside,
        }
    }
}

/// The daemon's progress of a fork or a move of this app.
pub fn arrived(state: &mut AppState, progress: MoveProgress) {
    let action = match progress.action {
        TransferAction::Fork => RelocateAction::Fork,
        TransferAction::Move => RelocateAction::Move,
    };
    let found = state
        .local_moves
        .iter_mut()
        .find(|run| run.to.agent == progress.agent && run.to.action == action);
    if let Some(run) = found {
        let part = |progress: &MoveProgress| (progress.step, progress.bytes.is_some_and(is_whole));
        if run.progress.as_ref().map(part) != Some(part(&progress)) {
            run.step_since = Some(Instant::now());
        }
        run.progress = Some(progress);
        return;
    }
    // The answer does not wait in the progress's queue: it can come before the step that failed.
    let failed = state.failed_moves.iter_mut().find(|run| {
        run.to.agent == progress.agent
            && run.to.action == action
            && run.to.machine == MachineId::of(progress.agent)
    });
    if let Some(run) = failed {
        run.caught_up(&progress);
    }
}

impl LocalRun {
    /// The run before its first step too, for the agent's row and bar.
    fn under_way(&self) -> Run {
        self.run().unwrap_or_else(|| Run {
            to: self.to.clone(),
            steps: Vec::new(),
            current: 0,
            since: None,
            bytes: None,
            phase: Phase::Running { can_give_up: false },
        })
    }

    /// The run once a step started.
    fn run(&self) -> Option<Run> {
        let progress = self.progress.as_ref()?;
        let steps: Vec<StepKind> = progress.steps.iter().copied().map(StepKind::from).collect();
        let current = progress
            .steps
            .iter()
            .position(|step| *step == progress.step)
            .unwrap_or_default();
        Some(Run {
            to: self.to.clone(),
            steps,
            current,
            since: self.step_since,
            bytes: progress.bytes.filter(|_| progress.step == MoveStep::Copy),
            phase: Phase::Running { can_give_up: false },
        })
    }

    /// The run as it failed, once a step had started.
    pub(super) fn failed(
        &self,
        failure: &transfer::Failed,
        out_of_sight: bool,
    ) -> Option<FailedRun> {
        let run = self.run()?;
        Some(FailedRun {
            bytes: run.bytes,
            ..FailedRun::new(run.to, run.steps, run.current, failure, out_of_sight)
        })
    }
}

impl FailedRun {
    /// A progress that came after the answer: the step it names, when a later one, is the one
    /// that failed, and its bytes are the last ones.
    fn caught_up(&mut self, progress: &MoveProgress) {
        let at = progress
            .steps
            .iter()
            .position(|step| *step == progress.step);
        if let Some(at) = at.filter(|at| *at >= self.failed) {
            self.steps = progress.steps.iter().copied().map(StepKind::from).collect();
            self.failed = at;
            self.bytes = progress.bytes.or(self.bytes);
        }
    }

    fn run(&self) -> Run {
        Run {
            to: self.to.clone(),
            steps: self.steps.clone(),
            current: self.failed,
            since: None,
            bytes: self.bytes,
            phase: Phase::Failed {
                reason: self.reason.clone(),
                unsure: self.unsure,
            },
        }
    }
}

/// The step of a transfer that shows as under way, among [`transfer_steps`].
pub(super) fn shown_step(run: &TransferRun) -> StepKind {
    let is_fork = run.action == RelocateAction::Fork;
    match run.at() {
        // A fork's export ends as its program starts there.
        StepKind::SetAside if is_fork => StepKind::Start,
        // A stopped agent's export stops nothing.
        StepKind::Stop if is_fork || !run.stops => StepKind::Send,
        other => other,
    }
}

/// The steps of a transfer, and the index of the one it is at.
pub(super) fn transfer_steps(run: &TransferRun) -> (Vec<StepKind>, usize) {
    let mut steps = Vec::new();
    if run.action == RelocateAction::Move && run.stops {
        steps.push(StepKind::Stop);
    }
    steps.extend([StepKind::Send, StepKind::Start]);
    if run.action == RelocateAction::Move {
        steps.push(StepKind::SetAside);
    }
    let at = shown_step(run);
    let current = steps
        .iter()
        .position(|kind| *kind == at)
        .unwrap_or_default();
    (steps, current)
}

fn transfer_run(run: &TransferRun) -> Run {
    let (steps, current) = transfer_steps(run);
    let bytes = run
        .total()
        .filter(|_| steps.get(current) == Some(&StepKind::Send))
        .map(|total| ByteCount {
            done: run.sent,
            total,
        });
    let phase = if run.is_given_up() {
        Phase::GivingUp
    } else {
        Phase::Running {
            can_give_up: run.can_cancel(),
        }
    };
    Run {
        to: run.destination(),
        steps,
        current,
        since: Some(run.step_since()),
        bytes,
        phase,
    }
}

/// The run of the page `form`, under way or failed. `None` before the daemon names its first
/// step, and for a page that sent nothing.
pub fn of_form(state: &AppState, form: FormId) -> Option<Run> {
    if let Some(run) = state.transfer.as_ref().filter(|run| run.form == form) {
        return Some(transfer_run(run));
    }
    if let Some(run) = state.local_moves.iter().find(|run| run.to.form == form) {
        return run.run();
    }
    state
        .failed_moves
        .iter()
        .find(|run| run.to.form == form)
        .map(FailedRun::run)
}

/// Whether `form`'s tab is open among the tabs of the agent the main window shows, or in a pop-out
/// window.
pub(super) fn shows(state: &AppState, form: FormId) -> bool {
    let pages = &state.ui.pages;
    pages.relocates().any(|open| {
        open.id == form && pages.is_visible(&PageKey::Relocate(open.agent), state.ui.selected)
    })
}

/// The agent's fork or move while its page is hidden: under way, or failed out of sight.
pub fn out_of_sight(state: &AppState, agent: AgentId) -> Option<Run> {
    let transfer = state
        .transfer
        .as_ref()
        .filter(|run| run.agent == agent)
        .map(transfer_run);
    let local = || {
        state
            .local_moves
            .iter()
            .find(|run| run.to.agent == agent)
            .map(LocalRun::under_way)
    };
    let failed = || {
        state
            .failed_moves
            .iter()
            .find(|run| run.to.agent == agent && run.out_of_sight)
            .map(FailedRun::run)
    };
    let run = transfer.or_else(local).or_else(failed)?;
    (!shows(state, run.to.form)).then_some(run)
}

/// Whether a move of the agent by this app goes on, its page shown or not.
pub fn moving(state: &AppState, agent: AgentId) -> bool {
    let moves = |action| action == RelocateAction::Move;
    let transfer = state
        .transfer
        .as_ref()
        .is_some_and(|run| run.agent == agent && moves(run.action));
    transfer
        || state
            .local_moves
            .iter()
            .any(|run| run.to.agent == agent && moves(run.to.action))
}

/// Opens the page of the agent's fork or move again, as a click on its bar or its row does.
pub fn reopen(state: &mut AppState, drafts: &mut Drafts, agent: AgentId) {
    if let Some(run) = out_of_sight(state, agent) {
        relocate::reopen(state, drafts, &run.to);
    }
}

/// Gives up the agent's transfer from its bar.
pub fn give_up(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    if state
        .transfer
        .as_ref()
        .is_some_and(|run| run.agent == agent)
    {
        transfer::cancel(state);
        return transfer::needed_requests(state);
    }
    Vec::new()
}

/// The bar of a failure goes, and the page that shows it closes.
pub fn dismiss(state: &mut AppState, agent: AgentId) {
    let forms: Vec<FormId> = state
        .failed_moves
        .iter()
        .filter(|run| run.to.agent == agent)
        .map(|run| run.to.form)
        .collect();
    state.failed_moves.retain(|run| run.to.agent != agent);
    for form in forms {
        relocate::close(state, form);
    }
}

/// Shows `to`, where the conversation of `from` goes on, in its place.
pub(super) fn go_on(state: &mut AppState, from: AgentId, to: AgentId) {
    state.went_on = Some(WentOn { from, to });
    actions::select_agent(state, to);
}

/// Keeps the failure until it is dismissed, and the newest only for each agent.
pub(super) fn keep_failure(state: &mut AppState, failed: FailedRun) {
    state
        .failed_moves
        .retain(|run| run.to.agent != failed.to.agent);
    state.failed_moves.push(failed);
}

/// "Moved to devbox, …/shop", once a fork or a move ended out of sight.
pub(super) fn done_words(state: &AppState, to: &Destination) -> String {
    let done = match to.action {
        RelocateAction::Fork => "Forked",
        RelocateAction::Move => "Moved",
    };
    format!("{done} to {}", Names::of(state, to).place())
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{
        AgentStatus, Base64, Catchup, Conversation, Mark, Method, PlanUsage, Request, ResponseBody,
        SessionId, Settings, Snapshot, TransferAction, TransferFile, TransferId, TransferPart,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::app_state::MachineState;
    use crate::state::find::FindPane;
    use crate::state::fixtures::{state_with, summary, the_machine_mut};
    use crate::state::folder_field::FieldOwner;
    use crate::state::pages::{self, PageKey};
    use crate::state::shortcuts::{self, KeyPress, KeyTarget};
    use crate::state::transfer::{self, RunId};
    use crate::state::{AgentEntry, ConnectionState, NoteKind, Purpose, actions, apply, relocate};

    const SERVER: MachineId = MachineId::new(1);

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    /// An idle agent in `/work/shop`, and a server.
    fn state() -> AppState {
        let mut first = summary(1, AgentStatus::Idle);
        first.folder = PathBuf::from("/work/shop");
        first.session = Some(SessionId::new("session-1".to_owned()));
        let mut state = state_with(vec![first]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        let mut server = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        server.connection = ConnectionState::Connected;
        state.machines.insert(SERVER, server);
        state
    }

    fn field() -> FieldOwner {
        FieldOwner::Relocate(agent())
    }

    /// Sends the move to `/work/shop_fix` from its page, and returns its request.
    fn move_here(state: &mut AppState, action: RelocateAction) -> Vec<Outgoing> {
        let mut drafts = Drafts::default();
        relocate::open(state, &mut drafts, agent(), action);
        drafts.folder_mut(field()).text = "/work/shop_fix".to_owned();
        relocate::folder_changed(state, &drafts, agent());
        relocate::submit(state, &drafts, agent())
    }

    /// Sends the move to `/srv/shop` on the server from its page, and returns its first request.
    fn move_there(state: &mut AppState) -> Vec<Outgoing> {
        let mut drafts = Drafts::default();
        relocate::open(state, &mut drafts, agent(), RelocateAction::Move);
        relocate::pick_machine(state, &mut drafts, SERVER, agent());
        // The server lists no profiles here: its default one takes the conversation.
        if let Some(form) = state.ui.pages.relocate_mut(agent()) {
            form.profile = Some(ProfileId::DEFAULT);
        }
        drafts.folder_mut(field()).text = "/srv/shop".to_owned();
        relocate::folder_changed(state, &drafts, agent());
        let sent = relocate::submit(state, &drafts, agent());
        assert_eq!(sent.len(), 1);
        sent
    }

    fn progress(step: MoveStep, bytes: Option<ByteCount>) -> MoveProgress {
        MoveProgress {
            agent: agent(),
            action: TransferAction::Move,
            steps: vec![
                MoveStep::Stop,
                MoveStep::Copy,
                MoveStep::Start,
                MoveStep::SetAside,
            ],
            step,
            bytes,
        }
    }

    fn form(state: &AppState) -> FormId {
        state
            .ui
            .pages
            .relocate(agent())
            .expect("the page is open")
            .id
    }

    fn page_open(state: &AppState) -> bool {
        state.ui.pages.relocate(agent()).is_some()
    }

    fn answer(state: &mut AppState, sent: &[Outgoing], result: Result<ResponseBody, &str>) {
        answer_with(state, sent, result.map_err(transfer::Failed::refused));
    }

    fn answer_with(
        state: &mut AppState,
        sent: &[Outgoing],
        result: Result<ResponseBody, transfer::Failed>,
    ) {
        let [
            Outgoing {
                purpose: Purpose::Relocate { form, action },
                ..
            },
        ] = sent
        else {
            panic!("not a fork or a move: {sent:?}");
        };
        relocate::answered(state, *form, *action, result);
    }

    fn states(lines: &[StepLine]) -> Vec<StepState> {
        lines.iter().map(|line| line.state).collect()
    }

    fn notes(state: &AppState, kind: NoteKind) -> Vec<String> {
        let notes = state.ui.errors.iter().filter(|note| note.kind == kind);
        notes.map(|note| note.text.clone()).collect()
    }

    #[test]
    fn the_page_lists_the_steps_the_daemon_reports() {
        let mut state = state();
        move_here(&mut state, RelocateAction::Move);
        assert_eq!(of_form(&state, form(&state)), None, "no step yet");

        let bytes = ByteCount {
            done: 18 * 1024 * 1024,
            total: 48 * 1024 * 1024,
        };
        arrived(&mut state, progress(MoveStep::Copy, Some(bytes)));
        let run = of_form(&state, form(&state)).unwrap();
        let lines = run.lines(&state);

        assert_eq!(
            states(&lines),
            [
                StepState::Done,
                StepState::Current,
                StepState::Next,
                StepState::Next
            ]
        );
        let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Stopped the agent",
                "Copying the conversation",
                "Starting Claude Code in …/shop_fix",
                "Setting the old copy aside",
            ]
        );
        assert_eq!(lines[1].amount.as_deref(), Some("18.0 of 48.0 MB"));
        assert_eq!(lines[1].percent, Some(37));
        assert_eq!(run.row_text().as_deref(), Some("2 of 4"));
        assert_eq!(run.row_words().as_deref(), Some("Moving \u{b7} 2 of 4"));
        assert!(!run.can_give_up(), "a move on one machine goes on");
    }

    #[test]
    fn the_steps_name_the_agents_program() {
        let mut state = state();
        move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Start, None));
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.harness = HarnessKind::Codex;
        }

        let run = of_form(&state, form(&state)).unwrap();

        assert_eq!(run.lines(&state)[2].text, "Starting Codex in …/shop_fix");
        assert_eq!(run.lines(&state)[3].text, "Archiving the old copy");
        assert_eq!(run.bar_text(&state), "Moving to …/shop_fix: starting Codex");

        arrived(&mut state, progress(MoveStep::SetAside, None));

        let run = of_form(&state, form(&state)).unwrap();
        assert_eq!(
            run.bar_text(&state),
            "Moving to …/shop_fix: archiving the old copy"
        );
    }

    #[test]
    fn a_progress_of_another_agent_or_action_changes_nothing() {
        let mut state = state();
        move_here(&mut state, RelocateAction::Fork);

        arrived(&mut state, progress(MoveStep::Copy, None));

        assert_eq!(of_form(&state, form(&state)), None);
    }

    #[test]
    fn hide_keeps_the_move_going_and_the_row_and_bar_follow_it() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Stop, None));
        assert_eq!(out_of_sight(&state, agent()), None, "the page shows it");

        relocate::hide(&mut state, agent());
        arrived(&mut state, progress(MoveStep::Start, None));

        assert!(!page_open(&state));
        let run = out_of_sight(&state, agent()).unwrap();
        assert_eq!(run.row_text().as_deref(), Some("3 of 4"));
        assert_eq!(
            run.bar_text(&state),
            "Moving to …/shop_fix: starting Claude Code"
        );

        answer(&mut state, &sent, Ok(ResponseBody::Done));

        assert_eq!(
            out_of_sight(&state, agent()),
            None,
            "the row and the bar leave"
        );
        assert_eq!(notes(&state, NoteKind::Info), ["Moved to …/shop_fix"]);
        assert!(notes(&state, NoteKind::Error).is_empty());
    }

    #[test]
    fn a_move_that_ends_in_its_page_says_nothing_more() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::SetAside, None));

        answer(&mut state, &sent, Ok(ResponseBody::Done));

        assert!(!page_open(&state));
        assert!(state.ui.errors.is_empty());
    }

    /// A pop-out window shows its pages whatever agent the main window shows.
    #[test]
    fn a_move_in_a_window_shows_there() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        pages::move_to_window(&mut state, PageKey::Relocate(agent()), None, None);
        state.ui.selected = None;
        arrived(&mut state, progress(MoveStep::Copy, None));

        assert_eq!(out_of_sight(&state, agent()), None);
        answer(&mut state, &sent, Ok(ResponseBody::Done));
        assert!(state.ui.errors.is_empty(), "the page showed the move end");
    }

    #[test]
    fn a_click_on_the_bar_shows_the_page_again() {
        let mut state = state();
        let mut drafts = Drafts::default();
        move_here(&mut state, RelocateAction::Move);
        let id = form(&state);
        arrived(&mut state, progress(MoveStep::Copy, None));
        relocate::hide(&mut state, agent());

        reopen(&mut state, &mut drafts, agent());

        assert_eq!(form(&state), id);
        assert!(of_form(&state, id).is_some());
        assert_eq!(drafts.folder(field()), "/work/shop_fix");
    }

    #[test]
    fn the_step_under_way_says_how_long_it_goes_on() {
        let mut state = state();
        move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Copy, None));
        arrived(&mut state, progress(MoveStep::Start, None));
        let started = Instant::now().checked_sub(Duration::from_secs(75)).unwrap();
        state.local_moves[0].step_since = Some(started);

        // The daemon can name a step twice.
        arrived(&mut state, progress(MoveStep::Start, None));
        let lines = of_form(&state, form(&state)).unwrap().lines(&state);
        arrived(&mut state, progress(MoveStep::SetAside, None));
        let next = of_form(&state, form(&state)).unwrap().lines(&state);

        let waited = |lines: &[StepLine], now| {
            let waited = lines.iter().map(|line| line.waited(now));
            waited.collect::<Vec<_>>()
        };
        let now = started + Duration::from_secs(75);
        assert_eq!(
            waited(&lines, now),
            [None, None, Some("1 min 15 s".to_owned()), None]
        );
        assert_eq!(
            waited(&next, now),
            [None, None, None, None],
            "it just began"
        );
    }

    /// A progress can come twice.
    #[test]
    fn the_time_starts_again_once_the_files_are_copied() {
        let mut state = state();
        move_here(&mut state, RelocateAction::Move);
        let bytes = |done| Some(ByteCount { done, total: 100 });
        arrived(&mut state, progress(MoveStep::Copy, bytes(60)));
        let copying = Instant::now().checked_sub(Duration::from_secs(75)).unwrap();
        state.local_moves[0].step_since = Some(copying);

        arrived(&mut state, progress(MoveStep::Copy, bytes(80)));
        let still_copying = state.local_moves[0].step_since;
        arrived(&mut state, progress(MoveStep::Copy, bytes(100)));
        let copied = state.local_moves[0].step_since;
        arrived(&mut state, progress(MoveStep::Copy, bytes(100)));

        assert_eq!(still_copying, Some(copying));
        assert!(copied > Some(copying));
        assert_eq!(state.local_moves[0].step_since, copied);
    }

    #[test]
    fn a_step_of_a_transfer_says_how_long_it_goes_on() {
        let mut state = state();
        let before = Instant::now();
        move_there(&mut state);

        let lines = of_form(&state, form(&state)).unwrap().lines(&state);

        let since: Vec<bool> = lines.iter().map(|line| line.since.is_some()).collect();
        assert_eq!(since, [true, false, false, false]);
        assert!(lines[0].since >= Some(before));
    }

    /// Codex can take minutes to start, once the files are there.
    #[test]
    fn a_copy_whose_files_are_there_says_that_codex_opens_it() {
        let mut state = state();
        move_here(&mut state, RelocateAction::Move);
        let bytes = |done| Some(ByteCount { done, total: 100 });
        let mut text = |harness, done| {
            state.agents.get_mut(&agent()).unwrap().summary.harness = harness;
            arrived(&mut state, progress(MoveStep::Copy, bytes(done)));
            let line = of_form(&state, form(&state))
                .unwrap()
                .lines(&state)
                .remove(1);
            (line.text, line.amount)
        };

        let copied = Some("100 of 100 B".to_owned());
        let copies = "Copying the conversation".to_owned();
        assert_eq!(
            text(HarnessKind::Codex, 60),
            (copies.clone(), Some("60 of 100 B".to_owned()))
        );
        assert_eq!(
            text(HarnessKind::Codex, 100),
            ("Opening the copy in Codex".to_owned(), None)
        );
        assert_eq!(text(HarnessKind::ClaudeCode, 100), (copies, copied));
    }

    #[test]
    fn a_copy_that_codex_cannot_open_fails_under_that_name() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        state.agents.get_mut(&agent()).unwrap().summary.harness = HarnessKind::Codex;
        let whole = ByteCount {
            done: 100,
            total: 100,
        };
        arrived(&mut state, progress(MoveStep::Copy, Some(whole)));
        let id = form(&state);
        let bar = of_form(&state, id).unwrap().bar_text(&state);

        answer(&mut state, &sent, Err("codex did not start in time"));

        assert_eq!(bar, "Moving to …/shop_fix: opening the copy in Codex");
        let line = of_form(&state, id).unwrap().lines(&state).remove(1);
        assert_eq!(line.state, StepState::Failed);
        assert_eq!(line.text, "Opening the copy in Codex");
        assert_eq!(line.amount, None);
        assert_eq!(line.error.as_deref(), Some("Codex did not start in time."));
    }

    #[test]
    fn a_failure_in_the_page_shows_on_its_step() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Start, None));

        answer(&mut state, &sent, Err("claude ended as it started there"));

        let run = of_form(&state, form(&state)).unwrap();
        let lines = run.lines(&state);
        assert_eq!(
            states(&lines),
            [
                StepState::Done,
                StepState::Done,
                StepState::Failed,
                StepState::Next
            ]
        );
        assert_eq!(
            lines[2].error.as_deref(),
            Some("Claude ended as it started there.")
        );
        assert!(state.ui.errors.is_empty(), "the page says it");
        assert_eq!(out_of_sight(&state, agent()), None, "no bar: it was seen");

        relocate::dismiss_failure(&mut state, agent());
        assert!(!page_open(&state));
        assert!(state.failed_moves.is_empty());
    }

    /// The answer overtook the progress of the step that failed.
    #[test]
    fn a_progress_after_the_failure_names_the_step_that_failed() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Copy, None));

        answer(&mut state, &sent, Err("claude ended as it started there"));
        arrived(&mut state, progress(MoveStep::Start, None));
        arrived(&mut state, progress(MoveStep::Copy, None));

        let lines = of_form(&state, form(&state)).unwrap().lines(&state);
        assert_eq!(
            states(&lines),
            [
                StepState::Done,
                StepState::Done,
                StepState::Failed,
                StepState::Next
            ]
        );
    }

    /// The answer overtook the last bytes of the copy.
    #[test]
    fn the_last_bytes_after_the_failure_say_that_codex_opened_the_copy() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        state.agents.get_mut(&agent()).unwrap().summary.harness = HarnessKind::Codex;
        arrived(&mut state, progress(MoveStep::Copy, None));

        answer(&mut state, &sent, Err("codex exited before it answered"));
        let whole = ByteCount {
            done: 100,
            total: 100,
        };
        arrived(&mut state, progress(MoveStep::Copy, Some(whole)));

        let line = of_form(&state, form(&state))
            .unwrap()
            .lines(&state)
            .remove(1);
        assert_eq!(line.state, StepState::Failed);
        assert_eq!(line.text, "Opening the copy in Codex");
    }

    /// Esc pressed in the agent's move page.
    fn escape(state: &mut AppState) {
        let press = KeyPress {
            key: "Escape".to_owned(),
            ctrl: false,
            shift: false,
            alt: false,
            meta: false,
            target: KeyTarget::Page,
            composer_text: String::new(),
            pane: FindPane::Chat,
            selection: String::new(),
            in_find: false,
            covered: false,
            page: Some(PageKey::Relocate(agent()).to_page()),
            card: None,
        };
        shortcuts::handle_key(state, &mut Drafts::default(), &press);
    }

    #[test]
    fn escape_leaves_the_page_of_a_move_on_one_machine_in_sight() {
        let mut state = state();
        move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Copy, None));

        escape(&mut state);

        assert!(page_open(&state));
        assert_eq!(out_of_sight(&state, agent()), None);
    }

    #[test]
    fn escape_leaves_a_failure_shown_again_and_its_bar() {
        let mut state = state();
        let mut drafts = Drafts::default();
        let sent = move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Copy, None));
        relocate::hide(&mut state, agent());
        answer(&mut state, &sent, Err("the disk is full"));
        reopen(&mut state, &mut drafts, agent());
        assert!(page_open(&state));

        escape(&mut state);

        assert!(page_open(&state));
        assert!(!state.failed_moves.is_empty(), "only Close dismisses it");
    }

    #[test]
    fn a_fork_that_ends_out_of_sight_says_so_and_opens_nothing() {
        let mut state = state();
        state.ui.selected = Some(agent());
        let sent = move_here(&mut state, RelocateAction::Fork);
        relocate::hide(&mut state, agent());

        let fork = AgentId::new(2);
        answer(
            &mut state,
            &sent,
            Ok(ResponseBody::AgentStarted { agent: fork }),
        );

        assert_eq!(state.ui.selected, Some(agent()));
        assert_eq!(notes(&state, NoteKind::Info), ["Forked to …/shop_fix"]);
    }

    /// Its tab stays open among the agent's, which the window no longer shows.
    #[test]
    fn a_fork_that_ends_while_another_agent_shows_says_so_and_keeps_that_agent() {
        let mut state = state();
        let other = AgentId::new(3);
        state
            .agents
            .insert(other, AgentEntry::new(summary(3, AgentStatus::Idle)));
        let sent = move_here(&mut state, RelocateAction::Fork);
        actions::select_agent(&mut state, other);

        answer(
            &mut state,
            &sent,
            Ok(ResponseBody::AgentStarted {
                agent: AgentId::new(2),
            }),
        );

        assert_eq!(state.ui.selected, Some(other));
        assert!(!page_open(&state));
        assert_eq!(notes(&state, NoteKind::Info), ["Forked to …/shop_fix"]);
    }

    #[test]
    fn a_refusal_before_the_first_step_stays_in_the_form() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);

        answer(&mut state, &sent, Err("no such folder"));

        assert_eq!(of_form(&state, form(&state)), None);
        assert!(state.failed_moves.is_empty() && state.local_moves.is_empty());
    }

    /// A program can take a minute to start before the first step.
    #[test]
    fn the_row_and_the_bar_follow_a_fork_before_its_first_step() {
        let mut state = state();
        let mut drafts = Drafts::default();
        let sent = move_here(&mut state, RelocateAction::Fork);
        let id = form(&state);
        assert_eq!(out_of_sight(&state, agent()), None, "the page shows it");
        assert_eq!(of_form(&state, id), None, "with no step to list");

        relocate::hide(&mut state, agent());

        let run = out_of_sight(&state, agent()).expect("the fork goes on");
        assert_eq!(run.row_text().as_deref(), Some("Forking"));
        assert_eq!(run.row_words().as_deref(), Some("Forking"));
        assert_eq!(run.bar_text(&state), "Forking to …/shop_fix");
        relocate::open(&mut state, &mut drafts, agent(), RelocateAction::Fork);
        assert_eq!(form(&state), id, "the same page");
        relocate::hide(&mut state, agent());

        answer(&mut state, &sent, Err("the program did not start"));

        assert_eq!(out_of_sight(&state, agent()), None);
        assert_eq!(
            notes(&state, NoteKind::Error),
            ["The conversation was not forked. The program did not start."]
        );
    }

    #[test]
    fn a_failure_out_of_sight_stays_in_the_bar_until_dismissed() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Copy, None));
        relocate::hide(&mut state, agent());

        answer(&mut state, &sent, Err("the disk is full"));

        let run = out_of_sight(&state, agent()).unwrap();
        assert_eq!(run.row_text(), None, "the row says nothing");
        assert_eq!(run.bar_text(&state), "The disk is full.");
        assert_eq!(notes(&state, NoteKind::Error).len(), 1);
        dismiss(&mut state, agent());
        assert_eq!(out_of_sight(&state, agent()), None);
    }

    /// The daemon got the request and the connection went before its answer.
    #[test]
    fn a_lost_answer_says_the_move_may_have_happened() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Copy, None));
        relocate::hide(&mut state, agent());

        let lost = transfer::Failed {
            message: "the connection was lost".to_owned(),
            unanswered: true,
        };
        answer_with(&mut state, &sent, Err(lost));

        let run = out_of_sight(&state, agent()).unwrap();
        assert!(matches!(run.phase, Phase::Failed { unsure: true, .. }));
        assert_eq!(
            notes(&state, NoteKind::Error),
            ["The conversation may have moved. The connection was lost."]
        );
    }

    #[test]
    fn closing_the_agent_forgets_its_failure() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Copy, None));
        relocate::hide(&mut state, agent());
        answer(&mut state, &sent, Err("the disk is full"));
        assert_eq!(state.failed_moves.len(), 1);

        apply::forget_agent(&mut state, &mut Drafts::default(), agent());

        assert!(state.failed_moves.is_empty());
    }

    /// The agent was closed while the app was away from its machine.
    #[test]
    fn a_snapshot_without_the_agent_forgets_its_failure() {
        let mut state = state();
        let sent = move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Copy, None));
        relocate::hide(&mut state, agent());
        answer(&mut state, &sent, Err("the disk is full"));

        let snapshot = Snapshot {
            agents: Vec::new(),
            plan_usage: PlanUsage::default(),
            settings: Settings::default(),
            last_seq: None,
            profiles: Vec::new(),
            other_plan_usage: Vec::new(),
        };
        let machine = MachineId::of(agent());
        apply::apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(snapshot),
            machine,
        );

        assert!(state.failed_moves.is_empty());
    }

    #[test]
    fn a_page_opened_then_cancelled_leaves_the_failure_in_the_bar() {
        let mut state = state();
        let mut drafts = Drafts::default();
        let sent = move_here(&mut state, RelocateAction::Move);
        arrived(&mut state, progress(MoveStep::Copy, None));
        relocate::hide(&mut state, agent());
        answer(&mut state, &sent, Err("the disk is full"));

        relocate::open(&mut state, &mut drafts, agent(), RelocateAction::Fork);
        relocate::cancel(&mut state, agent());

        assert!(!page_open(&state));
        let run = out_of_sight(&state, agent()).expect("only Close dismisses it");
        assert_eq!(run.bar_text(&state), "The disk is full.");
    }

    #[test]
    fn a_second_move_of_the_agent_waits_for_the_first() {
        let mut state = state();
        move_here(&mut state, RelocateAction::Move);
        relocate::hide(&mut state, agent());
        state.local_moves[0].progress = None;

        let again = move_here(&mut state, RelocateAction::Move);

        assert!(again.is_empty());
    }

    fn conversation() -> Conversation {
        Conversation {
            session: SessionId::new("session-1".to_owned()),
            title: "Agent 1".to_owned(),
            model: None,
            effort: None,
            mode: None,
            mark: Mark::Unmarked,
            running: true,
            files: vec![TransferFile {
                part: TransferPart::Session,
                name: String::new(),
                bytes: 8,
            }],
            harness: HarnessKind::ClaudeCode,
        }
    }

    /// Answers the transfer's requests until `stop` is on its way, and returns its run.
    fn play_until(
        state: &mut AppState,
        sent: Vec<Outgoing>,
        stop: Option<Method>,
    ) -> Option<RunId> {
        let mut drafts = Drafts::default();
        let mut sent = sent;
        loop {
            let Some(Outgoing {
                request,
                purpose: Purpose::Transfer { run },
                ..
            }) = sent.into_iter().next()
            else {
                return None;
            };
            if Some(request.method()) == stop {
                return Some(run);
            }
            let answer = match &request {
                Request::AgentExportStart(_) => ResponseBody::ExportStarted {
                    transfer: TransferId::new(3),
                    conversation: conversation(),
                },
                Request::SessionsImportStart(_) => ResponseBody::ImportStarted {
                    transfer: TransferId::new(4),
                },
                Request::SessionsExportRead(_) => ResponseBody::TransferChunk {
                    data: Base64::encode(b"xxxx"),
                },
                _ => ResponseBody::Done,
            };
            transfer::answered(state, &mut drafts, run, Ok(answer));
            sent = transfer::needed_requests(state);
        }
    }

    #[test]
    fn a_transfer_lists_its_steps_and_counts_its_chunks() {
        let mut state = state();
        let sent = move_there(&mut state);
        let at_first = of_form(&state, form(&state)).unwrap();
        assert_eq!(states(&at_first.lines(&state))[0], StepState::Current);

        play_until(&mut state, sent, Some(Method::SessionsExportRead));
        let transfer = state.transfer.as_mut().unwrap();
        transfer.sent = 4;
        let run = of_form(&state, form(&state)).unwrap();
        let lines = run.lines(&state);

        assert_eq!(
            states(&lines),
            [
                StepState::Done,
                StepState::Current,
                StepState::Next,
                StepState::Next
            ]
        );
        assert_eq!(lines[1].text, "Sending the conversation to devbox");
        assert_eq!(lines[1].amount.as_deref(), Some("4 of 8 B"));
        assert_eq!(lines[3].text, "Setting the old copy aside on build-box");
        assert!(run.can_give_up());
    }

    #[test]
    fn give_up_shows_only_until_claude_code_starts_there() {
        let mut state = state();
        let sent = move_there(&mut state);
        relocate::hide(&mut state, agent());
        assert!(out_of_sight(&state, agent()).unwrap().can_give_up());

        play_until(&mut state, sent, Some(Method::SessionsImportFinish));

        let run = out_of_sight(&state, agent()).unwrap();
        assert!(!run.can_give_up());
        assert_eq!(run.row_text().as_deref(), Some("3 of 4"));
        assert!(give_up(&mut state, agent()).is_empty());
    }

    #[test]
    fn a_transfer_given_up_from_its_bar_says_so_and_leaves() {
        let mut state = state();
        let sent = move_there(&mut state);
        relocate::hide(&mut state, agent());
        play_until(&mut state, sent, Some(Method::SessionsExportRead));

        give_up(&mut state, agent());
        let run = out_of_sight(&state, agent()).unwrap();

        assert_eq!(run.phase, Phase::GivingUp);
        assert_eq!(run.row_text().as_deref(), Some("Giving up"));
        assert_eq!(run.row_words().as_deref(), Some("Giving up"));
        assert_eq!(run.bar_text(&state), "Giving up the move to devbox, …/shop");
    }

    #[test]
    fn a_stopped_agent_sends_without_a_stop() {
        let mut state = state();
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.status = AgentStatus::Exited;
        }
        move_there(&mut state);

        let lines = of_form(&state, form(&state)).unwrap().lines(&state);

        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].state, StepState::Current);
        assert_eq!(lines[0].text, "Sending the conversation to devbox");
    }

    #[test]
    fn a_failed_transfer_keeps_the_step_it_failed_at() {
        let mut state = state();
        let mut drafts = Drafts::default();
        let sent = move_there(&mut state);
        relocate::hide(&mut state, agent());
        let run = play_until(&mut state, sent, Some(Method::SessionsImportWrite)).unwrap();
        let id = transfer_run(state.transfer.as_ref().unwrap()).to.form;
        let refused = transfer::Failed {
            message: "the disk is full".to_owned(),
            unanswered: false,
        };
        transfer::answered(&mut state, &mut drafts, run, Err(refused));
        let left = transfer::needed_requests(&mut state);
        play_until(&mut state, left, None);

        let failed = of_form(&state, id).unwrap();
        assert!(state.transfer.is_none());
        assert_eq!(
            states(&failed.lines(&state)),
            [
                StepState::Done,
                StepState::Failed,
                StepState::Next,
                StepState::Next
            ]
        );
        assert!(out_of_sight(&state, agent()).is_some(), "the bar says it");
    }
}
