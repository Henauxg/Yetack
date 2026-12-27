//! An agent's conversation in another working folder or profile of this machine: `agent.fork`
//! starts a new agent there on a copy of it, and `agent.change_folder` moves the agent there.
//!
//! Claude Code takes the session file of the folder it starts in before any other, so both copy
//! the session to that project first ([`session_copy`]). A session file can be hundreds of
//! megabytes: the copy runs in a blocking task, and the hub carries on when its result comes back
//! as a [`HubInput`].
//!
//! Codex keeps the threads of all folders together: within a profile a move copies nothing, and
//! Codex forks the thread itself ([`ProfileThreads`]), before the fork's agent starts.
//!
//! So does the program of an ACP profile ([`acp::helper`]), in the conversation's own folder and
//! profile alone. Its agents do not move: a program may take a conversation up in another folder,
//! and go on working in the old one.
//!
//! A move goes stop, copy, start, then set the original aside. Until the agent's program answers
//! in the new place, a failure takes the agent back to the old one, whose files are untouched.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use cockpit_protocol::{
    AgentId, ByteCount, Effort, ErrorBody, ErrorCode, HarnessKind, MAX_TITLE_CHARS, Mark,
    MemoryCopy, MoveProgress, MoveStep, PermissionMode, PlaceParams, Position, ProfileId,
    ResponseBody, ServerMessage, SessionId, TransferAction, TransferId,
};
use tokio::sync::mpsc;
use tokio::time;

use crate::harness::ChosenOption;
use crate::harness::acp::{self, AcpCommand};
use crate::harness::claude::InterruptedTurn;
use crate::harness::codex::copy_record::{self, CopyRecord, RecordedCopy};
use crate::harness::codex::thread_files;
use crate::harness::codex::threads::{
    ProfileThreads, TakenCopy, TakenThread, ThenOpen, ThreadCopy,
};
use crate::hub::agents::respond;
use crate::hub::input::{HubInput, Reply};
use crate::hub::model_servers::holds_messages;
use crate::hub::start::{AfterStart, FolderRequest, Opening};
use crate::hub::state::{CLIENT_QUEUE, Hub};
use crate::hub::transfers::{self, Arrival, Leaving};
use crate::hub::{errors, state};
use crate::session_copy::{
    self, COPY_TIME, Copied, CopyCount, CopyError, CopyTicket, Placed, SessionPlace, SideFiles,
    Source,
};
use crate::sessions::{self, SessionPast};
use crate::store::{AgentRecord, ResumeAs, TakenUp};
use crate::{harness, project_memory};

/// Added to the title of a fork.
const FORK_TITLE_SUFFIX: &str = " (fork)";
/// Why an original stays where it was.
pub(super) const USED_HERE: &str = "another agent has the conversation there";
/// Why a conversation does not go to a profile of another program.
pub(super) const OTHER_PROGRAM: &str =
    "this conversation belongs to another program than the profile's";
/// Why an ACP agent does not move.
const ACP_STAYS: &str = "Yetack does not move an ACP agent: its program may take the conversation up in the new folder, and go on working in the old one";
/// Why a fork of an ACP agent goes nowhere else.
const ACP_FORKS_HERE: &str =
    "an ACP agent's program forks a conversation only in its own folder and profile";
/// The least time between two progresses of a copy.
const PROGRESS_SPACING: Duration = Duration::from_millis(250);
/// How long Codex and the files of a thread may take for a fork or a move on this machine, which
/// waits for no other machine.
const THREAD_COPY_TIME: Duration = Duration::from_secs(600);

/// The steps of a fork or a move on this machine, which each of its progresses names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MovePlan {
    agent: AgentId,
    action: TransferAction,
    steps: Vec<MoveStep>,
}

impl MovePlan {
    /// The progress at `step`, which joins the steps when it was not planned.
    fn at(&self, step: MoveStep, bytes: Option<ByteCount>) -> MoveProgress {
        let mut plan = self.clone();
        plan.add(step);
        MoveProgress {
            agent: self.agent,
            action: self.action,
            steps: plan.steps,
            step,
            bytes,
        }
    }

    /// Plans `step` in its place, unless it is planned already.
    fn add(&mut self, step: MoveStep) {
        if self.steps.contains(&step) {
            return;
        }
        let rank = |step: MoveStep| match step {
            MoveStep::Stop => 0,
            MoveStep::Copy => 1,
            MoveStep::Start => 2,
            MoveStep::SetAside => 3,
        };
        let at = self
            .steps
            .iter()
            .position(|planned| rank(*planned) > rank(step))
            .unwrap_or(self.steps.len());
        self.steps.insert(at, step);
    }
}

/// Work on a conversation's files or by its program, for its task.
pub(super) type Work<T, E = String> = Pin<Box<dyn Future<Output = Result<T, E>> + Send>>;

/// Where on this machine a conversation is, or goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) folder: PathBuf,
    pub(crate) profile: ProfileId,
    /// The profile's.
    pub(crate) harness: HarnessKind,
}

impl Place {
    pub(super) fn of(record: &AgentRecord) -> Self {
        Self {
            folder: record.folder.clone(),
            profile: record.profile,
            harness: record.harness,
        }
    }

    /// Whether both have their sessions in the same files: those of a Claude Code project, or
    /// those of a profile of another program.
    pub(super) fn shares_files(&self, other: &Self) -> bool {
        self.profile == other.profile
            && match self.harness {
                HarnessKind::ClaudeCode => {
                    sessions::project_name(&self.folder) == sessions::project_name(&other.folder)
                }
                HarnessKind::Codex | HarnessKind::Acp => true,
            }
    }
}

/// Where the request sends the conversation, before its folder is resolved.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Target {
    agent: AgentId,
    /// The agent's own when `None`.
    profile: Option<ProfileId>,
    memory: MemoryCopy,
}

impl Target {
    fn of(params: &PlaceParams) -> Self {
        Self {
            agent: params.agent,
            profile: params.profile,
            memory: params.memory,
        }
    }

    /// The agent's own profile, without the memory.
    #[cfg(test)]
    pub(super) fn here(agent: AgentId) -> Self {
        Self {
            agent,
            profile: None,
            memory: MemoryCopy::Leave,
        }
    }
}

/// What a fork takes from the agent it forks, read before the copy, so that it still starts if
/// that agent closes meanwhile.
pub(crate) struct ForkOf {
    title: String,
    /// The original's place, which holds the session.
    from: Place,
    to: Place,
    session: SessionId,
    model: Option<String>,
    effort: Option<Effort>,
    mode: Option<PermissionMode>,
    options: Vec<ChosenOption>,
    plan: MovePlan,
}

/// A fork whose copy of the session is under way.
pub(crate) struct ForkCopy {
    from: Place,
    to: Place,
    session: SessionId,
}

impl ForkCopy {
    fn of(fork: &ForkOf) -> Self {
        Self {
            from: fork.from.clone(),
            to: fork.to.clone(),
            session: fork.session.clone(),
        }
    }

    fn is_of(&self, fork: &ForkOf) -> bool {
        self.from == fork.from && self.to == fork.to && self.session == fork.session
    }
}

/// What a fork starts from.
pub(crate) enum ForkCopied {
    /// Claude Code forks the session as the fork's agent starts, from the copy.
    Claude {
        past: SessionPast,
        /// `None` when the fork reads its source's own file.
        placed: Option<Placed>,
    },
    /// Codex has made the fork already.
    Thread(SessionId),
    /// The program of an ACP profile has made the fork already.
    Session(SessionId),
}

/// Another agent that needs a session's file in a Claude Code project, which a copy of the
/// session there would replace.
enum FileUser {
    /// A fork that waits there for its first message, or whose copy goes there.
    WaitingFork,
    HasSession,
    /// An agent of the session that moves there, or left a file there that goes.
    Moving,
}

impl FileUser {
    fn refuses_fork(&self, harness: HarnessKind) -> &'static str {
        match (harness, self) {
            (HarnessKind::ClaudeCode, Self::WaitingFork) => {
                "a fork of this agent already waits for its first message in that folder: send it one, or close it, before forking there again"
            }
            (HarnessKind::ClaudeCode, Self::HasSession) => {
                "the agent this fork copies is in that folder: fork that agent there instead"
            }
            (HarnessKind::ClaudeCode, Self::Moving) => {
                "the agent with this session moves to that folder: wait for the move to end"
            }
            (HarnessKind::Codex | HarnessKind::Acp, Self::WaitingFork) => {
                "a fork of this agent is on its way to that profile: wait for it to start"
            }
            (HarnessKind::Codex | HarnessKind::Acp, Self::HasSession) => {
                "another agent has this conversation in that profile: fork that agent instead"
            }
            (HarnessKind::Codex | HarnessKind::Acp, Self::Moving) => {
                "this conversation moves to or from that profile: wait for the move to end"
            }
        }
    }

    fn refuses_move(&self, harness: HarnessKind) -> &'static str {
        match (harness, self) {
            (_, Self::HasSession) => "another agent has this conversation there: close it first",
            (HarnessKind::ClaudeCode, Self::Moving) => {
                "this conversation moves to or from that folder: wait for the move to end"
            }
            (HarnessKind::ClaudeCode, Self::WaitingFork) => {
                "a fork of this agent waits for its first message in that folder: send it one, or close it, before moving this agent there"
            }
            (HarnessKind::Codex | HarnessKind::Acp, Self::Moving) => {
                "this conversation moves to or from that profile: wait for the move to end"
            }
            (HarnessKind::Codex | HarnessKind::Acp, Self::WaitingFork) => {
                "a fork of this agent is on its way: wait for it to start"
            }
        }
    }
}

/// Why an agent does not move while a fork needs the session's files where they are.
pub(super) fn waiting_fork_here(harness: HarnessKind) -> ErrorBody {
    let refused = match harness {
        HarnessKind::ClaudeCode => {
            "a fork of this agent waits for its first message in this agent's folder: send it one, or close it, before moving this agent"
        }
        HarnessKind::Codex | HarnessKind::Acp => {
            "a fork of this agent is on its way: wait for it to start before moving this agent"
        }
    };
    errors::invalid(refused.to_owned())
}

/// A session's file that a task takes out of its place: until it is gone, no copy of the session
/// goes there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Clearing {
    pub(crate) session: SessionId,
    pub(crate) place: Place,
}

/// A session a fork or a transfer put in its place, until its agent runs there.
pub(crate) struct PlacedCopy {
    pub(crate) there: Clearing,
    pub(crate) placed: PlacedSession,
}

pub(crate) enum PlacedSession {
    Claude(Placed),
    Thread(TakenCopy),
    /// A thread that Codex made by forking another.
    ForkedThread,
}

impl PlacedSession {
    /// The session stays there from now on, whatever becomes of the daemon.
    pub(super) fn keep(&self) {
        if let Self::Thread(copy) = self {
            copy.keep();
        }
    }
}

/// What a move did with the conversation's files.
pub(crate) enum MovedFiles {
    /// They serve the new place from where they are.
    Stayed,
    Claude(Copied),
    Thread(TakenCopy),
}

impl MovedFiles {
    fn into_placed(self) -> Option<PlacedSession> {
        match self {
            Self::Stayed => None,
            Self::Claude(copied) => copied.placed.map(PlacedSession::Claude),
            Self::Thread(placed) => Some(PlacedSession::Thread(placed)),
        }
    }

    /// The copy stays from now on, whatever becomes of the daemon.
    fn keep(&self) {
        if let Self::Thread(copy) = self {
            copy.keep();
        }
    }

    /// The original a copy left behind.
    fn into_original(self) -> Option<Original> {
        match self {
            Self::Stayed => None,
            Self::Claude(copied) => copied
                .placed
                .is_some()
                .then_some(Original::Claude(copied.source)),
            Self::Thread(_) => Some(Original::Thread),
        }
    }
}

/// A conversation's original, once a copy of it runs elsewhere.
enum Original {
    /// Its session file.
    Claude(PathBuf),
    /// The thread in the profile it left.
    Thread,
}

/// What the agent did before its move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BeforeMove {
    /// It ran, and runs again after the move.
    Running,
    Stopped,
}

/// A move under way. The agent does not resume meanwhile.
pub(crate) struct PendingMove {
    /// `None` for another machine.
    to: Option<Place>,
    memory: MemoryCopy,
    stage: MoveStage,
    /// `None` for another machine, whose progress the app follows itself.
    plan: Option<MovePlan>,
}

impl PendingMove {
    pub(super) fn leaving(stage: MoveStage) -> Self {
        Self {
            to: None,
            memory: MemoryCopy::Leave,
            stage,
            plan: None,
        }
    }

    /// Whether the agent's process ends before it moves: what it is sent is lost.
    pub(super) fn is_stopping(&self) -> bool {
        matches!(
            self.stage,
            MoveStage::Stopping { .. } | MoveStage::StoppingToLeave(_)
        )
    }

    /// Whether the agent has to go for a transfer that is cancelled.
    pub(super) fn lands(&self, transfer: TransferId) -> bool {
        matches!(&self.stage, MoveStage::Landing { arrival, .. } if arrival.transfer == transfer)
    }

    /// Whether the agent came from another machine, which takes it back until Claude Code answers
    /// here.
    pub(super) fn is_landing(&self) -> bool {
        matches!(self.stage, MoveStage::Landing { .. })
    }

    /// Whether nobody waits any more for an agent from another machine: the app lost its
    /// connection, and takes the agent back there.
    fn is_given_up(&self) -> bool {
        match &self.stage {
            MoveStage::Landing { replies, .. } => replies.iter().all(Reply::is_closed),
            _ => false,
        }
    }

    /// Where the agent goes back to unless Claude Code answers.
    pub(super) fn goes_back_to(&self) -> Option<&Place> {
        match &self.stage {
            MoveStage::Arriving { from, .. } => Some(from),
            _ => None,
        }
    }

    fn uses_profile(&self, profile: ProfileId) -> bool {
        let places = self.to.iter().chain(self.goes_back_to());
        places.into_iter().any(|place| place.profile == profile)
    }

    /// Whether the agent leaves for another machine.
    pub(super) fn is_leaving(&self) -> bool {
        matches!(
            self.stage,
            MoveStage::StoppingToLeave(_) | MoveStage::Leaving
        )
    }
}

pub(super) enum MoveStage {
    /// The agent's process ends, which ends the session file.
    Stopping { reply: Reply },
    /// The session is copied. The copy's result carries the reply.
    Copying,
    /// The agent starts in its new place, until Claude Code answers there.
    Arriving {
        from: Place,
        copied: MovedFiles,
        /// Why the agent goes back, once its process has ended.
        failed: Option<ErrorBody>,
        reply: Reply,
    },
    /// The agent's process ends before its conversation goes to another machine.
    StoppingToLeave(Leaving),
    /// The conversation goes to another machine.
    Leaving,
    /// An agent that came from another machine, until Claude Code answers.
    Landing {
        arrival: Arrival,
        failed: Option<ErrorBody>,
        replies: Vec<Reply>,
    },
}

/// What a copy needs, read from the hub before it leaves for its task.
struct CopyJob {
    session: SessionId,
    from: SessionPlace,
    to: SessionPlace,
    memory: MemoryCopy,
    source: Source,
    aside: PathBuf,
}

impl CopyJob {
    /// Copies the memory, which only adds files, then the session.
    fn run(&self, ticket: &CopyTicket, count: &CopyCount) -> Result<Copied, CopyError> {
        if self.memory == MemoryCopy::Copy {
            project_memory::copy(&self.from, &self.to, ticket).map_err(|source| CopyError::Io {
                what: "copy the project's memory",
                source,
            })?;
        }
        session_copy::copy(
            &self.session,
            &self.from,
            &self.to,
            self.source,
            &self.aside,
            ticket,
            count,
        )
    }
}

/// Runs `copy`, and sends the hub the progress of `count` a few times a second meanwhile.
async fn reporting<T>(
    copy: impl Future<Output = T>,
    count: CopyCount,
    plan: MovePlan,
    inputs: mpsc::Sender<HubInput>,
) -> T {
    let mut copy = std::pin::pin!(copy);
    // A progress that finds the hub busy is skipped: the next tick says more.
    let mut sent = None;
    let mut send = || {
        let bytes = count.bytes();
        if bytes.is_some() && bytes != sent {
            let progress = plan.at(MoveStep::Copy, bytes);
            if inputs.try_send(HubInput::CopyProgress(progress)).is_ok() {
                sent = bytes;
            }
        }
    };
    let mut ticks = time::interval(PROGRESS_SPACING);
    ticks.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            done = &mut copy => {
                send();
                return done;
            }
            _ = ticks.tick() => send(),
        }
    }
}

/// Runs `work`, a copy of a session, within [`COPY_TIME`].
async fn copy_in_time<T: Send + 'static>(
    work: impl FnOnce(&CopyTicket) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    session_copy::in_time(COPY_TIME, work, |error| format!("the copy failed: {error}")).await
}

impl Hub {
    /// Tells every client the step a fork or a move starts.
    fn report(&mut self, plan: &MovePlan, step: MoveStep) {
        let progress = ServerMessage::MoveProgress(plan.at(step, None));
        self.clients.send_unnumbered(&progress, 0);
    }

    /// Tells every client how far a copy is. A client whose queue is half full misses it, as it
    /// does a terminal's output, but for the last one: the app then says what comes next.
    pub(super) fn copy_progress(&mut self, progress: MoveProgress) {
        let is_last = progress
            .bytes
            .is_some_and(|bytes| bytes.done >= bytes.total);
        let spare = if is_last { 0 } else { CLIENT_QUEUE / 2 };
        self.clients
            .send_unnumbered(&ServerMessage::MoveProgress(progress), spare);
    }

    /// Resolves the fork's folder off the hub, then forks in [`Hub::fork_to`].
    pub(super) fn fork(&self, params: PlaceParams, reply: Reply) {
        let request = FolderRequest::Fork(Target::of(&params));
        self.resolve_folder(params.folder, request, reply);
    }

    /// Makes what the fork starts from in `folder`, resolved from the request's folder, in a task.
    pub(super) fn fork_to(&mut self, target: Target, folder: PathBuf, reply: Reply) {
        let prepared = self.fork_of(target, folder).and_then(|fork| {
            let work = match fork.from.harness {
                HarnessKind::ClaudeCode => self.copy_for_fork(&fork, target.memory)?,
                HarnessKind::Codex => self.fork_thread(&fork)?,
                HarnessKind::Acp => self.fork_session(&fork)?,
            };
            Ok((fork, work))
        });
        let (fork, work) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => return respond(reply, Err(error)),
        };
        self.fork_copies.push(ForkCopy::of(&fork));
        if let Some(first) = fork.plan.steps.first() {
            self.report(&fork.plan, *first);
        }
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let input = HubInput::ForkCopied {
                copied: work.await,
                fork: Box::new(fork),
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::ForkCopied { reply, .. } = unsent.0
            {
                respond(reply, Err(errors::stopping()));
            }
        });
    }

    /// Copies the session of Claude Code to the fork's place, and reads its transcript there.
    fn copy_for_fork(
        &self,
        fork: &ForkOf,
        memory: MemoryCopy,
    ) -> Result<Work<ForkCopied>, ErrorBody> {
        let job = self.copy_job(&fork.session, &fork.from, &fork.to, memory, Source::Live)?;
        let count = CopyCount::default();
        let counted = count.clone();
        let copy = copy_in_time(move |ticket| {
            let copied = job
                .run(ticket, &counted)
                .map_err(|error| errors::chain(&error))?;
            let past = sessions::past_of(copied.file(), &job.to.folder, &job.session);
            Ok(ForkCopied::Claude {
                past,
                placed: copied.placed,
            })
        });
        let plan = fork.plan.clone();
        Ok(Box::pin(reporting(copy, count, plan, self.inputs.clone())))
    }

    /// Has Codex fork the thread, so that the fork's agent has a thread of its own from its start
    /// on, and a restart of the daemon makes no second fork. In another profile, Codex forks a copy
    /// of the thread.
    fn fork_thread(&self, fork: &ForkOf) -> Result<Work<ForkCopied>, ErrorBody> {
        let from = self.threads_of(fork.from.profile)?;
        let to = self.threads_of(fork.to.profile)?;
        let (session, folder) = (fork.session.clone(), fork.to.folder.clone());
        let name = fork.title.clone();
        let copy = self.thread_copy(
            &session,
            &fork.to,
            Source::Live,
            ThenOpen::Fork { name: name.clone() },
            THREAD_COPY_TIME,
        );
        let count = CopyCount::default();
        let counted = count.clone();
        let forking = async move {
            if from.shares_threads(&to).await {
                let forked = to.fork(&session, &folder, &name).await;
                return forked
                    .map(ForkCopied::Thread)
                    .map_err(|error| errors::chain(&error));
            }
            match take_thread(&from, &to, copy, counted).await? {
                TakenThread::Fork(fork) => Ok(ForkCopied::Thread(fork)),
                TakenThread::Same(_) => Err("Codex made no fork".to_owned()),
            }
        };
        let plan = fork.plan.clone();
        Ok(Box::pin(reporting(
            forking,
            count,
            plan,
            self.inputs.clone(),
        )))
    }

    /// Has the program of the ACP profile fork the session, in a run of its own that ends before
    /// the fork's agent starts. The copy stays among the program's past sessions when that agent
    /// does not start.
    fn fork_session(&self, fork: &ForkOf) -> Result<Work<ForkCopied>, ErrorBody> {
        let folder = fork.to.folder.clone();
        let command = AcpCommand {
            folder: folder.clone(),
            ..self.acp_helper_command(&self.profile(fork.to.profile)?)?
        };
        let session = fork.session.clone();
        let probes = Arc::clone(&self.harness_probes);
        Ok(Box::pin(async move {
            let permit = probes.acquire_owned().await;
            let _permit = permit.map_err(|_| errors::stopping().message)?;
            let forked = acp::helper::fork_session(command, &session, folder).await;
            forked
                .map(ForkCopied::Session)
                .map_err(|error| error.to_string())
        }))
    }

    /// Copies a thread and its ancestors to the profile it moves to.
    fn move_thread(
        &self,
        session: &SessionId,
        title: String,
        from: &Place,
        to: &Place,
        count: CopyCount,
    ) -> Result<Work<MovedFiles>, ErrorBody> {
        let then = ThenOpen::Same { name: title };
        let copy = self.thread_copy(session, to, Source::Ended, then, THREAD_COPY_TIME);
        let from = self.threads_of(from.profile)?;
        let to = self.threads_of(to.profile)?;
        Ok(Box::pin(async move {
            if from.shares_threads(&to).await {
                return Ok(MovedFiles::Stayed);
            }
            match take_thread(&from, &to, copy, count).await? {
                TakenThread::Same(placed) => Ok(MovedFiles::Thread(placed)),
                TakenThread::Fork(_) => Err("Codex made a fork".to_owned()),
            }
        }))
    }

    pub(super) fn thread_copy(
        &self,
        session: &SessionId,
        to: &Place,
        source: Source,
        then: ThenOpen,
        limit: Duration,
    ) -> ThreadCopy {
        ThreadCopy {
            thread: session.clone(),
            source,
            used: self.sessions_used_in(to.profile),
            aside: self.state.set_aside(),
            folder: to.folder.clone(),
            then,
            deadline: time::Instant::now() + limit,
        }
    }

    /// The sessions of the profile's agents.
    fn sessions_used_in(&self, profile: ProfileId) -> HashSet<SessionId> {
        let listed = self.agents.values().map(|agent| &agent.record);
        let starting = self.new_agents.values().map(|starting| &starting.record);
        let there = listed.chain(starting);
        let there = there.filter(|record| record.profile == profile);
        there.filter_map(|record| record.session.clone()).collect()
    }

    /// The threads that a Codex profile keeps.
    pub(super) fn threads_of(&self, profile: ProfileId) -> Result<ProfileThreads, ErrorBody> {
        let refusal = "only Codex has threads";
        Ok(ProfileThreads {
            profile,
            server: self.codex_server_of(profile, refusal)?,
            start_in: self.home.clone(),
            copies: Arc::clone(&self.thread_copies),
            records: self.state.thread_copies(),
        })
    }

    /// The place `folder` of `profile`, for a conversation of `from`, whose program is the only
    /// one that reads it.
    fn place_for(
        &self,
        from: &Place,
        folder: PathBuf,
        profile: Option<ProfileId>,
    ) -> Result<Place, ErrorBody> {
        let profile = profile.unwrap_or(from.profile);
        let harness = self.profile(profile)?.harness;
        if harness != from.harness {
            return Err(errors::unsupported(OTHER_PROGRAM.to_owned()));
        }
        Ok(Place {
            folder,
            profile,
            harness,
        })
    }

    fn copy_job(
        &self,
        session: &SessionId,
        from: &Place,
        to: &Place,
        memory: MemoryCopy,
        source: Source,
    ) -> Result<CopyJob, ErrorBody> {
        Ok(CopyJob {
            session: session.clone(),
            from: self.session_place(from)?,
            to: self.session_place(to)?,
            memory,
            source,
            aside: self.state.set_aside(),
        })
    }

    pub(super) fn session_place(&self, place: &Place) -> Result<SessionPlace, ErrorBody> {
        Ok(SessionPlace {
            claude_folder: self.claude_profile(place.profile)?.folder,
            folder: place.folder.clone(),
        })
    }

    fn fork_of(&self, target: Target, folder: PathBuf) -> Result<ForkOf, ErrorBody> {
        let id = target.agent;
        let agent = self.agent(id)?;
        let record = &agent.record;
        let session = record
            .session
            .clone()
            .ok_or_else(|| errors::no_session(id))?;
        let from = Place::of(record);
        let to = self.place_for(&from, folder, target.profile)?;
        if from.harness == HarnessKind::Acp && to != from {
            return Err(errors::unsupported(ACP_FORKS_HERE.to_owned()));
        }
        // Its session file is the one it copies: copied into another project, it would replace
        // the session file there, its source's own once the source has left.
        if record.resume_as == ResumeAs::Fork && !to.shares_files(&from) {
            return Err(errors::invalid(
                "send the fork a message before forking it into another folder or profile"
                    .to_owned(),
            ));
        }
        // The other programs fork a conversation in its own profile as often as asked.
        let forks_in_place = to.harness != HarnessKind::ClaudeCode && to.shares_files(&from);
        if !forks_in_place && let Some(user) = self.file_user(&session, &to, Some(id)) {
            let refused = user.refuses_fork(to.harness);
            return Err(errors::invalid(refused.to_owned()));
        }
        // The move sets aside the file the fork would copy.
        if agent.moving.is_some() {
            return Err(errors::agent_working(id));
        }
        // A fork into its source's own project copies nothing, unless the session's file is in
        // another project.
        let steps = if to.shares_files(&from) {
            vec![MoveStep::Start]
        } else {
            vec![MoveStep::Copy, MoveStep::Start]
        };
        let plan = MovePlan {
            agent: id,
            action: TransferAction::Fork,
            steps,
        };
        Ok(ForkOf {
            title: fork_title(&record.title),
            from,
            to,
            session,
            model: record.model.clone(),
            effort: record.effort,
            mode: record.mode,
            options: record.options.clone(),
            plan,
        })
    }

    /// The session is in the fork's place: the fork starts there, and goes on top of the list
    /// once its program runs.
    pub(super) fn fork_copied(
        &mut self,
        mut fork: ForkOf,
        copied: Result<ForkCopied, String>,
        reply: Reply,
    ) {
        if let Some(index) = self.fork_copies.iter().position(|copy| copy.is_of(&fork)) {
            self.fork_copies.swap_remove(index);
        }
        let copied = match copied {
            Ok(copied) => copied,
            Err(error) => {
                return respond(reply, Err(cannot("fork the conversation", error)));
            }
        };
        let (session, past, placed, resume_as) = match copied {
            ForkCopied::Claude { past, placed } => {
                // A fork into its source's own project copies the session's file when it is in
                // another project.
                if placed.is_some() {
                    fork.plan.add(MoveStep::Copy);
                }
                let placed = placed.map(PlacedSession::Claude);
                (fork.session, past, placed, ResumeAs::Fork)
            }
            ForkCopied::Thread(thread) => (
                thread,
                SessionPast::kept_by_program(),
                Some(PlacedSession::ForkedThread),
                ResumeAs::Same,
            ),
            ForkCopied::Session(session) => {
                if self.file_user(&session, &fork.to, None).is_some() {
                    let error = "its program gave the fork the conversation of another agent";
                    let error = cannot("fork the conversation", error.to_owned());
                    return respond(reply, Err(error));
                }
                let past = SessionPast::kept_by_program();
                (session, past, None, ResumeAs::Same)
            }
        };
        self.report(&fork.plan, MoveStep::Start);
        let has_own_session = resume_as == ResumeAs::Same;
        let copy = placed.map(|placed| PlacedCopy {
            there: Clearing {
                session: session.clone(),
                place: fork.to.clone(),
            },
            placed,
        });
        let record = AgentRecord {
            id: self.next_agent,
            title: fork.title,
            folder: fork.to.folder,
            session: Some(session),
            model: fork.model,
            effort: fork.effort,
            mode: fork.mode,
            running: true,
            started_at: state::now(),
            past: past.file,
            position: Position::default(),
            process: None,
            profile: fork.to.profile,
            harness: fork.to.harness,
            mark: Mark::Unmarked,
            resume_as,
            task: None,
            named: has_own_session,
            taken_up: has_own_session.then_some(TakenUp::ToShow),
            options: fork.options,
            subagent_calls: Vec::new(),
        };
        self.start_new_agent(record, Some(past.items), Opening::Fork(copy), reply);
    }

    /// Resolves the new folder off the hub, then moves the agent in [`Hub::move_to`].
    pub(super) fn change_folder(&self, params: PlaceParams, reply: Reply) {
        let request = FolderRequest::Move(Target::of(&params));
        self.resolve_folder(params.folder, request, reply);
    }

    /// Moves the agent to `folder`, resolved from the request's, at once when it is exited, or
    /// once its process exits: closing its stdin lets `claude` end the session file first.
    pub(super) fn move_to(&mut self, target: Target, folder: PathBuf, reply: Reply) {
        let id = target.agent;
        let to = match self.move_target(target, folder) {
            Ok(Some(to)) => to,
            Ok(None) => return respond(reply, Ok(ResponseBody::Done)),
            Err(error) => return respond(reply, Err(error)),
        };
        let Some(agent) = self.agents.get_mut(&id) else {
            return respond(reply, Err(errors::agent_not_found(id)));
        };
        // A stopped agent stays stopped: nothing stops, and nothing starts.
        let runs = agent.process.is_some();
        let copies = !keeps_threads(&Place::of(&agent.record), &to);
        let steps = [
            (runs, MoveStep::Stop),
            (copies, MoveStep::Copy),
            (runs, MoveStep::Start),
            (copies, MoveStep::SetAside),
        ];
        let steps = steps
            .into_iter()
            .filter_map(|(planned, step)| planned.then_some(step))
            .collect();
        let plan = MovePlan {
            agent: id,
            action: TransferAction::Move,
            steps,
        };
        let pending = |stage, plan| PendingMove {
            to: Some(to),
            memory: target.memory,
            stage,
            plan: Some(plan),
        };
        match &agent.process {
            Some(process) => {
                process.stop();
                agent.moving = Some(pending(MoveStage::Stopping { reply }, plan.clone()));
                self.report(&plan, MoveStep::Stop);
            }
            None => {
                agent.moving = Some(pending(MoveStage::Copying, plan));
                self.copy_for_move(id, BeforeMove::Stopped, reply);
            }
        }
    }

    /// The place the agent moves to, or `None` when it already runs there. A move copies the
    /// agent's session there and sets the original aside, so it is refused while another agent
    /// needs either file.
    fn move_target(&self, target: Target, folder: PathBuf) -> Result<Option<Place>, ErrorBody> {
        let id = target.agent;
        let agent = self.agent(id)?;
        let Some(session) = &agent.record.session else {
            return Err(errors::no_session(id));
        };
        // Its session file is the one it forks: in its source's folder, it would replace the
        // source's own.
        if agent.record.resume_as == ResumeAs::Fork {
            return Err(errors::invalid(
                "send the fork a message before moving it".to_owned(),
            ));
        }
        let working = (agent.process.is_some() && agent.view.is_busy()) || holds_messages(agent);
        if agent.moving.is_some() || agent.restarting.is_some() || agent.starting || working {
            return Err(errors::agent_working(id));
        }
        let from = Place::of(&agent.record);
        if from.harness == HarnessKind::Acp {
            return Err(errors::unsupported(ACP_STAYS.to_owned()));
        }
        let to = self.place_for(&from, folder, target.profile)?;
        if let Some(user) = self.file_user(session, &to, Some(id)) {
            let refused = user.refuses_move(to.harness);
            return Err(errors::invalid(refused.to_owned()));
        }
        if !to.shares_files(&from) && self.fork_needs(session, &from, id) {
            return Err(waiting_fork_here(from.harness));
        }
        Ok((to != from).then_some(to))
    }

    /// The agent that needs the files of `session` that `place` uses: an agent there other than
    /// `except`, a fork whose copy goes there, or an agent that moves there, `except` included. A
    /// conversation that comes there from another machine, and a file that leaves the place, count
    /// as one that moves.
    fn file_user(
        &self,
        session: &SessionId,
        place: &Place,
        except: Option<AgentId>,
    ) -> Option<FileUser> {
        if place.harness == HarnessKind::ClaudeCode {
            sessions::project_name(&place.folder)?;
        }
        let of_session = |record: &AgentRecord| record.session.as_ref() == Some(session);
        let listed = self.agents.iter().map(|(id, agent)| (*id, &agent.record));
        let starting = self
            .new_agents
            .iter()
            .map(|(id, starting)| (*id, &starting.record));
        let there = listed.chain(starting).find(|(id, record)| {
            Some(*id) != except && of_session(record) && Place::of(record).shares_files(place)
        });
        if let Some((_, record)) = there {
            return Some(match record.resume_as {
                ResumeAs::Fork => FileUser::WaitingFork,
                ResumeAs::Same => FileUser::HasSession,
            });
        }
        let copying = self
            .fork_copies
            .iter()
            .any(|copy| copy.session == *session && copy.to.shares_files(place));
        if copying {
            return Some(FileUser::WaitingFork);
        }
        let clearing = self
            .clearing
            .iter()
            .any(|clearing| clearing.session == *session && clearing.place.shares_files(place));
        if clearing || self.transfers.comes_to(session, place) {
            return Some(FileUser::Moving);
        }
        let moving = self.agents.values().any(|agent| {
            of_session(&agent.record)
                && agent.moving.as_ref().is_some_and(|pending| {
                    let mut places = pending.to.iter().chain(pending.goes_back_to());
                    places.any(|used| used.shares_files(place))
                })
        });
        moving.then_some(FileUser::Moving)
    }

    /// The agent's process exited: a move that waits for it carries on, and one whose new
    /// `claude` ended before it answered goes back.
    pub(super) fn continue_move(&mut self, id: AgentId) {
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        let Some(mut pending) = agent.moving.take() else {
            return;
        };
        match pending.stage {
            MoveStage::Stopping { reply } => {
                pending.stage = MoveStage::Copying;
                agent.moving = Some(pending);
                self.copy_for_move(id, BeforeMove::Running, reply);
            }
            MoveStage::StoppingToLeave(Leaving { memory, reply }) => {
                agent.moving = Some(PendingMove::leaving(MoveStage::Leaving));
                self.list_export(id, TransferAction::Move, memory, reply);
            }
            MoveStage::Copying | MoveStage::Leaving => agent.moving = Some(pending),
            MoveStage::Landing {
                arrival,
                failed,
                replies,
            } => self.landing_failed(id, arrival, failed, replies),
            MoveStage::Arriving { .. } if !agent.record.running => {
                agent.moving = Some(pending);
                self.move_arrived(id);
            }
            MoveStage::Arriving {
                from,
                copied,
                failed,
                reply,
            } => {
                let error = failed.unwrap_or_else(|| ended_at_start(from.harness));
                self.go_back(id, from, copied, error, reply);
            }
        }
    }

    fn copy_for_move(&mut self, id: AgentId, before: BeforeMove, reply: Reply) {
        let stays = self.agents.get(&id).is_some_and(|agent| {
            let to = agent
                .moving
                .as_ref()
                .and_then(|pending| pending.to.as_ref());
            to.is_some_and(|to| keeps_threads(&Place::of(&agent.record), to))
        });
        if stays {
            return self.move_copied(id, before, None, Ok(MovedFiles::Stayed), reply);
        }
        let count = CopyCount::default();
        let work = self.agent(id).and_then(|agent| {
            let pending = agent
                .moving
                .as_ref()
                .ok_or_else(|| errors::internal("the agent does not move".to_owned()))?;
            let to = pending
                .to
                .as_ref()
                .ok_or_else(|| errors::internal("the agent leaves this machine".to_owned()))?;
            let session = agent
                .record
                .session
                .as_ref()
                .ok_or_else(|| errors::no_session(id))?;
            let from = Place::of(&agent.record);
            if from.harness == HarnessKind::Codex {
                let title = agent.record.title.clone();
                return self.move_thread(session, title, &from, to, count.clone());
            }
            let job = self.copy_job(session, &from, to, pending.memory, Source::Ended)?;
            let counted = count.clone();
            let copy: Work<MovedFiles> = Box::pin(copy_in_time(move |ticket| {
                job.run(ticket, &counted)
                    .map(MovedFiles::Claude)
                    .map_err(|error| errors::chain(&error))
            }));
            Ok(copy)
        });
        let work = match work {
            Ok(work) => work,
            Err(error) => return self.move_copied(id, before, None, Err(error.message), reply),
        };
        let there = self.agents.get(&id).and_then(|agent| {
            Some(Clearing {
                session: agent.record.session.clone()?,
                place: agent.moving.as_ref()?.to.clone()?,
            })
        });
        let plan = self
            .agents
            .get(&id)
            .and_then(|agent| agent.moving.as_ref()?.plan.clone());
        if let Some(plan) = &plan {
            self.report(plan, MoveStep::Copy);
        }
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let copied = match plan {
                Some(plan) => reporting(work, count, plan, inputs.clone()).await,
                None => work.await,
            };
            let input = HubInput::MoveCopied {
                agent: id,
                before,
                there,
                copied,
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::MoveCopied { reply, .. } = unsent.0
            {
                respond(reply, Err(errors::stopping()));
            }
        });
    }

    /// A close came while the conversation was copied: it stays where it was.
    fn copied_after_close(&mut self, there: Option<Clearing>, copied: Result<MovedFiles, String>) {
        if let Some(there) = there
            && let Some(placed) = copied.ok().and_then(MovedFiles::into_placed)
        {
            if self.file_user(&there.session, &there.place, None).is_none() {
                self.take_back(PlacedCopy { there, placed });
            } else {
                placed.keep();
            }
        }
    }

    /// The session is in the new place: the agent takes the place, and runs again if it ran and
    /// no stop came meanwhile. After a failed copy it keeps its place. The answer waits for
    /// Claude Code to answer there.
    pub(super) fn move_copied(
        &mut self,
        id: AgentId,
        before: BeforeMove,
        there: Option<Clearing>,
        copied: Result<MovedFiles, String>,
        reply: Reply,
    ) {
        let Some(agent) = self.agents.get_mut(&id) else {
            self.copied_after_close(there, copied);
            return respond(reply, Err(errors::agent_not_found(id)));
        };
        let Some(PendingMove {
            to: Some(to),
            memory,
            plan,
            ..
        }) = agent.moving.take()
        else {
            return respond(reply, Err(errors::agent_not_found(id)));
        };
        let restart =
            before == BeforeMove::Running && agent.process.is_none() && agent.record.running;
        let copied = match copied {
            Ok(copied) => copied,
            Err(error) => {
                self.save_agents();
                self.publish(id);
                let error = cannot("copy the conversation", error);
                return self.restart_back(id, restart, error, reply);
            }
        };
        let from = Place::of(&agent.record);
        agent.moving = Some(PendingMove {
            to: Some(to.clone()),
            memory,
            stage: MoveStage::Arriving {
                from,
                copied,
                failed: None,
                reply,
            },
            plan: plan.clone(),
        });
        self.set_place(id, to);
        if restart {
            if let Some(plan) = &plan {
                self.report(plan, MoveStep::Start);
            }
            self.start_process(id, InterruptedTurn::Leave, AfterStart::Arrive);
        } else {
            self.move_arrived(id);
        }
    }

    /// The agent that came from another machine runs, and its request waits for Claude Code.
    pub(super) fn await_arrival(
        &mut self,
        id: AgentId,
        arrival: Arrival,
        reply: Reply,
        also_waiting: Vec<Reply>,
    ) {
        if let Some(agent) = self.agents.get_mut(&id) {
            let mut replies = also_waiting;
            replies.push(reply);
            agent.moving = Some(PendingMove::leaving(MoveStage::Landing {
                arrival,
                failed: None,
                replies,
            }));
        }
        self.save_agents();
    }

    /// The program ended before it answered: the agent goes, and stays on the other machine.
    fn landing_failed(
        &mut self,
        id: AgentId,
        arrival: Arrival,
        failed: Option<ErrorBody>,
        replies: Vec<Reply>,
    ) {
        let harness = arrival.copy.there.place.harness;
        let error = failed.unwrap_or_else(|| ended_at_start(harness));
        self.discard(id);
        self.take_back(arrival.copy);
        for reply in replies {
            respond(reply, Err(error.clone()));
        }
    }

    /// Whether a fork that waits for its first message, or is being copied, starts from the
    /// session's file in `place`.
    pub(super) fn fork_needs(&self, session: &SessionId, place: &Place, except: AgentId) -> bool {
        let copied_from = self
            .fork_copies
            .iter()
            .any(|copy| copy.session == *session && copy.from.shares_files(place));
        copied_from
            || self
                .file_user(session, place, Some(except))
                .is_some_and(|user| !matches!(user, FileUser::Moving))
    }

    /// Whether an agent here needs the session's file in `place`, or, for a move, has the session
    /// in the profile.
    pub(super) fn session_used(
        &self,
        session: &SessionId,
        place: &Place,
        action: TransferAction,
    ) -> bool {
        self.file_user(session, place, None).is_some()
            || (action == TransferAction::Move
                && self.agent_with_session(session, place.profile).is_some())
    }

    fn set_place(&mut self, id: AgentId, place: Place) {
        if let Some(agent) = self.agents.get_mut(&id) {
            agent.record.folder.clone_from(&place.folder);
            agent.record.profile = place.profile;
            agent.view.set_folder(place.folder);
            agent.view.set_profile(place.profile);
        }
        self.read_repository(id);
        self.save_agents();
        self.publish(id);
    }

    /// Whether the agent waits for Claude Code to answer in its new place, and was not given up.
    pub(super) fn is_arriving(&self, id: AgentId) -> bool {
        self.agents.get(&id).is_some_and(|agent| {
            agent.moving.as_ref().is_some_and(|pending| {
                matches!(
                    pending.stage,
                    MoveStage::Arriving { failed: None, .. }
                        | MoveStage::Landing { failed: None, .. }
                )
            })
        })
    }

    /// The agent runs in its new place, or a stop ended the move there: the copy stays, and the
    /// original is set aside.
    pub(super) fn move_arrived(&mut self, id: AgentId) {
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        if agent.moving.as_ref().is_some_and(PendingMove::is_given_up) {
            return self.arrival_failed(id, transfers::no_transfer());
        }
        let session = agent.record.session.clone();
        let Some(pending) = agent.moving.take() else {
            return;
        };
        let plan = pending.plan.clone();
        let (from, copied, reply) = match pending.stage {
            MoveStage::Arriving {
                from,
                copied,
                reply,
                ..
            } => (from, copied, reply),
            MoveStage::Landing {
                arrival, replies, ..
            } => {
                self.save_agents();
                arrival.copy.placed.keep();
                for reply in replies {
                    respond(reply, Ok(ResponseBody::AgentStarted { agent: id }));
                }
                return;
            }
            other => {
                agent.moving = Some(PendingMove {
                    stage: other,
                    ..pending
                });
                return;
            }
        };
        self.save_agents();
        copied.keep();
        self.publish(id);
        let (Some(session), Some(original)) = (session, copied.into_original()) else {
            return respond(reply, Ok(ResponseBody::Done));
        };
        if self.original_used(&session, &original, &from, id) {
            return self.original_set_aside(id, Err(USED_HERE.to_owned()), reply);
        }
        if let Some(plan) = &plan {
            self.report(plan, MoveStep::SetAside);
        }
        let clearing = Clearing {
            session,
            place: from,
        };
        let set_aside = self.set_original_aside(&clearing, original);
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let input = HubInput::OriginalSetAside {
                agent: id,
                clearing,
                kept: set_aside.await,
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::OriginalSetAside { reply, .. } = unsent.0
            {
                respond(reply, Err(errors::stopping()));
            }
        });
    }

    /// Whether another agent needs the original of a conversation that moved.
    fn original_used(
        &self,
        session: &SessionId,
        original: &Original,
        from: &Place,
        except: AgentId,
    ) -> bool {
        match original {
            Original::Claude(file) => self.file_used(session, file, except),
            // The place is the one the agent left.
            Original::Thread => self.fork_needs(session, from, except),
        }
    }

    /// Whether another agent has the session in the file `file`, or a fork reads it there.
    pub(super) fn file_used(&self, session: &SessionId, file: &Path, except: AgentId) -> bool {
        let listed = self.agents.iter().map(|(id, agent)| (*id, &agent.record));
        let starting = self
            .new_agents
            .iter()
            .map(|(id, starting)| (*id, &starting.record));
        let is_file = |place: &Place| {
            self.session_place(place).is_ok_and(|place| {
                session_copy::session_file(session, &place).is_ok_and(|used| used == file)
            })
        };
        let by_agent = listed.chain(starting).any(|(id, record)| {
            id != except && record.session.as_ref() == Some(session) && is_file(&Place::of(record))
        });
        by_agent
            || self
                .fork_copies
                .iter()
                .any(|copy| copy.session == *session && (is_file(&copy.from) || is_file(&copy.to)))
    }

    /// Sets the original of a conversation that moved aside. No copy goes to its place until
    /// [`Hub::place_cleared`].
    fn set_original_aside(&mut self, clearing: &Clearing, original: Original) -> Work<()> {
        self.clearing.push(clearing.clone());
        let session = clearing.session.clone();
        let aside = self.state.set_aside();
        match original {
            Original::Thread => self.archiving(clearing.place.profile, session),
            Original::Claude(file) => Box::pin(copy_in_time(move |ticket| {
                let now = SystemTime::now();
                ticket
                    .place()
                    .and_then(|()| {
                        session_copy::set_aside(&session, &file, SideFiles::Stay, &aside, now)
                    })
                    .map(|_| ())
                    .map_err(|error| errors::chain(&error))
            })),
        }
    }

    /// Takes a session whose agent does not run out of its place, which the session it replaced
    /// takes again.
    pub(super) fn take_back(&mut self, copy: PlacedCopy) {
        let PlacedCopy {
            there: clearing,
            placed,
        } = copy;
        self.clearing.push(clearing.clone());
        let work = self.taking_back(&clearing, placed);
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            if let Err(error) = work.await {
                tracing::warn!(error, "cannot set aside a conversation that did not move");
            }
            // The daemon may be stopping.
            let _ = inputs.send(HubInput::PlaceCleared { clearing }).await;
        });
    }

    /// Ends the copies of threads that an earlier daemon stopped in the middle of, in tasks. No
    /// agent takes up one of their threads there, and no copy goes to its place, until
    /// [`Hub::place_cleared`].
    pub(super) fn end_unfinished_copies(&mut self) {
        for (record, copy) in copy_record::unfinished(&self.state.thread_copies()) {
            self.end_unfinished_copy(record, copy);
        }
    }

    fn end_unfinished_copy(&mut self, record: CopyRecord, copy: RecordedCopy) {
        let profile = copy.profile;
        let threads = match self.threads_of(profile) {
            Ok(threads) => threads,
            Err(error) => {
                // The profile is gone, and its folder is the user's.
                tracing::info!(error = error.message, "a copy of a thread did not end");
                return record.end();
            }
        };
        let place = Place {
            folder: PathBuf::new(),
            profile,
            harness: HarnessKind::Codex,
        };
        let clearings: Vec<Clearing> = copy
            .threads()
            .map(|session| Clearing {
                session,
                place: place.clone(),
            })
            .collect();
        self.clearing.extend(clearings.iter().cloned());
        let (used, aside) = (self.sessions_used_in(profile), self.state.set_aside());
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            if let Err(error) = threads.end_unfinished(record, copy, used, aside).await {
                let error = errors::chain(&error);
                tracing::warn!(error, "a copy of a thread that did not end stays for now");
            }
            for clearing in clearings {
                // The daemon may be stopping.
                let _ = inputs.send(HubInput::PlaceCleared { clearing }).await;
            }
        });
    }

    fn taking_back(&self, clearing: &Clearing, placed: PlacedSession) -> Work<()> {
        let session = clearing.session.clone();
        let aside = self.state.set_aside();
        match placed {
            PlacedSession::Claude(placed) => Box::pin(copy_in_time(move |ticket| {
                ticket
                    .place()
                    .and_then(|()| session_copy::take_back(&session, &placed, &aside))
                    .map_err(|error| errors::chain(&error))
            })),
            PlacedSession::Thread(placed) => {
                let threads = self.threads_of(clearing.place.profile);
                Box::pin(async move {
                    let threads = threads.map_err(|error| error.message)?;
                    let taken = threads.take_back(placed, aside).await;
                    taken.map_err(|error| errors::chain(&error))
                })
            }
            PlacedSession::ForkedThread => self.archiving(clearing.place.profile, session),
        }
    }

    /// Has Codex archive a thread that went to another machine. No copy goes to its place until
    /// [`Hub::place_cleared`].
    pub(super) fn archive_sent(&mut self, clearing: &Clearing) -> Work<()> {
        self.set_original_aside(clearing, Original::Thread)
    }

    /// Has Codex archive a thread, whose file stays: forks may read it.
    fn archiving(&self, profile: ProfileId, thread: SessionId) -> Work<()> {
        let threads = self.threads_of(profile);
        Box::pin(async move {
            let threads = threads.map_err(|error| error.message)?;
            let archived = threads.archive(&thread).await;
            archived.map_err(|error| errors::chain(&error))
        })
    }

    pub(super) fn place_cleared(&mut self, clearing: &Clearing) {
        if let Some(index) = self.clearing.iter().position(|found| found == clearing) {
            self.clearing.swap_remove(index);
        }
    }

    /// Whether the session's file leaves `place`, or comes to its profile.
    pub(super) fn is_on_its_way(&self, session: &SessionId, place: &Place) -> bool {
        self.transfers.takes(session, place.profile)
            || self
                .clearing
                .iter()
                .any(|clearing| clearing.session == *session && clearing.place.shares_files(place))
    }

    /// Whether an agent or a fork on its way uses the profile.
    pub(super) fn moves_use_profile(&self, profile: ProfileId) -> bool {
        let moving = self
            .agents
            .values()
            .filter_map(|agent| agent.moving.as_ref())
            .any(|pending| pending.uses_profile(profile));
        moving
            || self
                .fork_copies
                .iter()
                .any(|copy| copy.from.profile == profile || copy.to.profile == profile)
    }

    /// Answers the move. The conversation moved even when its original stays in the old place.
    pub(super) fn original_set_aside(
        &mut self,
        id: AgentId,
        kept: Result<(), String>,
        reply: Reply,
    ) {
        if let Err(error) = kept {
            tracing::warn!(agent = id.get(), error, "cannot set a session aside");
            if let Some(agent) = self.agents.get_mut(&id) {
                agent.view.add_notice(format!(
                    "The conversation moved, but its original stays in the old place: {error}."
                ));
                self.publish(id);
            }
        }
        respond(reply, Ok(ResponseBody::Done));
    }

    /// `claude` started in the new place but does not answer: the agent goes back once the
    /// process has ended.
    pub(super) fn arrival_failed(&mut self, id: AgentId, error: ErrorBody) {
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        if let Some(PendingMove {
            stage: MoveStage::Arriving { failed, .. } | MoveStage::Landing { failed, .. },
            ..
        }) = &mut agent.moving
        {
            *failed = Some(error);
            match &agent.process {
                Some(process) => process.stop(),
                None => self.continue_move(id),
            }
        }
    }

    /// The agent takes its old place again, whose files are as they were. The copy is set aside:
    /// Claude Code may have written to it.
    fn go_back(
        &mut self,
        id: AgentId,
        from: Place,
        copied: MovedFiles,
        error: ErrorBody,
        reply: Reply,
    ) {
        let there = self.agents.get(&id).and_then(|agent| {
            Some(Clearing {
                session: agent.record.session.clone()?,
                place: Place::of(&agent.record),
            })
        });
        if let Some(there) = there
            && let Some(placed) = copied.into_placed()
        {
            self.take_back(PlacedCopy { there, placed });
        }
        self.set_place(id, from);
        let restart = self
            .agents
            .get(&id)
            .is_some_and(|agent| agent.process.is_none() && agent.record.running);
        self.restart_back(id, restart, error, reply);
    }

    /// Runs the agent in its old place again when it ran, then answers why it did not move.
    fn restart_back(&mut self, id: AgentId, restart: bool, error: ErrorBody, reply: Reply) {
        if restart {
            let then = AfterStart::Back { error, reply };
            self.start_process(id, InterruptedTurn::Leave, then);
        } else {
            respond(reply, Err(error));
        }
    }

    /// The agent left while it moved. Once its conversation is copied, the copy is the one that
    /// stays.
    pub(super) fn moving_agent_gone(
        &mut self,
        id: AgentId,
        session: Option<SessionId>,
        pending: PendingMove,
    ) {
        match pending.stage {
            MoveStage::Stopping { reply } => respond(reply, Err(errors::agent_not_found(id))),
            MoveStage::StoppingToLeave(Leaving { reply, .. }) => {
                respond(reply, Err(errors::agent_not_found(id)));
            }
            MoveStage::Copying | MoveStage::Leaving => {}
            MoveStage::Landing {
                arrival, replies, ..
            } => {
                for reply in replies {
                    respond(reply, Err(errors::agent_not_found(id)));
                }
                self.take_back(arrival.copy);
            }
            MoveStage::Arriving {
                from,
                copied,
                reply,
                ..
            } => {
                respond(reply, Err(errors::agent_not_found(id)));
                copied.keep();
                if let Some(session) = session
                    && let Some(original) = copied.into_original()
                    && !self.original_used(&session, &original, &from, id)
                {
                    let clearing = Clearing {
                        session,
                        place: from,
                    };
                    let set_aside = self.set_original_aside(&clearing, original);
                    let inputs = self.inputs.clone();
                    tokio::spawn(async move {
                        if let Err(error) = set_aside.await {
                            tracing::warn!(error, "cannot set a session aside");
                        }
                        // The daemon may be stopping.
                        let _ = inputs.send(HubInput::PlaceCleared { clearing }).await;
                    });
                }
            }
        }
    }
}

/// The original's title, with the suffix, cut to fit the longest title.
pub(super) fn fork_title(title: &str) -> String {
    let kept = MAX_TITLE_CHARS.saturating_sub(FORK_TITLE_SUFFIX.chars().count());
    let mut fork: String = title.chars().take(kept).collect();
    fork.push_str(FORK_TITLE_SUFFIX);
    fork
}

async fn take_thread(
    from: &ProfileThreads,
    to: &ProfileThreads,
    copy: ThreadCopy,
    count: CopyCount,
) -> Result<TakenThread, String> {
    let home = from.server.env.home.clone();
    let thread = copy.thread.clone();
    let rollouts = move || thread_files::of_profile(&home, &thread);
    let taken = to.take(copy, rollouts, count).await;
    taken.map_err(|error| errors::chain(&error))
}

/// Whether a move between both places leaves the conversation's files where they are: Codex keeps
/// the threads of every folder together.
fn keeps_threads(from: &Place, to: &Place) -> bool {
    from.harness == HarnessKind::Codex && from.shares_files(to)
}

/// The agent's program ended before it answered in the conversation's new place.
fn ended_at_start(harness: HarnessKind) -> ErrorBody {
    let program = harness::HarnessKind::from(harness).program();
    ErrorBody::new(
        ErrorCode::HarnessFailed,
        format!("{program} ended as it started there"),
    )
}

fn cannot(what: &str, error: String) -> ErrorBody {
    ErrorBody::new(ErrorCode::Internal, format!("cannot {what}: {error}"))
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use crate::harness::Message;
    use crate::hub::model_servers::ModelGate;
    use crate::hub::state::QueuedPrompt;
    use cockpit_protocol::{
        CredentialSource, Event, Frame, ModelServerLogin, ProfileAddParams, Prompt, Repository,
        Request, ResponseResult, SessionResumeParams, SessionUse, StartParams,
    };
    use tokio::sync::oneshot;

    use super::*;
    use crate::process::ProcessEvent;
    use crate::store::{LogName, for_each_event};
    use crate::test_script::write_script;

    /// Reads its stdin, answers `initialize`, and exits once its stdin closes. In a folder with a
    /// `refuse` file it ends at once, and with a `silent` file it answers nothing.
    const CLAUDE: &str = r#"#!/bin/sh
[ -e refuse ] && exit 1
[ -e silent ] && while read -r line; do :; done
while read -r line; do
  case "$line" in
    *'"initialize"'*)
      id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
      printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"commands":[]}}}\n' "$id" ;;
  esac
done
"#;

    const SESSION: &str = "11111111-2222-3333-4444-555555555555";

    fn session_file(hub: &Hub, folder: &Path) -> PathBuf {
        let project = sessions::project_name(folder).unwrap();
        hub.config
            .claude_config_dir
            .join("projects")
            .join(project)
            .join(format!("{SESSION}.jsonl"))
    }

    /// A hub whose `claude` reads its stdin and exits once it closes, with one running agent in
    /// `<temp>/app` on `SESSION`, whose file is written there.
    async fn hub_with_agent(temp: &Path) -> (Hub, mpsc::Receiver<HubInput>, AgentId) {
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(&temp.join("state"));
        let claude = temp.join("claude-program");
        // Its output stays open: the daemon takes a closed output as the end of `claude`, and
        // kills it 10 seconds later.
        write_script(&claude, CLAUDE);
        hub.config.claude_program = claude;
        let folder = temp.join("app");
        std::fs::create_dir_all(&folder).unwrap();
        let start = StartParams {
            folder: folder.clone(),
            title: Some("Fix the cart".to_owned()),
            model: Some("opus".to_owned()),
            effort: None,
            mode: None,
            prompt: None,
            profile: ProfileId::DEFAULT,
        };
        let Ok(ResponseBody::AgentStarted { agent }) =
            hub.ask(&mut inputs, Request::AgentStart(start)).await
        else {
            panic!("the agent did not start");
        };
        if let Some(started) = hub.agents.get_mut(&agent) {
            started.record.session = Some(SessionId::new(SESSION.to_owned()));
        }
        let file = session_file(&hub, &folder);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let line =
            r#"{"type":"user","cwd":"/app","message":{"role":"user","content":"Fix the cart"}}"#;
        std::fs::write(&file, format!("{line}\n")).unwrap();
        (hub, inputs, agent)
    }

    #[tokio::test]
    async fn a_fork_starts_in_its_folder_on_a_copy_of_the_session() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let target = temp.path().join("app_fix");
        std::fs::create_dir_all(&target).unwrap();
        let (reply, answered) = oneshot::channel();

        hub.fork(
            PlaceParams {
                agent: original,
                folder: target.clone(),
                profile: None,
                memory: MemoryCopy::Leave,
            },
            reply,
        );
        let Ok(ResponseBody::AgentStarted { agent }) =
            hub.await_answer(&mut inputs, answered).await
        else {
            panic!("the fork did not start");
        };

        let fork = &hub.agents[&agent].record;
        assert_eq!(fork.title, "Fix the cart (fork)");
        assert_eq!(fork.folder, target);
        assert_eq!(fork.model.as_deref(), Some("opus"));
        assert_eq!(fork.resume_as, ResumeAs::Fork);
        assert_eq!(fork.session.as_ref().map(SessionId::as_str), Some(SESSION));
        assert!(session_file(&hub, &target).is_file());
        assert!(hub.agents[&agent].process.is_some());
        assert_eq!(
            hub.agents[&original].record.folder,
            temp.path().join("app"),
            "the original stays"
        );
        assert_eq!(
            hub.agents[&agent].view.summary().session_use,
            SessionUse::Fork,
            "the summary names the session it copies"
        );
        let init = serde_json::json!({
            "type": "system", "subtype": "init", "session_id": "fork-session",
            "model": "opus", "permissionMode": "default"
        });
        let message = Message::claude(&init.to_string());
        let generation = hub.agents[&agent].generation;
        hub.handle(HubInput::Process {
            agent,
            generation,
            event: ProcessEvent::Message(message),
        });
        let summary = hub.agents[&agent].view.summary();
        assert_eq!(summary.session_use, SessionUse::Own, "its own session now");
        assert_eq!(
            summary.session.as_ref().map(SessionId::as_str),
            Some("fork-session")
        );
        assert_eq!(hub.agents[&agent].record.resume_as, ResumeAs::Same);
        let mut published = Vec::new();
        for_each_event(&hub.logs.path(LogName::Agent(agent)), |record| {
            if let Event::AgentAdded(summary) | Event::AgentUpdated(summary) = record.event {
                published.push(summary.session_use);
            }
        })
        .unwrap();
        assert_eq!(published.first(), Some(&SessionUse::Fork));
        assert_eq!(
            published.last(),
            Some(&SessionUse::Own),
            "the clients get the change"
        );
    }

    /// The original of `hub_with_agent`, forked into `app_fix`: the fork, which waits for its
    /// first message, and its folder.
    async fn forked(
        hub: &mut Hub,
        inputs: &mut mpsc::Receiver<HubInput>,
        original: AgentId,
        temp: &Path,
    ) -> (AgentId, PathBuf) {
        let fork_folder = temp.join("app_fix");
        std::fs::create_dir_all(&fork_folder).unwrap();
        let (reply, answered) = oneshot::channel();
        hub.fork_to(Target::here(original), fork_folder.clone(), reply);
        let Ok(ResponseBody::AgentStarted { agent }) = hub.await_answer(inputs, answered).await
        else {
            panic!("the fork did not start");
        };
        (agent, fork_folder)
    }

    /// A fork that has not had its first message forks the session file of its folder's project:
    /// moved to its source's folder, it would copy that file over the source's own.
    #[tokio::test]
    async fn a_fork_without_its_own_session_does_not_move() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let source_folder = hub.agents[&original].record.folder.clone();
        let (fork, fork_folder) = forked(&mut hub, &mut inputs, original, temp.path()).await;
        let source_session = std::fs::read(session_file(&hub, &source_folder)).unwrap();
        let (reply, answered) = oneshot::channel();

        hub.move_to(Target::here(fork), source_folder.clone(), reply);
        let refused = hub.await_answer(&mut inputs, answered).await.unwrap_err();

        assert_eq!(refused.code, ErrorCode::InvalidRequest);
        assert_eq!(refused.message, "send the fork a message before moving it");
        assert_eq!(hub.agents[&fork].record.folder, fork_folder);
        assert_eq!(
            std::fs::read(session_file(&hub, &source_folder)).unwrap(),
            source_session,
            "the source keeps its session"
        );
    }

    /// Its session copied there would replace the one the fork starts from.
    #[tokio::test]
    async fn an_agent_does_not_move_or_fork_again_where_its_fork_waits_for_its_first_message() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let source_folder = hub.agents[&original].record.folder.clone();
        let (_fork, fork_folder) = forked(&mut hub, &mut inputs, original, temp.path()).await;
        let fork_copy = std::fs::read(session_file(&hub, &fork_folder)).unwrap();
        let (moving, moved) = oneshot::channel();
        let (forking, forked_again) = oneshot::channel();

        hub.move_to(Target::here(original), fork_folder.clone(), moving);
        let move_refused = hub.await_answer(&mut inputs, moved).await.unwrap_err();
        hub.fork_to(Target::here(original), fork_folder.clone(), forking);
        let fork_refused = hub
            .await_answer(&mut inputs, forked_again)
            .await
            .unwrap_err();

        assert_eq!(move_refused.code, ErrorCode::InvalidRequest);
        assert!(
            move_refused
                .message
                .starts_with("a fork of this agent waits"),
            "{move_refused:?}"
        );
        assert_eq!(fork_refused.code, ErrorCode::InvalidRequest);
        assert!(
            fork_refused
                .message
                .starts_with("a fork of this agent already waits"),
            "{fork_refused:?}"
        );
        assert_eq!(hub.agents[&original].record.folder, source_folder);
        assert_eq!(
            std::fs::read(session_file(&hub, &fork_folder)).unwrap(),
            fork_copy,
            "the fork keeps the copy it starts from"
        );
    }

    /// The fork's file is its source's session as it was at the fork: copied to the source's
    /// folder, it would replace the source's own, and lose the turns since.
    #[tokio::test]
    async fn a_fork_of_a_fork_does_not_replace_the_session_of_the_agent_it_copies() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let source_folder = hub.agents[&original].record.folder.clone();
        let (fork, _) = forked(&mut hub, &mut inputs, original, temp.path()).await;
        let source_file = session_file(&hub, &source_folder);
        let mut source_session = std::fs::read(&source_file).unwrap();
        let later_turn = r#"{"type":"user","cwd":"/app","message":{"role":"user","content":"Then the checkout"}}"#;
        source_session.extend_from_slice(format!("{later_turn}\n").as_bytes());
        std::fs::write(&source_file, &source_session).unwrap();
        let elsewhere = temp.path().join("app_other");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let (to_source, source_answer) = oneshot::channel();
        let (to_elsewhere, elsewhere_answer) = oneshot::channel();

        hub.fork_to(Target::here(fork), source_folder, to_source);
        let refused = hub
            .await_answer(&mut inputs, source_answer)
            .await
            .unwrap_err();
        hub.fork_to(Target::here(fork), elsewhere, to_elsewhere);
        let refused_elsewhere = hub
            .await_answer(&mut inputs, elsewhere_answer)
            .await
            .unwrap_err();

        for refused in [refused, refused_elsewhere] {
            assert_eq!(refused.code, ErrorCode::InvalidRequest);
            assert_eq!(
                refused.message,
                "send the fork a message before forking it into another folder or profile"
            );
        }
        assert_eq!(hub.agents.len(), 2, "no other fork");
        assert_eq!(
            std::fs::read(&source_file).unwrap(),
            source_session,
            "the source keeps its session"
        );
    }

    /// A move restarts its program, which would lose the message.
    #[tokio::test]
    async fn an_agent_whose_message_waits_for_its_model_does_not_move() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, id) = hub_with_agent(temp.path()).await;
        let folder = temp.path().join("app_fix");
        let idle = hub.move_target(Target::here(id), folder.clone());
        hub.agents.get_mut(&id).unwrap().model_gate = ModelGate::HoldsStart;

        let waiting = hub.move_target(Target::here(id), folder);

        assert!(matches!(idle, Ok(Some(_))), "{idle:?}");
        assert_eq!(waiting.unwrap_err().code, ErrorCode::AgentRunning);
    }

    /// The message stays until the user tries again.
    #[tokio::test]
    async fn an_agent_whose_model_did_not_start_keeps_its_message_and_does_not_move() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, id) = hub_with_agent(temp.path()).await;
        let prompt = Prompt {
            text: "Hello".to_owned(),
            images: Vec::new(),
        };
        let agent = hub.agents.get_mut(&id).unwrap();
        agent.model_gate = ModelGate::Failed;
        agent.queue.push_back(QueuedPrompt {
            id: None,
            line: agent.harness.kind().prompt_line(&prompt).unwrap(),
            prompt,
        });

        let waiting = hub.move_target(Target::here(id), temp.path().join("app_fix"));

        assert_eq!(waiting.unwrap_err().code, ErrorCode::AgentRunning);
    }

    /// A fork is listed once its copy is done and its `claude` runs. A move or another fork
    /// there meanwhile would replace its copy all the same.
    #[tokio::test]
    async fn an_agent_does_not_move_or_fork_where_the_copy_of_its_fork_is_under_way() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let source_folder = hub.agents[&original].record.folder.clone();
        let fork_folder = temp.path().join("app_fix");
        std::fs::create_dir_all(&fork_folder).unwrap();
        let (forking, forked) = oneshot::channel();
        let (moving, moved) = oneshot::channel();
        let (forking_again, forked_again) = oneshot::channel();

        hub.fork_to(Target::here(original), fork_folder.clone(), forking);
        hub.move_to(Target::here(original), fork_folder.clone(), moving);
        hub.fork_to(Target::here(original), fork_folder, forking_again);
        let move_refused = hub.await_answer(&mut inputs, moved).await.unwrap_err();
        let fork_refused = hub
            .await_answer(&mut inputs, forked_again)
            .await
            .unwrap_err();
        let started = hub.await_answer(&mut inputs, forked).await;

        assert!(
            move_refused
                .message
                .starts_with("a fork of this agent waits"),
            "{move_refused:?}"
        );
        assert!(
            fork_refused
                .message
                .starts_with("a fork of this agent already waits"),
            "{fork_refused:?}"
        );
        assert!(matches!(started, Ok(ResponseBody::AgentStarted { .. })));
        assert_eq!(hub.agents.len(), 2, "one fork");
        let source = &hub.agents[&original];
        assert_eq!(source.record.folder, source_folder);
        assert!(
            source.moving.is_none() && source.process.is_some(),
            "it runs on"
        );
        assert!(hub.fork_copies.is_empty());
    }

    /// The move copies the session once the agent's process exits, which would replace the copy
    /// of a fork made there meanwhile.
    #[tokio::test]
    async fn an_agent_does_not_fork_into_the_folder_it_moves_to() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let target = temp.path().join("app_moved");
        std::fs::create_dir_all(&target).unwrap();
        let (moving, moved) = oneshot::channel();
        let (forking, forked) = oneshot::channel();

        hub.move_to(Target::here(original), target.clone(), moving);
        hub.fork_to(Target::here(original), target.clone(), forking);
        let refused = hub.await_answer(&mut inputs, forked).await.unwrap_err();
        let move_result = hub.await_answer(&mut inputs, moved).await;

        assert_eq!(refused.code, ErrorCode::InvalidRequest);
        assert_eq!(
            refused.message,
            "the agent with this session moves to that folder: wait for the move to end"
        );
        assert_eq!(move_result, Ok(ResponseBody::Done));
        assert_eq!(hub.agents.len(), 1, "no fork");
        assert_eq!(hub.agents[&original].record.folder, target);
    }

    #[tokio::test]
    async fn a_move_stops_the_agent_and_runs_it_again_in_the_new_folder() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let target = temp.path().join("app_moved");
        std::fs::create_dir_all(&target).unwrap();
        let (reply, answered) = oneshot::channel();

        hub.change_folder(
            PlaceParams {
                agent,
                folder: target.clone(),
                profile: None,
                memory: MemoryCopy::Leave,
            },
            reply,
        );
        let result = hub.await_answer(&mut inputs, answered).await;

        assert_eq!(result, Ok(ResponseBody::Done));
        let moved = &hub.agents[&agent];
        assert_eq!(moved.record.folder, target);
        assert_eq!(moved.view.summary().folder, target);
        assert_eq!(
            moved.record.session.as_ref().map(SessionId::as_str),
            Some(SESSION)
        );
        assert_eq!(moved.record.resume_as, ResumeAs::Same);
        assert!(moved.process.is_some(), "it runs again");
        assert!(session_file(&hub, &target).is_file());
    }

    #[tokio::test]
    async fn a_moved_agent_gets_its_new_repository_read_off_the_hub() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let target = temp.path().join("shop");
        std::fs::create_dir_all(target.join(".git")).unwrap();
        std::fs::write(
            target.join(".git/config"),
            "[remote \"origin\"]\n\turl = git@github.com:acme/shop.git\n",
        )
        .unwrap();
        let (reply, answered) = oneshot::channel();
        hub.change_folder(
            PlaceParams {
                agent,
                folder: target.clone(),
                profile: None,
                memory: MemoryCopy::Leave,
            },
            reply,
        );
        hub.await_answer(&mut inputs, answered).await.unwrap();

        let repository = loop {
            if let Some(read) = &hub.agents[&agent].view.summary().repository {
                break read.clone();
            }
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv())
                .await
                .expect("the repository came in time")
                .unwrap();
            hub.handle(input);
        };
        let earlier_folder = temp.path().join("app");
        hub.repository_read(
            &earlier_folder,
            Ok(Some(Repository::from_remote("github.com/acme/app"))),
        );

        assert_eq!(repository.as_str(), "github.com/acme/shop");
        assert_eq!(
            hub.agents[&agent].view.summary().repository,
            Some(repository),
            "a read of the folder the agent left changes nothing"
        );
    }

    #[tokio::test]
    async fn an_agent_does_not_resume_while_it_moves() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let target = temp.path().join("app_moved");
        std::fs::create_dir_all(&target).unwrap();
        let (reply, mut answered) = oneshot::channel();
        hub.change_folder(
            PlaceParams {
                agent,
                folder: target.clone(),
                profile: None,
                memory: MemoryCopy::Leave,
            },
            reply,
        );

        let mut resumed_meanwhile = None;
        let result = loop {
            if let Ok(result) = answered.try_recv() {
                break result.into_result();
            }
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv())
                .await
                .unwrap()
                .unwrap();
            // The process exited, and the copy is done but not handled yet.
            if matches!(input, HubInput::MoveCopied { .. }) {
                let (reply, resumed) = oneshot::channel();
                hub.resume(agent, ResponseBody::Done, reply);
                resumed_meanwhile = Some(resumed);
            }
            hub.handle(input);
        };

        assert_eq!(result, Ok(ResponseBody::Done));
        let mut resumed = resumed_meanwhile.expect("the copy came back");
        let ResponseResult::Error(refused) = resumed.try_recv().unwrap() else {
            panic!("expected the resume to be refused");
        };
        assert_eq!(refused.code, ErrorCode::AgentRunning);
        assert_eq!(hub.agents[&agent].record.folder, target);
        assert!(hub.agents[&agent].moving.is_none());
    }

    /// The move waits for the process to exit, and a stop comes first: the agent moves, and
    /// stays stopped.
    #[tokio::test]
    async fn a_stop_while_a_move_waits_leaves_the_agent_stopped() {
        use crate::store::AgentsFile;

        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let target = temp.path().join("app_moved");
        std::fs::create_dir_all(&target).unwrap();
        let (reply, answered) = oneshot::channel();

        hub.move_to(Target::here(agent), target.clone(), reply);
        let stopped = hub.stop(agent);
        let result = hub.await_answer(&mut inputs, answered).await;

        assert_eq!(stopped, Ok(ResponseBody::Done));
        assert_eq!(result, Ok(ResponseBody::Done));
        let moved = &hub.agents[&agent];
        assert_eq!(moved.record.folder, target);
        assert!(
            moved.process.is_none() && !moved.starting,
            "claude does not run again"
        );
        assert!(!moved.record.running);
        let saved = AgentsFile::load(&hub.state.agents_file()).unwrap();
        assert!(saved.agents.iter().all(|record| !record.running));
    }

    /// The move runs the agent again, and a stop comes while `claude` starts: the start is given
    /// up, and the agent stays stopped in its new folder.
    #[tokio::test]
    async fn a_stop_while_a_moved_agent_starts_gives_the_start_up() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let target = temp.path().join("app_moved");
        std::fs::create_dir_all(&target).unwrap();
        let (reply, answered) = oneshot::channel();

        hub.move_to(Target::here(agent), target.clone(), reply);
        let start = loop {
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv())
                .await
                .expect("an input came in time")
                .expect("the hub's inputs are open");
            if matches!(input, HubInput::ProcessStarted { .. }) {
                break input;
            }
            hub.handle(input);
        };
        let stopped = hub.stop(agent);
        hub.handle(start);

        let result = hub.await_answer(&mut inputs, answered).await;

        assert_eq!(stopped, Ok(ResponseBody::Done));
        assert_eq!(result, Ok(ResponseBody::Done));
        let moved = &hub.agents[&agent];
        assert_eq!(moved.record.folder, target);
        assert!(moved.process.is_none() && !moved.starting);
        assert!(!moved.record.running);
    }

    /// A close while the move waits for the process to exit answers the move.
    #[tokio::test]
    async fn a_close_while_a_move_waits_answers_the_move() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent) = hub_with_agent(temp.path()).await;
        let target = temp.path().join("app_moved");
        std::fs::create_dir_all(&target).unwrap();
        let (reply, mut answered) = oneshot::channel();

        hub.move_to(Target::here(agent), target, reply);
        let closed = hub.close(agent);

        assert_eq!(closed, Ok(ResponseBody::Done));
        let Ok(ResponseResult::Error(gone)) = answered.try_recv() else {
            panic!("expected the move to find no agent");
        };
        assert_eq!(gone.code, ErrorCode::NotFound);
    }

    #[tokio::test]
    async fn an_agent_without_a_session_or_a_folder_cannot_move() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let change = |folder: PathBuf| {
            Request::AgentChangeFolder(PlaceParams {
                agent,
                folder,
                profile: None,
                memory: MemoryCopy::Leave,
            })
        };

        let missing = hub
            .ask(&mut inputs, change(temp.path().join("nowhere")))
            .await
            .unwrap_err()
            .code;
        if let Some(started) = hub.agents.get_mut(&agent) {
            started.record.session = None;
        }
        let no_session = hub
            .ask(&mut inputs, change(temp.path().to_owned()))
            .await
            .unwrap_err()
            .code;

        assert_eq!(missing, ErrorCode::NotFound);
        assert_eq!(no_session, ErrorCode::InvalidRequest);
    }

    /// A second profile, with its own Claude Code folder.
    async fn second_profile(
        hub: &mut Hub,
        inputs: &mut mpsc::Receiver<HubInput>,
        temp: &Path,
    ) -> ProfileId {
        let params = ProfileAddParams {
            name: "Work".to_owned(),
            folder: Some(temp.join("claude-work")),
            credentials: CredentialSource::SignIn,
            harness: cockpit_protocol::HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        };
        match hub.ask(inputs, Request::ProfilesAdd(params)).await {
            Ok(ResponseBody::Profile(added)) => added.profile.id,
            other => panic!("the profile was not added: {other:?}"),
        }
    }

    fn file_in(claude_folder: &Path, folder: &Path) -> PathBuf {
        let place = SessionPlace {
            claude_folder: claude_folder.to_owned(),
            folder: folder.to_owned(),
        };
        let session = SessionId::new(SESSION.to_owned());
        session_copy::session_file(&session, &place).unwrap()
    }

    fn set_aside_count(hub: &Hub) -> usize {
        std::fs::read_dir(hub.state.set_aside()).map_or(0, Iterator::count)
    }

    async fn move_agent_to(
        hub: &mut Hub,
        inputs: &mut mpsc::Receiver<HubInput>,
        target: Target,
        folder: &Path,
    ) -> Result<ResponseBody, ErrorBody> {
        let (reply, answered) = oneshot::channel();
        hub.move_to(target, folder.to_owned(), reply);
        hub.await_answer(inputs, answered).await
    }

    #[tokio::test]
    async fn a_move_to_another_profile_keeps_the_session_and_sets_the_original_aside() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let profile = second_profile(&mut hub, &mut inputs, temp.path()).await;
        let folder = hub.agents[&agent].record.folder.clone();
        let target = Target {
            profile: Some(profile),
            ..Target::here(agent)
        };

        let result = move_agent_to(&mut hub, &mut inputs, target, &folder).await;

        assert_eq!(result, Ok(ResponseBody::Done));
        let moved = &hub.agents[&agent];
        assert_eq!(moved.record.profile, profile);
        assert_eq!(moved.view.summary().profile, profile);
        assert_eq!(
            moved.record.session.as_ref().map(SessionId::as_str),
            Some(SESSION)
        );
        assert!(moved.process.is_some() && moved.moving.is_none());
        assert!(file_in(&temp.path().join("claude-work"), &folder).is_file());
        assert!(!session_file(&hub, &folder).exists());
        assert_eq!(set_aside_count(&hub), 1);
    }

    #[tokio::test]
    async fn a_folder_move_sets_the_original_aside() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let old = hub.agents[&agent].record.folder.clone();
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();

        let result = move_agent_to(&mut hub, &mut inputs, Target::here(agent), &new).await;

        assert_eq!(result, Ok(ResponseBody::Done));
        assert!(session_file(&hub, &new).is_file());
        assert!(!session_file(&hub, &old).exists());
        assert_eq!(set_aside_count(&hub), 1);
    }

    /// `claude` ends at once in the new folder.
    #[tokio::test]
    async fn an_agent_whose_claude_does_not_answer_there_goes_back() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let old = hub.agents[&agent].record.folder.clone();
        let before = std::fs::read(session_file(&hub, &old)).unwrap();
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("refuse"), "").unwrap();

        let result = move_agent_to(&mut hub, &mut inputs, Target::here(agent), &new).await;

        assert_eq!(result.unwrap_err().code, ErrorCode::HarnessFailed);
        let back = &hub.agents[&agent];
        assert_eq!(back.record.folder, old);
        assert_eq!(back.view.summary().folder, old);
        assert!(back.process.is_some(), "it runs in its old folder");
        assert!(back.moving.is_none());
        assert_eq!(std::fs::read(session_file(&hub, &old)).unwrap(), before);
    }

    /// The agent was stopped: nothing starts, and the copy that was checked is enough.
    #[tokio::test]
    async fn a_stopped_agent_moves_and_stays_stopped() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let old = hub.agents[&agent].record.folder.clone();
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        hub.stop(agent).unwrap();
        while hub.agents[&agent].process.is_some() {
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv())
                .await
                .expect("the process ends in time")
                .unwrap();
            hub.handle(input);
        }

        let result = move_agent_to(&mut hub, &mut inputs, Target::here(agent), &new).await;

        assert_eq!(result, Ok(ResponseBody::Done));
        assert!(hub.agents[&agent].process.is_none());
        assert!(session_file(&hub, &new).is_file());
        assert!(!session_file(&hub, &old).exists());
    }

    /// A fork in its source's own folder starts from the source's live file.
    #[tokio::test]
    async fn an_agent_does_not_move_while_a_fork_in_its_folder_waits_for_its_first_message() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let old = hub.agents[&agent].record.folder.clone();
        let (reply, answered) = oneshot::channel();
        hub.fork_to(Target::here(agent), old.clone(), reply);
        hub.await_answer(&mut inputs, answered).await.unwrap();
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();

        let refused = move_agent_to(&mut hub, &mut inputs, Target::here(agent), &new)
            .await
            .unwrap_err();

        assert_eq!(refused.code, ErrorCode::InvalidRequest);
        assert!(session_file(&hub, &old).is_file());
        assert_eq!(hub.agents[&agent].record.folder, old);
    }

    #[tokio::test]
    async fn a_fork_into_another_profile_leaves_the_original() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let profile = second_profile(&mut hub, &mut inputs, temp.path()).await;
        let folder = hub.agents[&agent].record.folder.clone();
        let target = Target {
            profile: Some(profile),
            ..Target::here(agent)
        };
        let (reply, answered) = oneshot::channel();

        hub.fork_to(target, folder.clone(), reply);
        let Ok(ResponseBody::AgentStarted { agent: fork }) =
            hub.await_answer(&mut inputs, answered).await
        else {
            panic!("the fork did not start");
        };

        assert_eq!(hub.agents[&fork].record.profile, profile);
        assert_eq!(hub.agents[&fork].record.resume_as, ResumeAs::Fork);
        assert_eq!(hub.agents[&agent].record.profile, ProfileId::DEFAULT);
        assert!(session_file(&hub, &folder).is_file());
        assert_eq!(set_aside_count(&hub), 0);
    }

    /// Its conversation is a file of Claude Code's, which no other harness reads.
    #[tokio::test]
    async fn a_claude_code_agent_goes_to_no_profile_of_another_harness() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let codex = ProfileAddParams {
            name: "Codex".to_owned(),
            folder: Some(temp.path().join("codex")),
            credentials: CredentialSource::SignIn,
            harness: cockpit_protocol::HarnessKind::Codex,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        };
        let Ok(ResponseBody::Profile(added)) =
            hub.ask(&mut inputs, Request::ProfilesAdd(codex)).await
        else {
            panic!("the profile was not added");
        };
        let folder = hub.agents[&agent].record.folder.clone();
        let target = Target {
            profile: Some(added.profile.id),
            ..Target::here(agent)
        };
        let agents = hub.agents.len();

        let moved = move_agent_to(&mut hub, &mut inputs, target, &folder)
            .await
            .unwrap_err();
        let (reply, answered) = oneshot::channel();
        hub.fork_to(target, folder, reply);
        let forked = hub.await_answer(&mut inputs, answered).await.unwrap_err();

        assert_eq!(moved.code, ErrorCode::Unsupported);
        assert_eq!(forked.code, ErrorCode::Unsupported);
        assert!(hub.agents[&agent].moving.is_none());
        assert_eq!(hub.agents.len(), agents);
    }

    #[tokio::test]
    async fn a_move_to_a_profile_that_does_not_exist_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let folder = hub.agents[&agent].record.folder.clone();
        let target = Target {
            profile: Some(ProfileId::new(99)),
            ..Target::here(agent)
        };

        let refused = move_agent_to(&mut hub, &mut inputs, target, &folder)
            .await
            .unwrap_err();

        assert_eq!(refused.code, ErrorCode::NotFound);
        assert!(hub.agents[&agent].moving.is_none());
    }

    /// The moved conversation holds no line of its new folder yet.
    #[tokio::test]
    async fn a_moved_agent_comes_back_in_its_new_folder_after_a_close() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let old = hub.agents[&agent].record.folder.clone();
        let line = serde_json::json!({
            "type": "user", "cwd": old,
            "message": {"role": "user", "content": "Fix the cart"}
        });
        std::fs::write(session_file(&hub, &old), format!("{line}\n")).unwrap();
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        move_agent_to(&mut hub, &mut inputs, Target::here(agent), &new)
            .await
            .unwrap();
        hub.close(agent).unwrap();

        let resumed = hub
            .ask(
                &mut inputs,
                Request::SessionsResume(SessionResumeParams {
                    session: SessionId::new(SESSION.to_owned()),
                    profile: ProfileId::DEFAULT,
                }),
            )
            .await;

        let Ok(ResponseBody::AgentStarted { agent }) = resumed else {
            panic!("the session did not resume: {resumed:?}");
        };
        assert_eq!(hub.agents[&agent].record.folder, new);
    }

    /// Hands the hub its inputs until `done`.
    async fn run_until(
        hub: &mut Hub,
        inputs: &mut mpsc::Receiver<HubInput>,
        done: impl Fn(&Hub) -> bool,
    ) {
        while !done(hub) {
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv())
                .await
                .expect("an input came in time")
                .expect("the hub's inputs are open");
            hub.handle(input);
        }
    }

    /// Waits for a file that a task of the hub moves.
    async fn until(done: impl Fn() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("it did not happen in time");
    }

    /// The session that was in the place the move failed to reach is there again, and its side
    /// files, which its conversation names by their path.
    #[tokio::test]
    async fn a_move_that_goes_back_leaves_the_session_it_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("refuse"), "").unwrap();
        let there = session_file(&hub, &new);
        let side = there.parent().unwrap().join(SESSION);
        std::fs::create_dir_all(&side).unwrap();
        std::fs::write(&there, "later\n").unwrap();
        std::fs::write(side.join("output.txt"), "kept").unwrap();

        let result = move_agent_to(&mut hub, &mut inputs, Target::here(agent), &new).await;

        assert_eq!(result.unwrap_err().code, ErrorCode::HarnessFailed);
        until(|| std::fs::read_to_string(&there).is_ok_and(|text| text == "later\n")).await;
        assert_eq!(
            std::fs::read_to_string(side.join("output.txt")).unwrap(),
            "kept"
        );
    }

    /// The original on its way to the set-aside folder would take the copy that comes back.
    #[tokio::test]
    async fn an_agent_does_not_move_back_before_its_original_is_set_aside() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let old = hub.agents[&agent].record.folder.clone();
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        let (reply, answered) = oneshot::channel();
        hub.move_to(Target::here(agent), new.clone(), reply);
        run_until(&mut hub, &mut inputs, |hub| {
            let agent = &hub.agents[&agent];
            agent.record.folder == new && agent.moving.is_none()
        })
        .await;

        let refused = move_agent_to(&mut hub, &mut inputs, Target::here(agent), &old).await;
        let moved = hub.await_answer(&mut inputs, answered).await;
        let back = move_agent_to(&mut hub, &mut inputs, Target::here(agent), &old).await;

        assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidRequest);
        assert_eq!(moved, Ok(ResponseBody::Done));
        assert_eq!(back, Ok(ResponseBody::Done));
        assert!(session_file(&hub, &old).is_file());
    }

    /// Two profiles whose `projects` is one folder: the copy would be the original.
    #[tokio::test]
    async fn a_move_between_profiles_that_share_their_projects_keeps_the_session_in_place() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let profile = second_profile(&mut hub, &mut inputs, temp.path()).await;
        std::fs::create_dir_all(temp.path().join("claude-work")).unwrap();
        std::os::unix::fs::symlink(
            hub.config.claude_config_dir.join("projects"),
            temp.path().join("claude-work/projects"),
        )
        .unwrap();
        let folder = hub.agents[&agent].record.folder.clone();
        let target = Target {
            profile: Some(profile),
            ..Target::here(agent)
        };

        let result = move_agent_to(&mut hub, &mut inputs, target, &folder).await;

        assert_eq!(result, Ok(ResponseBody::Done));
        assert!(session_file(&hub, &folder).is_file());
        assert_eq!(set_aside_count(&hub), 0);
    }

    #[tokio::test]
    async fn a_profile_a_move_leaves_or_goes_to_is_not_removed() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let profile = second_profile(&mut hub, &mut inputs, temp.path()).await;
        let folder = hub.agents[&agent].record.folder.clone();
        let to = |profile| Target {
            profile: Some(profile),
            ..Target::here(agent)
        };

        let (reply, there) = oneshot::channel();
        hub.move_to(to(profile), folder.clone(), reply);
        let target_removed = hub.profiles_remove(profile);
        hub.await_answer(&mut inputs, there).await.unwrap();
        std::fs::write(folder.join("silent"), "").unwrap();
        let (reply, _back) = oneshot::channel();
        hub.move_to(to(ProfileId::DEFAULT), folder, reply);
        run_until(&mut hub, &mut inputs, |hub| hub.is_arriving(agent)).await;
        let source_removed = hub.profiles_remove(profile);

        assert_eq!(target_removed.unwrap_err().code, ErrorCode::ProfileInUse);
        assert_eq!(source_removed.unwrap_err().code, ErrorCode::ProfileInUse);
    }

    /// The agent resumed on the original meanwhile, in the profile the conversation leaves.
    #[tokio::test]
    async fn an_original_another_agent_took_up_is_not_set_aside() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let profile = second_profile(&mut hub, &mut inputs, temp.path()).await;
        let folder = hub.agents[&agent].record.folder.clone();
        let line = serde_json::json!({
            "type": "user", "cwd": folder,
            "message": {"role": "user", "content": "Fix the cart"}
        });
        std::fs::write(session_file(&hub, &folder), format!("{line}\n")).unwrap();
        let target = Target {
            profile: Some(profile),
            ..Target::here(agent)
        };
        let (reply, answered) = oneshot::channel();
        hub.move_to(target, folder.clone(), reply);
        run_until(&mut hub, &mut inputs, |hub| hub.is_arriving(agent)).await;
        let (reply, resumed) = oneshot::channel();
        hub.request(
            Request::SessionsResume(SessionResumeParams {
                session: SessionId::new(SESSION.to_owned()),
                profile: ProfileId::DEFAULT,
            }),
            reply,
        );
        // The move ends once the other agent starts.
        let mut held = Vec::new();
        while hub.new_agents.is_empty() && hub.agents.len() == 1 {
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv())
                .await
                .unwrap()
                .unwrap();
            match input {
                found @ HubInput::SessionFound { .. } => hub.handle(found),
                other => held.push(other),
            }
        }
        for input in held {
            hub.handle(input);
        }

        hub.await_answer(&mut inputs, answered).await.unwrap();

        assert!(session_file(&hub, &folder).is_file());
        drop(resumed);
    }

    /// The copy is done, but nothing moves any more.
    #[tokio::test]
    async fn a_close_while_the_session_is_copied_leaves_no_copy() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let old = hub.agents[&agent].record.folder.clone();
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        let (reply, answered) = oneshot::channel();
        hub.move_to(Target::here(agent), new.clone(), reply);
        let copied = loop {
            let input = inputs.recv().await.unwrap();
            if matches!(input, HubInput::MoveCopied { .. }) {
                break input;
            }
            hub.handle(input);
        };

        hub.close(agent).unwrap();
        hub.handle(copied);

        let gone = hub.await_answer(&mut inputs, answered).await.unwrap_err();
        assert_eq!(gone.code, ErrorCode::NotFound);
        let there = session_file(&hub, &new);
        until(|| !there.exists()).await;
        assert!(session_file(&hub, &old).is_file());
    }

    #[tokio::test]
    async fn a_stop_while_the_session_is_copied_leaves_the_agent_stopped() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        let (reply, answered) = oneshot::channel();
        hub.move_to(Target::here(agent), new.clone(), reply);
        let copied = loop {
            let input = inputs.recv().await.unwrap();
            if matches!(input, HubInput::MoveCopied { .. }) {
                break input;
            }
            hub.handle(input);
        };

        let stopped = hub.stop(agent);
        hub.handle(copied);
        hub.await_answer(&mut inputs, answered).await.unwrap();

        assert_eq!(stopped, Ok(ResponseBody::Done));
        let moved = &hub.agents[&agent];
        assert_eq!(moved.record.folder, new);
        assert!(moved.process.is_none() && !moved.starting && !moved.record.running);
    }

    /// Until Claude Code answers in the new place, a restarted daemon takes the agent back.
    #[tokio::test]
    async fn the_agents_file_names_the_old_place_until_claude_answers_in_the_new_one() {
        use crate::store::AgentsFile;

        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let profile = second_profile(&mut hub, &mut inputs, temp.path()).await;
        let old = hub.agents[&agent].record.folder.clone();
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        let target = Target {
            profile: Some(profile),
            ..Target::here(agent)
        };
        let (reply, answered) = oneshot::channel();
        hub.move_to(target, new.clone(), reply);
        run_until(&mut hub, &mut inputs, |hub| {
            hub.is_arriving(agent) && hub.agents[&agent].process.is_some()
        })
        .await;

        let saved = AgentsFile::load(&hub.state.agents_file()).unwrap();
        hub.await_answer(&mut inputs, answered).await.unwrap();
        let moved = AgentsFile::load(&hub.state.agents_file()).unwrap();

        assert_eq!(saved.agents[0].folder, old);
        assert_eq!(saved.agents[0].profile, ProfileId::DEFAULT);
        assert_eq!(moved.agents[0].folder, new);
        assert_eq!(moved.agents[0].profile, profile);
    }

    /// Its `claude` takes no more input: the message would be lost.
    #[tokio::test]
    async fn an_agent_that_stops_to_move_takes_no_message() {
        use cockpit_protocol::{Prompt, PromptDelivery};

        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent) = hub_with_agent(temp.path()).await;
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        let (reply, _answered) = oneshot::channel();
        hub.move_to(Target::here(agent), new, reply);

        let prompt = Prompt {
            text: "Then the checkout".to_owned(),
            images: Vec::new(),
        };
        let refused = hub.prompt(agent, prompt, PromptDelivery::Steer);

        assert_eq!(refused.unwrap_err().code, ErrorCode::AgentRunning);
    }

    /// Its files go in place: they must not be there with nothing that runs on them. The clock
    /// passes the limit once the work placed them, and the work ends after.
    #[tokio::test(start_paused = true)]
    async fn a_copy_whose_files_go_in_place_is_waited_for() {
        let limit = Duration::from_millis(50);
        let (placing, placed) = oneshot::channel();
        let (go_on, held) = std::sync::mpsc::channel::<()>();
        let work = move |ticket: &CopyTicket| {
            ticket.place().map_err(|error| error.to_string())?;
            let _ = placing.send(());
            let _ = held.recv();
            Ok("placed")
        };
        let copying = tokio::spawn(session_copy::in_time(limit, work, |error| {
            error.to_string()
        }));

        placed.await.unwrap();
        tokio::time::advance(limit * 2).await;
        // The advance woke the copy's task: the yield lets it see its limit pass before the work
        // ends.
        tokio::task::yield_now().await;
        go_on.send(()).unwrap();

        assert_eq!(copying.await.unwrap(), Ok("placed"));
    }

    /// The clock passes the limit while the work runs, before it places the files.
    #[tokio::test(start_paused = true)]
    async fn a_copy_that_takes_too_long_puts_nothing_in_place() {
        let limit = Duration::from_millis(50);
        let (starting, started) = oneshot::channel();
        let (go_on, held) = std::sync::mpsc::channel::<()>();
        let (done, after) = oneshot::channel();
        let work = move |ticket: &CopyTicket| {
            let _ = starting.send(());
            // A copy that waits for its work would otherwise hold the test forever.
            let _ = held.recv_timeout(Duration::from_secs(5));
            let placed = ticket.place().map_err(|error| error.to_string());
            let _ = done.send(placed.is_ok());
            placed
        };
        let copying = tokio::spawn(session_copy::in_time(limit, work, |error| {
            error.to_string()
        }));

        started.await.unwrap();
        tokio::time::advance(limit * 2).await;
        let late = copying.await.unwrap();
        drop(go_on);

        assert!(late.is_err(), "the copy gave the work up, got {late:?}");
        assert!(!after.await.unwrap(), "nothing went in place");
    }

    /// The fork does not start, so the place it goes to is as it was.
    #[tokio::test]
    async fn a_fork_that_does_not_start_leaves_the_session_it_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        hub.config.claude_program = temp.path().join("no-claude");
        let target = temp.path().join("app_fix");
        std::fs::create_dir_all(&target).unwrap();
        let there = session_file(&hub, &target);
        std::fs::create_dir_all(there.parent().unwrap()).unwrap();
        std::fs::write(&there, "later\n").unwrap();
        let (reply, answered) = oneshot::channel();

        hub.fork_to(Target::here(original), target, reply);
        let result = hub.await_answer(&mut inputs, answered).await;

        assert!(result.is_err());
        until(|| std::fs::read_to_string(&there).is_ok_and(|text| text == "later\n")).await;
    }

    /// Its ends hold no whole line, as when each is a long prompt.
    #[tokio::test]
    async fn a_session_without_a_title_forks() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let folder = hub.agents[&original].record.folder.clone();
        let line = serde_json::json!({
            "type": "user", "cwd": folder,
            "message": {"role": "user", "content": "word ".repeat(40_000)}
        });
        std::fs::write(session_file(&hub, &folder), format!("{line}\n")).unwrap();
        let target = temp.path().join("app_fix");
        std::fs::create_dir_all(&target).unwrap();
        let (reply, answered) = oneshot::channel();

        hub.fork_to(Target::here(original), target, reply);
        let result = hub.await_answer(&mut inputs, answered).await;

        assert!(
            matches!(result, Ok(ResponseBody::AgentStarted { .. })),
            "{result:?}"
        );
    }

    /// A client of the hub, which the progresses of forks and moves reach.
    fn listen(hub: &mut Hub) -> mpsc::Receiver<Frame> {
        let (client, frames) = mpsc::channel(CLIENT_QUEUE);
        hub.clients.push(client);
        frames
    }

    /// The plan and the steps of the progresses sent so far, each step once.
    fn reported(frames: &mut mpsc::Receiver<Frame>) -> (Vec<MoveStep>, Vec<MoveStep>) {
        let mut plan = Vec::new();
        let mut steps: Vec<MoveStep> = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            if let Ok(ServerMessage::MoveProgress(progress)) =
                serde_json::from_slice(frame.as_bytes())
            {
                plan = progress.steps;
                if steps.last() != Some(&progress.step) {
                    steps.push(progress.step);
                }
            }
        }
        (plan, steps)
    }

    #[tokio::test]
    async fn a_move_reports_each_step_in_order() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        let mut frames = listen(&mut hub);

        let result = move_agent_to(&mut hub, &mut inputs, Target::here(agent), &new).await;

        assert_eq!(result, Ok(ResponseBody::Done));
        let all = vec![
            MoveStep::Stop,
            MoveStep::Copy,
            MoveStep::Start,
            MoveStep::SetAside,
        ];
        assert_eq!(reported(&mut frames), (all.clone(), all));
    }

    #[tokio::test]
    async fn a_stopped_agent_moves_without_a_stop_or_a_start() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        hub.stop(agent).unwrap();
        run_until(&mut hub, &mut inputs, |hub| {
            hub.agents[&agent].process.is_none()
        })
        .await;
        let mut frames = listen(&mut hub);

        let result = move_agent_to(&mut hub, &mut inputs, Target::here(agent), &new).await;

        assert_eq!(result, Ok(ResponseBody::Done));
        let steps = vec![MoveStep::Copy, MoveStep::SetAside];
        assert_eq!(reported(&mut frames), (steps.clone(), steps));
    }

    /// The answer says why: the last step reported is the one that failed.
    #[tokio::test]
    async fn a_move_whose_claude_does_not_start_there_reports_the_start_last() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let new = temp.path().join("app_moved");
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("refuse"), "").unwrap();
        let mut frames = listen(&mut hub);

        let result = move_agent_to(&mut hub, &mut inputs, Target::here(agent), &new).await;

        assert!(result.is_err());
        let (_, steps) = reported(&mut frames);
        assert_eq!(steps, [MoveStep::Stop, MoveStep::Copy, MoveStep::Start]);
    }

    #[tokio::test]
    async fn a_fork_reports_its_copy_then_its_start() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let mut frames = listen(&mut hub);

        forked(&mut hub, &mut inputs, original, temp.path()).await;

        let steps = vec![MoveStep::Copy, MoveStep::Start];
        assert_eq!(reported(&mut frames), (steps.clone(), steps));
    }

    #[tokio::test]
    async fn a_fork_whose_copy_fails_reports_the_copy_last() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let folder = hub.agents[&original].record.folder.clone();
        std::fs::remove_file(session_file(&hub, &folder)).unwrap();
        let target = temp.path().join("app_fix");
        std::fs::create_dir_all(&target).unwrap();
        let mut frames = listen(&mut hub);
        let (reply, answered) = oneshot::channel();

        hub.fork_to(Target::here(original), target, reply);
        let result = hub.await_answer(&mut inputs, answered).await;

        assert!(result.is_err());
        let (plan, steps) = reported(&mut frames);
        assert_eq!(plan, [MoveStep::Copy, MoveStep::Start]);
        assert_eq!(steps, [MoveStep::Copy]);
    }

    /// Its source's own project has the session already.
    #[tokio::test]
    async fn a_fork_into_its_sources_folder_only_starts() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let folder = hub.agents[&original].record.folder.clone();
        let mut frames = listen(&mut hub);
        let (reply, answered) = oneshot::channel();

        hub.fork_to(Target::here(original), folder, reply);
        let result = hub.await_answer(&mut inputs, answered).await;

        assert!(matches!(result, Ok(ResponseBody::AgentStarted { .. })));
        let steps = vec![MoveStep::Start];
        assert_eq!(reported(&mut frames), (steps.clone(), steps));
    }

    /// Claude Code appends to a session's file in another project of the profile when its own
    /// project has none, so a fork into its source's folder copies that file.
    #[tokio::test]
    async fn a_fork_into_its_sources_folder_that_copies_reports_the_copy() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, original) = hub_with_agent(temp.path()).await;
        let folder = hub.agents[&original].record.folder.clone();
        let elsewhere = session_file(&hub, &temp.path().join("other"));
        std::fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
        std::fs::rename(session_file(&hub, &folder), &elsewhere).unwrap();
        let mut frames = listen(&mut hub);
        let (reply, answered) = oneshot::channel();

        hub.fork_to(Target::here(original), folder.clone(), reply);
        let result = hub.await_answer(&mut inputs, answered).await;

        assert!(matches!(result, Ok(ResponseBody::AgentStarted { .. })));
        assert!(session_file(&hub, &folder).is_file(), "the fork has a copy");
        let (plan, _) = reported(&mut frames);
        assert_eq!(plan, [MoveStep::Copy, MoveStep::Start]);
    }

    fn copy_plan() -> MovePlan {
        MovePlan {
            agent: AgentId::new(1),
            action: TransferAction::Move,
            steps: vec![MoveStep::Copy, MoveStep::SetAside],
        }
    }

    /// The copy lasts three ticks, and its bytes do not change.
    #[tokio::test]
    async fn a_copy_sends_the_hub_its_bytes_once_each() {
        let (sender, mut received) = mpsc::channel(8);
        let count = CopyCount::at(1, 2);

        reporting(
            time::sleep(PROGRESS_SPACING * 3 + PROGRESS_SPACING / 2),
            count,
            copy_plan(),
            sender,
        )
        .await;

        let Ok(HubInput::CopyProgress(progress)) = received.try_recv() else {
            panic!("no progress");
        };
        assert_eq!(progress.step, MoveStep::Copy);
        assert_eq!(progress.bytes, Some(ByteCount { done: 1, total: 2 }));
        assert!(received.try_recv().is_err(), "the same bytes go once");
    }

    /// The program of the copy can take minutes to start after its last bytes.
    #[tokio::test(start_paused = true)]
    async fn the_bytes_of_a_copy_that_found_the_hub_busy_go_later() {
        let (sender, mut received) = mpsc::channel(1);
        let other = copy_plan().at(MoveStep::SetAside, None);
        sender.try_send(HubInput::CopyProgress(other)).unwrap();
        let copy = async {
            time::sleep(PROGRESS_SPACING * 2).await;
            received.try_recv().unwrap();
            time::sleep(PROGRESS_SPACING * 2).await;
            received.try_recv()
        };

        let later = reporting(copy, CopyCount::at(2, 2), copy_plan(), sender).await;

        let Ok(HubInput::CopyProgress(progress)) = later else {
            panic!("no progress");
        };
        assert_eq!(progress.bytes, Some(ByteCount { done: 2, total: 2 }));
    }

    /// Its program can fail at once: the page then says that the files were there.
    #[tokio::test]
    async fn a_copy_that_ends_between_two_ticks_sends_its_last_bytes() {
        let (sender, mut received) = mpsc::channel(8);
        let count = CopyCount::default();
        let counted = count.clone();
        let copy = async move {
            // The first tick comes at once.
            time::sleep(PROGRESS_SPACING / 5).await;
            counted.start(2);
        };

        reporting(copy, count, copy_plan(), sender).await;

        let Ok(HubInput::CopyProgress(progress)) = received.try_recv() else {
            panic!("no progress");
        };
        assert_eq!(progress.bytes, Some(ByteCount { done: 0, total: 2 }));
    }

    #[tokio::test]
    async fn the_bytes_of_a_copy_skip_a_client_whose_queue_is_half_full() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs) = Hub::for_tests_with_inputs(&temp.path().join("state"));
        let progress = copy_plan().at(MoveStep::Copy, Some(ByteCount { done: 1, total: 2 }));
        let frame = Frame::encode(&ServerMessage::MoveProgress(progress.clone())).unwrap();
        let mut idle = listen(&mut hub);
        let (busy, _busy_frames) = mpsc::channel(CLIENT_QUEUE);
        for _ in 0..CLIENT_QUEUE / 2 {
            busy.try_send(frame.clone()).unwrap();
        }
        hub.clients.push(busy.clone());

        hub.handle(HubInput::CopyProgress(progress));

        assert_eq!(idle.try_recv().unwrap().as_bytes(), frame.as_bytes());
        assert_eq!(
            busy.capacity(),
            CLIENT_QUEUE / 2,
            "the busy client misses it"
        );
        assert_eq!(hub.clients.len(), 2, "and stays");

        let last = copy_plan().at(MoveStep::Copy, Some(ByteCount { done: 2, total: 2 }));
        hub.handle(HubInput::CopyProgress(last));

        assert_eq!(busy.capacity(), CLIENT_QUEUE / 2 - 1, "the last one comes");
    }

    #[test]
    fn a_progress_names_its_step_among_the_steps() {
        let plan = MovePlan {
            agent: AgentId::new(1),
            action: TransferAction::Fork,
            steps: vec![MoveStep::Start],
        };
        let bytes = Some(ByteCount { done: 1, total: 2 });

        let copying = plan.at(MoveStep::Copy, bytes);

        assert_eq!(copying.steps, [MoveStep::Copy, MoveStep::Start]);
        assert_eq!(copying.step, MoveStep::Copy);
        assert_eq!(plan.at(MoveStep::Start, None).steps, [MoveStep::Start]);
    }
}
