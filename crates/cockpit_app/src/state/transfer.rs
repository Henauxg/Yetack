//! A conversation on its way from one machine to another. The daemons do not reach each other, so
//! the app reads it from one, a chunk at a time, and writes it to the other.
//!
//! Each answer sets the next step, and [`needed_requests`] sends it. A failure or Cancel ends both
//! sides: the import is dropped, and the agent goes back to work where it was.

use std::mem;
use std::path::PathBuf;
use std::time::Instant;

use cockpit_protocol::{
    AgentId, AgentParams, Base64, Conversation, ExportEndParams, ExportOutcome, ExportReadParams,
    ExportStartParams, ImportStartParams, ImportWriteParams, MemoryCopy, ProfileId, Prompt,
    Request, ResponseBody, ScheduleParams, ScheduledPrompt, ScheduledPromptId,
    ScheduledPromptParams, SendTrigger, Timestamp, TransferAction, TransferId, TransferParams,
};

use super::app_state::AppState;
use super::drafts::{Draft, Drafts};
use super::move_progress::{self, Destination, StepKind};
use super::projects::ProjectKey;
use super::relocate::FormId;
use super::requests::{Outgoing, Purpose};
use super::ui_state::RelocateAction;
use super::{notification_levels, projects, quotes, relocate, sending};
use crate::format;
use crate::machine::MachineId;
use crate::prefs::NotificationLevel;

/// Tells a transfer's answers from those of an earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunId(u32);

#[derive(Debug, Clone, PartialEq)]
pub struct TransferRun {
    id: RunId,
    /// The page that sends it.
    pub form: FormId,
    pub agent: AgentId,
    pub action: RelocateAction,
    pub(super) to: MachineId,
    pub(super) profile: ProfileId,
    pub(super) folder: PathBuf,
    pub(super) memory: MemoryCopy,
    step: Step,
    /// The step's request is on its way.
    asked: bool,
    export: Option<TransferId>,
    import: Option<TransferId>,
    conversation: Option<Conversation>,
    /// The bytes the other machine has.
    pub sent: u64,
    /// Why it ends, shown once both sides ended. `None` for a cancelled one.
    failure: Option<String>,
    /// The user asked to stop it.
    cancelled: bool,
    carried: Carried,
    /// The agent of a move runs, and stops first.
    pub(super) stops: bool,
    /// The last step under way, which a failure or a cancel stopped.
    at: StepKind,
    /// The step the page shows, and when it started.
    started: (StepKind, Instant),
    /// The messages to send later that the other machine did not take, which went to its composer.
    to_composer: usize,
    /// The messages to send later that could not go here, which went to its composer unscheduled.
    not_sent: usize,
}

/// What the app keeps of the agent, for the one that takes its place on the other machine.
#[derive(Debug, Clone, PartialEq, Default)]
struct Carried {
    project: Option<ProjectKey>,
    level: Option<NotificationLevel>,
}

/// The machines of a transfer the app still knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Known {
    /// The one the conversation leaves.
    here: bool,
    /// The one it goes to.
    there: bool,
}

/// Why a step's request brought nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub message: String,
    /// The request was sent, and no answer says whether the daemon carried it out.
    pub unanswered: bool,
}

#[cfg(test)]
impl Failed {
    /// The daemon's answer said no.
    pub(super) fn refused(message: &str) -> Self {
        Self {
            message: message.to_owned(),
            unanswered: false,
        }
    }
}

/// A message to send later that goes along with a moved conversation, as it was scheduled here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Carry {
    id: ScheduledPromptId,
    at: Timestamp,
    trigger: SendTrigger,
    /// It could not go here. Its time is past, so a schedule there would send it at once.
    failed: bool,
}

impl Carry {
    fn of(prompt: &ScheduledPrompt) -> Self {
        Self {
            id: prompt.id,
            at: prompt.at,
            trigger: prompt.trigger,
            failed: prompt.failed.is_some(),
        }
    }
}

/// The step after a message to send later went along, or did not: the next one, or the end of
/// the export.
fn next_carry(agent: AgentId, left: Vec<Carry>) -> Step {
    if left.is_empty() {
        Step::Arrived { agent }
    } else {
        Step::TakeScheduled { agent, left }
    }
}

/// What the transfer does next.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Export,
    Import,
    Read {
        file: u32,
        offset: u64,
    },
    Write {
        file: u32,
        offset: u64,
        data: Base64,
    },
    Finish,
    /// The conversation of a move runs on the other machine, as `agent`: the app lists the
    /// messages to send later here, which go there before the agent here closes.
    ListScheduled {
        agent: AgentId,
    },
    /// Takes the first of `left` out of the schedule here.
    TakeScheduled {
        agent: AgentId,
        left: Vec<Carry>,
    },
    /// Schedules a message taken here for the agent there.
    PlaceScheduled {
        agent: AgentId,
        prompt: Prompt,
        carry: Carry,
        left: Vec<Carry>,
    },
    /// The conversation runs on the other machine: the export ends.
    Arrived {
        agent: AgentId,
    },
    /// The import is dropped.
    DropImport,
    /// The agent goes back to work here.
    EndExport,
}

impl TransferRun {
    pub fn new(
        form: FormId,
        agent: AgentId,
        action: RelocateAction,
        to: MachineId,
        profile: ProfileId,
        folder: PathBuf,
        memory: MemoryCopy,
    ) -> Self {
        Self {
            id: RunId::default(),
            form,
            agent,
            action,
            to,
            profile,
            folder,
            memory,
            step: Step::Export,
            asked: false,
            export: None,
            import: None,
            conversation: None,
            sent: 0,
            failure: None,
            cancelled: false,
            carried: Carried::default(),
            stops: true,
            at: StepKind::Stop,
            started: (StepKind::Stop, Instant::now()),
            to_composer: 0,
            not_sent: 0,
        }
    }

    /// Where it goes.
    pub fn destination(&self) -> Destination {
        Destination {
            form: self.form,
            agent: self.agent,
            action: self.action,
            machine: self.to,
            profile: self.profile,
            folder: self.folder.clone(),
            memory: self.memory,
        }
    }

    /// The step under way, or the one a failure or a cancel stopped.
    pub(super) fn at(&self) -> StepKind {
        live_kind(&self.step, self.action).unwrap_or(self.at)
    }

    /// When the step under way started.
    pub(super) fn step_since(&self) -> Instant {
        self.started.1
    }

    /// The user gave it up.
    pub fn is_given_up(&self) -> bool {
        self.cancelled
    }

    /// The bytes to send, once the export said.
    pub fn total(&self) -> Option<u64> {
        self.conversation.as_ref().map(Conversation::bytes)
    }

    /// Whether Cancel still stops it: past the last chunk, the conversation may run there already.
    pub fn can_cancel(&self) -> bool {
        !self.cancelled
            && matches!(
                self.step,
                Step::Export | Step::Import | Step::Read { .. } | Step::Write { .. }
            )
    }

    /// The machine the step's request goes to.
    fn asks(&self) -> MachineId {
        match self.step {
            Step::Export
            | Step::Read { .. }
            | Step::ListScheduled { .. }
            | Step::TakeScheduled { .. }
            | Step::Arrived { .. }
            | Step::EndExport => MachineId::of(self.agent),
            Step::Import
            | Step::Write { .. }
            | Step::Finish
            | Step::PlaceScheduled { .. }
            | Step::DropImport => self.to,
        }
    }

    /// The app no longer knows a machine, whose side ends by itself. A request on its way to the
    /// other one comes back first: it may have started a side to end.
    fn lose(&mut self, known: Known) {
        if self.has_arrived() {
            return;
        }
        if !self.cancelled && self.failure.is_none() {
            self.failure = Some("a machine was removed".to_owned());
        }
        if !known.there {
            self.import = None;
        }
        if !known.here {
            self.export = None;
        }
        let answers = if self.asks() == self.to {
            known.there
        } else {
            known.here
        };
        if !self.asked || !answers {
            self.wind_down();
        }
    }

    /// The conversation runs on the other machine: what is left goes on, or ends the export.
    fn has_arrived(&self) -> bool {
        matches!(
            self.step,
            Step::ListScheduled { .. }
                | Step::TakeScheduled { .. }
                | Step::PlaceScheduled { .. }
                | Step::Arrived { .. }
        )
    }

    fn transfer_action(&self) -> TransferAction {
        match self.action {
            RelocateAction::Fork => TransferAction::Fork,
            RelocateAction::Move => TransferAction::Move,
        }
    }

    /// The next part to read from `offset` of `file` on, empty files skipped. They are made by the
    /// daemon that takes the conversation.
    fn next_part(&self, file: u32, offset: u64) -> Step {
        let Some(conversation) = &self.conversation else {
            return Step::Finish;
        };
        let mut offset = offset;
        let mut index = file;
        while let Some(found) = usize::try_from(index)
            .ok()
            .and_then(|at| conversation.files.get(at))
        {
            if offset < found.bytes {
                return Step::Read {
                    file: index,
                    offset,
                };
            }
            index = index.saturating_add(1);
            offset = 0;
        }
        Step::Finish
    }

    /// Ends both sides.
    fn wind_down(&mut self) {
        self.at = self.at();
        self.asked = false;
        self.step = if self.import.is_some() {
            Step::DropImport
        } else {
            Step::EndExport
        };
    }

    /// The step's request, unless it needs a side that has none.
    fn request(&self) -> Option<Outgoing> {
        let request = match &self.step {
            Step::Export => Request::AgentExportStart(ExportStartParams {
                agent: self.agent,
                action: self.transfer_action(),
                memory: self.memory,
            }),
            Step::Import => Request::SessionsImportStart(ImportStartParams {
                conversation: self.conversation.clone()?,
                action: self.transfer_action(),
                profile: self.profile,
                folder: self.folder.clone(),
                memory: self.memory,
            }),
            Step::Read { file, offset } => Request::SessionsExportRead(ExportReadParams {
                transfer: self.export?,
                file: *file,
                offset: *offset,
            }),
            Step::Write { file, offset, data } => Request::SessionsImportWrite(ImportWriteParams {
                transfer: self.import?,
                file: *file,
                offset: *offset,
                data: data.clone(),
            }),
            Step::Finish => Request::SessionsImportFinish(TransferParams {
                transfer: self.import?,
            }),
            Step::DropImport => Request::SessionsImportCancel(TransferParams {
                transfer: self.import?,
            }),
            Step::ListScheduled { .. } => Request::AgentDetails(AgentParams { agent: self.agent }),
            Step::TakeScheduled { left, .. } => {
                Request::AgentCancelScheduled(ScheduledPromptParams {
                    agent: self.agent,
                    prompt: left.first()?.id,
                })
            }
            Step::PlaceScheduled {
                agent,
                prompt,
                carry,
                ..
            } => Request::AgentSchedulePrompt(ScheduleParams {
                agent: *agent,
                prompt: prompt.clone(),
                at: carry.at,
                trigger: carry.trigger,
            }),
            Step::Arrived { .. } => self.end(ExportOutcome::Arrived)?,
            Step::EndExport => self.end(ExportOutcome::Cancelled)?,
        };
        Some(Outgoing {
            request,
            purpose: Purpose::Transfer { run: self.id },
            to: self.asks(),
        })
    }

    fn end(&self, outcome: ExportOutcome) -> Option<Request> {
        Some(Request::SessionsExportEnd(ExportEndParams {
            transfer: self.export?,
            outcome,
        }))
    }
}

/// The transfer's next request, when none is on its way.
pub fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    let Some(run) = &state.transfer else {
        return Vec::new();
    };
    // A machine the app no longer knows answers nothing.
    let knows = |machine| state.machines.get(machine).is_some();
    let known = Known {
        here: knows(MachineId::of(run.agent)),
        there: knows(run.to),
    };
    if !known.here && run.has_arrived() {
        arrived(state, Ok(()));
        return Vec::new();
    }
    let carried = carried(state, run.agent);
    let next_run = state.next_transfer;
    let Some(run) = &mut state.transfer else {
        return Vec::new();
    };
    if !known.here || !known.there {
        run.lose(known);
    }
    if run.asked {
        return Vec::new();
    }
    let shown = move_progress::shown_step(run);
    if run.started.0 != shown {
        run.started = (shown, Instant::now());
    }
    if run.step == Step::Export {
        run.id = next_run;
        run.carried = carried;
        state.next_transfer = RunId(next_run.0.wrapping_add(1));
    }
    let Some(request) = run.request() else {
        // Nothing left to end on this side.
        ended(state);
        return Vec::new();
    };
    run.asked = true;
    vec![request]
}

fn carried(state: &AppState, agent: AgentId) -> Carried {
    Carried {
        project: projects::moved_to(state, agent),
        level: state
            .agents
            .contains_key(&agent)
            .then(|| notification_levels::agent_override(state, agent))
            .flatten(),
    }
}

pub fn cancel(state: &mut AppState) {
    if let Some(run) = &mut state.transfer
        && run.can_cancel()
    {
        run.cancelled = true;
        // The request on its way comes back first: it may have started a side to end.
        if !run.asked {
            run.wind_down();
        }
    }
}

/// Both sides ended without the conversation arriving.
fn ended(state: &mut AppState) {
    let Some(run) = state.transfer.take() else {
        return;
    };
    let Some(message) = run.failure.clone() else {
        return relocate::close(state, run.form);
    };
    let failure = Failed {
        message,
        unanswered: false,
    };
    let (steps, at) = move_progress::transfer_steps(&run);
    let failed = move_progress::FailedRun::new(
        run.destination(),
        steps,
        at,
        &failure,
        !move_progress::shows(state, run.form),
    );
    relocate::show_failure(state, run.form, run.action, &failure, Some(failed));
}

/// The answer to the step's request.
pub fn answered(
    state: &mut AppState,
    drafts: &mut Drafts,
    run: RunId,
    result: Result<ResponseBody, Failed>,
) {
    let Some(transfer) = state.transfer.as_mut().filter(|found| found.id == run) else {
        return;
    };
    transfer.asked = false;
    // Each arm sets the next step, or ends the transfer.
    let step = mem::replace(&mut transfer.step, Step::EndExport);
    if let Some(kind) = live_kind(&step, transfer.action) {
        transfer.at = kind;
    }
    match (step, result) {
        (
            Step::Export,
            Ok(ResponseBody::ExportStarted {
                transfer: id,
                conversation,
            }),
        ) => {
            transfer.export = Some(id);
            transfer.conversation = Some(conversation);
            transfer.step = Step::Import;
        }
        (Step::Import, Ok(ResponseBody::ImportStarted { transfer: id })) => {
            transfer.import = Some(id);
            transfer.step = transfer.next_part(0, 0);
        }
        (Step::Read { file, offset }, Ok(ResponseBody::TransferChunk { data }))
            if data.decoded_len() > 0 =>
        {
            transfer.step = Step::Write { file, offset, data };
        }
        (Step::Write { file, offset, data }, Ok(ResponseBody::Done)) => {
            let length = u64::try_from(data.decoded_len()).unwrap_or(u64::MAX);
            transfer.sent = transfer.sent.saturating_add(length);
            transfer.step = transfer.next_part(file, offset.saturating_add(length));
        }
        (Step::Finish, Ok(ResponseBody::AgentStarted { agent })) => {
            transfer.step = match transfer.action {
                RelocateAction::Move => Step::ListScheduled { agent },
                RelocateAction::Fork => Step::Arrived { agent },
            };
            return hand_over(state, drafts, agent);
        }
        (Step::ListScheduled { agent }, result) => {
            let left: Vec<Carry> = match result {
                Ok(ResponseBody::Details { details, .. }) => {
                    details.scheduled_prompts.iter().map(Carry::of).collect()
                }
                Ok(_) | Err(_) => Vec::new(),
            };
            transfer.step = next_carry(agent, left);
            return;
        }
        (Step::TakeScheduled { agent, left }, result) => {
            let mut left = left.into_iter();
            let carry = left.next();
            let left: Vec<Carry> = left.collect();
            transfer.step = match (carry, result) {
                (Some(carry), Ok(ResponseBody::CancelledPrompt { prompt })) if carry.failed => {
                    transfer.not_sent += 1;
                    to_composer(drafts, agent, prompt);
                    next_carry(agent, left)
                }
                (Some(carry), Ok(ResponseBody::CancelledPrompt { prompt })) => {
                    Step::PlaceScheduled {
                        agent,
                        prompt,
                        carry,
                        left,
                    }
                }
                // It went or was cancelled meanwhile.
                _ => next_carry(agent, left),
            };
            return;
        }
        (
            Step::PlaceScheduled {
                agent,
                prompt,
                left,
                ..
            },
            result,
        ) => {
            if !matches!(result, Ok(ResponseBody::Done)) {
                transfer.to_composer += 1;
                to_composer(drafts, agent, prompt);
            }
            transfer.step = next_carry(agent, left);
            return;
        }
        (Step::Arrived { .. }, result) => {
            return arrived(state, result.map(drop).map_err(|failed| failed.message));
        }
        (Step::DropImport, _) => {
            transfer.import = None;
            transfer.step = Step::EndExport;
            return;
        }
        (Step::EndExport, _) => return ended(state),
        (_, Ok(other)) => {
            transfer.failure = Some(format!("unexpected answer {}", kind(&other)));
            transfer.wind_down();
            return;
        }
        (step, Err(failed)) => {
            if !transfer.cancelled {
                transfer.failure = Some(if step == Step::Finish && failed.unanswered {
                    format!("{}: it may run on the other machine too", failed.message)
                } else {
                    failed.message
                });
            }
            transfer.wind_down();
            return;
        }
    }
    if transfer.cancelled || transfer.failure.is_some() {
        transfer.wind_down();
    }
}

/// A message to send later goes to the composer of `agent`, after any text, without its time.
fn to_composer(drafts: &mut Drafts, agent: AgentId, prompt: Prompt) {
    let draft = Draft {
        text: prompt.text,
        images: prompt.images,
        quotes: Vec::new(),
    };
    sending::restore_draft(drafts, agent, draft);
}

/// The step a request of the transfer belongs to. `None` for those that end it.
fn live_kind(step: &Step, action: RelocateAction) -> Option<StepKind> {
    match step {
        Step::Export if action == RelocateAction::Move => Some(StepKind::Stop),
        Step::Export | Step::Import | Step::Read { .. } | Step::Write { .. } => {
            Some(StepKind::Send)
        }
        Step::Finish
        | Step::ListScheduled { .. }
        | Step::TakeScheduled { .. }
        | Step::PlaceScheduled { .. } => Some(StepKind::Start),
        Step::Arrived { .. } => Some(StepKind::SetAside),
        Step::DropImport | Step::EndExport => None,
    }
}

/// An answer's kind, without what it holds: a chunk is megabytes of the conversation.
fn kind(body: &ResponseBody) -> &'static str {
    match body {
        ResponseBody::Done => "done",
        ResponseBody::TransferChunk { .. } => "an empty chunk",
        _ => "of another request",
    }
}

/// The conversation runs on the other machine. What the app kept of the agent goes to the one
/// there at once: the app forgets the one here as it closes, which comes before the answer to the
/// export's end. The quotes of its draft go as text, since they point into this chat.
fn hand_over(state: &mut AppState, drafts: &mut Drafts, to: AgentId) {
    let Some(run) = &mut state.transfer else {
        return;
    };
    let (from, action, form) = (run.agent, run.action, run.form);
    let carried = mem::take(&mut run.carried);
    if action == RelocateAction::Move {
        if let Some(project) = carried.project {
            projects::pick_for_new_agent(state, to, project);
        }
        if let Some(level) = carried.level {
            notification_levels::carry(state, to, Some(level));
        }
        if let Some(draft) = drafts.composer.remove(&from) {
            drafts.draft_written(from);
            let moved = drafts.draft_mut(to);
            moved.text = quotes::message(&draft.quotes, &draft.text);
            moved.images = draft.images;
            drafts.draft_written(to);
        }
    }
    // A fork opens when its page shows it, and a move takes the place of the agent on screen.
    let opens = match action {
        RelocateAction::Fork => move_progress::shows(state, form),
        RelocateAction::Move => state.ui.selected == Some(from),
    };
    if opens {
        move_progress::go_on(state, from, to);
    }
}

/// The export ended: the agent of a move closed here.
fn arrived(state: &mut AppState, ended: Result<(), String>) {
    let Some(run) = state.transfer.take() else {
        return;
    };
    if !move_progress::shows(state, run.form) {
        let done = move_progress::done_words(state, &run.destination());
        state.ui.inform(done);
    }
    relocate::close(state, run.form);
    if run.to_composer > 0 {
        let left = match run.to_composer {
            1 => "1 message to send later: it waits in the agent's message there, without its time"
                .to_owned(),
            count => format!(
                "{count} messages to send later: they wait in the agent's message there, without their times"
            ),
        };
        state
            .ui
            .report(format!("The other machine's daemon did not take {left}."));
    }
    if run.not_sent > 0 {
        state.ui.report(match run.not_sent {
            1 => "1 message to send later could not go: it waits in the agent's message there, without its time."
                .to_owned(),
            count => format!(
                "{count} messages to send later could not go: they wait in the agent's message there, without their times."
            ),
        });
    }
    if let Err(message) = ended {
        state.ui.report(match run.action {
            RelocateAction::Move => format!(
                "The conversation moved, but the agent it came from may still be listed. {}",
                format::sentence(&message)
            ),
            RelocateAction::Fork => format::sentence(&message),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_protocol::{
        AgentDetails, AgentStatus, Event, EventRecord, HarnessKind, Image, ImageMediaType, Mark,
        Method, Seq, SessionId, TransferFile, TransferPart,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::app_state::{AgentEntry, MachineState};
    use crate::state::drafts::Draft;
    use crate::state::fixtures::{state_with, summary, the_machine_mut};
    use crate::state::move_progress::WentOn;
    use crate::state::{ConnectionState, NoteKind, actions, apply};

    const SERVER: MachineId = MachineId::new(1);

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn there() -> AgentId {
        SERVER.app_agent(AgentId::new(9))
    }

    fn conversation() -> Conversation {
        let file = |part, name: &str, bytes| TransferFile {
            part,
            name: name.to_owned(),
            bytes,
        };
        Conversation {
            session: SessionId::new("session-1".to_owned()),
            title: "Agent 1".to_owned(),
            model: None,
            effort: None,
            mode: None,
            mark: Mark::Unmarked,
            running: true,
            files: vec![
                file(TransferPart::Session, "", 6),
                file(TransferPart::Side, "empty", 0),
                file(TransferPart::Side, "a", 2),
            ],
            harness: HarnessKind::ClaudeCode,
        }
    }

    fn state(action: RelocateAction) -> AppState {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.machines.insert(
            SERVER,
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        state.ui.selected = Some(agent());
        state.transfer = Some(TransferRun::new(
            FormId::default(),
            agent(),
            action,
            SERVER,
            ProfileId::DEFAULT,
            PathBuf::from("/srv/work"),
            MemoryCopy::Leave,
        ));
        state
    }

    /// Sends the next request, and returns it with its run.
    fn next(state: &mut AppState) -> (Request, MachineId, RunId) {
        let mut sent = needed_requests(state);
        assert!(needed_requests(state).is_empty(), "one at a time");
        match sent.pop() {
            Some(Outgoing {
                request,
                purpose: Purpose::Transfer { run },
                to,
            }) => (request, to, run),
            other => panic!("no request: {other:?}"),
        }
    }

    /// Plays both daemons until the request `stop` is on its way, and returns the methods sent.
    fn play(state: &mut AppState, drafts: &mut Drafts, stop: Option<Method>) -> Vec<Method> {
        let mut methods = Vec::new();
        while state.transfer.is_some() {
            let (request, _, run) = next(state);
            methods.push(request.method());
            if Some(request.method()) == stop {
                break;
            }
            answered(state, drafts, run, Ok(answer(&request)));
        }
        methods
    }

    /// The error notes: a move out of sight also says that it ended well.
    fn errors(state: &AppState) -> Vec<String> {
        let notes = state.ui.errors.iter();
        let errors = notes.filter(|note| note.kind == NoteKind::Error);
        errors.map(|note| note.text.clone()).collect()
    }

    fn refused(message: &str) -> Failed {
        Failed {
            message: message.to_owned(),
            unanswered: false,
        }
    }

    fn answer(request: &Request) -> ResponseBody {
        match request {
            Request::AgentExportStart(_) => ResponseBody::ExportStarted {
                transfer: TransferId::new(3),
                conversation: conversation(),
            },
            Request::SessionsImportStart(_) => ResponseBody::ImportStarted {
                transfer: TransferId::new(4),
            },
            // Four bytes at a time.
            Request::SessionsExportRead(params) => {
                let file = &conversation().files[usize::try_from(params.file).unwrap()];
                let left = usize::try_from(file.bytes - params.offset).unwrap();
                ResponseBody::TransferChunk {
                    data: Base64::encode(&vec![b'x'; left.min(4)]),
                }
            }
            Request::SessionsImportFinish(_) => ResponseBody::AgentStarted { agent: there() },
            _ => ResponseBody::Done,
        }
    }

    #[test]
    fn a_conversation_goes_chunk_by_chunk_and_the_agent_there_takes_over() {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();
        drafts.composer.insert(
            agent(),
            Draft {
                text: "Then the checkout".to_owned(),
                ..Draft::default()
            },
        );
        notification_levels::set_agent(&mut state, agent(), Some(NotificationLevel::Off));

        let methods = play(&mut state, &mut drafts, None);

        assert_eq!(
            methods,
            [
                Method::AgentExportStart,
                Method::SessionsImportStart,
                Method::SessionsExportRead,
                Method::SessionsImportWrite,
                Method::SessionsExportRead,
                Method::SessionsImportWrite,
                Method::SessionsExportRead,
                Method::SessionsImportWrite,
                Method::SessionsImportFinish,
                Method::AgentDetails,
                Method::SessionsExportEnd,
            ]
        );
        assert_eq!(state.ui.selected, Some(there()));
        assert_eq!(drafts.draft(there()).unwrap().text, "Then the checkout");
        assert!(drafts.draft(agent()).is_none());
        assert_eq!(
            notification_levels::agent_level(&state, there()),
            NotificationLevel::Off
        );
        assert!(errors(&state).is_empty());
    }

    fn scheduled(id: u32, text: &str) -> (ScheduledPrompt, Prompt) {
        let prompt = Prompt {
            text: text.to_owned(),
            images: vec![Image {
                media_type: ImageMediaType::Png,
                data: Base64::encode(b"png"),
            }],
        };
        let listed = ScheduledPrompt {
            id: ScheduledPromptId::new(id),
            text: text.to_owned(),
            image_count: 1,
            at: Timestamp::from_unix_millis(1_800_000_000_000 + u64::from(id)),
            trigger: SendTrigger::LimitReset,
            created_at: Timestamp::from_unix_millis(1_700_000_000_000),
            failed: None,
            task: None,
        };
        (listed, prompt)
    }

    /// Plays a move whose agent here has `listed` to send later, which cancel with `prompts`. The
    /// daemon there answers its schedules with `placed`.
    fn play_carrying(
        listed: Vec<ScheduledPrompt>,
        prompts: Vec<Prompt>,
        placed: impl Fn() -> Result<ResponseBody, Failed>,
    ) -> (AppState, Drafts, Vec<Request>) {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();
        let mut requests = Vec::new();
        let mut cancelled = prompts.into_iter();
        while state.transfer.is_some() {
            let (request, _, run) = next(&mut state);
            let result = match &request {
                Request::AgentDetails(_) => Ok(ResponseBody::Details {
                    details: Box::new(AgentDetails {
                        scheduled_prompts: listed.clone(),
                        ..AgentDetails::default()
                    }),
                    last_seq: None,
                }),
                Request::AgentCancelScheduled(_) => Ok(ResponseBody::CancelledPrompt {
                    prompt: cancelled.next().unwrap(),
                }),
                Request::AgentSchedulePrompt(_) => placed(),
                other => Ok(answer(other)),
            };
            requests.push(request);
            answered(&mut state, &mut drafts, run, result);
        }
        (state, drafts, requests)
    }

    #[test]
    fn a_move_takes_its_messages_to_send_later_to_the_agent_there_before_it_closes_here() {
        let (first, first_prompt) = scheduled(2, "continue");
        let (second, second_prompt) = scheduled(5, "Then open the pull request");

        let (state, drafts, requests) = play_carrying(
            vec![first.clone(), second.clone()],
            vec![first_prompt.clone(), second_prompt.clone()],
            || Ok(ResponseBody::Done),
        );

        let carried: Vec<&Request> = requests
            .iter()
            .skip_while(|request| request.method() != Method::AgentDetails)
            .collect();
        assert_eq!(
            carried,
            [
                &Request::AgentDetails(AgentParams { agent: agent() }),
                &Request::AgentCancelScheduled(ScheduledPromptParams {
                    agent: agent(),
                    prompt: first.id,
                }),
                &Request::AgentSchedulePrompt(ScheduleParams {
                    agent: there(),
                    prompt: first_prompt,
                    at: first.at,
                    trigger: first.trigger,
                }),
                &Request::AgentCancelScheduled(ScheduledPromptParams {
                    agent: agent(),
                    prompt: second.id,
                }),
                &Request::AgentSchedulePrompt(ScheduleParams {
                    agent: there(),
                    prompt: second_prompt,
                    at: second.at,
                    trigger: second.trigger,
                }),
                &Request::SessionsExportEnd(ExportEndParams {
                    transfer: TransferId::new(3),
                    outcome: ExportOutcome::Arrived,
                }),
            ]
        );
        assert!(drafts.draft(there()).is_none());
        assert!(errors(&state).is_empty());
    }

    /// An older daemon there knows no scheduled messages: each one comes to the composer there,
    /// with its images, and a note says so.
    #[test]
    fn messages_an_older_daemon_there_cannot_take_come_to_its_composer() {
        let (first, first_prompt) = scheduled(2, "continue");
        let unknown = Method::unknown_message(Method::AgentSchedulePrompt.as_str());

        let (state, drafts, requests) =
            play_carrying(vec![first], vec![first_prompt.clone()], || {
                Err(refused(&unknown))
            });

        let draft = drafts.draft(there()).unwrap();
        assert_eq!(draft.text, "continue");
        assert_eq!(draft.images, first_prompt.images);
        assert_eq!(
            requests.last().map(Request::method),
            Some(Method::SessionsExportEnd)
        );
        assert_eq!(
            errors(&state),
            [
                "The other machine's daemon did not take 1 message to send later: it waits in the agent's message there, without its time."
            ]
        );
    }

    /// Its time is past, so the daemon there would send it at once.
    #[test]
    fn a_message_that_could_not_go_comes_to_the_composer_there_unscheduled() {
        let (failed, failed_prompt) = scheduled(2, "continue");
        let failed = ScheduledPrompt {
            failed: Some("cannot start claude".to_owned()),
            ..failed
        };
        let (waiting, waiting_prompt) = scheduled(5, "Then open the pull request");

        let (state, drafts, requests) = play_carrying(
            vec![failed, waiting.clone()],
            vec![failed_prompt.clone(), waiting_prompt.clone()],
            || Ok(ResponseBody::Done),
        );

        let scheduled: Vec<&Request> = requests
            .iter()
            .filter(|request| request.method() == Method::AgentSchedulePrompt)
            .collect();
        assert_eq!(
            scheduled,
            [&Request::AgentSchedulePrompt(ScheduleParams {
                agent: there(),
                prompt: waiting_prompt,
                at: waiting.at,
                trigger: waiting.trigger,
            })]
        );
        let draft = drafts.draft(there()).unwrap();
        assert_eq!(draft.text, "continue");
        assert_eq!(draft.images, failed_prompt.images);
        assert_eq!(
            errors(&state),
            [
                "1 message to send later could not go: it waits in the agent's message there, without its time."
            ]
        );
    }

    #[test]
    fn a_fork_leaves_the_messages_to_send_later_here() {
        let mut state = state(RelocateAction::Fork);
        let mut drafts = Drafts::default();

        let methods = play(&mut state, &mut drafts, None);

        assert!(!methods.contains(&Method::AgentDetails));
        assert!(!methods.contains(&Method::AgentCancelScheduled));
    }

    #[test]
    fn the_progress_counts_what_the_other_machine_has() {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();

        play(&mut state, &mut drafts, Some(Method::SessionsImportFinish));

        let run = state.transfer.as_ref().unwrap();
        assert_eq!((run.sent, run.total()), (8, Some(8)));
        assert!(!run.can_cancel(), "it may run there already");
    }

    /// The end of a fork's export shows as the start there.
    #[test]
    fn the_time_starts_again_at_each_step_that_shows() {
        let mut state = state(RelocateAction::Fork);
        let mut drafts = Drafts::default();
        let mut restarts = Vec::new();
        while state.transfer.is_some() {
            let long_ago = Instant::now().checked_sub(Duration::from_secs(75)).unwrap();
            state.transfer.as_mut().unwrap().started.1 = long_ago;
            let (request, _, run) = next(&mut state);
            if state.transfer.as_ref().unwrap().step_since() > long_ago {
                restarts.push(request.method());
            }
            answered(&mut state, &mut drafts, run, Ok(answer(&request)));
        }

        assert_eq!(
            restarts,
            [Method::AgentExportStart, Method::SessionsImportFinish]
        );
    }

    #[test]
    fn a_cancel_drops_the_import_and_sends_the_agent_back_to_work() {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();
        play(&mut state, &mut drafts, Some(Method::SessionsExportRead));
        let run = state.transfer.as_ref().unwrap().id;

        cancel(&mut state);
        assert!(
            needed_requests(&mut state).is_empty(),
            "the read is on its way"
        );
        let chunk = ResponseBody::TransferChunk {
            data: Base64::encode(b"xxxx"),
        };
        answered(&mut state, &mut drafts, run, Ok(chunk));
        let (dropped, to, _) = next(&mut state);
        answered(&mut state, &mut drafts, run, Ok(ResponseBody::Done));
        let (ended, back, _) = next(&mut state);
        answered(&mut state, &mut drafts, run, Ok(ResponseBody::Done));

        assert_eq!(dropped.method(), Method::SessionsImportCancel);
        assert_eq!(to, SERVER);
        assert!(matches!(
            ended,
            Request::SessionsExportEnd(ExportEndParams {
                outcome: ExportOutcome::Cancelled,
                ..
            })
        ));
        assert_eq!(back, MachineId::of(agent()));
        assert!(state.transfer.is_none() && errors(&state).is_empty());
        assert_eq!(state.ui.selected, Some(agent()));
    }

    #[test]
    fn a_failure_ends_both_sides_and_says_why() {
        for failing in [
            Method::SessionsImportStart,
            Method::SessionsExportRead,
            Method::SessionsImportWrite,
            Method::SessionsImportFinish,
        ] {
            let mut state = state(RelocateAction::Move);
            let mut drafts = Drafts::default();
            play(&mut state, &mut drafts, Some(failing));
            let run = state.transfer.as_ref().unwrap().id;

            answered(
                &mut state,
                &mut drafts,
                run,
                Err(refused("the disk is full")),
            );
            let left = play(&mut state, &mut drafts, None);

            let import =
                (failing != Method::SessionsImportStart).then_some(Method::SessionsImportCancel);
            let expected: Vec<Method> = import
                .into_iter()
                .chain([Method::SessionsExportEnd])
                .collect();
            assert_eq!(left, expected, "{failing}");
            assert!(errors(&state)[0].contains("The disk is full"));
            assert_eq!(state.ui.selected, Some(agent()));
        }
    }

    #[test]
    fn a_refused_export_ends_at_once() {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();
        let (_, _, run) = next(&mut state);

        answered(
            &mut state,
            &mut drafts,
            run,
            Err(refused("the agent works")),
        );

        assert!(needed_requests(&mut state).is_empty());
        assert!(state.transfer.is_none());
        assert_eq!(errors(&state).len(), 1);
    }

    #[test]
    fn an_answer_of_an_earlier_transfer_changes_nothing() {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();
        let (_, _, old) = next(&mut state);
        answered(&mut state, &mut drafts, old, Err(refused("no")));
        let _ = needed_requests(&mut state);
        let again = self::state(RelocateAction::Move).transfer;
        state.transfer = again;
        let (_, _, new) = next(&mut state);

        answered(&mut state, &mut drafts, old, Err(refused("late")));

        assert_ne!(old, new);
        assert!(state.transfer.as_ref().unwrap().asked);
    }

    /// The machine it goes to is removed: the agent goes back to work at once, not once its lease
    /// ends.
    #[test]
    fn a_removed_target_ends_the_export() {
        for stop in [
            Method::SessionsExportRead,
            Method::SessionsImportWrite,
            Method::SessionsImportFinish,
        ] {
            let mut state = state(RelocateAction::Move);
            let mut drafts = Drafts::default();
            play(&mut state, &mut drafts, Some(stop));
            let run = state.transfer.as_ref().unwrap().id;
            state.machines.remove(SERVER);

            if stop == Method::SessionsExportRead {
                assert!(
                    needed_requests(&mut state).is_empty(),
                    "the read comes back"
                );
                let chunk = ResponseBody::TransferChunk {
                    data: Base64::encode(b"xxxx"),
                };
                answered(&mut state, &mut drafts, run, Ok(chunk));
            }
            let left = play(&mut state, &mut drafts, None);

            assert_eq!(left, [Method::SessionsExportEnd], "{stop}");
            assert!(errors(&state)[0].contains("A machine was removed"));
            assert_eq!(state.ui.selected, Some(agent()));
        }
    }

    #[test]
    fn a_target_removed_while_the_export_starts_ends_it_once_it_did() {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();
        let (request, _, run) = next(&mut state);
        state.machines.remove(SERVER);
        assert!(needed_requests(&mut state).is_empty());

        answered(&mut state, &mut drafts, run, Ok(answer(&request)));

        let left = play(&mut state, &mut drafts, None);
        assert_eq!(left, [Method::SessionsExportEnd]);
    }

    #[test]
    fn a_removed_source_drops_the_import() {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();
        play(&mut state, &mut drafts, Some(Method::SessionsExportRead));

        state.machines.remove(MachineId::of(agent()));

        let (dropped, to, run) = next(&mut state);
        assert_eq!(dropped.method(), Method::SessionsImportCancel);
        assert_eq!(to, SERVER);
        answered(&mut state, &mut drafts, run, Ok(ResponseBody::Done));
        assert!(needed_requests(&mut state).is_empty());
        assert!(state.transfer.is_none());
        assert_eq!(errors(&state).len(), 1);
    }

    #[test]
    fn a_source_removed_as_the_conversation_arrives_ends_well() {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();
        play(&mut state, &mut drafts, Some(Method::SessionsImportFinish));
        let run = state.transfer.as_ref().unwrap().id;
        state.machines.remove(MachineId::of(agent()));
        assert!(needed_requests(&mut state).is_empty());

        let started = ResponseBody::AgentStarted { agent: there() };
        answered(&mut state, &mut drafts, run, Ok(started));

        assert!(needed_requests(&mut state).is_empty());
        assert!(state.transfer.is_none() && errors(&state).is_empty());
        assert_eq!(state.ui.selected, Some(there()));
    }

    #[test]
    fn a_removal_after_a_cancel_shows_no_error() {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();
        play(&mut state, &mut drafts, Some(Method::SessionsImportWrite));
        cancel(&mut state);
        state.machines.remove(SERVER);

        let left = play(&mut state, &mut drafts, None);

        assert_eq!(left, [Method::SessionsExportEnd]);
        assert!(errors(&state).is_empty());
    }

    /// The daemon's event that the agent closed comes before its answer to the export's end, and
    /// the app then forgets the agent.
    #[test]
    fn the_draft_and_the_selection_go_along_before_the_agent_closes_here() {
        let mut state = state(RelocateAction::Move);
        let mut first = summary(3, AgentStatus::Idle);
        first.title = "Another one".to_owned();
        state.agents.insert(first.id, AgentEntry::new(first));
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent()).text = "Then the checkout".to_owned();
        play(&mut state, &mut drafts, Some(Method::SessionsExportEnd));
        let run = state.transfer.as_ref().unwrap().id;

        let removed = EventRecord {
            seq: Seq::new(1),
            event: Event::AgentRemoved { agent: agent() },
        };
        apply::apply(&mut state, &mut drafts, removed, MachineId::of(agent()));
        answered(&mut state, &mut drafts, run, Ok(ResponseBody::Done));

        assert_eq!(drafts.draft(there()).unwrap().text, "Then the checkout");
        assert_eq!(state.ui.selected, Some(there()));
        assert!(state.transfer.is_none() && errors(&state).is_empty());
    }

    #[test]
    fn a_move_leaves_an_agent_selected_meanwhile_on_screen() {
        let mut state = state(RelocateAction::Move);
        let other = summary(3, AgentStatus::Idle);
        let other_id = other.id;
        state.agents.insert(other_id, AgentEntry::new(other));
        let mut drafts = Drafts::default();
        play(&mut state, &mut drafts, Some(Method::SessionsExportRead));
        actions::select_agent(&mut state, other_id);
        let run = state.transfer.as_ref().unwrap().id;
        let chunk = ResponseBody::TransferChunk {
            data: Base64::encode(b"xxxx"),
        };
        answered(&mut state, &mut drafts, run, Ok(chunk));

        play(&mut state, &mut drafts, None);

        assert_eq!(state.ui.selected, Some(other_id));
    }

    /// The agent closes mid-way, as from another window: its export ends, and a note says so.
    #[test]
    fn an_agent_closed_mid_way_ends_the_transfer() {
        let mut state = state(RelocateAction::Move);
        let mut drafts = Drafts::default();
        play(&mut state, &mut drafts, Some(Method::SessionsExportRead));
        let run = state.transfer.as_ref().unwrap().id;
        let removed = EventRecord {
            seq: Seq::new(1),
            event: Event::AgentRemoved { agent: agent() },
        };
        apply::apply(&mut state, &mut drafts, removed, MachineId::of(agent()));

        let ended = Err(refused("the transfer ended: start it again"));
        answered(&mut state, &mut drafts, run, ended);
        let left = play(&mut state, &mut drafts, None);

        assert_eq!(
            left,
            [Method::SessionsImportCancel, Method::SessionsExportEnd]
        );
        assert_eq!(errors(&state).len(), 1);
    }

    #[test]
    fn a_connection_lost_as_the_conversation_arrives_says_it_may_run_there() {
        let lost = |unanswered| {
            let mut state = state(RelocateAction::Move);
            let mut drafts = Drafts::default();
            play(&mut state, &mut drafts, Some(Method::SessionsImportFinish));
            let run = state.transfer.as_ref().unwrap().id;
            let failed = Failed {
                message: "the connection closed".to_owned(),
                unanswered,
            };
            answered(&mut state, &mut drafts, run, Err(failed));
            play(&mut state, &mut drafts, None);
            errors(&state)[0].clone()
        };

        assert!(lost(true).contains("it may run on the other machine too"));
        assert!(!lost(false).contains("too"));
    }

    /// Another agent's page opened meanwhile, which the end of the transfer leaves alone.
    #[test]
    fn the_end_of_a_transfer_leaves_another_page_open() {
        for fails in [false, true] {
            let mut state = state(RelocateAction::Move);
            let mut other = summary(3, AgentStatus::Idle);
            other.session = Some(SessionId::new("session-3".to_owned()));
            let other_id = other.id;
            state.agents.insert(other_id, AgentEntry::new(other));
            let mut drafts = Drafts::default();
            state.next_relocate = FormId::default().after();
            play(&mut state, &mut drafts, Some(Method::SessionsImportFinish));
            let run = state.transfer.as_ref().unwrap().id;
            relocate::open(&mut state, &mut drafts, other_id, RelocateAction::Fork);
            let open = state.ui.pages.relocate(other_id).cloned();
            assert!(open.is_some());

            let result = if fails {
                Err(refused("the disk is full"))
            } else {
                Ok(ResponseBody::AgentStarted { agent: there() })
            };
            answered(&mut state, &mut drafts, run, result);
            play(&mut state, &mut drafts, None);

            assert_eq!(state.ui.pages.relocate(other_id).cloned(), open);
            assert_eq!(errors(&state).len(), usize::from(fails));
        }
    }

    #[test]
    fn a_fork_keeps_the_draft_here_and_opens() {
        let mut state = state(RelocateAction::Fork);
        let mut drafts = Drafts::default();
        let to = state.transfer.as_ref().unwrap().destination();
        relocate::reopen(&mut state, &mut drafts, &to);
        drafts.draft_mut(agent()).text = "Then the checkout".to_owned();

        play(&mut state, &mut drafts, None);

        assert_eq!(state.ui.selected, Some(there()));
        assert_eq!(
            state.went_on,
            Some(WentOn {
                from: agent(),
                to: there()
            })
        );
        assert_eq!(drafts.draft(agent()).unwrap().text, "Then the checkout");
        assert!(drafts.draft(there()).is_none());
    }

    /// The source stays on screen, and a note says where the fork went.
    #[test]
    fn a_fork_that_arrives_out_of_sight_opens_nothing() {
        let mut state = state(RelocateAction::Fork);
        let mut drafts = Drafts::default();

        play(&mut state, &mut drafts, None);

        assert_eq!(state.ui.selected, Some(agent()));
        assert_eq!(state.went_on, None);
        let notes: Vec<&str> = state
            .ui
            .errors
            .iter()
            .map(|note| note.text.as_str())
            .collect();
        assert_eq!(notes, ["Forked to devbox, …/work"]);
    }
}
